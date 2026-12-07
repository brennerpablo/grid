//! The quick insights in the window, in three sizes: a strip of figures
//! above the grid (⌥⌘I), a side panel next to it (⇧⌘I) and a summary page
//! in its place (⌃⌘I). [`Hub`] works the reports out on threads and keeps
//! them per sheet; the drawing functions hand clicks back as [`Action`]s
//! for the app to carry out on the grid.
//!
//! Big files come in two passes: a sample of [`QUICK_ROWS`] rows right away,
//! with its figures marked "≈", then every row (up to [`FULL_CELLS`] cells)
//! in the background. A filtered grid gets a second report, of the rows it
//! shows, next to the one of the whole file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Id, Layout, Margin, Rect, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, pos2,
    text::{LayoutJob, TextWrapping},
    vec2,
};

use crate::data::Table;
use crate::insights::{self, Column, GridFilter, Insight, InsightKind, Issue, Report, Role, Severity, Tile, TileAction, Tone};
use crate::theme as t;
use crate::util::{col_name, fmt_bytes, fmt_int};

/// Rows read for the first, quick report of a big table.
const QUICK_ROWS: usize = 100_000;
/// Cells (rows × columns) the full pass reads at most; past it the figures
/// stay a sample, a bigger one, so memory stays in check.
const FULL_CELLS: usize = 20_000_000;
/// Height of the strip above the grid.
pub const STRIP_HEIGHT: f32 = 84.0;

/// What opens by itself when a file is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum OnOpen {
    #[default]
    Strip,
    Panel,
    Summary,
    Nothing,
}

impl OnOpen {
    pub const ALL: [OnOpen; 4] = [OnOpen::Strip, OnOpen::Panel, OnOpen::Summary, OnOpen::Nothing];

    pub fn label(self) -> &'static str {
        match self {
            OnOpen::Strip => "Faixa (padrão)",
            OnOpen::Panel => "Painel lateral",
            OnOpen::Summary => "Resumo",
            OnOpen::Nothing => "Nada",
        }
    }

    pub fn keys(self) -> &'static str {
        match self {
            OnOpen::Strip => "⌥⌘I",
            OnOpen::Panel => "⇧⌘I",
            OnOpen::Summary => "⌃⌘I",
            OnOpen::Nothing => "",
        }
    }
}

/// Which rows the insights describe while the grid is filtered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Base {
    #[default]
    Visible,
    Whole,
}

/// Which of the three views to draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Strip,
    Panel,
    Summary,
}

/// A click the app carries out.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Keep only these rows (replacing the column's other filters).
    Filter(GridFilter),
    /// Go to a row: of the file (`of_file`), or of the table as shown.
    Row { row: usize, col: Option<usize>, of_file: bool },
    /// Go to a column of the table.
    Col(usize),
    Strip(bool),
    Panel(bool),
    Summary(bool),
    OnOpen(OnOpen),
    /// Open the panel at the list of problems.
    Quality,
}

/// What a drawing function needs to know about the sheet on screen.
pub struct View<'a> {
    pub path: &'a Path,
    pub sheet: &'a str,
    /// File name (and sheet, in a workbook), for titles.
    pub name: &'a str,
    pub size: u64,
    /// Active filters, as (column name, condition) for chips.
    pub filters: Vec<(String, String)>,
    pub on_open: OnOpen,
}

impl View<'_> {
    fn key(&self) -> (PathBuf, String) {
        (self.path.to_path_buf(), self.sheet.to_string())
    }

    fn filtered(&self) -> bool {
        !self.filters.is_empty()
    }
}

// ---- reports on threads ------------------------------------------------------

struct Job {
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicUsize>,
    /// Rows the job will read.
    total: usize,
    slot: Arc<Mutex<Option<Report>>>,
    /// Reads every row it may (the last pass).
    full: bool,
}

impl Job {
    fn start(table: Arc<dyn Table>, max_rows: usize, header: Option<Option<usize>>, full: bool, ctx: &egui::Context) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(AtomicUsize::new(0));
        let slot: Arc<Mutex<Option<Report>>> = Arc::default();
        let total = table.rows().min(max_rows).max(1);
        let opts = insights::Options {
            max_rows,
            header,
            cancel: Some(cancel.clone()),
            progress: Some(progress.clone()),
            ..insights::Options::default()
        };
        let (slot2, cancel2, ctx2) = (slot.clone(), cancel.clone(), ctx.clone());
        let _ = std::thread::Builder::new().name("grid-insights".into()).spawn(move || {
            let started = std::time::Instant::now();
            let report = insights::analyze(&*table, &opts);
            if std::env::var_os("GRID_DEBUG").is_some() {
                eprintln!("grid: insights of {} rows in {:.2?}", report.rows, started.elapsed());
            }
            if !cancel2.load(Ordering::Relaxed) {
                if let Ok(mut s) = slot2.lock() {
                    *s = Some(report);
                }
                ctx2.request_repaint();
            }
        });
        Self { cancel, progress, total, slot, full }
    }

    fn take(&self) -> Option<Report> {
        self.slot.lock().ok()?.take()
    }

    fn fraction(&self) -> f32 {
        (self.progress.load(Ordering::Relaxed) as f32 / self.total as f32).clamp(0.0, 0.99)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, PartialEq)]
struct Key {
    table: usize,
    /// The table is still growing (a big CSV being indexed).
    indexing: bool,
    header: Option<Option<usize>>,
}

/// The report of one table, worked out or on its way.
struct Run {
    key: Key,
    report: Option<Arc<Report>>,
    /// `report` is of an earlier table (a reload, another filter): shown
    /// until the new one is ready.
    stale: bool,
    job: Option<Job>,
    /// The last pass is in.
    done: bool,
}

impl Run {
    /// Keeps `slot` on `table`: starts over when the table changed, polls
    /// the job and starts the next pass.
    fn ensure(slot: &mut Option<Run>, table: &Arc<dyn Table>, header: Option<Option<usize>>, ctx: &egui::Context) {
        let key = Key { table: Arc::as_ptr(table) as *const () as usize, indexing: table.indexing().is_some(), header };
        if slot.as_ref().is_none_or(|r| r.key != key) {
            let report = slot.take().and_then(|r| r.report);
            *slot = Some(Run { key, stale: report.is_some(), report, job: None, done: false });
        }
        if let Some(run) = slot {
            run.step(table, ctx);
        }
    }

    fn step(&mut self, table: &Arc<dyn Table>, ctx: &egui::Context) {
        if let Some(job) = &self.job {
            match job.take() {
                Some(r) => {
                    self.done = job.full;
                    self.report = Some(Arc::new(r));
                    self.stale = false;
                    self.job = None;
                }
                None => {
                    ctx.request_repaint_after(Duration::from_millis(150));
                    return;
                }
            }
        }
        if self.done || self.job.is_some() {
            return;
        }
        let fresh = self.report.is_some() && !self.stale;
        let header = self.key.header;
        if self.key.indexing {
            // Rows keep coming: a look at what is there, once; the full pass
            // waits for the end of the indexing (a new key).
            if !fresh {
                self.job = Some(Job::start(table.clone(), QUICK_ROWS, header, false, ctx));
            }
            return;
        }
        let rows = table.rows();
        let cap = (FULL_CELLS / table.cols().max(1)).max(QUICK_ROWS);
        let quick_first = rows > QUICK_ROWS && self.report.is_none();
        self.job = Some(if quick_first {
            Job::start(table.clone(), QUICK_ROWS, header, false, ctx)
        } else {
            Job::start(table.clone(), cap, header, true, ctx)
        });
    }

    fn running(&self) -> Option<f32> {
        self.job.as_ref().map(Job::fraction)
    }
}

#[derive(Default)]
struct SheetState {
    whole: Option<Run>,
    visible: Option<Run>,
    base: Base,
    /// Only what involves this table column.
    focus: Option<usize>,
    /// The header row as the person set it.
    header: Option<Option<usize>>,
    /// Next example row of each problem's "ver", by its place in the list.
    next_row: HashMap<usize, usize>,
}

#[derive(Default)]
struct DocState {
    strip: bool,
    summary: bool,
    /// The "on open" preference was applied (or the file had little to say).
    applied: bool,
}

/// The insights of every sheet seen, and what is open.
#[derive(Default)]
pub struct Hub {
    sheets: HashMap<(PathBuf, String), SheetState>,
    docs: HashMap<PathBuf, DocState>,
    /// The side panel shows the insights (the row inspector is its other tab).
    pub panel: bool,
    /// Scroll the panel to the list of problems on its next frame.
    to_quality: bool,
}

/// The report to draw and how it stands.
struct Pick<'a> {
    report: Option<&'a Report>,
    /// The whole file's, when `report` is of the visible rows.
    whole: Option<&'a Report>,
    /// Of the visible rows (row numbers are the view's).
    visible: bool,
    running: Option<f32>,
    stale: bool,
    done: bool,
}

impl Hub {
    /// Works out (on threads) the reports of the sheet on screen: of the
    /// whole `source`, and of `table` too when the grid is filtered.
    pub fn update(&mut self, ctx: &egui::Context, path: &Path, sheet: &str, source: &Arc<dyn Table>, table: &Arc<dyn Table>, filtered: bool) {
        let st = self.sheets.entry((path.to_path_buf(), sheet.to_string())).or_default();
        let header = st.header;
        Run::ensure(&mut st.whole, source, header, ctx);
        if filtered && st.base == Base::Visible {
            Run::ensure(&mut st.visible, table, header, ctx);
        } else if !filtered {
            st.visible = None;
        }
    }

    /// Whether the file's insights are needed: something shows them, or
    /// will open by itself once they are in.
    pub fn wanted(&self, path: &Path, pref: OnOpen) -> bool {
        let doc = self.docs.get(path);
        self.panel
            || doc.is_some_and(|d| d.strip || d.summary)
            || (pref != OnOpen::Nothing && !doc.is_some_and(|d| d.applied))
    }

    /// Opens what the person chose for new files, once per file, when its
    /// first report is in, unless it has little to say. Returns what opened.
    pub fn auto_open(&mut self, path: &Path, sheet: &str, pref: OnOpen) -> Option<OnOpen> {
        let doc = self.docs.entry(path.to_path_buf()).or_default();
        if doc.applied {
            return None;
        }
        let st = self.sheets.get(&(path.to_path_buf(), sheet.to_string()))?;
        let run = st.whole.as_ref()?;
        let report = run.report.as_ref().filter(|_| !run.stale)?;
        doc.applied = true;
        if report.little.is_some() {
            return None;
        }
        match pref {
            OnOpen::Strip => doc.strip = true,
            OnOpen::Summary => doc.summary = true,
            OnOpen::Panel => self.panel = true,
            OnOpen::Nothing => return None,
        }
        Some(pref)
    }

    /// Drops what belongs to a closed file.
    pub fn forget(&mut self, path: &Path) {
        self.sheets.retain(|k, _| k.0 != path);
        self.docs.remove(path);
    }

    pub fn strip(&self, path: &Path) -> bool {
        self.docs.get(path).is_some_and(|d| d.strip)
    }

    pub fn set_strip(&mut self, path: &Path, on: bool) {
        let d = self.docs.entry(path.to_path_buf()).or_default();
        d.strip = on;
        d.applied = true;
    }

    pub fn summary(&self, path: &Path) -> bool {
        self.docs.get(path).is_some_and(|d| d.summary)
    }

    pub fn set_summary(&mut self, path: &Path, on: bool) {
        let d = self.docs.entry(path.to_path_buf()).or_default();
        d.summary = on;
        d.applied = true;
    }

    /// Shows only what involves table column `col` (None: everything).
    pub fn set_focus(&mut self, path: &Path, sheet: &str, col: Option<usize>) {
        self.sheets.entry((path.to_path_buf(), sheet.to_string())).or_default().focus = col;
    }

    /// Scrolls to the list of problems: in the side panel (opening it), or
    /// in the summary page when `panel` is false.
    /// Sets the header row by hand (`Some(None)`: there is none), or goes
    /// back to the guess (`None`).
    pub fn set_header(&mut self, path: &Path, sheet: &str, header: Option<Option<usize>>) {
        self.sheets.entry((path.to_path_buf(), sheet.to_string())).or_default().header = header;
    }

    pub fn show_quality(&mut self, panel: bool) {
        self.panel |= panel;
        self.to_quality = true;
    }

    /// Whether a report of the sheet is on its way (for the snapshot hook).
    pub fn busy(&self, path: &Path, sheet: &str) -> bool {
        self.sheets
            .get(&(path.to_path_buf(), sheet.to_string()))
            .is_some_and(|s| s.whole.as_ref().is_none_or(|r| r.job.is_some() || r.report.is_none()) || s.visible.as_ref().is_some_and(|r| r.job.is_some()))
    }

    pub fn draw(&mut self, ui: &mut Ui, v: &View<'_>, part: Part) -> Option<Action> {
        match part {
            Part::Strip => self.strip_ui(ui, v),
            Part::Panel => self.panel_ui(ui, v),
            Part::Summary => self.summary_ui(ui, v),
        }
    }

    fn pick(&self, v: &View<'_>) -> Pick<'_> {
        let none = Pick { report: None, whole: None, visible: false, running: None, stale: false, done: false };
        let Some(st) = self.sheets.get(&v.key()) else { return none };
        let whole = st.whole.as_ref();
        let use_visible = v.filtered() && st.base == Base::Visible;
        let run = if use_visible { st.visible.as_ref() } else { whole };
        let Some(run) = run else { return none };
        Pick {
            report: run.report.as_deref(),
            whole: if use_visible { whole.and_then(|w| w.report.as_deref()) } else { None },
            visible: use_visible,
            running: run.running(),
            stale: run.stale,
            done: run.done,
        }
    }

    // ---- the strip ---------------------------------------------------------

    /// Four or five figures above the grid; a click filters or opens more.
    pub fn strip_ui(&mut self, ui: &mut Ui, v: &View<'_>) -> Option<Action> {
        let mut act = None;
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, t::HEADER_BG);
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, t::LINE));
        let pick = self.pick(v);
        let inner = rect.shrink2(vec2(12.0, 8.0));
        let side_w = 150.0;
        let cards = Rect::from_min_max(inner.min, pos2(inner.right() - side_w, inner.bottom()));
        let side = Rect::from_min_max(pos2(cards.right() + 10.0, inner.top()), inner.max);
        match pick.report {
            None => {
                let msg = match pick.running {
                    Some(f) => format!("Calculando os insights… {}%", (f * 100.0) as u32),
                    None => "Calculando os insights…".into(),
                };
                ui.painter().text(cards.left_center(), Align2::LEFT_CENTER, msg, FontId::proportional(12.5), t::TEXT_DIM);
            }
            Some(r) if r.little.is_some() => {
                // Little to say: why, and the problems, if any.
                let w = cards.width().min(900.0);
                let q = r.strip.last().filter(|t| t.action == TileAction::Quality);
                let text_w = if q.is_some() { w - 210.0 } else { w };
                let msg = r.little.clone().unwrap_or_default();
                let mut job = LayoutJob::simple(msg, FontId::proportional(12.5), t::TEXT_DIM, text_w.max(60.0));
                job.wrap.max_rows = 2;
                job.wrap.overflow_character = Some('…');
                let g = ui.painter().layout_job(job);
                ui.painter().galley(pos2(cards.left(), cards.center().y - g.size().y / 2.0), g, t::TEXT_DIM);
                if let Some(tile) = q {
                    let r2 = Rect::from_min_size(pos2(cards.left() + text_w + 10.0, cards.top()), vec2(200.0, cards.height()));
                    if tile_ui(ui, r2, tile, false, Id::unique("strip.little.quality")).clicked() {
                        act = Some(Action::Quality);
                    }
                }
            }
            Some(r) => {
                let approx = r.sampled.is_some();
                let gap = 8.0;
                let min_w = 160.0;
                let fit = (((cards.width() + gap) / (min_w + gap)).floor() as usize).max(1);
                // The quality card stays when there is room for few.
                let mut tiles: Vec<&Tile> = r.strip.iter().collect();
                if tiles.len() > fit {
                    let last = tiles.pop();
                    tiles.truncate(fit.saturating_sub(1));
                    tiles.extend(last);
                }
                let n = tiles.len().max(1) as f32;
                let w = ((cards.width() - gap * (n - 1.0)) / n).min(320.0);
                for (i, tile) in tiles.iter().enumerate() {
                    let r2 = Rect::from_min_size(pos2(cards.left() + i as f32 * (w + gap), cards.top()), vec2(w, cards.height()));
                    let resp = tile_ui(ui, r2, tile, approx, Id::unique(("strip.tile", i)));
                    if resp.clicked() {
                        act = tile_action(r, &tile.action);
                    }
                }
            }
        }
        // Links on the right.
        let link = |ui: &mut Ui, at: Rect, text: &str, keys: &str, color: Color32, id: &str| {
            let resp = ui.interact(at, Id::unique(id), Sense::CLICK);
            let c = if resp.hovered() { t::TEXT } else { color };
            let g = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(12.0), c);
            let gw = g.size().x;
            ui.painter().galley(pos2(at.left(), at.center().y - g.size().y / 2.0), g, c);
            if !keys.is_empty() {
                ui.painter().text(pos2(at.left() + gw + 6.0, at.center().y), Align2::LEFT_CENTER, keys, FontId::monospace(10.5), t::TEXT_DIM);
            }
            resp
        };
        let rows = if pick.visible { 3.0 } else { 2.0 };
        let rh = side.height() / rows;
        let row1 = Rect::from_min_size(pos2(side.left(), side.bottom() - 2.0 * rh), vec2(side.width(), rh));
        let row2 = Rect::from_min_size(pos2(side.left(), side.bottom() - rh), vec2(side.width(), rh));
        if pick.visible {
            let at = Rect::from_min_size(side.min, vec2(side.width(), rh));
            ui.painter().text(at.left_center(), Align2::LEFT_CENTER, "das linhas visíveis", FontId::proportional(11.0), t::ACCENT);
        }
        if link(ui, row1, "Todos os insights", "⇧⌘I", t::ACCENT, "strip.all").on_hover_text("Abrir o painel de insights").clicked() {
            act = Some(Action::Panel(true));
        }
        let opts = link(ui, row2, "Opções ▾", "", t::TEXT_DIM, "strip.opts");
        egui::Popup::menu(&opts).id(Id::unique("strip.opts.menu")).show(|ui| {
            ui.set_min_width(240.0);
            ui.label(RichText::new("Ao abrir um arquivo, mostrar").size(11.0).color(t::TEXT_DIM));
            for o in OnOpen::ALL {
                let mark = if o == v.on_open { "●" } else { "○" };
                if ui.add(egui::Button::new(format!("{mark}  {}", o.label())).shortcut_text(o.keys())).clicked() {
                    act = Some(Action::OnOpen(o));
                    ui.close();
                }
            }
            ui.separator();
            if ui.add(egui::Button::new("Recolher faixa").shortcut_text("⌥⌘I")).clicked() {
                act = Some(Action::Strip(false));
                ui.close();
            }
        });
        if let (Some(r), Some(f)) = (pick.report, pick.running) {
            let msg = if r.sampled.is_some() { "contando o arquivo inteiro…" } else { "atualizando…" };
            let y = rect.bottom() - 3.0;
            ui.painter().hline(rect.left()..=rect.left() + rect.width() * f, y, Stroke::new(2.0, t::ACCENT));
            let _ = ui.interact(rect, Id::unique("strip.progress"), Sense::hover()).on_hover_text(format!("{msg} {}%", (f * 100.0) as u32));
        }
        act
    }

    // ---- the side panel ----------------------------------------------------

    /// Every insight of the sheet, in a column next to the grid.
    pub fn panel_ui(&mut self, ui: &mut Ui, v: &View<'_>) -> Option<Action> {
        let mut act = None;
        let key = v.key();
        let to_quality = std::mem::take(&mut self.to_quality);
        let pick = self.pick(v);
        let (focus, base) = self.sheets.get(&key).map_or((None, Base::Visible), |s| (s.focus, s.base));
        let mut set_base = None;
        let mut set_focus = None;
        let mut set_header = None;
        let mut next_row: Option<usize> = None;
        let row_at = self.sheets.get(&key).map(|s| s.next_row.clone()).unwrap_or_default();
        let full = ui.available_rect_before_wrap();
        let foot_h = 34.0;
        let body = Rect::from_min_max(full.min, pos2(full.right(), full.bottom() - foot_h));
        let foot = Rect::from_min_max(pos2(full.left(), full.bottom() - foot_h), full.max);
        ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
        ScrollArea::vertical().id_salt("insights.panel.scroll").auto_shrink(false).show(ui, |ui| {
            ui.add_space(8.0);
            let Some(r) = pick.report else {
                let msg = match pick.running {
                    Some(f) => format!("Calculando os insights… {}%", (f * 100.0) as u32),
                    None => "Calculando os insights…".into(),
                };
                ui.label(RichText::new(msg).size(12.0).color(t::TEXT_DIM));
                return;
            };
            let approx = r.sampled.is_some();
            // Where the figures come from.
            ui.label(RichText::new(format!("{} · {}", source_line(r, &pick), time_text(r))).size(11.5).color(t::TEXT_DIM));
            progress_line(ui, r, &pick);
            if v.filtered() {
                ui.add_space(6.0);
                if let Some(b) = base_toggle(ui, base) {
                    set_base = Some(b);
                }
                if base == Base::Visible {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        for (name, cond) in &v.filters {
                            filter_chip(ui, name, cond);
                        }
                    });
                }
            }
            if let Some(f) = focus {
                ui.add_space(6.0);
                let name = r.columns.iter().find(|c| c.index == f && !c.derived).map_or_else(|| col_name(f), |c| c.name.clone());
                if focus_chip(ui, &name) {
                    set_focus = Some(None);
                }
            }
            if let Some(a) = header_banner(ui, r) {
                set_header = Some(a);
            }
            if let Some(l) = &r.little {
                ui.add_space(10.0);
                ui.label(RichText::new(l).size(12.5).color(t::TEXT));
            }
            let in_focus = |cols: &[usize]| focus.is_none_or(|f| cols.iter().any(|&c| r.columns.get(c).is_some_and(|x| x.index == f)));
            // The focused column itself first.
            if let Some(f) = focus {
                for c in r.columns.iter().filter(|c| c.index == f) {
                    section(ui, |ui| {
                        if let Some(a) = column_card(ui, c, approx, None) {
                            act = Some(a);
                        }
                    });
                }
            }
            // Cards that left with the filter.
            if pick.visible
                && focus.is_none()
                && let Some(w) = pick.whole
                && let Some(n) = gone_note(r, w)
            {
                ui.add_space(8.0);
                ui.label(RichText::new(n).size(11.5).color(t::TEXT_DIM));
            }
            for ins in r.insights.iter().filter(|i| in_focus(&i.cols)) {
                section(ui, |ui| {
                    let cmp = compare_line(r, &pick, ins);
                    if let Some(a) = insight_card(ui, ins, approx, cmp.as_deref()) {
                        act = Some(a);
                    }
                });
            }
            if focus.is_none() && !r.notes.is_empty() {
                section(ui, |ui| {
                    ui.label(RichText::new("Como o arquivo foi lido").size(12.5).strong());
                    for n in &r.notes {
                        ui.add(egui::Label::new(RichText::new(format!("· {n}")).size(11.5).color(t::TEXT_DIM)).wrap());
                    }
                });
            }
            let issues: Vec<(usize, &Issue)> =
                r.issues.iter().enumerate().filter(|(_, i)| focus.is_none_or(|f| i.col.and_then(|c| r.columns.get(c)).is_some_and(|c| c.index == f))).collect();
            let resp = ui.scope(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new("Qualidade dos dados").size(12.5).strong());
                ui.add_space(4.0);
                if approx && !pick.done {
                    ui.add(egui::Label::new(RichText::new("Espera a passada completa: repetidos e vazios só fazem sentido no arquivo todo.").size(12.0).color(t::TEXT_DIM)).wrap());
                } else if issues.is_empty() {
                    ui.label(RichText::new("Nada a apontar.").size(12.0).color(t::TEXT_DIM));
                } else {
                    for (k, issue) in &issues {
                        if let Some(a) = issue_row(ui, r, issue, row_at.get(k).copied().unwrap_or(0), !pick.visible) {
                            next_row = Some(*k);
                            act = Some(a);
                        }
                    }
                }
                ui.add_space(12.0);
            });
            if to_quality {
                resp.response.scroll_to_me(Some(Align::Min));
            }
        });
        });
        // Footer: the preference.
        ui.scope_builder(UiBuilder::new().max_rect(foot), |ui| {
            if let Some(a) = on_open_footer(ui, v.on_open) {
                act = Some(a);
            }
        });
        let st = self.sheets.entry(key).or_default();
        if let Some(b) = set_base {
            st.base = b;
        }
        if let Some(f) = set_focus {
            st.focus = f;
        }
        if let Some(h) = set_header {
            st.header = h;
        }
        if let Some(k) = next_row {
            *st.next_row.entry(k).or_default() += 1;
        }
        act
    }

    // ---- the summary page --------------------------------------------------

    /// Everything at once, in place of the grid.
    pub fn summary_ui(&mut self, ui: &mut Ui, v: &View<'_>) -> Option<Action> {
        let mut act = None;
        let key = v.key();
        let to_quality = std::mem::take(&mut self.to_quality);
        let pick = self.pick(v);
        let mut set_header = None;
        let mut set_base = None;
        let base = self.sheets.get(&key).map_or(Base::Visible, |s| s.base);
        let row_at = self.sheets.get(&key).map(|s| s.next_row.clone()).unwrap_or_default();
        let mut next_row = None;
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, t::BG);
        ScrollArea::vertical().id_salt("insights.summary.scroll").auto_shrink(false).show(ui, |ui| {
            let full = ui.available_width();
            let w = (full - 64.0).clamp(300.0, 1376.0);
            let pad = ((full - w) / 2.0).max(16.0);
            Frame::new().inner_margin(Margin { left: pad as i8, right: pad as i8, top: 24, bottom: 32 }).show(ui, |ui| {
                ui.set_width(w);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(format!("Resumo de {}", v.name)).size(20.0).strong());
                        let line = match pick.report {
                            Some(r) => {
                                format!("{} · {} colunas · {} · {}", source_line(r, &pick), r.cols, fmt_bytes(v.size), time_text(r))
                            }
                            None => fmt_bytes(v.size),
                        };
                        ui.label(RichText::new(line).size(12.0).color(t::TEXT_DIM));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if button(ui, "Ir para os dados", "⏎ ou esc").clicked() {
                            act = Some(Action::Summary(false));
                        }
                    });
                });
                let Some(r) = pick.report else {
                    ui.add_space(20.0);
                    let msg = match pick.running {
                        Some(f) => format!("Calculando os insights… {}%", (f * 100.0) as u32),
                        None => "Calculando os insights…".into(),
                    };
                    ui.label(RichText::new(msg).size(13.0).color(t::TEXT_DIM));
                    return;
                };
                let approx = r.sampled.is_some();
                progress_line(ui, r, &pick);
                if v.filtered() {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.set_max_width(320.0);
                        if let Some(b) = base_toggle(ui, base) {
                            set_base = Some(b);
                        }
                    });
                }
                if let Some(a) = header_banner(ui, r) {
                    set_header = Some(a);
                }
                ui.add_space(18.0);
                // Big numbers.
                let tiles = &r.tiles;
                if !tiles.is_empty() {
                    let gap = 12.0;
                    let per_row = ((w + gap) / (170.0 + gap)).floor().clamp(1.0, tiles.len() as f32) as usize;
                    for chunk in tiles.chunks(per_row) {
                        let tw = (w - gap * (per_row as f32 - 1.0)) / per_row as f32;
                        let (row, _) = ui.allocate_exact_size(vec2(w, 68.0), Sense::hover());
                        for (i, tile) in chunk.iter().enumerate() {
                            let r2 = Rect::from_min_size(pos2(row.left() + i as f32 * (tw + gap), row.top()), vec2(tw, 68.0));
                            if big_tile(ui, r2, tile, approx, Id::unique(("summary.tile", i, tile.label.as_str()))).clicked() {
                                act = tile_action(r, &tile.action);
                            }
                        }
                        ui.add_space(gap);
                    }
                }
                if let Some(l) = &r.little {
                    ui.add_space(6.0);
                    ui.label(RichText::new(l).size(13.0));
                }
                // What stands out.
                if !r.findings.is_empty() {
                    ui.add_space(14.0);
                    ui.label(RichText::new("O que chama atenção").size(13.0).strong());
                    ui.add_space(6.0);
                    let k = if w > 760.0 { 2 } else { 1 };
                    ui.columns(k, |cols| {
                        for (i, f) in r.findings.iter().enumerate() {
                            let ui = &mut cols[i % k];
                            ui.horizontal_top(|ui| {
                                let link_w = if f.filter.is_some() { 50.0 } else { 0.0 };
                                ui.allocate_ui_with_layout(vec2(ui.available_width() - link_w, 0.0), Layout::top_down(Align::Min), |ui| {
                                    ui.add(egui::Label::new(RichText::new(&f.text).size(13.0)).wrap());
                                });
                                if let Some(fl) = &f.filter
                                    && link_button(ui, "filtrar").clicked()
                                {
                                    act = Some(Action::Filter(fl.clone()));
                                }
                            });
                            let y = ui.cursor().top() + 4.0;
                            ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, t::LINE));
                            ui.add_space(10.0);
                        }
                    });
                }
                // Every card.
                if !r.insights.is_empty() {
                    ui.add_space(14.0);
                    ui.label(RichText::new("Insights").size(13.0).strong());
                    ui.add_space(6.0);
                    let k = ((w + 12.0) / (340.0 + 12.0)).floor().clamp(1.0, 3.0) as usize;
                    ui.columns(k, |cols| {
                        for (i, ins) in r.insights.iter().enumerate() {
                            let ui = &mut cols[i % k];
                            card(ui, |ui| {
                                let cmp = compare_line(r, &pick, ins);
                                if let Some(a) = insight_card(ui, ins, approx, cmp.as_deref()) {
                                    act = Some(a);
                                }
                            });
                            ui.add_space(12.0);
                        }
                    });
                }
                // Each column.
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Colunas").size(13.0).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new("clique numa coluna para ir até ela").size(11.5).color(t::TEXT_DIM));
                    });
                });
                ui.add_space(6.0);
                let k = ((w + 12.0) / (230.0 + 12.0)).floor().clamp(1.0, 6.0) as usize;
                let cols: Vec<&Column> = r.columns.iter().collect();
                for chunk in cols.chunks(k) {
                    ui.columns(k, |uis| {
                        for (i, c) in chunk.iter().enumerate() {
                            let issue = r.issues.iter().position(|is| is.col.and_then(|x| r.columns.get(x)).is_some_and(|x| std::ptr::eq(x, *c)));
                            card(&mut uis[i], |ui| {
                                ui.set_min_height(150.0);
                                let issue = issue.map(|p| (p, &r.issues[p], row_at.get(&p).copied().unwrap_or(0)));
                                match column_card(ui, c, approx, issue.map(|(_, is, at)| (is, at, !pick.visible))) {
                                    Some(a @ Action::Row { .. }) => {
                                        next_row = issue.map(|x| x.0);
                                        act = Some(a);
                                    }
                                    Some(a) => act = Some(a),
                                    None => {}
                                }
                            });
                        }
                    });
                    ui.add_space(12.0);
                }
                // Problems.
                ui.add_space(6.0);
                let head = ui.label(RichText::new("Qualidade dos dados").size(13.0).strong());
                if to_quality {
                    head.scroll_to_me(Some(Align::Min));
                }
                ui.add_space(4.0);
                if approx && !pick.done {
                    ui.label(RichText::new("Espera a passada completa: repetidos e vazios só fazem sentido no arquivo todo.").size(12.5).color(t::TEXT_DIM));
                } else if r.issues.is_empty() {
                    ui.label(RichText::new("Nada a apontar.").size(12.5).color(t::TEXT_DIM));
                } else {
                    for (k, issue) in r.issues.iter().enumerate() {
                        if let Some(a) = issue_row(ui, r, issue, row_at.get(&k).copied().unwrap_or(0), !pick.visible) {
                            next_row = Some(k);
                            act = Some(a);
                        }
                    }
                }
                if !r.notes.is_empty() {
                    ui.add_space(14.0);
                    ui.label(RichText::new("Como o arquivo foi lido").size(13.0).strong());
                    for n in &r.notes {
                        ui.add(egui::Label::new(RichText::new(format!("· {n}")).size(12.0).color(t::TEXT_DIM)).wrap());
                    }
                }
            });
        });
        let st = self.sheets.entry(key).or_default();
        if let Some(h) = set_header {
            st.header = h;
        }
        if let Some(b) = set_base {
            st.base = b;
        }
        if let Some(k) = next_row {
            *st.next_row.entry(k).or_default() += 1;
        }
        act
    }
}

// ---- pieces ------------------------------------------------------------------

fn tile_action(r: &Report, a: &TileAction) -> Option<Action> {
    match a {
        TileAction::None => Some(Action::Panel(true)),
        TileAction::Filter(f) => Some(Action::Filter(f.clone())),
        TileAction::Column(c) => r.columns.get(*c).map(|c| Action::Col(c.index)),
        TileAction::Quality => Some(Action::Quality),
    }
}

fn tone_color(tone: Tone) -> Color32 {
    match tone {
        Tone::Plain => t::TEXT,
        Tone::Number => t::NUMBER,
        Tone::Date => t::DATE,
        Tone::Bad => t::ERROR,
        Tone::Good => t::DATE,
    }
}

fn role_color(role: Role) -> Color32 {
    match role {
        Role::Measure | Role::Discrete | Role::Year | Role::Geo => t::NUMBER,
        Role::Date => t::DATE,
        Role::Bool => t::BOOL,
        Role::Category | Role::Choices => t::ACCENT,
        _ => t::TEXT_DIM,
    }
}

fn kind_color(kind: InsightKind) -> Color32 {
    match kind {
        InsightKind::Trend => t::DATE,
        InsightKind::Share => t::BOOL,
        InsightKind::Count | InsightKind::Distribution => t::ACCENT,
        _ => t::NUMBER,
    }
}

fn approx(s: &str, on: bool) -> String {
    if on && !s.is_empty() && !s.starts_with('≈') { format!("≈ {s}") } else { s.to_string() }
}

/// One line of text cut to `max_w` with "…".
fn line_text(ui: &Ui, pos: egui::Pos2, text: &str, font: FontId, color: Color32, max_w: f32) -> f32 {
    let mut job = LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = TextWrapping { max_width: max_w.max(8.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let g = ui.painter().layout_job(job);
    let w = g.size().x;
    ui.painter().galley(pos, g, color);
    w
}

/// A card of the strip.
fn tile_ui(ui: &mut Ui, rect: Rect, tile: &Tile, approx_on: bool, id: Id) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::CLICK);
    let p = ui.painter();
    p.rect_filled(rect, 6.0, if resp.hovered() { Color32::from_rgb(0x23, 0x28, 0x30) } else { t::PANEL });
    p.rect_stroke(rect, 6.0, Stroke::new(1.0, if resp.hovered() { t::LINE_STRONG } else { t::LINE }), StrokeKind::Inside);
    let x = rect.left() + 12.0;
    let w = rect.width() - 24.0;
    line_text(ui, pos2(x, rect.top() + 8.0), &tile.label, FontId::proportional(11.0), t::TEXT_DIM, w);
    let value = approx(&tile.value, approx_on && tile.tone != Tone::Plain);
    let used = line_text(ui, pos2(x, rect.top() + 23.0), &value, FontId::proportional(15.5), tone_color(tile.tone), w);
    if !tile.aside.is_empty() && used + 30.0 < w {
        line_text(ui, pos2(x + used + 6.0, rect.top() + 26.5), &approx(&tile.aside, approx_on), FontId::monospace(12.0), t::TEXT_DIM, w - used - 6.0);
    }
    line_text(ui, pos2(x, rect.bottom() - 19.0), &tile.detail, FontId::proportional(11.0), t::TEXT_DIM, w);
    resp.on_hover_text(match &tile.action {
        TileAction::Filter(_) => "Clique para filtrar a grade",
        TileAction::Column(_) => "Clique para ir até a coluna",
        TileAction::Quality => "Clique para ver os problemas",
        TileAction::None => "Clique para ver todos os insights",
    })
}

/// A big number of the summary page.
fn big_tile(ui: &mut Ui, rect: Rect, tile: &Tile, approx_on: bool, id: Id) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::CLICK);
    let p = ui.painter();
    p.rect_filled(rect, 6.0, t::PANEL);
    p.rect_stroke(rect, 6.0, Stroke::new(1.0, if resp.hovered() { t::LINE_STRONG } else { t::LINE }), StrokeKind::Inside);
    let x = rect.left() + 14.0;
    let w = rect.width() - 28.0;
    line_text(ui, pos2(x, rect.top() + 10.0), &tile.label, FontId::proportional(11.5), t::TEXT_DIM, w);
    let value = approx(&tile.value, approx_on && tile.tone != Tone::Plain);
    let color = tone_color(tile.tone);
    if ui.painter().layout_no_wrap(value.clone(), FontId::monospace(21.0), color).size().x <= w {
        line_text(ui, pos2(x, rect.top() + 28.0), &value, FontId::monospace(21.0), color, w);
    } else {
        // A long one ("01/12/2025 a 12/11/2026") in two smaller lines.
        let mut job = LayoutJob::simple(value, FontId::monospace(14.0), color, w);
        job.wrap.max_rows = 2;
        job.wrap.overflow_character = Some('…');
        let g = ui.painter().layout_job(job);
        ui.painter().galley(pos2(x, rect.top() + 27.0), g, color);
    }
    resp
}

/// "48.212 linhas · arquivo inteiro · 0,4 s", or how much was sampled.
fn source_line(r: &Report, pick: &Pick<'_>) -> String {
    let mut s = match (r.sampled, pick.visible, pick.whole) {
        (Some(n), _, _) => format!("amostra de {} de {} linhas", compact_count(n), fmt_int(r.rows)),
        (None, true, Some(w)) => format!("{} de {} linhas · filtradas", fmt_int(r.rows), fmt_int(w.rows)),
        (None, true, None) => format!("{} linhas visíveis", fmt_int(r.rows)),
        (None, false, _) => format!("{} linhas · arquivo inteiro", fmt_int(r.rows)),
    };
    if pick.stale {
        s.push_str(" · atualizando…");
    }
    s
}

/// How long the report took: "45 ms", "1,2 s".
fn time_text(r: &Report) -> String {
    let secs = r.elapsed.as_secs_f64();
    if secs < 0.1 { format!("{} ms", (secs * 1000.0).round()) } else { format!("{} s", decimal(secs, 1)) }
}

/// `x` with `places` decimals and a comma, trailing zeros dropped.
fn decimal(x: f64, places: usize) -> String {
    let s = format!("{x:.places$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    s.replace('.', ",")
}

fn compact_count(n: usize) -> String {
    if n >= 1_000_000 && n.is_multiple_of(100_000) {
        format!("{} mi", decimal(n as f64 / 1e6, 1))
    } else if n >= 10_000 && n.is_multiple_of(1000) {
        format!("{} mil", n / 1000)
    } else {
        fmt_int(n)
    }
}

/// The bar of a pass still running.
fn progress_line(ui: &mut Ui, r: &Report, pick: &Pick<'_>) {
    let Some(f) = pick.running else {
        if r.sampled.is_some() && pick.done {
            ui.label(RichText::new("aprox. · arquivo grande demais para ler inteiro na memória").size(11.0).color(t::TEXT_DIM));
        } else if r.sampled.is_some() {
            ui.label(RichText::new("aprox. · os valores exatos vêm a seguir").size(11.0).color(t::TEXT_DIM));
        }
        return;
    };
    ui.add_space(4.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().min(320.0), 4.0), Sense::hover());
    ui.painter().rect_filled(rect, 2.0, t::LINE);
    ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(rect.width() * f, 4.0)), 2.0, t::ACCENT);
    let msg = if r.sampled.is_some() || pick.stale { "contando o arquivo inteiro…" } else { "atualizando…" };
    ui.label(RichText::new(format!("{msg} {}%", (f * 100.0) as u32)).size(11.5).color(t::ACCENT));
}

/// [Linhas visíveis | Arquivo inteiro].
fn base_toggle(ui: &mut Ui, base: Base) -> Option<Base> {
    let mut out = None;
    let w = ui.available_width().min(320.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 24.0), Sense::hover());
    ui.painter().rect_stroke(rect, 5.0, Stroke::new(1.0, t::LINE_STRONG), StrokeKind::Inside);
    for (i, (b, label)) in [(Base::Visible, "Linhas visíveis"), (Base::Whole, "Arquivo inteiro")].into_iter().enumerate() {
        let half = Rect::from_min_size(pos2(rect.left() + i as f32 * w / 2.0, rect.top()), vec2(w / 2.0, 24.0));
        let resp = ui.interact(half, Id::unique(("insights.base", i)), Sense::CLICK);
        let on = b == base;
        if on {
            ui.painter().rect_filled(half.shrink(1.0), 4.0, t::CHIP_ON);
        } else if resp.hovered() {
            ui.painter().rect_filled(half.shrink(1.0), 4.0, t::HOVER);
        }
        ui.painter().text(half.center(), Align2::CENTER_CENTER, label, FontId::proportional(11.5), if on { t::TEXT } else { t::TEXT_DIM });
        if resp.clicked() && !on {
            out = Some(b);
        }
    }
    out
}

fn filter_chip(ui: &mut Ui, name: &str, cond: &str) {
    let cond: String = cond.chars().take(30).collect();
    let g1 = ui.painter().layout_no_wrap(name.to_string(), FontId::proportional(11.5), t::TEXT_DIM);
    let g2 = ui.painter().layout_no_wrap(cond, FontId::proportional(11.5), t::TEXT);
    let w = 20.0 + g1.size().x + 6.0 + g2.size().x;
    let (rect, _) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
    ui.painter().rect_filled(rect, 10.0, t::CHIP_ON);
    let y = rect.center().y;
    let x2 = rect.left() + 10.0 + g1.size().x + 6.0;
    ui.painter().galley(pos2(rect.left() + 10.0, y - g1.size().y / 2.0), g1, t::TEXT_DIM);
    ui.painter().galley(pos2(x2, y - g2.size().y / 2.0), g2, t::TEXT);
}

/// "coluna cidade ×"; true when the × was clicked.
fn focus_chip(ui: &mut Ui, name: &str) -> bool {
    let g1 = ui.painter().layout_no_wrap("coluna".into(), FontId::proportional(12.0), t::TEXT_DIM);
    let g2 = ui.painter().layout_no_wrap(name.to_string(), FontId::monospace(12.0), t::TEXT);
    let w = 10.0 + g1.size().x + 6.0 + g2.size().x + 24.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
    let close = Rect::from_center_size(pos2(rect.right() - 12.0, rect.center().y), vec2(18.0, 18.0));
    let resp = ui.interact(close, Id::unique("insights.focus.close"), Sense::CLICK);
    let p = ui.painter();
    p.rect_filled(rect, 11.0, t::CHIP_ON);
    let y = rect.center().y;
    let x2 = rect.left() + 10.0 + g1.size().x + 6.0;
    p.galley(pos2(rect.left() + 10.0, y - g1.size().y / 2.0), g1, t::TEXT_DIM);
    p.galley(pos2(x2, y - g2.size().y / 2.0), g2, t::TEXT);
    if resp.hovered() {
        p.rect_filled(close, 9.0, t::CHIP_ON_HOT);
    }
    p.text(close.center(), Align2::CENTER_CENTER, "×", FontId::proportional(13.0), t::TEXT_DIM);
    resp.on_hover_text("Ver todos os insights").clicked()
}

/// Says when the first row was taken for data, and lets the person decide.
/// Returns the header to use, when changed.
fn header_banner(ui: &mut Ui, r: &Report) -> Option<Option<Option<usize>>> {
    let mut out = None;
    if r.header.is_none() && !r.header_given {
        ui.add_space(8.0);
        Frame::new().fill(Color32::from_rgb(0x25, 0x2a, 0x32)).stroke(Stroke::new(1.0, t::LINE_STRONG)).corner_radius(CornerRadius::same(5)).inner_margin(Margin::same(10)).show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new("A linha 1 parece dado, não nome: tratamos tudo como dados e usamos as letras das colunas.").size(12.0)).wrap());
            ui.add_space(4.0);
            if link_button(ui, "Usar a linha 1 como cabeçalho").clicked() {
                out = Some(Some(Some(0)));
            }
        });
    } else if r.header_given {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let what = match r.header {
                Some(h) => format!("Cabeçalho na linha {}, escolhido à mão.", h + 1),
                None => "Sem cabeçalho, escolhido à mão.".into(),
            };
            ui.label(RichText::new(what).size(11.5).color(t::TEXT_DIM));
            if link_button(ui, "voltar ao automático").clicked() {
                out = Some(None);
            }
        });
    }
    out
}

/// A thin line and some room between sections of the panel.
fn section(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.add_space(12.0);
    add(ui);
    ui.add_space(10.0);
    let y = ui.cursor().top();
    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, t::LINE));
}

/// A framed card of the summary page.
fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new().fill(t::PANEL).stroke(Stroke::new(1.0, t::LINE)).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(14, 12)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

/// "11% abaixo do arquivo inteiro (R$ 665 mil)", under the main measure of
/// a filtered view.
fn compare_line(r: &Report, pick: &Pick<'_>, ins: &Insight) -> Option<String> {
    let w = pick.whole?;
    let (mine, theirs) = (r.main.as_ref()?, w.main.as_ref()?);
    if mine.col != theirs.col || ins.kind != InsightKind::Measure || ins.cols.len() != 1 || r.columns.get(ins.cols[0])?.index != mine.col {
        return None;
    }
    if theirs.median == 0.0 {
        return None;
    }
    let ch = mine.median / theirs.median - 1.0;
    let name = mid_sentence(&theirs.name);
    Some(if ch.abs() < 0.01 {
        format!("Mediana de {name} igual à do arquivo inteiro ({}).", theirs.text)
    } else {
        format!(
            "Mediana de {name} {}% {} da do arquivo inteiro ({}).",
            (ch.abs() * 100.0).round(),
            if ch < 0.0 { "abaixo" } else { "acima" },
            theirs.text
        )
    })
}

/// A name inside a sentence: "Preço" becomes "preço", "UF" stays.
fn mid_sentence(name: &str) -> String {
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(a), Some(b)) if a.is_uppercase() && b.is_lowercase() => a.to_lowercase().chain(name.chars().skip(1)).collect(),
        _ => name.to_string(),
    }
}

/// "“Por cidade” e “Preço por cidade” saem: com o filtro só resta um valor
/// de cidade."
fn gone_note(r: &Report, whole: &Report) -> Option<String> {
    let single: Vec<&Column> = r.columns.iter().filter(|c| c.distinct == 1 && c.filled > 0).collect();
    let mut gone = Vec::new();
    let mut why = None;
    for i in &whole.insights {
        if r.insights.iter().any(|x| x.title == i.title) {
            continue;
        }
        let col = i.cols.iter().filter_map(|&c| whole.columns.get(c)).find(|c| single.iter().any(|s| s.index == c.index && s.name == c.name));
        if let Some(c) = col {
            gone.push(format!("“{}”", i.title));
            why.get_or_insert_with(|| c.name.clone());
        }
    }
    let why = why?;
    let list = match gone.len() {
        1 => gone[0].clone(),
        n => format!("{} e {}", gone[..n - 1].join(", "), gone[n - 1]),
    };
    Some(format!("{list} {}: com o filtro só resta um valor de {why}.", if gone.len() == 1 { "sai" } else { "saem" }))
}

/// A card: title, headline numbers, bars, a small chart and a note.
fn insight_card(ui: &mut Ui, ins: &Insight, approx_on: bool, compare: Option<&str>) -> Option<Action> {
    let mut act = None;
    ui.label(RichText::new(&ins.title).size(12.5).strong());
    let color = kind_color(ins.kind);
    if !ins.stats.is_empty() {
        ui.add_space(4.0);
        let w = ui.available_width();
        let k = if w > 420.0 { 3 } else { 2 };
        // Short figures side by side; one that would not fit gets a row.
        let font = FontId::monospace(16.0);
        // Each row: whether a figure has it alone, and its figures.
        let mut rows: Vec<(bool, Vec<(&str, String)>)> = Vec::new();
        for st in &ins.stats {
            let value = approx(&st.value, approx_on);
            let long = ui.painter().layout_no_wrap(value.clone(), font.clone(), color).size().x > w / k as f32 - 10.0;
            match rows.last_mut() {
                Some((false, last)) if !long && last.len() < k => last.push((st.label.as_str(), value)),
                _ => rows.push((long, vec![(st.label.as_str(), value)])),
            }
        }
        for (alone, row) in &rows {
            ui.columns(if *alone { 1 } else { k }, |cols| {
                for (i, (label, value)) in row.iter().enumerate() {
                    let ui = &mut cols[i];
                    ui.label(RichText::new(*label).size(11.0).color(t::TEXT_DIM));
                    ui.add(egui::Label::new(RichText::new(value).monospace().size(16.0).color(color)).truncate());
                }
            });
        }
    }
    if let Some(c) = compare {
        ui.add_space(2.0);
        ui.label(RichText::new(c).size(11.5).color(t::TEXT_DIM));
    }
    if !ins.bars.is_empty() {
        ui.add_space(6.0);
        let max = ins.bars.iter().map(|b| b.value.abs()).fold(0.0, f64::max);
        for (i, b) in ins.bars.iter().enumerate() {
            let frac = if max > 0.0 { (b.value.abs() / max) as f32 } else { 0.0 };
            let c = if b.value < 0.0 { t::ERROR } else { color };
            let resp = bar_row(ui, &b.label, frac, &approx(&b.text, approx_on), c, b.filter.is_some(), Id::unique(("bar", ins.title.as_str(), i)));
            if resp.clicked()
                && let Some(f) = &b.filter
            {
                act = Some(Action::Filter(f.clone()));
            }
        }
    }
    if !ins.series.is_empty() {
        ui.add_space(6.0);
        let values: Vec<f64> = ins.series.iter().map(|p| p.value).collect();
        let labels: Vec<&str> = ins.series.iter().map(|p| p.label.as_str()).collect();
        let filters: Vec<Option<&GridFilter>> = ins.series.iter().map(|p| p.filter.as_ref()).collect();
        if let Some(i) = column_chart(ui, &values, &labels, &filters, 52.0, color, Id::unique(("series", ins.title.as_str()))) {
            act = filters[i].map(|f| Action::Filter(f.clone()));
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(labels[0]).size(10.5).color(t::TEXT_DIM));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(labels[labels.len() - 1]).size(10.5).color(t::TEXT_DIM));
            });
        });
    }
    if let Some(n) = &ins.note {
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(n).size(11.5).color(t::TEXT_DIM)).wrap());
    }
    act
}

/// Name, bar and figure; clickable when it filters.
fn bar_row(ui: &mut Ui, label: &str, frac: f32, text: &str, color: Color32, clickable: bool, id: Id) -> egui::Response {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
    let resp = ui.interact(rect, id, if clickable { Sense::CLICK } else { Sense::hover() });
    if clickable && resp.hovered() {
        ui.painter().rect_filled(rect, 3.0, t::HOVER);
    }
    let text_w = ui.painter().layout_no_wrap(text.to_string(), FontId::monospace(11.5), t::TEXT).size().x;
    let room = (w - text_w - 16.0).max(0.0);
    let name_w = (room * 0.55).clamp(56.0, 170.0).min(room);
    let bar_w = room - name_w - 6.0;
    let y = rect.center().y;
    line_text(ui, pos2(rect.left() + 4.0, y - 7.5), label, FontId::proportional(12.0), t::TEXT, name_w - 8.0);
    if bar_w >= 12.0 {
        let bar = Rect::from_min_size(pos2(rect.left() + name_w, y - 4.0), vec2((bar_w * frac).max(1.0), 8.0));
        ui.painter().rect_filled(bar, 2.0, color);
    }
    ui.painter().text(pos2(rect.right() - 4.0, y), Align2::RIGHT_CENTER, text, FontId::monospace(11.5), t::TEXT);
    if clickable { resp.on_hover_text(format!("Filtrar: {label}")) } else { resp }
}

/// Columns of a small chart; returns the one clicked, if it has a filter.
fn column_chart(ui: &mut Ui, values: &[f64], labels: &[&str], filters: &[Option<&GridFilter>], h: f32, color: Color32, id: Id) -> Option<usize> {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let clickable = filters.iter().any(Option::is_some);
    let resp = ui.interact(rect, id, if clickable { Sense::CLICK } else { Sense::hover() });
    let n = values.len().max(1);
    let max = values.iter().map(|v| v.abs()).fold(0.0, f64::max);
    let step = w / n as f32;
    let gap = if step > 6.0 { 2.0 } else if step > 3.0 { 1.0 } else { 0.0 };
    let hovered = resp.hover_pos().map(|p| (((p.x - rect.left()) / step).floor() as usize).min(n - 1));
    for (i, v) in values.iter().enumerate() {
        let bh = if max > 0.0 { (v.abs() / max) as f32 * (h - 2.0) } else { 0.0 };
        let x = rect.left() + i as f32 * step;
        let bar = Rect::from_min_max(pos2(x, rect.bottom() - bh.max(if *v != 0.0 { 1.0 } else { 0.0 })), pos2(x + (step - gap).max(1.0), rect.bottom()));
        let c = if *v < 0.0 { t::ERROR } else { color };
        let c = if hovered == Some(i) { c } else { c.gamma_multiply(0.8) };
        ui.painter().rect_filled(bar, 1.0, c);
    }
    let mut clicked = None;
    if let Some(i) = hovered {
        let label = labels.get(i).copied().unwrap_or("");
        let v = values[i];
        let shown = if v.fract() == 0.0 { fmt_int(v.abs() as usize) } else { format!("{v:.2}") };
        let sign = if v < 0.0 { "-" } else { "" };
        let tip = if filters.get(i).is_some_and(Option::is_some) { format!("{label}: {sign}{shown} · clique para filtrar") } else { format!("{label}: {sign}{shown}") };
        let resp = resp.on_hover_text_at_pointer(tip);
        if resp.clicked() && filters.get(i).is_some_and(Option::is_some) {
            clicked = Some(i);
        }
    }
    clicked
}

/// A column in a few lines: name and kind, fill, a small chart, a note and
/// its first problem with "ver".
fn column_card(ui: &mut Ui, c: &Column, approx_on: bool, issue: Option<(&Issue, usize, bool)>) -> Option<Action> {
    let mut act = None;
    let p = &c.profile;
    let color = role_color(c.role);
    let head = ui.horizontal(|ui| {
        let letter = if c.derived { "↳".to_string() } else { col_name(c.index) };
        ui.label(RichText::new(letter).monospace().size(10.5).color(t::TEXT_DIM));
        ui.add(egui::Label::new(RichText::new(&c.name).monospace().size(12.5)).truncate());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(c.kind).size(11.0).color(color));
        });
    });
    let head = ui.interact(head.response.rect, Id::unique(("colcard", c.index, c.name.as_str())), Sense::CLICK);
    if head.on_hover_text("Ir até a coluna").clicked() {
        act = Some(Action::Col(c.index));
    }
    ui.label(RichText::new(&p.line).size(11.5).color(t::TEXT_DIM))
        .on_hover_text(format!("{} preenchidas · {} vazias · {} valores diferentes", fmt_int(c.filled), fmt_int(c.empty), fmt_int(c.distinct)));
    if !p.figures.is_empty() {
        ui.label(RichText::new(approx(&p.figures, approx_on)).size(11.5).color(if c.role == Role::Date { t::DATE } else { t::TEXT }));
    }
    if !p.top.is_empty() {
        ui.add_space(4.0);
        let max = p.top.iter().take(3).map(|b| b.value).fold(0.0, f64::max);
        for (i, b) in p.top.iter().enumerate() {
            let w = ui.available_width();
            let (rect, _) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
            let resp = ui.interact(rect, Id::unique(("coltop", c.index, c.name.as_str(), i)), if b.filter.is_some() { Sense::CLICK } else { Sense::hover() });
            if b.filter.is_some() && resp.hovered() {
                ui.painter().rect_filled(rect, 3.0, t::HOVER);
            }
            let tw = ui.painter().layout_no_wrap(b.text.clone(), FontId::monospace(11.0), t::TEXT_DIM).size().x;
            line_text(ui, pos2(rect.left() + 2.0, rect.top() + 2.0), &b.label, FontId::proportional(11.5), if b.filter.is_some() { t::TEXT } else { t::TEXT_DIM }, w - tw - 10.0);
            ui.painter().text(pos2(rect.right() - 2.0, rect.top() + 9.0), Align2::RIGHT_CENTER, approx(&b.text, approx_on), FontId::monospace(11.0), t::TEXT_DIM);
            if b.filter.is_some() && max > 0.0 {
                let bw = (w - 4.0) * (b.value / max) as f32;
                ui.painter().rect_filled(Rect::from_min_size(pos2(rect.left() + 2.0, rect.bottom() - 4.0), vec2(bw.max(1.0), 3.0)), 1.0, t::ACCENT);
            }
            if resp.clicked()
                && let Some(f) = &b.filter
            {
                act = Some(Action::Filter(f.clone()));
            }
        }
    } else if c.role == Role::Bool && p.spark.len() == 2 {
        ui.add_space(6.0);
        let total = (p.spark[0] + p.spark[1]).max(1.0);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 12.0), Sense::hover());
        let yes_w = rect.width() * (p.spark[0] / total) as f32;
        ui.painter().rect_filled(rect, 3.0, t::LINE_STRONG);
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(yes_w, rect.height())), 3.0, t::BOOL);
    } else if !p.spark.is_empty() {
        ui.add_space(6.0);
        let labels: Vec<&str> = vec![""; p.spark.len()];
        let filters: Vec<Option<&GridFilter>> = vec![None; p.spark.len()];
        column_chart(ui, &p.spark, &labels, &filters, 44.0, color, Id::unique(("colspark", c.index, c.name.as_str())));
        if let Some((a, b)) = &p.ends {
            ui.horizontal(|ui| {
                ui.label(RichText::new(a).monospace().size(10.5).color(t::TEXT_DIM));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(b).monospace().size(10.5).color(t::TEXT_DIM));
                });
            });
        }
    }
    if !p.note.is_empty() {
        ui.label(RichText::new(&p.note).size(11.5).color(t::TEXT_DIM));
    }
    if let Some((issue, at, of_file)) = issue {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let short: String = issue.text.chars().take(90).collect();
            let short = if short.len() < issue.text.len() { format!("{short}…") } else { short };
            ui.add(egui::Label::new(RichText::new(short).size(11.5).color(severity_color(issue.severity))).wrap());
            if let Some(a) = see_action(issue, at, of_file)
                && link_button(ui, "ver").clicked()
            {
                act = Some(a);
            }
        });
    }
    act
}

fn severity_color(s: Severity) -> Color32 {
    match s {
        Severity::High => t::ERROR,
        Severity::Medium => t::NUMBER,
        Severity::Low => t::TEXT_DIM,
    }
}

/// Where "ver" takes the person: the next example row, or the column.
fn see_action(issue: &Issue, at: usize, of_file: bool) -> Option<Action> {
    if !issue.rows.is_empty() {
        let row = issue.rows[at % issue.rows.len()];
        return Some(Action::Row { row, col: None, of_file });
    }
    None
}

/// A problem: a dot of its weight, the text and "ver".
fn issue_row(ui: &mut Ui, r: &Report, issue: &Issue, at: usize, of_file: bool) -> Option<Action> {
    let mut act = None;
    let col = issue.col.and_then(|c| r.columns.get(c));
    ui.horizontal_top(|ui| {
        let (dot, _) = ui.allocate_exact_size(vec2(10.0, 14.0), Sense::hover());
        ui.painter().circle_filled(pos2(dot.center().x, dot.top() + 8.0), 3.0, severity_color(issue.severity));
        let link_w = 34.0;
        ui.allocate_ui_with_layout(vec2(ui.available_width() - link_w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.add(egui::Label::new(RichText::new(&issue.text).size(12.0)).wrap());
        });
        let target = match see_action(issue, at, of_file) {
            Some(Action::Row { row, of_file, .. }) => Some(Action::Row { row, col: col.map(|c| c.index), of_file }),
            _ => col.map(|c| Action::Col(c.index)),
        };
        if let Some(a) = target {
            let tip = if issue.rows.len() > 1 { "Ir até a próxima linha do exemplo" } else { "Ir até lá" };
            if link_button(ui, "ver").on_hover_text(tip).clicked() {
                act = Some(a);
            }
        }
    });
    ui.add_space(4.0);
    act
}

fn link_button(ui: &mut Ui, text: &str) -> egui::Response {
    let g = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(12.0), t::ACCENT);
    let (rect, resp) = ui.allocate_exact_size(g.size() + vec2(4.0, 2.0), Sense::CLICK);
    let c = if resp.hovered() { Color32::from_rgb(0x8f, 0xb6, 0xdd) } else { t::ACCENT };
    ui.painter().galley(rect.min + vec2(2.0, 1.0), g, c);
    if resp.hovered() {
        ui.painter().hline(rect.x_range().shrink(2.0), rect.bottom() - 1.0, Stroke::new(1.0, c));
    }
    resp
}

fn button(ui: &mut Ui, text: &str, keys: &str) -> egui::Response {
    let g1 = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(12.5), t::TEXT);
    let g2 = ui.painter().layout_no_wrap(keys.to_string(), FontId::monospace(11.0), t::TEXT_DIM);
    let w = 24.0 + g1.size().x + 8.0 + g2.size().x;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 30.0), Sense::CLICK);
    ui.painter().rect_filled(rect, 5.0, if resp.hovered() { t::CHIP_ON_HOT } else { t::CHIP_ON });
    let y = rect.center().y;
    let x2 = rect.left() + 12.0 + g1.size().x + 8.0;
    ui.painter().galley(pos2(rect.left() + 12.0, y - g1.size().y / 2.0), g1, t::TEXT);
    ui.painter().galley(pos2(x2, y - g2.size().y / 2.0), g2, t::TEXT_DIM);
    resp
}

/// "Ao abrir um arquivo [mostrar a faixa ▾]", at the foot of the panel.
fn on_open_footer(ui: &mut Ui, current: OnOpen) -> Option<Action> {
    let mut act = None;
    let rect = ui.max_rect();
    let y = ui.cursor().top();
    ui.painter().hline(rect.x_range(), y, Stroke::new(1.0, t::LINE));
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Ao abrir um arquivo").size(11.5).color(t::TEXT_DIM));
        let mut pick = current;
        egui::ComboBox::from_id_salt("insights.onopen").selected_text(RichText::new(phrase(current)).size(11.5)).width(150.0).show_ui(ui, |ui| {
            for o in OnOpen::ALL {
                ui.selectable_value(&mut pick, o, phrase(o));
            }
        });
        if pick != current {
            act = Some(Action::OnOpen(pick));
        }
    });
    ui.add_space(6.0);
    act
}

fn phrase(o: OnOpen) -> &'static str {
    match o {
        OnOpen::Strip => "mostrar a faixa",
        OnOpen::Panel => "abrir este painel",
        OnOpen::Summary => "abrir o Resumo",
        OnOpen::Nothing => "não mostrar nada",
    }
}

// ---- the side panel's tabs -----------------------------------------------------

/// A click on the side panel's header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideClick {
    Insights,
    Row,
    Close,
}

/// "Insights ⇧⌘I | Linha ⌘I ×" on top of the side panel.
pub fn side_tabs(ui: &mut Ui, insights_on: bool) -> Option<SideClick> {
    let mut out = None;
    ui.add_space(8.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
    let mut x = rect.left();
    for (tab, label, keys, on) in [(SideClick::Insights, "Insights", "⇧⌘I", insights_on), (SideClick::Row, "Linha", "⌘I", !insights_on)] {
        let g = ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(12.5), if on { t::TEXT } else { t::TEXT_DIM });
        let k = ui.painter().layout_no_wrap(keys.to_string(), FontId::proportional(10.5), t::TEXT_FAINT);
        let w = g.size().x + k.size().x + 26.0;
        let r = Rect::from_min_size(pos2(x, rect.top()), vec2(w, rect.height()));
        let resp = ui.interact(r, Id::unique(("side.tab", label)), Sense::CLICK);
        if on {
            ui.painter().rect_filled(r, 5.0, t::CHIP_ON);
        } else if resp.hovered() {
            ui.painter().rect_filled(r, 5.0, t::HOVER);
        }
        let gy = r.center().y - g.size().y / 2.0;
        let ky = r.center().y - k.size().y / 2.0;
        let gw = g.size().x;
        ui.painter().galley(pos2(r.left() + 10.0, gy), g, t::TEXT);
        ui.painter().galley(pos2(r.left() + 16.0 + gw, ky), k, t::TEXT_FAINT);
        if resp.clicked() && !on {
            out = Some(tab);
        }
        x += w + 4.0;
    }
    let close = Rect::from_center_size(pos2(rect.right() - 10.0, rect.center().y), vec2(20.0, 20.0));
    let resp = ui.interact(close, Id::unique("side.close"), Sense::CLICK);
    if resp.hovered() {
        ui.painter().rect_filled(close, 4.0, t::HOVER);
    }
    ui.painter().text(close.center(), Align2::CENTER_CENTER, "×", FontId::proportional(14.0), t::TEXT_DIM);
    if resp.on_hover_text("Fechar o painel").clicked() {
        out = Some(SideClick::Close);
    }
    ui.add_space(4.0);
    let y = ui.cursor().top();
    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, t::LINE));
    out
}

// ---- the title bar -----------------------------------------------------------

/// The title bar's icons, drawn: strip, panel, summary and inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Strip,
    Panel,
    Summary,
    Inspector,
}

pub fn draw_icon(ui: &Ui, rect: Rect, icon: Icon, color: Color32) {
    let p = ui.painter();
    let s = Stroke::new(1.3, color);
    let c = rect.center();
    let r = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::from_min_max(pos2(c.x + x0, c.y + y0), pos2(c.x + x1, c.y + y1));
    let line = |x0: f32, y0: f32, x1: f32, y1: f32| p.line_segment([pos2(c.x + x0, c.y + y0), pos2(c.x + x1, c.y + y1)], s);
    match icon {
        Icon::Strip => {
            p.rect_stroke(r(-6.5, -5.5, 6.5, 5.5), 1.5, s, StrokeKind::Middle);
            line(-6.5, -1.5, 6.5, -1.5);
            line(-4.0, -3.5, -2.0, -3.5);
            line(0.0, -3.5, 2.0, -3.5);
        }
        Icon::Panel => {
            p.rect_stroke(r(-6.5, -5.5, 6.5, 5.5), 1.5, s, StrokeKind::Middle);
            line(1.5, -5.5, 1.5, 5.5);
            line(3.2, -2.0, 4.8, -2.0);
            line(3.2, 0.5, 4.8, 0.5);
        }
        Icon::Summary => {
            for (x, y) in [(-6.5, -5.5), (1.0, -5.5), (-6.5, 1.0), (1.0, 1.0)] {
                p.rect_stroke(r(x, y, x + 5.5, y + 4.5), 1.0, s, StrokeKind::Middle);
            }
        }
        Icon::Inspector => {
            line(-6.0, -4.0, 6.0, -4.0);
            line(-6.0, 0.0, 6.0, 0.0);
            line(-6.0, 4.0, 2.0, 4.0);
        }
    }
}

/// A square toolbar button with an icon; lit when `on`.
pub fn tool_button(ui: &mut Ui, rect: Rect, icon: Icon, on: bool, tip: &str, id: Id) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::CLICK);
    let fill = if on {
        t::CHIP_ON
    } else if resp.hovered() {
        t::HOVER
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 5.0, fill);
    draw_icon(ui, rect, icon, if on || resp.hovered() { t::TEXT } else { t::TEXT_DIM });
    resp.on_hover_text(tip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::csv::CsvTable;

    fn table(text: &str) -> Arc<dyn Table> {
        Arc::new(CsvTable::from_text(text.to_string(), b';', "UTF-8"))
    }

    fn wait(hub: &mut Hub, ctx: &egui::Context, path: &Path, t: &Arc<dyn Table>) {
        for _ in 0..400 {
            hub.update(ctx, path, "s", t, t, false);
            if !hub.busy(path, "s") {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the report never came");
    }

    #[test]
    fn opens_what_the_person_chose_unless_there_is_little_to_say() {
        let ctx = egui::Context::default();
        let mut hub = Hub::default();
        let mut text = String::from("cidade;preco\n");
        for i in 0..200 {
            text.push_str(&format!("{};{}\n", ["São Paulo", "Campinas", "Santos"][i % 3], 1000 + i * 7));
        }
        let rich = table(&text);
        let a = Path::new("/tmp/a.csv");
        wait(&mut hub, &ctx, a, &rich);
        assert_eq!(hub.auto_open(a, "s", OnOpen::Summary), Some(OnOpen::Summary));
        assert!(hub.summary(a));
        assert_eq!(hub.auto_open(a, "s", OnOpen::Summary), None, "only once");

        let mut text = String::from("nome;email\n");
        for i in 0..50 {
            text.push_str(&format!("Pessoa {i};p{i}@x.com\n"));
        }
        let poor = table(&text);
        let b = Path::new("/tmp/b.csv");
        wait(&mut hub, &ctx, b, &poor);
        assert_eq!(hub.auto_open(b, "s", OnOpen::Strip), None);
        assert!(!hub.strip(b), "a list of contacts opens nothing by itself");
    }

    #[test]
    fn redoes_the_report_when_the_header_is_set() {
        let ctx = egui::Context::default();
        let mut hub = Hub::default();
        let mut text = String::new();
        for i in 0..60 {
            text.push_str(&format!("{};{}\n", 10 + i, 200 + i * 3));
        }
        let tb = table(&text);
        let p = Path::new("/tmp/c.csv");
        wait(&mut hub, &ctx, p, &tb);
        let key = (p.to_path_buf(), "s".to_string());
        let r = hub.sheets[&key].whole.as_ref().and_then(|r| r.report.clone()).expect("report");
        assert_eq!(r.header, None);
        hub.sheets.get_mut(&key).expect("sheet").header = Some(Some(0));
        wait(&mut hub, &ctx, p, &tb);
        let r = hub.sheets[&key].whole.as_ref().and_then(|r| r.report.clone()).expect("report");
        assert_eq!((r.header, r.header_given, r.rows), (Some(0), true, 59));
    }

    #[test]
    fn says_which_cards_leave_with_a_filter() {
        let city = |i: usize| ["São Paulo", "São Paulo", "Campinas", "Santos", "São Paulo", "Campinas"][i % 6];
        let price = |i: usize| match city(i) {
            "São Paulo" => 900_000 + (i * 7919) % 400_000,
            "Campinas" => 500_000 + (i * 7919) % 200_000,
            _ => 350_000 + (i * 7919) % 150_000,
        };
        let mut text = String::from("cidade;tipo;preco\n");
        for i in 0..300 {
            text.push_str(&format!("{};{};{}\n", city(i), ["Casa", "Apto", "Apto"][i % 3], price(i)));
        }
        let all = table(&text);
        let whole = insights::analyze(&*all, &insights::Options::default());
        let mut only = String::from("cidade;tipo;preco\n");
        for i in (0..300).filter(|&i| city(i) == "Campinas") {
            only.push_str(&format!("Campinas;{};{}\n", ["Casa", "Apto", "Apto"][i % 3], price(i)));
        }
        let part = insights::analyze(&*table(&only), &insights::Options::default());
        let note = gone_note(&part, &whole).expect("note");
        assert!(note.ends_with("com o filtro só resta um valor de cidade."), "{note}");
    }
}
