//! Filtering and sorting. A [`Query`] holds conditions on columns and an
//! optional sort; [`QueryJob`] runs it on a background thread, over every
//! core, against the source table and hands back a [`ViewTable`].
//!
//! Conditions are typed in one small language, whatever the column:
//!
//! | typed                  | keeps rows whose cell                      |
//! | ---------------------- | ------------------------------------------ |
//! | `texto`                | contains it (ignoring case and accents)    |
//! | `!texto`               | does not contain it                        |
//! | `=texto`, `!=texto`    | equals it, differs (numbers, dates by value) |
//! | `>10`, `<=31/12/2024`  | compares as number, date or text          |
//! | `=`, `!=`              | is empty, is not empty                     |
//! | `/regex/`, `!/regex/`  | matches a regular expression, or does not |
//!
//! Clauses separated by spaces must all hold when the next one starts with
//! an operator (`>=10 <=20`), and `|` separates alternatives (`=SP|=RJ`).
//! Quotes keep a value whole: `!="a | b"`.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering as Atomic};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;

use crate::data::view::ViewTable;
use crate::data::{Cell, Kind, Table};
use crate::util::{date_serial, fmt_int, fold, fold_into, looks_like_date, natural_cmp, parse_number};

/// A sort keeps a key for every row in memory; past this, filter first.
pub const SORT_MAX: usize = 20_000_000;
/// Rows a filter may keep (4 bytes each).
pub const FILTER_MAX: usize = 250_000_000;

// ---- conditions -------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Contains,
    NotContains,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Regex,
    NotRegex,
}

/// Longest first, so `!=` is not read as `!` then `=`.
const OPS: [(&str, Op); 8] = [
    ("!=", Op::Ne),
    ("<>", Op::Ne),
    ("<=", Op::Le),
    (">=", Op::Ge),
    ("=", Op::Eq),
    ("<", Op::Lt),
    (">", Op::Gt),
    ("!", Op::NotContains),
];

fn is_op_start(c: char) -> bool {
    matches!(c, '=' | '!' | '<' | '>')
}

#[derive(Debug)]
struct Clause {
    op: Op,
    /// The value as typed, and folded (lowercase, no accents).
    value: String,
    text: String,
    num: Option<f64>,
    date: Option<f64>,
    re: Option<Regex>,
}

impl Clause {
    fn new(op: Op, op_text: &str, value: &str, dc: bool) -> Result<Option<Self>, String> {
        let v = value.trim();
        if v.is_empty() {
            return match op {
                Op::Contains => Ok(None),
                Op::Lt | Op::Le | Op::Gt | Op::Ge => Err(format!("falta um valor depois de {op_text}")),
                // `=` is empty, `!=` and `!` are not empty.
                _ => Ok(Some(Self { op, value: String::new(), text: String::new(), num: None, date: None, re: None })),
            };
        }
        let date = if looks_like_date(v) { date_serial(v) } else { None };
        let num = if date.is_none() { parse_number(v, dc) } else { None };
        Ok(Some(Self { op, value: v.to_string(), text: fold(v), num, date, re: None }))
    }

    fn matches(&self, cell: &Cell<'_>, dc: bool, buf: &mut String) -> bool {
        let t = cell.text.trim();
        match self.op {
            Op::Contains => {
                fold_into(t, buf);
                buf.contains(self.text.as_str())
            }
            Op::NotContains if self.text.is_empty() => !t.is_empty(),
            Op::NotContains => {
                fold_into(t, buf);
                !buf.contains(self.text.as_str())
            }
            Op::Regex => self.re.as_ref().is_some_and(|re| re.is_match(&cell.text)),
            Op::NotRegex => !self.re.as_ref().is_some_and(|re| re.is_match(&cell.text)),
            Op::Eq => self.equals(t, dc, buf),
            Op::Ne => !self.equals(t, dc, buf),
            Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                if t.is_empty() {
                    return false;
                }
                let o = if self.date.is_some() || self.num.is_some() {
                    match self.by_value(t, dc) {
                        Some(o) => o,
                        None => return false,
                    }
                } else {
                    fold_into(t, buf);
                    natural_cmp(buf, &self.text)
                };
                match self.op {
                    Op::Lt => o.is_lt(),
                    Op::Le => o.is_le(),
                    Op::Gt => o.is_gt(),
                    _ => o.is_ge(),
                }
            }
        }
    }

    fn equals(&self, t: &str, dc: bool, buf: &mut String) -> bool {
        if self.text.is_empty() {
            return t.is_empty();
        }
        if let Some(o) = self.by_value(t, dc) {
            return o.is_eq();
        }
        fold_into(t, buf);
        *buf == self.text
    }

    /// The cell against a number or date value, when the cell is one too.
    fn by_value(&self, t: &str, dc: bool) -> Option<Ordering> {
        if let Some(d) = self.date {
            let mut c = date_serial(t)?;
            // A date without a time stands for the whole day.
            if d.fract() == 0.0 && d >= 1.0 && c >= 1.0 {
                c = c.floor();
            }
            return Some(c.total_cmp(&d));
        }
        Some(parse_number(t, dc)?.total_cmp(&self.num?))
    }
}

/// Alternatives (`|`), each a list of clauses that must all hold.
fn parse(expr: &str, dc: bool) -> Result<Vec<Vec<Clause>>, String> {
    parse_at(expr, dc, &mut Vec::new())
}

/// The alternatives of `expr`, as typed: it split at the `|`s that are not
/// inside quotes or a regular expression. Empty ones are left out.
pub fn alternatives(expr: &str) -> Vec<String> {
    let mut bars = Vec::new();
    if parse_at(expr, false, &mut bars).is_err() {
        return vec![expr.trim().to_string()];
    }
    let s: Vec<char> = expr.chars().collect();
    let mut out = Vec::new();
    let mut start = 0;
    for b in bars.into_iter().chain([s.len()]) {
        let alt: String = s[start..b].iter().collect();
        if !alt.trim().is_empty() {
            out.push(alt.trim().to_string());
        }
        start = b + 1;
    }
    out
}

/// [`parse`], noting where each `|` between alternatives is (in chars).
fn parse_at(expr: &str, dc: bool, bars: &mut Vec<usize>) -> Result<Vec<Vec<Clause>>, String> {
    let s: Vec<char> = expr.chars().collect();
    let n = s.len();
    let (mut alts, mut cur) = (Vec::new(), Vec::new());
    let mut i = 0;
    loop {
        while i < n && s[i].is_whitespace() {
            i += 1;
        }
        if i >= n {
            break;
        }
        if s[i] == '|' {
            alts.push(std::mem::take(&mut cur));
            bars.push(i);
            i += 1;
            continue;
        }
        let ahead: String = s[i..(i + 2).min(n)].iter().collect();
        let (mut op, mut op_text) = (Op::Contains, "");
        for (text, o) in OPS {
            if ahead.starts_with(text) {
                (op, op_text) = (o, text);
                i += text.len();
                break;
            }
        }
        while i < n && s[i] == ' ' {
            i += 1;
        }
        if matches!(op, Op::Contains | Op::NotContains) && s.get(i) == Some(&'/') {
            i += 1;
            let mut pat = String::new();
            while i < n && s[i] != '/' {
                if s[i] == '\\' && s.get(i + 1) == Some(&'/') {
                    pat.push('/');
                    i += 2;
                } else {
                    pat.push(s[i]);
                    i += 1;
                }
            }
            i += 1;
            let re = Regex::new(&format!("(?i){pat}")).map_err(|_| "expressão regular inválida".to_string())?;
            let op = if op == Op::Contains { Op::Regex } else { Op::NotRegex };
            cur.push(Clause { op, value: String::new(), text: String::new(), num: None, date: None, re: Some(re) });
            continue;
        }
        let mut value = String::new();
        if s.get(i) == Some(&'"') {
            i += 1;
            while i < n {
                if s[i] == '"' {
                    if s.get(i + 1) == Some(&'"') {
                        value.push('"');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                value.push(s[i]);
                i += 1;
            }
        } else {
            // A value runs on, spaces and all, until `|` or a space before
            // the next operator.
            while i < n && s[i] != '|' {
                if s[i].is_whitespace() {
                    let mut j = i;
                    while j < n && s[j].is_whitespace() {
                        j += 1;
                    }
                    if j >= n || s[j] == '|' || is_op_start(s[j]) {
                        break;
                    }
                }
                value.push(s[i]);
                i += 1;
            }
        }
        if let Some(c) = Clause::new(op, op_text, &value, dc)? {
            cur.push(c);
        }
    }
    alts.push(cur);
    alts.retain(|a| !a.is_empty());
    Ok(alts)
}

/// Values compared for equality all at once: `=a|=b|…` or `!=a !=b …`, as
/// the column menu writes them for a list of values. Answers as testing
/// [`Clause::equals`] against each would, in one lookup.
#[derive(Debug, Default)]
struct ValueSet {
    /// `=` alone: the empty cell.
    empty: bool,
    /// Folded values that are neither numbers nor dates.
    texts: HashSet<String>,
    /// Numbers, by value; their text for cells that are not numbers.
    nums: HashSet<u64>,
    num_texts: HashSet<String>,
    /// Dates with a time, exactly; whole days, for any time that day; their
    /// text for cells that are not dates.
    instants: HashSet<u64>,
    days: HashSet<i64>,
    date_texts: HashSet<String>,
}

/// Sets pay off from this many values.
const SET_MIN: usize = 4;

impl ValueSet {
    fn of<'a>(clauses: impl Iterator<Item = &'a Clause>) -> Self {
        let mut s = Self::default();
        for c in clauses {
            if c.text.is_empty() {
                s.empty = true;
            } else if let Some(d) = c.date {
                if d.fract() == 0.0 && d >= 1.0 {
                    s.days.insert(d as i64);
                } else {
                    s.instants.insert(d.to_bits());
                }
                s.date_texts.insert(c.text.clone());
            } else if let Some(n) = c.num {
                s.nums.insert(n.to_bits());
                s.num_texts.insert(c.text.clone());
            } else {
                s.texts.insert(c.text.clone());
            }
        }
        s
    }

    fn contains(&self, cell: &Cell<'_>, dc: bool, buf: &mut String) -> bool {
        let t = cell.text.trim();
        if t.is_empty() {
            return self.empty;
        }
        fold_into(t, buf);
        if self.texts.contains(buf.as_str()) {
            return true;
        }
        if !self.nums.is_empty() {
            match parse_number(t, dc) {
                Some(v) if self.nums.contains(&v.to_bits()) => return true,
                Some(_) => {}
                None if self.num_texts.contains(buf.as_str()) => return true,
                None => {}
            }
        }
        if !self.days.is_empty() || !self.instants.is_empty() {
            match date_serial(t) {
                Some(c) => {
                    if self.instants.contains(&c.to_bits()) || (c >= 1.0 && self.days.contains(&(c.floor() as i64))) {
                        return true;
                    }
                }
                None if self.date_texts.contains(buf.as_str()) => return true,
                None => {}
            }
        }
        false
    }
}

/// Clauses that must all hold. Four or more `!=` become one set lookup.
struct Alt {
    clauses: Vec<Clause>,
    not_in: Option<ValueSet>,
}

/// A condition on one column.
#[derive(Clone)]
pub struct Filter {
    pub col: usize,
    /// What the user typed.
    pub expr: String,
    /// How the column menu wrote it, to open it again as it was.
    pub menu: Option<Arc<crate::colmenu::Spec>>,
    alts: Arc<Vec<Alt>>,
    /// `=a|=b|…` with many values: one lookup instead of `alts`.
    any_of: Option<Arc<ValueSet>>,
}

impl Filter {
    /// None when `expr` asks for nothing (it is blank).
    pub fn new(col: usize, expr: &str, decimal_comma: bool) -> Result<Option<Self>, String> {
        let alts = parse(expr, decimal_comma)?;
        if alts.is_empty() {
            return Ok(None);
        }
        let all_equal = alts.len() >= SET_MIN && alts.iter().all(|a| a.len() == 1 && a[0].op == Op::Eq);
        let any_of = all_equal.then(|| Arc::new(ValueSet::of(alts.iter().map(|a| &a[0]))));
        let alts = alts
            .into_iter()
            .map(|clauses| {
                if clauses.iter().filter(|c| c.op == Op::Ne).count() < SET_MIN {
                    return Alt { clauses, not_in: None };
                }
                let (ne, rest): (Vec<Clause>, Vec<Clause>) = clauses.into_iter().partition(|c| c.op == Op::Ne);
                Alt { clauses: rest, not_in: Some(ValueSet::of(ne.iter())) }
            })
            .collect();
        Ok(Some(Self { col, expr: expr.trim().to_string(), menu: None, alts: Arc::new(alts), any_of }))
    }

    /// The values of `=a|=b|…` (Some((true, …))) or `!=a !=b …` (Some((false,
    /// …))): a pick of values, as ⌥⌘F writes them.
    pub fn as_values(&self) -> Option<(bool, Vec<String>)> {
        let alts = parse(&self.expr, false).ok()?;
        if alts.iter().all(|a| a.len() == 1 && a[0].op == Op::Eq) {
            return Some((true, alts.iter().map(|a| a[0].value.clone()).collect()));
        }
        match alts.as_slice() {
            [one] if one.iter().all(|c| c.op == Op::Ne) => Some((false, one.iter().map(|c| c.value.clone()).collect())),
            _ => None,
        }
    }

    pub fn matches(&self, cell: &Cell<'_>, dc: bool, buf: &mut String) -> bool {
        if let Some(set) = &self.any_of {
            return set.contains(cell, dc, buf);
        }
        self.alts.iter().any(|a| {
            a.clauses.iter().all(|c| c.matches(cell, dc, buf))
                && a.not_in.as_ref().is_none_or(|s| !s.contains(cell, dc, buf))
        })
    }
}

impl PartialEq for Filter {
    fn eq(&self, o: &Self) -> bool {
        self.col == o.col && self.expr == o.expr
    }
}

impl std::fmt::Debug for Filter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Filter({}, {:?})", self.col, self.expr)
    }
}

/// `value` as typed after an operator, quoted if it would not read back
/// as itself.
pub fn quote(v: &str) -> String {
    let v = v.trim();
    let risky = v.contains(['|', '"']) || v.split_whitespace().skip(1).any(|w| w.starts_with(is_op_start));
    if risky { format!("\"{}\"", v.replace('"', "\"\"")) } else { v.to_string() }
}

/// The condition "equals this cell".
pub fn equals_expr(value: &str) -> String {
    format!("={}", quote(value))
}

/// The condition "differs from this cell".
pub fn differs_expr(value: &str) -> String {
    format!("!={}", quote(value))
}

// ---- the query --------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub col: usize,
    pub desc: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    /// Rows on top (the header) that are neither filtered nor sorted.
    pub pinned: usize,
    /// All must hold. A column may have several.
    pub filters: Vec<Filter>,
    pub sort: Option<Sort>,
}

impl Query {
    pub fn is_empty(&self) -> bool {
        self.filters.is_empty() && self.sort.is_none()
    }

    pub fn is_filtered(&self, col: usize) -> bool {
        self.filters.iter().any(|f| f.col == col)
    }

    /// The columns the query reads, as a range.
    fn columns(&self) -> Option<(usize, usize)> {
        let cols = self.filters.iter().map(|f| f.col).chain(self.sort.map(|s| s.col));
        let (lo, hi) = cols.fold(None, |acc: Option<(usize, usize)>, c| {
            Some(acc.map_or((c, c), |(l, h)| (l.min(c), h.max(c))))
        })?;
        Some((lo, hi + 1))
    }
}

// ---- sort keys --------------------------------------------------------------

// Numbers and dates, then text, booleans, errors and empty cells, in both
// directions: descending reverses values within a kind, so the column's
// real values stay on top and stray text or #N/A stays at the bottom.
const NUM: u8 = 0;
const TEXT: u8 = 1;
const BOOL: u8 = 2;
const ERROR: u8 = 3;
const EMPTY: u8 = 4;
/// Bytes of folded text kept per key; longer values tie past it.
const KEY_TEXT: usize = 64;

#[derive(Clone, Copy)]
struct Key {
    num: f64,
    /// Folded text in the part's arena.
    start: u32,
    len: u8,
    class: u8,
}

fn make_key(cell: &Cell<'_>, dc: bool, arena: &mut String, buf: &mut String) -> Key {
    let t = cell.text.trim();
    let num = match cell.kind {
        Kind::Empty => return Key { num: 0.0, start: 0, len: 0, class: EMPTY },
        Kind::Number => parse_number(t, dc),
        Kind::Date => date_serial(t),
        _ => None,
    };
    if let Some(num) = num {
        return Key { num, start: 0, len: 0, class: NUM };
    }
    let class = match cell.kind {
        Kind::Bool => BOOL,
        Kind::Error => ERROR,
        _ => TEXT,
    };
    fold_into(t, buf);
    let mut end = buf.len().min(KEY_TEXT);
    while !buf.is_char_boundary(end) {
        end -= 1;
    }
    let start = arena.len() as u32;
    arena.push_str(&buf[..end]);
    Key { num: 0.0, start, len: end as u8, class }
}

fn key_text<'a>(k: &Key, arena: &'a str) -> &'a str {
    &arena[k.start as usize..k.start as usize + k.len as usize]
}

fn cmp_keys(a: &Key, aa: &str, b: &Key, ba: &str, desc: bool) -> Ordering {
    a.class.cmp(&b.class).then_with(|| {
        let o = match a.class {
            NUM => a.num.total_cmp(&b.num),
            EMPTY => Ordering::Equal,
            _ => natural_cmp(key_text(a, aa), key_text(b, ba)),
        };
        if desc { o.reverse() } else { o }
    })
}

/// Ties keep file order.
fn cmp_items(a: &(Key, u32), aa: &str, b: &(Key, u32), ba: &str, desc: bool) -> Ordering {
    cmp_keys(&a.0, aa, &b.0, ba, desc).then(a.1.cmp(&b.1))
}

// ---- running it -------------------------------------------------------------

const WAITING: u8 = 0;
const SCANNING: u8 = 1;
const SORTING: u8 = 2;

#[derive(Default)]
struct Shared {
    cancel: AtomicBool,
    phase: AtomicU8,
    /// Rows scanned, of `total`.
    done: AtomicUsize,
    total: AtomicUsize,
    result: Mutex<Option<Result<Arc<dyn Table>, String>>>,
}

impl Shared {
    fn cancelled(&self) -> bool {
        self.cancel.load(Atomic::Relaxed)
    }
}

/// What a running query is doing.
#[derive(Debug, Clone, Copy)]
pub enum Stage {
    /// Waiting for the file's rows to be counted.
    Indexing(f32),
    Scanning(f32),
    Sorting,
}

pub struct QueryJob {
    pub query: Query,
    /// Keep the cursor on the same record when done, rather than going to the top.
    pub keep_cursor: bool,
    shared: Arc<Shared>,
    base: Arc<dyn Table>,
}

impl QueryJob {
    pub fn start(query: Query, base: Arc<dyn Table>, ctx: eframe::egui::Context, keep_cursor: bool) -> Self {
        let shared = Arc::new(Shared::default());
        let (s2, b2, q2) = (shared.clone(), base.clone(), query.clone());
        let spawned = std::thread::Builder::new().name("grid-query".into()).spawn(move || {
            let started = Instant::now();
            let result = run(&q2, b2, &s2);
            if std::env::var_os("GRID_DEBUG").is_some() {
                eprintln!("grid: query {q2:?} in {:.2?}", started.elapsed());
            }
            match result {
                Ok(None) => {}
                Ok(Some(t)) => *s2.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(Ok(t)),
                Err(e) => *s2.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(e)),
            }
            ctx.request_repaint();
        });
        if let Err(e) = spawned {
            *shared.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(e.to_string()));
        }
        Self { query, keep_cursor, shared, base }
    }

    /// The finished view, or why it failed; None while running.
    pub fn take(&self) -> Option<Result<Arc<dyn Table>, String>> {
        self.shared.result.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    pub fn stage(&self) -> Stage {
        let s = &self.shared;
        match s.phase.load(Atomic::Relaxed) {
            WAITING => Stage::Indexing(self.base.indexing().map_or(1.0, |ix| ix.fraction)),
            SCANNING => {
                let total = s.total.load(Atomic::Relaxed).max(1);
                Stage::Scanning((s.done.load(Atomic::Relaxed) as f32 / total as f32).min(1.0))
            }
            _ => Stage::Sorting,
        }
    }
}

impl Drop for QueryJob {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Atomic::Relaxed);
    }
}

#[derive(Default)]
struct Part {
    /// Rows kept, in file order (filter only).
    rows: Vec<u32>,
    /// Rows kept with their sort keys, sorted.
    items: Vec<(Key, u32)>,
    arena: String,
}

/// Ok(None) if cancelled.
fn run(query: &Query, base: Arc<dyn Table>, shared: &Shared) -> Result<Option<Arc<dyn Table>>, String> {
    // Every row must be known before filtering or sorting them.
    while base.indexing().is_some() {
        if shared.cancelled() {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let rows = base.rows();
    if u32::try_from(rows).is_err() {
        return Err("Arquivo grande demais para filtrar ou ordenar (mais de 4 bilhões de linhas)".into());
    }
    let Some(cols) = query.columns() else { return Ok(Some(base)) };
    let pinned = query.pinned.min(rows);
    let total = rows - pinned;
    shared.total.store(total, Atomic::Relaxed);
    shared.phase.store(SCANNING, Atomic::Relaxed);
    let threads = if total < 100_000 {
        1
    } else {
        std::thread::available_parallelism().map_or(4, |n| n.get()).min(8)
    };
    let per = total.div_ceil(threads).max(1);
    let passed = AtomicUsize::new(0);
    let dc = base.decimal_comma();
    let results: Vec<Result<Option<Part>, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|i| {
                let a = (pinned + i * per).min(rows);
                let b = (a + per).min(rows);
                let (table, passed) = (&*base, &passed);
                scope.spawn(move || scan(query, table, (a, b), cols, dc, shared, passed))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Err("falha ao filtrar".into())))
            .collect()
    });
    let mut parts = Vec::with_capacity(results.len());
    for r in results {
        match r? {
            Some(p) => parts.push(p),
            None => return Ok(None),
        }
    }
    let view = match query.sort {
        None => {
            let mut kept = Vec::with_capacity(parts.iter().map(|p| p.rows.len()).sum());
            for p in parts {
                kept.extend(p.rows);
            }
            ViewTable::new(base, pinned, kept, true)
        }
        Some(sort) => {
            shared.phase.store(SORTING, Atomic::Relaxed);
            let order = merge(parts, sort.desc);
            if shared.cancelled() {
                return Ok(None);
            }
            ViewTable::new(base, pinned, order, false)
        }
    };
    Ok(Some(Arc::new(view)))
}

/// Filters (and keys, if sorting) rows `a..b`; Ok(None) if cancelled.
fn scan(
    query: &Query,
    table: &dyn Table,
    (a, b): (usize, usize),
    (c0, c1): (usize, usize),
    dc: bool,
    shared: &Shared,
    passed: &AtomicUsize,
) -> Result<Option<Part>, String> {
    const STEP: usize = 4096;
    let cap = if query.sort.is_some() { SORT_MAX } else { FILTER_MAX };
    let mut part = Part::default();
    let (mut buf, blank) = (String::new(), Cell::empty());
    let (mut stopped, mut full) = (false, false);
    table.each_row(a, b, c0, c1, &mut |r, cells| {
        if (r - a).is_multiple_of(STEP) && r > a {
            shared.done.fetch_add(STEP, Atomic::Relaxed);
            if shared.cancelled() {
                stopped = true;
                return false;
            }
        }
        for f in &query.filters {
            if !f.matches(cells.get(f.col - c0).unwrap_or(&blank), dc, &mut buf) {
                return true;
            }
        }
        if passed.fetch_add(1, Atomic::Relaxed) >= cap {
            full = true;
            return false;
        }
        match query.sort {
            Some(s) => {
                let key = make_key(cells.get(s.col - c0).unwrap_or(&blank), dc, &mut part.arena, &mut buf);
                part.items.push((key, r as u32));
            }
            None => part.rows.push(r as u32),
        }
        true
    });
    if stopped || shared.cancelled() {
        return Ok(None);
    }
    if full {
        return Err(if query.sort.is_some() {
            format!("Dá para ordenar até {} linhas — filtre antes de ordenar", fmt_int(SORT_MAX))
        } else {
            format!("O filtro deixa mais de {} linhas — refine a condição", fmt_int(FILTER_MAX))
        });
    }
    if let Some(s) = query.sort {
        let arena = &part.arena;
        part.items.sort_unstable_by(|x, y| cmp_items(x, arena, y, arena, s.desc));
    }
    Ok(Some(part))
}

/// Merges the parts' sorted rows into one order.
fn merge(parts: Vec<Part>, desc: bool) -> Vec<u32> {
    if let [one] = parts.as_slice() {
        return one.items.iter().map(|it| it.1).collect();
    }
    let mut out = Vec::with_capacity(parts.iter().map(|p| p.items.len()).sum());
    let mut at = vec![0usize; parts.len()];
    loop {
        let mut best: Option<usize> = None;
        for (i, p) in parts.iter().enumerate() {
            let Some(x) = p.items.get(at[i]) else { continue };
            let better = best.is_none_or(|b| {
                let y = &parts[b].items[at[b]];
                cmp_items(x, &p.arena, y, &parts[b].arena, desc).is_lt()
            });
            if better {
                best = Some(i);
            }
        }
        let Some(b) = best else { break };
        out.push(parts[b].items[at[b]].1);
        at[b] += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::csv::CsvTable;
    use crate::util::classify;

    fn holds(expr: &str, text: &str) -> bool {
        let f = Filter::new(0, expr, true).unwrap().unwrap();
        let cell = Cell { text: text.into(), kind: classify(text, true) };
        f.matches(&cell, true, &mut String::new())
    }

    #[test]
    fn text_conditions() {
        assert!(holds("são", "SAO PAULO"));
        assert!(holds("Paulo", "são paulo"));
        assert!(!holds("rio", "São Paulo"));
        assert!(holds("!rio", "São Paulo"));
        assert!(!holds("!são", "São Paulo"));
        assert!(holds("=são paulo", " São Paulo "));
        assert!(!holds("=são", "São Paulo"));
        assert!(holds("!=são", "São Paulo"));
        assert!(holds("<>são", "São Paulo"));
        assert!(holds(">m", "nome"));
        assert!(!holds(">m", "ana"));
        assert!(holds("<item 10", "item 9"));
    }

    #[test]
    fn empty_conditions() {
        assert!(holds("=", ""));
        assert!(holds("=", "   "));
        assert!(!holds("=", "x"));
        assert!(holds("!=", "x"));
        assert!(!holds("!=", ""));
        assert!(holds("!", "x"));
        assert!(!holds(">5", ""));
        assert!(holds("!=5", ""));
        assert_eq!(Filter::new(0, "  ", true).unwrap(), None);
        assert_eq!(Filter::new(0, "|", true).unwrap(), None);
        assert!(Filter::new(0, ">", true).is_err());
        assert!(Filter::new(0, ">=10 <", true).is_err());
    }

    #[test]
    fn numbers_and_dates() {
        assert!(holds(">1000", "1.234,50"));
        assert!(!holds(">1000", "987,00"));
        assert!(holds("=1234,5", "1234,50"));
        assert!(holds(">=10 <=20", "15"));
        assert!(!holds(">=10 <=20", "25"));
        assert!(!holds(">10", "abc"));
        assert!(holds(">-5", "-3"));
        assert!(holds(">=2026-03-01", "2026-03-21"));
        assert!(!holds(">=2026-03-01", "2026-02-28"));
        assert!(holds("<01/03/2026", "2026-02-28"));
        // A bare date is the whole day.
        assert!(holds("=2026-03-21", "2026-03-21 18:30"));
        assert!(holds("<=2026-03-21", "2026-03-21 18:30"));
        assert!(!holds(">2026-03-21", "2026-03-21 18:30"));
        assert!(holds(">10:00", "10:30"));
        assert!(!holds(">2026-01-01", "1234"));
    }

    #[test]
    fn alternatives_quotes_and_regex() {
        assert!(holds("=SP|=RJ", "RJ"));
        assert!(!holds("=SP|=RJ", "MG"));
        assert!(holds("ana|bia", "Beatriz Bia"));
        assert!(holds("=|=x", ""));
        assert!(holds("!=\"a | b\"", "a"));
        assert!(!holds("!=\"a | b\"", "a | b"));
        assert!(holds("=\"diz \"\"oi\"\"\"", "diz \"oi\""));
        assert!(holds("/^s.o p/", "São Paulo"));
        assert!(holds("/a|b/", "b"));
        assert!(holds("!/^x/", "abc"));
        assert!(holds("/a\\/b/", "a/b"));
        assert!(Filter::new(0, "/[/", true).is_err());
        // Clauses split before an operator only.
        assert!(holds("ana !=ana maria", "ana clara"));
        assert!(!holds("ana !=ana maria", "Ana Maria"));
    }

    #[test]
    fn value_sets_match_clause_by_clause() {
        let values = ["SP", "São Paulo", "", "1.234,5", "10", "15/01/2026", "2026-02-03 10:30", "a | b", "x =y"];
        let cells = [
            "sp", "SAO PAULO", "", " ", "1234,5", "1.234,50", "10", "10,0", "1e1", "15/01/2026 23:59", "2026-01-15",
            "03/02/2026 10:30", "03/02/2026", "a | b", "x =y", "RJ", "São", "abc",
        ];
        let one_by_one = |exprs: &[String], cell: &str, all: bool| {
            let each = exprs.iter().map(|e| holds(e, cell));
            if all { each.into_iter().all(|b| b) } else { each.into_iter().any(|b| b) }
        };
        let eq: Vec<String> = values.iter().map(|v| equals_expr(v)).collect();
        let ne: Vec<String> = values.iter().map(|v| differs_expr(v)).collect();
        let (any_of, none_of) = (eq.join("|"), format!("ana {}", ne.join(" ")));
        assert!(filter(0, &any_of).any_of.is_some());
        assert!(filter(0, &none_of).alts[0].not_in.is_some());
        for cell in cells {
            assert_eq!(holds(&any_of, cell), one_by_one(&eq, cell, false), "{any_of:?} on {cell:?}");
            let want = holds("ana", cell) && one_by_one(&ne, cell, true);
            assert_eq!(holds(&none_of, cell), want, "{none_of:?} on {cell:?}");
        }
    }

    #[test]
    fn reads_values_and_alternatives_back() {
        assert_eq!(alternatives("sa|\"a | b\"|/x|y/ !=z"), ["sa", "\"a | b\"", "/x|y/ !=z"]);
        assert_eq!(alternatives("  "), Vec::<String>::new());
        assert_eq!(alternatives("/[/"), ["/[/"]);
        let vals = |e: &str| filter(0, e).as_values();
        assert_eq!(vals("=SP|=\"a | b\"|="), Some((true, vec!["SP".into(), "a | b".into(), String::new()])));
        assert_eq!(vals("!=SP !=RJ"), Some((false, vec!["SP".into(), "RJ".into()])));
        assert_eq!(vals("sa !=SP"), None);
        assert_eq!(vals("=SP|>3"), None);
    }

    #[test]
    fn quick_filters_read_back() {
        for v in ["São Paulo", "", "a | b", "x =y", "diz \"oi\"", "=", "!x", "<5", "  pad  "] {
            for expr in [equals_expr(v), differs_expr(v)] {
                let want = expr.starts_with('=');
                assert_eq!(holds(&expr, v), want, "{expr:?} on {v:?}");
            }
        }
    }

    fn table(text: &str) -> Arc<dyn Table> {
        Arc::new(CsvTable::from_text(text.into(), b';', "UTF-8"))
    }

    fn apply(base: &Arc<dyn Table>, q: &Query) -> Vec<String> {
        let view = run(q, base.clone(), &Shared::default()).unwrap().unwrap();
        (0..view.rows()).map(|r| view.cell(r, 0).text.into_owned()).collect()
    }

    fn filter(col: usize, expr: &str) -> Filter {
        Filter::new(col, expr, true).unwrap().unwrap()
    }

    #[test]
    fn runs_filters_and_sorts() {
        let base = table("nome;valor;cidade\nAna;10;SP\nbia;;RJ\nCaio;2,5;SP\nÁlvaro;abc;MG\nDani;-1;SP\nEva;#N/A;RJ\nitem 10;7;SP\nitem 9;7;RJ\n");
        let q = Query { pinned: 1, filters: vec![filter(2, "=SP")], sort: None };
        assert_eq!(apply(&base, &q), ["nome", "Ana", "Caio", "Dani", "item 10"]);

        let q = Query { pinned: 1, filters: vec![], sort: Some(Sort { col: 0, desc: false }) };
        assert_eq!(apply(&base, &q), ["nome", "Álvaro", "Ana", "bia", "Caio", "Dani", "Eva", "item 9", "item 10"]);

        // Numbers, then text, errors and empty, both ways. Ties keep file order.
        let q = Query { pinned: 1, filters: vec![], sort: Some(Sort { col: 1, desc: false }) };
        assert_eq!(apply(&base, &q), ["nome", "Dani", "Caio", "item 10", "item 9", "Ana", "Álvaro", "Eva", "bia"]);
        let q = Query { pinned: 1, filters: vec![], sort: Some(Sort { col: 1, desc: true }) };
        assert_eq!(apply(&base, &q), ["nome", "Ana", "item 10", "item 9", "Caio", "Dani", "Álvaro", "Eva", "bia"]);

        let q = Query {
            pinned: 1,
            filters: vec![filter(2, "!=MG"), filter(1, ">0")],
            sort: Some(Sort { col: 1, desc: true }),
        };
        assert_eq!(apply(&base, &q), ["nome", "Ana", "item 10", "item 9", "Caio"]);

        let q = Query { pinned: 1, filters: vec![filter(0, "zzz")], sort: None };
        assert_eq!(apply(&base, &q), ["nome"]);
        // No header kept: the header row is data like any other.
        let q = Query { pinned: 0, filters: vec![filter(2, "a")], sort: None };
        assert_eq!(apply(&base, &q), ["nome"]);
    }

    #[test]
    fn sorts_dates_and_big_tables_across_threads() {
        let base = table("d\n31/12/2025\n2026-01-15\n01/02/2026\n2025-06-30 10:00\n");
        let q = Query { pinned: 1, filters: vec![], sort: Some(Sort { col: 0, desc: false }) };
        assert_eq!(apply(&base, &q), ["d", "2025-06-30 10:00", "31/12/2025", "2026-01-15", "01/02/2026"]);

        // Enough rows to split over threads; the merge must give one order.
        let mut text = String::from("n;m\n");
        let n = 250_000usize;
        for i in 0..n {
            text.push_str(&format!("{};{}\n", (i * 7919) % n, i % 3));
        }
        let base = table(&text);
        let q = Query { pinned: 1, filters: vec![filter(1, "=1")], sort: Some(Sort { col: 0, desc: true }) };
        let view = run(&q, base.clone(), &Shared::default()).unwrap().unwrap();
        let got: Vec<usize> = (1..view.rows()).map(|r| view.cell(r, 0).text.parse().unwrap()).collect();
        let mut want: Vec<usize> = (0..n).filter(|i| i % 3 == 1).map(|i| (i * 7919) % n).collect();
        want.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(got, want);
        for r in [1, 77, view.rows() - 1] {
            assert_eq!(view.display_row(view.source_row(r)), Some(r));
        }
    }
}
