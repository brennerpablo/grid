//! The insights and the problems, from columns that already have a role.

use std::collections::{HashMap, HashSet};

use super::fmt;
use super::parse::{self, Pattern, SHAPES};
use super::read::{Col, Data, Layout, NULL, OTHER};
use super::roles::{self, Info, Role};
use super::{Bar, Finding, GridFilter, Insight, InsightKind, Issue, Main, Point, Profile, Severity, Stat, Tile, TileAction, Tone};
use crate::query;
use crate::util;

/// Most insights shown.
const MAX_INSIGHTS: usize = 12;

fn sorted(v: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut v: Vec<f64> = v.filter(|x| x.is_finite()).collect();
    v.sort_by(|a, b| a.total_cmp(b));
    v
}

fn quantile(s: &[f64], q: f64) -> f64 {
    if s.is_empty() {
        return f64::NAN;
    }
    let pos = q * (s.len() - 1) as f64;
    let (i, f) = (pos.floor() as usize, pos.fract());
    if i + 1 < s.len() { s[i] + (s[i + 1] - s[i]) * f } else { s[i] }
}

fn mean(s: &[f64]) -> f64 {
    if s.is_empty() { f64::NAN } else { s.iter().sum::<f64>() / s.len() as f64 }
}

/// Whether groups differ by more than chance: some group's mean sits 3.5
/// standard errors or more away from the overall mean. Many small groups
/// always spread a little; this keeps that noise out of the notes.
fn differs(groups: &[(u32, Vec<f64>)]) -> bool {
    let all: Vec<f64> = groups.iter().flat_map(|g| g.1.iter().copied()).collect();
    let n = all.len() as f64;
    if groups.len() < 2 || n < 3.0 {
        return false;
    }
    let mu = mean(&all);
    let sd = (all.iter().map(|x| (x - mu).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
    if sd == 0.0 {
        return false;
    }
    groups.iter().any(|g| ((mean(&g.1) - mu) / (sd / (g.1.len() as f64).sqrt())).abs() >= 3.5)
}

fn stat(label: &str, value: String) -> Stat {
    Stat { label: label.to_string(), value }
}

/// "a", "a e b", "a, b e c".
fn join_and(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [a] => a.clone(),
        [rest @ .., last] => format!("{} e {last}", rest.join(", ")),
    }
}

/// Words a name may end with to say its values are in thousands or millions.
const SCALE_WORDS: [&str; 15] =
    ["mil", "milhares", "milhoes", "bilhoes", "thousands", "millions", "billions", "centavos", "cents", "reais", "r$", "brl", "usd", "em", "de"];

/// What the builder works from.
struct Ctx<'a> {
    data: &'a Data,
    infos: &'a [Info],
    /// Measure values with sentinels like -999 and typos far above the rest
    /// taken out.
    clean: HashMap<usize, Vec<f64>>,
    /// Per measure, the rows (into the analyzed rows) taken out for being far
    /// above the rest.
    outliers: HashMap<usize, Vec<usize>>,
    /// Columns past the header, filled only by rows with extra fields.
    extra: Vec<usize>,
    /// Columns repeating an earlier one: (column, the earlier one, share equal).
    twins: Vec<(usize, usize, f64)>,
    /// A chart of accounts: the code column, its levels, and the rows of the
    /// upper levels, which add up the ones below and stay out of the sums.
    tree: Option<Tree>,
    /// Columns that are the product or sum of others, row by row.
    relations: Vec<Relation>,
    today: f64,
    rows: usize,
}

impl Ctx<'_> {
    fn col(&self, c: usize) -> &Col {
        &self.data.cols[c]
    }

    fn name(&self, c: usize) -> String {
        let col = self.col(c);
        if col.name == util::col_name(col.index) {
            return format!("Coluna {}", col.name);
        }
        let h = fmt::humanize(&col.name);
        if self.infos[c].scale != 1.0 && !self.infos[c].pct {
            // "PIB mil reais" is shown in reais already.
            let mut words: Vec<&str> = h.split(' ').collect();
            while words.len() > 1 && words.last().is_some_and(|w| SCALE_WORDS.contains(&util::fold(w).as_str())) {
                words.pop();
            }
            return words.join(" ");
        }
        h
    }

    /// The name inside a sentence: "Data anúncio" → "data anúncio", and
    /// English Title Case too ("Deal Stage" → "deal stage"); "UF" stays.
    fn lower(&self, c: usize) -> String {
        let h = self.name(c);
        let down = |w: &str| {
            let mut chars = w.chars();
            match chars.next() {
                Some(f) if chars.clone().next().is_some_and(|n| n.is_lowercase()) => f.to_lowercase().chain(chars).collect(),
                _ => w.to_string(),
            }
        };
        let title = h.split(' ').filter(|w| w.chars().next().is_some_and(char::is_alphabetic)).all(|w| w.chars().next().is_some_and(char::is_uppercase));
        if title {
            h.split(' ').map(down).collect::<Vec<_>>().join(" ")
        } else {
            down(&h)
        }
    }

    fn nums(&self, c: usize) -> &[f64] {
        self.clean.get(&c).map_or(&self.col(c).num, |v| v.as_slice())
    }

    fn value(&self, c: usize, v: f64) -> String {
        let i = &self.infos[c];
        if let Some(secs) = i.duration {
            return fmt::duration_days(v * secs / 86_400.0);
        }
        let mut s = fmt::value(v * i.scale, i.money, i.pct);
        if let Some(u) = &i.unit
            && i.money.is_none()
            && !i.pct
        {
            s = format!("{s} {u}");
        }
        s
    }

    fn of_role(&self, f: impl Fn(Role) -> bool) -> Vec<usize> {
        (0..self.infos.len()).filter(|&c| f(self.infos[c].role)).collect()
    }

    /// The column's name for messages, with its letter when another column
    /// has the same name.
    fn label(&self, c: usize) -> String {
        let col = self.col(c);
        let base = label_of(col);
        if self.data.cols.iter().any(|o| o.index != col.index && o.name == col.name) {
            format!("{base} ({})", util::col_name(col.index))
        } else {
            base
        }
    }

    /// Left out of the insights: stray fields and copies of other columns.
    fn skipped(&self, c: usize) -> bool {
        self.extra.contains(&c) || self.twins.iter().any(|t| t.0 == c)
    }
}

/// Builds everything the report lists besides the columns.
/// What [`build`] works out.
pub struct Built {
    pub insights: Vec<Insight>,
    pub issues: Vec<Issue>,
    pub notes: Vec<String>,
    /// One per column of `data`.
    pub profiles: Vec<Profile>,
    pub strip: Vec<Tile>,
    pub tiles: Vec<Tile>,
    pub findings: Vec<Finding>,
    pub little: Option<String>,
    pub main: Option<Main>,
}

/// `total` is the table's data rows, read or not (for a sampled table).
pub fn build(data: &Data, infos: &[Info], layout: &Layout, today: f64, total: usize) -> Built {
    let mut issues = Vec::new();
    let mut clean = HashMap::new();
    let mut outliers = HashMap::new();
    for c in 0..infos.len() {
        if infos[c].role != Role::Measure {
            continue;
        }
        let col = &data.cols[c];
        let mut vals: Option<Vec<f64>> = None;
        if let Some((v, n, cleaned)) = sentinel(col) {
            issues.push(Issue {
                severity: Severity::High,
                col: Some(c),
                text: format!(
                    "{}: o valor {} aparece {} vezes ({}) e fica longe de todos os outros. Parece um código de \"sem dado\"; ficou fora das contas.",
                    label_of(col),
                    fmt::plain(v, 2),
                    fmt::count(n),
                    fmt::share(n as f64, col.nonnull() as f64)
                ),
                count: n,
                rows: Vec::new(),
            });
            vals = Some(cleaned);
        }
        let far = far_above(vals.as_deref().unwrap_or(&col.num));
        if !far.is_empty() {
            let v = vals.get_or_insert_with(|| col.num.clone());
            for &i in &far {
                v[i] = f64::NAN;
            }
            outliers.insert(c, far);
        }
        if let Some(v) = vals {
            clean.insert(c, v);
        }
    }
    // Upper levels of a chart of accounts already sum the lower ones.
    let tree = tree(data);
    if let Some(t) = &tree {
        for c in (0..infos.len()).filter(|&c| infos[c].role == Role::Measure) {
            let v = clean.entry(c).or_insert_with(|| data.cols[c].num.clone());
            for &i in &t.parents {
                v[i] = f64::NAN;
            }
        }
    }
    let extra = match data.header_len {
        Some(h) if h > 0 => (h..data.cols.len()).filter(|&c| data.cols[c].filled > 0 && (data.cols[c].filled as usize) * 2 < data.rows.len()).collect(),
        _ => Vec::new(),
    };
    let mut cx = Ctx { data, infos, clean, outliers, extra, twins: twins(data), tree, relations: Vec::new(), today, rows: data.rows.len() };
    cx.relations = relations(&cx);
    let insights = insights(&cx);
    issues.extend(quality(&cx));
    issues.sort_by(|a, b| a.severity.cmp(&b.severity).then(b.count.cmp(&a.count)));
    let notes = notes(&cx, layout);
    let profiles = (0..infos.len()).map(|c| profile(&cx, c)).collect();
    let main = main_figure(&cx, &insights);
    let (strip, tiles) = headline(&cx, &insights, &issues, total);
    let findings = findings(&insights);
    let little = little(&cx, &insights);
    Built { insights, issues, notes, profiles, strip, tiles, findings, little, main }
}

/// The measure the report leads with: the first one summed up on its own.
fn lead_measure(insights: &[Insight]) -> Option<usize> {
    insights.iter().find(|i| matches!(i.kind, InsightKind::Measure | InsightKind::Flow) && i.cols.len() == 1).map(|i| i.cols[0])
}

fn main_figure(cx: &Ctx<'_>, insights: &[Insight]) -> Option<Main> {
    let m = lead_measure(insights)?;
    let s = sorted(cx.nums(m).iter().copied());
    if s.is_empty() {
        return None;
    }
    let median = quantile(&s, 0.5);
    Some(Main { col: cx.col(m).index, name: cx.name(m), median, text: cx.value(m, median) })
}

/// The values of a column by how often they come, most common first.
fn by_count(col: &Col) -> Vec<u32> {
    let mut ids: Vec<u32> = (0..col.dict.len() as u32).filter(|&id| col.dict[id as usize].count > 0).collect();
    ids.sort_by(|&a, &b| col.dict[b as usize].count.cmp(&col.dict[a as usize].count).then(a.cmp(&b)));
    ids
}

/// "38% maior" or "12% menor": how far `x` sits from `base`.
fn above(x: f64, base: f64) -> Option<String> {
    if base == 0.0 || !x.is_finite() || !base.is_finite() {
        return None;
    }
    let ch = x / base - 1.0;
    (ch.abs() >= 0.1).then(|| format!("{} {}", fmt::share(ch.abs(), 1.0), if ch > 0.0 { "acima" } else { "abaixo" }))
}

/// Four or five figures for the strip above the grid, and the big numbers
/// on top of the summary page.
fn headline(cx: &Ctx<'_>, insights: &[Insight], issues: &[Issue], total: usize) -> (Vec<Tile>, Vec<Tile>) {
    let tile = |label: String, value: String, aside: String, detail: String, tone: Tone, action: TileAction| Tile { label, value, aside, detail, tone, action };
    let mut strip = Vec::new();
    let mut tiles = vec![tile("Linhas".into(), fmt::count(total), String::new(), String::new(), Tone::Plain, TileAction::None)];
    if let Some(m) = lead_measure(insights) {
        let s = sorted(cx.nums(m).iter().copied());
        if !s.is_empty() {
            let (med, avg) = (quantile(&s, 0.5), mean(&s));
            let flow = insights.iter().any(|i| i.kind == InsightKind::Flow && i.cols == [m]);
            if flow {
                // Money in and out: the balance says more than a median.
                let sum: f64 = s.iter().sum();
                let (ins, outs): (f64, f64) = s.iter().fold((0.0, 0.0), |(a, b), &x| if x >= 0.0 { (a + x, b) } else { (a, b + x) });
                let tone = if sum >= 0.0 { Tone::Good } else { Tone::Bad };
                strip.push(tile(format!("{} · saldo", cx.lower(m)), cx.value(m, sum), String::new(), format!("entradas {}, saídas {}", cx.value(m, ins), cx.value(m, outs)), tone, TileAction::Column(m)));
                tiles.push(tile(format!("{} · saldo", cx.name(m)), cx.value(m, sum), String::new(), String::new(), tone, TileAction::Column(m)));
            } else {
                let detail = match above(avg, med) {
                    Some(a) => format!("média {}, {a}", cx.value(m, avg)),
                    None => format!("média {}", cx.value(m, avg)),
                };
                strip.push(tile(format!("{} · mediana", cx.lower(m)), cx.value(m, med), String::new(), detail, Tone::Number, TileAction::Column(m)));
                tiles.push(tile(format!("{} · mediana", cx.name(m)), cx.value(m, med), String::new(), String::new(), Tone::Number, TileAction::Column(m)));
                if cx.infos[m].additive {
                    tiles.push(tile(format!("{} · soma", cx.name(m)), cx.value(m, s.iter().sum()), String::new(), String::new(), Tone::Number, TileAction::Column(m)));
                }
            }
        }
    }
    if let Some(g) = insights.iter().find(|i| i.kind == InsightKind::Count && i.cols.len() == 1).map(|i| i.cols[0]) {
        let col = cx.col(g);
        let ids = by_count(col);
        let filled = col.nonnull() as f64;
        if let Some(&top) = ids.first() {
            let share = |id: u32| fmt::share(col.dict[id as usize].count as f64, filled);
            let distinct = col.distinct();
            let mut detail = format!("{} {}", fmt::count(distinct), if distinct == 1 { "valor" } else { "valores" });
            if let Some(&second) = ids.get(1) {
                detail.push_str(&format!(" · {} {}", col.label(second), share(second)));
            }
            let action = filter_for(col, top).map_or(TileAction::Column(g), TileAction::Filter);
            strip.push(tile(format!("{} · mais comum", cx.lower(g)), col.label(top).to_string(), share(top), detail, Tone::Plain, action));
            tiles.push(tile(format!("{} · valores", cx.name(g)), fmt::count(distinct), String::new(), String::new(), Tone::Plain, TileAction::Column(g)));
        }
    }
    if let Some(i) = insights.iter().find(|i| i.kind == InsightKind::Compare && i.bars.len() >= 2 && i.cols.len() == 2) {
        let (m, g) = (i.cols[0], i.cols[1]);
        let hi = i.bars.iter().max_by(|a, b| a.value.total_cmp(&b.value));
        let lo = i.bars.iter().min_by(|a, b| a.value.total_cmp(&b.value));
        if let (Some(hi), Some(lo)) = (hi, lo) {
            let what = if cx.infos[m].additive { "maior soma" } else { "maior mediana" };
            let action = hi.filter.clone().map_or(TileAction::None, TileAction::Filter);
            strip.push(tile(
                format!("{} × {} · {what}", cx.lower(m), cx.lower(g)),
                hi.label.clone(),
                cx.value(m, hi.value),
                format!("menor: {} {}", lo.label, cx.value(m, lo.value)),
                Tone::Plain,
                action,
            ));
        }
    }
    if let Some(i) = insights.iter().find(|i| i.kind == InsightKind::Ratio)
        && let Some(st) = i.stats.first()
    {
        let detail = i.bars.first().map(|b| format!("{} {}", b.label, b.text)).unwrap_or_default();
        strip.push(tile(format!("{} · mediana", i.title), st.value.clone(), String::new(), detail, Tone::Number, TileAction::None));
        tiles.push(tile(format!("{} · mediana", i.title), st.value.clone(), String::new(), String::new(), Tone::Number, TileAction::None));
    }
    if let Some(i) = insights.iter().find(|i| i.kind == InsightKind::Trend && i.cols.len() == 1)
        && let Some(st) = i.stats.iter().find(|s| s.label == "Período")
    {
        tiles.push(tile(format!("Período ({})", cx.lower(i.cols[0])), st.value.clone(), String::new(), String::new(), Tone::Date, TileAction::Column(i.cols[0])));
    }
    strip.truncate(4);
    let alerts: Vec<&Issue> = issues.iter().filter(|i| i.severity != Severity::Low).collect();
    let high = alerts.iter().any(|i| i.severity == Severity::High);
    let value = match alerts.len() {
        0 => "sem alertas".to_string(),
        1 => "1 alerta".to_string(),
        n => format!("{n} alertas"),
    };
    let detail = alerts.first().map_or_else(
        || if issues.is_empty() { "nada a apontar".to_string() } else { fmt::plural(issues.len(), "observação", "observações") },
        |i| {
            let t: String = i.text.chars().take(46).collect();
            if t.len() < i.text.len() { format!("{t}…") } else { t }
        },
    );
    let tone = if high { Tone::Bad } else if alerts.is_empty() { Tone::Good } else { Tone::Number };
    strip.push(tile("qualidade".into(), value, String::new(), detail, tone, TileAction::Quality));
    tiles.truncate(5);
    (strip, tiles)
}

/// Sentences from the cards, each with the filter of its first bar.
fn findings(insights: &[Insight]) -> Vec<Finding> {
    insights
        .iter()
        .filter_map(|i| {
            let note = i.note.as_deref()?.trim();
            if note.is_empty() || note.starts_with("Calculado") {
                return None;
            }
            let filter = i.bars.first().and_then(|b| b.filter.clone());
            Some(Finding { text: note.to_string(), filter })
        })
        .take(6)
        .collect()
}

/// Why the report has little to say: no numbers, no dates, no values that
/// repeat (a list of contacts).
fn little(cx: &Ctx<'_>, insights: &[Insight]) -> Option<String> {
    let rich = insights.iter().any(|i| !matches!(i.kind, InsightKind::Count | InsightKind::Distribution));
    let counts = insights.iter().filter(|i| matches!(i.kind, InsightKind::Count | InsightKind::Distribution)).count();
    if rich || counts > 1 {
        return None;
    }
    let used: Vec<usize> = (0..cx.infos.len()).filter(|&c| cx.col(c).filled > 0).collect();
    let texty = used.iter().all(|&c| matches!(cx.infos[c].role, Role::Text | Role::Id | Role::Code(_) | Role::Constant));
    Some(if used.is_empty() {
        "O arquivo não tem dados.".to_string()
    } else if texty {
        format!(
            "Nada para somar ou agrupar: {} texto e quase todo valor é diferente.",
            if used.len() == 1 { "a coluna é".to_string() } else { format!("as {} colunas são", used.len()) }
        )
    } else {
        "Pouco para resumir: não há colunas de números nem de datas, e quase todo valor é diferente.".to_string()
    })
}

/// A column in a few lines and a small chart, for the summary page.
fn profile(cx: &Ctx<'_>, c: usize) -> Profile {
    let col = cx.col(c);
    let info = &cx.infos[c];
    let rows = cx.rows.max(1) as f64;
    let filled = col.nonnull() as f64;
    let distinct = col.distinct();
    let mut p = Profile {
        line: format!("{} preenchida · {} {}", fmt::share(filled, rows), fmt::count(distinct), if distinct == 1 { "distinto" } else { "distintos" }),
        ..Profile::default()
    };
    if col.filled == 0 {
        p.line = "vazia".into();
        return p;
    }
    match info.role {
        Role::Measure => {
            let s = sorted(cx.nums(c).iter().copied());
            if !s.is_empty() {
                p.figures = format!("mediana {} · média {}", cx.value(c, quantile(&s, 0.5)), cx.value(c, mean(&s)));
                let show = |v: f64| cx.value(c, v);
                p.spark = histogram(&s, &show).iter().map(|x| x.value).collect();
                p.ends = Some((show(s[0]), show(s[s.len() - 1])));
            }
        }
        Role::Discrete | Role::Year => {
            let mut counts: HashMap<i64, usize> = HashMap::new();
            for x in col.num.iter().filter(|x| x.is_finite()) {
                *counts.entry(x.round() as i64).or_default() += 1;
            }
            let mut keys: Vec<i64> = counts.keys().copied().collect();
            keys.sort_unstable();
            if let (Some(&lo), Some(&hi)) = (keys.first(), keys.last()) {
                if hi - lo <= 30 {
                    p.spark = (lo..=hi).map(|k| counts.get(&k).copied().unwrap_or(0) as f64).collect();
                } else {
                    p.spark = keys.iter().map(|k| counts[k] as f64).collect();
                }
                p.ends = Some((lo.to_string(), hi.to_string()));
                if let Some((k, _)) = counts.iter().max_by_key(|(k, n)| (**n, -**k)) {
                    p.note = format!("mais comum: {k}");
                }
            }
        }
        Role::Date => {
            let s = sorted(col.date.iter().copied());
            if !s.is_empty() {
                let (lo, hi) = (quantile(&s, 0.005), quantile(&s, 0.995));
                let span = hi - lo;
                let g = if monthly(cx, c) || (92.0..=4.0 * 366.0).contains(&span) {
                    Gran::Month
                } else if span < 92.0 {
                    Gran::Day
                } else {
                    Gran::Year
                };
                let (k0, k1) = (bucket(lo, g), bucket(hi, g));
                if k1 >= k0 && k1 - k0 <= 400 {
                    let mut counts = vec![0.0f64; (k1 - k0 + 1) as usize];
                    for &x in &s {
                        let k = bucket(x, g);
                        if (k0..=k1).contains(&k) {
                            counts[(k - k0) as usize] += 1.0;
                        }
                    }
                    let peak = (0..counts.len()).max_by(|&a, &b| counts[a].total_cmp(&counts[b])).unwrap_or(0);
                    p.note = format!("{} por {} · pico em {}", "linhas", gran_word(g).0, bucket_label(k0 + peak as i64, g));
                    p.ends = Some((bucket_label(k0, g), bucket_label(k1, g)));
                    p.spark = counts;
                }
                p.figures = format!("{} → {}", fmt::date(s[0]), fmt::date(s[s.len() - 1]));
            }
        }
        Role::Bool => {
            let (mut yes, mut no) = (0u32, 0u32);
            for (id, e) in col.dict.iter().enumerate() {
                match info.truth.get(id).copied().flatten() {
                    Some(true) => yes += e.count,
                    Some(false) => no += e.count,
                    None => {}
                }
            }
            let n = f64::from(yes + no).max(1.0);
            p.spark = vec![f64::from(yes), f64::from(no)];
            p.figures = format!("sim {} · não {}", fmt::share(f64::from(yes), n), fmt::share(f64::from(no), n));
        }
        Role::Empty => p.line = "vazia".into(),
        _ => {
            let ids = by_count(col);
            for &id in ids.iter().take(3) {
                let n = col.dict[id as usize].count as f64;
                p.top.push(Bar { label: col.label(id).to_string(), value: n, text: fmt::share(n, filled), filter: filter_for(col, id) });
            }
            let rest = distinct.saturating_sub(3);
            if rest > 0 {
                let shown: f64 = p.top.iter().map(|b| b.value).sum();
                let n = (filled - shown).max(0.0);
                let label = format!("outros {}", fmt::count(rest));
                p.top.push(Bar { label, value: n, text: fmt::share(n, filled), filter: None });
            }
            if info.role == Role::Id {
                let repeats = col.repeats();
                p.note = if repeats == 0 { "todos diferentes".into() } else { format!("{} repetidos", fmt::count(repeats)) };
            }
        }
    }
    p
}

/// How a column follows from others: `a` = `parts[0]` × `parts[1]` (less a
/// discount), plus `parts[2]` (shipping), a sum of the parts with their
/// signs, or the previous row's `a` + `parts[0]` (a running balance).
struct Relation {
    a: usize,
    parts: Vec<usize>,
    op: Op,
    discount: Option<usize>,
    /// Rows where all the columns have a value, and those that do not add up.
    n: usize,
    bad: Vec<usize>,
}

#[derive(Clone, PartialEq)]
enum Op {
    Times,
    /// `parts[0]` × `parts[1]` + `parts[2]`: quantity × price + shipping.
    TimesPlus,
    /// Each part times its sign (1 or −1): "produtos − desconto + frete".
    Sum(Vec<f64>),
    Running,
}

/// Totals that should follow from other columns, checked row by row. Of
/// the ways that fit, the one that holds in most rows wins (the shorter on
/// a tie); it counts when it holds in at least 80% of them, and then the
/// rest are worth a look.
fn relations(cx: &Ctx<'_>) -> Vec<Relation> {
    const TOTALS: [&str; 12] = ["total", "valor", "resultado", "saldo", "liquido", "lucro", "subtotal", "bruto", "montante", "amount", "balance", "net"];
    let twin = |c: usize| cx.twins.iter().any(|t| t.0 == c);
    let usable = |c: usize| match cx.infos[c].role {
        Role::Measure => true,
        Role::Discrete => !cx.infos[c].rating,
        _ => false,
    };
    let measures: Vec<usize> = (0..cx.infos.len()).filter(|&c| usable(c) && !cx.skipped(c) && !twin(c)).take(10).collect();
    let discount = measures.iter().copied().find(|&c| cx.infos[c].pct && roles::has_prefix(&cx.infos[c].words, &["desconto", "discount"]));
    let near = |x: f64, y: f64| (x - y).abs() <= 0.011f64.max(x.abs() * 0.005);
    let raw = |c: usize| &cx.col(c).num;
    let mut out = Vec::new();
    for &a in measures.iter().filter(|&&c| cx.infos[c].role == Role::Measure && roles::has(&cx.infos[c].words, &TOTALS)) {
        let others: Vec<usize> = measures.iter().copied().filter(|&c| c != a && Some(c) != discount && !cx.infos[c].pct).collect();
        let va = raw(a);
        let mut best: Option<Relation> = None;
        let mut try_rel = |parts: Vec<usize>, op: Op, disc: Option<usize>| {
            let (mut n, mut bad) = (0usize, Vec::new());
            for i in 0..cx.rows {
                if !va[i].is_finite() {
                    continue;
                }
                let v = |k: usize| raw(parts[k])[i];
                let expected = match &op {
                    Op::Times => {
                        let d = disc.map_or(0.0, |d| {
                            let x = raw(d)[i];
                            if x.is_finite() { x * cx.infos[d].scale / 100.0 } else { 0.0 }
                        });
                        v(0) * v(1) * (1.0 - d)
                    }
                    Op::TimesPlus => v(0) * v(1) + v(2),
                    // A blank part counts as zero ("Adicional noturno" left empty).
                    Op::Sum(signs) if (0..parts.len()).any(|k| v(k).is_finite()) => {
                        (0..parts.len()).map(|k| if v(k).is_finite() { v(k) * signs[k] } else { 0.0 }).sum()
                    }
                    Op::Running if i > 0 => va[i - 1] + v(0),
                    _ => f64::NAN,
                };
                if !expected.is_finite() {
                    continue;
                }
                n += 1;
                if !near(va[i], expected) {
                    bad.push(i);
                    // Clearly not this one.
                    if n >= 30 && bad.len() * 2 > n {
                        return;
                    }
                }
            }
            // A few rows are enough when every one adds up (a summary sheet).
            let holds = (n >= 10 || n >= 3 && bad.is_empty()) && bad.len() * 5 <= n;
            let better = best.as_ref().is_none_or(|b| {
                let (x, y) = (bad.len() as f64 / n as f64, b.bad.len() as f64 / b.n as f64);
                x < y || x == y && parts.len() < b.parts.len()
            });
            if holds && better {
                best = Some(Relation { a, parts, op, discount: disc, n, bad });
            }
        };
        if roles::has(&cx.infos[a].words, &["saldo", "balance"]) {
            for &b in others.iter().filter(|&&b| cx.infos[b].additive || cx.infos[b].money.is_some()) {
                try_rel(vec![b], Op::Running, None);
            }
        }
        for (i, &b) in others.iter().enumerate() {
            for &c in &others[i + 1..] {
                if discount.is_some() {
                    try_rel(vec![b, c], Op::Times, discount);
                }
                try_rel(vec![b, c], Op::Times, None);
                for &d in others.iter().filter(|&&d| d != b && d != c) {
                    try_rel(vec![b, c, d], Op::TimesPlus, None);
                }
            }
        }
        // Sums of two to four columns, each added or taken away.
        let m = others.len();
        for k in 2..=4.min(m) {
            let mut pick: Vec<usize> = (0..k).collect();
            loop {
                for mask in 0..(1u32 << k) - 1 {
                    let signs: Vec<f64> = (0..k).map(|j| if mask >> j & 1 == 1 { -1.0 } else { 1.0 }).collect();
                    try_rel(pick.iter().map(|&j| others[j]).collect(), Op::Sum(signs), None);
                }
                // Next combination of k out of m.
                let Some(j) = (0..k).rev().find(|&j| pick[j] < m - k + j) else { break };
                pick[j] += 1;
                for l in j + 1..k {
                    pick[l] = pick[l - 1] + 1;
                }
            }
        }
        out.extend(best);
    }
    // One equation can be solved for either side ("Saldo atual = Saldo
    // anterior + Débito − Crédito" and "Saldo anterior = …"): keep the form
    // that adds the most, then the column further right.
    let cols = |r: &Relation| {
        let mut v = r.parts.clone();
        v.push(r.a);
        v.extend(r.discount);
        v.sort_unstable();
        v
    };
    let plus = |r: &Relation| match &r.op {
        Op::Sum(signs) => signs.iter().filter(|&&s| s > 0.0).count(),
        _ => r.parts.len(),
    };
    let keep: Vec<bool> = out
        .iter()
        .map(|r| !out.iter().any(|o| !std::ptr::eq(o, r) && cols(o) == cols(r) && (plus(o), o.a) > (plus(r), r.a)))
        .collect();
    let mut keep = keep.into_iter();
    out.retain(|_| keep.next().unwrap_or(true));
    out
}

impl Relation {
    /// "Qtd × Preço unit", "Produtos − Desconto + Frete", "o saldo da linha
    /// anterior + Valor".
    fn formula(&self, cx: &Ctx<'_>) -> String {
        let n = |c: usize| cx.label(c);
        match &self.op {
            Op::Times => {
                let disc = self.discount.map(|d| format!(" × (1 − {})", n(d))).unwrap_or_default();
                format!("{} × {}{disc}", n(self.parts[0]), n(self.parts[1]))
            }
            Op::TimesPlus => format!("{} × {} + {}", n(self.parts[0]), n(self.parts[1]), n(self.parts[2])),
            Op::Sum(signs) => {
                // Added parts first.
                let mut terms: Vec<(f64, usize)> = signs.iter().copied().zip(self.parts.iter().copied()).collect();
                terms.sort_by(|x, y| y.0.total_cmp(&x.0));
                let mut s = n(terms[0].1);
                for (sign, c) in &terms[1..] {
                    s.push_str(if *sign > 0.0 { " + " } else { " − " });
                    s.push_str(&n(*c));
                }
                s
            }
            Op::Running => format!("o saldo da linha anterior + {}", n(self.parts[0])),
        }
    }

    /// Parts of a sum left blank in some rows, where blank must mean zero
    /// for the total to come out right.
    fn blank_parts(&self, cx: &Ctx<'_>) -> Vec<usize> {
        match self.op {
            Op::Sum(_) => self.parts.iter().copied().filter(|&c| cx.col(c).nulls > 0).collect(),
            _ => Vec::new(),
        }
    }
}

/// A status column with cancelled, refused or reversed rows: the column
/// and those values.
fn cancelled(cx: &Ctx<'_>) -> Option<(usize, Vec<u32>)> {
    const STATUS: [&str; 6] = ["status", "situacao", "estado", "state", "stage", "etapa"];
    const VOID: [&str; 14] = [
        "cancel", "estorn", "denegad", "inutiliz", "recusad", "reprovad", "excluid", "anulad", "void", "refund", "rejected",
        "reembols", "chargeback", "devolvid",
    ];
    (0..cx.infos.len()).find_map(|g| {
        let col = cx.col(g);
        if cx.skipped(g) || cx.infos[g].role != Role::Category || col.distinct() > 30 || !roles::has(&cx.infos[g].words, &STATUS) {
            return None;
        }
        let ids: Vec<u32> = (0..col.dict.len() as u32).filter(|&id| VOID.iter().any(|w| col.dict[id as usize].key.starts_with(w))).collect();
        let n: u32 = ids.iter().map(|&id| col.dict[id as usize].count).sum();
        (!ids.is_empty() && (n as f64) < col.nonnull() as f64 * 0.5).then_some((g, ids))
    })
}

struct Tree {
    code: usize,
    levels: usize,
    parents: Vec<usize>,
}

/// Codes like "1", "1.1", "1.1.01" in one of the first columns, where many
/// codes head others: a chart of accounts or any outline with subtotals.
fn tree(data: &Data) -> Option<Tree> {
    for c in 0..data.cols.len().min(3) {
        let col = &data.cols[c];
        if col.overflowed() || col.dict.len() < 6 || col.nulls as usize * 10 > data.rows.len() {
            continue;
        }
        let dotted = |k: &str| k.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
        if !col.dict.iter().all(|e| dotted(&e.key)) {
            continue;
        }
        let levels = col.dict.iter().map(|e| e.key.split('.').count()).max().unwrap_or(1);
        let heads: HashSet<u32> = (0..col.dict.len() as u32)
            .filter(|&id| {
                let k = &col.dict[id as usize].key;
                col.dict.iter().any(|e| e.key.len() > k.len() + 1 && e.key.starts_with(k.as_str()) && e.key.as_bytes()[k.len()] == b'.')
            })
            .collect();
        if levels < 2 || heads.len() * 10 < col.dict.len() {
            continue;
        }
        let parents = (0..data.rows.len()).filter(|&i| heads.contains(&col.cat[i])).collect();
        return Some(Tree { code: c, levels, parents });
    }
    None
}

/// A chart of accounts: the top level as the file sums it, and the largest
/// accounts of the bottom level.
fn tree_insights(cx: &Ctx<'_>, t: &Tree, measures: &[usize], main: Option<usize>) -> Vec<Insight> {
    // The balance at the end, when there is one ("Saldo atual").
    let m = measures
        .iter()
        .copied()
        .rev()
        .find(|&c| roles::has(&cx.infos[c].words, &["saldo", "balance"]) && roles::has(&cx.infos[c].words, &["atual", "final", "closing"]))
        .or(main);
    let Some(m) = m else { return Vec::new() };
    let code = cx.col(t.code);
    let raw = &cx.col(m).num;
    let names = (0..cx.infos.len()).find(|&c| c != t.code && matches!(cx.infos[c].role, Role::Text | Role::Category) && cx.col(c).distinct() * 10 >= cx.rows * 9);
    let label = |i: usize| {
        let k = code.label(code.cat[i]);
        match names {
            Some(n) => format!("{k} {}", cx.col(n).label(cx.col(n).cat[i])),
            None => k.to_string(),
        }
    };
    let mut out = Vec::new();
    let top: Vec<usize> = (0..cx.rows).filter(|&i| !code.label(code.cat[i]).contains('.') && raw[i].is_finite()).collect();
    if top.len() >= 2 {
        out.push(Insight {
            kind: InsightKind::Compare,
            title: format!("{} no primeiro nível", cx.name(m)),
            cols: vec![t.code, m],
            stats: Vec::new(),
            bars: top.iter().map(|&i| Bar { label: label(i), value: raw[i], text: cx.value(m, raw[i]), filter: None }).collect(),
            series: Vec::new(),
            note: Some("Valores do próprio arquivo, que já somam as contas de baixo.".into()),
        });
    }
    let v = cx.nums(m);
    let mut leaves: Vec<usize> = (0..cx.rows).filter(|&i| v[i].is_finite() && v[i] != 0.0).collect();
    leaves.sort_by(|&a, &b| v[b].abs().total_cmp(&v[a].abs()));
    if leaves.len() >= 3 {
        out.push(Insight {
            kind: InsightKind::Compare,
            title: format!("Maiores contas do último nível ({})", cx.lower(m)),
            cols: vec![t.code, m],
            stats: vec![stat("Contas", fmt::count(cx.rows - t.parents.len()))],
            bars: leaves.iter().take(10).map(|&i| Bar { label: label(i), value: v[i], text: cx.value(m, v[i]), filter: None }).collect(),
            series: Vec::new(),
            note: None,
        });
    }
    out
}

/// A value like -999 standing for "no reading": repeated, a round code, and
/// far outside where the other values sit.
fn sentinel(col: &Col) -> Option<(f64, usize, Vec<f64>)> {
    const CODES: [f64; 12] = [-99999.0, -9999.0, -999.0, -99.0, -9.0, -1.0, 99.0, 999.0, 9999.0, 99999.0, 999999.0, 9999999.0];
    let n = col.num.iter().filter(|x| x.is_finite()).count();
    for code in CODES {
        let hits = col.num.iter().filter(|&&x| x == code).count();
        if hits < 3 || hits * 500 < n {
            continue;
        }
        let rest = sorted(col.num.iter().copied().filter(|&x| x != code));
        if rest.len() < 10 {
            continue;
        }
        let (lo, hi) = (quantile(&rest, 0.01), quantile(&rest, 0.99));
        let spread = (hi - lo).max(1e-9);
        let far = if code < 0.0 { lo - code > spread * 0.5 && lo >= 0.0 || lo - code > spread * 3.0 } else { code - hi > spread * 3.0 };
        if far {
            let cleaned = col.num.iter().map(|&x| if x == code { f64::NAN } else { x }).collect();
            return Some((code, hits, cleaned));
        }
    }
    None
}

/// Values orders of magnitude above the rest, like a price typed with three
/// zeros too many: within the top 1%, a jump of 8× or more from the value
/// below, landing at 30× the median or more. Long tails (file sizes, city
/// populations) climb gradually and are left alone, and so are ledgers with
/// both signs.
fn far_above(v: &[f64]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..v.len()).filter(|&i| v[i].is_finite() && v[i] > 0.0).collect();
    let n = idx.len();
    let negs = v.iter().filter(|x| **x < 0.0).count();
    if n < 20 || negs * 10 > n {
        return Vec::new();
    }
    idx.sort_by(|&a, &b| v[a].total_cmp(&v[b]));
    let med = v[idx[n / 2]];
    let k = (n / 100).max(1);
    let mut best: Option<(f64, usize)> = None;
    for j in n - k..n {
        let (lo, hi) = (v[idx[j - 1]], v[idx[j]]);
        let jump = hi / lo;
        if jump >= 8.0 && hi >= med * 30.0 && best.is_none_or(|b| jump > b.0) {
            best = Some((jump, j));
        }
    }
    best.map(|(_, j)| idx[j..].to_vec()).unwrap_or_default()
}

/// Columns that repeat an earlier one in nearly every row they both fill.
fn twins(d: &Data) -> Vec<(usize, usize, f64)> {
    let mut out: Vec<(usize, usize, f64)> = Vec::new();
    for b in 1..d.cols.len() {
        let cb = &d.cols[b];
        if cb.filled == 0 || cb.distinct() < 2 {
            continue;
        }
        for a in 0..b {
            let ca = &d.cols[a];
            if ca.filled == 0 || ca.distinct() < 2 || out.iter().any(|t| t.0 == a) {
                continue;
            }
            let (mut both, mut same, mut nulls_differ) = (0usize, 0usize, false);
            for (i, (x, y)) in ca.cat.iter().zip(&cb.cat).enumerate() {
                if (*x == NULL) != (*y == NULL) {
                    nulls_differ = true;
                }
                if *x == NULL || *y == NULL || *x == OTHER || *y == OTHER {
                    continue;
                }
                both += 1;
                if ca.dict[*x as usize].key == cb.dict[*y as usize].key {
                    same += 1;
                }
                if i == 300 && same * 10 < both * 9 {
                    break;
                }
            }
            let exact = same == both && !nulls_differ;
            let near = ca.distinct().min(cb.distinct()) >= 10 && same * 100 >= both * 95;
            if both >= 10 && both * 2 >= d.rows.len() && (exact || near) {
                out.push((b, a, same as f64 / both as f64));
                break;
            }
        }
    }
    out
}

// ------------------------------------------------------------------ insights

fn insights(cx: &Ctx<'_>) -> Vec<Insight> {
    let mut out = Vec::new();
    let wide = wide(cx);
    let wide_cols: HashSet<usize> = wide.iter().map(|w| w.0).collect();
    let mut measures: Vec<usize> = cx.of_role(|r| r == Role::Measure).into_iter().filter(|c| !cx.skipped(*c) && !wide_cols.contains(c)).collect();
    // "Receita 2025" and "Receita 2026": the latest stands for the measure,
    // the earlier ones only feed the comparison.
    let periods = period_series(cx, &measures);
    measures.retain(|c| !periods.iter().any(|p| p.1[..p.1.len() - 1].iter().any(|e| e.0 == *c)));
    // One column of values for many indicators: never summed as one.
    let long = long_format(cx, &measures);
    if let Some((_, m)) = long {
        measures.retain(|&c| c != m);
    }
    let main = measures
        .iter()
        .copied()
        .max_by(|&a, &b| roles::main_score(cx.col(a), &cx.infos[a]).total_cmp(&roles::main_score(cx.col(b), &cx.infos[b])));
    let mut groupers = cx.of_role(Role::groups);
    groupers.retain(|&c| (cx.col(c).distinct() >= 2 || cx.infos[c].truth.len() == 1) && !cx.skipped(c));
    groupers.sort_by(|&a, &b| cx.infos[b].interest.total_cmp(&cx.infos[a].interest));
    let dates = main_dates(cx);
    // Shown in a card of their own (scores), or not worth a count card.
    let mut no_count: HashSet<usize> = groupers.iter().copied().filter(|&g| balanced(cx, g).is_some()).collect();

    if !wide.is_empty() {
        out.extend(wide_insights(cx, &wide, &groupers));
    }
    if let Some(t) = &cx.tree {
        out.extend(tree_insights(cx, t, &measures, main));
    }
    if let Some((k, m)) = long {
        no_count.insert(k);
        out.extend(long_insights(cx, k, m, dates.first().copied(), &groupers));
    }
    // A handful of rows (a summary sheet): each row is worth a bar.
    let namer = small_table_names(cx);
    if let Some(m) = main {
        match (flow(cx, m), namer) {
            (Some(i), _) => out.push(i),
            (None, Some(l)) => out.push(rows_card(cx, m, l)),
            (None, None) => out.push(measure_card(cx, m, true)),
        }
    }
    for (stem, cols) in periods.iter().take(2) {
        out.extend(period_change(cx, stem, cols, namer, &groupers));
    }
    let mut scores = Vec::new();
    // A grid of questions on one scale: one card comparing the items.
    let grids = grids(cx);
    for (prefix, cols) in &grids {
        no_count.extend(cols.iter().map(|x| x.0));
        scores.extend(grid_card(cx, prefix, cols));
    }
    for c in 0..cx.infos.len() {
        if cx.skipped(c) || grids.iter().any(|g| g.1.iter().any(|x| x.0 == c)) {
            continue;
        }
        if let Some(i) = nps(cx, c).or_else(|| score_card(cx, c, &groupers)) {
            no_count.insert(c);
            scores.push(i);
        }
    }
    let first_group = groupers.iter().copied().find(|&c| cx.infos[c].role != Role::Bool && !no_count.contains(&c));
    if let Some(g) = first_group {
        out.push(count_card(cx, g));
    }
    if let Some(m) = main
        && let Some(i) = compare(cx, m, &groupers)
    {
        out.push(i);
    }
    out.extend(target(cx, &measures, &groupers, dates.first().copied()));
    out.extend(ratios(cx, &measures, &groupers));
    out.extend(margin(cx, &measures, &groupers));
    out.extend(scores);
    for c in cx.of_role(|r| r == Role::Choices).into_iter().filter(|&c| !cx.skipped(c)).take(2) {
        out.extend(choices_card(cx, c, &groupers));
    }
    if let Some(&d) = dates.first() {
        // In long format, rows per period are one per indicator by design.
        if long.is_none() {
            out.extend(trend(cx, d, main));
        }
        if let Some(i) = hours(cx, d) {
            out.push(i);
        }
        if let Some(i) = weekdays(cx, d) {
            out.push(i);
        }
    }
    out.extend(durations(cx, &groupers));
    out.extend(ages(cx));
    out.extend(entities(cx));
    for &b in groupers.iter().filter(|&&c| cx.infos[c].role == Role::Bool).take(2) {
        out.push(bool_card(cx, b, &groupers));
    }
    for &g in groupers.iter().filter(|&&c| Some(c) != first_group && cx.infos[c].role != Role::Bool && !no_count.contains(&c)).take(2) {
        if cx.col(g).distinct() <= 15 {
            out.push(count_card(cx, g));
        }
    }
    for &m in measures.iter().filter(|&&c| Some(c) != main).take(3) {
        let running = roles::has(&cx.infos[m].words, &["saldo", "balance", "acumulado", "cumulative"]);
        match (namer, dates.first()) {
            (Some(l), _) => out.push(rows_card(cx, m, l)),
            (None, Some(&d)) if running => out.extend(balance_card(cx, m, d).or_else(|| Some(measure_card(cx, m, false)))),
            _ => out.push(measure_card(cx, m, false)),
        }
    }
    out.truncate(MAX_INSIGHTS);
    out
}

/// For a table of a few dozen rows at most, the column naming each row
/// ("Centro de custo": Matriz, Filial…).
fn small_table_names(cx: &Ctx<'_>) -> Option<usize> {
    if cx.rows > 30 || cx.rows < 2 {
        return None;
    }
    (0..cx.infos.len()).find(|&c| {
        !cx.skipped(c) && matches!(cx.infos[c].role, Role::Text | Role::Category | Role::Id | Role::Year) && cx.col(c).distinct() == cx.rows && !cx.col(c).overflowed()
    })
}

/// One bar per row, for small tables.
fn rows_card(cx: &Ctx<'_>, m: usize, l: usize) -> Insight {
    let (v, names) = (cx.nums(m), cx.col(l));
    let mut rows: Vec<usize> = (0..cx.rows).filter(|&i| v[i].is_finite()).collect();
    // Biggest first; for a column of expenses, the most negative.
    let costs = rows.iter().all(|&i| v[i] <= 0.0);
    rows.sort_by(|&a, &b| if costs { v[a].total_cmp(&v[b]) } else { v[b].total_cmp(&v[a]) });
    let total: f64 = rows.iter().map(|&i| v[i]).sum();
    let signed = rows.iter().any(|&i| v[i] < 0.0);
    let bars = rows
        .iter()
        .take(12)
        .map(|&i| {
            let label = names.label(names.cat[i]).to_string();
            let text = if signed || !cx.infos[m].additive { cx.value(m, v[i]) } else { format!("{} · {}", cx.value(m, v[i]), fmt::share(v[i], total)) };
            Bar { filter: Some((names.index, query::equals_expr(&label))), label, value: v[i], text }
        })
        .collect();
    let mut stats = Vec::new();
    if cx.infos[m].additive {
        stats.push(stat("Soma", cx.value(m, total)));
    }
    Insight { kind: InsightKind::Compare, title: format!("{} por {}", cx.name(m), cx.lower(l)), cols: vec![m, l], stats, bars, series: Vec::new(), note: None }
}

/// A running balance ("saldo"): where it starts and ends, and its low point.
fn balance_card(cx: &Ctx<'_>, m: usize, d: usize) -> Option<Insight> {
    let (v, dates) = (cx.nums(m), &cx.col(d).date);
    // Sorting is stable: rows of the same day keep the file's order.
    let mut pts: Vec<(f64, f64)> = (0..v.len()).filter(|&i| v[i].is_finite() && dates.get(i).is_some_and(|x| x.is_finite())).map(|i| (dates[i], v[i])).collect();
    if pts.len() < 5 {
        return None;
    }
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (first, last) = (pts[0], pts[pts.len() - 1]);
    let low = pts.iter().copied().min_by(|a, b| a.1.total_cmp(&b.1))?;
    let at = |p: (f64, f64)| format!("{} em {}", cx.value(m, p.1), fmt::date(p.0));
    let k = pts.len().min(60);
    let series = (0..k)
        .map(|j| {
            let p = pts[(j + 1) * pts.len() / k - 1];
            Point { filter: None, label: fmt::date(p.0), value: p.1 }
        })
        .collect();
    Some(Insight {
        kind: InsightKind::Trend,
        title: cx.name(m),
        cols: vec![m, d],
        stats: vec![stat("Início", at(first)), stat("Fim", at(last)), stat("Menor", at(low))],
        bars: Vec::new(),
        series,
        note: Some(format!("Variação no período: {}.", cx.value(m, last.1 - first.1))),
    })
}

/// Busiest days of the week, when they differ clearly.
fn weekdays(cx: &Ctx<'_>, d: usize) -> Option<Insight> {
    let dates = &cx.col(d).date;
    let s = sorted(dates.iter().copied());
    if s.len() < 100 || s[s.len() - 1] - s[0] < 28.0 || monthly(cx, d) {
        return None;
    }
    let mut w = [0.0f64; 7];
    for &x in &s {
        w[fmt::weekday(x)] += 1.0;
    }
    let n: f64 = w.iter().sum();
    let (lo, hi) = w.iter().fold((f64::MAX, 0.0f64), |(a, b), &x| (a.min(x), b.max(x)));
    // Far from a seventh each, beyond what chance spreads.
    let expected = n / 7.0;
    let z = w.iter().map(|x| ((x - expected) / expected.sqrt()).abs()).fold(0.0, f64::max);
    if hi < lo * 1.3 || z < 4.0 {
        return None;
    }
    const ORDER: [usize; 7] = [1, 2, 3, 4, 5, 6, 0];
    let peak = ORDER.iter().copied().max_by(|&a, &b| w[a].total_cmp(&w[b]))?;
    // Office hours: weekdays alike, the weekend far below. The busiest
    // weekday is then just chance; the weekend is the story.
    let weekend = w[0] + w[6];
    let (dlo, dhi) = w[1..6].iter().fold((f64::MAX, 0.0f64), |(a, b), &x| (a.min(x), b.max(x)));
    let office = dhi <= dlo * 1.15 && weekend / 2.0 < (n - weekend) / 5.0 * 0.5;
    let stats = if office {
        vec![stat("Segunda a sexta", fmt::share(n - weekend, n)), stat("Fim de semana", fmt::share(weekend, n))]
    } else {
        vec![stat("Dia mais cheio", format!("{} ({})", fmt::WEEKDAYS[peak], fmt::share(w[peak], n)))]
    };
    let note = if weekend < n * 0.01 {
        Some("Quase nada no fim de semana.".to_string())
    } else {
        office.then(|| "Dias úteis parecidos entre si; no fim de semana, bem menos.".to_string())
    };
    Some(Insight {
        kind: InsightKind::Distribution,
        title: format!("Por dia da semana ({})", cx.lower(d)),
        cols: vec![d],
        stats,
        bars: ORDER.iter().map(|&i| Bar { label: fmt::WEEKDAYS[i].to_string(), value: w[i], text: format!("{} · {}", fmt::count(w[i] as usize), fmt::share(w[i], n)), filter: None }).collect(),
        series: Vec::new(),
        note,
    })
}

/// Groups all about the same size (3 classes of 720 rows, 10 products of
/// about 600): a fact about how the file was made, said in a line rather
/// than a chart. Gives the smallest and largest size.
fn balanced(cx: &Ctx<'_>, g: usize) -> Option<(u32, u32)> {
    let col = cx.col(g);
    if col.dict.len() < 3 || col.overflowed() || cx.infos[g].role == Role::Bool || col.nulls as f64 > col.filled as f64 * 0.1 {
        return None;
    }
    let (lo, hi) = col.dict.iter().fold((u32::MAX, 0), |(a, b), e| (a.min(e.count), b.max(e.count)));
    (hi as f64 <= lo as f64 * 1.1).then_some((lo, hi))
}

/// Dates worth a trend, best first (not birth dates).
fn main_dates(cx: &Ctx<'_>) -> Vec<usize> {
    let mut d: Vec<usize> = cx
        .of_role(|r| r == Role::Date)
        .into_iter()
        .filter(|&c| !cx.skipped(c) && !cx.infos[c].time_only && !roles::has_prefix(&cx.infos[c].words, &["nasc", "birth", "dob"]))
        .collect();
    d.sort_by_key(|&c| {
        let w = &cx.infos[c].words;
        let named = roles::has(w, &["data", "date", "timestamp", "created", "aberto", "emissao", "carimbo", "dia"]);
        (std::cmp::Reverse(cx.col(c).date_ok), !named)
    });
    d
}

fn measure_card(cx: &Ctx<'_>, m: usize, full: bool) -> Insight {
    let info = &cx.infos[m];
    let s = sorted(cx.nums(m).iter().copied());
    let (med, avg) = (quantile(&s, 0.5), mean(&s));
    let mut stats = vec![stat("Mediana", cx.value(m, med)), stat("Média", cx.value(m, avg))];
    if info.additive {
        stats.push(stat("Soma", cx.value(m, s.iter().sum())));
    }
    let mut notes = Vec::new();
    if full && s.len() >= 10 {
        stats.push(stat("80% entre", format!("{} e {}", cx.value(m, quantile(&s, 0.1)), cx.value(m, quantile(&s, 0.9)))));
        if med > 0.0 && avg > med * 1.2 {
            notes.push(format!("A média fica {}% acima da mediana: poucos valores altos puxam a média para cima.", ((avg / med - 1.0) * 100.0).round()));
        } else if med > 0.0 && avg < med * 0.8 {
            notes.push(format!("A média fica {}% abaixo da mediana: poucos valores baixos a puxam para baixo.", ((1.0 - avg / med) * 100.0).round()));
        }
    } else if !s.is_empty() {
        stats.push(stat("De", format!("{} a {}", cx.value(m, s[0]), cx.value(m, s[s.len() - 1]))));
    }
    if let Some(o) = cx.outliers.get(&m) {
        notes.push(format!(
            "{} fora das contas por estar muito acima do resto (ver Qualidade).",
            fmt::plural(o.len(), "valor ficou", "valores ficaram")
        ));
    }
    Insight {
        kind: InsightKind::Measure,
        title: cx.name(m),
        cols: vec![m],
        stats,
        bars: Vec::new(),
        series: histogram(&s, &|v| cx.value(m, v)),
        note: (!notes.is_empty()).then(|| notes.join(" ")),
    }
}

/// Counts per value when there are few values (grades, quantities), else in
/// 24 bins between the 1st and 99th percentiles.
fn histogram(s: &[f64], show: &dyn Fn(f64) -> String) -> Vec<Point> {
    if s.len() < 10 {
        return Vec::new();
    }
    let mut runs: Vec<(f64, f64)> = Vec::new();
    for &x in s {
        if let Some(r) = runs.last_mut()
            && r.0 == x
        {
            r.1 += 1.0;
        } else if runs.len() > 24 {
            break;
        } else {
            runs.push((x, 1.0));
        }
    }
    if runs.len() <= 24 {
        if runs.len() < 2 {
            return Vec::new();
        }
        return runs.into_iter().map(|(x, n)| Point { filter: None, label: show(x), value: n }).collect();
    }
    let (lo, hi) = (quantile(s, 0.01), quantile(s, 0.99));
    if hi <= lo {
        return Vec::new();
    }
    // Whole numbers get bins of whole numbers, or 67 values in 24 bins
    // come out as a comb of 2s and 3s.
    let ints = s.iter().all(|x| x.fract() == 0.0);
    let width = if ints { ((hi - lo + 1.0) / 24.0).ceil() } else { (hi - lo) / 24.0 };
    let n = if ints { ((hi - lo + 1.0) / width).ceil() as usize } else { 24 };
    let mut bins = vec![0.0; n];
    for &x in s {
        if x >= lo && x <= hi {
            let i = ((x - lo) / width).floor() as usize;
            bins[i.min(n - 1)] += 1.0;
        }
    }
    let last = n - 1;
    bins.into_iter()
        .enumerate()
        .map(|(i, v)| Point { filter: None, label: show(if i == last { hi } else { lo + width * i as f64 }), value: v })
        .collect()
}

/// Money in and out, for a measure with both signs that adds up.
fn flow(cx: &Ctx<'_>, m: usize) -> Option<Insight> {
    let info = &cx.infos[m];
    let v = cx.nums(m);
    let (pos, neg): (Vec<f64>, Vec<f64>) = v.iter().copied().filter(|x| x.is_finite() && *x != 0.0).partition(|x| *x > 0.0);
    let n = (pos.len() + neg.len()) as f64;
    if !(info.additive || info.money.is_some()) || (pos.len() as f64) < n * 0.1 || (neg.len() as f64) < n * 0.1 {
        return None;
    }
    let (inn, out): (f64, f64) = (pos.iter().sum(), neg.iter().sum());
    let typical = |v: &[f64]| quantile(&sorted(v.iter().map(|x| x.abs())), 0.5);
    Some(Insight {
        kind: InsightKind::Flow,
        title: format!("{}: entradas e saídas", cx.name(m)),
        cols: vec![m],
        stats: vec![
            stat("Entradas", format!("{} ({})", cx.value(m, inn), fmt::count(pos.len()))),
            stat("Saídas", format!("{} ({})", cx.value(m, out), fmt::count(neg.len()))),
            stat("Saldo", cx.value(m, inn + out)),
        ],
        bars: Vec::new(),
        series: Vec::new(),
        note: Some(format!("Entrada típica {}, saída típica {} (medianas).", cx.value(m, typical(&pos)), cx.value(m, typical(&neg)))),
    })
}

const SCALES: [&[&str]; 6] = [
    &["muito insatisfeito", "insatisfeito", "neutro", "satisfeito", "muito satisfeito"],
    &["discordo totalmente", "discordo", "neutro", "nem concordo nem discordo", "concordo", "concordo totalmente"],
    &["pessimo", "ruim", "regular", "bom", "otimo", "excelente"],
    &["baixa", "media", "alta", "urgente", "critica"],
    &["baixo", "medio", "alto", "critico"],
    &["nunca", "raramente", "as vezes", "frequentemente", "sempre"],
];
/// Scales of opinion (the first three), as opposed to priority or frequency.
const OPINION_SCALES: usize = 3;

/// The known ordered scale the column uses, if any, and the position of each
/// value on it.
fn scale_of(col: &Col) -> Option<(usize, Vec<Option<usize>>)> {
    for (k, scale) in SCALES.iter().enumerate() {
        let pos: Vec<Option<usize>> = col.dict.iter().map(|e| scale.iter().position(|s| *s == e.key)).collect();
        let covered: u32 = col.dict.iter().zip(&pos).filter(|(_, p)| p.is_some()).map(|(e, _)| e.count).sum();
        if covered as f64 >= col.nonnull() as f64 * 0.9 {
            return Some((k, pos));
        }
    }
    None
}

fn scale_order(col: &Col) -> Option<Vec<Option<usize>>> {
    scale_of(col).map(|s| s.1)
}

/// The groups of `g` in display order: biggest first, or by value for
/// numbers, or along a known scale.
fn group_order(cx: &Ctx<'_>, g: usize) -> Vec<u32> {
    let col = cx.col(g);
    let mut ids: Vec<u32> = (0..col.dict.len() as u32).collect();
    match cx.infos[g].role {
        Role::Discrete | Role::Year => {
            ids.sort_by(|&a, &b| {
                let v = |id: u32| parse::parse_num(col.label(id), col.dc).map_or(f64::MAX, |n| n.v);
                v(a).total_cmp(&v(b))
            });
        }
        _ => match (scale_order(col), range_order(col)) {
            (Some(pos), _) => ids.sort_by_key(|&id| (pos[id as usize].unwrap_or(usize::MAX), std::cmp::Reverse(col.dict[id as usize].count))),
            (None, Some(keys)) => ids.sort_by(|&a, &b| keys[a as usize].0.total_cmp(&keys[b as usize].0).then(keys[a as usize].1.cmp(&keys[b as usize].1))),
            (None, None) => ids.sort_by_key(|&id| std::cmp::Reverse(col.dict[id as usize].count)),
        },
    }
    ids
}

/// Ranges people pick from ("18 a 24", "De 1 a 3 horas", "60 ou mais",
/// "Menos de 1 hora"): each value's first number, and whether it is the
/// open start (0) or the open end (2) of the range.
fn range_order(col: &Col) -> Option<Vec<(f64, u8)>> {
    if col.dict.len() < 3 || col.overflowed() {
        return None;
    }
    let mut marked = 0;
    let mut keys = Vec::with_capacity(col.dict.len());
    for e in &col.dict {
        let k = e.key.as_str();
        let start = k.find(|c: char| c.is_ascii_digit())?;
        let num: String = k[start..].chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | ',')).collect();
        let v = parse::parse_num(num.trim_end_matches(['.', ',']), col.dc)?.v;
        let has = |ws: &[&str]| ws.iter().any(|w| k.contains(w));
        let rank = if has(&["menos de", "ate ", "abaixo de", "inferior", "under", "less than", "<"]) {
            0
        } else if has(&["mais de", "acima de", "ou mais", "+", "superior", "over", "more than", ">"]) {
            2
        } else {
            1
        };
        let two = k[start..].split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).count() >= 2;
        if rank != 1 || two && has(&[" a ", "-", "–", " ate ", " to "]) {
            marked += 1;
        }
        keys.push((v, rank));
    }
    (marked * 2 >= col.dict.len()).then_some(keys)
}

/// Values with an order of their own (a scale, ranges), shown in it.
fn natural_order(col: &Col) -> bool {
    scale_order(col).is_some() || range_order(col).is_some()
}

fn filter_for(col: &Col, id: u32) -> Option<GridFilter> {
    // The table has the value only on a group's first row.
    if !col.down.is_empty() {
        return None;
    }
    // A kind taken from the start of a text: the text starts with it.
    let expr = if col.from.is_some() {
        format!("/(?i)^{}(\\s+[-–\\x7C]\\s.*)?$/", regex::escape(col.label(id)))
    } else {
        query::equals_expr(col.label(id))
    };
    Some((col.index, expr))
}

/// Whether the grid's filter reads this column's dates as dates: ISO or
/// day first with slashes, as `query` compares them.
fn dates_filterable(col: &Col) -> bool {
    let plain = col.shapes[0] + col.shapes[1];
    !col.mdy && col.date_ok > 0 && plain * 20 >= col.date_ok * 19
}

/// The rows of one period of the date column `d` ("set/26"), for the grid.
fn period_filter(cx: &Ctx<'_>, d: usize, k: i64, g: Gran) -> Option<GridFilter> {
    let col = cx.col(d);
    if !dates_filterable(col) {
        return None;
    }
    let day = |y: i64, m: u32| util::civil_days(y, m, 1).map(|x| x as f64);
    let (a, b) = match g {
        Gran::Hour => return None,
        Gran::Day => (k as f64, k as f64 + 1.0),
        Gran::Month => {
            let (y, m) = (k.div_euclid(12), (k.rem_euclid(12) + 1) as u32);
            let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
            (day(y, m)?, day(ny, nm)?)
        }
        Gran::Year => (day(k, 1)?, day(k + 1, 1)?),
    };
    Some((col.index, format!(">={} <{}", fmt::date(a), fmt::date(b))))
}

fn count_card(cx: &Ctx<'_>, g: usize) -> Insight {
    let col = cx.col(g);
    let total = col.nonnull() as f64;
    let ids = group_order(cx, g);
    let ordered = !matches!(cx.infos[g].role, Role::Category | Role::Bool) || natural_order(col);
    let count = |id: &u32| col.dict[*id as usize].count;
    // Up to 12 values, all of them when "outros" would be the longest bar.
    let flat = ids.len() <= 12 && ids.iter().skip(7).map(count).sum::<u32>() >= count(&ids[0]);
    let limit = if ordered || flat {
        12
    } else if ids.len() <= 8 {
        8
    } else {
        7
    };
    let mut bars: Vec<Bar> = ids
        .iter()
        .take(limit)
        .map(|&id| {
            let n = col.dict[id as usize].count as f64;
            Bar {
                label: col.label(id).to_string(),
                value: n,
                text: format!("{} · {}", fmt::count(n as usize), fmt::share(n, total)),
                filter: filter_for(col, id),
            }
        })
        .collect();
    let shown: f64 = bars.iter().map(|b| b.value).sum();
    let rest = ids.len().saturating_sub(limit);
    let other_cells = col.cat.iter().filter(|&&id| id == OTHER).count() as f64;
    if rest > 0 || other_cells > 0.0 {
        let n = total - shown;
        let more = if col.overflowed() { format!("mais de {}", fmt::count(rest)) } else { fmt::count(rest) };
        bars.push(Bar { label: format!("outros {more}"), value: n, text: format!("{} · {}", fmt::count(n as usize), fmt::share(n, total)), filter: None });
    }
    if cx.infos[g].role == Role::Year && ids.len() > 8 {
        let series: Vec<Point> = ids.iter().map(|&id| Point { filter: None, label: col.label(id).to_string(), value: col.dict[id as usize].count as f64 }).collect();
        let peak = series.iter().max_by(|a, b| a.value.total_cmp(&b.value)).map(|p| format!("Mais linhas em {}: {}.", p.label, fmt::count(p.value as usize)));
        return Insight {
            kind: InsightKind::Count,
            title: by(cx, g),
            cols: vec![g],
            stats: vec![stat("Anos", fmt::count(ids.len()))],
            bars: Vec::new(),
            series,
            note: peak,
        };
    }
    // Worth saying when one value outweighs several others, not one of two.
    let top = col.dict[ids[0] as usize].count as f64;
    let note = (!ordered && total >= 20.0 && (top >= total * 0.8 || (ids.len() >= 3 && top >= total * 0.5)))
        .then(|| format!("{} sozinho responde por {} das linhas.", col.label(ids[0]), fmt::share(top, total)));
    Insight {
        kind: InsightKind::Count,
        title: by(cx, g),
        cols: vec![g],
        stats: vec![stat("Valores diferentes", fmt::count(col.distinct()))],
        bars,
        series: Vec::new(),
        note,
    }
}

/// Grid questions of a form, one column per item: "Avalie [Atendimento]",
/// "Avalie [Preço]"… The question and its items, when two or more are
/// rated on the same kind of scale.
fn grids(cx: &Ctx<'_>) -> Vec<(String, Vec<(usize, String)>)> {
    let mut found: Vec<(String, bool, Vec<(usize, String)>)> = Vec::new();
    for c in (0..cx.infos.len()).filter(|&c| !cx.skipped(c)) {
        let name = cx.col(c).name.trim();
        let Some(open) = name.rfind('[') else { continue };
        if !name.ends_with(']') || open == 0 {
            continue;
        }
        // Items of a grid are scores even when the question does not say so.
        let small = cx.col(c).num.iter().filter(|x| x.is_finite()).all(|x| (0.0..=10.0).contains(x));
        let rating = cx.infos[c].role == Role::Discrete && (cx.infos[c].rating || small);
        let likert = cx.infos[c].role == Role::Category && scale_of(cx.col(c)).is_some_and(|s| s.0 < OPINION_SCALES);
        if !rating && !likert {
            continue;
        }
        let prefix = name[..open].trim().trim_end_matches([':', '-', '–']).trim().to_string();
        let item = name[open + 1..name.len() - 1].trim().to_string();
        match found.iter_mut().find(|f| f.0 == prefix && f.1 == rating) {
            Some(f) => f.2.push((c, item)),
            None => found.push((prefix, rating, vec![(c, item)])),
        }
    }
    found.into_iter().filter(|f| f.2.len() >= 2).map(|f| (f.0, f.2)).collect()
}

/// The items of a grid side by side: average rating, or the share of the
/// two best answers, best first.
fn grid_card(cx: &Ctx<'_>, prefix: &str, cols: &[(usize, String)]) -> Option<Insight> {
    let rating = cx.infos[cols[0].0].role == Role::Discrete;
    let mut top_mark = 5.0;
    let mut items: Vec<(f64, String, String, usize)> = Vec::new();
    for (c, item) in cols {
        let col = cx.col(*c);
        if rating {
            let v = sorted(col.num.iter().copied());
            if v.len() < 10 {
                continue;
            }
            let top = if v[v.len() - 1] <= 5.0 { 5.0 } else { 10.0 };
            top_mark = top;
            let high = v.iter().filter(|x| **x >= top - 1.0).count() as f64;
            let m = mean(&v);
            items.push((m, item.clone(), format!("média {} · notas {} e {}: {}", fmt::plain(m, 1), fmt::plain(top - 1.0, 0), fmt::plain(top, 0), fmt::share(high, v.len() as f64)), *c));
        } else if let Some((_, pos)) = scale_of(col) {
            let mut used: Vec<usize> = pos.iter().flatten().copied().collect();
            used.sort_unstable();
            used.dedup();
            if used.len() < 3 {
                continue;
            }
            let best = &used[used.len() - 2..];
            let n: u32 = col.dict.iter().zip(&pos).filter(|(_, p)| p.is_some_and(|p| best.contains(&p))).map(|(e, _)| e.count).sum();
            let share = n as f64 / col.nonnull().max(1) as f64;
            items.push((share, item.clone(), format!("{} nas 2 melhores respostas", fmt::share(share, 1.0)), *c));
        }
    }
    if items.len() < 2 {
        return None;
    }
    items.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (best, worst) = (&items[0], &items[items.len() - 1]);
    let show = |x: f64| if rating { fmt::plain(x, 1) } else { fmt::share(x, 1.0) };
    let what = if rating { format!("média de 1 a {}", fmt::plain(top_mark, 0)) } else { "nas 2 melhores respostas".into() };
    Some(Insight {
        kind: InsightKind::Score,
        title: format!("{prefix} ({what})"),
        cols: items.iter().map(|i| i.3).collect(),
        stats: vec![stat("Itens", fmt::count(items.len())), stat("Melhor", format!("{} ({})", best.1, show(best.0))), stat("Pior", format!("{} ({})", worst.1, show(worst.0)))],
        bars: items.iter().map(|(v, item, text, _)| Bar { label: item.clone(), value: *v, text: text.clone(), filter: None }).collect(),
        series: Vec::new(),
        note: None,
    })
}

/// A "pick all that apply" question: how many picked each option, and the
/// option that splits a group the most ("TikTok: 52% em 18 a 24 contra 4%
/// em 60 ou mais").
fn choices_card(cx: &Ctx<'_>, c: usize, groupers: &[usize]) -> Option<Insight> {
    let (sep, items) = cx.infos[c].choices.as_ref()?;
    let col = cx.col(c);
    let answered = col.nonnull() as f64;
    let mentions: u32 = items.iter().map(|i| i.1).sum();
    let bars = items
        .iter()
        .take(12)
        .map(|(label, n)| Bar {
            label: label.clone(),
            value: *n as f64,
            text: format!("{} · {}", fmt::count(*n as usize), fmt::share(*n as f64, answered)),
            // Typed alone, a value means "contains it".
            filter: (!label.starts_with(['!', '=', '<', '>', '/'])).then(|| (col.index, query::quote(label))),
        })
        .collect();
    let stats = vec![
        stat("Opções", fmt::count(items.len())),
        stat("Marcadas por resposta", format!("{} em média", fmt::plain(mentions as f64 / answered, 1))),
    ];
    let mut note = "Cada resposta pode ter várias opções; as porcentagens somam mais de 100%.".to_string();
    // Which rows picked which option, through the cell's dictionary entry.
    let mut key = String::new();
    let picks: Vec<Vec<usize>> = col
        .dict
        .iter()
        .map(|e| {
            e.key
                .split(sep)
                .filter_map(|p| {
                    parse::fold_key(p, &mut key);
                    items.iter().position(|(l, _)| {
                        let mut k = String::new();
                        parse::fold_key(l, &mut k);
                        k == key
                    })
                })
                .collect()
        })
        .collect();
    let mut best: Option<(f64, String)> = None;
    for &g in groupers.iter().filter(|&&g| g != c && cx.infos[g].role == Role::Category && cx.col(g).distinct() <= 8) {
        let gc = cx.col(g);
        let groups = gc.dict.len();
        let mut size = vec![0.0f64; groups];
        let mut hits = vec![vec![0.0f64; items.len()]; groups];
        for (i, &id) in col.cat.iter().enumerate() {
            let gid = gc.cat[i];
            if matches!(id, NULL | OTHER) || matches!(gid, NULL | OTHER) {
                continue;
            }
            size[gid as usize] += 1.0;
            for &k in &picks[id as usize] {
                hits[gid as usize][k] += 1.0;
            }
        }
        for k in 0..items.len().min(12) {
            let shares: Vec<(usize, f64)> = (0..groups).filter(|&j| size[j] >= 30.0).map(|j| (j, hits[j][k] / size[j])).collect();
            let (Some(hi), Some(lo)) = (
                shares.iter().max_by(|a, b| a.1.total_cmp(&b.1)),
                shares.iter().min_by(|a, b| a.1.total_cmp(&b.1)),
            ) else {
                continue;
            };
            let gap = hi.1 - lo.1;
            let p = (hits[hi.0][k] + hits[lo.0][k]) / (size[hi.0] + size[lo.0]);
            let z = gap / (p * (1.0 - p) * (1.0 / size[hi.0] + 1.0 / size[lo.0])).sqrt();
            if gap >= 0.15 && z >= 3.5 && best.as_ref().is_none_or(|b| gap > b.0) {
                best = Some((
                    gap,
                    format!(
                        "{}: {} em {} contra {} em {}.",
                        items[k].0,
                        fmt::share(hi.1, 1.0),
                        gc.label(hi.0 as u32),
                        fmt::share(lo.1, 1.0),
                        gc.label(lo.0 as u32)
                    ),
                ));
            }
        }
    }
    if let Some((_, s)) = best {
        note = format!("{s} {note}");
    }
    Some(Insight { kind: InsightKind::Count, title: by(cx, c), cols: vec![c], stats, bars, series: Vec::new(), note: Some(note) })
}

/// "Por cidade"; a question as a column name stays as it is: "Recomendaria?".
fn by(cx: &Ctx<'_>, g: usize) -> String {
    let name = cx.name(g);
    if name.ends_with('?') { name } else { format!("Por {}", cx.lower(g)) }
}

/// Values of `m` for each group of `g`, in display order, with enough rows.
fn grouped(cx: &Ctx<'_>, m: &[f64], g: usize, min: usize) -> Vec<(u32, Vec<f64>)> {
    let col = cx.col(g);
    let mut by: HashMap<u32, Vec<f64>> = HashMap::new();
    for (i, &id) in col.cat.iter().enumerate() {
        if id != NULL && id != OTHER && m.get(i).is_some_and(|x| x.is_finite()) {
            by.entry(id).or_default().push(m[i]);
        }
    }
    group_order(cx, g)
        .into_iter()
        .filter_map(|id| by.remove(&id).filter(|v| v.len() >= min).map(|v| (id, v)))
        .collect()
}

/// The main measure split by the grouping that shows the clearest
/// difference: sums for things that add up, medians otherwise.
fn compare(cx: &Ctx<'_>, m: usize, groupers: &[usize]) -> Option<Insight> {
    let info = &cx.infos[m];
    let vals = cx.nums(m);
    let min = (cx.rows / 100).clamp(5, 30);
    let mut best: Option<(f32, usize, Vec<(u32, f64, usize)>)> = None;
    for &g in groupers.iter().take(6) {
        if cx.col(g).distinct() > 30 {
            continue;
        }
        let groups = grouped(cx, vals, g, min);
        if groups.len() < 2 {
            continue;
        }
        let agg: Vec<(u32, f64, usize)> = groups
            .iter()
            .map(|(id, v)| {
                let s = sorted(v.iter().copied());
                (*id, if info.additive { s.iter().sum() } else { quantile(&s, 0.5) }, v.len())
            })
            .collect();
        let (lo, hi) = agg.iter().fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(x.1), b.max(x.1)));
        let contrast = if lo > 0.0 { hi / lo } else { 1.0 };
        let score = if info.additive { cx.infos[g].interest } else { contrast as f32 * cx.infos[g].interest.max(0.3) };
        if !info.additive && (contrast < 1.15 || !differs(&groups)) {
            continue;
        }
        if best.as_ref().is_none_or(|b| score > b.0) {
            best = Some((score, g, agg));
        }
    }
    let (_, g, mut agg) = best?;
    let col = cx.col(g);
    let ordered = !matches!(cx.infos[g].role, Role::Category) || natural_order(col);
    if !ordered {
        agg.sort_by(|a, b| b.1.total_cmp(&a.1));
    }
    let limit = if ordered { 12 } else { 8 };
    let total: f64 = agg.iter().map(|a| a.1).sum();
    let signed = agg.iter().any(|a| a.1 < 0.0);
    let bars = agg
        .iter()
        .take(limit)
        .map(|(id, v, n)| Bar {
            label: col.label(*id).to_string(),
            value: *v,
            text: if !info.additive {
                format!("{} · {} linhas", cx.value(m, *v), fmt::count(*n))
            } else if signed {
                cx.value(m, *v)
            } else {
                format!("{} · {}", cx.value(m, *v), fmt::share(*v, total))
            },
            filter: filter_for(col, *id),
        })
        .collect::<Vec<_>>();
    let (hi, lo) = agg.iter().fold((&agg[0], &agg[0]), |(h, l), x| (if x.1 > h.1 { x } else { h }, if x.1 < l.1 { x } else { l }));
    let note = (!info.additive && lo.1 > 0.0)
        .then(|| format!("{} tem o maior valor, {}× o de {}.", col.label(hi.0), fmt::plain(hi.1 / lo.1, 1), col.label(lo.0)));
    let title = if info.additive {
        format!("{} por {} (soma)", cx.name(m), cx.lower(g))
    } else {
        format!("Mediana de {} por {}", cx.lower(m), cx.lower(g))
    };
    Some(Insight { kind: InsightKind::Compare, title, cols: vec![m, g], stats: Vec::new(), bars, series: Vec::new(), note })
}

/// A category to split a per-row figure by: the most interesting one with
/// few enough values.
fn split_by(cx: &Ctx<'_>, groupers: &[usize]) -> Option<usize> {
    groupers.iter().copied().find(|&g| cx.infos[g].role == Role::Category && cx.col(g).distinct() <= 30)
}

/// Ratios everyone computes by hand: price per m², value per unit, GDP per
/// person, people per km².
fn ratios(cx: &Ctx<'_>, measures: &[usize], groupers: &[usize]) -> Vec<Insight> {
    let words = |c: usize| &cx.infos[c].words;
    let money_like = |c: usize| {
        cx.infos[c].money.is_some() || roles::has(words(c), &["preco", "price", "valor", "value", "total", "receita", "custo", "pib", "renda"])
    };
    let area = |c: usize| roles::has_prefix(words(c), &["area", "m2", "metragem", "km2", "tamanho"]);
    let qty = |c: usize| roles::has(words(c), &["qtd", "qtde", "quantidade", "quantity", "qty", "unidades", "itens"]);
    let people = |c: usize| roles::has(words(c), &["populacao", "population", "habitantes", "moradores"]);
    let unit_price_exists = measures.iter().any(|&c| roles::has(words(c), &["unit", "unitario", "unitaria"]));
    let mut out = Vec::new();
    let mut used = HashSet::new();
    for &num in measures {
        for &den in measures {
            if num == den || used.contains(&den) {
                continue;
            }
            let (label, per) = if money_like(num) && !people(num) && area(den) {
                let km = roles::has_prefix(words(den), &["km"]);
                (format!("{} por {}", cx.name(num), if km { "km²" } else { "m²" }), if km { "km²" } else { "m²" })
            } else if money_like(num) && qty(den) && !unit_price_exists && !roles::has(words(num), &["preco", "price"]) {
                (format!("{} por unidade", cx.name(num)), "unidade")
            } else if money_like(num) && !people(num) && people(den) {
                (format!("{} por habitante", cx.name(num)), "habitante")
            } else if people(num) && area(den) {
                ("Densidade (habitantes por km²)".to_string(), "km²")
            } else {
                continue;
            };
            let (a, b) = (cx.nums(num), cx.nums(den));
            let scale = cx.infos[num].scale / cx.infos[den].scale;
            let r: Vec<f64> = a.iter().zip(b).map(|(x, y)| if *y > 0.0 && *x > 0.0 { x / y * scale } else { f64::NAN }).collect();
            let s = sorted(r.iter().copied());
            if s.len() < 10 {
                continue;
            }
            used.insert(den);
            let money = if people(num) { None } else { cx.infos[num].money };
            let show = |v: f64| fmt::value(v, money, false);
            let mut stats = vec![stat(&format!("Mediana por {per}"), show(quantile(&s, 0.5)))];
            stats.push(stat("80% entre", format!("{} e {}", show(quantile(&s, 0.1)), show(quantile(&s, 0.9)))));
            let mut bars = Vec::new();
            if let Some(g) = split_by(cx, groupers) {
                let col = cx.col(g);
                let mut groups: Vec<(u32, f64)> = grouped(cx, &r, g, 5).into_iter().map(|(id, v)| (id, quantile(&sorted(v.into_iter()), 0.5))).collect();
                groups.sort_by(|x, y| y.1.total_cmp(&x.1));
                bars = groups.into_iter().take(8).map(|(id, v)| Bar { label: col.label(id).to_string(), value: v, text: show(v), filter: filter_for(col, id) }).collect();
            }
            out.push(Insight {
                kind: InsightKind::Ratio,
                title: label,
                cols: vec![num, den],
                stats,
                bars,
                series: Vec::new(),
                note: Some(format!("Calculado: {} ÷ {}, linha a linha.", cx.col(num).name, cx.col(den).name)),
            });
        }
    }
    out
}

/// Margin from a price and a cost on the same footing (unit against unit,
/// total against total).
fn margin(cx: &Ctx<'_>, measures: &[usize], groupers: &[usize]) -> Option<Insight> {
    let w = |c: usize| &cx.infos[c].words;
    let is_cost = |c: usize| roles::has_prefix(w(c), &["custo", "cost"]);
    let cost = measures.iter().copied().find(|&c| is_cost(c))?;
    let price = measures
        .iter()
        .copied()
        .find(|&c| !is_cost(c) && roles::has(w(c), &["preco", "price", "venda", "receita", "faturamento", "revenue"]))?;
    let unit = |c: usize| roles::has(w(c), &["unit", "unitario", "unitaria", "preco", "price"]);
    if unit(cost) != unit(price) {
        return None;
    }
    let (p, c) = (cx.nums(price), cx.nums(cost));
    let r: Vec<f64> = p.iter().zip(c).map(|(p, c)| if *p > 0.0 && *c > 0.0 { (p - c) / p * 100.0 } else { f64::NAN }).collect();
    let s = sorted(r.iter().copied());
    if s.len() < 10 {
        return None;
    }
    let pct = |v: f64| fmt::value(v, None, true);
    let mut stats = vec![stat("Mediana", pct(quantile(&s, 0.5))), stat("80% entre", format!("{} e {}", pct(quantile(&s, 0.1)), pct(quantile(&s, 0.9))))];
    let below = s.iter().filter(|x| **x < 0.0).count();
    if below > 0 {
        stats.push(stat("Abaixo do custo", fmt::plural(below, "linha", "linhas")));
    }
    let mut bars = Vec::new();
    if let Some(g) = split_by(cx, groupers) {
        let col = cx.col(g);
        let mut groups: Vec<(u32, f64)> = grouped(cx, &r, g, 5).into_iter().map(|(id, v)| (id, quantile(&sorted(v.into_iter()), 0.5))).collect();
        groups.sort_by(|x, y| y.1.total_cmp(&x.1));
        bars = groups.into_iter().take(8).map(|(id, v)| Bar { label: col.label(id).to_string(), value: v, text: pct(v), filter: filter_for(col, id) }).collect();
    }
    Some(Insight {
        kind: InsightKind::Ratio,
        title: if roles::has(w(price), &["receita", "faturamento", "revenue"]) { "Margem sobre a receita" } else { "Margem sobre o preço" }.into(),
        cols: vec![price, cost],
        stats,
        bars,
        series: Vec::new(),
        note: Some(format!("Calculado: ({} − {}) ÷ {}, linha a linha.", cx.col(price).name, cx.col(cost).name, cx.col(price).name)),
    })
}

/// Actual against plan: "Realizado" and "Orçado", "Vendas" and "Meta".
fn target(cx: &Ctx<'_>, measures: &[usize], groupers: &[usize], _date: Option<usize>) -> Option<Insight> {
    const PLAN: [&str; 11] = ["orcado", "orcamento", "previsto", "meta", "metas", "budget", "planejado", "plano", "target", "forecast", "objetivo"];
    const ACTUAL: [&str; 12] =
        ["realizado", "real", "actual", "executado", "vendas", "venda", "vendido", "faturamento", "receita", "atingido", "efetivo", "sales"];
    let w = |c: usize| &cx.infos[c].words;
    let plan = measures.iter().copied().find(|&c| roles::has(w(c), &PLAN))?;
    let actual = measures.iter().copied().find(|&c| c != plan && roles::has(w(c), &ACTUAL) && !roles::has(w(c), &PLAN))?;
    let (a, p) = (cx.nums(actual), cx.nums(plan));
    // A plan for a month not closed yet has no actual: compare where both are.
    let both: Vec<usize> = (0..a.len()).filter(|&i| a[i].is_finite() && p.get(i).is_some_and(|x| x.is_finite())).collect();
    if both.len() < 3 {
        return None;
    }
    let (sa, sp): (f64, f64) = (both.iter().map(|&i| a[i]).sum(), both.iter().map(|&i| p[i]).sum());
    if sp <= 0.0 {
        return None;
    }
    let above = both.iter().filter(|&&i| a[i] > p[i]).count();
    let (an, pn) = (cx.name(actual), cx.lower(plan));
    let stats = vec![
        stat(&an, cx.value(actual, sa)),
        stat(&capitalize(&pn), cx.value(plan, sp)),
        stat("Atingido", fmt::value(sa / sp * 100.0, None, true)),
        stat("Linhas acima", format!("{} de {}", fmt::count(above), fmt::count(both.len()))),
    ];
    // The grouping where groups land furthest apart.
    let mut best: Option<(f64, usize, Vec<(u32, f64, f64, f64)>)> = None;
    for &g in groupers.iter().filter(|&&g| cx.infos[g].role == Role::Category && cx.col(g).distinct() <= 20) {
        let col = cx.col(g);
        let mut by: HashMap<u32, (f64, f64)> = HashMap::new();
        for &i in &both {
            let id = col.cat[i];
            if id != NULL && id != OTHER {
                let e = by.entry(id).or_default();
                e.0 += a[i];
                e.1 += p[i];
            }
        }
        let rates: Vec<(u32, f64, f64, f64)> = by.into_iter().filter(|(_, (_, y))| *y > 0.0).map(|(id, (x, y))| (id, x / y, x, y)).collect();
        if rates.len() < 2 {
            continue;
        }
        let (lo, hi) = rates.iter().fold((f64::MAX, f64::MIN), |(l, h), r| (l.min(r.1), h.max(r.1)));
        if hi - lo >= 0.05 && best.as_ref().is_none_or(|b| hi - lo > b.0) {
            best = Some((hi - lo, g, rates));
        }
    }
    let mut bars = Vec::new();
    let mut note = None;
    if let Some((_, g, mut rates)) = best {
        let col = cx.col(g);
        rates.sort_by(|x, y| y.1.total_cmp(&x.1));
        note = Some(format!(
            "Por {}: de {} ({}) a {} ({}).",
            cx.lower(g),
            fmt::value(rates[0].1 * 100.0, None, true),
            col.label(rates[0].0),
            fmt::value(rates[rates.len() - 1].1 * 100.0, None, true),
            col.label(rates[rates.len() - 1].0)
        ));
        bars = rates
            .iter()
            .take(8)
            .map(|&(id, r, x, y)| Bar {
                label: col.label(id).to_string(),
                value: r,
                text: format!("{} · {} de {}", fmt::value(r * 100.0, None, true), cx.value(actual, x), cx.value(plan, y)),
                filter: filter_for(col, id),
            })
            .collect();
    }
    let waiting = (0..p.len()).filter(|&i| p[i].is_finite() && !a.get(i).is_some_and(|x| x.is_finite())).count();
    if waiting > 0 {
        let more = format!("{} com {pn} e sem {} {} de fora.", fmt::plural(waiting, "linha", "linhas"), cx.lower(actual), verb(waiting, "ficou", "ficaram"));
        note = Some(note.map_or(more.clone(), |n| format!("{n} {more}")));
    }
    Some(Insight { kind: InsightKind::Ratio, title: format!("{an} contra {pn}"), cols: vec![actual, plan], stats, bars, series: Vec::new(), note })
}

/// Keys that repeat by design (a user in an event log, a customer in a list
/// of purchases): how many there are and how rows spread among them.
fn entities(cx: &Ctx<'_>) -> Option<Insight> {
    // With a unique ID, each row already is someone: an e-mail that repeats
    // there is a shared or wrong address, not a customer coming back.
    let unique_id = (0..cx.infos.len()).any(|c| cx.infos[c].role == Role::Id && cx.col(c).distinct() as f64 >= cx.col(c).nonnull() as f64 * 0.99);
    let c = (0..cx.infos.len()).find(|&c| {
        let col = cx.col(c);
        !cx.skipped(c)
            && (cx.infos[c].role == Role::Id
                || !unique_id && matches!(cx.infos[c].role, Role::Code(Pattern::Email | Pattern::Cpf | Pattern::Cnpj | Pattern::Phone)))
            && col.distinct() >= 20
            && col.distinct() * 2 <= col.nonnull() as usize
            && !col.overflowed()
    })?;
    let col = cx.col(c);
    let mut counts: Vec<u32> = col.dict.iter().map(|e| e.count).collect();
    counts.sort_unstable_by(|a, b| b.cmp(a));
    let n = counts.len();
    let total: u32 = counts.iter().sum();
    let top: u32 = counts[..(n / 10).max(1)].iter().sum();
    let once = counts.iter().filter(|&&k| k == 1).count();
    let mut stats = vec![
        stat("Valores diferentes", fmt::count(n)),
        stat("Linhas por valor", format!("mediana {}, máximo {}", fmt::count(counts[n / 2] as usize), fmt::count(counts[0] as usize))),
        stat("10% mais frequentes", format!("{} das linhas", fmt::share(top as f64, total as f64))),
    ];
    if once > 0 {
        stats.push(stat("Aparecem uma vez só", fmt::share(once as f64, n as f64)));
    }
    Some(Insight { kind: InsightKind::Distribution, title: format!("Por {}", cx.lower(c)), cols: vec![c], stats, bars: Vec::new(), series: Vec::new(), note: None })
}

/// Dates that all fall on the first (or last) day of a month: monthly
/// figures, where the weekday means nothing and no month is half done.
fn monthly(cx: &Ctx<'_>, d: usize) -> bool {
    let (mut first, mut last, mut n) = (0usize, 0usize, 0usize);
    for &x in cx.col(d).date.iter().filter(|x| x.is_finite()) {
        let (y, m, day) = fmt::ymd(x);
        n += 1;
        first += usize::from(day == 1);
        last += usize::from(day == util::days_in_month(y, m));
    }
    n > 0 && first.max(last) * 20 >= n * 19
}

#[derive(Clone, Copy, PartialEq)]
enum Gran {
    Hour,
    Day,
    Month,
    Year,
}

fn bucket(d: f64, g: Gran) -> i64 {
    match g {
        Gran::Hour => (d * 24.0).floor() as i64,
        Gran::Day => d.floor() as i64,
        Gran::Month => {
            let (y, m, _) = fmt::ymd(d);
            y * 12 + m as i64 - 1
        }
        Gran::Year => fmt::ymd(d).0,
    }
}

fn bucket_label(k: i64, g: Gran) -> String {
    match g {
        Gran::Hour => format!("{} {}h", &fmt::date(k as f64 / 24.0)[..5], k.rem_euclid(24)),
        Gran::Day => fmt::date(k as f64)[..5].to_string(),
        Gran::Month => fmt::month(k.div_euclid(12), (k.rem_euclid(12) + 1) as u32),
        Gran::Year => k.to_string(),
    }
}

fn gran_word(g: Gran) -> (&'static str, &'static str) {
    match g {
        Gran::Hour => ("hora", "horas"),
        Gran::Day => ("dia", "dias"),
        Gran::Month => ("mês", "meses"),
        Gran::Year => ("ano", "anos"),
    }
}

/// Dates that are meant to lie ahead: due dates, deliveries, plans.
fn planned(cx: &Ctx<'_>, d: usize) -> bool {
    let w = &cx.infos[d].words;
    roles::has_prefix(w, &["venc", "prazo", "previs", "due", "agend", "valid", "expira", "entrega", "expected"]) || roles::has(w, &["close"])
}

/// How steadily a series climbs (near 1) or falls (near -1): Spearman's rank
/// correlation with time.
fn rank_corr(v: &[f64]) -> f64 {
    let pts: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    let n = pts.len();
    if n < 4 {
        return 0.0;
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| pts[a].total_cmp(&pts[b]));
    let mut d2 = 0.0;
    for (rank, &i) in order.iter().enumerate() {
        d2 += (rank as f64 - i as f64).powi(2);
    }
    let n = n as f64;
    1.0 - 6.0 * d2 / (n * (n * n - 1.0))
}

/// "+12%" or "-8%".
fn change(ch: f64) -> String {
    format!("{}{}%", if ch > 0.0 { "+" } else { "" }, fmt::plain(ch * 100.0, 0))
}

/// Rows per period of date `d`, and the main measure per period.
fn trend(cx: &Ctx<'_>, d: usize, main: Option<usize>) -> Vec<Insight> {
    let dates = &cx.col(d).date;
    let mut s = sorted(dates.iter().copied());
    // A few typos in the future (listed under Qualidade) would stretch the axis.
    if !planned(cx, d) {
        let future = s.iter().filter(|x| **x > cx.today + 1.0).count();
        if future > 0 && future * 20 < s.len() {
            s.retain(|x| *x <= cx.today + 1.0);
        }
    }
    if s.len() < 10 {
        return Vec::new();
    }
    // The ends are cut only when a few dates sit far from the rest (typos
    // like 1900): a quiet first day is still the first day.
    let (q0, q1) = (quantile(&s, 0.005), quantile(&s, 0.995));
    let core = (q1 - q0).max(1.0);
    let (first, end) = (s[0], s[s.len() - 1]);
    let lo = if q0 - first > core * 0.05 { q0 } else { first }.floor();
    let hi = if end - q1 > core * 0.05 { q1 } else { end };
    let span = hi - lo;
    // Monthly figures ("09/2026", or always the 1st) never go by day.
    let g = if span <= 4.0 * 366.0 && monthly(cx, d) {
        Gran::Month
    } else if span <= 2.0 {
        Gran::Hour
    } else if span <= 92.0 {
        Gran::Day
    } else if span <= 4.0 * 366.0 {
        Gran::Month
    } else {
        Gran::Year
    };
    let (k0, k1) = (bucket(lo, g), bucket(hi, g));
    if k1 <= k0 || k1 - k0 > 400 {
        return Vec::new();
    }
    let n = (k1 - k0 + 1) as usize;
    let mut counts = vec![0.0f64; n];
    let mut sums = vec![0.0f64; n];
    let mut latest = vec![0.0f64; n];
    let mut per: Vec<Vec<f64>> = vec![Vec::new(); n];
    let m = main.map(|m| (m, cx.nums(m), cx.infos[m].additive));
    let mut seen = vec![false; n];
    for (i, &x) in dates.iter().enumerate() {
        if !x.is_finite() {
            continue;
        }
        let k = bucket(x, g);
        if k < k0 || k > k1 {
            continue;
        }
        let j = (k - k0) as usize;
        counts[j] += 1.0;
        latest[j] = latest[j].max(x.fract());
        if let Some((_, v, add)) = &m
            && v[i].is_finite()
        {
            seen[j] = true;
            if *add {
                sums[j] += v[i];
            } else {
                per[j].push(v[i]);
            }
        }
    }
    // Is the last period cut short (data up to the 12th of the month, or
    // until 5 a.m. of the last day)?
    let last = if bucket(s[s.len() - 1], g) > k1 { hi } else { s[s.len() - 1] };
    let (y, mo, day) = fmt::ymd(last);
    let last_full = match g {
        Gran::Hour => true,
        Gran::Day if cx.infos[d].has_time && n > 2 => {
            let usual = quantile(&sorted(latest[..n - 1].iter().copied()), 0.5);
            last.fract() >= usual * 0.9
        }
        Gran::Day => true,
        Gran::Month => monthly(cx, d) || day as f64 >= util::days_in_month(y, mo) as f64 * 0.8,
        Gran::Year => mo == 12,
    };
    let labels: Vec<String> = (k0..=k1).map(|k| bucket_label(k, g)).collect();
    let filters: Vec<Option<GridFilter>> = (k0..=k1).map(|k| period_filter(cx, d, k, g)).collect();
    let (one, many) = gran_word(g);
    let cmp_end = if last_full { n } else { n - 1 };
    let peak = (0..cmp_end.max(1)).max_by(|&a, &b| counts[a].total_cmp(&counts[b])).unwrap_or(0);
    // A reading every 5 minutes gives the same count every day: say so
    // rather than name a peak.
    let mut freq: HashMap<u64, usize> = HashMap::new();
    for c in &counts[..cmp_end] {
        *freq.entry(*c as u64).or_default() += 1;
    }
    let (mode, times) = freq.into_iter().max_by_key(|x| (x.1, x.0)).unwrap_or((0, 0));
    let mut note = if mode > 0 && cmp_end >= 4 && times * 10 >= cmp_end * 6 {
        format!("{} {} {}.", capitalize(&format!("{} de {}", fmt::count(times), fmt::plural(cmp_end, one, many))), verb(times, "tem", "têm"), fmt::plural(mode as usize, "linha", "linhas"))
    } else {
        format!("Pico em {}: {} linhas.", labels[peak], fmt::count(counts[peak] as usize))
    };
    let gaps = if cx.infos[d].has_time && g != Gran::Hour && s.len() >= 1000 { time_gaps(&s) } else { String::new() };
    // A hole in the data would pass for a drop.
    if g == Gran::Day && cmp_end >= 14 && gaps.is_empty() {
        // Day to day is noise; a week against the week before says more.
        let week = |a: usize| counts[a..a + 7].iter().sum::<f64>();
        let (now, before) = (week(cmp_end - 7), week(cmp_end - 14));
        let ch = now / before - 1.0;
        if before > 0.0 && ch.abs() >= 0.05 {
            note.push_str(&format!(" Últimos 7 dias completos: {} sobre os 7 anteriores.", change(ch)));
        }
    } else if cmp_end >= 2 && counts[cmp_end - 2] > 0.0 {
        let ch = counts[cmp_end - 1] / counts[cmp_end - 2] - 1.0;
        if ch.abs() >= 0.05 {
            note.push_str(&format!(" {} teve {} em relação ao {} anterior.", capitalize(&labels[cmp_end - 1]), change(ch), one));
        }
    }
    // Holes: periods with nothing in the middle of busy ones, and for
    // timestamps, stretches far longer than the usual quiet hours.
    let typical = quantile(&sorted(counts[..cmp_end].iter().copied().filter(|c| *c > 0.0)), 0.5);
    if typical >= 10.0 {
        let quiet_weekends = g == Gran::Day && {
            let wk: f64 = (0..n).filter(|&j| matches!(fmt::weekday((k0 + j as i64) as f64), 0 | 6)).map(|j| counts[j]).sum();
            wk < counts.iter().sum::<f64>() * 0.02
        };
        let empty: Vec<usize> = (1..cmp_end.saturating_sub(1))
            .filter(|&j| counts[j] == 0.0 && !(quiet_weekends && matches!(fmt::weekday((k0 + j as i64) as f64), 0 | 6)))
            .collect();
        match empty.as_slice() {
            [] => {}
            [j] => note.push_str(&format!(" Nenhuma linha em {}.", labels[*j])),
            many => note.push_str(&format!(" Nenhuma linha em {} {many_word}: {}.", many.len(), join_and(&many.iter().take(4).map(|&j| labels[j].clone()).collect::<Vec<_>>()), many_word = gran_word(g).1)),
        }
    }
    note.push_str(&gaps);
    if !last_full {
        let until = if g == Gran::Day {
            let mins = (last.fract() * 1440.0).round() as i64;
            format!("{:02}h{:02}", mins / 60, mins % 60)
        } else {
            fmt::date(last)
        };
        note.push_str(&format!(" {} ainda está incompleto (vai até {until}).", capitalize(&labels[n - 1])));
    }
    // The same number of rows every period (a plan per month) says nothing.
    let (cmin, cmax) = counts[..cmp_end].iter().fold((f64::MAX, 0.0f64), |(a, b), &x| (a.min(x), b.max(x)));
    let flat = cmp_end >= 3 && cmax <= cmin * 1.05 && monthly(cx, d);
    let mut out = vec![Insight {
        kind: InsightKind::Trend,
        title: format!("Linhas por {one} ({})", cx.lower(d)),
        cols: vec![d],
        stats: vec![stat("Período", format!("{} a {}", fmt::date(lo.max(first)), fmt::date(hi))), stat(&capitalize(many), fmt::count(n))],
        bars: Vec::new(),
        series: labels.iter().zip(&counts).zip(&filters).map(|((l, v), f)| Point { filter: f.clone(), label: l.clone(), value: *v }).collect(),
        note: Some(note),
    }];
    if flat {
        out.clear();
    }
    if let Some((m, _, add)) = m {
        let values: Vec<f64> = if add {
            sums
        } else {
            per.iter().map(|v| if v.len() >= 5 { quantile(&sorted(v.iter().copied()), 0.5) } else { f64::NAN }).collect()
        };
        // Periods at the end with no values yet (a budget before the
        // actuals) are left out.
        let cmp_end = seen[..cmp_end].iter().rposition(|&x| x).map_or(0, |i| i + 1);
        // Sums per period always tell something (revenue per month); a
        // median per period only when it moves steadily one way.
        let rho = rank_corr(&values[..cmp_end]);
        let worth = if add { cmp_end >= 3 } else { cmp_end >= 4 && rho.abs() >= 0.6 };
        if worth {
            let pk = (0..cmp_end).filter(|&i| values[i].is_finite()).max_by(|&a, &b| values[a].total_cmp(&values[b])).unwrap_or(0);
            let low = (0..cmp_end).filter(|&i| values[i].is_finite()).min_by(|&a, &b| values[a].total_cmp(&values[b])).unwrap_or(0);
            // Payroll month after month: nearly the same sum each time.
            let (vmin, vmax) = values[..cmp_end].iter().filter(|v| v.is_finite()).fold((f64::MAX, f64::MIN), |(a, b), &x| (a.min(x), b.max(x)));
            let steady = add && cmp_end >= 2 && vmin > 0.0 && vmax <= vmin * 1.03;
            let mut note = if steady {
                format!("Quase igual em todos os {many}: o maior fica {} acima do menor.", fmt::share(vmax - vmin, vmin))
            } else if values[..cmp_end].iter().any(|v| *v < 0.0) {
                format!("Melhor {one}: {} ({}). Pior: {} ({}).", labels[pk], cx.value(m, values[pk]), labels[low], cx.value(m, values[low]))
            } else {
                format!("Maior em {}: {}.", labels[pk], cx.value(m, values[pk]))
            };
            if !add {
                note.push_str(if rho > 0.0 { " Tendência de alta ao longo do período." } else { " Tendência de queda ao longo do período." });
            }
            if g == Gran::Day && add && cmp_end >= 14 {
                let week = |a: usize| values[a..a + 7].iter().sum::<f64>();
                let (now, before) = (week(cmp_end - 7), week(cmp_end - 14));
                if before > 0.0 && now >= 0.0 {
                    note.push_str(&format!(" Últimos 7 dias completos: {} sobre os 7 anteriores.", change(now / before - 1.0)));
                }
            } else if !steady && cmp_end >= 2 && values[cmp_end - 2] > 0.0 && values[cmp_end - 1] >= 0.0 {
                let ch = values[cmp_end - 1] / values[cmp_end - 2] - 1.0;
                if ch.abs() < 0.005 {
                    note.push_str(&format!(" {} ficou igual ao {one} anterior.", capitalize(&labels[cmp_end - 1])));
                } else {
                    note.push_str(&format!(" {}: {} sobre o {one} anterior.", capitalize(&labels[cmp_end - 1]), change(ch)));
                }
            }
            let points: Vec<Point> = labels
                .into_iter()
                .zip(values)
                .zip(filters)
                .map(|((label, value), filter)| Point { filter, label, value: if value.is_finite() { value } else { 0.0 } })
                .collect();
            // A handful of periods read better as bars, each with its figure.
            let few = points.len() <= 6;
            out.push(Insight {
                kind: InsightKind::Trend,
                title: if add { format!("{} por {one} (soma)", cx.name(m)) } else { format!("Mediana de {} por {one}", cx.lower(m)) },
                cols: vec![m, d],
                stats: Vec::new(),
                bars: if few {
                    // Close sums would all read "1,3 mi": write them out.
                    let text = |v: f64| match (steady, cx.infos[m].money) {
                        (false, _) => cx.value(m, v),
                        (true, Some(sym)) => format!("{sym} {}", fmt::plain(v * cx.infos[m].scale, 0)),
                        (true, None) => fmt::plain(v * cx.infos[m].scale, 0),
                    };
                    points.iter().map(|p| Bar { label: p.label.clone(), value: p.value, text: text(p.value), filter: p.filter.clone() }).collect()
                } else {
                    Vec::new()
                },
                series: if few { Vec::new() } else { points },
                note: Some(note),
            });
        }
    }
    out
}

/// Stretches with no rows at all, much longer than the longest quiet spell
/// of a usual day: an outage, a sensor off, an export with a hole.
fn time_gaps(s: &[f64]) -> String {
    let mut daily: HashMap<i64, f64> = HashMap::new();
    let mut gaps: Vec<(f64, f64)> = Vec::new();
    for w in s.windows(2) {
        let gap = w[1] - w[0];
        let e = daily.entry(w[0].floor() as i64).or_insert(0.0);
        *e = e.max(gap);
        gaps.push((gap, w[0]));
    }
    let usual = quantile(&sorted(daily.values().copied()), 0.5);
    // Rows that come at random leave gaps too: the longest of n is about
    // ln(n) times the average one.
    let n = s.len() as f64;
    let chance = (s[s.len() - 1] - s[0]) / n * n.ln() * 2.0;
    let limit = (usual * 4.0).max(chance).max(1.0 / 24.0);
    gaps.retain(|g| g.0 >= limit);
    gaps.sort_by(|a, b| b.0.total_cmp(&a.0));
    let at = |x: f64| {
        let mins = (x.fract() * 1440.0).round() as i64;
        format!("{} {:02}h{:02}", &fmt::date(x)[..5], mins / 60, mins % 60)
    };
    match gaps.as_slice() {
        [] => String::new(),
        [(gap, from)] => format!(" Sem registros de {} a {} ({}).", at(*from), at(from + gap), fmt::duration_days(*gap)),
        [(gap, from), rest @ ..] => format!(
            " {} trechos sem registros; o maior, de {} a {} ({}).",
            rest.len() + 1,
            at(*from),
            at(from + gap),
            fmt::duration_days(*gap)
        ),
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Busiest hours, for dates that carry a time.
fn hours(cx: &Ctx<'_>, d: usize) -> Option<Insight> {
    if !cx.infos[d].has_time {
        return None;
    }
    let mut h = [0.0f64; 24];
    let mut n = 0.0f64;
    for &x in &cx.col(d).date {
        if x.is_finite() {
            h[((x.fract() * 24.0).floor() as usize).min(23)] += 1.0;
            n += 1.0;
        }
    }
    let peak = (0..24).max_by(|&a, &b| h[a].total_cmp(&h[b]))?;
    // A peak chance alone would make (about the same rows every hour) says nothing.
    let expected = n / 24.0;
    let z = (h[peak] - expected) / expected.max(1.0).sqrt();
    let flat = h.iter().cloned().fold(f64::MAX, f64::min) * 1.5 >= h[peak] || z < 4.0;
    if flat {
        return None;
    }
    Some(Insight {
        kind: InsightKind::Distribution,
        title: format!("Por hora do dia ({})", cx.lower(d)),
        cols: vec![d],
        stats: vec![stat("Hora de pico", format!("{peak}h ({})", fmt::share(h[peak], n)))],
        bars: Vec::new(),
        series: (0..24).map(|i| Point { filter: None, label: format!("{i}h"), value: h[i] }).collect(),
        note: None,
    })
}

/// Time between a start and an end date in the same row, unless a column
/// already holds it ("tempo_resolucao_h").
fn durations(cx: &Ctx<'_>, groupers: &[usize]) -> Vec<Insight> {
    const START: [&str; 12] = ["inicio", "abertura", "aberto", "entrada", "criado", "created", "start", "emissao", "solicitacao", "pedido", "checkin", "partida"];
    const END: [&str; 14] = ["fim", "fechamento", "fechado", "encerrado", "encerramento", "saida", "entrega", "end", "closed", "resolvido", "conclusao", "termino", "checkout", "chegada"];
    let dates: Vec<usize> = cx.of_role(|r| r == Role::Date).into_iter().filter(|&c| !cx.skipped(c)).collect();
    let Some(&a) = dates.iter().find(|&&c| roles::has(&cx.infos[c].words, &START)) else { return Vec::new() };
    let Some(&b) = dates.iter().find(|&&c| c != a && roles::has(&cx.infos[c].words, &END)) else { return Vec::new() };
    let (da, db) = (&cx.col(a).date, &cx.col(b).date);
    let diff: Vec<f64> = da.iter().zip(db).map(|(x, y)| y - x).collect();
    let s = sorted(diff.iter().copied().filter(|x| *x >= 0.0));
    if s.len() < 10 {
        return Vec::new();
    }
    let held = cx.of_role(|r| r == Role::Measure).into_iter().any(|m| {
        let v = &cx.col(m).num;
        let (mut both, mut same) = (0usize, 0usize);
        for (i, dd) in diff.iter().enumerate() {
            if dd.is_finite() && v.get(i).is_some_and(|x| x.is_finite()) {
                both += 1;
                let near = |t: f64| (v[i] - t).abs() <= 0.05 * t.abs().max(1.0);
                same += usize::from(near(*dd) || near(dd * 24.0) || near(dd * 1440.0));
            }
        }
        both >= 10 && same * 10 >= both * 8
    });
    if held {
        return Vec::new();
    }
    let missing_end = da.iter().zip(db).filter(|(x, y)| x.is_finite() && !y.is_finite()).count();
    let mut stats = vec![stat("Mediana", fmt::duration_days(quantile(&s, 0.5))), stat("90% em até", fmt::duration_days(quantile(&s, 0.9)))];
    if missing_end > 0 {
        stats.push(stat(&format!("Sem {}", cx.lower(b)), format!("{} ({})", fmt::count(missing_end), fmt::share(missing_end as f64, da.iter().filter(|x| x.is_finite()).count() as f64))));
    }
    let mut bars = Vec::new();
    if let Some(&g) = groupers.iter().find(|&&g| cx.col(g).distinct() <= 12 && cx.infos[g].role != Role::Bool) {
        let col = cx.col(g);
        let pos: Vec<f64> = diff.iter().map(|&x| if x >= 0.0 { x } else { f64::NAN }).collect();
        bars = grouped(cx, &pos, g, 5)
            .into_iter()
            .map(|(id, v)| {
                let m = quantile(&sorted(v.into_iter()), 0.5);
                Bar { label: col.label(id).to_string(), value: m, text: fmt::duration_days(m), filter: filter_for(col, id) }
            })
            .collect();
    }
    // "aberto_em" and "fechado_em": "Tempo entre aberto e fechado".
    const FILLER: [&str; 8] = ["data", "dt", "date", "hora", "em", "de", "do", "da"];
    let (wa, wb) = (&cx.infos[a].words, &cx.infos[b].words);
    let own = |w: &[String], other: &[String]| w.iter().filter(|x| !other.contains(x) && !FILLER.contains(&x.as_str())).cloned().collect::<Vec<_>>().join("_");
    let (x, y) = (own(wa, wb), own(wb, wa));
    let title = if x.is_empty() || y.is_empty() {
        format!("Tempo entre {} e {}", cx.lower(a), cx.lower(b))
    } else {
        format!("Tempo entre {} e {}", fmt::humanize(&x).to_lowercase(), fmt::humanize(&y).to_lowercase())
    };
    vec![Insight { kind: InsightKind::Duration, title, cols: vec![a, b], stats, bars, series: Vec::new(), note: None }]
}

/// Ages from birth dates, time in the company from hire dates.
fn ages(cx: &Ctx<'_>) -> Vec<Insight> {
    let mut out = Vec::new();
    for d in cx.of_role(|r| r == Role::Date) {
        let w = &cx.infos[d].words;
        let (title, label) = if roles::has_prefix(w, &["nasc", "birth", "dob"]) {
            ("Idade", "Idade mediana")
        } else if roles::has_prefix(w, &["admiss", "contratac", "hire"]) {
            ("Tempo de casa", "Mediana")
        } else {
            continue;
        };
        let s = sorted(cx.col(d).date.iter().map(|x| (cx.today - x) / 365.25).filter(|y| *y >= 0.0 && *y < 120.0));
        if s.len() < 10 {
            continue;
        }
        out.push(Insight {
            kind: InsightKind::Measure,
            title: format!("{title} ({})", cx.lower(d)),
            cols: vec![d],
            stats: vec![
                stat(label, format!("{} anos", fmt::plain(quantile(&s, 0.5), 1))),
                stat("De", format!("{} a {} anos", fmt::plain(s[0], 0), fmt::plain(s[s.len() - 1], 0))),
            ],
            bars: Vec::new(),
            series: histogram(&s, &|v| format!("{} anos", fmt::plain(v, 0))),
            note: None,
        });
    }
    out
}

/// Net Promoter Score for a 0–10 "would you recommend" question.
fn nps(cx: &Ctx<'_>, c: usize) -> Option<Insight> {
    if !matches!(cx.infos[c].role, Role::Discrete | Role::Measure) {
        return None;
    }
    let w = &cx.infos[c].words;
    let named = roles::has(w, &["nps"]) || roles::has_prefix(w, &["recomend", "recommend"]);
    let v: Vec<f64> = cx.nums(c).iter().copied().filter(|x| x.is_finite()).collect();
    if !named || v.len() < 10 || v.iter().any(|x| *x < 0.0 || *x > 10.0 || x.fract() != 0.0) || v.iter().all(|x| *x <= 5.0) {
        return None;
    }
    let n = v.len() as f64;
    let pro = v.iter().filter(|x| **x >= 9.0).count() as f64;
    let det = v.iter().filter(|x| **x <= 6.0).count() as f64;
    let score = ((pro - det) / n * 100.0).round();
    Some(Insight {
        kind: InsightKind::Score,
        title: format!("NPS ({})", cx.col(c).name.chars().take(40).collect::<String>()),
        cols: vec![c],
        stats: vec![
            stat("NPS", format!("{score:.0}")),
            stat("Promotores (9–10)", fmt::share(pro, n)),
            stat("Neutros (7–8)", fmt::share(n - pro - det, n)),
            stat("Detratores (0–6)", fmt::share(det, n)),
        ],
        bars: Vec::new(),
        series: Vec::new(),
        note: Some("NPS = % de promotores − % de detratores, de −100 a 100.".into()),
    })
}

/// Ratings (1 to 5, 0 to 10) and opinion scales ("muito satisfeito",
/// "concordo"): how answers spread and which group answers best.
fn score_card(cx: &Ctx<'_>, c: usize, groupers: &[usize]) -> Option<Insight> {
    let col = cx.col(c);
    let info = &cx.infos[c];
    let ids = group_order(cx, c);
    let total = col.nonnull() as f64;
    // Per row, the figure groups are compared by: the rating itself, or
    // whether the answer is one of the two best.
    let (per_row, stats, likert): (Vec<f64>, Vec<Stat>, bool) = if info.role == Role::Discrete && info.rating {
        let v = sorted(col.num.iter().copied());
        if v.len() < 10 {
            return None;
        }
        let top = if v[v.len() - 1] <= 5.0 { 5.0 } else { 10.0 };
        let high = v.iter().filter(|x| **x >= top - 1.0).count() as f64;
        let stats = vec![
            stat("Média", format!("{} de {}", fmt::plain(mean(&v), 1), fmt::plain(top, 0))),
            stat(&format!("Notas {} e {}", fmt::plain(top - 1.0, 0), fmt::plain(top, 0)), fmt::share(high, v.len() as f64)),
        ];
        (col.num.clone(), stats, false)
    } else if info.role == Role::Category
        && let Some((k, pos)) = scale_of(col)
        && k < OPINION_SCALES
    {
        // The two best and two worst answers actually used.
        let mut used: Vec<usize> = pos.iter().flatten().copied().collect();
        used.sort_unstable();
        used.dedup();
        if used.len() < 3 {
            return None;
        }
        let best = &used[used.len() - 2..];
        let worst = &used[..2];
        let share_of = |set: &[usize]| col.dict.iter().zip(&pos).filter(|(_, p)| p.is_some_and(|p| set.contains(&p))).map(|(e, _)| e.count).sum::<u32>() as f64;
        let stats = vec![stat("Nas 2 melhores respostas", fmt::share(share_of(best), total)), stat("Nas 2 piores", fmt::share(share_of(worst), total))];
        let rows = col
            .cat
            .iter()
            .map(|&id| match pos.get(id as usize).copied().flatten() {
                Some(p) => f64::from(u8::from(best.contains(&p))),
                None => f64::NAN,
            })
            .collect();
        (rows, stats, true)
    } else {
        return None;
    };
    let bars = ids
        .iter()
        .map(|&id| {
            let n = col.dict[id as usize].count as f64;
            Bar { label: col.label(id).to_string(), value: n, text: format!("{} · {}", fmt::count(n as usize), fmt::share(n, total)), filter: filter_for(col, id) }
        })
        .collect();
    // The group that answers best and the one that answers worst.
    let min = (cx.rows / 50).clamp(10, 50);
    let mut best: Option<(f64, usize, Vec<(u32, f64)>)> = None;
    for &g in groupers.iter().filter(|&&g| g != c && cx.col(g).distinct() <= 20).take(6) {
        let groups = grouped(cx, &per_row, g, min);
        if !differs(&groups) {
            continue;
        }
        let means: Vec<(u32, f64)> = groups.into_iter().map(|(id, v)| (id, mean(&v))).collect();
        let (lo, hi) = means.iter().fold((f64::MAX, f64::MIN), |(a, z), r| (a.min(r.1), z.max(r.1)));
        let enough = if likert { hi - lo >= 0.12 } else { hi - lo >= 0.4 };
        if enough && best.as_ref().is_none_or(|x| hi - lo > x.0) {
            best = Some((hi - lo, g, means));
        }
    }
    let note = best.map(|(_, g, mut means)| {
        means.sort_by(|x, y| y.1.total_cmp(&x.1));
        let gc = cx.col(g);
        let (top, bottom) = (&means[0], &means[means.len() - 1]);
        let show = |v: f64| if likert { fmt::share(v, 1.0) } else { fmt::plain(v, 1) };
        let what = if likert { " nas 2 melhores respostas" } else { " de média" };
        format!("Varia por {}: de {}{what} ({}) a {} ({}).", cx.lower(g), show(top.1), gc.label(top.0), show(bottom.1), gc.label(bottom.0))
    });
    Some(Insight { kind: InsightKind::Score, title: cx.name(c), cols: vec![c], stats, bars, series: Vec::new(), note })
}

fn bool_card(cx: &Ctx<'_>, b: usize, groupers: &[usize]) -> Insight {
    let col = cx.col(b);
    let truth = &cx.infos[b].truth;
    let yes: Vec<f64> = col
        .cat
        .iter()
        .map(|&id| match truth.get(id as usize).copied().flatten() {
            Some(t) => f64::from(u8::from(t)),
            None if id == NULL && truth.len() == 1 => 0.0,
            None => f64::NAN,
        })
        .collect();
    let answered = yes.iter().filter(|x| x.is_finite()).count() as f64;
    let n_yes: f64 = yes.iter().filter(|x| x.is_finite()).sum();
    let mut stats = vec![stat("Sim", format!("{} ({})", fmt::share(n_yes, answered), fmt::count(n_yes as usize))), stat("Não", fmt::share(answered - n_yes, answered))];
    let blank = cx.rows as f64 - answered;
    if blank > 0.0 && truth.len() > 1 {
        stats.push(stat("Em branco", fmt::share(blank, cx.rows as f64)));
    }
    // Where the share of "sim" differs most.
    let mut bars = Vec::new();
    let mut note = None;
    let min = (cx.rows / 50).clamp(10, 50);
    let mut best: Option<(f64, usize, Vec<(u32, f64)>)> = None;
    for &g in groupers.iter().filter(|&&g| g != b && cx.infos[g].role != Role::Bool && cx.col(g).distinct() <= 20).take(5) {
        let groups = grouped(cx, &yes, g, min);
        if !differs(&groups) {
            continue;
        }
        let rates: Vec<(u32, f64)> = groups.into_iter().map(|(id, v)| (id, mean(&v))).collect();
        let (lo, hi) = rates.iter().fold((1.0f64, 0.0f64), |(a, z), r| (a.min(r.1), z.max(r.1)));
        if hi - lo >= 0.15 && best.as_ref().is_none_or(|x| hi - lo > x.0) {
            best = Some((hi - lo, g, rates));
        }
    }
    if let Some((_, g, mut rates)) = best {
        let gc = cx.col(g);
        rates.sort_by(|x, y| y.1.total_cmp(&x.1));
        note = Some(format!(
            "Varia por {}: de {} ({}) a {} ({}).",
            cx.lower(g),
            fmt::share(rates[0].1, 1.0),
            gc.label(rates[0].0),
            fmt::share(rates[rates.len() - 1].1, 1.0),
            gc.label(rates[rates.len() - 1].0)
        ));
        bars = rates
            .into_iter()
            .take(8)
            .map(|(id, r)| Bar { label: gc.label(id).to_string(), value: r, text: format!("{} sim", fmt::share(r, 1.0)), filter: filter_for(gc, id) })
            .collect();
    }
    Insight { kind: InsightKind::Share, title: cx.name(b), cols: vec![b], stats, bars, series: Vec::new(), note }
}

/// The period a column name stands for: "jan/24", "2025-03", "03/2025",
/// "2024", "março". Months without a year count from year 0.
fn period_of(name: &str) -> Option<(i64, Gran)> {
    let mut key = String::new();
    parse::fold_key(name, &mut key);
    let parts: Vec<&str> = key.split(|c: char| matches!(c, '/' | '-' | ' ' | '.' | '_')).filter(|p| !p.is_empty()).collect();
    let year = |p: &str| -> Option<i64> {
        let y: i64 = p.parse().ok()?;
        match p.len() {
            2 => Some(2000 + y),
            4 if (1900..=2100).contains(&y) => Some(y),
            _ => None,
        }
    };
    let month_num = |p: &str| p.parse::<i64>().ok().filter(|m| (1..=12).contains(m) && p.len() <= 2);
    match parts.as_slice() {
        [p] if p.len() == 4 => year(p).map(|y| (y, Gran::Year)),
        [p] => parse::month_word(p).map(|m| (m as i64 - 1, Gran::Month)),
        [a, b] => {
            if let (Some(m), Some(y)) = (parse::month_word(a), year(b)) {
                Some((y * 12 + m as i64 - 1, Gran::Month))
            } else if a.len() == 4
                && let (Some(y), Some(m)) = (year(a), month_num(b))
            {
                Some((y * 12 + m - 1, Gran::Month))
            } else if b.len() == 4
                && let (Some(m), Some(y)) = (month_num(a), year(b))
            {
                Some((y * 12 + m - 1, Gran::Month))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// A table in long format: a column naming the indicator ("Receita",
/// "Clientes ativos", "NPS") and one column with all their values. Returns
/// the indicator column and the value column.
fn long_format(cx: &Ctx<'_>, measures: &[usize]) -> Option<(usize, usize)> {
    const NAMES: [&str; 18] = [
        "indicador", "indicadores", "metrica", "metricas", "metric", "metrics", "kpi", "variavel", "variable", "medida",
        "measure", "serie", "series", "parametro", "parameter", "atributo", "attribute", "campo",
    ];
    const VALUE: [&str; 9] = ["valor", "value", "vlr", "val", "resultado", "result", "dado", "amount", "numero"];
    let m = measures.iter().copied().find(|&c| roles::has(&cx.infos[c].words, &VALUE))?;
    let k = (0..cx.infos.len()).find(|&k| {
        let col = cx.col(k);
        if cx.skipped(k) || cx.infos[k].role != Role::Category || col.distinct() < 2 || col.distinct() > 30 || col.overflowed() {
            return false;
        }
        if roles::has(&cx.infos[k].words, &NAMES) {
            return true;
        }
        // Unnamed, but the values live on scales far apart (reais and notas).
        let meds: Vec<f64> = grouped(cx, cx.nums(m), k, 3).into_iter().map(|(_, v)| quantile(&sorted(v.into_iter().map(f64::abs)), 0.5)).filter(|x| *x > 0.0).collect();
        let (lo, hi) = meds.iter().fold((f64::MAX, 0.0f64), |(a, b), &x| (a.min(x), b.max(x)));
        meds.len() >= 2 && hi >= lo * 1000.0
    })?;
    Some((k, m))
}

/// Each indicator of a long table on its own: what it typically is, how it
/// moves over time, and how it splits by the other grouping.
fn long_insights(cx: &Ctx<'_>, k: usize, m: usize, date: Option<usize>, groupers: &[usize]) -> Vec<Insight> {
    let kc = cx.col(k);
    let v = cx.nums(m);
    let ids = group_order(cx, k);
    let per: Vec<(u32, Vec<usize>)> = ids
        .iter()
        .map(|&id| (id, (0..cx.rows).filter(|&i| kc.cat[i] == id && v[i].is_finite()).collect::<Vec<_>>()))
        .filter(|(_, rows)| !rows.is_empty())
        .collect();
    // Sums for counts and money; means for rates, averages and scores.
    let averaged = |id: u32| {
        let w = roles::words(kc.label(id));
        roles::has_prefix(&w, &roles::NOT_ADDITIVE) || roles::has(&w, &["nps", "ticket", "csat", "sla"])
    };
    let agg = |id: u32, rows: &[usize]| {
        let sum: f64 = rows.iter().map(|&i| v[i]).sum();
        if averaged(id) { sum / rows.len().max(1) as f64 } else { sum }
    };
    let names: Vec<String> = per.iter().take(3).map(|(id, _)| kc.label(*id).to_string()).collect();
    let mut out = vec![Insight {
        kind: InsightKind::Compare,
        title: format!("{} por {}", cx.name(m), cx.lower(k)),
        cols: vec![k, m],
        stats: vec![stat("Valores diferentes", fmt::count(per.len()))],
        bars: per
            .iter()
            .map(|(id, rows)| {
                let typical = quantile(&sorted(rows.iter().map(|&i| v[i])), 0.5);
                Bar {
                    label: kc.label(*id).to_string(),
                    value: rows.len() as f64,
                    text: format!("mediana {} · {}", cx.value(m, typical), fmt::plural(rows.len(), "linha", "linhas")),
                    filter: filter_for(kc, *id),
                }
            })
            .collect(),
        series: Vec::new(),
        note: Some(format!(
            "Cada linha traz um {} diferente ({}…), cada um na sua unidade: as contas são feitas para cada um separado.",
            cx.lower(k),
            names.join(", ")
        )),
    }];
    // Over time, for the indicators with most rows.
    if let Some(d) = date {
        let dates = &cx.col(d).date;
        let g = if monthly(cx, d) { Gran::Month } else { Gran::Day };
        for (id, rows) in per.iter().take(3) {
            let mut by: std::collections::BTreeMap<i64, Vec<usize>> = std::collections::BTreeMap::new();
            for &i in rows.iter().filter(|&&i| dates[i].is_finite()) {
                by.entry(bucket(dates[i], g)).or_default().push(i);
            }
            if by.len() < 3 {
                continue;
            }
            let series: Vec<Point> = by.iter().map(|(b, r)| Point { filter: None, label: bucket_label(*b, g), value: agg(*id, r) }).collect();
            let n = series.len();
            let label = kc.label(*id);
            let pk = (0..n).max_by(|&a, &b| series[a].value.total_cmp(&series[b].value)).unwrap_or(0);
            let mut note = format!("Maior em {}: {}.", series[pk].label, cx.value(m, series[pk].value));
            if series[n - 2].value > 0.0 {
                note.push_str(&format!(" {}: {} sobre o {} anterior.", capitalize(&series[n - 1].label), change(series[n - 1].value / series[n - 2].value - 1.0), gran_word(g).0));
            }
            let how = if averaged(*id) { "média" } else { "soma" };
            out.push(Insight {
                kind: InsightKind::Trend,
                title: format!("{label} por {} ({how})", gran_word(g).0),
                cols: vec![k, m, d],
                stats: Vec::new(),
                bars: Vec::new(),
                series,
                note: Some(note),
            });
        }
    }
    // The first indicator split by the other grouping ("Receita por unidade").
    if let (Some((id, rows)), Some(&g)) = (per.first(), groupers.iter().find(|&&g| g != k && cx.infos[g].role == Role::Category && cx.col(g).distinct() <= 12)) {
        let gc = cx.col(g);
        let mut by: HashMap<u32, Vec<usize>> = HashMap::new();
        for &i in rows {
            if !matches!(gc.cat[i], NULL | OTHER) {
                by.entry(gc.cat[i]).or_default().push(i);
            }
        }
        let mut sums: Vec<(u32, f64)> = by.iter().map(|(gid, r)| (*gid, agg(*id, r))).collect();
        sums.sort_by(|a, b| b.1.total_cmp(&a.1));
        let total: f64 = sums.iter().map(|s| s.1).sum();
        let how = if averaged(*id) { "média" } else { "soma" };
        out.push(Insight {
            kind: InsightKind::Compare,
            title: format!("{} por {} ({how})", kc.label(*id), cx.lower(g)),
            cols: vec![k, m, g],
            stats: Vec::new(),
            bars: sums
                .into_iter()
                .map(|(gid, x)| Bar {
                    label: gc.label(gid).to_string(),
                    value: x,
                    text: if averaged(*id) { cx.value(m, x) } else { format!("{} · {}", cx.value(m, x), fmt::share(x, total)) },
                    filter: filter_for(gc, gid),
                })
                .collect(),
            series: Vec::new(),
            note: None,
        });
    }
    out
}

/// Columns that are one measure in different periods ("Receita 2025" and
/// "Receita 2026", "vendas_jan" and "vendas_fev"): the measure's name and
/// its columns with their periods as written, earliest first.
fn period_series(cx: &Ctx<'_>, measures: &[usize]) -> Vec<(String, Vec<(usize, String)>)> {
    let mut found: Vec<(String, Gran, Vec<(i64, usize, String)>)> = Vec::new();
    for &c in measures {
        let words: Vec<&str> = cx.col(c).name.split(|ch: char| ch.is_whitespace() || ch == '_').filter(|w| !w.is_empty()).collect();
        let n = words.len();
        if n < 2 {
            continue;
        }
        // The period at the end ("Receita 2025", "Vendas jan 2025") or first ("2025 Receita").
        let Some((a, b, (k, g))) = [(n - 1, n), (n.saturating_sub(2), n), (0, 1)]
            .into_iter()
            .filter(|&(a, b)| b - a < n)
            .find_map(|(a, b)| period_of(&words[a..b].join(" ")).map(|p| (a, b, p)))
        else {
            continue;
        };
        let stem = words[..a].iter().chain(&words[b..]).copied().collect::<Vec<_>>().join(" ");
        let label = words[a..b].join(" ");
        match found.iter_mut().find(|f| f.0.to_lowercase() == stem.to_lowercase() && f.1 == g) {
            Some(f) => f.2.push((k, c, label)),
            None => found.push((stem, g, vec![(k, c, label)])),
        }
    }
    found
        .into_iter()
        .filter(|f| f.2.len() >= 2)
        .map(|(stem, _, mut cols)| {
            cols.sort_by_key(|x| x.0);
            (fmt::humanize(&stem), cols.into_iter().map(|(_, c, l)| (c, l)).collect())
        })
        .collect()
}

/// The latest period of a measure against the one before: in total, row by
/// row for a small table, or by group.
fn period_change(cx: &Ctx<'_>, stem: &str, cols: &[(usize, String)], namer: Option<usize>, groupers: &[usize]) -> Option<Insight> {
    let ((a, pa), (b, pb)) = (&cols[cols.len() - 2], &cols[cols.len() - 1]);
    let (a, b) = (*a, *b);
    let (va, vb) = (cx.nums(a), cx.nums(b));
    let add = cx.infos[b].additive;
    let both: Vec<usize> = (0..cx.rows).filter(|&i| va[i].is_finite() && vb[i].is_finite()).collect();
    if both.len() < 3 {
        return None;
    }
    let agg = |v: &[f64], rows: &[usize]| if add { rows.iter().map(|&i| v[i]).sum() } else { quantile(&sorted(rows.iter().map(|&i| v[i])), 0.5) };
    let (ta, tb) = (agg(&va, &both), agg(&vb, &both));
    let what = if add { "" } else { " (mediana)" };
    let mut stats = vec![stat(&format!("{pa}{what}"), cx.value(a, ta)), stat(&format!("{pb}{what}"), cx.value(b, tb))];
    if ta > 0.0 {
        stats.push(stat("Variação", change(tb / ta - 1.0)));
    }
    let bar = |label: String, x: f64, y: f64, filter: Option<GridFilter>| Bar {
        text: format!("{} · {} → {}", change(y / x - 1.0), cx.value(a, x), cx.value(b, y)),
        label,
        value: y / x - 1.0,
        filter,
    };
    let rows: Vec<usize> = both.iter().copied().filter(|&i| va[i] > 0.0).collect();
    let up = rows.iter().filter(|&&i| vb[i] > va[i]).count();
    let mut note = None;
    let mut bars = Vec::new();
    if let Some(l) = namer {
        let names = cx.col(l);
        let mut order = rows.clone();
        order.sort_by(|&x, &y| (vb[y] / va[y]).total_cmp(&(vb[x] / va[x])));
        if order.len() > 12 {
            order.drain(6..order.len() - 6);
        }
        bars = order.iter().map(|&i| {
            let label = names.label(names.cat[i]).to_string();
            bar(label.clone(), va[i], vb[i], Some((names.index, query::equals_expr(&label))))
        }).collect();
        note = Some(format!("Subiu em {} de {}.", fmt::count(up), fmt::plural(rows.len(), "linha", "linhas")));
    } else if let Some(&g) = groupers.iter().find(|&&g| cx.infos[g].role == Role::Category && cx.col(g).distinct() <= 12) {
        let col = cx.col(g);
        let mut by: HashMap<u32, (Vec<f64>, Vec<f64>)> = HashMap::new();
        for &i in &both {
            if !matches!(col.cat[i], NULL | OTHER) {
                let e = by.entry(col.cat[i]).or_default();
                e.0.push(va[i]);
                e.1.push(vb[i]);
            }
        }
        let mut pairs: Vec<(u32, f64, f64)> = group_order(cx, g)
            .into_iter()
            .filter_map(|id| by.remove(&id).filter(|e| e.0.len() >= 3).map(|(x, y)| (id, agg(&x, &(0..x.len()).collect::<Vec<_>>()), agg(&y, &(0..y.len()).collect::<Vec<_>>()))))
            .filter(|p| p.1 > 0.0)
            .collect();
        pairs.sort_by(|x, y| (y.2 / y.1).total_cmp(&(x.2 / x.1)));
        bars = pairs.iter().map(|&(id, x, y)| bar(col.label(id).to_string(), x, y, filter_for(col, id))).collect();
    }
    let series = if cols.len() >= 3 {
        cols.iter().map(|(c, l)| Point { filter: None, label: l.clone(), value: agg(&cx.nums(*c), &both) }).collect()
    } else {
        Vec::new()
    };
    Some(Insight { kind: InsightKind::Compare, title: format!("{stem}: {pb} contra {pa}"), cols: vec![a, b], stats, bars, series, note })
}

/// Number columns named after periods ("jan/24", "fev/24"…): a table in
/// wide format, one column per month or year, in order.
fn wide(cx: &Ctx<'_>) -> Vec<(usize, i64, Gran)> {
    let mut found: Vec<(usize, i64, Gran)> = (0..cx.infos.len())
        .filter(|&c| !cx.skipped(c) && matches!(cx.infos[c].role, Role::Measure | Role::Discrete | Role::Empty))
        .filter_map(|c| period_of(&cx.col(c).name).map(|(k, g)| (c, k, g)))
        .collect();
    let Some(g) = found.first().map(|f| f.2) else { return Vec::new() };
    found.retain(|f| f.2 == g);
    if found.len() < 4 || !found.iter().any(|f| cx.infos[f.0].role == Role::Measure) {
        return Vec::new();
    }
    found.sort_by_key(|f| f.1);
    found
}

fn wide_insights(cx: &Ctx<'_>, wide: &[(usize, i64, Gran)], groupers: &[usize]) -> Vec<Insight> {
    let g = wide[0].2;
    let unit = wide.iter().map(|w| w.0).find(|&c| cx.infos[c].role == Role::Measure).unwrap_or(wide[0].0);
    let mut periods: Vec<(usize, String, f64)> = wide
        .iter()
        .map(|&(c, _, _)| {
            let v = &cx.col(c).num;
            (c, cx.col(c).name.clone(), v.iter().filter(|x| x.is_finite()).sum::<f64>())
        })
        .collect();
    // Periods still blank at the end are yet to come.
    while periods.last().is_some_and(|p| cx.col(p.0).filled == 0) {
        periods.pop();
    }
    if periods.len() < 4 {
        return Vec::new();
    }
    let (first, last) = (periods[0].1.clone(), periods[periods.len() - 1].1.clone());
    let (one, _) = gran_word(g);
    let n = periods.len();
    let pk = (0..n).max_by(|&a, &b| periods[a].2.total_cmp(&periods[b].2)).unwrap_or(0);
    let mut note = format!("Maior em {}: {}.", periods[pk].1, cx.value(unit, periods[pk].2));
    if periods[n - 2].2 > 0.0 {
        note.push_str(&format!(" {}: {} sobre o {one} anterior.", capitalize(&periods[n - 1].1), change(periods[n - 1].2 / periods[n - 2].2 - 1.0)));
    }
    if g == Gran::Month && n > 12 && periods[n - 13].2 > 0.0 {
        note.push_str(&format!(" Sobre {}: {}.", periods[n - 13].1, change(periods[n - 1].2 / periods[n - 13].2 - 1.0)));
    }
    let total: f64 = periods.iter().map(|p| p.2).sum();
    let mut out = vec![Insight {
        kind: InsightKind::Trend,
        title: format!("Soma por {one} (uma coluna por {one}, de {first} a {last})"),
        cols: periods.iter().map(|p| p.0).collect(),
        stats: vec![stat("Total", cx.value(unit, total)), stat(&capitalize(gran_word(g).1), fmt::count(n))],
        bars: Vec::new(),
        series: periods.iter().map(|p| Point { filter: None, label: p.1.clone(), value: p.2 }).collect(),
        note: Some(note),
    }];
    // Each row's total over the periods: which rows lead.
    let cols: Vec<usize> = periods.iter().map(|p| p.0).collect();
    let row_total: Vec<f64> = (0..cx.rows).map(|i| cols.iter().map(|&c| cx.col(c).num.get(i).copied().filter(|x| x.is_finite()).unwrap_or(0.0)).sum()).collect();
    let span = format!("{first} a {last}");
    let namer = (0..cx.infos.len()).find(|&c| {
        !cx.skipped(c) && matches!(cx.infos[c].role, Role::Text | Role::Id | Role::Category) && cx.col(c).distinct() * 10 >= cx.rows * 9
    });
    if let Some(l) = namer {
        let col = cx.col(l);
        let mut order: Vec<usize> = (0..cx.rows).collect();
        order.sort_by(|&a, &b| row_total[b].total_cmp(&row_total[a]));
        let bars = order
            .iter()
            .take(8)
            .map(|&i| {
                let label = col.label(col.cat[i]).to_string();
                Bar { label: label.clone(), value: row_total[i], text: format!("{} · {}", cx.value(unit, row_total[i]), fmt::share(row_total[i], total)), filter: Some((col.index, query::equals_expr(&label))) }
            })
            .collect();
        out.push(Insight {
            kind: InsightKind::Compare,
            title: format!("Por {} (soma de {span})", cx.lower(l)),
            cols: vec![l],
            stats: Vec::new(),
            bars,
            series: Vec::new(),
            note: None,
        });
    }
    if let Some(&gr) = groupers.iter().find(|&&c| cx.infos[c].role == Role::Category && cx.col(c).distinct() <= 12) {
        let col = cx.col(gr);
        let mut sums: Vec<(u32, f64)> = grouped(cx, &row_total, gr, 1).into_iter().map(|(id, v)| (id, v.iter().sum())).collect();
        sums.sort_by(|a, b| b.1.total_cmp(&a.1));
        let bars = sums
            .into_iter()
            .map(|(id, v)| Bar { label: col.label(id).to_string(), value: v, text: format!("{} · {}", cx.value(unit, v), fmt::share(v, total)), filter: filter_for(col, id) })
            .collect();
        out.push(Insight { kind: InsightKind::Compare, title: format!("Por {} (soma de {span})", cx.lower(gr)), cols: vec![gr], stats: Vec::new(), bars, series: Vec::new(), note: None });
    }
    out
}

// ------------------------------------------------------------------ quality

fn examples(list: &[(String, u32)], n: usize) -> String {
    list.iter().take(n).map(|(s, _)| format!("\"{s}\"")).collect::<Vec<_>>().join(", ")
}

/// "ficou" or "ficaram", and the like.
fn verb(n: usize, one: &'static str, many: &'static str) -> &'static str {
    if n == 1 { one } else { many }
}

/// Values of an identifier or code seen before, not counting rows that
/// repeat whole (reported on their own), with the most repeated first.
fn repeated_values(cx: &Ctx<'_>, c: usize) -> (usize, Vec<(String, u32)>) {
    let col = cx.col(c);
    if col.overflowed() {
        return (col.repeats().saturating_sub(cx.data.duplicate_count), Vec::new());
    }
    let dup: HashSet<u32> = cx.data.duplicate_rows.iter().copied().collect();
    let mut counts: HashMap<u32, u32> = HashMap::new();
    for (i, &id) in col.cat.iter().enumerate() {
        if id != NULL && id != OTHER && !dup.contains(&(i as u32)) {
            *counts.entry(id).or_default() += 1;
        }
    }
    let n = counts.values().map(|&k| k as usize - 1).sum();
    let mut ex: Vec<(String, u32)> = counts.into_iter().filter(|e| e.1 > 1).map(|(id, k)| (col.label(id).to_string(), k)).collect();
    ex.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    (n, ex)
}

fn quality(cx: &Ctx<'_>) -> Vec<Issue> {
    let mut out = Vec::new();
    let rows = cx.rows.max(1) as f64;
    let mut push = |severity: Severity, col: Option<usize>, count: usize, rows: Vec<usize>, text: String| {
        out.push(Issue { severity, col, text, count, rows });
    };
    let d = cx.data;
    // In a table of one or two columns, repeated rows are just repeated values.
    let wide_enough = d.cols.iter().filter(|c| c.filled > 0).count() >= 3;
    if d.duplicate_count > 0 && wide_enough {
        let n = d.duplicate_count;
        let ex = d.duplicates.first().map(|(r, e)| format!(" (ex.: linha {} repete a {})", fmt::line(*r as usize), fmt::line(*e as usize))).unwrap_or_default();
        push(
            Severity::High,
            None,
            n,
            d.duplicates.iter().map(|x| x.0 as usize).collect(),
            format!("{} por inteiro{ex}. Somas e contagens ficam infladas.", fmt::plural(n, "linha repetida", "linhas repetidas")),
        );
    }
    // Cancelled orders and invoices still add up in every sum.
    if let Some((g, ids)) = cancelled(cx) {
        let col = cx.col(g);
        let rows_in: Vec<usize> = (0..cx.rows).filter(|&i| ids.contains(&col.cat[i])).collect();
        let n = rows_in.len();
        let names: Vec<String> = ids.iter().map(|&id| format!("{} \"{}\"", fmt::count(col.dict[id as usize].count as usize), col.label(id))).collect();
        let main = cx
            .of_role(|r| r == Role::Measure)
            .into_iter()
            .filter(|&m| cx.infos[m].additive && !cx.skipped(m))
            .max_by(|&a, &b| roles::main_score(cx.col(a), &cx.infos[a]).total_cmp(&roles::main_score(cx.col(b), &cx.infos[b])));
        let worth = main
            .map(|m| {
                let v = cx.nums(m);
                let part: f64 = rows_in.iter().map(|&i| v[i]).filter(|x| x.is_finite()).sum();
                let all: f64 = v.iter().filter(|x| x.is_finite()).sum();
                format!(" Juntas, somam {} em {} ({} do total).", cx.value(m, part), cx.label(m), fmt::share(part, all))
            })
            .unwrap_or_default();
        push(
            Severity::Medium,
            Some(g),
            n,
            rows_in.iter().take(50).map(|&i| cx.data.rows[i] as usize).collect(),
            format!(
                "{}: {} ({}) entram nas somas e médias como as outras.{worth} Para ver só o que valeu, filtre essa coluna.",
                cx.label(g),
                join_and(&names),
                fmt::share(n as f64, cx.rows as f64)
            ),
        );
    }
    for r in cx.relations.iter().filter(|r| !r.bad.is_empty()) {
        let k = r.bad.len();
        let i = r.bad[0];
        push(
            Severity::Medium,
            Some(r.a),
            k,
            r.bad.iter().map(|&i| cx.data.rows[i] as usize).collect(),
            format!(
                "{} = {} em {} das linhas, mas não em {} (ex.: linha {}).",
                cx.label(r.a),
                r.formula(cx),
                fmt::share((r.n - k) as f64, r.n as f64),
                fmt::plural(k, "linha", "linhas"),
                fmt::line(cx.data.rows[i] as usize)
            ),
        );
    }
    if !d.totals.is_empty() {
        let n = d.totals.len();
        push(
            Severity::Medium,
            None,
            n,
            d.totals.clone(),
            format!(
                "{} de total ou subtotal no meio dos dados ({} {}) {} fora das contas.",
                fmt::plural(n, "linha", "linhas"),
                verb(n, "linha", "linhas"),
                join_and(&d.totals.iter().take(4).map(|&r| fmt::line(r)).collect::<Vec<_>>()),
                verb(n, "ficou", "ficaram")
            ),
        );
    }
    if !d.repeated_headers.is_empty() {
        let lines: Vec<String> = d.repeated_headers.iter().take(4).map(|&r| fmt::line(r)).collect();
        push(
            Severity::Medium,
            None,
            d.repeated_headers.len(),
            d.repeated_headers.clone(),
            format!("O cabeçalho se repete no meio do arquivo ({} {}): parece uma exportação colada na outra. {} de fora.", verb(lines.len(), "linha", "linhas"), join_and(&lines), verb(lines.len(), "Essa linha ficou", "Essas linhas ficaram")),
        );
    }
    // Rows with more fields than the header: usually a comma inside text
    // that was not quoted, which shifts the rest of the row.
    if !cx.extra.is_empty() {
        let with: Vec<usize> = (0..cx.rows).filter(|&i| cx.extra.iter().any(|&c| cx.col(c).cat.get(i).is_some_and(|&id| id != NULL))).collect();
        let names: Vec<String> = cx.extra.iter().map(|&c| util::col_name(c)).collect();
        if let Some(&first) = with.first() {
            push(
                Severity::Medium,
                Some(cx.extra[0]),
                with.len(),
                with.iter().take(5).map(|&i| d.rows[i] as usize).collect(),
                format!(
                    "{} mais campos que o cabeçalho ({} {}, ex.: linha {}). Costuma ser uma vírgula dentro de um texto sem aspas: o resto da linha fica deslocado.",
                    fmt::plural(with.len(), "linha tem", "linhas têm"),
                    verb(names.len(), "coluna", "colunas"),
                    join_and(&names),
                    fmt::line(d.rows[first] as usize)
                ),
            );
        }
    }
    // Columns with the same content, or the same name.
    for &(b, a, share) in &cx.twins {
        let (ca, cb) = (&d.cols[a], &d.cols[b]);
        let (la, lb) = (util::col_name(a), util::col_name(b));
        let where_ = if share < 1.0 {
            format!(" em {} das linhas", fmt::share(share, 1.0))
        } else if ca.filled != cb.filled {
            " onde as duas estão preenchidas".to_string()
        } else {
            String::new()
        };
        let text = if ca.name == cb.name {
            format!("Duas colunas se chamam \"{}\" ({la} e {lb}) e têm os mesmos valores{where_}; nos insights, só {la} conta.", ca.name)
        } else {
            format!("As colunas {} e {} têm os mesmos valores{where_}; nos insights, só {} conta.", label_of(ca), label_of(cb), label_of(ca))
        };
        push(Severity::Low, Some(b), 0, Vec::new(), text);
    }
    for a in 0..d.cols.len() {
        for b in a + 1..d.cols.len() {
            let (ca, cb) = (&d.cols[a], &d.cols[b]);
            if ca.filled == 0 || cb.filled == 0 || cx.twins.iter().any(|t| t.0 == b && t.1 == a) {
                continue;
            }
            if ca.name.eq_ignore_ascii_case(&cb.name) {
                push(Severity::Low, Some(b), 0, Vec::new(), format!("Duas colunas se chamam \"{}\" ({} e {}).", ca.name, util::col_name(a), util::col_name(b)));
            }
        }
    }
    let has_id = cx.infos.iter().any(|i| i.role == Role::Id);
    for (c, col) in d.cols.iter().enumerate() {
        let info = &cx.infos[c];
        let name = cx.label(c);
        let nonnull = col.nonnull() as f64;
        if info.role == Role::Empty || cx.extra.contains(&c) {
            continue;
        }
        // Keys and barcodes Excel turned into "3,30767E+43": digits gone.
        if col.sci > 0 && (info.role != Role::Measure || col.digits_max >= 12) {
            let n = col.sci as usize;
            push(
                Severity::High,
                Some(c),
                n,
                Vec::new(),
                format!(
                    "{name}: {} em notação científica, ex.: {}. O Excel escreve assim números longos e os dígitos do fim se perdem; abra o arquivo original com a coluna como texto.",
                    fmt::plural(n, "valor", "valores"),
                    examples(&col.sci_seen.top(1), 1)
                ),
            );
        }
        // Mangled accents.
        if !col.mojibake.is_empty() {
            let n = col.mojibake.total() as usize;
            push(
                Severity::Medium,
                Some(c),
                n,
                Vec::new(),
                format!("{name}: acentos quebrados em {}, ex.: {}. O arquivo foi salvo com outra codificação.", fmt::plural(n, "célula", "células"), examples(&col.mojibake.top(2), 2)),
            );
        }
        // Excel errors.
        if !col.errors.is_empty() {
            let n = col.errors.total() as usize;
            push(Severity::Medium, Some(c), n, Vec::new(), format!("{name}: {} com erro de fórmula ({}).", fmt::plural(n, "célula", "células"), examples(&col.errors.top(3), 3)));
        }
        // Null words.
        let nw = col.null_words.total() as usize;
        if nw > 0 && info.role != Role::Bool {
            let words = col.null_words.top(3);
            push(
                Severity::Low,
                Some(c),
                nw,
                Vec::new(),
                format!("{name}: {} {} no lugar de vazio em {} ({}).", examples(&words, 3), verb(words.len(), "usado", "usados"), fmt::plural(nw, "linha", "linhas"), fmt::share(nw as f64, rows)),
            );
        }
        // Mostly empty, unless it is filled for one kind of row only.
        let empty = col.nulls as f64;
        let zero = cx.relations.iter().any(|r| r.blank_parts(cx).contains(&c));
        if empty >= rows * 0.5 && info.truth.len() != 1 && !zero {
            match filled_when(cx, c) {
                Some((g, id)) => push(
                    Severity::Low,
                    Some(c),
                    0,
                    Vec::new(),
                    format!("{name}: só é preenchida quando {} é \"{}\" ({} vazia no total).", cx.label(g), cx.col(g).label(id), fmt::share(empty, rows)),
                ),
                None => push(Severity::Low, Some(c), empty as usize, Vec::new(), format!("{name}: {} vazia.", fmt::share(empty, rows))),
            }
        }
        if let Some(r) = &info.remark {
            push(Severity::Low, Some(c), 0, Vec::new(), format!("{name}: {r}"));
        }
        match info.role {
            Role::Measure | Role::Discrete | Role::Year | Role::Geo => numbers(cx, c, &mut push),
            Role::Id | Role::Code(_) => {
                // Repeats matter in keys; a customer's e-mail repeats in an
                // orders file and an IP in an access log.
                let keyish = matches!(info.role, Role::Code(Pattern::Email | Pattern::Cpf | Pattern::Cnpj | Pattern::Uuid));
                let unique = col.distinct() as f64 >= nonnull * 0.995;
                // A key that repeats on most rows refers to something (a user
                // in an event log) rather than names the row.
                let names_rows = col.distinct() as f64 * 2.0 >= nonnull;
                if names_rows && (info.role == Role::Id || keyish && (!has_id || unique)) {
                    let (dup, ex) = repeated_values(cx, c);
                    if dup > 0 {
                        let ex = if ex.is_empty() { String::new() } else { format!(", ex.: {}", examples(&ex, 2)) };
                        let sev = if info.role == Role::Id { Severity::High } else { Severity::Medium };
                        push(sev, Some(c), dup, Vec::new(), format!("{name}: {}{ex}.", fmt::plural(dup, "valor repetido", "valores repetidos")));
                    }
                }
                if let Role::Code(p) = info.role {
                    let ok = col.patterns[p.index()] as f64;
                    let mut bad = (nonnull - ok) as usize;
                    if p == Pattern::Cep {
                        bad = bad.saturating_sub(cep(cx, c, &mut push));
                    }
                    if bad > 0 && ok > 0.0 {
                        let what = match p {
                            Pattern::Cpf => verb(bad, "não é CPF válido (dígito verificador ou formato)", "não são CPFs válidos (dígito verificador ou formato)"),
                            Pattern::Email => verb(bad, "não parece e-mail válido", "não parecem e-mails válidos"),
                            _ => verb(bad, "foge do formato do resto", "fogem do formato do resto"),
                        };
                        let ex = if col.pattern_bad.is_empty() { String::new() } else { format!(" (ex.: {})", examples(&col.pattern_bad.top(2), 2)) };
                        push(Severity::Medium, Some(c), bad, Vec::new(), format!("{name}: {} {what}{ex}.", fmt::plural(bad, "valor", "valores")));
                    }
                    if p == Pattern::Cpf {
                        let formatted = col.dict.iter().filter(|e| e.key.contains('.')).map(|e| e.count).sum::<u32>() as f64;
                        if formatted > 0.0 && formatted < ok {
                            push(Severity::Low, Some(c), 0, Vec::new(), format!("{name}: {} com pontuação e {} sem.", fmt::share(formatted, ok), fmt::share(ok - formatted, ok)));
                        }
                    }
                }
            }
            Role::Category | Role::Bool => spelling(cx, c, &mut push),
            Role::Date => dates(cx, c, &mut push),
            _ => {}
        }
    }
    // Typos far above the rest, already left out of the figures.
    let mut far: Vec<(&usize, &Vec<usize>)> = cx.outliers.iter().collect();
    far.sort_by_key(|f| *f.0);
    for (&c, idx) in far {
        let col = cx.col(c);
        let Some((i, x)) = idx.iter().map(|&i| (i, col.num[i])).max_by(|a, b| a.1.total_cmp(&b.1)) else { continue };
        let med = quantile(&sorted(cx.nums(c).iter().copied()), 0.5);
        let n = idx.len();
        push(
            Severity::High,
            Some(c),
            n,
            idx.iter().take(5).map(|&i| d.rows[i] as usize).collect(),
            format!(
                "{}: {} muito acima do resto (o maior, {} na linha {}, é {}× a mediana). Parece erro de digitação; {} fora das médias e somas.",
                cx.label(c),
                fmt::plural(n, "valor", "valores"),
                cx.value(c, x),
                fmt::line(d.rows[i] as usize),
                fmt::compact((x / med).round()),
                verb(n, "ficou", "ficaram")
            ),
        );
    }
    negatives(cx, &mut push);
    out
}

/// CEPs without the hyphen, or with 7 digits because a spreadsheet took
/// the leading zero. Returns how many cells it explained.
fn cep(cx: &Ctx<'_>, c: usize, push: &mut Push<'_>) -> usize {
    let col = cx.col(c);
    let name = cx.label(c);
    let digits = |e: &&super::read::Entry, n: usize| e.key.len() == n && e.key.bytes().all(|b| b.is_ascii_digit());
    let seven: Vec<&super::read::Entry> = col.dict.iter().filter(|e| digits(e, 7)).collect();
    let eight: u32 = col.dict.iter().filter(|e| digits(e, 8)).map(|e| e.count).sum();
    let hyphen = col.patterns[Pattern::Cep.index()];
    let n7: u32 = seven.iter().map(|e| e.count).sum();
    if n7 > 0 {
        let ex = &seven[0].key;
        push(
            Severity::Medium,
            Some(c),
            n7 as usize,
            Vec::new(),
            format!(
                "{name}: {} com 7 dígitos: o zero à esquerda se perdeu (ex.: \"{ex}\" é \"0{}-{}\").",
                fmt::plural(n7 as usize, "CEP", "CEPs"),
                &ex[..4],
                &ex[4..]
            ),
        );
    }
    if eight > 0 && hyphen > 0 {
        let all = (eight + hyphen) as f64;
        push(Severity::Low, Some(c), 0, Vec::new(), format!("{name}: {} com hífen e {} sem.", fmt::share(hyphen as f64, all), fmt::share(eight as f64, all)));
    }
    (n7 + eight) as usize
}

/// A column filled only for one kind of row ("valor" only when the event is
/// a purchase): the category and value that tell.
fn filled_when(cx: &Ctx<'_>, c: usize) -> Option<(usize, u32)> {
    let filled: Vec<usize> = (0..cx.rows).filter(|&i| cx.col(c).cat[i] != NULL).collect();
    if filled.len() < 10 {
        return None;
    }
    for g in cx.of_role(|r| matches!(r, Role::Category | Role::Bool)) {
        let gc = cx.col(g);
        if g == c || gc.distinct() > 30 || gc.dict.is_empty() {
            continue;
        }
        let mut by: HashMap<u32, usize> = HashMap::new();
        for &i in &filled {
            *by.entry(gc.cat[i]).or_default() += 1;
        }
        let Some((&id, &k)) = by.iter().max_by_key(|e| *e.1) else { continue };
        if id == NULL || id == OTHER {
            continue;
        }
        let of_value = gc.dict[id as usize].count as usize;
        if k * 20 >= filled.len() * 19 && k * 10 >= of_value * 9 {
            return Some((g, id));
        }
    }
    None
}

/// Negative values in columns that are almost all positive. When several
/// columns turn negative on the same rows (quantity and total), it reads as
/// returns, and is said once.
fn negatives(cx: &Ctx<'_>, push: &mut Push<'_>) {
    let mut found: Vec<(usize, Vec<usize>)> = Vec::new();
    for c in cx.of_role(|r| r == Role::Measure) {
        if cx.skipped(c) {
            continue;
        }
        let v = cx.nums(c);
        let n = v.iter().filter(|x| x.is_finite()).count();
        let idx: Vec<usize> = (0..v.len()).filter(|&i| v[i] < 0.0).collect();
        if n >= 20 && !idx.is_empty() && idx.len() * 20 < n {
            found.push((c, idx));
        }
    }
    let mut done = vec![false; found.len()];
    for i in 0..found.len() {
        if done[i] {
            continue;
        }
        let group: Vec<usize> = (i..found.len()).filter(|&j| !done[j] && found[j].1 == found[i].1).collect();
        for &j in &group {
            done[j] = true;
        }
        let (c, idx) = &found[i];
        let at = idx[0];
        let line = fmt::line(cx.data.rows[at] as usize);
        let rows: Vec<usize> = idx.iter().take(5).map(|&k| cx.data.rows[k] as usize).collect();
        if group.len() > 1 {
            let names: Vec<String> = group.iter().map(|&j| cx.label(found[j].0)).collect();
            push(
                Severity::Low,
                Some(*c),
                idx.len(),
                rows,
                format!(
                    "{}: {} com valor negativo em todas essas colunas ao mesmo tempo (ex.: linha {line}). Parecem devoluções ou estornos; entram nas somas como negativos.",
                    join_and(&names),
                    fmt::plural(idx.len(), "linha", "linhas")
                ),
            );
        } else {
            push(
                Severity::Medium,
                Some(*c),
                idx.len(),
                rows,
                format!(
                    "{}: {} numa coluna quase toda positiva (ex.: {} na linha {line}).",
                    cx.label(*c),
                    fmt::plural(idx.len(), "valor negativo", "valores negativos"),
                    cx.value(*c, cx.nums(*c)[at])
                ),
            );
        }
    }
}

fn label_of(col: &Col) -> String {
    if col.name.is_empty() { format!("coluna {}", util::col_name(col.index)) } else { col.name.clone() }
}

type Push<'a> = dyn FnMut(Severity, Option<usize>, usize, Vec<usize>, String) + 'a;

fn numbers(cx: &Ctx<'_>, c: usize, push: &mut Push<'_>) {
    let col = cx.col(c);
    let info = &cx.infos[c];
    let name = cx.label(c);
    let nonnull = col.nonnull() as f64;
    let bad = col.not_num.total() as usize;
    if bad > 0 {
        push(
            Severity::Medium,
            Some(c),
            bad,
            Vec::new(),
            format!(
                "{name}: {} ({}), ex.: {}.",
                fmt::plural(bad, "valor que não é número", "valores que não são número"),
                fmt::share(bad as f64, nonnull),
                examples(&col.not_num.top(3), 3)
            ),
        );
    }
    // A unit on some values only ("120 m²" next to "95"); on all of them it
    // is just how the column is written.
    let with_unit = col.num_unit as usize;
    if with_unit > 0 && (with_unit as f64) < col.num_ok as f64 * 0.95 && (info.unit.is_some() || with_unit as f64 >= nonnull * 0.005) {
        let ex = col.units.top(1).first().map(|u| u.0.clone()).unwrap_or_default();
        push(
            Severity::Low,
            Some(c),
            with_unit,
            Vec::new(),
            format!("{name}: {} com a unidade escrita junto (\"{ex}\") e o resto sem; {} lidos como número.", fmt::plural(with_unit, "valor", "valores"), verb(with_unit, "foi", "foram")),
        );
    }
    let scaled = col.scaled.total() as usize;
    if scaled > 0 {
        let ex = col.scaled.top(1).first().map(|u| u.0.clone()).unwrap_or_default();
        push(
            Severity::Low,
            Some(c),
            scaled,
            Vec::new(),
            format!("{name}: {} como \"{ex}\"; {} lidos como número.", fmt::plural(scaled, "valor escrito", "valores escritos"), verb(scaled, "foi", "foram")),
        );
    }
    if col.evidence.mixed() {
        push(
            Severity::Medium,
            Some(c),
            col.evidence.comma.min(col.evidence.dot) as usize,
            Vec::new(),
            format!("{name}: números em formato brasileiro (1.234,56) e americano (1,234.56) misturados."),
        );
    }
    if info.role != Role::Measure {
        return;
    }
    let v = cx.nums(c);
    let s = sorted(v.iter().copied());
    if s.len() < 20 {
        return;
    }
    let zeros = s.iter().filter(|x| **x == 0.0).count();
    if zeros > 0 && (zeros as f64) < s.len() as f64 * 0.05 && quantile(&s, 0.05) > 0.0 {
        let rows: Vec<usize> = v.iter().enumerate().filter(|(_, x)| **x == 0.0).take(5).map(|(i, _)| cx.data.rows[i] as usize).collect();
        push(
            Severity::Medium,
            Some(c),
            zeros,
            rows.clone(),
            format!("{name}: {} com valor 0, raro nesta coluna (ex.: linha {}).", fmt::plural(zeros, "linha", "linhas"), fmt::line(rows[0])),
        );
    }
}

/// The same value written in several ways: "São Paulo", "SAO PAULO",
/// "sao paulo "; also "Carla" next to "Carla Mendes" and reordered words.
fn spelling(cx: &Ctx<'_>, c: usize, push: &mut Push<'_>) {
    let col = cx.col(c);
    let name = cx.label(c);
    // Broken accents are reported on their own.
    let clean = |e: &super::read::Entry| -> Vec<(String, u32)> { e.variants.iter().filter(|v| !parse::mojibake(&v.0)).cloned().collect() };
    let mut multi: Vec<(&super::read::Entry, Vec<(String, u32)>)> = col.dict.iter().map(|e| (e, clean(e))).filter(|(_, v)| v.len() > 1).collect();
    multi.sort_by_key(|(e, v)| std::cmp::Reverse(e.count - v[0].1));
    if let Some((_, top)) = multi.first() {
        let odd: u32 = multi.iter().map(|(_, v)| v[1..].iter().map(|x| x.1).sum::<u32>()).sum();
        let others: Vec<(String, u32)> = top[1..].to_vec();
        let more = match multi.len() - 1 {
            0 => String::new(),
            1 => " Mais 1 valor tem o mesmo problema.".to_string(),
            k => format!(" Mais {k} valores têm o mesmo problema."),
        };
        push(
            Severity::Medium,
            Some(c),
            odd as usize,
            Vec::new(),
            format!("{name}: \"{}\" aparece escrito de {} jeitos ({}). Nos insights, contam como um só.{more}", top[0].0.trim(), top.len(), examples(&others, 3)),
        );
    }
    if cx.infos[c].role == Role::Bool && cx.infos[c].truth.len() > 2 {
        let words: Vec<String> = col.dict.iter().map(|e| format!("\"{}\"", e.variants[0].0.trim())).collect();
        push(Severity::Low, Some(c), 0, Vec::new(), format!("{name}: sim e não escritos de {} formas ({}).", words.len(), words.join(", ")));
    }
    if cx.infos[c].role != Role::Category || col.dict.len() > 300 {
        return;
    }
    // Same words in another order, or a name and its longer form.
    let sorted_key = |k: &str| {
        let mut w: Vec<&str> = k.split(' ').collect();
        w.sort_unstable();
        w.join(" ")
    };
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut pairs = Vec::new();
    for (i, e) in col.dict.iter().enumerate() {
        let k = sorted_key(&e.key);
        if let Some(&j) = seen.get(&k) {
            pairs.push((j, i));
        } else {
            seen.insert(k, i);
        }
    }
    for (i, e) in col.dict.iter().enumerate() {
        if e.key.contains(' ') || e.key.len() < 3 {
            continue;
        }
        let longer: Vec<usize> = col.dict.iter().enumerate().filter(|(_, o)| o.key.starts_with(&format!("{} ", e.key))).map(|(j, _)| j).collect();
        if longer.len() == 1 {
            pairs.push((longer[0], i));
        }
    }
    if !pairs.is_empty() {
        let shown: Vec<String> = pairs.iter().take(3).map(|&(a, b)| format!("\"{}\" e \"{}\"", col.label(a as u32), col.label(b as u32))).collect();
        let n: u32 = pairs.iter().map(|&(_, b)| col.dict[b].count).sum();
        push(Severity::Low, Some(c), n as usize, Vec::new(), format!("{name}: valores que parecem o mesmo: {}.", shown.join("; ")));
    }
}

fn dates(cx: &Ctx<'_>, c: usize, push: &mut Push<'_>) {
    let col = cx.col(c);
    let name = cx.label(c);
    let bad = col.date_invalid.total() as usize;
    if bad > 0 {
        push(Severity::Medium, Some(c), bad, Vec::new(), format!("{name}: {}, ex.: {}.", fmt::plural(bad, "data impossível", "datas impossíveis"), examples(&col.date_invalid.top(2), 2)));
    }
    let not_date = (col.nonnull() as usize).saturating_sub(col.date_ok as usize + bad);
    if not_date > 0 && cx.infos[c].converted.is_none() {
        push(Severity::Medium, Some(c), not_date, Vec::new(), format!("{name}: {}.", fmt::plural(not_date, "valor que não é data", "valores que não são data")));
    }
    let used: Vec<(usize, u32)> = SHAPES.iter().map(|s| (s.index(), col.shapes[s.index()])).filter(|(_, n)| *n > 0).collect();
    if used.len() > 1 {
        let total: u32 = used.iter().map(|x| x.1).sum();
        let minor = total - used.iter().map(|x| x.1).max().unwrap_or(0);
        if minor * 100 >= total {
            let shapes: Vec<String> = used.iter().map(|(i, n)| format!("{} ({})", SHAPES[*i].example(), fmt::share(*n as f64, total as f64))).collect();
            push(Severity::Low, Some(c), minor as usize, Vec::new(), format!("{name}: datas em {} formatos: {}.", used.len(), shapes.join(", ")));
        }
    }
    if let Some(how) = cx.infos[c].converted {
        push(Severity::Low, Some(c), 0, Vec::new(), format!("{name}: datas guardadas como número ({how}); foram lidas como data."));
    }
    let v = &col.date;
    let future: Vec<usize> = v.iter().enumerate().filter(|(_, x)| **x > cx.today + 1.0).map(|(i, _)| i).collect();
    let n = v.iter().filter(|x| x.is_finite()).count();
    if !planned(cx, c) && !future.is_empty() && future.len() * 5 < n {
        let i = future[0];
        push(
            Severity::Medium,
            Some(c),
            future.len(),
            future.iter().take(5).map(|&i| cx.data.rows[i] as usize).collect(),
            format!("{name}: {} (ex.: {} na linha {}).", fmt::plural(future.len(), "data no futuro", "datas no futuro"), fmt::date(v[i]), fmt::line(cx.data.rows[i] as usize)),
        );
    }
    let old_limit = util::civil_days(1900, 1, 1).unwrap_or(0) as f64;
    let old = v.iter().filter(|x| **x < old_limit).count();
    if old > 0 && cx.infos[c].converted.is_none() {
        push(Severity::Medium, Some(c), old, Vec::new(), format!("{name}: {} antes de 1900.", fmt::plural(old, "data", "datas")));
    }
}

fn notes(cx: &Ctx<'_>, layout: &Layout) -> Vec<String> {
    let mut out = Vec::new();
    let d = cx.data;
    match layout.header {
        None => out.push("Sem linha de cabeçalho: as colunas aparecem pelas letras.".into()),
        Some(h) if h > 0 => {
            let n = layout.preamble.len();
            let at = match layout.sub {
                Some(s) => format!("Cabeçalho nas linhas {} e {}", fmt::line(h), fmt::line(s)),
                None => format!("Cabeçalho na linha {}", fmt::line(h)),
            };
            out.push(format!("{at}; {} acima {} de fora.", fmt::plural(n, "linha de título", "linhas de título"), verb(n, "ficou", "ficaram")));
        }
        Some(_) if layout.sub.is_some() => out.push("Cabeçalho em duas linhas: os nomes das colunas juntam as duas.".into()),
        _ => {}
    }
    if !d.filled_down.is_empty() {
        let names: Vec<String> = d.filled_down.iter().map(|&c| cx.label(c)).collect();
        let (one, many) = (names.len() == 1, join_and(&names));
        out.push(format!(
            "{many} {} só na primeira linha de cada grupo; as linhas de baixo ficaram com o valor de cima.",
            if one { "vem" } else { "vêm" }
        ));
    }
    for r in cx.relations.iter().filter(|r| r.bad.is_empty()) {
        let blank: Vec<String> = r.blank_parts(cx).into_iter().map(|c| cx.label(c)).collect();
        let zero = match blank.len() {
            0 => String::new(),
            1 => format!(" ({} vazio vale zero)", blank[0]),
            _ => format!(" ({} vazios valem zero)", join_and(&blank)),
        };
        out.push(format!("{} = {} em todas as linhas: as contas conferem{zero}.", cx.label(r.a), r.formula(cx)));
    }
    if let Some(t) = &cx.tree {
        let n = t.parents.len();
        out.push(format!(
            "{} tem {} níveis (como 1 › 1.1 › 1.1.01): {} de cima {} a soma das de baixo e {} fora das contas.",
            label_of(cx.col(t.code)),
            t.levels,
            fmt::plural(n, "linha", "linhas"),
            verb(n, "é", "são"),
            verb(n, "ficou", "ficaram")
        ));
    }
    if !layout.footer.is_empty() {
        let n = layout.footer.len();
        out.push(format!(
            "{} de total ou observação no fim {} de fora (a partir da linha {}).",
            fmt::plural(n, "linha", "linhas"),
            verb(n, "ficou", "ficaram"),
            fmt::line(layout.footer[0])
        ));
    }
    if d.blank > 0 {
        out.push(format!("{} no meio dos dados {}.", fmt::plural(d.blank, "linha em branco", "linhas em branco"), verb(d.blank, "foi pulada", "foram puladas")));
    }
    if d.sampled {
        out.push(format!("Arquivo grande: insights de uma amostra de {} das {} linhas.", fmt::count(d.rows.len()), fmt::count(d.span)));
    }
    // Exports from systems carry dozens of unused fields: one line for them.
    let empty: Vec<usize> = (0..cx.infos.len()).filter(|&c| cx.infos[c].role == Role::Empty && !cx.extra.contains(&c)).collect();
    let constant: Vec<usize> = (0..cx.infos.len()).filter(|&c| cx.infos[c].role == Role::Constant && !cx.extra.contains(&c)).collect();
    let listed = |cols: &[usize]| {
        let names: Vec<String> = cols.iter().take(4).map(|&c| label_of(cx.col(c))).collect();
        if cols.len() > 4 { format!("{} e mais {}", names.join(", "), cols.len() - 4) } else { join_and(&names) }
    };
    if empty.len() > 3 {
        out.push(format!("{} colunas não têm nenhum valor: {}.", empty.len(), listed(&empty)));
    }
    if constant.len() > 3 {
        out.push(format!("{} colunas têm o mesmo valor em todas as linhas: {}.", constant.len(), listed(&constant)));
    }
    for (c, i) in cx.infos.iter().enumerate() {
        let col = cx.col(c);
        if cx.extra.contains(&c) {
            continue;
        }
        match i.role {
            Role::Constant if constant.len() > 3 => {}
            Role::Empty if empty.len() > 3 => {}
            Role::Constant => out.push(format!("{} é sempre \"{}\".", label_of(col), col.label(0))),
            // ";" at the end of every line makes a last column with no name.
            Role::Empty if c + 1 == cx.infos.len() && col.name == util::col_name(c) => {
                out.push(format!("As linhas terminam com um separador a mais: a última coluna ({}) não tem nome nem valores.", col.name))
            }
            Role::Empty => out.push(format!("{} não tem nenhum valor.", label_of(col))),
            _ => {
                if i.role.groups()
                    && let Some((lo, hi)) = balanced(cx, c)
                {
                    let each = if lo == hi {
                        fmt::plural(hi as usize, "linha", "linhas")
                    } else if hi as f64 <= lo as f64 * 1.02 {
                        format!("cerca de {} linhas", fmt::count(hi as usize))
                    } else {
                        format!("{} a {} linhas", fmt::count(lo as usize), fmt::count(hi as usize))
                    };
                    out.push(format!("{}: {} valores, cada um com {each}.", label_of(col), fmt::count(col.distinct())));
                }
            }
        }
    }
    out
}
