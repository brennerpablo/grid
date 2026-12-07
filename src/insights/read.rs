//! Finding where the data is (header, titles above it, totals and notes
//! below) and reading each column into memory once, already parsed.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use super::parse::{self, DateParse, NumEvidence, PATTERNS, SHAPES};
use crate::data::{Cell, Kind, Table};
use crate::util;

/// A cell with no value (blank or a null word).
pub const NULL: u32 = u32::MAX;
/// A value past the dictionary cap.
pub const OTHER: u32 = u32::MAX - 1;
/// Distinct values remembered per column.
const DICT_CAP: usize = 20_000;
/// Rows looked at to find the header and the column formats.
const HEAD: usize = 60;
/// Columns analyzed at most.
pub const MAX_COLS: usize = 512;

pub struct Layout {
    /// Row with the column names, if there is one.
    pub header: Option<usize>,
    /// A second row of names under it, for headers that span two rows
    /// ("Receita" merged over "2025" and "2026").
    pub sub: Option<usize>,
    /// First data row and one past the last.
    pub first: usize,
    pub end: usize,
    /// Filled cells in a usual data row.
    pub typical: usize,
    /// Rows of titles and notes above the header.
    pub preamble: Vec<usize>,
    /// Totals and notes below the data.
    pub footer: Vec<usize>,
    pub cols: usize,
}

fn filled(cells: &[Cell<'_>]) -> usize {
    cells.iter().filter(|c| !c.text.trim().is_empty()).count()
}

fn is_texty(c: &Cell<'_>) -> bool {
    matches!(c.kind, Kind::Text | Kind::Bool) && !c.text.trim().is_empty()
}

const TOTAL_WORDS: [&str; 13] = [
    "total", "subtotal", "sub-total", "sub total", "totais", "soma", "saldo final", "saldo anterior", "media geral", "totalizador", "total geral", "soma geral",
    "grand total",
];

/// "Total Sudeste": the column of a cell that starts with a total word, and
/// the rest of it ("sudeste"), folded.
fn total_of(cells: &[Cell<'_>], key: &mut String) -> Option<(usize, String)> {
    for (c, cell) in cells.iter().enumerate().filter(|(_, c)| is_texty(c) && c.text.len() <= 40) {
        parse::fold_key(&cell.text, key);
        if let Some(rest) = TOTAL_WORDS.iter().find_map(|w| key.strip_prefix(w).and_then(|r| r.strip_prefix(' '))) {
            return Some((c, rest.trim().to_string()));
        }
    }
    None
}

/// A row that sums the others up ("TOTAL", "Saldo final"). A cell that is
/// just the word is enough when it is the only text in the row or the row is
/// short; "Total do mês" needs the row to be clearly shorter than the data
/// (a carrier named "Total Express" is data).
fn is_total_row(cells: &[Cell<'_>], typical: usize, key: &mut String) -> bool {
    let n = filled(cells);
    if n == 0 {
        return false;
    }
    let (mut strong, mut weak, mut texts) = (false, false, 0);
    for c in cells.iter().filter(|c| is_texty(c)) {
        texts += 1;
        if c.text.len() > 40 {
            continue;
        }
        parse::fold_key(&c.text, key);
        if TOTAL_WORDS.iter().any(|w| key == w || key.strip_prefix(w).is_some_and(|r| r.starts_with(':'))) {
            strong = true;
        } else if TOTAL_WORDS.iter().any(|w| key.strip_prefix(w).is_some_and(|r| r.starts_with(' '))) {
            weak = true;
        }
    }
    (strong && (n < typical || texts == 1)) || (weak && n * 10 <= typical * 7)
}

/// Works out where the data is from the first rows and the last ones.
pub fn layout(table: &dyn Table) -> Layout {
    let rows = table.rows();
    let cols = table.cols().min(MAX_COLS);
    let head: Vec<Vec<Cell<'_>>> = (0..rows.min(HEAD)).map(|r| table.row_cells(r, 0, cols)).collect();
    let fills: Vec<usize> = head.iter().map(|c| filled(c)).collect();
    let mut nonzero: Vec<usize> = fills.iter().copied().filter(|&n| n > 0).collect();
    nonzero.sort_unstable();
    let typical = nonzero.get(nonzero.len() * 2 / 3).copied().unwrap_or(0).max(1);
    let full = |n: usize| n * 10 >= typical * 6 && n > 0;

    // The first full row starts the table, as header or as data.
    let start = fills.iter().position(|&n| full(n)).unwrap_or(0);
    let header = (start < head.len() && looks_like_header(&head, start)).then_some(start);
    let sub = header.filter(|&h| h + 1 < head.len() && is_sub_header(&head, h)).map(|h| h + 1);
    let first = sub.or(header).map_or(start, |h| h + 1);
    let preamble: Vec<usize> = (0..start).filter(|&r| fills[r] > 0).collect();

    // Notes and totals at the bottom.
    let mut footer = Vec::new();
    let mut end = rows;
    let mut key = String::new();
    while end > first && rows - end < 30 {
        let cells = table.row_cells(end - 1, 0, cols);
        let n = filled(&cells);
        let note = n > 0 && n * 3 <= typical && n < typical && cells.iter().filter(|c| is_texty(c)).count() == n;
        if n == 0 {
            end -= 1;
        } else if is_total_row(&cells, typical, &mut key) || note {
            footer.push(end - 1);
            end -= 1;
        } else {
            break;
        }
    }
    footer.reverse();
    Layout { header, sub, first, end: end.max(first), typical, preamble, footer, cols }
}

/// Whether the row under the header `h` finishes the names: it fills cells
/// the header left blank (the rest of a merged "Receita") and reads as a
/// header itself (years or words over figures).
fn is_sub_header(head: &[Vec<Cell<'_>>], h: usize) -> bool {
    let (top, sub) = (&head[h], &head[h + 1]);
    let blank = |row: &Vec<Cell<'_>>, c: usize| row.get(c).is_none_or(|x| x.text.trim().is_empty());
    let continues = (1..sub.len()).any(|c| blank(top, c) && !blank(sub, c) && (0..c).any(|k| !blank(top, k)));
    continues && filled(sub) >= 2 && looks_like_header(head, h + 1)
}

/// Column names from the header row, and the row under it when the header
/// spans two: "Receita" over "2025" and "2026" gives "Receita 2025" and
/// "Receita 2026".
pub fn names(table: &dyn Table, layout: &Layout, ncols: usize) -> Vec<String> {
    let Some(h) = layout.header else {
        return (0..ncols).map(util::col_name).collect();
    };
    // A name typed over two lines in a cell ("Valor\n(R$)") reads as one.
    let top: Vec<String> = crate::data::header_names(table, Some(h)).into_iter().map(|n| n.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    let Some(s) = layout.sub else {
        return top.into_iter().take(ncols).collect();
    };
    let raw = table.row_cells(h, 0, ncols);
    let low = table.row_cells(s, 0, ncols);
    let text = |row: &[Cell<'_>], c: usize| row.get(c).map(|x| x.text.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let mut above = String::new();
    (0..ncols)
        .map(|c| {
            let (t, b) = (text(&raw, c), text(&low, c));
            if !t.is_empty() {
                above = t.clone();
            }
            match (t.is_empty(), b.is_empty()) {
                (false, true) => t,
                (false, false) => format!("{t} {b}"),
                (true, false) if !above.is_empty() => format!("{above} {b}"),
                (true, false) => b,
                (true, true) => top.get(c).cloned().unwrap_or_else(|| util::col_name(c)),
            }
        })
        .collect()
}

/// Whether row `r` names the columns rather than holds data: its cells are
/// text over columns of numbers and dates, or text that never shows up again
/// below.
fn looks_like_header(head: &[Vec<Cell<'_>>], r: usize) -> bool {
    let below: Vec<&Vec<Cell<'_>>> = head[r + 1..].iter().filter(|c| filled(c) > 0).take(30).collect();
    if below.is_empty() {
        return head[r].iter().all(|c| c.text.trim().is_empty() || is_texty(c));
    }
    let (mut score, mut numeric) = (0i32, 0usize);
    let mut key = String::new();
    let mut other = String::new();
    for (c, cell) in head[r].iter().enumerate() {
        let t = cell.text.trim();
        if t.is_empty() {
            continue;
        }
        let col: Vec<&Cell<'_>> = below.iter().filter_map(|row| row.get(c)).filter(|x| !x.text.trim().is_empty()).collect();
        if !is_texty(cell) {
            // Years naming columns ("2019", "2020"…) over figures that are not years.
            let year = |s: &str| s.trim().parse::<u32>().is_ok_and(|y| (1900..=2100).contains(&y));
            if year(t) && !col.is_empty() && !col.iter().all(|x| year(&x.text)) {
                score += 2;
                continue;
            }
            numeric += 1;
            score -= 2;
            continue;
        }
        if col.is_empty() {
            continue;
        }
        let texty = col.iter().filter(|x| is_texty(x)).count();
        if texty * 2 < col.len() {
            score += 2;
            continue;
        }
        parse::fold_key(t, &mut key);
        let repeats = col.iter().any(|x| {
            parse::fold_key(&x.text, &mut other);
            other == key
        });
        let shaped_like_data = parse::pattern(t).is_some() || t.len() > 60;
        score += if repeats || shaped_like_data { -1 } else { 1 };
    }
    let n = filled(&head[r]);
    score > 0 && numeric * 5 <= n
}

pub struct Entry {
    pub key: String,
    pub count: u32,
    /// Spellings seen (trimmed only), most common first after [`Col::finish`].
    pub variants: Vec<(String, u32)>,
    pub first_row: u32,
}

/// Counts of a few example strings, and of all of them.
#[derive(Default)]
pub struct Tally {
    map: HashMap<String, u32>,
    /// Every string added, also past the 64 kept.
    all: u32,
}

impl Tally {
    pub fn add(&mut self, s: &str) {
        self.all += 1;
        // Kept cut to 60 characters, and looked up the same way.
        let key: std::borrow::Cow<'_, str> = match s.char_indices().nth(60) {
            Some((i, _)) => std::borrow::Cow::Borrowed(&s[..i]),
            None => std::borrow::Cow::Borrowed(s),
        };
        if let Some(n) = self.map.get_mut(key.as_ref()) {
            *n += 1;
        } else if self.map.len() < 64 {
            self.map.insert(key.into_owned(), 1);
        }
    }

    pub fn total(&self) -> u32 {
        self.all
    }

    pub fn is_empty(&self) -> bool {
        self.all == 0
    }

    /// Forgets a value, giving how many times it was counted.
    pub fn take(&mut self, s: &str) -> u32 {
        let n = self.map.remove(s).unwrap_or(0);
        self.all -= n;
        n
    }

    /// Most common first.
    pub fn top(&self, n: usize) -> Vec<(String, u32)> {
        let mut v: Vec<(String, u32)> = self.map.iter().map(|(k, v)| (k.clone(), *v)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v.truncate(n);
        v
    }
}

/// One column, read.
pub struct Col {
    pub index: usize,
    pub name: String,
    /// For a column made from another (see [`derive`]): that one's position.
    pub from: Option<usize>,
    /// Per analyzed row, whether the value was copied from above (see
    /// [`fill_down`]). Empty when none was.
    pub down: Vec<bool>,
    /// Decimal comma and month-first dates, as this column writes them.
    pub dc: bool,
    pub mdy: bool,
    /// Cells with a value.
    pub filled: u32,
    /// Blank cells and null words.
    pub nulls: u32,
    /// Null words written out ("N/A", "-").
    pub null_words: Tally,
    pub errors: Tally,
    pub kinds: [u32; 6],
    /// Per analyzed row, NaN when not a number. Empty unless numbers are likely.
    pub num: Vec<f64>,
    pub num_ok: u32,
    pub num_pct: u32,
    /// Which numbers carried a "%" (one bit per row), kept once any did.
    pub pct_bits: Vec<u64>,
    /// Cells that were just a dash, which accounting formats use for zero.
    pub dash_bits: Vec<u64>,
    /// Negatives written in parentheses: "(1.234,56)".
    pub parens: u32,
    /// Long numbers Excel cut to scientific notation ("3,30767E+43"): how
    /// many, and some of them.
    pub sci: u32,
    pub sci_seen: Tally,
    pub num_unit: u32,
    /// Numbers written with a magnitude word ("5,4 mil"), with examples.
    pub scaled: Tally,
    pub money: Tally,
    pub units: Tally,
    /// Filled but not a number.
    pub not_num: Tally,
    pub ints: u32,
    pub leading_zero: u32,
    pub digits_min: usize,
    pub digits_max: usize,
    pub evidence: NumEvidence,
    /// Per analyzed row, NaN when not a date. Empty unless dates are likely.
    pub date: Vec<f64>,
    pub date_ok: u32,
    pub date_time: u32,
    pub date_invalid: Tally,
    pub shapes: [u32; SHAPES.len()],
    /// Per analyzed row: [`NULL`], [`OTHER`] or an index into `dict`.
    pub cat: Vec<u32>,
    pub dict: Vec<Entry>,
    lookup: HashMap<String, u32>,
    /// Exact distinct count when the dictionary overflowed.
    hashes: Option<HashMap<u64, u32>>,
    pub patterns: [u32; PATTERNS.len()],
    pub pattern_bad: Tally,
    pub len_sum: u64,
    pub len_max: usize,
    pub mojibake: Tally,
    pub trimmed: u32,
    num_lane: bool,
    date_lane: bool,
}

impl Col {
    fn new(index: usize, name: String, dc: bool, mdy: bool, nums: bool, dates: bool, hashes: bool) -> Self {
        Self {
            index,
            name,
            from: None,
            down: Vec::new(),
            dc,
            mdy,
            filled: 0,
            nulls: 0,
            null_words: Tally::default(),
            errors: Tally::default(),
            kinds: [0; 6],
            num: Vec::new(),
            num_ok: 0,
            num_pct: 0,
            pct_bits: Vec::new(),
            dash_bits: Vec::new(),
            parens: 0,
            sci: 0,
            sci_seen: Tally::default(),
            num_unit: 0,
            scaled: Tally::default(),
            money: Tally::default(),
            units: Tally::default(),
            not_num: Tally::default(),
            ints: 0,
            leading_zero: 0,
            digits_min: usize::MAX,
            digits_max: 0,
            evidence: NumEvidence::default(),
            date: Vec::new(),
            date_ok: 0,
            date_time: 0,
            date_invalid: Tally::default(),
            shapes: [0; SHAPES.len()],
            cat: Vec::new(),
            dict: Vec::new(),
            lookup: HashMap::new(),
            hashes: hashes.then(HashMap::new),
            patterns: [0; PATTERNS.len()],
            pattern_bad: Tally::default(),
            len_sum: 0,
            len_max: 0,
            mojibake: Tally::default(),
            trimmed: 0,
            num_lane: nums,
            date_lane: dates,
        }
    }

    /// Whether the number in row `i` was written with "%".
    pub fn had_pct(&self, i: usize) -> bool {
        bit(&self.pct_bits, i)
    }

    /// Whether row `i` held just a dash.
    pub fn had_dash(&self, i: usize) -> bool {
        bit(&self.dash_bits, i)
    }

    pub fn has_nums(&self) -> bool {
        self.num_lane
    }

    pub fn has_dates(&self) -> bool {
        self.date_lane
    }

    pub fn nonnull(&self) -> u32 {
        self.filled
    }

    /// Distinct values (exact, also past the dictionary cap).
    pub fn distinct(&self) -> usize {
        match &self.hashes {
            Some(h) if self.dict.len() >= DICT_CAP => h.len(),
            _ => self.dict.len(),
        }
    }

    /// Cells holding a value that some earlier cell already had.
    pub fn repeats(&self) -> usize {
        (self.filled as usize).saturating_sub(self.distinct())
    }

    pub fn overflowed(&self) -> bool {
        self.dict.len() >= DICT_CAP
    }

    fn push(&mut self, cell: &Cell<'_>, row: u32, key: &mut String) {
        let raw: &str = &cell.text;
        let t = raw.trim();
        parse::fold_key(t, key);
        let null = t.is_empty() || parse::is_null(key);
        let error = !null && (cell.kind == Kind::Error || parse::is_excel_error(t));
        if null || error {
            self.nulls += 1;
            if error {
                self.errors.add(t);
            } else if !t.is_empty() {
                self.null_words.add(t);
            }
            if self.num_lane {
                if matches!(t, "-" | "–") {
                    set_bit(&mut self.dash_bits, self.num.len());
                }
                self.num.push(f64::NAN);
            }
            if self.date_lane {
                self.date.push(f64::NAN);
            }
            self.cat.push(NULL);
            return;
        }
        self.filled += 1;
        self.kinds[kind_index(cell.kind)] += 1;
        let len = t.chars().count();
        self.len_sum += len as u64;
        self.len_max = self.len_max.max(len);
        if t.len() != raw.len() {
            self.trimmed += 1;
        }
        if parse::mojibake(t) {
            self.mojibake.add(t);
            // Count "SÃ£o Paulo" as "São Paulo".
            if let Some(fixed) = parse::unmojibake(t) {
                parse::fold_key(&fixed, key);
            }
        }
        if parse::sci_cut(t) {
            self.sci += 1;
            self.sci_seen.add(t);
        }
        if let Some(p) = parse::pattern(t) {
            self.patterns[p.index()] += 1;
        } else if t.contains('@') || t.len() == 11 && t.bytes().all(|b| b.is_ascii_digit()) {
            self.pattern_bad.add(t);
        }
        if self.num_lane {
            match parse::parse_num(t, self.dc) {
                Some(n) => {
                    self.num_ok += 1;
                    self.num_pct += u32::from(n.pct);
                    if n.pct {
                        set_bit(&mut self.pct_bits, self.num.len());
                    }
                    if n.v < 0.0 && t.starts_with('(') {
                        self.parens += 1;
                    }
                    self.num_unit += u32::from(n.unit);
                    if n.scaled {
                        self.scaled.add(t);
                    }
                    if let Some(m) = n.money {
                        self.money.add(m);
                    }
                    if n.unit {
                        let unit = t.trim_start_matches(|c: char| !c.is_alphabetic() && c != '²');
                        self.units.add(unit);
                    }
                    self.evidence.add(t);
                    if n.v.fract() == 0.0 {
                        self.ints += 1;
                        let digits = t.bytes().filter(u8::is_ascii_digit).count();
                        if t.bytes().all(|b| b.is_ascii_digit()) {
                            self.digits_min = self.digits_min.min(digits);
                            self.digits_max = self.digits_max.max(digits);
                            if t.len() > 1 && t.starts_with('0') {
                                self.leading_zero += 1;
                            }
                        }
                    }
                    self.num.push(n.v);
                }
                None => {
                    self.num.push(f64::NAN);
                    self.not_num.add(t);
                }
            }
        }
        if self.date_lane {
            match parse::parse_date(t, self.mdy) {
                DateParse::Ok { serial, time, shape } => {
                    self.date_ok += 1;
                    self.date_time += u32::from(time);
                    self.shapes[shape.index()] += 1;
                    self.date.push(serial);
                }
                DateParse::Invalid => {
                    self.date_invalid.add(t);
                    self.date.push(f64::NAN);
                }
                DateParse::No => self.date.push(f64::NAN),
            }
        }
        if let Some(h) = &mut self.hashes {
            let mut s = std::collections::hash_map::DefaultHasher::new();
            key.hash(&mut s);
            *h.entry(s.finish()).or_insert(0) += 1;
        }
        let id = match self.lookup.get(key.as_str()) {
            Some(&id) => {
                let e = &mut self.dict[id as usize];
                e.count += 1;
                let shown = shown(raw);
                match e.variants.iter().position(|(v, _)| same(v, &shown)) {
                    Some(i) => e.variants[i].1 += 1,
                    None if e.variants.len() < 8 => e.variants.push((shown.chars().take(VARIANT_CHARS).collect(), 1)),
                    None => {}
                }
                id
            }
            None if self.dict.len() < DICT_CAP => {
                let id = self.dict.len() as u32;
                self.dict.push(Entry {
                    key: key.clone(),
                    count: 1,
                    variants: vec![(shown(raw).chars().take(VARIANT_CHARS).collect(), 1)],
                    first_row: row,
                });
                self.lookup.insert(key.clone(), id);
                id
            }
            None => OTHER,
        };
        self.cat.push(id);
    }

    fn finish(&mut self) {
        for e in &mut self.dict {
            e.variants.sort_by(|a, b| b.1.cmp(&a.1));
        }
        self.lookup = HashMap::new();
        if self.digits_min == usize::MAX {
            self.digits_min = 0;
        }
    }

    /// Folds "3", "03" and "3 quartos" into one value, for columns of whole
    /// numbers; the most used spelling names it.
    pub fn merge_numeric(&mut self) {
        let mut by: HashMap<u64, u32> = HashMap::new();
        let mut map = vec![0u32; self.dict.len()];
        let mut dict: Vec<Entry> = Vec::with_capacity(self.dict.len());
        for (i, e) in std::mem::take(&mut self.dict).into_iter().enumerate() {
            let v = e.variants.first().and_then(|v| parse::parse_num(v.0.trim(), self.dc)).map(|n| n.v);
            let k = v.map_or(u64::MAX - i as u64, f64::to_bits);
            if let Some(&j) = by.get(&k) {
                let d = &mut dict[j as usize];
                d.count += e.count;
                d.first_row = d.first_row.min(e.first_row);
                d.variants.extend(e.variants);
                map[i] = j;
            } else {
                let j = dict.len() as u32;
                by.insert(k, j);
                map[i] = j;
                dict.push(e);
            }
        }
        for d in &mut dict {
            d.variants.sort_by(|a, b| b.1.cmp(&a.1));
        }
        for id in &mut self.cat {
            if *id != NULL && *id != OTHER {
                *id = map[*id as usize];
            }
        }
        self.dict = dict;
    }

    /// Spelling most used for value `id`.
    /// Row `i` starts a group: its value was written, not copied from above.
    pub fn first_of_group(&self, i: usize) -> bool {
        !self.down.get(i).copied().unwrap_or(false)
    }

    pub fn label(&self, id: u32) -> &str {
        self.dict.get(id as usize).and_then(|e| e.variants.first()).map_or("", |v| v.0.trim())
    }
}

fn set_bit(bits: &mut Vec<u64>, i: usize) {
    if bits.len() <= i / 64 {
        bits.resize(i / 64 + 1, 0);
    }
    bits[i / 64] |= 1 << (i % 64);
}

fn bit(bits: &[u64], i: usize) -> bool {
    bits.get(i / 64).is_some_and(|b| b >> (i % 64) & 1 == 1)
}

/// Characters kept of each spelling of a value.
const VARIANT_CHARS: usize = 60;

/// A value as a label: line breaks inside a cell become spaces.
fn shown(raw: &str) -> std::borrow::Cow<'_, str> {
    if raw.contains(['\n', '\r', '\t']) {
        std::borrow::Cow::Owned(raw.split_whitespace().collect::<Vec<_>>().join(" "))
    } else {
        std::borrow::Cow::Borrowed(raw)
    }
}

/// Whether a kept spelling (maybe cut short) is this value.
fn same(kept: &str, raw: &str) -> bool {
    kept == raw || (kept.len() < raw.len() && raw.starts_with(kept) && kept.chars().count() == VARIANT_CHARS)
}

fn kind_index(k: Kind) -> usize {
    match k {
        Kind::Empty => 0,
        Kind::Text => 1,
        Kind::Number => 2,
        Kind::Bool => 3,
        Kind::Date => 4,
        Kind::Error => 5,
    }
}

pub struct Data {
    pub cols: Vec<Col>,
    /// Columns whose blanks took the value above (see [`fill_down`]).
    pub filled_down: Vec<usize>,
    /// Table row of each analyzed row.
    pub rows: Vec<u32>,
    /// Data rows in the range, read or not.
    pub span: usize,
    pub sampled: bool,
    pub blank: usize,
    pub repeated_headers: Vec<usize>,
    pub totals: Vec<usize>,
    /// Rows equal to an earlier one: (row, the earlier row).
    pub duplicates: Vec<(u32, u32)>,
    pub duplicate_count: usize,
    /// Analyzed rows (indices into `rows`) that repeat an earlier one.
    pub duplicate_rows: Vec<u32>,
    /// Columns the header names; any past it come from rows with extra fields.
    pub header_len: Option<usize>,
}

/// How each column writes numbers and dates, judged on a sample.
#[derive(Default, Clone)]
struct Pre {
    evidence: NumEvidence,
    dmy: u32,
    mdy: u32,
    filled: u32,
    nums: u32,
    dates: u32,
    distinct: std::collections::HashSet<String>,
}

/// Takes row `h` as the header (or no row, for `None`), as the person said.
pub fn set_header(table: &dyn Table, layout: &mut Layout, h: Option<usize>) {
    match h {
        Some(r) => {
            layout.header = Some(r);
            layout.sub = None;
            layout.first = (r + 1).min(layout.end.max(r + 1));
            layout.preamble = (0..r).filter(|&i| filled(&table.row_cells(i, 0, layout.cols)) > 0).collect();
        }
        None => {
            if let Some(old) = layout.header.take() {
                layout.first = old;
            }
            layout.sub = None;
        }
    }
}

pub fn read(table: &dyn Table, layout: &Layout, max_rows: usize, cancel: Option<&std::sync::atomic::AtomicBool>, progress: Option<&std::sync::atomic::AtomicUsize>) -> Data {
    let ncols = layout.cols;
    let names = names(table, layout, ncols);
    let (first, end) = (layout.first, layout.end);
    let span = end.saturating_sub(first);
    let default_dc = table.decimal_comma();

    // Formats from the first rows and a stretch from the middle.
    let mut pre = vec![Pre::default(); ncols];
    let mut key = String::new();
    let mut sample = |a: usize, b: usize, pre: &mut Vec<Pre>| {
        table.each_row(a, b, 0, ncols, &mut |_, cells| {
            for (c, cell) in cells.iter().enumerate() {
                let t = cell.text.trim();
                parse::fold_key(t, &mut key);
                if t.is_empty() || parse::is_null(&key) {
                    continue;
                }
                let p = &mut pre[c];
                p.filled += 1;
                if p.distinct.len() < 4000 {
                    p.distinct.insert(key.clone());
                }
                if parse::parse_num(t, default_dc).is_some() || parse::parse_num(t, !default_dc).is_some() {
                    p.nums += 1;
                    p.evidence.add(t);
                }
                if let DateParse::Ok { .. } | DateParse::Invalid = parse::parse_date(t, false) {
                    p.dates += 1;
                    let parts: Vec<&str> = t.split(|ch: char| ch == '/' || ch == ' ').collect();
                    if parts.len() >= 3 {
                        let (a, b) = (parts[0].parse::<u32>().unwrap_or(0), parts[1].parse::<u32>().unwrap_or(0));
                        if a > 12 && b <= 12 {
                            p.dmy += 1;
                        } else if b > 12 && a <= 12 {
                            p.mdy += 1;
                        }
                    }
                }
            }
            true
        });
    };
    sample(first, (first + 3000).min(end), &mut pre);
    if span > 6000 {
        let mid = first + span / 2;
        sample(mid, (mid + 1000).min(end), &mut pre);
    }

    let mut cols: Vec<Col> = names
        .into_iter()
        .enumerate()
        .map(|(c, name)| {
            let p = &pre[c];
            let likely = |n: u32| p.filled > 0 && n * 10 >= p.filled * 3;
            let idlike = p.filled > 0 && p.distinct.len() * 10 >= p.filled as usize * 8;
            Col::new(c, name, p.evidence.decimal_comma(default_dc), p.mdy > p.dmy, likely(p.nums), likely(p.dates), idlike)
        })
        .collect();

    // Which rows to read: all, or evenly spread blocks of a huge table.
    const BLOCK: usize = 1000;
    let sampled = span > max_rows;
    let ranges: Vec<(usize, usize)> = if sampled {
        let blocks = (max_rows / BLOCK).max(1);
        let stride = span / blocks;
        (0..blocks).map(|i| (first + i * stride, (first + i * stride + BLOCK).min(end))).collect()
    } else {
        vec![(first, end)]
    };

    let header_keys: Option<Vec<String>> = layout.header.map(|h| {
        table
            .row_cells(h, 0, ncols)
            .iter()
            .map(|c| {
                let mut k = String::new();
                parse::fold_key(&c.text, &mut k);
                k
            })
            .collect()
    });
    let header_filled = header_keys.as_ref().map_or(0, |k| k.iter().filter(|s| !s.is_empty()).count());
    let header_len = header_keys.as_ref().map(|k| k.iter().rposition(|s| !s.is_empty()).map_or(0, |i| i + 1));

    let mut rows = Vec::new();
    let (mut blank, mut repeated_headers, mut totals) = (0usize, Vec::new(), Vec::new());
    let mut seen: HashMap<u64, u32> = HashMap::new();
    let (mut duplicates, mut duplicate_count, mut duplicate_rows) = (Vec::new(), 0usize, Vec::new());
    let mut other = String::new();
    let (mut visited, mut stopped) = (0usize, false);
    for (a, b) in ranges {
        if stopped {
            break;
        }
        table.each_row(a, b, 0, ncols, &mut |r, cells| {
            visited += 1;
            if visited % 1024 == 0 {
                if let Some(p) = progress {
                    p.store(visited, std::sync::atomic::Ordering::Relaxed);
                }
                if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
                    stopped = true;
                    return false;
                }
            }
            let n = filled(cells);
            if n == 0 {
                blank += 1;
                return true;
            }
            if let Some(keys) = &header_keys
                && header_filled > 0
            {
                let same = cells
                    .iter()
                    .zip(keys)
                    .filter(|(cell, k)| {
                        !k.is_empty() && {
                            parse::fold_key(&cell.text, &mut other);
                            &other == *k
                        }
                    })
                    .count();
                if same * 5 >= header_filled * 4 {
                    repeated_headers.push(r);
                    return true;
                }
            }
            if is_total_row(cells, layout.typical, &mut other) {
                totals.push(r);
                return true;
            }
            // "Total Sudeste" under the rows of "Sudeste": a subtotal, even in
            // a report where every row is sparse.
            if let Some((c, rest)) = total_of(cells, &mut other)
                && !rest.is_empty()
                && cols.get(c).is_some_and(|col| col.lookup.contains_key(&rest))
            {
                totals.push(r);
                return true;
            }
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for cell in cells {
                cell.text.trim().hash(&mut h);
            }
            match seen.entry(h.finish()) {
                std::collections::hash_map::Entry::Occupied(e) => {
                    duplicate_count += 1;
                    duplicate_rows.push(rows.len() as u32);
                    if duplicates.len() < 8 {
                        duplicates.push((r as u32, *e.get()));
                    }
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(r as u32);
                }
            }
            let i = rows.len() as u32;
            rows.push(r as u32);
            for (col, cell) in cols.iter_mut().zip(cells) {
                col.push(cell, i, &mut key);
            }
            true
        });
    }
    for c in &mut cols {
        c.finish();
    }
    let filled_down = fill_down(&mut cols);
    Data { cols, rows, span, sampled, blank, repeated_headers, totals, duplicates, duplicate_count, duplicate_rows, header_len, filled_down }
}

/// Leading columns that name a group only on its first row, the rows below
/// left blank, as pivot tables and reports export them ("Sudeste" once and
/// then 17 blanks): the blanks take the value above. Returns them.
fn fill_down(cols: &mut [Col]) -> Vec<usize> {
    const FREE_TEXT: [&str; 8] = ["obs", "observ", "coment", "comment", "note", "nota", "complemento", "descri"];
    let mut out: Vec<usize> = Vec::new();
    for c in 0..cols.len().min(3) {
        let left_down = c > 0 && out.contains(&(c - 1));
        if c > 0 && !left_down && cols[c - 1].nulls > 0 {
            break;
        }
        let col = &cols[c];
        let n = col.cat.len();
        let mut name = String::new();
        parse::fold_key(&col.name, &mut name);
        if n < 6 || col.cat[0] == NULL || col.num_ok * 2 > col.filled || col.date_ok * 2 > col.filled || FREE_TEXT.iter().any(|w| name.contains(w)) {
            continue;
        }
        let firsts: Vec<usize> = (0..n).filter(|&i| col.cat[i] != NULL).collect();
        if firsts.len() < 2 || (n - firsts.len()) * 10 < n * 3 {
            continue;
        }
        // Each value is followed by blanks, and the next value differs.
        let inner: Vec<usize> = firsts.iter().copied().filter(|&i| i + 1 < n).collect();
        let followed = inner.iter().filter(|&&i| col.cat[i + 1] == NULL).count();
        let repeats = firsts.windows(2).filter(|w| col.cat[w[0]] == col.cat[w[1]]).count();
        if followed * 10 < inner.len() * 9 || repeats * 20 > firsts.len() {
            continue;
        }
        // A second level starts a group wherever the first one does.
        if left_down && (0..n).any(|i| cols[c - 1].first_of_group(i) && col.cat[i] == NULL) {
            continue;
        }
        let col = &mut cols[c];
        col.down = vec![false; n];
        let mut last = col.cat[0];
        for i in 0..n {
            if col.cat[i] == NULL {
                col.cat[i] = last;
                col.down[i] = true;
                if let Some(e) = col.dict.get_mut(last as usize) {
                    e.count += 1;
                }
                col.nulls -= 1;
                col.filled += 1;
            } else {
                last = col.cat[i];
            }
        }
        out.push(c);
    }
    out
}

/// What sets the kind of an entry apart from the rest: "Compra no débito -
/// PADARIA", "Erro | login".
const KIND_SEPS: [&str; 3] = [" - ", " – ", " | "];

/// The text before the first separator, and whether there was one. A text
/// without one is its own kind ("Resgate RDB").
fn kind_of(t: &str) -> (&str, bool) {
    match KIND_SEPS.iter().filter_map(|s| t.find(s)).min() {
        Some(p) if !t[..p].trim().is_empty() => (t[..p].trim(), true),
        _ => (t, false),
    }
}

/// New columns made from others, appended to `data.cols`: the kind at the
/// start of a description ("Compra no débito - PADARIA" → "Compra no
/// débito"), when most texts have one and there are few kinds against many
/// texts. Bank statements write the kind of each entry this way.
pub fn derive(table: &dyn Table, data: &mut Data) {
    let mut key = String::new();
    for p in 0..data.cols.len() {
        let col = &data.cols[p];
        if col.from.is_some() || col.filled < 20 || col.distinct() <= 12 || col.num_ok * 2 > col.filled || col.date_ok * 2 > col.filled {
            continue;
        }
        let mut kinds: HashMap<String, u32> = HashMap::new();
        let (mut total, mut split) = (0u32, 0u32);
        for e in &col.dict {
            let (k, sep) = kind_of(e.variants.first().map_or("", |v| v.0.trim()));
            parse::fold_key(k, &mut key);
            *kinds.entry(key.clone()).or_default() += e.count;
            total += e.count;
            split += if sep { e.count } else { 0 };
        }
        let mut counts: Vec<u32> = kinds.values().copied().collect();
        counts.sort_unstable_by(|a, b| b.cmp(a));
        let top: u32 = counts.iter().take(20).sum();
        let short = kinds.keys().all(|k| k.chars().count() <= 40 && k.split_whitespace().count() <= 6 && parse::parse_num(k, true).is_none());
        let fits = total >= 20 && split * 10 >= total * 6 && (2..=30).contains(&kinds.len()) && kinds.len() * 3 <= col.distinct() && top * 20 >= total * 19 && short;
        if !fits {
            continue;
        }
        let (index, rows) = (col.index, &data.rows);
        let mut d = Col::new(index, format!("Tipo ({})", col.name.to_lowercase()), col.dc, col.mdy, false, false, false);
        d.from = Some(p);
        for (i, &r) in rows.iter().enumerate() {
            let cell = table.cell(r as usize, index);
            let (k, _) = kind_of(cell.text.trim());
            d.push(&Cell { text: std::borrow::Cow::Borrowed(k), kind: cell.kind }, i as u32, &mut key);
        }
        d.finish();
        // Nothing new when another column already says the same
        // ("Aluguel - março" next to a Categoria "Aluguel").
        let same = data.cols.iter().any(|o| {
            o.distinct() == d.distinct() && o.cat.len() == d.cat.len() && {
                let pairs: std::collections::HashSet<(u32, u32)> = o.cat.iter().zip(&d.cat).map(|(&a, &b)| (a, b)).collect();
                pairs.len() == d.distinct() + usize::from(d.nulls > 0)
            }
        });
        if !same {
            data.cols.push(d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::csv::CsvTable;

    fn table(text: &str) -> CsvTable {
        CsvTable::from_text(text.to_string(), b';', "UTF-8")
    }

    #[test]
    fn finds_header_below_titles_and_totals_below_data() {
        let t = table(
            "BANCO EXEMPLO - EXTRATO\nPeríodo: 01/01/2026 a 30/06/2026\n\nData;Histórico;Valor\n02/01/2026;PIX;10,00\n03/01/2026;TED;-5,00\n04/01/2026;PIX;7,50\n\n;SALDO FINAL;12,50\nEmitido em 01/07/2026\n",
        );
        let l = layout(&t);
        assert_eq!(l.header, Some(3));
        assert_eq!(l.first, 4);
        assert_eq!(l.end, 7);
        assert_eq!(l.preamble, vec![0, 1]);
        assert_eq!(l.footer, vec![8, 9]);
    }

    #[test]
    fn tells_a_missing_header() {
        let t = table("10231;Apartamento;São Paulo;785000\n10232;Casa;Campinas;1150000\n10233;Apartamento;Santos;640000\n10234;Casa;Santos;290000\n");
        let l = layout(&t);
        assert_eq!(l.header, None);
        assert_eq!(l.first, 0);
        let t = table("nome;email\nAna;ana@x.com\nBia;bia@x.com\nCaio;caio@x.com\n");
        assert_eq!(layout(&t).header, Some(0));
        // Years as column names, over figures.
        let t = table("UF;2021;2022;2023\nSP;2.719.751;3.130.000;3.390.000\nRJ;949.301;1.080.000;1.150.000\nMG;857.593;980.000;1.040.000\n");
        assert_eq!(layout(&t).header, Some(0));
        // A year column in data is data.
        let t = table("Ana;2019;10\nBia;2020;12\nCaio;2021;9\n");
        assert_eq!(layout(&t).header, None);
    }

    #[test]
    fn skips_repeated_headers_totals_and_blank_rows() {
        let t = table("cliente;valor\nAna;10\nBia;20\n\ncliente;valor\nCaio;30\nTotal;60\nDani;5\nDani;5\n");
        let l = layout(&t);
        let d = read(&t, &l, usize::MAX, None, None);
        let names: Vec<String> = d.rows.iter().map(|&r| t.cell(r as usize, 0).text.into_owned()).collect();
        assert_eq!(names, ["Ana", "Bia", "Caio", "Dani", "Dani"]);
        assert_eq!(d.repeated_headers, vec![4]);
        assert_eq!(d.totals, vec![6]);
        assert_eq!(d.blank, 1);
        assert_eq!(d.duplicate_count, 1);
    }
}
