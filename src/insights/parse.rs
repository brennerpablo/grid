//! Reading one cell the lenient way real exports need: "N/A" is empty,
//! `(12,00)` and `75,69-` are negative, `120 m²` is a number with a unit,
//! `21.03.2026` and `mar/26` are dates, `S`/`Não` are booleans.

use crate::util;

/// Lowercase, no accents, trimmed, inner runs of spaces as one: the key
/// under which "São Paulo", "SAO PAULO" and "são  paulo " are one value.
pub fn fold_key(s: &str, out: &mut String) {
    out.clear();
    let mut space = false;
    for ch in s.trim().chars() {
        if ch.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        if ch.is_ascii() {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.extend(ch.to_lowercase().map(util::unaccent));
        }
    }
}

/// What people write for "no value" (on a [`fold_key`]ed cell).
pub fn is_null(key: &str) -> bool {
    matches!(
        key,
        "-" | "--"
            | "---"
            | "?"
            | "??"
            | "."
            | "na"
            | "n/a"
            | "n.a."
            | "n.a"
            | "nan"
            | "null"
            | "none"
            | "nil"
            | "#n/a"
            | "#n/d"
            | "nd"
            | "n/d"
            | "s/d"
            | "s/i"
            | "vazio"
            | "(vazio)"
            | "(em branco)"
            | "em branco"
            | "sem informacao"
            | "sem info"
            | "nao informado"
            | "nao informada"
            | "nao se aplica"
            | "undefined"
            | "missing"
            | "unknown"
            | "desconhecido"
    )
}

pub fn is_excel_error(t: &str) -> bool {
    t.starts_with('#')
        && matches!(t, "#N/A" | "#DIV/0!" | "#VALUE!" | "#REF!" | "#NAME?" | "#NUM!" | "#NULL!" | "#VALOR!" | "#NOME?" | "#REF")
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Num {
    pub v: f64,
    pub pct: bool,
    pub money: Option<&'static str>,
    /// Had a word after it: `120 m²`, `3 quartos`.
    pub unit: bool,
    /// Written with a magnitude word: `5,4 mil`, `2 mi`, `3k`.
    pub scaled: bool,
}

/// Multiplier of a magnitude word after a number.
fn magnitude(suffix: &str) -> Option<f64> {
    let mut key = String::new();
    fold_key(suffix, &mut key);
    Some(match key.trim_end_matches('.') {
        "mil" | "k" => 1e3,
        "mi" | "milhao" | "milhoes" | "mm" => 1e6,
        "bi" | "bilhao" | "bilhoes" => 1e9,
        _ => return None,
    })
}

fn money_symbol(t: &str) -> Option<&'static str> {
    if t.contains("R$") {
        Some("R$")
    } else if t.contains('$') {
        Some("US$")
    } else if t.contains('€') {
        Some("€")
    } else if t.contains('£') {
        Some("£")
    } else {
        None
    }
}

const CURRENCY_CODES: [(&str, &str); 4] = [("BRL", "R$"), ("USD", "US$"), ("EUR", "€"), ("GBP", "£")];

fn is_unit(s: &str) -> bool {
    s.chars().count() <= 12
        && s.chars().any(|c| c.is_alphabetic() || c == '$' || c == '€' || c == '£')
        && s.chars().all(|c| c.is_alphabetic() || matches!(c, '²' | '³' | '/' | '.' | '$' | '€' | '£' | ' '))
}

/// Whether the thousands separators in `s` (digits and separators, maybe a
/// currency before) are where they should be: "1.234.567" yes, "10.0.0.1" no.
fn plausible_grouping(s: &str) -> bool {
    let s = s.trim_start_matches(|c: char| !c.is_ascii_digit());
    let (dots, commas) = (s.matches('.').count(), s.matches(',').count());
    let thousands = match (dots, commas) {
        (0, 0) => return true,
        (_, 0) if dots > 1 => '.',
        (0, _) if commas > 1 => ',',
        (_, 0) | (0, _) => return true,
        _ => {
            if s.rfind('.') > s.rfind(',') {
                ','
            } else {
                '.'
            }
        }
    };
    let decimal = if thousands == '.' { ',' } else { '.' };
    let int = s.split(decimal).next().unwrap_or(s);
    let mut groups = int.split(thousands);
    let first = groups.next().unwrap_or("");
    (1..=3).contains(&first.len()) && groups.all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()))
}

/// A number as exports write them. `dc` says how to read a lone comma.
/// "3,30767E+43": a long number (a key, a barcode) that Excel wrote in
/// scientific notation, keeping only its first digits.
pub fn sci_cut(t: &str) -> bool {
    let Some((m, e)) = t.split_once(['E', 'e']) else { return false };
    let Ok(exp) = e.strip_prefix('+').unwrap_or(e).parse::<u32>() else { return false };
    let mut parts = m.split([',', '.']);
    let a = parts.next().unwrap_or("");
    let b = parts.next();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    exp >= 11 && a.len() == 1 && digits(a) && b.is_none_or(|b| digits(b) && b.len() <= 14) && parts.next().is_none()
}

pub fn parse_num(raw: &str, dc: bool) -> Option<Num> {
    let t = raw.trim();
    // Accounting format writes zero as a dash after the currency: "R$ -".
    if let Some(m) = money_symbol(t)
        && t.len() <= 12
        && matches!(t.replace(m, "").replace('$', "").trim(), "-" | "–")
    {
        return Some(Num { v: 0.0, pct: false, money: Some(m), unit: false, scaled: false });
    }
    if t.is_empty() || t.len() > 40 || !t.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    let owned;
    let mut t: &str = if t.is_ascii() {
        t
    } else {
        owned = t.replace(['\u{a0}', '\u{202f}', '\u{2009}'], " ").replace('\u{2212}', "-");
        owned.trim()
    };
    // Excel's mark for "number kept as text": '0123.
    if let Some(rest) = t.strip_prefix('\'')
        && rest.starts_with(|c: char| c.is_ascii_digit() || c == '-')
    {
        t = rest;
    }
    // A currency code instead of a symbol: "BRL 1.234,56", "1.234,56 BRL".
    let mut code = None;
    for (c, m) in CURRENCY_CODES {
        let up = |s: &str| s.eq_ignore_ascii_case(c);
        if let Some((a, b)) = t.split_once(' ')
            && up(a)
        {
            code = Some(m);
            t = b.trim();
        } else if let Some((a, b)) = t.rsplit_once(' ')
            && up(b)
        {
            code = Some(m);
            t = a.trim();
        }
    }
    let mut neg = false;
    if t.len() > 2 && t.starts_with('(') && t.ends_with(')') {
        neg = true;
        t = t[1..t.len() - 1].trim();
    }
    if t.len() > 1 && t.ends_with('-') && t.as_bytes()[t.len() - 2].is_ascii_digit() {
        neg = !neg;
        t = &t[..t.len() - 1];
    }
    let money = money_symbol(t).or(code);
    let last = t.rfind(|c: char| c.is_ascii_digit())?;
    let (core, suffix) = (&t[..=last], t[last + 1..].trim());
    let (mut pct, mut unit) = (false, false);
    let mut times = 1.0;
    if !suffix.is_empty() {
        if suffix == "%" {
            pct = true;
        } else if let Some(m) = magnitude(suffix) {
            times = m;
        } else if is_unit(suffix) {
            unit = money_symbol(suffix).is_none();
        } else {
            return None;
        }
    }
    // A currency written after the number ("10,00 R$") has been split off;
    // one before it is util's to strip.
    if !plausible_grouping(core) {
        return None;
    }
    let v = util::parse_number(core, dc).or_else(|| {
        // "1 234,56": groups of three split by spaces.
        let body = core.trim_start_matches(|c: char| !c.is_ascii_digit() && c != '-');
        let mut parts = body.split(' ');
        let first = parts.next()?;
        let rest: Vec<&str> = parts.collect();
        if rest.is_empty() || first.is_empty() || first.len() > 3 {
            return None;
        }
        if rest[..rest.len() - 1].iter().any(|p| p.len() != 3) {
            return None;
        }
        let joined: String = std::iter::once(first).chain(rest.iter().copied()).collect();
        util::parse_number(&joined, dc)
    })?;
    let v = v * times;
    Some(Num { v: if neg { -v } else { v }, pct, money, unit, scaled: times != 1.0 })
}

/// Which way a column writes its decimals, judged from values that tell.
#[derive(Debug, Clone, Copy, Default)]
pub struct NumEvidence {
    pub comma: u32,
    pub dot: u32,
}

impl NumEvidence {
    pub fn add(&mut self, t: &str) {
        let s: String = t.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == ',').collect();
        let (dots, commas) = (s.matches('.').count(), s.matches(',').count());
        let after = |p: usize| s.len() - p - 1;
        match (s.rfind('.'), s.rfind(',')) {
            (Some(d), Some(c)) => {
                if c > d {
                    self.comma += 1
                } else {
                    self.dot += 1
                }
            }
            (None, Some(c)) => {
                if commas > 1 {
                    self.dot += 1
                } else if after(c) != 3 {
                    self.comma += 1
                }
            }
            (Some(d), None) => {
                if dots > 1 {
                    self.comma += 1
                } else if after(d) != 3 {
                    self.dot += 1
                }
            }
            (None, None) => {}
        }
    }

    pub fn decimal_comma(&self, default: bool) -> bool {
        match self.comma.cmp(&self.dot) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal => default,
        }
    }

    /// Both ways in real numbers, the lesser in at least 2% of them.
    pub fn mixed(&self) -> bool {
        let (lo, n) = (self.comma.min(self.dot), self.comma + self.dot);
        lo >= 2 && lo * 50 >= n
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// 2026-03-21, with or without a time.
    Iso,
    /// 21/03/2026 or 03/21/2026.
    Slash,
    /// 21-03-2026
    Dash,
    /// 21.03.2026
    Dot,
    /// 2026/03/21
    YearFirst,
    /// 2026-03
    YearMonth,
    /// 21 de março de 2026, mar/26, Mar 21, 2026
    Named,
    /// 10:30
    Time,
}

pub const SHAPES: [Shape; 8] =
    [Shape::Iso, Shape::Slash, Shape::Dash, Shape::Dot, Shape::YearFirst, Shape::YearMonth, Shape::Named, Shape::Time];

impl Shape {
    pub fn index(self) -> usize {
        SHAPES.iter().position(|s| *s == self).unwrap_or(0)
    }

    pub fn example(self) -> &'static str {
        match self {
            Shape::Iso => "2026-03-21",
            Shape::Slash => "21/03/2026",
            Shape::Dash => "21-03-2026",
            Shape::Dot => "21.03.2026",
            Shape::YearFirst => "2026/03/21",
            Shape::YearMonth => "2026-03",
            Shape::Named => "21 de março de 2026",
            Shape::Time => "10:30",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DateParse {
    Ok { serial: f64, time: bool, shape: Shape },
    /// Shaped like a date but impossible: 00/00/0000, 31/02/2026.
    Invalid,
    No,
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn year_of(s: &str) -> Option<i64> {
    let y: i64 = s.parse().ok()?;
    match s.len() {
        4 => Some(y),
        2 => Some(y + if y < 70 { 2000 } else { 1900 }),
        _ => None,
    }
}

pub fn month_word(w: &str) -> Option<u32> {
    const FULL: [&str; 25] = [
        "janeiro", "fevereiro", "marco", "abril", "maio", "junho", "julho", "agosto", "setembro", "outubro",
        "novembro", "dezembro", "january", "february", "march", "april", "june", "july", "august", "september",
        "sept", "october", "november", "december", "may",
    ];
    if w.len() < 3 || !(w.len() == 3 || FULL.contains(&w)) {
        return None;
    }
    Some(match &w[..3] {
        "jan" => 1,
        "fev" | "feb" => 2,
        "mar" => 3,
        "abr" | "apr" => 4,
        "mai" | "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "ago" | "aug" => 8,
        "set" | "sep" => 9,
        "out" | "oct" => 10,
        "nov" => 11,
        "dez" | "dec" => 12,
        _ => return None,
    })
}

fn day_serial(y: i64, m: u32, d: u32) -> DateParse {
    if y == 0 || m == 0 || d == 0 {
        return DateParse::Invalid;
    }
    match util::civil_days(y, m, d) {
        Some(days) => DateParse::Ok { serial: days as f64, time: false, shape: Shape::Slash },
        None => DateParse::Invalid,
    }
}

fn with(p: DateParse, shape: Shape, time: Option<&str>) -> DateParse {
    match p {
        DateParse::Ok { serial, .. } => match time.map(str::trim).filter(|s| !s.is_empty()) {
            None => DateParse::Ok { serial, time: false, shape },
            Some(tm) => match clock(tm) {
                Some(f) => DateParse::Ok { serial: serial + f, time: true, shape },
                None => DateParse::No,
            },
        },
        other => other,
    }
}

/// The time after a date, as a fraction of the day: "14:05", "T14:05:00Z",
/// "2:05:09 PM", "10:22:15 AM GMT-3" (Google Forms). The zone is dropped:
/// a file keeps to one.
fn clock(tm: &str) -> Option<f64> {
    let mut s = tm.trim().trim_start_matches(['T', 'h']).trim();
    if let Some((head, zone)) = s.rsplit_once(' ') {
        let z = zone.to_ascii_uppercase();
        if z.starts_with("GMT") || z.starts_with("UTC") || matches!(z.as_str(), "BRT" | "BRST" | "Z") {
            s = head.trim_end();
        }
    }
    let low = s.to_ascii_lowercase();
    let half = ["am", "a.m.", "a. m.", "pm", "p.m.", "p. m."].iter().find_map(|w| low.strip_suffix(w).map(|h| (h.trim_end().len(), w.starts_with('p'))));
    let Some((len, pm)) = half else { return util::parse_time(s) };
    let f = util::parse_time(&s[..len])?;
    let h = (f * 24.0).floor();
    if !(1.0..=12.0).contains(&h) {
        return None;
    }
    Some(match (h == 12.0, pm) {
        (true, false) => f - 0.5,
        (false, true) => f + 0.5,
        _ => f,
    })
}

/// A date, a date and time, or a time of day, as [`util::date_serial`]
/// counts them. `mdy` reads `03/04/2026` as March 4 (the column decides).
pub fn parse_date(raw: &str, mdy: bool) -> DateParse {
    let t = raw.trim();
    let b = t.as_bytes();
    if b.len() < 4 || b.len() > 40 {
        return DateParse::No;
    }
    let bdigits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    if b[0].is_ascii_digit() {
        if b.len() >= 10 && b[4] == b'-' && b[7] == b'-' && bdigits(0..4) && bdigits(5..7) && bdigits(8..10) {
            if b.len() > 10 && !matches!(b[10], b'T' | b' ') {
                return DateParse::No;
            }
            return match util::date_serial(t) {
                Some(serial) => DateParse::Ok { serial, time: b.len() > 10, shape: Shape::Iso },
                None => {
                    let p = day_serial(t[..4].parse().unwrap_or(0), t[5..7].parse().unwrap_or(0), t[8..10].parse().unwrap_or(0));
                    match p {
                        // "2026-03-21 2:05 PM"
                        DateParse::Ok { .. } if b.len() > 10 => with(p, Shape::Iso, Some(&t[10..])),
                        DateParse::Invalid => p,
                        _ => DateParse::No,
                    }
                }
            };
        }
        if b.len() == 7 && b[4] == b'-' && bdigits(0..4) && bdigits(5..7) {
            return match day_serial(t[..4].parse().unwrap_or(0), t[5..].parse().unwrap_or(0), 1) {
                DateParse::Ok { serial, .. } => DateParse::Ok { serial, time: false, shape: Shape::YearMonth },
                _ => DateParse::No,
            };
        }
        // "03/2026": a month, as reports name them.
        if let Some((m, y)) = t.split_once('/')
            && matches!(m.len(), 1 | 2)
            && y.len() == 4
            && digits(m)
            && digits(y)
        {
            return match day_serial(y.parse().unwrap_or(0), m.parse().unwrap_or(0), 1) {
                DateParse::Ok { serial, .. } => DateParse::Ok { serial, time: false, shape: Shape::YearMonth },
                _ => DateParse::No,
            };
        }
        let (date, time) = match t.split_once([' ', 'T']) {
            Some((d, tm)) => (d, Some(tm)),
            None => (t, None),
        };
        for (sep, shape) in [('/', Shape::Slash), ('-', Shape::Dash), ('.', Shape::Dot)] {
            let parts: Vec<&str> = date.split(sep).collect();
            if parts.len() != 3 || !parts.iter().all(|p| digits(p)) {
                continue;
            }
            let (l0, l1, l2) = (parts[0].len(), parts[1].len(), parts[2].len());
            if l0 == 4 && l1 <= 2 && l2 <= 2 {
                // "8471.30.12" is a product code (NCM), not the 30th month of 8471.
                let y: i64 = parts[0].parse().unwrap_or(0);
                if !(1800..=2200).contains(&y) {
                    return DateParse::No;
                }
                let p = day_serial(y, parts[1].parse().unwrap_or(0), parts[2].parse().unwrap_or(0));
                return with(p, Shape::YearFirst, time);
            }
            if l0 > 2 || l1 > 2 || !matches!(l2, 2 | 4) {
                return DateParse::No;
            }
            let (a, m): (u32, u32) = (parts[0].parse().unwrap_or(0), parts[1].parse().unwrap_or(0));
            let Some(y) = year_of(parts[2]) else { return DateParse::No };
            let (d, m) = if a > 12 || m > 12 {
                if a > 12 { (a, m) } else { (m, a) }
            } else if mdy {
                (m, a)
            } else {
                (a, m)
            };
            // A dotted "1.234.5" is a number, not a date.
            if sep == '.' && l2 != 4 {
                return DateParse::No;
            }
            return with(day_serial(y, m, d), shape, time);
        }
        if time.is_none() && t.contains(':') && !t.contains(['/', '-', '.']) {
            return match util::parse_time(t) {
                Some(f) if t.split(':').next().is_some_and(|h| h.len() <= 2) => {
                    DateParse::Ok { serial: f, time: true, shape: Shape::Time }
                }
                _ => DateParse::No,
            };
        }
    }
    if !b[0].is_ascii_alphanumeric() {
        return DateParse::No;
    }
    // Month names: "21 de março de 2026", "mar/26", "Mar 21, 2026".
    let mut key = String::new();
    fold_key(t, &mut key);
    let words: Vec<&str> = key
        .split([' ', '/', '-', ',', '.'])
        .filter(|w| !w.is_empty() && *w != "de" && *w != "of")
        .collect();
    if words.len() < 2 || words.len() > 3 || !words.iter().any(|w| w.bytes().all(|b| b.is_ascii_alphabetic())) {
        return DateParse::No;
    }
    let num = |w: &str| digits(w).then(|| w.parse::<u32>().ok()).flatten();
    let named = |y: Option<i64>, m: u32, d: u32| match y {
        Some(y) => match day_serial(y, m, d) {
            DateParse::Ok { serial, .. } => DateParse::Ok { serial, time: false, shape: Shape::Named },
            other => other,
        },
        None => DateParse::No,
    };
    match words.as_slice() {
        [d, m, y] if d.len() <= 2 => match (num(d), month_word(m)) {
            (Some(d), Some(m)) => named(year_of(y), m, d),
            _ => DateParse::No,
        },
        [m, d, y] if y.len() == 4 => match (month_word(m), num(d)) {
            (Some(m), Some(d)) => named(year_of(y), m, d),
            _ => DateParse::No,
        },
        [m, y] => match month_word(m) {
            Some(m) if digits(y) => named(year_of(y), m, 1),
            _ => DateParse::No,
        },
        _ => DateParse::No,
    }
}

/// Booleans as people write them (on a [`fold_key`]ed cell).
pub fn bool_word(key: &str) -> Option<bool> {
    match key {
        "true" | "verdadeiro" | "sim" | "s" | "yes" | "y" | "v" => Some(true),
        "false" | "falso" | "nao" | "n" | "no" | "f" => Some(false),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    Email,
    Url,
    Phone,
    Cpf,
    Cnpj,
    Cep,
    Uuid,
    Ip,
}

pub const PATTERNS: [Pattern; 8] =
    [Pattern::Email, Pattern::Url, Pattern::Phone, Pattern::Cpf, Pattern::Cnpj, Pattern::Cep, Pattern::Uuid, Pattern::Ip];

impl Pattern {
    pub fn index(self) -> usize {
        PATTERNS.iter().position(|p| *p == self).unwrap_or(0)
    }

    pub fn label(self) -> &'static str {
        match self {
            Pattern::Email => "e-mail",
            Pattern::Url => "link",
            Pattern::Phone => "telefone",
            Pattern::Cpf => "CPF",
            Pattern::Cnpj => "CNPJ",
            Pattern::Cep => "CEP",
            Pattern::Uuid => "UUID",
            Pattern::Ip => "IP",
        }
    }
}

fn check_digits(d: &[u32], weights: &[u32]) -> u32 {
    let s: u32 = d.iter().zip(weights).map(|(a, b)| a * b).sum();
    let r = s % 11;
    if r < 2 { 0 } else { 11 - r }
}

/// Valid CPF check digits (11 digits, not all equal).
pub fn cpf_valid(digits: &str) -> bool {
    let d: Vec<u32> = digits.chars().filter_map(|c| c.to_digit(10)).collect();
    if d.len() != 11 || d.iter().all(|&x| x == d[0]) {
        return false;
    }
    check_digits(&d[..9], &[10, 9, 8, 7, 6, 5, 4, 3, 2]) == d[9]
        && check_digits(&d[..10], &[11, 10, 9, 8, 7, 6, 5, 4, 3, 2]) == d[10]
}

/// Valid CNPJ check digits.
pub fn cnpj_valid(digits: &str) -> bool {
    let d: Vec<u32> = digits.chars().filter_map(|c| c.to_digit(10)).collect();
    if d.len() != 14 || d.iter().all(|&x| x == d[0]) {
        return false;
    }
    check_digits(&d[..12], &[5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]) == d[12]
        && check_digits(&d[..13], &[6, 5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]) == d[13]
}

fn shaped(t: &str, shape: &str) -> bool {
    t.len() == shape.len()
        && t.bytes().zip(shape.bytes()).all(|(a, s)| if s == b'9' { a.is_ascii_digit() } else { a == s })
}

/// The kind of code a cell holds, if it is one. CPF and CNPJ need their
/// punctuation or valid check digits.
pub fn pattern(t: &str) -> Option<Pattern> {
    let b = t.as_bytes();
    let n = b.len();
    if !(7..=254).contains(&n) {
        return None;
    }
    if let Some(at) = t.find('@') {
        let (user, host) = (&t[..at], &t[at + 1..]);
        let ok = !user.is_empty()
            && host.contains('.')
            && !host.starts_with('.')
            && !host.ends_with('.')
            && !t.contains(char::is_whitespace)
            && !host.contains('@');
        return ok.then_some(Pattern::Email);
    }
    if t.starts_with("http://") || t.starts_with("https://") || t.starts_with("www.") {
        return Some(Pattern::Url);
    }
    if n == 36 && [8, 13, 18, 23].iter().all(|&i| b[i] == b'-') {
        let hex = b.iter().enumerate().all(|(i, c)| [8, 13, 18, 23].contains(&i) || c.is_ascii_hexdigit());
        return hex.then_some(Pattern::Uuid);
    }
    if shaped(t, "999.999.999-99") {
        return Some(Pattern::Cpf);
    }
    if shaped(t, "99.999.999/9999-99") {
        return Some(Pattern::Cnpj);
    }
    if shaped(t, "99999-999") {
        return Some(Pattern::Cep);
    }
    if digits(t) {
        return match n {
            11 if cpf_valid(t) => Some(Pattern::Cpf),
            14 if cnpj_valid(t) => Some(Pattern::Cnpj),
            _ => None,
        };
    }
    let parts: Vec<&str> = t.split('.').collect();
    if parts.len() == 4 && parts.iter().all(|p| (1..=3).contains(&p.len()) && digits(p) && p.parse::<u32>().is_ok_and(|v| v <= 255)) {
        return Some(Pattern::Ip);
    }
    if b.iter().all(|c| c.is_ascii_digit() || matches!(c, b'(' | b')' | b'-' | b' ' | b'+')) {
        let d = b.iter().filter(|c| c.is_ascii_digit()).count();
        let marked = t.contains(['(', '-', ' ']) || t.starts_with('+');
        if marked && (10..=13).contains(&d) {
            return Some(Pattern::Phone);
        }
    }
    None
}

/// Undoes UTF-8 read as Windows-1252: "SÃ£o Paulo" → "São Paulo". None when
/// the text does not come back as valid UTF-8 (or does not change).
pub fn unmojibake(t: &str) -> Option<String> {
    const CP1252: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•',
        '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    let mut bytes = Vec::with_capacity(t.len());
    for c in t.chars() {
        let u = c as u32;
        if u <= 0xFF {
            bytes.push(u as u8);
        } else if let Some(i) = CP1252.iter().position(|&x| x == c) {
            bytes.push(0x80 + i as u8);
        } else {
            return None;
        }
    }
    let s = String::from_utf8(bytes).ok()?;
    (s != t).then_some(s)
}

/// Mangled accents from reading UTF-8 as Latin-1 ("SÃ£o") or bytes that
/// could not be decoded at all.
pub fn mojibake(t: &str) -> bool {
    if t.is_ascii() {
        return false;
    }
    if t.contains('\u{FFFD}') {
        return true;
    }
    let mut prev = ' ';
    for c in t.chars() {
        if (prev == 'Ã' || prev == 'Â') && ('\u{80}'..='\u{BF}').contains(&c) {
            return true;
        }
        if prev == 'Ã' && matches!(c, '£' | '§' | '©' | '¡' | 'ª' | '³' | '­' | 'º' | 'µ' | '¢' | '´' | 'ƒ') {
            return true;
        }
        prev = c;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(s: &str, dc: bool) -> Option<f64> {
        parse_num(s, dc).map(|n| n.v)
    }

    #[test]
    fn reads_numbers_from_real_exports() {
        assert_eq!(num("5,4 mil", true), Some(5400.0));
        assert_eq!(num("R$ 2 mi", true), Some(2e6));
        assert_eq!(num("3.5k", false), Some(3500.0));
        assert_eq!(parse_num("R$ -", true).map(|n| (n.v, n.money)), Some((0.0, Some("R$"))));
        assert_eq!(parse_num(" R$  -   ", true).map(|n| n.v), Some(0.0));
        assert!(parse_num("-", true).is_none());
        assert_eq!(parse_num("'0123", true).map(|n| n.v), Some(123.0));
        assert!(sci_cut("3,30767E+43") && sci_cut("7.89123E+12") && !sci_cut("1,5E+3") && !sci_cut("ERRO"));
        assert_eq!(parse_num("1.234,56 BRL", true).map(|n| (n.v, n.money)), Some((1234.56, Some("R$"))));
        assert_eq!(parse_num("USD 10.50", false).map(|n| (n.v, n.money)), Some((10.5, Some("US$"))));
        assert_eq!(num("R$ 1.234,56", true), Some(1234.56));
        assert_eq!(num("1.234,56", false), Some(1234.56));
        assert_eq!(num("1,234.56", true), Some(1234.56));
        assert_eq!(num("$1,249.00", false), Some(1249.0));
        assert_eq!(num("75,69-", true), Some(-75.69));
        assert_eq!(num("(150,00)", true), Some(-150.0));
        assert_eq!(num("−12", true), Some(-12.0));
        assert_eq!(num("1 234,56", true), Some(1234.56));
        assert_eq!(num("1\u{a0}234,56", true), Some(1234.56));
        assert_eq!(num("10,00 R$", true), Some(10.0));
        let m2 = parse_num("68 m²", true).unwrap();
        assert_eq!((m2.v, m2.unit), (68.0, true));
        assert_eq!(num("3 quartos", true), Some(3.0));
        let p = parse_num("12,5%", true).unwrap();
        assert_eq!((p.v, p.pct), (12.5, true));
        assert_eq!(parse_num("R$ 10", true).unwrap().money, Some("R$"));
        assert_eq!(parse_num("$59.99", false).unwrap().money, Some("US$"));
    }

    #[test]
    fn leaves_codes_and_text_alone() {
        for s in ["192.168.0.1", "1.2.3", "PV-050000", "S01", "2026-07-05", "01310-100", "Rua 25 de Março", "Item 3", "10:30", "(11) 98765-4321", "Consulte", "AUS"] {
            assert_eq!(num(s, true), None, "{s}");
        }
    }

    #[test]
    fn judges_decimal_separator_per_column() {
        let mut e = NumEvidence::default();
        for s in ["1.234,56", "12,5", "1.000"] {
            e.add(s);
        }
        assert!(e.decimal_comma(false));
        let mut e = NumEvidence::default();
        for s in ["1,234.56", "12.5", "1,000"] {
            e.add(s);
        }
        assert!(!e.decimal_comma(true));
        let mut e = NumEvidence::default();
        e.add("1,000");
        assert!(e.decimal_comma(true), "ambiguous keeps the default");
    }

    fn date(s: &str, mdy: bool) -> Option<(i64, u32, u32)> {
        match parse_date(s, mdy) {
            DateParse::Ok { serial, .. } => Some(super::super::fmt::ymd(serial)),
            _ => None,
        }
    }

    #[test]
    fn reads_dates_in_many_shapes() {
        let d = Some((2026, 3, 21));
        for s in ["2026-03-21", "21/03/2026", "21/3/26", "21-03-2026", "21.03.2026", "2026/03/21", "21 de março de 2026", "21 mar 2026", "Mar 21, 2026", "2026-03-21T10:00:00Z", "21/03/2026 10:31:22"] {
            assert_eq!(date(s, false), d, "{s}");
        }
        assert_eq!(date("03/04/2026", false), Some((2026, 4, 3)));
        assert_eq!(date("03/04/2026", true), Some((2026, 3, 4)));
        let at = |s: &str| match parse_date(s, false) {
            DateParse::Ok { serial, time: true, .. } => Some((serial.fract() * 1440.0).round() as u32),
            _ => None,
        };
        assert_eq!(at("2026/03/21 10:22:15 PM GMT-3"), Some(22 * 60 + 22));
        assert_eq!(at("21/03/2026 12:05 AM"), Some(5));
        assert_eq!(at("21/03/2026 12:05 p.m."), Some(12 * 60 + 5));
        assert_eq!(at("2026-03-21 9:00 am"), Some(9 * 60));
        assert_eq!(at("21/03/2026 14:05 PM"), None, "no 14 o'clock in the afternoon");
        assert_eq!(date("03/21/2026", false), d, "a month above 12 settles it");
        assert_eq!(date("mar/26", false), Some((2026, 3, 1)));
        assert_eq!(date("2026-03", false), Some((2026, 3, 1)));
        assert_eq!(date("03/2026", false), Some((2026, 3, 1)));
        assert_eq!(parse_date("8471.30.12", false), DateParse::No);
        assert_eq!(date("13/2026", false), None);
        assert_eq!(parse_date("00/00/0000", false), DateParse::Invalid);
        assert_eq!(parse_date("31/02/2026", false), DateParse::Invalid);
        for s in ["1.234.567", "12,5", "São Paulo", "maior 2026", "2026"] {
            assert_eq!(date(s, false), None, "{s}");
        }
    }

    #[test]
    fn repairs_mangled_accents() {
        assert_eq!(unmojibake("SÃ£o Paulo").as_deref(), Some("São Paulo"));
        assert_eq!(unmojibake("Ribeirão Preto"), None);
        assert_eq!(unmojibake("AÃ‡ÃƒO").as_deref(), Some("AÇÃO"));
        assert!(mojibake("SÃ£o Paulo") && !mojibake("São Paulo"));
    }

    #[test]
    fn spots_codes() {
        assert_eq!(pattern("ana.souza@empresa.com.br"), Some(Pattern::Email));
        assert_eq!(pattern("ana.souzaempresa.com.br"), None);
        assert_eq!(pattern("529.982.247-25"), Some(Pattern::Cpf));
        assert_eq!(pattern("52998224725"), Some(Pattern::Cpf));
        assert_eq!(pattern("52998224726"), None);
        assert_eq!(pattern("11.222.333/0001-81"), Some(Pattern::Cnpj));
        assert_eq!(pattern("01310-100"), Some(Pattern::Cep));
        assert_eq!(pattern("(11) 98765-4321"), Some(Pattern::Phone));
        assert_eq!(pattern("10.0.0.1"), Some(Pattern::Ip));
        assert_eq!(pattern("3f2504e0-4f89-11d3-9a0c-0305e82c3301"), Some(Pattern::Uuid));
        assert!(cnpj_valid("11222333000181"));
    }

    #[test]
    fn folds_and_spots_nulls() {
        let mut k = String::new();
        fold_key("  SÃO   Paulo ", &mut k);
        assert_eq!(k, "sao paulo");
        for s in ["N/A", "-", "null", "NULL", "Não informado", "??"] {
            fold_key(s, &mut k);
            assert!(is_null(&k), "{s}");
        }
        fold_key("AUS", &mut k);
        assert!(!is_null(&k));
        assert!(mojibake("SÃ£o Paulo"));
        assert!(!mojibake("São Paulo"));
    }
}
