//! Quick insights: the obvious summaries of a table, worked out with no
//! setup. Every column gets a role (measure, category, date, identifier…)
//! from its values and its name; fixed rules then pair them up (a measure by
//! a category, a measure over time, price per m²…) and list the problems met
//! on the way (spelling variants, "N/A", total rows, typos with extra zeros).
//!
//! Real exports are messy, so reading is lenient: the header may sit below a
//! title, totals and notes may trail the data, numbers come as `1.234,56`,
//! `1,234.56`, `R$ 10`, `(12,00)` or `75,69-`, and "N/A" means empty.
//!
//! [`analyze`] is pure: give it a table, get a [`Report`] the UI can draw
//! and [`render_text`] can print (`grid --insights file.csv`).

mod build;
mod fmt;
mod parse;
mod read;
mod roles;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::time::{Duration, Instant};

pub use roles::Role;

use crate::data::Table;

#[derive(Clone)]
pub struct Options {
    /// Rows read at most; bigger tables are sampled in spread-out blocks.
    pub max_rows: usize,
    /// Today as a day count (for future dates and ages); None for the clock.
    pub today: Option<f64>,
    /// The header row as the person says it is (`Some(None)`: there is
    /// none), instead of the guess.
    pub header: Option<Option<usize>>,
    /// Set from another thread to stop reading; the report is then partial.
    pub cancel: Option<Arc<AtomicBool>>,
    /// Rows read so far, for a progress bar.
    pub progress: Option<Arc<AtomicUsize>>,
}

impl Default for Options {
    fn default() -> Self {
        Self { max_rows: 300_000, today: None, header: None, cancel: None, progress: None }
    }
}

/// A condition for the grid: the column, as the table numbers it, and the
/// expression (see `query`) that keeps the rows meant.
pub type GridFilter = (usize, String);

pub struct Report {
    /// Data rows (without header, titles, totals, blank lines).
    pub rows: usize,
    pub cols: usize,
    /// Row holding the column names, if any.
    pub header: Option<usize>,
    /// Whether `header` was given (see [`Options::header`]) rather than guessed.
    pub header_given: bool,
    /// Rows actually read, when the table was sampled.
    pub sampled: Option<usize>,
    pub columns: Vec<Column>,
    pub insights: Vec<Insight>,
    pub issues: Vec<Issue>,
    /// How the file was read: header below a title, totals left out…
    pub notes: Vec<String>,
    /// Four or five figures for a strip above the grid.
    pub strip: Vec<Tile>,
    /// The big numbers on top of the summary page.
    pub tiles: Vec<Tile>,
    /// Sentences worth reading first, each with a filter when one fits.
    pub findings: Vec<Finding>,
    /// Why there is little to say, when so: nothing then opens by itself.
    pub little: Option<String>,
    /// The main measure's median, to compare a filtered view with the file.
    pub main: Option<Main>,
    pub elapsed: Duration,
}

pub struct Column {
    pub index: usize,
    pub name: String,
    pub role: Role,
    /// The role in words, more precise when the values tell: "duração",
    /// "dinheiro", "percentual".
    pub kind: &'static str,
    pub filled: usize,
    pub empty: usize,
    pub distinct: usize,
    /// Made from column `index` ("Tipo (Descrição)"), not in the file.
    pub derived: bool,
    pub profile: Profile,
}

/// What a column holds, in a few lines and a small chart.
#[derive(Default)]
pub struct Profile {
    /// "100% preenchida · 20 distintos".
    pub line: String,
    /// Mediana and média, or the period: "mediana 665 mil · média 884 mil".
    pub figures: String,
    /// The most common values and the rest, for text and categories.
    pub top: Vec<Bar>,
    /// Histogram, rows per period or per value, or yes against no.
    pub spark: Vec<f64>,
    /// What the ends of `spark` stand for ("0" and "9", "dez/25" and "nov/26").
    pub ends: Option<(String, String)>,
    /// One more fact: "pico em out/26", "mais comum: 2", "214 repetidos".
    pub note: String,
}

/// A headline figure: "preco · mediana" over "R$ 665 mil".
pub struct Tile {
    pub label: String,
    pub value: String,
    /// Smaller, after the value: "38%".
    pub aside: String,
    /// A line under it: "média R$ 884 mil, 33% acima".
    pub detail: String,
    pub tone: Tone,
    pub action: TileAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Number,
    Date,
    Bad,
    Good,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TileAction {
    None,
    Filter(GridFilter),
    /// The column, as the report numbers it.
    Column(usize),
    /// The list of problems.
    Quality,
}

pub struct Finding {
    pub text: String,
    pub filter: Option<GridFilter>,
}

pub struct Main {
    /// Table column.
    pub col: usize,
    pub name: String,
    pub median: f64,
    /// The median written out ("R$ 665 mil").
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsightKind {
    /// Summary of one measure.
    Measure,
    /// Rows per value of a grouping column.
    Count,
    /// A measure split by a grouping column.
    Compare,
    /// One measure divided by another, row by row.
    Ratio,
    /// Over time.
    Trend,
    /// Spread over hours, values…
    Distribution,
    /// Time from one date to another.
    Duration,
    /// Money in and out.
    Flow,
    /// Share of yes.
    Share,
    /// A known score (NPS).
    Score,
}

pub struct Insight {
    pub kind: InsightKind,
    pub title: String,
    /// Columns it is about.
    pub cols: Vec<usize>,
    /// Headline numbers.
    pub stats: Vec<Stat>,
    /// Breakdown by group; each bar can carry a filter for the grid.
    pub bars: Vec<Bar>,
    /// Points over time, or a histogram.
    pub series: Vec<Point>,
    pub note: Option<String>,
}

pub struct Stat {
    pub label: String,
    pub value: String,
}

pub struct Bar {
    pub label: String,
    pub value: f64,
    pub text: String,
    /// The filter that keeps this group's rows.
    pub filter: Option<GridFilter>,
}

pub struct Point {
    pub label: String,
    pub value: f64,
    /// The filter that keeps this period's rows.
    pub filter: Option<GridFilter>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Numbers come out wrong if ignored: duplicates, typos, codes as values.
    High,
    Medium,
    Low,
}

pub struct Issue {
    pub severity: Severity,
    /// The column, as the report numbers it.
    pub col: Option<usize>,
    pub text: String,
    /// Rows affected (0 when it is about the column itself).
    pub count: usize,
    /// Some of the rows, as the table numbers them, to jump to.
    pub rows: Vec<usize>,
}

pub fn analyze(table: &dyn Table, opts: &Options) -> Report {
    let started = Instant::now();
    let mut layout = read::layout(table);
    if let Some(h) = opts.header {
        read::set_header(table, &mut layout, h);
    }
    let mut data = read::read(table, &layout, opts.max_rows, opts.cancel.as_deref(), opts.progress.as_deref());
    let table_cols = data.cols.len();
    read::derive(table, &mut data);
    let rows = data.rows.len();
    let mut infos: Vec<roles::Info> = data.cols.iter_mut().map(|c| roles::assign(c, rows)).collect();
    roles::currency_from_table(&data.cols, &mut infos);
    let today = opts.today.unwrap_or_else(fmt::today);
    let read_rows = data.rows.len();
    let total = if data.sampled {
        data.span.saturating_sub(data.blank + data.totals.len() + data.repeated_headers.len())
    } else {
        read_rows
    };
    let built = build::build(&data, &infos, &layout, today, total);
    let mut profiles = built.profiles.into_iter();
    let columns = data
        .cols
        .iter()
        .zip(&infos)
        .map(|(c, i)| Column {
            index: c.index,
            name: c.name.clone(),
            role: i.role,
            kind: i.kind(),
            filled: c.nonnull() as usize,
            empty: c.nulls as usize,
            distinct: c.distinct(),
            derived: c.from.is_some(),
            profile: profiles.next().unwrap_or_default(),
        })
        .collect();
    Report {
        rows: total,
        cols: table_cols,
        header: layout.header,
        header_given: opts.header.is_some(),
        sampled: data.sampled.then_some(read_rows),
        columns,
        insights: built.insights,
        issues: built.issues,
        notes: built.notes,
        strip: built.strip,
        tiles: built.tiles,
        findings: built.findings,
        little: built.little,
        main: built.main,
        elapsed: started.elapsed(),
    }
}

/// The report as plain text, for the terminal.
pub fn render_text(r: &Report) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    let _ = writeln!(
        s,
        "{} linhas × {} colunas · {} ms",
        fmt::count(r.rows),
        r.cols,
        r.elapsed.as_millis()
    );
    for n in &r.notes {
        let _ = writeln!(s, "  · {n}");
    }
    if let Some(l) = &r.little {
        let _ = writeln!(s, "  · {l}");
    }
    let _ = writeln!(s, "\nFAIXA");
    for t in &r.strip {
        let aside = if t.aside.is_empty() { String::new() } else { format!(" {}", t.aside) };
        let detail = if t.detail.is_empty() { String::new() } else { format!("  ({})", t.detail) };
        let _ = writeln!(s, "  ▪ {}: {}{aside}{detail}", t.label, t.value);
    }
    let _ = writeln!(s, "\nCOLUNAS");
    for c in &r.columns {
        let _ = writeln!(
            s,
            "  {:<3}{:<28} {:<14} {:>8} preenchidas  {:>8} distintos",
            if c.derived { "↳".to_string() } else { crate::util::col_name(c.index) },
            c.name.chars().take(28).collect::<String>(),
            c.kind,
            fmt::count(c.filled),
            fmt::count(c.distinct)
        );
    }
    let _ = writeln!(s, "\nINSIGHTS");
    for i in &r.insights {
        let _ = writeln!(s, "  ▸ {}", i.title);
        if !i.stats.is_empty() {
            let line: Vec<String> = i.stats.iter().map(|st| format!("{} {}", st.label, st.value)).collect();
            let _ = writeln!(s, "      {}", line.join(" · "));
        }
        let max = i.bars.iter().map(|b| b.value.abs()).fold(0.0, f64::max);
        let lw = i.bars.iter().map(|b| b.label.chars().count()).max().unwrap_or(0).clamp(24, 32);
        for b in &i.bars {
            let w = if max > 0.0 { (b.value.abs() / max * 24.0).round() as usize } else { 0 };
            let _ = writeln!(s, "      {:<lw$} {:<24} {}", b.label.chars().take(lw).collect::<String>(), "█".repeat(w), b.text);
        }
        if !i.series.is_empty() {
            let values: Vec<f64> = i.series.iter().map(|p| p.value).collect();
            let first = &i.series[0].label;
            let last = &i.series[i.series.len() - 1].label;
            let _ = writeln!(s, "      {}  {first} → {last}", fmt::spark(&values));
        }
        if let Some(n) = &i.note {
            let _ = writeln!(s, "      {n}");
        }
    }
    if !r.issues.is_empty() {
        let _ = writeln!(s, "\nQUALIDADE");
        for i in &r.issues {
            let mark = match i.severity {
                Severity::High => "!!",
                Severity::Medium => " !",
                Severity::Low => " ·",
            };
            let _ = writeln!(s, "  {mark} {}", i.text);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::csv::CsvTable;

    fn report(text: &str, delim: u8) -> Report {
        let t = CsvTable::from_text(text.to_string(), delim, "UTF-8");
        analyze(&t, &Options { max_rows: usize::MAX, today: crate::util::civil_days(2026, 12, 5).map(|d| d as f64), ..Options::default() })
    }

    fn role(r: &Report, name: &str) -> Role {
        r.columns.iter().find(|c| c.name == name).map(|c| c.role).unwrap_or(Role::Empty)
    }

    fn csv(header: &str, rows: impl Iterator<Item = String>) -> String {
        let mut s = format!("{header}\n");
        for r in rows {
            s.push_str(&r);
            s.push('\n');
        }
        s
    }

    #[test]
    fn gives_columns_roles() {
        let cities = ["São Paulo", "Campinas", "Santos", "SAO PAULO"];
        let text = csv(
            "id;cidade;preco;quartos;data;financia;ano;email",
            (0..200).map(|i| {
                format!(
                    "{};{};R$ {}.{:03},00;{};{:02}/{:02}/2026;{};{};p{i}@x.com",
                    1000 + i,
                    cities[i % 4],
                    200 + i * 7 % 900,
                    i * 37 % 1000,
                    i % 4 + 1,
                    i % 28 + 1,
                    i % 12 + 1,
                    if i % 3 == 0 { "Não" } else { "Sim" },
                    2020 + i % 5
                )
            }),
        );
        let r = report(&text, b';');
        assert_eq!(role(&r, "id"), Role::Id);
        assert_eq!(role(&r, "cidade"), Role::Category);
        assert_eq!(role(&r, "preco"), Role::Measure);
        assert_eq!(role(&r, "quartos"), Role::Discrete);
        assert_eq!(role(&r, "data"), Role::Date);
        assert_eq!(role(&r, "financia"), Role::Bool);
        assert_eq!(role(&r, "ano"), Role::Year);
        assert_eq!(role(&r, "email"), Role::Code(parse::Pattern::Email));
        // São Paulo and SAO PAULO are one city, and the variant is flagged.
        let by_city = r.insights.iter().find(|i| i.kind == InsightKind::Count && i.cols == [1]).expect("count by city");
        assert_eq!(by_city.bars[0].label, "São Paulo");
        assert_eq!(by_city.bars[0].value, 100.0);
        assert!(r.issues.iter().any(|i| i.text.contains("escrito de 2 jeitos")));
    }

    #[test]
    fn leaves_sentinels_and_typos_out() {
        let text = csv(
            "sensor;temperatura",
            (0..300).map(|i| format!("S{};{}", i % 3, if i % 50 == 0 { "-999".to_string() } else { format!("{},5", 20 + i % 7) })),
        );
        let r = report(&text, b';');
        assert!(r.issues.iter().any(|i| i.severity == Severity::High && i.text.contains("-999")));
        let card = r.insights.iter().find(|i| i.kind == InsightKind::Measure).expect("measure");
        assert!(card.stats[1].value.starts_with("23"), "mean without -999: {}", card.stats[1].value);
    }

    #[test]
    fn signed_amounts_become_in_and_out() {
        let text = csv("data;historico;valor", (0..60).map(|i| format!("{:02}/01/2026;X;{}", i % 28 + 1, if i % 3 == 0 { "100,00-" } else { "(10,00)" })));
        let r = report(&text, b';');
        assert!(r.insights.iter().all(|i| i.kind != InsightKind::Flow), "all negative: no flow");
        let text = csv("data;historico;valor", (0..60).map(|i| format!("{:02}/01/2026;X;{}", i % 28 + 1, if i % 3 == 0 { "100,00" } else { "(10,00)" })));
        let r = report(&text, b';');
        let f = r.insights.iter().find(|i| i.kind == InsightKind::Flow).expect("flow");
        assert_eq!(f.stats[0].value, "2.000 (20)");
        assert_eq!(f.stats[1].value, "-400 (40)");
    }

    fn card<'a>(r: &'a Report, title: &str) -> &'a Insight {
        r.insights.iter().find(|i| i.title == title).unwrap_or_else(|| {
            let titles: Vec<&str> = r.insights.iter().map(|i| i.title.as_str()).collect();
            panic!("no card {title:?} in {titles:?}")
        })
    }

    #[test]
    fn joins_a_header_on_two_rows_and_compares_the_periods() {
        let text = csv(
            "Loja;Receita;;Custo;\n;2025;2026;2025;2026",
            (0..20).map(|i| format!("Loja {i:02};{};{};{};{}", 100 + i, if i < 15 { 120 + i } else { 90 }, 50 + i, 60 + i)),
        );
        let r = report(&text, b';');
        let names: Vec<&str> = r.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Loja", "Receita 2025", "Receita 2026", "Custo 2025", "Custo 2026"]);
        assert_eq!(r.rows, 20);
        let c = card(&r, "Receita: 2026 contra 2025");
        assert_eq!(c.stats[2].value, "+8%");
        assert_eq!(c.note.as_deref(), Some("Subiu em 15 de 20 linhas."));
    }

    #[test]
    fn counts_each_option_of_a_pick_all_question() {
        let opts = ["WhatsApp", "WhatsApp, Instagram", "Instagram, YouTube", "WhatsApp, YouTube, TikTok", "TikTok", "WhatsApp, TikTok", "YouTube"];
        let text = csv("idade,Quais redes você usa?", (0..140).map(|i| format!("{},\"{}\"", 20 + i % 40, opts[i % 7])));
        let r = report(&text, b',');
        assert_eq!(role(&r, "Quais redes você usa?"), Role::Choices);
        let c = card(&r, "Quais redes você usa?");
        assert_eq!(c.bars[0].label, "WhatsApp");
        assert_eq!(c.bars[0].text, "80 · 57%");
        assert_eq!(c.bars.len(), 4);
    }

    #[test]
    fn keeps_indicators_of_a_long_table_apart() {
        let text = csv(
            "mes;unidade;indicador;valor",
            (0..120).map(|i| {
                let (ind, v) = [("Receita", 450_000 + i * 100), ("Clientes", 1_000 + i), ("NPS", 50 + i % 10)][i % 3];
                format!("{:02}/2026;U{};{ind};{v}", i / 12 % 10 + 1, i % 4)
            }),
        );
        let r = report(&text, b';');
        assert_eq!(role(&r, "mes"), Role::Date);
        assert!(r.insights.iter().all(|i| i.kind != InsightKind::Measure), "no summary of all values together");
        assert_eq!(card(&r, "Valor por indicador").bars.len(), 3);
        card(&r, "Receita por mês (soma)");
        card(&r, "NPS por mês (média)");
    }

    #[test]
    fn leaves_upper_levels_of_accounts_out_of_the_sums() {
        let text = "Conta;Descrição;Saldo atual\n1;ATIVO;(350,30)\n1.1;Circulante;(300,10)\n1.1.01;Caixa;(120,05)\n1.1.02;Bancos;(180,05)\n1.2;Imobilizado;(50,20)\n1.2.01;Máquinas;(20,15)\n1.2.02;Veículos;(30,05)\n2;PASSIVO;975,40\n2.1;Fornecedores;900,30\n2.1.01;Fornecedor A;400,10\n2.1.02;Fornecedor B;500,20\n2.2;Empréstimos;75,10\n2.2.01;Banco X;-\n2.2.02;Banco Y;75,10\n";
        let r = report(text, b';');
        assert!(r.notes.iter().any(|n| n.contains("3 níveis") && n.contains("6 linhas")), "{:?}", r.notes);
        let top = card(&r, "Saldo atual no primeiro nível");
        assert_eq!(top.bars.iter().map(|b| b.value).collect::<Vec<_>>(), [-350.3, 975.4]);
        let leaves = card(&r, "Maiores contas do último nível (saldo atual)");
        assert_eq!(leaves.bars[0].label, "2.1.02 Fornecedor B");
        assert!(r.issues.iter().any(|i| i.text.contains("lida como zero")), "the dash is a zero");
    }

    #[test]
    fn reads_shares_written_two_ways() {
        let text = csv("produto;desconto", (0..100).map(|i| format!("P{};{}", i % 5, if i % 3 == 0 { "0,1".to_string() } else { format!("{}%", 5 * (i % 4)) })));
        let r = report(&text, b';');
        let c = card(&r, "Desconto");
        assert!(c.stats.iter().any(|s| s.label == "Mediana" && s.value == "10%"), "{:?}", c.stats.iter().map(|s| &s.value).collect::<Vec<_>>());
        assert!(r.issues.iter().any(|i| i.text.contains("como fração")));
    }

    #[test]
    fn orders_ranges_as_ranges() {
        let ages = ["60 ou mais", "25 a 34", "18 a 24", "35 a 44", "25 a 34"];
        let text = csv("Faixa etária;nota", (0..100).map(|i| format!("{};{}", ages[i % 5], i % 10)));
        let r = report(&text, b';');
        let c = card(&r, "Por faixa etária");
        let labels: Vec<&str> = c.bars.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(labels, ["18 a 24", "25 a 34", "35 a 44", "60 ou mais"]);
    }

    #[test]
    fn reads_durations_and_leaves_typos_out() {
        let text = csv(
            "id;duracao;preco",
            (0..200).map(|i| format!("{i};{};{}", if i % 10 == 0 { format!("{}:{:02}", 3 + i % 5, i % 60) } else { format!("00:0{}:{:02}", 3 + i % 5, i % 60) }, if i == 7 { 450_000_000 } else { 400_000 + i * 1000 })),
        );
        let r = report(&text, b';');
        assert_eq!(r.columns[1].kind, "duração");
        assert!(card(&r, "Duração").stats[0].value.ends_with(" s"), "minutes and seconds");
        assert!(r.issues.iter().any(|i| i.severity == Severity::High && i.text.contains("muito acima")));
    }

    #[test]
    fn checks_totals_against_their_parts() {
        let text = csv(
            "produto;qtd;preco;total",
            (0..100).map(|i| {
                let (q, p) = (i % 4 + 1, 10.5 + (i % 7) as f64);
                let total = if i == 30 || i == 60 { q as f64 * p + 1.0 } else { q as f64 * p };
                format!("P{};{q};{};{}", i % 5, p.to_string().replace('.', ","), total.to_string().replace('.', ","))
            }),
        );
        let r = report(&text, b';');
        let issue = r.issues.iter().find(|i| i.text.starts_with("total = qtd × preco")).expect("relation");
        assert_eq!(issue.count, 2);
        assert!(issue.text.contains("em 98% das linhas, mas não em 2 linhas (ex.: linha 32)"), "{}", issue.text);

        let mut saldo = 1000.0;
        let text = csv(
            "data;valor;saldo",
            (0..40).map(|i| {
                let v = if i % 3 == 0 { -25.5 } else { 40.25 };
                saldo += v;
                format!("{:02}/03/2026;{};{}", i % 28 + 1, v.to_string().replace('.', ","), saldo.to_string().replace('.', ","))
            }),
        );
        let r = report(&text, b';');
        assert!(r.notes.iter().any(|n| n.contains("saldo da linha anterior + valor") && n.contains("conferem")), "{:?}", r.notes);
    }

    #[test]
    fn checks_a_total_made_of_several_signed_parts() {
        // Invoice: products − discount + shipping + tax; payroll-like blanks.
        let text = csv(
            "nota;produtos;desconto;frete;ipi;total",
            (0..60).map(|i| {
                let p = 100.0 + (i * 37 % 400) as f64 + 0.25;
                let d = if i % 4 == 0 { 10.0 } else { 0.0 };
                let f = [0.0, 15.0, 30.0][i % 3];
                let ipi = if i % 5 == 0 { String::new() } else { format!("{:.2}", p * 0.05) };
                let t = p - d + f + if ipi.is_empty() { 0.0 } else { p * 0.05 };
                format!("{};{p:.2};{d:.2};{f:.2};{ipi};{t:.2}", 1000 + i).replace('.', ",")
            }),
        );
        let r = report(&text, b';');
        let notes: Vec<&String> = r.notes.iter().filter(|n| n.contains("conferem")).collect();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].starts_with("total = produtos + frete + ipi − desconto em todas as linhas"), "{}", notes[0]);
        assert!(notes[0].contains("(ipi vazio vale zero)"), "{}", notes[0]);
        assert!(!r.issues.iter().any(|i| i.text.starts_with("ipi:")), "blank means zero here");
    }

    #[test]
    fn takes_the_kind_from_the_start_of_a_description() {
        let kinds = ["Compra no débito", "Transferência enviada pelo Pix", "Transferência recebida pelo Pix", "Pagamento de boleto efetuado"];
        let text = csv(
            "data;valor;descricao",
            (0..80).map(|i| {
                let k = kinds[i % 4];
                let v = if k.contains("recebida") { 300.0 } else { -(10.0 + (i % 13) as f64) };
                let desc = if i % 10 == 9 { "Resgate RDB".to_string() } else { format!("{k} - LOJA {}", i % 23) };
                format!("{:02}/03/2026;{};{desc}", i % 28 + 1, v.to_string().replace('.', ","))
            }),
        );
        let r = report(&text, b';');
        let d = r.columns.iter().find(|c| c.derived).expect("derived column");
        assert_eq!((d.name.as_str(), d.distinct, d.index), ("Tipo (descricao)", 5, 2));
        let by = card(&r, "Por tipo (descricao)");
        assert_eq!(by.bars[0].label, "Compra no débito");
        assert!(card(&r, "Valor por tipo (descricao) (soma)").bars.iter().any(|b| b.label == "Resgate RDB"));
    }

    #[test]
    fn fills_down_the_groups_of_a_pivot_export() {
        let mut lines = vec!["Vendas por região".to_string(), String::new(), "regiao;vendedor;mes;pedidos;faturamento".to_string()];
        let mut grand = 0.0;
        for (r, reg) in ["Sudeste", "Sul", "Nordeste"].iter().enumerate() {
            let mut sub = 0.0;
            for v in 0..3 {
                for m in 1..=4 {
                    let f = 1000.0 + (r * 300 + v * 50 + m * 7) as f64 + 0.5;
                    sub += f;
                    let reg = if v == 0 && m == 1 { *reg } else { "" };
                    let seller = if m == 1 { format!("Vendedor {r}{v}") } else { String::new() };
                    lines.push(format!("{reg};{seller};{m:02}/2026;{};{}", 10 + m, f.to_string().replace('.', ",")));
                }
            }
            lines.push(format!("Total {reg};;;;{}", sub.to_string().replace('.', ",")));
            grand += sub;
        }
        lines.push(format!("Total geral;;;;{}", grand.to_string().replace('.', ",")));
        let r = report(&lines.join("\n"), b';');
        assert_eq!(r.rows, 36);
        assert_eq!(role(&r, "regiao"), Role::Category);
        assert!(r.notes.iter().any(|n| n.ends_with("vêm só na primeira linha de cada grupo; as linhas de baixo ficaram com o valor de cima.")), "{:?}", r.notes);
        let by = card(&r, "Faturamento por região (soma)");
        assert_eq!(by.bars.len(), 3);
        assert!(by.bars.iter().all(|b| b.filter.is_none()), "the table has the region on the first row only");
        assert!(!r.issues.iter().any(|i| i.text.contains("vazia")), "{:?}", r.issues.iter().map(|i| &i.text).collect::<Vec<_>>());
    }

    #[test]
    fn filters_a_kind_by_the_start_of_the_text() {
        let kinds = ["Compra no débito", "Pix enviado", "Pix recebido"];
        let text = csv("data;valor;descricao", (0..60).map(|i| format!("{:02}/03/2026;{};{} - LOJA {}", i % 28 + 1, i + 1, kinds[i % 3], i % 17)));
        let r = report(&text, b';');
        let bar = card(&r, "Valor por tipo (descricao) (soma)").bars.iter().find(|b| b.label == "Compra no débito").expect("bar");
        let (col, expr) = bar.filter.clone().expect("filter");
        assert_eq!(col, 2, "on the description itself");
        let f = crate::query::Filter::new(col, &expr, true).expect("parses").expect("not blank");
        let cell = |t: &'static str| crate::data::Cell { text: t.into(), kind: crate::data::Kind::Text };
        let mut buf = String::new();
        assert!(f.matches(&cell("Compra no débito - PADARIA"), true, &mut buf));
        assert!(f.matches(&cell("COMPRA NO DÉBITO - X"), true, &mut buf));
        assert!(!f.matches(&cell("Pix enviado - Compra no débito - X"), true, &mut buf));
        assert!(!f.matches(&cell("Compra no débito parcelada - X"), true, &mut buf));
    }

    #[test]
    fn counts_monthly_figures_by_month() {
        // A payroll: the same people every month, written "09/2026".
        let text = csv(
            "matricula;competencia;total",
            (0..90).map(|i| format!("{:03};{:02}/2026;{}", i % 30, 9 + i / 30, 3000 + i % 30 * 100)),
        );
        let r = report(&text, b';');
        let t = card(&r, "Total por mês (soma)");
        assert_eq!(t.bars.len(), 3);
        assert_eq!(t.bars[0].text, "133.500");
        assert!(t.note.as_deref().unwrap_or("").starts_with("Quase igual em todos os meses"), "{:?}", t.note);
    }

    #[test]
    fn spots_a_hole_in_readings() {
        // Every 5 minutes for 6 days, but nothing on the third.
        let text = csv(
            "timestamp;temperatura",
            (0..6 * 288).filter(|i| !(576..864).contains(i)).map(|i| {
                let (d, m) = (i / 288, i % 288 * 5);
                format!("2026-10-{:02} {:02}:{:02}:00;{},{}", d + 1, m / 60, m % 60, 20 + i % 5, i % 10)
            }),
        );
        let r = report(&text, b';');
        let t = r.insights.iter().find(|i| i.kind == InsightKind::Trend).expect("trend");
        let note = t.note.as_deref().unwrap_or("");
        assert!(note.contains("Sem registros de 02/10 23h55 a 04/10 00h00"), "{note}");
        assert!(note.contains("têm 288 linhas"), "{note}");
    }

    #[test]
    fn puts_the_items_of_a_grid_question_side_by_side() {
        let text = csv(
            "Avalie [Atendimento],Avalie [Preço],Avalie [Entrega]",
            (0..60).map(|i| format!("{},{},{}", 4 + i % 2, 1 + i % 3, 2 + i % 4)),
        );
        let r = report(&text, b',');
        let c = card(&r, "Avalie (média de 1 a 5)");
        let labels: Vec<&str> = c.bars.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(labels, ["Atendimento", "Entrega", "Preço"]);
        assert_eq!(r.insights.iter().filter(|i| i.kind == InsightKind::Score).count(), 1, "one card for the grid");
    }

    #[test]
    fn tells_a_column_filled_only_for_one_kind_of_row() {
        let text = csv("evento;valor_centavos", (0..300).map(|i| if i % 10 == 0 { format!("purchase;{}", 1000 + i) } else { "view;".to_string() }));
        let r = report(&text, b';');
        assert!(r.issues.iter().any(|i| i.text.contains("só é preenchida quando evento é \"purchase\"")), "{:?}", r.issues.iter().map(|i| &i.text).collect::<Vec<_>>());
    }

    fn texts(r: &Report) -> Vec<&str> {
        r.issues.iter().map(|i| i.text.as_str()).collect()
    }

    #[test]
    fn flags_codes_excel_wrote_in_scientific_notation() {
        let text = csv(
            "produto;ean;preco",
            (0..80).map(|i| {
                let ean = if i % 8 == 0 { "7,89123E+12".to_string() } else { format!("78912345{:05}", i) };
                format!("Item {i};{ean};{},90", 10 + i % 40)
            }),
        );
        let r = report(&text, b';');
        let issue = r.issues.iter().find(|i| i.text.contains("notação científica")).unwrap_or_else(|| panic!("{:?}", texts(&r)));
        assert_eq!(issue.severity, Severity::High);
        assert_eq!(issue.count, 10);
        assert_eq!(issue.col.map(|c| r.columns[c].name.as_str()), Some("ean"));
    }

    #[test]
    fn points_cancelled_rows_at_the_table() {
        // A title above the header: rows of the table are not rows of data.
        let status = ["Pago", "Pago", "Enviado", "Pago", "Cancelado", "Pago", "Enviado", "Pago", "Pago", "Pago"];
        let mut text = String::from("Relatório de pedidos;;\n;;\npedido;status;valor\n");
        for i in 0..120 {
            text.push_str(&format!("{};{};{},00\n", 5000 + i, status[i % 10], 100 + i * 3));
        }
        let t = CsvTable::from_text(text, b';', "UTF-8");
        let r = analyze(&t, &Options { max_rows: usize::MAX, ..Options::default() });
        assert_eq!(r.header, Some(2));
        let issue = r.issues.iter().find(|i| i.text.contains("Cancelado")).unwrap_or_else(|| panic!("{:?}", texts(&r)));
        assert_eq!(issue.count, 12);
        assert!(issue.text.contains("Juntas, somam"), "{}", issue.text);
        assert!(!issue.rows.is_empty());
        for &row in &issue.rows {
            assert_eq!(t.cell(row, 1).text, "Cancelado", "row {row}");
        }
    }

    #[test]
    fn filters_the_rows_of_a_month() {
        let text = csv(
            "data;cliente;valor",
            (0..240).map(|i| format!("{:02}/{:02}/2026;C{};{},00", i % 28 + 1, i / 40 + 1, i % 13, 50 + i % 70)),
        );
        let r = report(&text, b';');
        let trend = r.insights.iter().find(|i| i.kind == InsightKind::Trend && !i.series.is_empty()).expect("trend");
        let (col, expr) = trend.series[1].filter.clone().expect("a filter per month");
        assert_eq!(col, 0);
        let f = crate::query::Filter::new(col, &expr, true).expect("parses").expect("not blank");
        let cell = |t: &'static str| crate::data::Cell { text: t.into(), kind: crate::data::Kind::Date };
        let mut buf = String::new();
        assert!(f.matches(&cell("01/02/2026"), true, &mut buf), "{expr}");
        assert!(f.matches(&cell("28/02/2026"), true, &mut buf), "{expr}");
        assert!(!f.matches(&cell("31/01/2026"), true, &mut buf), "{expr}");
        assert!(!f.matches(&cell("01/03/2026"), true, &mut buf), "{expr}");
    }

    #[test]
    fn fills_the_strip_the_tiles_and_each_column() {
        let cities = ["São Paulo", "São Paulo", "Campinas", "Santos", "São Paulo", "Campinas", "Sorocaba"];
        let text = csv(
            "cidade;preco;quartos",
            (0..210).map(|i| format!("{};{};{}", cities[i % 7], 300_000 + (i * 7919) % 900_000, 1 + i % 4)),
        );
        let r = report(&text, b';');
        assert!(r.little.is_none());
        assert!((3..=5).contains(&r.strip.len()), "{}", r.strip.len());
        assert_eq!(r.strip[0].label, "preço · mediana");
        assert_eq!(r.strip.last().map(|t| &t.action), Some(&TileAction::Quality));
        let common = r.strip.iter().find(|t| t.label.ends_with("mais comum")).expect("most common");
        assert_eq!(common.value, "São Paulo");
        assert!(matches!(&common.action, TileAction::Filter((0, e)) if e == "=São Paulo"), "{:?}", common.action);
        assert_eq!(r.tiles[0].label, "Linhas");
        assert_eq!(r.tiles[0].value, "210");
        let main = r.main.as_ref().expect("main figure");
        assert_eq!(main.col, 1);
        let city = &r.columns[0].profile;
        assert_eq!(city.top[0].label, "São Paulo");
        assert!(city.top.iter().take(3).all(|b| b.filter.is_some()));
        let price = &r.columns[1].profile;
        assert!(price.figures.starts_with("mediana"), "{}", price.figures);
        assert!(!price.spark.is_empty() && price.ends.is_some());
        assert_eq!(r.columns[2].profile.spark.len(), 4, "one bar per number of bedrooms");
    }

    #[test]
    fn says_why_there_is_little_to_say() {
        let text = csv("nome;email", (0..60).map(|i| format!("Pessoa {i};p{i}@exemplo.com")));
        let r = report(&text, b';');
        let why = r.little.as_deref().expect("little to say");
        assert!(why.starts_with("Pouco para resumir") || why.starts_with("Nada para somar"), "{why}");
        assert!(r.findings.is_empty());
    }

    #[test]
    fn reads_with_a_given_header_and_can_stop() {
        let text = csv("a;b", (0..5000).map(|i| format!("{};{}", i, i * 2)));
        let t = CsvTable::from_text(text, b';', "UTF-8");
        // No header, as the person says: the names become data.
        let r = analyze(&t, &Options { header: Some(None), ..Options::default() });
        assert_eq!((r.header, r.header_given, r.rows), (None, true, 5001));
        // Progress is counted, and a cancelled read stops early.
        let progress = Arc::new(AtomicUsize::new(0));
        let r = analyze(&t, &Options { progress: Some(progress.clone()), ..Options::default() });
        assert_eq!(r.rows, 5000);
        assert!(progress.load(std::sync::atomic::Ordering::Relaxed) >= 4096);
        let cancel = Arc::new(AtomicBool::new(true));
        let progress = Arc::new(AtomicUsize::new(0));
        let _ = analyze(&t, &Options { cancel: Some(cancel), progress: Some(progress.clone()), ..Options::default() });
        assert!(progress.load(std::sync::atomic::Ordering::Relaxed) <= 1024);
    }
}
