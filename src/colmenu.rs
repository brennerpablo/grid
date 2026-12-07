//! The column menu: one popover under a column's header to sort the column,
//! filter it by a condition and pick its values, as in Excel or Google
//! Sheets. It writes the filter in the language of [`crate::query`] (shown
//! at the bottom, and accepted as typed in the condition field), and the
//! grid previews it as you go.
//!
//! The values and their counts come from a pass over the file in the
//! background ([`ValuesJob`]) that applies the other filters, so the list
//! offers only what can still show up.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as Atomic};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Id, Layout, Margin, Rect, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, TextEdit, Ui, pos2, vec2,
};

use crate::data::{Cell, Kind, Table};
use crate::query::{self, Filter, Query, Sort};
use crate::theme as t;
use crate::util::{civil_from_days, date_serial, days_in_month, fmt_int, fmt_num, fold, fold_into, natural_cmp, parse_number};

pub fn field_id() -> Id {
    Id::unique("grid.colmenu.a")
}

pub fn field2_id() -> Id {
    Id::unique("grid.colmenu.b")
}

pub const WIDTH: f32 = 318.0;
/// A filter that keeps no row: empty and not empty.
const NOTHING: &str = "= !=";
/// Rows of the value list drawn at most; the rest is reached by typing.
const LIST_MAX: usize = 2000;
/// Number columns with more values than this get a histogram, not a list.
const NUM_LIST_MAX: usize = 200;
const MONTHS: [&str; 12] = ["jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez"];

// ---- what the column holds --------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColKind {
    #[default]
    Text,
    Number,
    Date,
    Bool,
}

/// Index of a cell kind in a tally.
fn slot(k: Kind) -> usize {
    match k {
        Kind::Empty => 0,
        Kind::Text => 1,
        Kind::Number => 2,
        Kind::Bool => 3,
        Kind::Date => 4,
        Kind::Error => 5,
    }
}

impl ColKind {
    /// What most filled cells are (errors aside), if it is most of them.
    fn of(tally: &[u64; 6]) -> Self {
        let (text, num, boolean, date) = (tally[1], tally[2], tally[3], tally[4]);
        let filled = text + num + boolean + date;
        let most = |n: u64| filled > 0 && n * 10 >= filled * 8;
        if most(num) {
            ColKind::Number
        } else if most(date) {
            ColKind::Date
        } else if most(boolean) {
            ColKind::Bool
        } else {
            ColKind::Text
        }
    }

    fn name(self) -> &'static str {
        match self {
            ColKind::Text => "texto",
            ColKind::Number => "número",
            ColKind::Date => "data",
            ColKind::Bool => "verdadeiro ou falso",
        }
    }

    pub fn sort_labels(self) -> (&'static str, &'static str) {
        match self {
            ColKind::Number => ("0 → 9", "9 → 0"),
            ColKind::Date => ("Mais antigas", "Mais recentes"),
            _ => ("A → Z", "Z → A"),
        }
    }

    fn hint(self) -> &'static str {
        match self {
            ColKind::Number => "número",
            ColKind::Date => "dd/mm/aaaa",
            _ => "texto",
        }
    }
}

// ---- conditions -------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
    Eq,
    Ne,
    Regex,
    Gt,
    Ge,
    Lt,
    Le,
    Between,
    After,
    Before,
    On,
    Empty,
    NotEmpty,
    /// Typed in the filter language.
    Expr,
}

impl Op {
    pub fn label(self) -> &'static str {
        match self {
            Op::Contains => "contém",
            Op::NotContains => "não contém",
            Op::StartsWith => "começa com",
            Op::EndsWith => "termina com",
            Op::Eq => "é igual a",
            Op::Ne => "é diferente de",
            Op::Regex => "casa com regex",
            Op::Gt => "é maior que",
            Op::Ge => "é maior ou igual a",
            Op::Lt => "é menor que",
            Op::Le => "é menor ou igual a",
            Op::Between => "está entre",
            Op::After => "depois de",
            Op::Before => "antes de",
            Op::On => "é em",
            Op::Empty => "está vazia",
            Op::NotEmpty => "não está vazia",
            Op::Expr => "expressão",
        }
    }

    pub fn takes_value(self) -> bool {
        !matches!(self, Op::Empty | Op::NotEmpty)
    }

    /// Whether the field takes the filter language as is.
    fn is_free(self) -> bool {
        matches!(self, Op::Contains | Op::Expr)
    }

    pub fn list(kind: ColKind) -> &'static [Op] {
        use Op::*;
        match kind {
            ColKind::Number => &[Gt, Ge, Lt, Le, Between, Eq, Ne, Empty, NotEmpty, Expr],
            ColKind::Date => &[After, Before, Between, On, Empty, NotEmpty, Expr],
            _ => &[Contains, NotContains, StartsWith, EndsWith, Eq, Ne, Regex, Empty, NotEmpty],
        }
    }

    /// Short names, for scripted snapshots.
    pub fn by_name(name: &str) -> Option<Op> {
        use Op::*;
        Some(match name {
            "contains" => Contains,
            "notcontains" => NotContains,
            "starts" => StartsWith,
            "ends" => EndsWith,
            "eq" => Eq,
            "ne" => Ne,
            "regex" => Regex,
            "gt" => Gt,
            "ge" => Ge,
            "lt" => Lt,
            "le" => Le,
            "between" => Between,
            "after" => After,
            "before" => Before,
            "on" => On,
            "empty" => Empty,
            "notempty" => NotEmpty,
            "expr" => Expr,
            _ => return None,
        })
    }

    fn default_for(kind: ColKind, unique: bool) -> Op {
        match kind {
            ColKind::Number if unique => Op::Eq,
            ColKind::Number => Op::Gt,
            ColKind::Date => Op::After,
            _ => Op::Contains,
        }
    }

    /// The op that takes an expression as typed, in this kind's list.
    fn free(kind: ColKind) -> Op {
        match kind {
            ColKind::Number | ColKind::Date => Op::Expr,
            _ => Op::Contains,
        }
    }
}

/// `v` quoted when, after a `!`, it would read as another operator.
fn quote_after_bang(v: &str) -> String {
    if v.starts_with(['=', '/']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        query::quote(v)
    }
}

/// The condition in the filter language; empty when it asks for nothing.
pub fn cond_expr(op: Op, a: &str, b: &str) -> String {
    let (a, b) = (a.trim(), b.trim());
    if op.takes_value() && a.is_empty() && !(op == Op::Between && !b.is_empty()) {
        return String::new();
    }
    let re = |s: &str| regex::escape(s).replace('/', "\\/");
    match op {
        Op::Contains | Op::Expr => a.to_string(),
        Op::NotContains => format!("!{}", quote_after_bang(a)),
        Op::StartsWith => format!("/^{}/", re(a)),
        Op::EndsWith => format!("/{}$/", re(a)),
        Op::Eq | Op::On => query::equals_expr(a),
        Op::Ne => query::differs_expr(a),
        Op::Regex => format!("/{}/", a.replace('/', "\\/")),
        Op::Gt | Op::After => format!(">{a}"),
        Op::Ge => format!(">={a}"),
        Op::Lt | Op::Before => format!("<{a}"),
        Op::Le => format!("<={a}"),
        Op::Between => match (a.is_empty(), b.is_empty()) {
            (false, false) => format!(">={a} <={b}"),
            (false, true) => format!(">={a}"),
            _ => format!("<={b}"),
        },
        Op::Empty => "=".into(),
        Op::NotEmpty => "!=".into(),
    }
}

/// The condition in words, for the filter bar.
fn cond_summary(op: Op, a: &str, b: &str) -> String {
    let (a, b) = (a.trim(), b.trim());
    match op {
        Op::Contains if a.starts_with(['=', '!', '<', '>', '/']) || a.contains('|') => a.to_string(),
        Op::Contains => format!("contém “{a}”"),
        Op::Expr => a.to_string(),
        Op::NotContains => format!("sem “{a}”"),
        Op::StartsWith => format!("começa com “{a}”"),
        Op::EndsWith => format!("termina com “{a}”"),
        Op::Eq => format!("= {a}"),
        Op::Ne => format!("≠ {a}"),
        Op::Regex => format!("/{a}/"),
        Op::Gt => format!("> {a}"),
        Op::Ge => format!("≥ {a}"),
        Op::Lt => format!("< {a}"),
        Op::Le => format!("≤ {a}"),
        Op::Between if a.is_empty() => format!("≤ {b}"),
        Op::Between if b.is_empty() => format!("≥ {a}"),
        Op::Between => format!("{a} a {b}"),
        Op::After => format!("depois de {a}"),
        Op::Before => format!("antes de {a}"),
        Op::On => format!("em {a}"),
        Op::Empty => "vazia".into(),
        Op::NotEmpty => "não vazia".into(),
    }
}

// ---- picking values ---------------------------------------------------------

/// Values ticked in the list: all but `set`, or (after "Desmarcar") only
/// `set`. Keys are folded values, or `aaaa-mm` for a month.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pick {
    pub only: bool,
    /// Key → the value as shown.
    pub set: BTreeMap<String, String>,
}

impl Pick {
    pub fn allows(&self, key: &str) -> bool {
        self.set.contains_key(key) == self.only
    }

    pub fn is_all(&self) -> bool {
        !self.only && self.set.is_empty()
    }

    fn toggle(&mut self, key: &str, label: &str) {
        if self.set.remove(key).is_none() {
            self.set.insert(key.to_string(), label.to_string());
        }
    }

    /// Ticks or unticks `items`, or every value when they are all of them.
    fn set_many(&mut self, items: &[Item], on: bool, everything: bool) {
        if everything {
            *self = Pick { only: !on, set: BTreeMap::new() };
            return;
        }
        for it in items {
            if on == self.only {
                self.set.insert(it.key.clone(), it.label.clone());
            } else {
                self.set.remove(&it.key);
            }
        }
    }
}

/// A line of the value list.
#[derive(Debug, Clone)]
pub struct Item {
    pub key: String,
    pub label: String,
    pub count: u64,
    pub kind: Kind,
    /// (year, month) of a month that stands for its dates.
    month: Option<(i64, u32)>,
    num: Option<f64>,
}

impl Item {
    fn shown(&self) -> &str {
        if self.key.is_empty() { "(vazia)" } else { &self.label }
    }

    fn equals(&self) -> String {
        if self.key.is_empty() { "=".into() } else { query::equals_expr(&self.label) }
    }

    fn differs(&self) -> String {
        if self.key.is_empty() { "!=".into() } else { query::differs_expr(&self.label) }
    }

    /// An item standing for a picked value, before the column is counted.
    fn picked(key: &str, label: &str) -> Self {
        let month = key
            .split_once('-')
            .filter(|(y, m)| y.len() == 4 && m.len() == 2)
            .and_then(|(y, m)| Some((y.parse().ok()?, m.parse().ok()?)));
        Item { key: key.into(), label: label.into(), count: 0, kind: Kind::Text, month, num: None }
    }
}

fn month_item(y: i64, m: u32, count: u64) -> Item {
    Item {
        key: format!("{y:04}-{m:02}"),
        label: format!("{} {y}", MONTHS[(m as usize - 1).min(11)]),
        count,
        kind: Kind::Date,
        month: Some((y, m)),
        num: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Common,
    Az,
}

/// The values that pass `cond`, dates gathered by month.
fn list_items(values: &Values, kind: ColKind, cond: Option<&Filter>, dc: bool) -> Vec<Item> {
    let mut buf = String::new();
    let mut out = Vec::new();
    let mut months: BTreeMap<(i64, u32), u64> = BTreeMap::new();
    for e in &values.entries {
        if let Some(f) = cond {
            let cell = Cell { text: Cow::Borrowed(e.text.as_str()), kind: e.kind };
            if !f.matches(&cell, dc, &mut buf) {
                continue;
            }
        }
        if kind == ColKind::Date
            && e.kind == Kind::Date
            && let Some(d) = date_serial(&e.text).filter(|d| *d >= 1.0)
        {
            let (y, m, _) = civil_from_days(d.floor() as i64);
            *months.entry((y, m)).or_default() += e.count;
            continue;
        }
        let num = if e.kind == Kind::Number { parse_number(&e.text, dc) } else { None };
        out.push(Item { key: fold(&e.text), label: e.text.clone(), count: e.count, kind: e.kind, month: None, num });
    }
    out.extend(months.into_iter().map(|((y, m), n)| month_item(y, m, n)));
    out
}

fn sort_items(items: &mut [Item], order: Order) {
    // Months and numbers by value, then text, and the empty cell last.
    let class = |it: &Item| {
        if it.key.is_empty() {
            2
        } else if it.month.is_some() || it.num.is_some() {
            0
        } else {
            1
        }
    };
    items.sort_by(|a, b| {
        let by_value = || {
            class(a).cmp(&class(b)).then_with(|| match (a.month, b.month, a.num, b.num) {
                (Some(x), Some(y), _, _) => x.cmp(&y),
                (_, _, Some(x), Some(y)) => x.total_cmp(&y),
                _ => natural_cmp(&a.key, &b.key),
            })
        };
        a.key.is_empty().cmp(&b.key.is_empty()).then_with(|| match order {
            Order::Common => b.count.cmp(&a.count).then_with(by_value),
            Order::Az => by_value(),
        })
    });
}

/// What the column menu asks for: the filter and its words for the bar.
#[derive(Debug, Clone, PartialEq)]
pub struct Built {
    pub expr: String,
    pub summary: String,
}

/// `first +N`
fn plus(items: &[&Item]) -> String {
    let first = items.first().map_or("", |it| it.shown());
    if items.len() > 1 { format!("{first} +{}", items.len() - 1) } else { first.to_string() }
}

/// Writes the condition and the ticked values as one filter. `items` are
/// the values that pass the condition; `known` once the column is counted,
/// `complete` if every value is in `items`.
pub fn build(op: Op, a: &str, b: &str, pick: &Pick, items: &[Item], known: bool, complete: bool) -> Built {
    let cond = cond_expr(op, a, b);
    let cond_words = if cond.is_empty() { String::new() } else { cond_summary(op, a, b) };
    let plain = || Built { expr: cond.clone(), summary: cond_words.clone() };
    let nothing = || Built { expr: NOTHING.into(), summary: "nenhum valor".into() };
    if pick.is_all() {
        return plain();
    }
    let picked: Vec<Item>;
    let items = if known {
        items
    } else {
        picked = pick.set.iter().map(|(k, v)| Item::picked(k, v)).collect();
        &picked
    };
    let (keep, drop): (Vec<&Item>, Vec<&Item>) = items.iter().partition(|it| pick.allows(&it.key));
    if keep.is_empty() && (known || pick.only) {
        return if known && drop.is_empty() { plain() } else { nothing() };
    }
    if known && drop.is_empty() && (complete || !pick.only) {
        return plain();
    }
    // The condition, then `tail`, in each of its alternatives.
    let alts = if cond.is_empty() { vec![String::new()] } else { query::alternatives(&cond) };
    let and = |tail: &str| -> Vec<String> {
        alts.iter().map(|a| if a.is_empty() { tail.to_string() } else { format!("{a} {tail}") }).collect()
    };
    let months = items.iter().any(|it| it.month.is_some());
    let keep_form = pick.only || (known && (months || (complete && keep.len() <= drop.len())));
    if !keep_form {
        let tail: Vec<String> = drop.iter().map(|it| it.differs()).collect();
        let summary = match cond_words.as_str() {
            "" => format!("exceto {}", plus(&drop)),
            c => format!("{c}, exceto {}", plus(&drop)),
        };
        return Built { expr: and(&tail.join(" ")).join("|"), summary };
    }
    let mut out = Vec::new();
    // Ticked months in a row become one range of dates.
    let mut all_months: Vec<&Item> = items.iter().filter(|it| it.month.is_some()).collect();
    all_months.sort_by_key(|it| it.month);
    let mut run: Option<((i64, u32), (i64, u32))> = None;
    let mut ranges = Vec::new();
    for it in all_months {
        let m = it.month.unwrap_or_default();
        if pick.allows(&it.key) {
            run = Some(run.map_or((m, m), |(s, _)| (s, m)));
        } else if let Some(r) = run.take() {
            ranges.push(r);
        }
    }
    ranges.extend(run);
    for ((y0, m0), (y1, m1)) in ranges {
        out.extend(and(&format!(">=01/{m0:02}/{y0} <={:02}/{m1:02}/{y1}", days_in_month(y1, m1))));
    }
    out.extend(keep.iter().filter(|it| it.month.is_none()).map(|it| it.equals()));
    Built { expr: out.join("|"), summary: plus(&keep) }
}

/// What [`build`] reads from the menu: the condition, the picks and
/// whether the values are counted.
type BuildKey = (Op, String, String, Pick, bool);

/// A filter in words, for the filter bar: as the menu wrote it, or for a
/// pick of values (as ⌥⌘F and Ocultar write them). None: show it as typed.
pub fn summary(f: &Filter) -> Option<String> {
    if let Some(spec) = &f.menu {
        return Some(spec.summary.clone()).filter(|s| !s.is_empty());
    }
    let (only, values) = f.as_values()?;
    let items: Vec<Item> = values.iter().map(|v| Item::picked(&fold(v), v)).collect();
    let refs: Vec<&Item> = items.iter().collect();
    match (only, refs.len()) {
        (_, 0) => None,
        // One value reads best as typed: =SP, !=SP.
        (_, 1) => None,
        (true, _) => Some(plus(&refs)),
        (false, _) => Some(format!("exceto {}", plus(&refs))),
    }
}

/// How the menu wrote a filter, to open it again as it was.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub kind: ColKind,
    pub op: Op,
    pub a: String,
    pub b: String,
    pub pick: Pick,
    /// The filter in words, for the filter bar.
    pub summary: String,
}

// ---- counting the values ----------------------------------------------------

#[derive(Debug, Clone)]
pub struct Entry {
    /// As first seen (trimmed); empty for the empty cell.
    pub text: String,
    pub count: u64,
    pub kind: Kind,
}

/// A column's values over the rows that pass the other filters.
#[derive(Debug, Default)]
pub struct Values {
    /// Most common first. Equal numbers and the dates of one day are one value.
    pub entries: Vec<Entry>,
    /// Every distinct value is in `entries`.
    pub complete: bool,
    pub rows: u64,
    pub kind: ColKind,
    /// Nearly every row has its own value (ids, e-mails).
    pub unique: bool,
    /// Numbers, a random sample, for the histogram.
    pub sample: Vec<f64>,
    /// Every number sampled is whole.
    pub integers: bool,
    /// Distinct months among the dates.
    pub months: usize,
}

impl Values {
    /// Unique whole numbers: ids, codes. Filtered by condition, not by value.
    pub fn id_like(&self) -> bool {
        self.unique && self.kind == ColKind::Number && self.integers
    }
}

/// Distinct values each thread keeps; past it, new ones go uncounted.
const PART_MAX: usize = 50_000;
const SAMPLE_MAX: usize = 20_000;

struct Tally {
    texts: HashMap<String, Entry>,
    nums: HashMap<u64, Entry>,
    days: HashMap<i64, Entry>,
    empty: u64,
    kinds: [u64; 6],
    rows: u64,
    /// Rows seen when the part ran out of room for new values.
    full_at: Option<u64>,
    sample: Vec<f64>,
    numbers: u64,
    rng: u64,
}

impl Tally {
    fn new(seed: u64) -> Self {
        Self {
            texts: HashMap::new(),
            nums: HashMap::new(),
            days: HashMap::new(),
            empty: 0,
            kinds: [0; 6],
            rows: 0,
            full_at: None,
            sample: Vec::new(),
            numbers: 0,
            rng: seed | 1,
        }
    }

    fn add(&mut self, cell: &Cell<'_>, dc: bool, buf: &mut String) {
        self.rows += 1;
        self.kinds[slot(cell.kind)] += 1;
        let t = cell.text.trim();
        if t.is_empty() {
            self.empty += 1;
            return;
        }
        let room = self.texts.len() + self.nums.len() + self.days.len() < PART_MAX;
        if !room && self.full_at.is_none() {
            self.full_at = Some(self.rows);
        }
        let new = || Entry { text: t.to_string(), count: 1, kind: cell.kind };
        match cell.kind {
            Kind::Number => {
                if let Some(v) = parse_number(t, dc) {
                    self.sample_number(v);
                    let k = (v + 0.0).to_bits();
                    match self.nums.get_mut(&k) {
                        Some(e) => e.count += 1,
                        None if room => {
                            self.nums.insert(k, new());
                        }
                        None => {}
                    }
                    return;
                }
            }
            Kind::Date => {
                if let Some(d) = date_serial(t) {
                    // Dates by day; times of day (below 1) by the second.
                    let k = if d >= 1.0 { d.floor() as i64 } else { -1 - (d * 86_400.0).round() as i64 };
                    match self.days.get_mut(&k) {
                        Some(e) => e.count += 1,
                        None if room => {
                            self.days.insert(k, new());
                        }
                        None => {}
                    }
                    return;
                }
            }
            _ => {}
        }
        fold_into(t, buf);
        match self.texts.get_mut(buf.as_str()) {
            Some(e) => e.count += 1,
            None if room => {
                self.texts.insert(buf.clone(), new());
            }
            None => {}
        }
    }

    /// Keeps a uniform sample of the numbers seen (reservoir sampling).
    fn sample_number(&mut self, v: f64) {
        self.numbers += 1;
        if self.sample.len() < SAMPLE_MAX {
            self.sample.push(v);
            return;
        }
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        let j = (self.rng % self.numbers) as usize;
        if j < SAMPLE_MAX {
            self.sample[j] = v;
        }
    }
}

fn merge(parts: Vec<Tally>) -> Values {
    fn join<K: std::hash::Hash + Eq>(into: &mut HashMap<K, Entry>, from: HashMap<K, Entry>) {
        for (k, e) in from {
            match into.get_mut(&k) {
                Some(x) => x.count += e.count,
                None => {
                    into.insert(k, e);
                }
            }
        }
    }
    let (mut texts, mut nums, mut days) = (HashMap::new(), HashMap::new(), HashMap::new());
    let (mut kinds, mut rows, mut empty) = ([0u64; 6], 0, 0);
    let (mut complete, mut all_new) = (true, false);
    let mut sample = Vec::new();
    for p in parts {
        if let Some(at) = p.full_at {
            complete = false;
            // Out of room within its first values: nearly all were new.
            all_new |= at <= PART_MAX as u64 * 21 / 20;
        }
        join(&mut texts, p.texts);
        join(&mut nums, p.nums);
        join(&mut days, p.days);
        for (k, n) in kinds.iter_mut().zip(p.kinds) {
            *k += n;
        }
        rows += p.rows;
        empty += p.empty;
        sample.extend(p.sample);
    }
    let months = days
        .keys()
        .filter(|&&d| d >= 1)
        .map(|&d| {
            let (y, m, _) = civil_from_days(d);
            (y, m)
        })
        .collect::<std::collections::HashSet<_>>()
        .len();
    let mut entries: Vec<Entry> = texts.into_values().chain(nums.into_values()).chain(days.into_values()).collect();
    let filled = rows - empty;
    let unique = if complete { filled >= 50 && entries.len() as f64 >= 0.9 * filled as f64 } else { all_new };
    if empty > 0 {
        entries.push(Entry { text: String::new(), count: empty, kind: Kind::Empty });
    }
    entries.sort_by_key(|e| std::cmp::Reverse(e.count));
    let integers = !sample.is_empty() && sample.iter().all(|v| v.fract() == 0.0);
    Values { entries, complete, rows, kind: ColKind::of(&kinds), unique, sample, integers, months }
}

#[derive(Default)]
struct Shared {
    cancel: AtomicBool,
    done: AtomicUsize,
    total: AtomicUsize,
    result: Mutex<Option<Values>>,
}

/// Counts a column's values on a background thread, over every core.
pub struct ValuesJob {
    shared: Arc<Shared>,
    base: Arc<dyn Table>,
}

impl ValuesJob {
    /// Counts column `col` over rows `pinned..` of `base` that pass `filters`.
    pub fn start(base: Arc<dyn Table>, col: usize, filters: Vec<Filter>, pinned: usize, ctx: egui::Context) -> Self {
        let shared = Arc::new(Shared::default());
        let (s2, b2) = (shared.clone(), base.clone());
        let spawned = std::thread::Builder::new().name("grid-values".into()).spawn(move || {
            if let Some(v) = count(&*b2, col, &filters, pinned, &s2) {
                *s2.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
            }
            ctx.request_repaint();
        });
        if spawned.is_err() {
            *shared.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(Values::default());
        }
        Self { shared, base }
    }

    pub fn take(&self) -> Option<Values> {
        self.shared.result.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Share counted; None while the file's rows are still being found.
    pub fn progress(&self) -> Option<f32> {
        if self.base.indexing().is_some() {
            return None;
        }
        let total = self.shared.total.load(Atomic::Relaxed).max(1);
        Some((self.shared.done.load(Atomic::Relaxed) as f32 / total as f32).min(1.0))
    }
}

impl Drop for ValuesJob {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Atomic::Relaxed);
    }
}

/// None if cancelled.
fn count(table: &dyn Table, col: usize, filters: &[Filter], pinned: usize, shared: &Shared) -> Option<Values> {
    while table.indexing().is_some() {
        if shared.cancel.load(Atomic::Relaxed) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let rows = table.rows();
    let pinned = pinned.min(rows);
    let total = rows - pinned;
    shared.total.store(total, Atomic::Relaxed);
    let cols = filters.iter().map(|f| f.col).chain([col]);
    let (c0, c1) = (cols.clone().min().unwrap_or(col), cols.max().unwrap_or(col) + 1);
    let threads = if total < 100_000 {
        1
    } else {
        std::thread::available_parallelism().map_or(4, |n| n.get()).min(8)
    };
    let per = total.div_ceil(threads).max(1);
    let dc = table.decimal_comma();
    let parts: Vec<Option<Tally>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|i| {
                let a = (pinned + i * per).min(rows);
                let b = (a + per).min(rows);
                scope.spawn(move || count_part(table, (a, b), col, (c0, c1), filters, dc, shared, i as u64))
            })
            .collect();
        handles.into_iter().map(|h| h.join().ok().flatten()).collect()
    });
    let parts: Option<Vec<Tally>> = parts.into_iter().collect();
    Some(merge(parts?))
}

#[allow(clippy::too_many_arguments)]
fn count_part(
    table: &dyn Table,
    (a, b): (usize, usize),
    col: usize,
    (c0, c1): (usize, usize),
    filters: &[Filter],
    dc: bool,
    shared: &Shared,
    seed: u64,
) -> Option<Tally> {
    const STEP: usize = 4096;
    let mut tally = Tally::new(0x9E37_79B9_7F4A_7C15 ^ seed.wrapping_mul(0xD1B5_4A32_D192_ED03));
    let (mut buf, mut fbuf, blank) = (String::new(), String::new(), Cell::empty());
    let mut stopped = false;
    table.each_row(a, b, c0, c1, &mut |r, cells| {
        if (r - a).is_multiple_of(STEP) && r > a {
            shared.done.fetch_add(STEP, Atomic::Relaxed);
            if shared.cancel.load(Atomic::Relaxed) {
                stopped = true;
                return false;
            }
        }
        for f in filters {
            if !f.matches(cells.get(f.col - c0).unwrap_or(&blank), dc, &mut fbuf) {
                return true;
            }
        }
        tally.add(cells.get(col - c0).unwrap_or(&blank), dc, &mut buf);
        true
    });
    (!stopped && !shared.cancel.load(Atomic::Relaxed)).then_some(tally)
}

/// The column's kind judging by its first rows, while it is being counted.
fn quick_kind(table: &dyn Table, col: usize, pinned: usize) -> ColKind {
    let mut kinds = [0u64; 6];
    let end = (pinned + 500).min(table.rows());
    table.each_row(pinned, end, col, col + 1, &mut |_, cells| {
        if let Some(c) = cells.first() {
            kinds[slot(c.kind)] += 1;
        }
        true
    });
    ColKind::of(&kinds)
}

// ---- histogram --------------------------------------------------------------

const BARS: usize = 24;

struct Hist {
    total: [u32; BARS],
    pass: [u32; BARS],
    lo: f64,
    hi: f64,
    log: bool,
}

/// The sample spread over bars, linear or (for wide positive ranges)
/// logarithmic, with the share that passes `f`.
fn histogram(sample: &[f64], f: Option<&Filter>, dc: bool) -> Option<Hist> {
    let finite = sample.iter().copied().filter(|v| v.is_finite());
    let (lo, hi) = finite.fold(None, |acc: Option<(f64, f64)>, v| {
        Some(acc.map_or((v, v), |(l, h)| (l.min(v), h.max(v))))
    })?;
    let log = lo > 0.0 && hi / lo >= 1000.0;
    let at = |v: f64| {
        let x = if log {
            (v.ln() - lo.ln()) / (hi.ln() - lo.ln())
        } else if hi > lo {
            (v - lo) / (hi - lo)
        } else {
            0.5
        };
        ((x * BARS as f64) as usize).min(BARS - 1)
    };
    let mut h = Hist { total: [0; BARS], pass: [0; BARS], lo, hi, log };
    let mut buf = String::new();
    for &v in sample.iter().filter(|v| v.is_finite()) {
        let i = at(v);
        h.total[i] += 1;
        let passes = f.is_none_or(|f| {
            let text = if dc { v.to_string().replace('.', ",") } else { v.to_string() };
            f.matches(&Cell { text: Cow::Owned(text), kind: Kind::Number }, dc, &mut buf)
        });
        if passes {
            h.pass[i] += 1;
        }
    }
    Some(h)
}

// ---- the menu ---------------------------------------------------------------

pub enum Action {
    Apply,
    Cancel,
}

/// What the middle of the menu shows.
enum Body {
    /// Counting the values: how far along, None while the file is indexed.
    Counting(Option<f32>),
    List,
    Histogram,
    Unique,
    Nothing,
}

pub struct Menu {
    pub col: usize,
    /// The filter being changed, by index in `before.filters`; None adds one.
    pub index: Option<usize>,
    /// The query when the menu opened; cancel puts it back.
    pub before: Query,
    pub name: String,
    pub kind: ColKind,
    pub op: Op,
    pub a: String,
    pub b: String,
    pub pick: Pick,
    pub order: Order,
    pub sort: Option<Sort>,
    /// The user changed the filter: until then it stays as it was.
    pub dirty: bool,
    /// The filter last applied to the grid.
    pub applied: String,
    pub error: Option<String>,
    pub focus: bool,
    pub dc: bool,
    job: Option<ValuesJob>,
    values: Option<Values>,
    /// The condition and order `items` were listed for.
    listed: Option<(String, Order)>,
    items: Vec<Item>,
    hist: Option<(String, Option<Hist>)>,
    /// What `built` last wrote, and from what.
    wrote: Option<(BuildKey, Built)>,
    /// The filter last made, and from what.
    made: Option<(Spec, String, Option<Filter>)>,
}

impl Menu {
    /// Opens on column `col` of `base`, changing filter `index` of `before`
    /// (or adding one); counts the values over rows `pinned..`.
    pub fn open(
        col: usize,
        index: Option<usize>,
        before: Query,
        name: String,
        base: Arc<dyn Table>,
        pinned: usize,
        ctx: &egui::Context,
    ) -> Self {
        let dc = base.decimal_comma();
        let kind = quick_kind(&*base, col, pinned);
        let current = index.and_then(|i| before.filters.get(i)).cloned();
        let others: Vec<Filter> = before
            .filters
            .iter()
            .enumerate()
            .filter(|&(i, _)| Some(i) != index)
            .map(|(_, f)| f.clone())
            .collect();
        let mut m = Menu {
            col,
            index,
            name,
            kind,
            op: Op::default_for(kind, false),
            a: String::new(),
            b: String::new(),
            pick: Pick::default(),
            order: if kind == ColKind::Date { Order::Az } else { Order::Common },
            sort: before.sort,
            dirty: false,
            applied: current.as_ref().map(|f| f.expr.clone()).unwrap_or_default(),
            error: None,
            focus: true,
            dc,
            job: Some(ValuesJob::start(base, col, others, pinned, ctx.clone())),
            values: None,
            listed: None,
            items: Vec::new(),
            hist: None,
            wrote: None,
            made: None,
            before,
        };
        match current {
            Some(Filter { menu: Some(spec), .. }) => {
                m.kind = spec.kind;
                m.op = spec.op;
                m.a = spec.a.clone();
                m.b = spec.b.clone();
                m.pick = spec.pick.clone();
            }
            Some(f) => m.read_typed(&f),
            None => {}
        }
        m
    }

    /// A filter typed or made with ⌥⌘F: values picked, if it reads as that,
    /// or the expression in the free field.
    fn read_typed(&mut self, f: &Filter) {
        if self.kind != ColKind::Date
            && let Some((only, values)) = f.as_values()
        {
            self.pick = Pick { only, set: values.into_iter().map(|v| (fold(&v), v)).collect() };
            return;
        }
        self.op = Op::free(self.kind);
        self.a = f.expr.clone();
    }

    pub fn counting(&self) -> bool {
        self.job.is_some()
    }

    /// Takes the counted values once they are ready.
    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        let Some(v) = job.take() else {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        };
        self.job = None;
        if v.kind != self.kind && v.rows > 0 {
            self.kind = v.kind;
            if !Op::list(self.kind).contains(&self.op) {
                self.op = if self.a.trim().is_empty() { Op::default_for(self.kind, v.id_like()) } else { Op::free(self.kind) };
            }
            if self.kind == ColKind::Date {
                self.order = Order::Az;
            }
        }
        if v.id_like() && self.op == Op::Gt && self.a.is_empty() {
            self.op = Op::Eq;
        }
        // Picks read from a typed filter show the values as the file has them.
        if self.pick.set.len() <= 64 {
            for (key, label) in self.pick.set.iter_mut() {
                if let Some(e) = v.entries.iter().find(|e| fold(&e.text) == *key) {
                    label.clone_from(&e.text);
                }
            }
        }
        self.values = Some(v);
        self.listed = None;
        self.hist = None;
    }

    fn refresh(&mut self) {
        let Some(v) = &self.values else { return };
        let cond = cond_expr(self.op, &self.a, &self.b);
        if self.listed.as_ref().is_some_and(|(c, o)| *c == cond && *o == self.order) {
            return;
        }
        let f = Filter::new(self.col, &cond, self.dc).ok().flatten();
        let mut items = list_items(v, self.kind, f.as_ref(), self.dc);
        sort_items(&mut items, self.order);
        self.items = items;
        self.listed = Some((cond, self.order));
    }

    /// The filter as the menu stands.
    pub fn built(&mut self) -> Built {
        self.refresh();
        let known = self.values.is_some();
        let key = (self.op, self.a.clone(), self.b.clone(), self.pick.clone(), known);
        if let Some((k, b)) = &self.wrote
            && *k == key
        {
            return b.clone();
        }
        let complete = self.values.as_ref().is_some_and(|v| v.complete);
        let b = build(self.op, &self.a, &self.b, &self.pick, &self.items, known, complete);
        self.wrote = Some((key, b.clone()));
        b
    }

    /// The filter the menu makes (None: none on the column). Until the user
    /// changes something, the one it opened on. A condition that does not
    /// read sets `error` and keeps the last good filter.
    pub fn filter(&mut self) -> Option<Filter> {
        if !self.dirty {
            return self.opened();
        }
        let built = self.built();
        let spec = self.spec(built.summary);
        if let Some((s, e, f)) = &self.made
            && *s == spec
            && *e == built.expr
        {
            self.error = None;
            return f.clone();
        }
        match Filter::new(self.col, &built.expr, self.dc) {
            Ok(f) => {
                self.error = None;
                let f = f.map(|mut f| {
                    f.menu = Some(Arc::new(spec.clone()));
                    f
                });
                self.made = Some((spec, built.expr, f.clone()));
                f
            }
            Err(e) => {
                self.error = Some(e);
                match &self.made {
                    Some((_, _, f)) => f.clone(),
                    None => self.opened(),
                }
            }
        }
    }

    /// The filter the menu opened on.
    fn opened(&self) -> Option<Filter> {
        self.index.and_then(|i| self.before.filters.get(i).cloned())
    }

    /// Ticks or unticks one value (for scripted snapshots).
    pub fn toggle_value(&mut self, value: &str) {
        self.pick.toggle(&fold(value), value);
        self.dirty = true;
    }

    /// Ticks only `values` (for scripted snapshots).
    pub fn only_values(&mut self, values: &[&str]) {
        self.pick = Pick { only: true, set: values.iter().map(|v| (fold(v), v.to_string())).collect() };
        self.dirty = true;
    }

    /// Types `text` as a condition in the filter language.
    pub fn set_expr(&mut self, text: &str) {
        self.op = Op::free(self.kind);
        self.a = text.to_string();
        self.dirty = true;
    }

    pub fn spec(&self, summary: String) -> Spec {
        Spec { kind: self.kind, op: self.op, a: self.a.clone(), b: self.b.clone(), pick: self.pick.clone(), summary }
    }

    fn body(&self) -> Body {
        if let Some(job) = &self.job {
            return Body::Counting(job.progress());
        }
        let Some(v) = &self.values else { return Body::Nothing };
        match v.kind {
            ColKind::Number if v.id_like() => Body::Unique,
            ColKind::Number if !v.complete || v.entries.len() > NUM_LIST_MAX => Body::Histogram,
            _ => Body::List,
        }
    }

    fn meta(&self) -> String {
        let kind = self.kind.name();
        let plural = |n: usize, one: &str, many: &str| format!("{} {}", fmt_int(n), if n == 1 { one } else { many });
        match &self.values {
            Some(v) if v.id_like() => format!("{kind} · todos diferentes"),
            Some(v) if self.kind == ColKind::Date && v.months > 0 => {
                format!("{kind} · {}{}", if v.complete { "" } else { "mais de " }, plural(v.months, "mês", "meses"))
            }
            Some(v) if v.complete => {
                let n = v.entries.iter().filter(|e| !e.text.is_empty()).count();
                format!("{kind} · {}", plural(n, "valor", "valores"))
            }
            Some(v) => format!("{kind} · mais de {} valores", fmt_int(v.entries.len())),
            None => kind.to_string(),
        }
    }

    /// Draws the menu. `status` is how many rows the grid shows now.
    pub fn ui(&mut self, ui: &mut Ui, status: (&str, Color32)) -> Option<Action> {
        let mut action = None;
        let (op0, a0, b0, pick0) = (self.op, self.a.clone(), self.b.clone(), self.pick.clone());
        ui.set_width(WIDTH);
        ui.spacing_mut().item_spacing = vec2(6.0, 7.0);

        ui.horizontal(|ui| {
            ui.label(RichText::new(&self.name).strong().size(13.5).color(t::TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(self.meta()).size(11.0).color(t::TEXT_DIM));
            });
        });

        // Sort, applied at once.
        let (asc, desc) = self.kind.sort_labels();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let w = (WIDTH - 6.0) / 2.0;
            for (down, label) in [(false, asc), (true, desc)] {
                let want = Sort { col: self.col, desc: down };
                let on = self.sort == Some(want);
                let text = format!("{}  {label}", if down { "↓" } else { "↑" });
                if segment(ui, w, &text, on).clicked() {
                    self.sort = if on { None } else { Some(want) };
                }
            }
        });
        rule(ui);

        // The condition.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            egui::ComboBox::from_id_salt("grid.colmenu.op")
                .width(128.0)
                .selected_text(RichText::new(self.op.label()).size(12.5))
                .show_ui(ui, |ui| {
                    for &op in Op::list(self.kind) {
                        ui.selectable_value(&mut self.op, op, op.label());
                    }
                });
            if self.op.takes_value() {
                let hint = if self.op.is_free() && self.kind != ColKind::Number && self.kind != ColKind::Date {
                    "buscar ou filtrar"
                } else if self.op.is_free() {
                    "=10|>100"
                } else {
                    self.kind.hint()
                };
                let r = ui.add(
                    TextEdit::singleline(&mut self.a)
                        .id(field_id())
                        .hint_text(hint)
                        .desired_width(f32::INFINITY)
                        .font(FontId::monospace(12.5)),
                );
                if self.focus {
                    r.request_focus();
                    self.focus = false;
                }
            }
        });
        if self.op == Op::Between {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.allocate_ui_with_layout(vec2(128.0, 20.0), Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new("e").size(12.0).color(t::TEXT_DIM));
                });
                ui.add(
                    TextEdit::singleline(&mut self.b)
                        .id(field2_id())
                        .hint_text(self.kind.hint())
                        .desired_width(f32::INFINITY)
                        .font(FontId::monospace(12.5)),
                );
            });
        }
        if let Some(e) = &self.error {
            ui.label(RichText::new(e).size(11.0).color(t::ERROR));
        } else if self.op.is_free() && self.a.is_empty() {
            ui.label(RichText::new("também aceita  =SP|=RJ   >1000   /^san/").size(11.0).color(t::TEXT_DIM))
                .on_hover_ui(hints);
        }

        match self.body() {
            Body::Counting(p) => {
                let text = match p {
                    Some(f) => format!("contando valores… {}%", (f * 100.0) as u32),
                    None => "aguardando a indexação do arquivo…".into(),
                };
                ui.label(RichText::new(text).size(11.0).color(t::TEXT_DIM));
                let (r, _) = ui.allocate_exact_size(vec2(WIDTH, 3.0), Sense::hover());
                ui.painter().rect_filled(r, 1.5, t::LINE_STRONG);
                let f = p.unwrap_or(0.0);
                ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * f, 3.0)), 1.5, t::ACCENT);
            }
            Body::List => self.value_list(ui),
            Body::Histogram => self.histogram_ui(ui),
            Body::Unique => {
                ui.label(
                    RichText::new("Quase todo valor é diferente: filtre pela condição acima.")
                        .size(11.5)
                        .color(t::TEXT_DIM),
                );
            }
            Body::Nothing => {}
        }

        // The expression, and what it keeps.
        let built = self.built();
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("expressão").size(11.0).color(t::TEXT_DIM));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(status.0).size(11.0).color(status.1));
            });
        });
        let expr = if self.dirty { built.expr.as_str() } else { self.applied.as_str() };
        let (text, color) = match expr {
            "" => ("sem filtro".to_string(), t::TEXT_FAINT),
            NOTHING => ("nenhum valor marcado".to_string(), t::TEXT_DIM),
            e => match e.char_indices().nth(240) {
                Some((i, _)) => (format!("{}…", &e[..i]), t::TEXT),
                None => (e.to_string(), t::TEXT),
            },
        };
        Frame::new()
            .fill(t::INPUT_BG)
            .stroke(Stroke::new(1.0, t::LINE))
            .corner_radius(CornerRadius::same(5))
            .inner_margin(Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(egui::Label::new(RichText::new(text).monospace().size(12.0).color(color)).wrap());
            });

        ui.add_space(2.0);
        ui.horizontal(|ui| {
            if link(ui, "Limpar filtro", t::TEXT_DIM).clicked() {
                self.op = Op::default_for(self.kind, self.values.as_ref().is_some_and(Values::id_like));
                self.a.clear();
                self.b.clear();
                self.pick = Pick::default();
                self.dirty = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, "Aplicar", true).clicked() {
                    action = Some(Action::Apply);
                }
                if button(ui, "Cancelar", false).clicked() {
                    action = Some(Action::Cancel);
                }
            });
        });

        if self.op != op0 {
            self.focus = self.op.takes_value();
            if self.op == Op::Between && op0 != Op::Between {
                self.b.clear();
            }
        }
        if self.op != op0 || self.a != a0 || self.b != b0 || self.pick != pick0 {
            self.dirty = true;
        }
        action
    }

    fn value_list(&mut self, ui: &mut Ui) {
        let complete = self.values.as_ref().is_some_and(|v| v.complete);
        let narrowed = !cond_expr(self.op, &self.a, &self.b).is_empty();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            if link(ui, "Marcar todos", t::ACCENT).clicked() {
                self.pick.set_many(&self.items, true, !narrowed);
            }
            if link(ui, "Desmarcar", t::ACCENT).clicked() {
                self.pick.set_many(&self.items, false, !narrowed);
            }
            if self.kind != ColKind::Date {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = match (self.order, self.kind) {
                        (Order::Common, _) => "ordem: mais comuns",
                        (Order::Az, ColKind::Number) => "ordem: 0 → 9",
                        (Order::Az, _) => "ordem: A → Z",
                    };
                    if link(ui, label, t::TEXT_DIM).clicked() {
                        self.order = if self.order == Order::Common { Order::Az } else { Order::Common };
                    }
                });
            }
        });
        let n = self.items.len().min(LIST_MAX);
        let max = self.items.iter().map(|it| it.count).max().unwrap_or(1);
        let mut clicked = None;
        Frame::new()
            .fill(t::INPUT_BG)
            .stroke(Stroke::new(1.0, t::LINE))
            .corner_radius(CornerRadius::same(5))
            .inner_margin(Margin::same(2))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if n == 0 {
                    ui.add_space(6.0);
                    ui.label(RichText::new("  nenhum valor passa pela condição").size(11.5).color(t::TEXT_DIM));
                    ui.add_space(6.0);
                    return;
                }
                ui.spacing_mut().item_spacing.y = 0.0;
                ScrollArea::vertical()
                    .id_salt("grid.colmenu.list")
                    .max_height(200.0)
                    .auto_shrink([false, true])
                    .show_rows(ui, 22.0, n, |ui, range| {
                        for i in range {
                            let it = &self.items[i];
                            if value_row(ui, it, self.pick.allows(&it.key), max).clicked() {
                                clicked = Some(i);
                            }
                        }
                    });
            });
        if let Some(i) = clicked {
            let it = &self.items[i];
            self.pick.toggle(&it.key, &it.label);
        }
        let unique = self.values.as_ref().is_some_and(|v| v.unique);
        let note = if self.items.len() > LIST_MAX {
            Some(format!("+{} valores: digite para achar", fmt_int(self.items.len() - LIST_MAX)))
        } else if unique && !narrowed {
            Some("quase todo valor é diferente: digite para achar".to_string())
        } else if !complete {
            Some("a lista mostra parte dos valores: digite para achar".to_string())
        } else {
            None
        };
        if let Some(note) = note {
            ui.label(RichText::new(note).size(11.0).color(t::TEXT_DIM));
        }
    }

    fn histogram_ui(&mut self, ui: &mut Ui) {
        let cond = cond_expr(self.op, &self.a, &self.b);
        if self.hist.as_ref().is_none_or(|(c, _)| *c != cond) {
            let f = Filter::new(self.col, &cond, self.dc).ok().flatten();
            let sample = self.values.as_ref().map_or(&[][..], |v| &v.sample[..]);
            self.hist = Some((cond, histogram(sample, f.as_ref(), self.dc)));
        }
        let Some((_, Some(h))) = &self.hist else { return };
        let (rect, _) = ui.allocate_exact_size(vec2(WIDTH, 52.0), Sense::hover());
        let p = ui.painter();
        let top = h.total.iter().copied().max().unwrap_or(1).max(1) as f32;
        let gap = 2.0;
        let w = (rect.width() - gap * (BARS - 1) as f32) / BARS as f32;
        for i in 0..BARS {
            let x = rect.left() + i as f32 * (w + gap);
            let bar = |n: u32| Rect::from_min_max(pos2(x, rect.bottom() - rect.height() * n as f32 / top), pos2(x + w, rect.bottom()));
            p.rect_filled(bar(h.total[i]), 1.0, t::LINE_STRONG);
            p.rect_filled(bar(h.pass[i]), 1.0, t::NUMBER);
        }
        p.hline(rect.x_range(), rect.bottom() + 0.5, Stroke::new(1.0, t::LINE_STRONG));
        let (lo, hi) = (h.lo, h.hi);
        let mid = if h.log { (lo * hi).sqrt() } else { (lo + hi) / 2.0 };
        let font = FontId::monospace(10.5);
        let y = rect.bottom() + 9.0;
        p.text(pos2(rect.left(), y), Align2::LEFT_CENTER, fmt_num(lo), font.clone(), t::TEXT_DIM);
        p.text(pos2(rect.center().x, y), Align2::CENTER_CENTER, fmt_num(mid), font.clone(), t::TEXT_DIM);
        p.text(pos2(rect.right(), y), Align2::RIGHT_CENTER, fmt_num(hi), font, t::TEXT_DIM);
        ui.add_space(12.0);
    }
}

// ---- small widgets ----------------------------------------------------------

/// The filter language, for the hint's tooltip.
fn hints(ui: &mut Ui) {
    const HINTS: &[[(&str, &str); 2]] = &[
        [("texto", "contém"), ("!texto", "não contém")],
        [("=texto", "igual a"), ("!=texto", "diferente de")],
        [(">1000", "maior (também < <= >=)"), (">=10 <=20", "entre")],
        [(">=01/03/2026", "datas também"), ("=SP|=RJ", "um ou outro")],
        [("=", "vazia"), ("!=", "não vazia")],
        [("/^br-\\d+/", "expressão regular"), ("\"a | b\"", "aspas: texto literal")],
    ];
    egui::Grid::new("grid.colmenu.hints").num_columns(4).spacing(vec2(10.0, 5.0)).show(ui, |ui| {
        for row in HINTS {
            for (example, meaning) in row {
                ui.label(RichText::new(*example).monospace().size(11.5).color(t::TEXT));
                ui.label(RichText::new(*meaning).size(11.5).color(t::TEXT_DIM));
            }
            ui.end_row();
        }
    });
    ui.add_space(4.0);
    ui.label(RichText::new("ignora maiúsculas e acentos").size(11.0).color(t::TEXT_DIM));
}

fn rule(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, t::LINE));
}

/// One half of the sort buttons.
fn segment(ui: &mut Ui, w: f32, text: &str, on: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::CLICK);
    let p = ui.painter();
    let fill = if on {
        t::CHIP_ON
    } else if resp.hovered() {
        t::HOVER
    } else {
        Color32::TRANSPARENT
    };
    p.rect_filled(rect, 5.0, fill);
    p.rect_stroke(rect, 5.0, Stroke::new(1.0, if on { t::CHIP_ON_HOT } else { t::LINE_STRONG }), StrokeKind::Inside);
    p.text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(12.5), t::TEXT);
    resp
}

/// Text that acts as a button.
fn link(ui: &mut Ui, text: &str, color: Color32) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(12.0), color);
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::CLICK);
    let color = if resp.hovered() { t::TEXT } else { color };
    ui.painter().galley(rect.min, galley, color);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn button(ui: &mut Ui, text: &str, primary: bool) -> egui::Response {
    let font = FontId::proportional(12.5);
    let color = if primary { t::INPUT_BG } else { t::TEXT };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 26.0, 26.0), Sense::CLICK);
    let p = ui.painter();
    if primary {
        p.rect_filled(rect, 5.0, if resp.hovered() { Color32::from_rgb(0x7a, 0xa8, 0xd6) } else { t::ACCENT });
    } else {
        if resp.hovered() {
            p.rect_filled(rect, 5.0, t::HOVER);
        }
        p.rect_stroke(rect, 5.0, Stroke::new(1.0, t::LINE_STRONG), StrokeKind::Inside);
    }
    p.galley(rect.center() - galley.size() / 2.0, galley, color);
    resp
}

/// A line of the value list: tick, value, count, and a bar for its share.
fn value_row(ui: &mut Ui, it: &Item, on: bool, max: u64) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::CLICK);
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, 3.0, t::HOVER);
    }
    let share = (it.count as f32 / max.max(1) as f32).clamp(0.0, 1.0);
    let bar = Rect::from_min_size(pos2(rect.left(), rect.top() + 4.0), vec2(rect.width() * share, rect.height() - 8.0));
    p.rect_filled(bar, 2.0, t::VALUE_BAR);
    let tick = Rect::from_center_size(pos2(rect.left() + 13.0, rect.center().y), vec2(13.0, 13.0));
    if on {
        p.rect_filled(tick, 3.0, t::ACCENT);
        let s = Stroke::new(1.7, t::INPUT_BG);
        let a = pos2(tick.left() + 3.0, tick.center().y + 0.2);
        let b = pos2(tick.left() + 5.6, tick.bottom() - 3.4);
        let c = pos2(tick.right() - 3.0, tick.top() + 3.6);
        p.line_segment([a, b], s);
        p.line_segment([b, c], s);
    } else {
        p.rect_stroke(tick, 3.0, Stroke::new(1.0, t::TEXT_DIM), StrokeKind::Inside);
    }
    let count = p.layout_no_wrap(fmt_int(it.count as usize), FontId::monospace(11.0), t::TEXT_DIM);
    let right = rect.right() - 8.0;
    p.galley(pos2(right - count.size().x, rect.center().y - count.size().y / 2.0), count.clone(), t::TEXT_DIM);
    let color = if it.key.is_empty() { t::TEXT_DIM } else { t::kind_color(it.kind) };
    let clip = Rect::from_min_max(pos2(tick.right() + 8.0, rect.top()), pos2(right - count.size().x - 8.0, rect.bottom()));
    p.with_clip_rect(clip).text(
        pos2(clip.left(), rect.center().y),
        Align2::LEFT_CENTER,
        it.shown(),
        FontId::monospace(12.0),
        color,
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::csv::CsvTable;

    fn items(texts: &[&str]) -> Vec<Item> {
        texts
            .iter()
            .map(|s| Item { key: fold(s), label: s.to_string(), count: 1, kind: Kind::Text, month: None, num: None })
            .collect()
    }

    fn pick(only: bool, keys: &[&str]) -> Pick {
        Pick { only, set: keys.iter().map(|k| (fold(k), k.to_string())).collect() }
    }

    #[test]
    fn conditions_read_back() {
        assert_eq!(cond_expr(Op::Contains, " sa ", ""), "sa");
        assert_eq!(cond_expr(Op::Contains, "", ""), "");
        assert_eq!(cond_expr(Op::NotContains, "=x", ""), "!\"=x\"");
        assert_eq!(cond_expr(Op::StartsWith, "a.b/c", ""), "/^a\\.b\\/c/");
        assert_eq!(cond_expr(Op::Between, "10", "20"), ">=10 <=20");
        assert_eq!(cond_expr(Op::Between, "", "20"), "<=20");
        assert_eq!(cond_expr(Op::Empty, "", ""), "=");
        assert_eq!(cond_expr(Op::Gt, "", ""), "");
        let holds = |op: Op, a: &str, text: &str| {
            let f = Filter::new(0, &cond_expr(op, a, ""), true).unwrap().unwrap();
            f.matches(&Cell { text: text.into(), kind: crate::util::classify(text, true) }, true, &mut String::new())
        };
        assert!(holds(Op::StartsWith, "são", "São Paulo"));
        assert!(!holds(Op::StartsWith, "paulo", "São Paulo"));
        assert!(holds(Op::EndsWith, "a/b", "x a/b"));
        assert!(holds(Op::NotContains, "=x", "abc"));
        assert!(!holds(Op::NotContains, "=x", "a=x"));
        assert!(holds(Op::Regex, "^a/b$", "a/b"));
    }

    #[test]
    fn picks_write_the_shorter_filter() {
        let all = items(&["SP", "RJ", "MG", "BA", ""]);
        let b = |p: &Pick| build(Op::Contains, "", "", p, &all, true, true);
        assert_eq!(b(&Pick::default()).expr, "");
        // Few ticked: list them; few left out: exclude them.
        assert_eq!(b(&pick(false, &["RJ", "MG", "BA", ""])).expr, "=SP");
        assert_eq!(b(&pick(false, &["RJ", "MG", "BA", ""])).summary, "SP");
        assert_eq!(b(&pick(false, &["MG"])).expr, "!=MG");
        assert_eq!(b(&pick(false, &["MG", ""])).summary, "exceto MG +1");
        assert_eq!(b(&pick(false, &["MG", ""])).expr, "!=MG !=");
        assert_eq!(b(&pick(true, &["SP", "RJ"])).expr, "=SP|=RJ");
        assert_eq!(b(&pick(true, &[])).expr, NOTHING);
        // Not all values known: exclude, never list.
        let partial = build(Op::Contains, "", "", &pick(false, &["RJ", "MG", "BA"]), &all, true, false);
        assert_eq!(partial.expr, "!=RJ !=MG !=BA");
        // A condition stays, in each of its alternatives.
        let few = items(&["Santos", "Salvador", "Sorocaba"]);
        let c = build(Op::Contains, "sa|so", "", &pick(false, &["Santos"]), &few, true, true);
        assert_eq!(c.expr, "sa !=Santos|so !=Santos");
        assert_eq!(c.summary, "sa|so, exceto Santos");
        // Before the column is counted, the picks alone.
        assert_eq!(build(Op::Contains, "", "", &pick(false, &["MG"]), &[], false, false).expr, "!=MG");
        assert_eq!(build(Op::Contains, "", "", &pick(true, &["SP"]), &[], false, false).expr, "=SP");
    }

    #[test]
    fn months_become_ranges() {
        let mut list: Vec<Item> = [(2026, 1), (2026, 2), (2026, 3), (2026, 4)].iter().map(|&(y, m)| month_item(y, m, 1)).collect();
        list.push(Item { key: String::new(), label: String::new(), count: 1, kind: Kind::Empty, month: None, num: None });
        let p = Pick { only: false, set: [("2026-03".to_string(), "mar 2026".to_string())].into() };
        let b = build(Op::Contains, "", "", &p, &list, true, true);
        assert_eq!(b.expr, ">=01/01/2026 <=28/02/2026|>=01/04/2026 <=30/04/2026|=");
        let f = Filter::new(0, &b.expr, true).unwrap().unwrap();
        let holds = |s: &str| f.matches(&Cell { text: s.into(), kind: crate::util::classify(s, true) }, true, &mut String::new());
        assert!(holds("2026-02-28 23:59"));
        assert!(!holds("15/03/2026"));
        assert!(holds(""));
        let after = build(Op::After, "10/02/2026", "", &p, &list, true, true);
        assert_eq!(after.expr, ">10/02/2026 >=01/01/2026 <=28/02/2026|>10/02/2026 >=01/04/2026 <=30/04/2026|=");
    }

    #[test]
    fn counts_values_past_the_other_filters() {
        let table: Arc<dyn Table> = Arc::new(CsvTable::from_text(
            "uf;v;d\nSP;1;2026-01-05\nRJ;2;2026-01-20\nsp;3;2026-02-01\n;4;\nSP;5;2026-03-09 10:00\n".into(),
            b';',
            "UTF-8",
        ));
        let other = Filter::new(1, "<5", true).unwrap().unwrap();
        let v = count(&*table, 0, &[other], 1, &Shared::default()).unwrap();
        assert!(v.complete);
        assert_eq!(v.rows, 4);
        let got: Vec<(String, u64)> = v.entries.iter().map(|e| (e.text.clone(), e.count)).collect();
        assert_eq!(got, [("SP".to_string(), 2), ("RJ".to_string(), 1), (String::new(), 1)]);
        let dates = count(&*table, 2, &[], 1, &Shared::default()).unwrap();
        assert_eq!(dates.kind, ColKind::Date);
        let mut list = list_items(&dates, ColKind::Date, None, true);
        sort_items(&mut list, Order::Az);
        let months: Vec<(&str, u64)> = list.iter().map(|it| (it.shown(), it.count)).collect();
        assert_eq!(months, [("jan 2026", 2), ("fev 2026", 1), ("mar 2026", 1), ("(vazia)", 1)]);
        let nums = count(&*table, 1, &[], 1, &Shared::default()).unwrap();
        assert_eq!(nums.kind, ColKind::Number);
        assert_eq!(nums.sample.len(), 5);
    }
}
