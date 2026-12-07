//! The window: tabs, cell bar, filter bar, status bar, find bar, inspector,
//! overlays and keyboard commands.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Event, FontId, Frame, Id, Key, LayerId, Layout,
    Margin, Modifiers, Order, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui,
    UiBuilder, ViewportCommand, pos2,
    text::{LayoutJob, TextWrapping},
    vec2,
};

use crate::colmenu;
use crate::data::{self, LoadMsg, Loader, Matcher, Stats};
use crate::grid::{self, Full, GridOpts, SheetView};
use crate::insights_view::{self as iv, OnOpen};
use crate::query::{self, Filter, Query, Sort, Stage};
use crate::search::{Search, SearchKey};
use crate::theme as t;
use crate::util::{self, Goto, col_name, fmt_int};

const DEFAULT_FONT: f32 = 13.0;
/// Files above this size are not reloaded automatically when they change.
const AUTO_RELOAD_MAX: u64 = 200 * 1024 * 1024;
/// Width of the insights' and inspector's buttons in the title bar.
const TOOLS_W: f32 = 4.0 * 26.0 + 3.0 * 2.0 + 9.0 + 16.0;

static CTX: OnceLock<egui::Context> = OnceLock::new();

/// Lets code outside the UI (the macOS open-file handler) wake the app.
pub fn set_global_ctx(ctx: egui::Context) {
    let _ = CTX.set(ctx);
}

pub fn wake() {
    if let Some(ctx) = CTX.get() {
        ctx.request_repaint();
    }
}

fn find_id() -> Id {
    Id::unique("grid.find")
}
fn goto_id() -> Id {
    Id::unique("grid.goto")
}
fn palette_id() -> Id {
    Id::unique("grid.palette")
}
fn cellbar_id() -> Id {
    Id::unique("grid.cellbar")
}
fn cellview_id() -> Id {
    Id::unique("grid.cellview")
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Settings {
    font_size: f32,
    inspector: bool,
    recent: Vec<PathBuf>,
    /// What of the insights opens by itself with a new file.
    insights_on_open: OnOpen,
}

impl Default for Settings {
    fn default() -> Self {
        Self { font_size: DEFAULT_FONT, inspector: false, recent: Vec::new(), insights_on_open: OnOpen::default() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Cmd {
    Open,
    Close,
    Reopen,
    Reload,
    NextTab,
    PrevTab,
    Tab(usize),
    NextSheet,
    PrevSheet,
    Find,
    FindNext,
    FindPrev,
    ToggleCase,
    ToggleRegex,
    Goto,
    Columns,
    Commands,
    Inspector,
    Freeze,
    AutofitAll,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Escape,
    Accept,
    AcceptAlt,
    ListUp,
    ListDown,
    Move(isize, isize, bool),
    Edge(isize, isize, bool),
    Jump(isize, isize, bool),
    Page(isize, bool),
    DocStart(bool),
    DocEnd(bool),
    SelectAll,
    Copy,
    OpenCell,
    CopyPath,
    Reveal,
    SortAsc,
    SortDesc,
    FilterColumn,
    FilterByCell,
    ExcludeCell,
    ClearColumnFilter,
    ClearFilters,
    InsightsStrip,
    InsightsPanel,
    InsightsSummary,
    InsightsColumn,
    InsightsOnOpen(OnOpen),
}

const COMMANDS: &[(&str, &str, Cmd)] = &[
    ("Abrir arquivo…", "⌘O", Cmd::Open),
    ("Fechar aba", "⌘W", Cmd::Close),
    ("Reabrir aba fechada", "⇧⌘T", Cmd::Reopen),
    ("Recarregar arquivo", "⌘R", Cmd::Reload),
    ("Buscar", "⌘F", Cmd::Find),
    ("Próximo resultado", "⌘G", Cmd::FindNext),
    ("Resultado anterior", "⇧⌘G", Cmd::FindPrev),
    ("Ir para linha ou célula", "⌃G", Cmd::Goto),
    ("Ir para coluna", "⌘P", Cmd::Columns),
    ("Filtrar coluna…", "⇧⌘F", Cmd::FilterColumn),
    ("Filtrar pelo valor da célula", "⌥⌘F", Cmd::FilterByCell),
    ("Ocultar o valor da célula", "", Cmd::ExcludeCell),
    ("Limpar filtro da coluna", "", Cmd::ClearColumnFilter),
    ("Ordenar pela coluna, crescente (A→Z)", "⌥⌘↑", Cmd::SortAsc),
    ("Ordenar pela coluna, decrescente (Z→A)", "⌥⌘↓", Cmd::SortDesc),
    ("Limpar filtros e ordenação", "⇧⌘L", Cmd::ClearFilters),
    ("Ver célula inteira", "Espaço", Cmd::OpenCell),
    ("Copiar seleção", "⌘C", Cmd::Copy),
    ("Selecionar tudo", "⌘A", Cmd::SelectAll),
    ("Mostrar ou ocultar inspetor da linha", "⌘I", Cmd::Inspector),
    ("Insights: faixa sobre a grade", "⌥⌘I", Cmd::InsightsStrip),
    ("Insights: painel lateral", "⇧⌘I", Cmd::InsightsPanel),
    ("Insights: Resumo do arquivo", "⌃⌘I", Cmd::InsightsSummary),
    ("Insights da coluna do cursor", "", Cmd::InsightsColumn),
    ("Insights ao abrir um arquivo: mostrar a faixa", "", Cmd::InsightsOnOpen(OnOpen::Strip)),
    ("Insights ao abrir um arquivo: abrir o painel", "", Cmd::InsightsOnOpen(OnOpen::Panel)),
    ("Insights ao abrir um arquivo: abrir o Resumo", "", Cmd::InsightsOnOpen(OnOpen::Summary)),
    ("Insights ao abrir um arquivo: não mostrar nada", "", Cmd::InsightsOnOpen(OnOpen::Nothing)),
    ("Congelar ou descongelar painéis", "⇧⌘H", Cmd::Freeze),
    ("Ajustar largura das colunas", "", Cmd::AutofitAll),
    ("Aumentar fonte", "⌘+", Cmd::ZoomIn),
    ("Diminuir fonte", "⌘−", Cmd::ZoomOut),
    ("Fonte no tamanho padrão", "⌘0", Cmd::ZoomReset),
    ("Próxima aba", "⇧⌘]", Cmd::NextTab),
    ("Aba anterior", "⇧⌘[", Cmd::PrevTab),
    ("Próxima planilha", "⌥⌘→", Cmd::NextSheet),
    ("Planilha anterior", "⌥⌘←", Cmd::PrevSheet),
    ("Busca: diferenciar maiúsculas", "⌥⌘C", Cmd::ToggleCase),
    ("Busca: expressão regular", "⌥⌘R", Cmd::ToggleRegex),
    ("Copiar caminho do arquivo", "", Cmd::CopyPath),
    ("Mostrar no Finder", "", Cmd::Reveal),
];

const SHORTCUTS: &[(&str, &str)] = &[
    ("⌘P", "ir para coluna"),
    ("⌃G", "ir para linha ou célula"),
    ("⌘F", "buscar"),
    ("⇧⌘F", "filtrar a coluna"),
    ("⌥⌘↑ ⌥⌘↓", "ordenar pela coluna"),
    ("Espaço", "ver a célula inteira"),
    ("⌘I", "inspetor da linha"),
    ("⌥⌘I", "insights: faixa sobre a grade"),
    ("⇧⌘I", "insights: painel lateral"),
    ("⌃⌘I", "insights: Resumo do arquivo"),
    ("⇧⌘H", "congelar painéis no cursor"),
    ("⌥ + setas", "pular blocos de dados"),
    ("⇧⌘P", "todos os comandos"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overlay {
    None,
    Goto,
    Columns,
    Commands,
    Cell,
    Filter,
}

#[derive(Debug, Clone, Copy)]
enum StripAction {
    Edit(usize),
    Remove(usize),
    FlipSort,
    RemoveSort,
    ClearAll,
}

#[derive(Debug, Clone, Copy)]
enum PalAction {
    Cmd(Cmd),
    Col(usize),
    Sheet(usize),
    Tab(usize),
}

struct PalItem {
    label: String,
    detail: String,
    action: PalAction,
}

/// One open file.
struct Doc {
    path: PathBuf,
    name: String,
    sheets: Vec<SheetView>,
    active: usize,
    loader: Option<Loader>,
    failed: Option<String>,
    size: u64,
    mtime: Option<SystemTime>,
    /// A reload keeps the existing views until new data arrives.
    reloading: bool,
    /// Changed on disk but too big to reload automatically.
    stale: bool,
    last_check: Instant,
}

impl Doc {
    fn open(path: PathBuf, ctx: &egui::Context) -> Self {
        let meta = std::fs::metadata(&path).ok();
        Self {
            name: file_name(&path),
            loader: Some(data::spawn_load(path.clone(), ctx.clone())),
            path,
            sheets: Vec::new(),
            active: 0,
            failed: None,
            size: meta.as_ref().map_or(0, |m| m.len()),
            mtime: meta.and_then(|m| m.modified().ok()),
            reloading: false,
            stale: false,
            last_check: Instant::now(),
        }
    }

    fn sheet(&self) -> Option<&SheetView> {
        self.sheets.get(self.active)
    }

    fn sheet_mut(&mut self) -> Option<&mut SheetView> {
        self.sheets.get_mut(self.active)
    }

    fn loading(&self) -> bool {
        self.loader.is_some()
    }

    fn cancel(&self) {
        if let Some(l) = &self.loader {
            l.progress.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn reload(&mut self, ctx: &egui::Context) {
        self.cancel();
        if let Ok(meta) = std::fs::metadata(&self.path) {
            self.size = meta.len();
            self.mtime = meta.modified().ok();
        }
        self.failed = None;
        self.stale = false;
        self.reloading = !self.sheets.is_empty();
        self.loader = Some(data::spawn_load(self.path.clone(), ctx.clone()));
    }

    /// Applies loader messages that have arrived.
    fn poll(&mut self) {
        let Some(loader) = &self.loader else { return };
        let mut finished = false;
        loop {
            match loader.rx.try_recv() {
                Ok(LoadMsg::Sheets(names)) => {
                    if self.reloading {
                        let mut old = std::mem::take(&mut self.sheets);
                        let active_name = old.get(self.active).map(|s| s.name.clone());
                        self.sheets = names
                            .into_iter()
                            .map(|n| match old.iter().position(|s| s.name == n) {
                                Some(i) => old.swap_remove(i),
                                None => SheetView::new(n),
                            })
                            .collect();
                        self.active = active_name
                            .and_then(|n| self.sheets.iter().position(|s| s.name == n))
                            .unwrap_or(0);
                    } else {
                        self.sheets = names.into_iter().map(SheetView::new).collect();
                        self.active = 0;
                    }
                }
                Ok(LoadMsg::Sheet { index, table, widths, frozen_rows }) => {
                    if let Some(v) = self.sheets.get_mut(index) {
                        v.set_table(table, widths, frozen_rows);
                    }
                }
                Ok(LoadMsg::Widths { index, widths }) => {
                    if let Some(v) = self.sheets.get_mut(index) {
                        v.widen(&widths);
                    }
                }
                Ok(LoadMsg::SheetError { index, error }) => {
                    if let Some(v) = self.sheets.get_mut(index) {
                        v.error = Some(error);
                    }
                }
                Ok(LoadMsg::Failed(e)) => self.failed = Some(e),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    finished = true;
                    break;
                }
            }
        }
        if finished {
            self.loader = None;
            self.reloading = false;
        }
    }
}

#[derive(Default)]
struct StatsJob {
    key: Option<(usize, (usize, usize, usize, usize))>,
    cancel: Arc<AtomicBool>,
    slot: Arc<Mutex<Option<Stats>>>,
    /// Rows summed so far, of `rows`.
    done: Arc<AtomicUsize>,
    rows: usize,
}

enum SelStats {
    Ready(Stats),
    Running(f32),
    /// Waiting for the row count to settle.
    Waiting,
}

type MatcherCache = (String, bool, bool, Result<Arc<Matcher>, String>);

pub struct GridApp {
    docs: Vec<Doc>,
    active: usize,
    settings: Settings,
    closed: Vec<PathBuf>,
    pending: Vec<Cmd>,
    overlay: Overlay,
    /// Text field to focus once it is drawn.
    focus: Option<Id>,
    find_open: bool,
    find_query: String,
    find_case: bool,
    find_regex: bool,
    find_origin: (usize, usize),
    jump_on_results: bool,
    matcher: Option<MatcherCache>,
    goto_text: String,
    /// The column menu (filter and sort), when open. The grid previews it
    /// live; Cancelar or esc put the query back as it was.
    menu: Option<colmenu::Menu>,
    /// The tab and sheet the menu is on.
    menu_at: (usize, usize),
    /// Where the menu hangs from (the column's header), from the last frame.
    menu_anchor: Option<Rect>,
    pal_query: String,
    pal_last_query: String,
    pal_sel: usize,
    pal_scroll: bool,
    toast: Option<(String, Instant)>,
    stats: StatsJob,
    insp_col: Option<usize>,
    /// Quick insights of the open files, and which of their views show.
    hub: iv::Hub,
    title: String,
    snapshot: Option<Snapshot>,
}

/// Development hook. `GRID_SNAPSHOT=/path/out.rgba grid files…` waits for the
/// files to load, runs the comma-separated steps in `GRID_STEPS` (e.g.
/// `goto=C40,inspector,find=São`, or `goto=C2,filter=>1000,sort=desc,menu`),
/// waits for filters to finish, saves the window as raw RGBA (a "W H\n"
/// header, then pixels) and quits. `GRID_SNAP_DELAY=secs` waits that long
/// after the steps; `GRID_SNAP_EARLY=1` does not wait for indexing to end.
struct Snapshot {
    path: PathBuf,
    steps: String,
    frames: u32,
    stepped: Option<Instant>,
    shot: bool,
    /// Show the grid's context menu.
    menu: bool,
}

impl GridApp {
    fn drive_snapshot(&mut self, ctx: &egui::Context) {
        let Some(snap) = &mut self.snapshot else { return };
        ctx.request_repaint();
        let early = std::env::var_os("GRID_SNAP_EARLY").is_some();
        let waiting = self.docs.iter().any(|d| {
            (d.loading() && (!early || d.sheets.is_empty()))
                || d.sheet().is_some_and(|s| s.table.is_none() && s.error.is_none())
        });
        if waiting {
            return;
        }
        snap.frames += 1;
        let (frames, steps, path) = (snap.frames, snap.steps.clone(), snap.path.clone());
        if frames == 2 {
            for step in steps.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let (name, arg) = step.split_once('=').unwrap_or((step, ""));
                match name {
                    "find" => {
                        self.open_find();
                        self.find_query = arg.to_string();
                    }
                    "goto" => {
                        self.goto_text = arg.to_string();
                        self.overlay = Overlay::Goto;
                        self.accept_goto();
                    }
                    "tab" => self.active = arg.parse().unwrap_or(0),
                    "sheet" => {
                        if let Some(d) = self.doc_mut() {
                            d.active = arg.parse().unwrap_or(0);
                        }
                    }
                    "extend" => {
                        if let Some(Goto::Cell(r, c)) = util::parse_goto(arg)
                            && let Some(v) = self.view_mut()
                        {
                            v.go(r, c, true);
                        }
                    }
                    "columns" => {
                        self.exec(Cmd::Columns, ctx);
                        self.pal_query = arg.to_string();
                    }
                    "commands" => self.exec(Cmd::Commands, ctx),
                    "goto-open" => self.exec(Cmd::Goto, ctx),
                    "inspector" => self.settings.inspector = true,
                    "cell" => self.exec(Cmd::OpenCell, ctx),
                    "freeze" => self.exec(Cmd::Freeze, ctx),
                    "zoom" => self.exec(Cmd::ZoomIn, ctx),
                    "next" => self.exec(Cmd::FindNext, ctx),
                    "column" => {
                        if let Some(v) = self.view_mut() {
                            v.full = Some(grid::Full::Cols);
                        }
                    }
                    "sort" => self.exec(if arg == "desc" { Cmd::SortDesc } else { Cmd::SortAsc }, ctx),
                    "filter" | "filter-open" => {
                        self.exec(Cmd::FilterColumn, ctx);
                        if let Some(m) = &mut self.menu {
                            m.set_expr(arg);
                        }
                        self.preview_menu();
                        if name == "filter" {
                            self.commit_menu();
                        }
                    }
                    "colmenu" => {
                        if self.menu.is_none() {
                            self.exec(Cmd::FilterColumn, ctx);
                        }
                    }
                    "uncheck" | "only" | "op" | "a" | "b" | "apply" => {
                        if let Some(m) = &mut self.menu {
                            match name {
                                "uncheck" => m.toggle_value(arg),
                                "only" => m.only_values(&arg.split('|').collect::<Vec<_>>()),
                                "op" => {
                                    if let Some(op) = colmenu::Op::by_name(arg) {
                                        m.op = op;
                                        m.dirty = true;
                                    }
                                }
                                "a" => {
                                    m.a = arg.to_string();
                                    m.dirty = true;
                                }
                                "b" => {
                                    m.b = arg.to_string();
                                    m.dirty = true;
                                }
                                _ => {}
                            }
                        }
                        self.preview_menu();
                        if name == "apply" {
                            self.commit_menu();
                        }
                    }
                    "cellfilter" => self.exec(Cmd::FilterByCell, ctx),
                    "exclude" => self.exec(Cmd::ExcludeCell, ctx),
                    "clear" => self.exec(Cmd::ClearFilters, ctx),
                    "menu" => {
                        if let Some(s) = &mut self.snapshot {
                            s.menu = true;
                        }
                    }
                    "strip" => self.insights_act(iv::Action::Strip(true), ctx),
                    "panel" => self.insights_act(iv::Action::Panel(true), ctx),
                    "summary" => self.insights_act(iv::Action::Summary(true), ctx),
                    "colinsights" => self.exec(Cmd::InsightsColumn, ctx),
                    "noinsights" => self.settings.insights_on_open = OnOpen::Nothing,
                    "header" => {
                        if let Some(d) = self.docs.get(self.active)
                            && let Some(v) = d.sheet()
                        {
                            let h = arg.parse::<usize>().ok().map(|n| n.saturating_sub(1));
                            self.hub.set_header(&d.path, &v.name, Some(h));
                        }
                    }
                    other => eprintln!("grid: unknown snapshot step {other:?}"),
                }
            }
            if let Some(snap) = &mut self.snapshot {
                snap.stepped = Some(Instant::now());
            }
        }
        let delay = std::env::var("GRID_SNAP_DELAY").ok().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
        let waited = self
            .snapshot
            .as_ref()
            .and_then(|s| s.stepped)
            .is_some_and(|t| t.elapsed().as_secs_f64() >= delay);
        let querying = self.docs.iter().any(|d| d.sheets.iter().any(|s| s.query_job.is_some()))
            || self.menu.as_ref().is_some_and(|m| m.counting())
            || (!early && self.insights_busy());
        if frames >= 30 && waited && !querying && self.snapshot.as_ref().is_some_and(|s| !s.shot) {
            if let Some(s) = &mut self.snapshot {
                s.shot = true;
            }
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                let mut out = format!("{} {}\n", img.width(), img.height()).into_bytes();
                for px in img.pixels() {
                    out.extend_from_slice(&px.to_array());
                }
                if let Err(e) = std::fs::write(&path, out) {
                    eprintln!("grid: snapshot failed: {e}");
                }
                std::process::exit(0);
            })));
        }
    }

    pub fn new(cc: &eframe::CreationContext<'_>, files: Vec<PathBuf>) -> Self {
        t::install_fonts(&cc.egui_ctx);
        t::apply(&cc.egui_ctx);
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();
        let mut app = Self {
            docs: Vec::new(),
            active: 0,
            settings,
            closed: Vec::new(),
            pending: Vec::new(),
            overlay: Overlay::None,
            focus: None,
            find_open: false,
            find_query: String::new(),
            find_case: false,
            find_regex: false,
            find_origin: (0, 0),
            jump_on_results: false,
            matcher: None,
            goto_text: String::new(),
            menu: None,
            menu_at: (0, 0),
            menu_anchor: None,
            pal_query: String::new(),
            pal_last_query: String::new(),
            pal_sel: 0,
            pal_scroll: false,
            toast: None,
            stats: StatsJob::default(),
            insp_col: None,
            hub: iv::Hub::default(),
            title: String::new(),
            snapshot: std::env::var_os("GRID_SNAPSHOT").map(|p| Snapshot {
                path: PathBuf::from(p),
                steps: std::env::var("GRID_STEPS").unwrap_or_default(),
                frames: 0,
                stepped: None,
                shot: false,
                menu: false,
            }),
        };
        for f in files {
            app.open(f, &cc.egui_ctx);
        }
        app
    }

    fn doc(&self) -> Option<&Doc> {
        self.docs.get(self.active)
    }

    fn doc_mut(&mut self) -> Option<&mut Doc> {
        self.docs.get_mut(self.active)
    }

    fn view(&self) -> Option<&SheetView> {
        self.doc()?.sheet()
    }

    fn view_mut(&mut self) -> Option<&mut SheetView> {
        self.doc_mut()?.sheet_mut()
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn open(&mut self, path: PathBuf, ctx: &egui::Context) {
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        if path.is_dir() {
            self.toast("Pastas não são suportadas — abra um arquivo");
            return;
        }
        if !path.exists() {
            self.toast(format!("Arquivo não encontrado: {}", path.display()));
            self.settings.recent.retain(|p| p != &path);
            return;
        }
        if let Some(i) = self.docs.iter().position(|d| d.path == path) {
            self.active = i;
            return;
        }
        self.docs.push(Doc::open(path.clone(), ctx));
        self.active = self.docs.len() - 1;
        self.overlay = Overlay::None;
        self.settings.recent.retain(|p| p != &path);
        self.settings.recent.insert(0, path);
        self.settings.recent.truncate(12);
    }

    fn open_dialog(&mut self, ctx: &egui::Context) {
        let mut dialog = rfd::FileDialog::new().set_title("Abrir planilha");
        let dir = self
            .doc()
            .and_then(|d| d.path.parent())
            .or_else(|| self.settings.recent.first().and_then(|p| p.parent()))
            .map(Path::to_path_buf);
        if let Some(dir) = dir {
            dialog = dialog.set_directory(dir);
        }
        if let Some(files) = dialog.pick_files() {
            for f in files {
                self.open(f, ctx);
            }
        }
    }

    fn close_tab(&mut self, i: usize, ctx: &egui::Context) {
        if i >= self.docs.len() {
            if self.docs.is_empty() {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            return;
        }
        let doc = self.docs.remove(i);
        doc.cancel();
        self.hub.forget(&doc.path);
        self.closed.push(doc.path.clone());
        if self.active > i || self.active >= self.docs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.overlay = Overlay::None;
    }

    fn exec(&mut self, cmd: Cmd, ctx: &egui::Context) {
        match cmd {
            Cmd::Open => self.open_dialog(ctx),
            Cmd::Close => self.close_tab(self.active, ctx),
            Cmd::Reopen => {
                if let Some(p) = self.closed.pop() {
                    self.open(p, ctx);
                }
            }
            Cmd::Reload => {
                if let Some(d) = self.doc_mut() {
                    d.reload(ctx);
                    self.toast("Recarregando…");
                }
            }
            Cmd::NextTab | Cmd::PrevTab => {
                let n = self.docs.len();
                if n > 0 {
                    self.active = if cmd == Cmd::NextTab {
                        (self.active + 1) % n
                    } else {
                        (self.active + n - 1) % n
                    };
                }
            }
            Cmd::Tab(i) => {
                let n = self.docs.len();
                if i == 8 && n > 0 {
                    self.active = n - 1;
                } else if i < n {
                    self.active = i;
                }
            }
            Cmd::NextSheet | Cmd::PrevSheet => {
                if let Some(d) = self.doc_mut() {
                    let n = d.sheets.len();
                    if n > 0 {
                        d.active = if cmd == Cmd::NextSheet {
                            (d.active + 1) % n
                        } else {
                            (d.active + n - 1) % n
                        };
                    }
                }
            }
            Cmd::Find => self.open_find(),
            Cmd::FindNext | Cmd::FindPrev => {
                if !self.find_open || self.find_query.is_empty() {
                    self.open_find();
                } else {
                    self.find_step(cmd == Cmd::FindNext);
                }
            }
            Cmd::ToggleCase => {
                self.find_case = !self.find_case;
                self.open_find();
            }
            Cmd::ToggleRegex => {
                self.find_regex = !self.find_regex;
                self.open_find();
            }
            Cmd::Goto => {
                if self.view().is_some_and(|v| v.table.is_some()) {
                    self.overlay = Overlay::Goto;
                    self.goto_text.clear();
                    self.focus = Some(goto_id());
                }
            }
            Cmd::Columns | Cmd::Commands => {
                self.overlay = if cmd == Cmd::Columns { Overlay::Columns } else { Overlay::Commands };
                self.pal_query.clear();
                self.pal_last_query.clear();
                self.pal_sel = 0;
                self.focus = Some(palette_id());
            }
            Cmd::Inspector => {
                // The row and the insights share the side panel, as tabs.
                let showing = self.settings.inspector && !self.hub.panel && !self.summary_on();
                self.settings.inspector = !showing;
                self.hub.panel = false;
                if self.summary_on() {
                    self.insights_act(iv::Action::Summary(false), ctx);
                }
            }
            Cmd::InsightsStrip => {
                if let Some(path) = self.doc().map(|d| d.path.clone()) {
                    let on = !self.hub.strip(&path);
                    self.insights_act(iv::Action::Strip(on), ctx);
                }
            }
            Cmd::InsightsPanel => {
                let on = !self.hub.panel;
                self.insights_act(iv::Action::Panel(on), ctx);
            }
            Cmd::InsightsSummary => {
                if let Some(path) = self.doc().map(|d| d.path.clone()) {
                    let on = !self.hub.summary(&path);
                    self.insights_act(iv::Action::Summary(on), ctx);
                }
            }
            Cmd::InsightsColumn => {
                let Some(doc) = self.doc() else { return };
                let Some(view) = doc.sheet().filter(|v| v.table.is_some()) else { return };
                let (path, sheet, col) = (doc.path.clone(), view.name.clone(), view.cur.1);
                self.insights_act(iv::Action::Panel(true), ctx);
                self.hub.set_focus(&path, &sheet, Some(col));
            }
            Cmd::InsightsOnOpen(o) => self.insights_act(iv::Action::OnOpen(o), ctx),
            Cmd::Freeze => {
                if let Some(v) = self.view_mut() {
                    v.toggle_freeze();
                    let msg = if v.frozen_rows + v.frozen_cols > 0 {
                        "Painéis congelados no cursor"
                    } else {
                        "Painéis descongelados"
                    };
                    self.toast(msg);
                }
            }
            Cmd::AutofitAll => {
                if let Some(v) = self.view_mut() {
                    v.autofit_all();
                }
            }
            Cmd::ZoomIn | Cmd::ZoomOut | Cmd::ZoomReset => {
                let f = &mut self.settings.font_size;
                *f = match cmd {
                    Cmd::ZoomIn => (*f + 1.0).min(28.0),
                    Cmd::ZoomOut => (*f - 1.0).max(9.0),
                    _ => DEFAULT_FONT,
                };
                if let Some(v) = self.view_mut() {
                    v.reveal = true;
                }
            }
            Cmd::Escape => {
                let focused = ctx.memory(|m| m.focused());
                if focused == Some(cellbar_id()) {
                    // just leave the text field
                } else if self.overlay == Overlay::Filter && egui::Popup::is_any_open(ctx) {
                    egui::Popup::close_all(ctx);
                } else if self.overlay == Overlay::Filter {
                    self.cancel_menu();
                } else if self.overlay != Overlay::None {
                    self.overlay = Overlay::None;
                } else if self.find_open && !self.summary_on() {
                    self.find_open = false;
                } else if self.summary_on() {
                    self.insights_act(iv::Action::Summary(false), ctx);
                } else if let Some(v) = self.view_mut()
                    && v.is_range() {
                        let (r, c) = v.cur;
                        v.go(r, c, false);
                    }
                if let Some(id) = focused {
                    ctx.memory_mut(|m| m.surrender_focus(id));
                }
            }
            Cmd::Accept | Cmd::AcceptAlt => match self.overlay {
                Overlay::Columns | Overlay::Commands => self.accept_palette(ctx),
                Overlay::Goto => self.accept_goto(),
                Overlay::Cell => self.overlay = Overlay::None,
                Overlay::Filter => self.commit_menu(),
                Overlay::None => {
                    if ctx.memory(|m| m.focused()) == Some(find_id()) {
                        self.find_step(cmd == Cmd::Accept);
                    }
                }
            },
            Cmd::ListUp => {
                self.pal_sel = self.pal_sel.saturating_sub(1);
                self.pal_scroll = true;
            }
            Cmd::ListDown => {
                self.pal_sel += 1;
                self.pal_scroll = true;
            }
            Cmd::Move(dr, dc, ext) => {
                if let Some(v) = self.view_mut() {
                    v.move_by(dr, dc, ext);
                }
            }
            Cmd::Edge(dr, dc, ext) => {
                if let Some(v) = self.view_mut() {
                    v.edge(dr, dc, ext);
                }
            }
            Cmd::Jump(dr, dc, ext) => {
                if let Some(v) = self.view_mut() {
                    v.jump(dr, dc, ext);
                }
            }
            Cmd::Page(dir, ext) => {
                if let Some(v) = self.view_mut() {
                    let n = v.page_rows as isize;
                    v.move_by(dir * n, 0, ext);
                }
            }
            Cmd::DocStart(ext) => {
                if let Some(v) = self.view_mut() {
                    v.go(0, 0, ext);
                }
            }
            Cmd::DocEnd(ext) => {
                if let Some(v) = self.view_mut() {
                    let (nr, nc) = v.dims();
                    v.go(nr.saturating_sub(1), nc.saturating_sub(1), ext);
                }
            }
            Cmd::SelectAll => {
                if let Some(v) = self.view_mut() {
                    v.full = Some(Full::All);
                }
            }
            Cmd::Copy => self.copy_selection(ctx),
            Cmd::OpenCell => {
                if self.overlay == Overlay::Cell {
                    self.overlay = Overlay::None;
                } else if self.view().is_some_and(|v| v.table.is_some()) {
                    self.overlay = Overlay::Cell;
                }
            }
            Cmd::CopyPath => {
                if let Some(d) = self.doc() {
                    ctx.copy_text(d.path.display().to_string());
                    self.toast("Caminho copiado");
                }
            }
            Cmd::Reveal => {
                if let Some(d) = self.doc() {
                    let _ = std::process::Command::new("open").arg("-R").arg(&d.path).spawn();
                }
            }
            Cmd::FilterColumn => {
                if self.overlay == Overlay::Filter {
                    self.commit_menu();
                } else if let Some(col) = self.view().map(|v| v.cur.1) {
                    self.open_menu(col, None, ctx);
                }
            }
            Cmd::SortAsc
            | Cmd::SortDesc
            | Cmd::FilterByCell
            | Cmd::ExcludeCell
            | Cmd::ClearColumnFilter
            | Cmd::ClearFilters => {
                if self.overlay == Overlay::Filter {
                    self.commit_menu();
                }
                match cmd {
                    Cmd::SortAsc | Cmd::SortDesc => self.sort_column(cmd == Cmd::SortDesc),
                    Cmd::FilterByCell | Cmd::ExcludeCell => self.filter_by_cell(cmd == Cmd::ExcludeCell),
                    Cmd::ClearColumnFilter => self.clear_column_filter(),
                    _ => self.clear_query(),
                }
            }
        }
    }

    // ---- filters and sort ---------------------------------------------------

    /// The header's name for column `c`, or its letter.
    fn col_label(&self, c: usize) -> String {
        self.view()
            .and_then(|v| {
                let t = v.table.as_ref()?;
                let h = v.header_row().filter(|&h| h < t.rows())?;
                Some(t.cell(h, c).text.trim().chars().take(40).collect::<String>())
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| col_name(c))
    }

    /// Runs `change` on the active sheet's query, if it has a table.
    fn change_query(&mut self, keep_cursor: bool, change: impl FnOnce(&mut Query)) {
        let Some(view) = self.view_mut() else { return };
        if view.table.is_none() {
            return;
        }
        let mut q = view.query.clone();
        change(&mut q);
        view.set_query(q, keep_cursor);
    }

    /// Sorts by the cursor's column; asking again for the same order undoes it.
    fn sort_column(&mut self, desc: bool) {
        let Some(view) = self.view() else { return };
        if view.table.is_none() {
            return;
        }
        let want = Sort { col: view.cur.1, desc };
        let undo = view.query.sort == Some(want);
        let name = self.col_label(want.col);
        // Sorting shows the top of the new order; undoing stays on the row.
        self.change_query(undo, |q| q.sort = if undo { None } else { Some(want) });
        self.toast(if undo {
            "Ordenação removida".to_string()
        } else {
            format!("Ordenado por {name}, {}", if desc { "decrescente" } else { "crescente" })
        });
    }

    /// Keeps only rows whose cell in this column equals the cursor's, or
    /// (`exclude`) hides those.
    fn filter_by_cell(&mut self, exclude: bool) {
        let Some(view) = self.view() else { return };
        let Some(table) = view.table.clone() else { return };
        let (r, col) = view.cur;
        if r < view.frozen_rows {
            self.toast("Escolha uma célula de dados, abaixo do cabeçalho");
            return;
        }
        let value = table.cell(r, col).text.trim().to_string();
        let mut expr = if exclude { query::differs_expr(&value) } else { query::equals_expr(&value) };
        // Hiding another value of a column joins the values it already hides.
        let hiding = view.query.filters.iter().rposition(|f| f.col == col).filter(|&i| {
            exclude && view.query.filters[i].as_values().is_some_and(|(only, _)| !only)
        });
        if let Some(i) = hiding {
            expr = format!("{} {expr}", view.query.filters[i].expr);
        }
        let filter = match Filter::new(col, &expr, table.decimal_comma()) {
            Ok(Some(f)) => f,
            Ok(None) => return,
            Err(e) => {
                self.toast(e);
                return;
            }
        };
        let name = self.col_label(col);
        // Hiding values one after another keeps your place.
        self.change_query(exclude, |q| match hiding {
            Some(i) if i < q.filters.len() => q.filters[i] = filter,
            _ => {
                if !exclude {
                    q.filters.retain(|f| f.col != col);
                }
                q.filters.push(filter);
            }
        });
        let shown: String = if value.is_empty() { "(vazio)".into() } else { value.chars().take(40).collect() };
        self.toast(if exclude {
            format!("Ocultando {name} = {shown}")
        } else {
            format!("Filtrando {name} = {shown}")
        });
    }

    fn clear_column_filter(&mut self) {
        let Some(col) = self.view().map(|v| v.cur.1) else { return };
        let had = self.view().is_some_and(|v| v.query.is_filtered(col));
        let name = self.col_label(col);
        self.change_query(true, |q| q.filters.retain(|f| f.col != col));
        self.toast(if had { format!("Filtro de {name} removido") } else { format!("{name} não tem filtro") });
    }

    fn clear_query(&mut self) {
        let had = self.view().is_some_and(|v| !v.query.is_empty());
        self.change_query(true, |q| *q = Query::default());
        if had {
            self.toast("Filtros e ordenação removidos");
        }
    }

    /// Opens the column menu on column `col`, on its filter `index` (or
    /// its latest filter, if it has one).
    fn open_menu(&mut self, col: usize, index: Option<usize>, ctx: &egui::Context) {
        let name = self.col_label(col);
        let at = (self.active, self.doc().map_or(0, |d| d.active));
        let Some(view) = self.view_mut() else { return };
        let (Some(source), Some(_)) = (view.source.clone(), &view.table) else { return };
        if col >= source.cols() {
            return;
        }
        let filters = &view.query.filters;
        let index = index
            .filter(|&i| filters.get(i).is_some_and(|f| f.col == col))
            .or_else(|| filters.iter().rposition(|f| f.col == col));
        if view.cur.1 != col {
            let r = view.cur.0;
            view.go(r, col, false);
        }
        let pinned = if view.query.is_empty() { view.frozen_rows } else { view.query.pinned };
        let before = view.query.clone();
        self.menu = Some(colmenu::Menu::open(col, index, before, name, source, pinned, ctx));
        self.menu_at = at;
        self.overlay = Overlay::Filter;
    }

    /// Shows in the grid what the menu asks for (sort and filter).
    fn preview_menu(&mut self) {
        let Some(menu) = &mut self.menu else { return };
        let mut q = menu.before.clone();
        q.sort = menu.sort;
        match (menu.index, menu.filter()) {
            (Some(i), Some(f)) => q.filters[i] = f,
            (Some(i), None) => {
                q.filters.remove(i);
            }
            (None, Some(f)) => q.filters.push(f),
            (None, None) => {}
        }
        if let Some(view) = self.view_mut() {
            view.set_query(q, false);
        }
    }

    fn commit_menu(&mut self) {
        self.preview_menu();
        self.menu = None;
        self.overlay = Overlay::None;
    }

    fn cancel_menu(&mut self) {
        if let Some(menu) = self.menu.take()
            && let Some(view) = self.view_mut()
        {
            view.set_query(menu.before, true);
        }
        self.overlay = Overlay::None;
    }

    /// Starts, follows and installs filter/sort work on every sheet.
    fn update_queries(&mut self, ctx: &egui::Context) {
        let mut failed = None;
        for d in &mut self.docs {
            for v in &mut d.sheets {
                if let Some(e) = v.pump_query(ctx) {
                    failed = Some(e);
                }
            }
        }
        if let Some(e) = failed {
            self.toast(e);
        }
    }

    fn open_find(&mut self) {
        self.find_open = true;
        self.focus = Some(find_id());
        self.find_origin = self.view().map_or((0, 0), |v| v.cur);
        self.jump_on_results = true;
    }

    fn find_step(&mut self, forward: bool) {
        let Some(view) = self.view_mut() else { return };
        let target = view.search.as_ref().and_then(|s| s.step(view.cur, forward, false));
        if let Some((r, c)) = target {
            view.go(r, c, false);
        }
    }

    fn accept_goto(&mut self) {
        let mut target = util::parse_goto(&self.goto_text);
        let Some(view) = self.view_mut() else { return };
        let (r, c) = view.cur;
        let row = match target {
            Some(Goto::Row(r2)) => Some(r2),
            Some(Goto::Cell(r2, _)) => Some(r2),
            _ => None,
        };
        // Row numbers are the file's; a filtered or sorted view shows them
        // elsewhere, or not at all.
        if let (Some(table), Some(r2)) = (view.table.clone(), row)
            && !view.shown.is_empty()
        {
            match table.display_row(r2) {
                Some(d) => {
                    target = match target {
                        Some(Goto::Cell(_, c2)) => Some(Goto::Cell(d, c2)),
                        _ => Some(Goto::Row(d)),
                    };
                }
                None => {
                    let msg = if r2 < table.source_rows() {
                        format!("A linha {} está oculta pelo filtro", fmt_int(r2 + 1))
                    } else {
                        format!("O arquivo tem {} linhas", fmt_int(table.source_rows()))
                    };
                    self.toast(msg);
                    return;
                }
            }
        }
        // Rows past the indexed part exist but have no number yet.
        let pending = match (&view.table, row) {
            (Some(t), Some(r2)) if r2 >= t.rows() => t.indexing(),
            _ => None,
        };
        match target {
            Some(Goto::Row(r2)) => view.go(r2, c, false),
            Some(Goto::Col(c2)) => view.go(r, c2, false),
            Some(Goto::Cell(r2, c2)) => view.go(r2, c2, false),
            None => {
                self.toast("Endereço inválido — use 120, C ou C120");
                return;
            }
        }
        if let Some(ix) = pending {
            self.toast(format!(
                "Linha ainda não indexada ({}%) — fui até a última disponível",
                (ix.fraction * 100.0) as u32
            ));
        }
        self.overlay = Overlay::None;
    }

    fn copy_selection(&mut self, ctx: &egui::Context) {
        let Some(view) = self.view() else { return };
        let Some(table) = view.table.clone() else { return };
        let (r0, c0, r1, c1) = view.selection();
        let n = (r1 - r0 + 1).saturating_mul(c1 - c0 + 1);
        if n > 5_000_000 {
            self.toast("Seleção grande demais para copiar");
            return;
        }
        let text = if n == 1 {
            table.cell(r0, c0).text.into_owned()
        } else {
            let mut s = String::new();
            for r in r0..=r1 {
                if r > r0 {
                    s.push('\n');
                }
                for (i, cell) in table.row_cells(r, c0, c1 + 1).iter().enumerate() {
                    if i > 0 {
                        s.push('\t');
                    }
                    let v: &str = &cell.text;
                    if v.contains(['\t', '\n', '\r', '"']) {
                        s.push('"');
                        s.push_str(&v.replace('"', "\"\""));
                        s.push('"');
                    } else {
                        s.push_str(v);
                    }
                }
            }
            s
        };
        ctx.copy_text(text);
        self.toast(if n == 1 {
            "Célula copiada".to_string()
        } else {
            format!("{} células copiadas", fmt_int(n))
        });
    }

    /// Keeps the active sheet's background search in step with the query.
    fn update_search(&mut self, ctx: &egui::Context) {
        if !self.find_open || self.find_query.is_empty() {
            return;
        }
        let fresh = matches!(&self.matcher, Some((q, c, r, _))
            if *q == self.find_query && *c == self.find_case && *r == self.find_regex);
        if !fresh {
            let m = Matcher::new(&self.find_query, self.find_case, self.find_regex).map(Arc::new);
            self.matcher = Some((self.find_query.clone(), self.find_case, self.find_regex, m));
            self.jump_on_results = true;
        }
        let Some((_, _, _, Ok(matcher))) = &self.matcher else { return };
        let matcher = matcher.clone();
        let (query, case_sensitive, regex) = (self.find_query.clone(), self.find_case, self.find_regex);
        let origin = self.find_origin;
        let jump = self.jump_on_results;
        let Some(view) = self.view_mut() else { return };
        let Some(table) = view.table.clone() else { return };
        let key = SearchKey {
            query,
            case_sensitive,
            regex,
            table: Arc::as_ptr(&table) as *const () as usize,
        };
        if view.search.as_ref().map(|s| &s.key) != Some(&key) {
            view.search = Some(Search::start(key, matcher, table, ctx.clone()));
        }
        let Some(search) = view.search.as_mut() else { return };
        let arrived = search.poll();
        if !search.done {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if arrived && jump {
            // Results stream in: take the first one past the cursor as soon
            // as it shows up, and wrap around only once the search is over.
            let target = match search.first_from(origin) {
                Some(p) => Some(p),
                None if search.done => search.step(origin, true, true),
                None => return,
            };
            if let Some((r, c)) = target {
                view.go(r, c, false);
            }
            self.jump_on_results = false;
        }
    }

    fn find_status(&self) -> (String, Color32) {
        if self.find_query.is_empty() {
            return (String::new(), t::TEXT_DIM);
        }
        if let Some((_, _, _, Err(_))) = &self.matcher {
            return ("expressão inválida".into(), t::ERROR);
        }
        let Some(view) = self.view() else { return (String::new(), t::TEXT_DIM) };
        let Some(s) = view.search.as_ref() else { return ("buscando…".into(), t::TEXT_DIM) };
        let m = &s.matches;
        let running = (!s.done).then(|| format!("buscando… {}%", (s.progress() * 100.0) as u32));
        if m.is_empty() {
            return (running.unwrap_or_else(|| "nenhum resultado".into()), t::TEXT_DIM);
        }
        let more = if s.truncated() || !s.done { "+" } else { "" };
        let total = format!("{}{more}", fmt_int(m.len()));
        let found = match s.index_of(view.cur) {
            Some(i) => format!("{} de {total}", fmt_int(i + 1)),
            None if m.len() == 1 && s.done => "1 resultado".into(),
            None => format!("{total} resultados"),
        };
        match running {
            Some(r) => (format!("{found}  ·  {r}"), t::TEXT),
            None => (found, t::TEXT),
        }
    }

    /// Count/sum/average of the selection; big selections run on a thread.
    fn selection_stats(&mut self, ctx: &egui::Context) -> Option<SelStats> {
        let view = self.view()?;
        if !view.is_range() {
            return None;
        }
        let table = view.table.clone()?;
        let sel = view.selection();
        let rows = sel.2 - sel.0 + 1;
        let cells = rows.saturating_mul(sel.3 - sel.1 + 1);
        // A selection of whole columns grows with every indexed row; sum it
        // once the row count settles.
        if cells > 20_000 && table.indexing().is_some() {
            self.stats.cancel.store(true, Ordering::Relaxed);
            self.stats.key = None;
            return Some(SelStats::Waiting);
        }
        let key = (Arc::as_ptr(&table) as *const () as usize, sel);
        if self.stats.key != Some(key) {
            self.stats.cancel.store(true, Ordering::Relaxed);
            let cancel = Arc::new(AtomicBool::new(false));
            let slot: Arc<Mutex<Option<Stats>>> = Arc::default();
            let done = Arc::new(AtomicUsize::new(0));
            if cells <= 20_000 {
                if let Ok(mut s) = slot.lock() {
                    *s = data::stats(&*table, sel, &cancel, &done);
                }
            } else {
                let (c2, s2, d2, ctx2) = (cancel.clone(), slot.clone(), done.clone(), ctx.clone());
                let _ = std::thread::Builder::new().name("grid-stats".into()).spawn(move || {
                    let started = Instant::now();
                    let result = data::stats(&*table, sel, &c2, &d2);
                    if std::env::var_os("GRID_DEBUG").is_some() {
                        eprintln!("grid: stats {sel:?} = {result:?} in {:.2?}", started.elapsed());
                    }
                    if let Some(r) = result {
                        if let Ok(mut s) = s2.lock() {
                            *s = Some(r);
                        }
                        ctx2.request_repaint();
                    }
                });
            }
            self.stats = StatsJob { key: Some(key), cancel, slot, done, rows };
        }
        match self.stats.slot.lock().ok().and_then(|s| *s) {
            Some(s) => Some(SelStats::Ready(s)),
            None => {
                ctx.request_repaint_after(Duration::from_millis(100));
                let f = self.stats.done.load(Ordering::Relaxed) as f32 / self.stats.rows.max(1) as f32;
                Some(SelStats::Running(f))
            }
        }
    }

    /// Reloads files that changed on disk (checked once a second).
    fn check_files(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let mut reloaded = false;
        for d in &mut self.docs {
            if d.loading() || now.duration_since(d.last_check) < Duration::from_secs(1) {
                continue;
            }
            d.last_check = now;
            let Ok(meta) = std::fs::metadata(&d.path) else { continue };
            if meta.modified().ok() == d.mtime && meta.len() == d.size {
                continue;
            }
            if meta.len() > AUTO_RELOAD_MAX {
                d.stale = true;
                d.mtime = meta.modified().ok();
                d.size = meta.len();
            } else {
                d.reload(ctx);
                reloaded = true;
            }
        }
        if reloaded {
            self.toast("Arquivo alterado no disco — recarregado");
        }
        if !self.docs.is_empty() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let title = match self.doc() {
            Some(d) => format!("{} — grid", d.name),
            None => "grid".into(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    // ---- panels -------------------------------------------------------------

    fn tab_bar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        let bg = ui.interact(rect, Id::unique("tabbar.bg"), Sense::CLICK | Sense::DRAG);
        if bg.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if bg.double_clicked() {
            let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        }
        let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        // Room for the traffic lights.
        let left = rect.left() + if fullscreen { 10.0 } else { 80.0 };
        let n = self.docs.len().max(1) as f32;
        let tools = self.view().is_some_and(|v| v.table.is_some());
        let tools_w = if tools { TOOLS_W } else { 0.0 };
        let tab_w = ((rect.right() - left - 44.0 - tools_w) / n).clamp(72.0, 220.0);
        let painter = ui.painter().clone();
        let font = FontId::proportional(12.5);
        let mut x = left;
        let mut activate = None;
        let mut close = None;
        for (i, doc) in self.docs.iter().enumerate() {
            let tab = Rect::from_min_max(pos2(x, rect.top() + 6.0), pos2(x + tab_w, rect.bottom()));
            let resp = ui.interact(tab, Id::unique(("tab", i)), Sense::CLICK);
            let close_rect = Rect::from_center_size(pos2(tab.right() - 14.0, tab.center().y), vec2(16.0, 16.0));
            let close_resp = ui.interact(close_rect, Id::unique(("tab.close", i)), Sense::CLICK);
            let active = i == self.active;
            let hovered = resp.hovered() || close_resp.hovered();
            let fill = if active {
                t::TAB_ACTIVE
            } else if hovered {
                t::HOVER
            } else {
                Color32::TRANSPARENT
            };
            painter.rect_filled(tab, CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, fill);
            let color = if active { t::TEXT } else { t::TEXT_DIM };
            let mut job = LayoutJob::simple_singleline(doc.name.clone(), font.clone(), color);
            job.wrap = TextWrapping {
                max_width: (tab_w - 40.0).max(10.0),
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = painter.layout_job(job);
            painter.galley(pos2(tab.left() + 12.0, tab.center().y - galley.size().y / 2.0), galley, color);
            if doc.loading() && !hovered {
                painter.circle_filled(close_rect.center(), 3.0, t::ACCENT);
            } else if doc.stale && !hovered {
                painter.circle_filled(close_rect.center(), 3.0, t::NUMBER);
            } else if active || hovered {
                if close_resp.hovered() {
                    painter.rect_filled(close_rect, 3.0, t::HOVER);
                }
                painter.text(close_rect.center(), Align2::CENTER_CENTER, "×", FontId::proportional(14.0), t::TEXT_DIM);
            }
            if close_resp.clicked() || resp.middle_clicked() {
                close = Some(i);
            } else if resp.clicked() {
                activate = Some(i);
            }
            let _ = resp.on_hover_text(doc.path.display().to_string());
            x += tab_w + 2.0;
        }
        let plus = Rect::from_min_size(pos2(x + 4.0, rect.top() + 8.0), vec2(24.0, rect.height() - 12.0));
        let plus_resp = ui.interact(plus, Id::unique("tab.plus"), Sense::CLICK);
        if plus_resp.hovered() {
            painter.rect_filled(plus, 4.0, t::HOVER);
        }
        painter.text(plus.center(), Align2::CENTER_CENTER, "+", FontId::proportional(16.0), t::TEXT_DIM);
        if plus_resp.on_hover_text("Abrir arquivo  ⌘O").clicked() {
            self.pending.push(Cmd::Open);
            ctx.request_repaint();
        }
        if tools {
            self.title_tools(ui, rect);
        }
        if let Some(i) = activate {
            self.active = i;
        }
        if let Some(i) = close {
            self.close_tab(i, &ctx);
        }
    }

    fn cell_bar(&mut self, ui: &mut Ui) {
        let Some(view) = self.view() else { return };
        let Some(table) = view.table.clone() else { return };
        let (r, c) = view.cur;
        let (r0, c0, r1, c1) = view.selection();
        let line = |r: usize| table.source_row(r) + 1;
        let addr = if view.is_range() {
            format!("{}{}:{}{}", col_name(c0), line(r0), col_name(c1), line(r1))
        } else {
            format!("{}{}", col_name(c), line(r))
        };
        let header = view
            .header_row()
            .filter(|&h| h != r)
            .map(|h| table.cell(h, c).text.trim().chars().take(40).collect::<String>())
            .filter(|s| !s.is_empty());
        let value = table.cell(r, c).text.replace('\r', "").replace('\n', " ↵ ");
        ui.horizontal_centered(|ui| {
            ui.add_space(12.0);
            let (rect, _) = ui.allocate_exact_size(vec2(110.0, 20.0), Sense::hover());
            ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, addr, FontId::monospace(12.5), t::ACCENT);
            if let Some(h) = header {
                ui.label(RichText::new(h).size(12.0).color(t::TEXT_DIM));
                ui.add_space(4.0);
            }
            let mut shown: &str = &value;
            ui.add(
                TextEdit::singleline(&mut shown)
                    .id(cellbar_id())
                    .frame(Frame::NONE)
                    .desired_width(f32::INFINITY)
                    .font(FontId::monospace(13.0)),
            );
        });
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let stats = self.selection_stats(&ctx);
        let toast_for = Duration::from_millis(2500);
        let toast = match &self.toast {
            Some((msg, at)) if at.elapsed() < toast_for => {
                ctx.request_repaint_after(toast_for.saturating_sub(at.elapsed()));
                Some(msg.clone())
            }
            _ => None,
        };
        let mut switch_sheet = None;
        let mut to_summary = None;
        ui.horizontal_centered(|ui| {
            ui.add_space(8.0);
            if let Some(doc) = self.doc() {
                // "Resumo" and the data: its sheets, or "Dados".
                let ready = doc.sheet().is_some_and(|v| v.table.is_some());
                let summary = ready && self.hub.summary(&doc.path);
                if ready {
                    // A workbook may have a sheet of its own called "Resumo".
                    let clash = doc.sheets.iter().any(|s| util::fold(s.name.trim()) == "resumo");
                    let label = if clash { "Resumo (insights)" } else { "Resumo" };
                    if chip(ui, label, summary).on_hover_text("Resumo do arquivo  ⌃⌘I").clicked() {
                        to_summary = Some(true);
                    }
                    if doc.sheets.len() <= 1 && chip(ui, "Dados", !summary).on_hover_text("A grade  ⏎").clicked() {
                        to_summary = Some(false);
                    }
                    if doc.sheets.len() > 1 {
                        let (r, _) = ui.allocate_exact_size(vec2(9.0, 14.0), Sense::hover());
                        ui.painter().vline(r.center().x, r.y_range(), Stroke::new(1.0, t::LINE_STRONG));
                    }
                }
                if doc.sheets.len() > 1 {
                    for (i, s) in doc.sheets.iter().enumerate() {
                        let label = if s.error.is_some() { format!("{} ⚠", s.name) } else { s.name.clone() };
                        if chip(ui, &label, i == doc.active && !summary).clicked() {
                            switch_sheet = Some(i);
                        }
                    }
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                let dim = |s: String| RichText::new(s).size(11.5).color(t::TEXT_DIM);
                if let Some(doc) = self.doc() {
                    ui.label(dim(util::fmt_bytes(doc.size)));
                    if let Some(view) = doc.sheet()
                        && let Some(table) = view.table.as_ref()
                    {
                        let info = table.info();
                        if !info.is_empty() {
                            ui.add_space(6.0);
                            ui.label(dim(info));
                        }
                        ui.add_space(6.0);
                        let ix = table.indexing();
                        let more = if ix.is_some() { "+" } else { "" };
                        let cols = fmt_int(table.cols());
                        match view_rows(view) {
                            Some(rows) => {
                                ui.label(RichText::new(format!("{rows} × {cols} colunas")).size(11.5).color(t::TEXT))
                            }
                            None => ui.label(dim(format!("{}{more} linhas × {cols} colunas", fmt_int(table.rows())))),
                        };
                        if let Some(stage) = stage_text(view) {
                            ui.add_space(6.0);
                            ui.label(RichText::new(stage).size(11.5).color(t::ACCENT));
                        }
                        if let Some(ix) = ix {
                            ui.add_space(6.0);
                            let label = format!("indexando {}%", (ix.fraction * 100.0) as u32);
                            ui.label(RichText::new(label).size(11.5).color(t::ACCENT)).on_hover_text(format!(
                                "Contando as linhas do arquivo; dá para navegar enquanto isso. Estimativa: {} linhas",
                                fmt_int(ix.estimated_rows)
                            ));
                        }
                    }
                    if doc.stale {
                        ui.add_space(6.0);
                        ui.label(RichText::new("alterado no disco — ⌘R recarrega").size(11.5).color(t::NUMBER));
                    }
                }
                match stats {
                    Some(SelStats::Ready(s)) => {
                        let mut parts = vec![format!("Cont {}", fmt_int(s.filled))];
                        if s.numeric > 0 {
                            parts.push(format!("Soma {}", util::fmt_num(s.sum)));
                            parts.push(format!("Média {}", util::fmt_num(s.sum / s.numeric as f64)));
                        }
                        ui.add_space(10.0);
                        ui.label(RichText::new(parts.join("    ")).size(11.5).color(t::TEXT));
                    }
                    Some(SelStats::Running(f)) => {
                        ui.add_space(10.0);
                        ui.label(dim(format!("somando… {}%", (f * 100.0) as u32)));
                    }
                    Some(SelStats::Waiting) => {
                        ui.add_space(10.0);
                        ui.label(dim("soma ao fim da indexação".into()));
                    }
                    None => {}
                }
                if let Some(msg) = toast {
                    ui.add_space(10.0);
                    ui.label(RichText::new(msg).size(11.5).color(t::ACCENT));
                }
            });
        });
        if let Some(i) = switch_sheet
            && let Some(d) = self.doc_mut() {
                d.active = i;
                to_summary = Some(false);
            }
        if let Some(on) = to_summary {
            self.insights_act(iv::Action::Summary(on), &ctx);
        }
    }

    fn find_bar(&mut self, ui: &mut Ui) {
        let (status, status_color) = self.find_status();
        let mut cmds = Vec::new();
        ui.horizontal_centered(|ui| {
            ui.add_space(12.0);
            ui.label(RichText::new("Buscar").size(12.0).color(t::TEXT_DIM));
            let resp = ui.add(
                TextEdit::singleline(&mut self.find_query)
                    .id(find_id())
                    .hint_text("texto ou expressão")
                    .desired_width(300.0)
                    .font(FontId::monospace(13.0)),
            );
            if self.focus == Some(find_id()) {
                resp.request_focus();
                self.focus = None;
            }
            if chip(ui, "Aa", self.find_case).on_hover_text("Diferenciar maiúsculas  ⌥⌘C").clicked() {
                self.find_case = !self.find_case;
                self.focus = Some(find_id());
            }
            if chip(ui, ".*", self.find_regex).on_hover_text("Expressão regular  ⌥⌘R").clicked() {
                self.find_regex = !self.find_regex;
                self.focus = Some(find_id());
            }
            ui.add_space(6.0);
            ui.label(RichText::new(status).size(12.0).color(status_color));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                if chip(ui, "×", false).on_hover_text("Fechar  esc").clicked() {
                    self.find_open = false;
                }
                if chip(ui, "↓", false).on_hover_text("Próximo  ↩  ⌘G").clicked() {
                    cmds.push(Cmd::FindNext);
                }
                if chip(ui, "↑", false).on_hover_text("Anterior  ⇧↩  ⇧⌘G").clicked() {
                    cmds.push(Cmd::FindPrev);
                }
            });
        });
        let ctx = ui.ctx().clone();
        for c in cmds {
            self.exec(c, &ctx);
        }
    }

    fn inspector(&mut self, ui: &mut Ui) {
        let Some(view) = self.view() else { return };
        let Some(table) = view.table.clone() else { return };
        let (r, cur_c) = view.cur;
        let follow = self.insp_col != Some(cur_c);
        let names = data::header_names(&*table, view.header_row());
        let ncols = table.cols().min(5000);
        let cells = table.row_cells(r, 0, ncols);
        let mut clicked = None;
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let line = fmt_int(table.source_row(r) + 1);
            ui.label(RichText::new(format!("Linha {line}")).size(14.0).color(t::TEXT));
            ui.label(RichText::new(format!("de {}", fmt_int(table.source_rows()))).size(12.0).color(t::TEXT_DIM));
        });
        ui.add_space(8.0);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for (c, cell) in cells.iter().enumerate() {
                let selected = c == cur_c;
                let inner = ui.scope(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(col_name(c)).monospace().size(10.5).color(t::TEXT_FAINT));
                        let name_color = if selected { t::ACCENT } else { t::TEXT_DIM };
                        ui.label(RichText::new(names[c].as_str()).size(11.5).color(name_color));
                    });
                    let (text, color) = if cell.text.is_empty() {
                        ("—".to_string(), t::TEXT_FAINT)
                    } else {
                        (cell.text.chars().take(4000).collect(), t::kind_color(cell.kind))
                    };
                    ui.add(egui::Label::new(RichText::new(text).monospace().size(12.5).color(color)).wrap());
                });
                let rect = inner.response.rect;
                if selected {
                    ui.painter().vline(rect.left() - 6.0, rect.y_range(), Stroke::new(2.0, t::ACCENT));
                    if follow {
                        inner.response.scroll_to_me(Some(Align::Center));
                    }
                }
                if ui.interact(rect, Id::unique(("insp", c)), Sense::CLICK).clicked() {
                    clicked = Some(c);
                }
                ui.add_space(7.0);
            }
        });
        self.insp_col = Some(cur_c);
        if let Some(c) = clicked
            && let Some(v) = self.view_mut() {
                v.go(r, c, false);
            }
    }

    fn welcome(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, t::BG);
        let w = 440.0f32.min(rect.width() - 40.0);
        let top = rect.top() + (rect.height() * 0.14).max(24.0);
        let col = Rect::from_min_max(
            pos2(rect.center().x - w / 2.0, top),
            pos2(rect.center().x + w / 2.0, rect.bottom() - 20.0),
        );
        let recent: Vec<PathBuf> =
            self.settings.recent.iter().filter(|p| p.exists()).take(8).cloned().collect();
        let mut open_dialog = false;
        let mut open: Option<PathBuf> = None;
        ui.scope_builder(UiBuilder::new().max_rect(col).layout(Layout::top_down(Align::Min)), |ui| {
            ui.label(RichText::new("grid").monospace().size(44.0).color(t::ACCENT));
            ui.label(RichText::new("Visualizador de planilhas · CSV, TSV, Excel, ODS").size(13.0).color(t::TEXT_DIM));
            ui.add_space(22.0);
            if action_row(ui, "Abrir arquivo…", "⌘O").clicked() {
                open_dialog = true;
            }
            ui.add_space(2.0);
            ui.label(RichText::new("   ou arraste arquivos para esta janela").size(12.0).color(t::TEXT_FAINT));
            if !recent.is_empty() {
                ui.add_space(22.0);
                ui.label(RichText::new("RECENTES").size(10.5).color(t::TEXT_FAINT));
                ui.add_space(2.0);
                for p in recent {
                    let dir = p.parent().map(tilde).unwrap_or_default();
                    if action_row(ui, &file_name(&p), &dir).clicked() {
                        open = Some(p);
                    }
                }
            }
            ui.add_space(22.0);
            ui.label(RichText::new("ATALHOS").size(10.5).color(t::TEXT_FAINT));
            ui.add_space(4.0);
            for (keys, what) in SHORTCUTS {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(90.0, 18.0), Sense::hover());
                    ui.painter().text(
                        r.right_center() - vec2(10.0, 0.0),
                        Align2::RIGHT_CENTER,
                        *keys,
                        FontId::proportional(12.5),
                        t::TEXT,
                    );
                    ui.label(RichText::new(*what).size(12.5).color(t::TEXT_DIM));
                });
            }
        });
        let ctx = ui.ctx().clone();
        if open_dialog {
            self.open_dialog(&ctx);
        }
        if let Some(p) = open {
            self.open(p, &ctx);
        }
    }

    // ---- overlays -----------------------------------------------------------

    fn palette_items(&self) -> Vec<PalItem> {
        match self.overlay {
            Overlay::Commands => COMMANDS
                .iter()
                .map(|(label, keys, cmd)| PalItem {
                    label: (*label).to_string(),
                    detail: match cmd {
                        Cmd::InsightsOnOpen(o) if *o == self.settings.insights_on_open => "● atual".to_string(),
                        _ => (*keys).to_string(),
                    },
                    action: PalAction::Cmd(*cmd),
                })
                .collect(),
            Overlay::Columns => {
                let mut items = Vec::new();
                if let Some(doc) = self.doc() {
                    if let Some(view) = doc.sheet()
                        && let Some(table) = &view.table {
                            let names = data::header_names(&**table, view.header_row());
                            for (c, name) in names.into_iter().enumerate().take(20_000) {
                                items.push(PalItem { label: name, detail: col_name(c), action: PalAction::Col(c) });
                            }
                        }
                    if doc.sheets.len() > 1 {
                        for (i, s) in doc.sheets.iter().enumerate() {
                            items.push(PalItem {
                                label: s.name.clone(),
                                detail: "planilha".into(),
                                action: PalAction::Sheet(i),
                            });
                        }
                    }
                }
                for (i, d) in self.docs.iter().enumerate() {
                    if i != self.active {
                        items.push(PalItem { label: d.name.clone(), detail: "aba".into(), action: PalAction::Tab(i) });
                    }
                }
                items
            }
            _ => Vec::new(),
        }
    }

    /// Items and the indices of those matching the query, best first.
    fn palette_ranked(&self) -> (Vec<PalItem>, Vec<usize>) {
        let items = self.palette_items();
        let q = util::fold(self.pal_query.trim());
        if q.is_empty() {
            let all = (0..items.len()).collect();
            return (items, all);
        }
        let mut scored: Vec<(i64, usize)> = items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| {
                let detail = util::fold(&it.detail);
                if detail == q {
                    return Some((-1, i));
                }
                let by_label = util::fuzzy_score(&q, &util::fold(&it.label));
                let by_detail = util::fuzzy_score(&q, &detail).map(|s| s + 500_000);
                by_label.into_iter().chain(by_detail).min().map(|s| (s, i))
            })
            .collect();
        scored.sort();
        (items, scored.into_iter().map(|(_, i)| i).collect())
    }

    fn accept_palette(&mut self, ctx: &egui::Context) {
        let (items, ranked) = self.palette_ranked();
        let Some(&i) = ranked.get(self.pal_sel) else { return };
        let action = items[i].action;
        self.overlay = Overlay::None;
        match action {
            PalAction::Cmd(c) => self.exec(c, ctx),
            PalAction::Col(c) => {
                if let Some(v) = self.view_mut() {
                    let r = v.cur.0;
                    v.go(r, c, false);
                }
            }
            PalAction::Sheet(s) => {
                if let Some(d) = self.doc_mut() {
                    d.active = s;
                }
            }
            PalAction::Tab(tab) => self.active = tab,
        }
    }

    fn palette(&mut self, ctx: &egui::Context) {
        if self.pal_query != self.pal_last_query {
            self.pal_sel = 0;
            self.pal_last_query = self.pal_query.clone();
        }
        let (items, ranked) = self.palette_ranked();
        self.pal_sel = self.pal_sel.min(ranked.len().saturating_sub(1));
        let hint = if self.overlay == Overlay::Commands { "Comando…" } else { "Coluna, planilha ou aba…" };
        let mut chosen = None;
        let area = egui::Area::new(Id::unique("grid.palette.area"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_TOP, vec2(0.0, 64.0))
            .show(ctx, |ui| {
                overlay_frame().show(ui, |ui| {
                    ui.set_width(540.0);
                    let resp = ui.add(
                        TextEdit::singleline(&mut self.pal_query)
                            .id(palette_id())
                            .hint_text(hint)
                            .frame(Frame::NONE)
                            .desired_width(f32::INFINITY)
                            .font(FontId::proportional(15.0)),
                    );
                    if self.focus == Some(palette_id()) {
                        resp.request_focus();
                        self.focus = None;
                    }
                    ui.add_space(6.0);
                    ScrollArea::vertical().max_height(380.0).auto_shrink([false, true]).show(ui, |ui| {
                        if ranked.is_empty() {
                            ui.label(RichText::new("nada encontrado").size(12.5).color(t::TEXT_FAINT));
                        }
                        for (row, &i) in ranked.iter().enumerate().take(400) {
                            let it = &items[i];
                            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::CLICK);
                            if row == self.pal_sel {
                                ui.painter().rect_filled(rect, 5.0, t::CHIP_ON);
                                if self.pal_scroll {
                                    r.scroll_to_me(None);
                                }
                            } else if r.hovered() {
                                ui.painter().rect_filled(rect, 5.0, t::HOVER);
                            }
                            let mut job = LayoutJob::simple_singleline(it.label.clone(), FontId::proportional(13.5), t::TEXT);
                            job.wrap = TextWrapping {
                                max_width: rect.width() - 120.0,
                                max_rows: 1,
                                break_anywhere: true,
                                overflow_character: Some('…'),
                            };
                            let galley = ui.painter().layout_job(job);
                            let y = rect.center().y - galley.size().y / 2.0;
                            ui.painter().galley(pos2(rect.left() + 10.0, y), galley, t::TEXT);
                            ui.painter().text(
                                rect.right_center() - vec2(10.0, 0.0),
                                Align2::RIGHT_CENTER,
                                &it.detail,
                                FontId::monospace(11.5),
                                t::TEXT_DIM,
                            );
                            if r.clicked() {
                                chosen = Some(row);
                            }
                        }
                    });
                });
            });
        self.pal_scroll = false;
        if clicked_outside(ctx, area.response.rect) {
            self.overlay = Overlay::None;
        }
        if let Some(row) = chosen {
            self.pal_sel = row;
            self.accept_palette(ctx);
        }
    }

    fn goto_overlay(&mut self, ctx: &egui::Context) {
        let info = self
            .view()
            .and_then(|v| {
                let t = v.table.as_ref()?;
                let line = t.source_row(v.cur.0) + 1;
                let (nr, nc) = (t.source_rows(), t.cols());
                Some(format!("atual {}{line} · {} linhas · {} colunas", col_name(v.cur.1), fmt_int(nr), fmt_int(nc)))
            })
            .unwrap_or_default();
        let area = egui::Area::new(Id::unique("grid.goto.area"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_TOP, vec2(0.0, 64.0))
            .show(ctx, |ui| {
                overlay_frame().show(ui, |ui| {
                    ui.set_width(360.0);
                    ui.label(RichText::new("Ir para").size(12.0).color(t::TEXT_DIM));
                    let resp = ui.add(
                        TextEdit::singleline(&mut self.goto_text)
                            .id(goto_id())
                            .hint_text("linha, coluna ou célula: 120, C, C120")
                            .desired_width(f32::INFINITY)
                            .font(FontId::monospace(15.0)),
                    );
                    if self.focus == Some(goto_id()) {
                        resp.request_focus();
                        self.focus = None;
                    }
                    ui.add_space(2.0);
                    ui.label(RichText::new(info).size(11.5).color(t::TEXT_FAINT));
                });
            });
        if clicked_outside(ctx, area.response.rect) {
            self.overlay = Overlay::None;
        }
    }

    fn cell_overlay(&mut self, ctx: &egui::Context) {
        let Some(view) = self.view() else {
            self.overlay = Overlay::None;
            return;
        };
        let Some(table) = view.table.clone() else {
            self.overlay = Overlay::None;
            return;
        };
        let (r, c) = view.cur;
        let header = view
            .header_row()
            .filter(|&h| h != r)
            .map(|h| table.cell(h, c).text.trim().to_string())
            .unwrap_or_default();
        let cell = table.cell(r, c);
        let text = cell.text.into_owned();
        let screen = ctx.content_rect();
        let width = (screen.width() * 0.6).clamp(320.0, 860.0);
        let area = egui::Area::new(Id::unique("grid.cell.area"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, -20.0))
            .show(ctx, |ui| {
                overlay_frame().show(ui, |ui| {
                    ui.set_width(width);
                    ui.horizontal(|ui| {
                        let addr = format!("{}{}", col_name(c), table.source_row(r) + 1);
                        ui.label(RichText::new(addr).monospace().size(13.0).color(t::ACCENT));
                        if !header.is_empty() {
                            ui.label(RichText::new(header.as_str()).size(13.0).color(t::TEXT_DIM));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let n = text.chars().count();
                            ui.label(RichText::new(format!("{} caracteres", fmt_int(n))).size(11.5).color(t::TEXT_FAINT));
                        });
                    });
                    ui.add_space(6.0);
                    ScrollArea::vertical()
                        .max_height(screen.height() * 0.6)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let mut shown: &str = &text;
                            ui.add(
                                TextEdit::multiline(&mut shown)
                                    .id(cellview_id())
                                    .font(FontId::monospace(13.0))
                                    .desired_width(f32::INFINITY)
                                    .frame(Frame::NONE),
                            );
                        });
                    ui.add_space(4.0);
                    ui.label(RichText::new("esc ou espaço fecha · ⌘C copia a célula").size(11.0).color(t::TEXT_FAINT));
                });
            });
        if clicked_outside(ctx, area.response.rect) {
            self.overlay = Overlay::None;
        }
    }

    /// The active filters and sort, under the cell bar. Each chip edits or
    /// removes one of them.
    fn filter_strip(&mut self, ui: &mut Ui) {
        let Some(view) = self.view() else { return };
        let q = view.query.clone();
        let count = view_rows(view).unwrap_or_default();
        let names: Vec<String> = q.filters.iter().map(|f| self.col_label(f.col)).collect();
        let sort_name = q.sort.map(|s| self.col_label(s.col)).unwrap_or_default();
        let mut action = None;
        ui.horizontal_centered(|ui| {
            ui.add_space(12.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            for (i, f) in q.filters.iter().enumerate() {
                // In words when the column menu wrote it; else as typed.
                let words = colmenu::summary(f);
                let (body, close) = removable_chip(ui, &names[i], words.as_deref().unwrap_or(&f.expr), words.is_none());
                if close.on_hover_text("Remover este filtro").clicked() {
                    action = Some(StripAction::Remove(i));
                } else if body
                    .on_hover_ui(|ui| {
                        ui.label(RichText::new(&f.expr).monospace().size(12.0).color(t::TEXT));
                        ui.label(RichText::new("clique para editar").size(11.0).color(t::TEXT_DIM));
                    })
                    .clicked()
                {
                    action = Some(StripAction::Edit(i));
                }
            }
            if let Some(s) = q.sort {
                if !q.filters.is_empty() {
                    ui.add_space(6.0);
                }
                let order = if s.desc { "↓ decrescente" } else { "↑ crescente" };
                let (body, close) = removable_chip(ui, &sort_name, order, false);
                if close.on_hover_text("Remover a ordenação").clicked() {
                    action = Some(StripAction::RemoveSort);
                } else if body.on_hover_text("Inverter a ordem").clicked() {
                    action = Some(StripAction::FlipSort);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                if chip(ui, "Limpar tudo", false).on_hover_text("Remover filtros e ordenação  ⇧⌘L").clicked() {
                    action = Some(StripAction::ClearAll);
                }
                ui.label(RichText::new(count).size(11.5).color(t::TEXT_DIM));
            });
        });
        match action {
            Some(StripAction::Edit(i)) => {
                let ctx = ui.ctx().clone();
                self.open_menu(q.filters[i].col, Some(i), &ctx);
            }
            Some(StripAction::Remove(i)) => self.change_query(true, |q| {
                if i < q.filters.len() {
                    q.filters.remove(i);
                }
            }),
            Some(StripAction::FlipSort) => self.change_query(false, |q| {
                if let Some(s) = &mut q.sort {
                    s.desc = !s.desc;
                }
            }),
            Some(StripAction::RemoveSort) => self.change_query(true, |q| q.sort = None),
            Some(StripAction::ClearAll) => self.clear_query(),
            None => {}
        }
    }

    /// The column menu, under its column's header. The grid previews it live.
    fn menu_overlay(&mut self, ctx: &egui::Context) {
        let here = (self.active, self.doc().map_or(0, |d| d.active));
        if self.menu.is_none() || here != self.menu_at {
            // Another tab or sheet: leave the filter as previewed.
            self.menu = None;
            self.overlay = Overlay::None;
            return;
        }
        let (status, color) = match self.view() {
            Some(v) => match stage_text(v).or_else(|| view_rows(v)) {
                Some(s) => (s, t::TEXT_DIM),
                None => {
                    let n = v.table.as_ref().map_or(0, |t| t.rows().saturating_sub(v.frozen_rows));
                    (format!("{} linhas", fmt_int(n)), t::TEXT_FAINT)
                }
            },
            None => (String::new(), t::TEXT_DIM),
        };
        // A click in the operator list falls outside the menu: not a close.
        let popup_open = egui::Popup::is_any_open(ctx);
        let anchor = self.menu_anchor;
        let Some(menu) = &mut self.menu else { return };
        menu.poll(ctx);
        let area = egui::Area::new(Id::unique("grid.colmenu.area")).order(Order::Middle);
        let area = match anchor {
            Some(r) => area.fixed_pos(pos2(r.left().round(), r.bottom().round() + 2.0)).constrain(true),
            None => area.anchor(Align2::CENTER_TOP, vec2(0.0, 64.0)),
        };
        let mut action = None;
        let shown = area.show(ctx, |ui| {
            overlay_frame().show(ui, |ui| action = menu.ui(ui, (&status, color)));
        });
        self.preview_menu();
        match action {
            Some(colmenu::Action::Apply) => self.commit_menu(),
            Some(colmenu::Action::Cancel) => self.cancel_menu(),
            None if !popup_open && clicked_outside(ctx, shown.response.rect) => self.commit_menu(),
            None => {}
        }
    }

    /// Right-click menu on the grid; acts on the cursor, which the click moved.
    fn grid_menu(&self, ui: &mut Ui) -> Option<Cmd> {
        let view = self.view()?;
        let table = view.table.as_ref()?;
        let (r, c) = view.cur;
        let name = self.col_label(c);
        let whole_cols = matches!(view.full, Some(Full::Cols | Full::All));
        let value: String = table.cell(r, c).text.trim().chars().take(28).collect();
        let value = if value.is_empty() { "(vazio)".to_string() } else { format!("“{value}”") };
        let sort = view.query.sort.filter(|s| s.col == c);
        let mut pick = None;
        let mut item = |ui: &mut Ui, label: String, keys: &str, cmd: Cmd| {
            if ui.add(egui::Button::new(label).shortcut_text(keys)).clicked() {
                pick = Some(cmd);
                ui.close();
            }
        };
        if !whole_cols && r >= view.frozen_rows {
            item(ui, format!("Filtrar por {value}"), "⌥⌘F", Cmd::FilterByCell);
            item(ui, format!("Ocultar {value}"), "", Cmd::ExcludeCell);
        }
        item(ui, format!("Filtrar {name}…"), "⇧⌘F", Cmd::FilterColumn);
        if view.query.is_filtered(c) {
            item(ui, format!("Limpar filtro de {name}"), "", Cmd::ClearColumnFilter);
        }
        ui.separator();
        let undo = |desc: bool| sort.is_some_and(|s| s.desc == desc);
        let asc = if undo(false) { "Desfazer ordem crescente" } else { "Ordenar crescente (A→Z)" };
        let desc = if undo(true) { "Desfazer ordem decrescente" } else { "Ordenar decrescente (Z→A)" };
        item(ui, asc.into(), "⌥⌘↑", Cmd::SortAsc);
        item(ui, desc.into(), "⌥⌘↓", Cmd::SortDesc);
        if !view.query.is_empty() {
            item(ui, "Limpar filtros e ordenação".into(), "⇧⌘L", Cmd::ClearFilters);
        }
        ui.separator();
        item(ui, format!("Insights da coluna “{name}”"), "", Cmd::InsightsColumn);
        ui.separator();
        item(ui, "Copiar".into(), "⌘C", Cmd::Copy);
        if !whole_cols {
            item(ui, "Ver célula inteira".into(), "Espaço", Cmd::OpenCell);
        }
        pick
    }

    // ---- quick insights -----------------------------------------------------

    fn summary_on(&self) -> bool {
        self.doc().is_some_and(|d| self.hub.summary(&d.path)) && self.view().is_some_and(|v| v.table.is_some())
    }

    /// The insights of the sheet on screen are still being worked out.
    fn insights_busy(&self) -> bool {
        let Some(doc) = self.doc() else { return false };
        let Some(view) = doc.sheet() else { return false };
        self.hub.wanted(&doc.path, self.settings.insights_on_open) && self.hub.busy(&doc.path, &view.name)
    }

    /// Keeps the insights of the sheet on screen worked out (when something
    /// shows them), and opens what the person chose for new files once
    /// they are in.
    fn update_insights(&mut self, ctx: &egui::Context) {
        let pref = self.settings.insights_on_open;
        let Some(doc) = self.docs.get(self.active) else { return };
        let Some(view) = doc.sheet() else { return };
        let (Some(source), Some(table)) = (&view.source, &view.table) else { return };
        if !self.hub.wanted(&doc.path, pref) {
            return;
        }
        let filtered = !view.shown.filters.is_empty();
        self.hub.update(ctx, &doc.path, &view.name, source, table, filtered);
        if self.hub.auto_open(&doc.path, &view.name, pref) == Some(OnOpen::Panel) {
            self.settings.inspector = false;
        }
    }

    /// Draws the strip, the side panel or the summary page of the sheet on
    /// screen.
    fn insights_ui(&mut self, ui: &mut Ui, part: iv::Part) -> Option<iv::Action> {
        let filters: Vec<(String, String)> =
            self.view()?.shown.filters.iter().map(|f| (self.col_label(f.col), f.expr.clone())).collect();
        let on_open = self.settings.insights_on_open;
        let doc = self.docs.get(self.active)?;
        let sheet = doc.sheet()?;
        let name = if doc.sheets.len() > 1 { format!("{} · {}", doc.name, sheet.name) } else { doc.name.clone() };
        let v = iv::View { path: &doc.path, sheet: &sheet.name, name: &name, size: doc.size, filters, on_open };
        self.hub.draw(ui, &v, part)
    }

    /// Carries out a click on the insights, or one of their commands.
    fn insights_act(&mut self, act: iv::Action, ctx: &egui::Context) {
        let Some(path) = self.doc().map(|d| d.path.clone()) else { return };
        match act {
            iv::Action::Strip(on) => {
                self.hub.set_strip(&path, on);
                if on {
                    self.hub.set_summary(&path, false);
                }
            }
            iv::Action::Panel(on) => {
                self.hub.panel = on;
                if on {
                    self.settings.inspector = false;
                    self.hub.set_summary(&path, false);
                    if let Some(sheet) = self.view().map(|v| v.name.clone()) {
                        self.hub.set_focus(&path, &sheet, None);
                    }
                }
            }
            iv::Action::Summary(on) => {
                if on && self.overlay == Overlay::Filter {
                    self.commit_menu();
                }
                if on {
                    self.overlay = Overlay::None;
                }
                self.hub.set_summary(&path, on);
            }
            iv::Action::OnOpen(o) => {
                self.settings.insights_on_open = o;
                self.toast(match o {
                    OnOpen::Strip => "Ao abrir um arquivo: faixa de insights",
                    OnOpen::Panel => "Ao abrir um arquivo: painel de insights",
                    OnOpen::Summary => "Ao abrir um arquivo: Resumo",
                    OnOpen::Nothing => "Ao abrir um arquivo: nada de insights",
                });
            }
            iv::Action::Quality => {
                let summary = self.summary_on();
                if !summary {
                    self.settings.inspector = false;
                }
                self.hub.show_quality(!summary);
            }
            iv::Action::Filter((col, expr)) => self.insights_filter(col, &expr),
            iv::Action::Row { row, col, of_file } => {
                let Some(table) = self.view().and_then(|v| v.table.clone()) else { return };
                let shown = if of_file { table.display_row(row) } else { Some(row).filter(|&r| r < table.rows()) };
                let Some(r) = shown else {
                    self.toast("Essa linha está escondida pelos filtros");
                    return;
                };
                self.hub.set_summary(&path, false);
                if let Some(v) = self.view_mut() {
                    let c = col.unwrap_or(v.cur.1);
                    v.go(r, c, false);
                }
                self.toast(format!("Linha {}", fmt_int(table.source_row(r) + 1)));
            }
            iv::Action::Col(c) => {
                self.hub.set_summary(&path, false);
                if let Some(v) = self.view_mut() {
                    let r = v.cur.0;
                    v.go(r, c, false);
                }
            }
        }
        ctx.request_repaint();
    }

    /// Keeps the rows a bar or a figure of the insights stands for: replaces
    /// the column's filters, as clicking a value in its menu would.
    fn insights_filter(&mut self, col: usize, expr: &str) {
        let Some(table) = self.view().and_then(|v| v.table.clone()) else { return };
        if col >= table.cols() {
            return;
        }
        let filter = match Filter::new(col, expr, table.decimal_comma()) {
            Ok(Some(f)) => f,
            Ok(None) => return,
            Err(e) => {
                self.toast(e);
                return;
            }
        };
        let name = self.col_label(col);
        self.change_query(false, |q| {
            q.filters.retain(|f| f.col != col);
            q.filters.push(filter);
        });
        let what = expr
            .strip_prefix('=')
            .filter(|v| !v.starts_with('=') && !v.is_empty())
            .map(|v| v.trim_matches('"').chars().take(40).collect::<String>());
        self.toast(match what {
            Some(v) => format!("Filtrando {name} = {v}"),
            None => format!("Filtrando {name}"),
        });
    }

    /// The insights' buttons on the right of the title bar: strip, panel and
    /// summary, then the row inspector.
    fn title_tools(&mut self, ui: &mut Ui, bar: Rect) {
        let Some(path) = self.doc().map(|d| d.path.clone()) else { return };
        let summary = self.summary_on();
        let items = [
            (iv::Icon::Strip, !summary && self.hub.strip(&path), "Faixa de insights  ⌥⌘I", Cmd::InsightsStrip),
            (iv::Icon::Panel, !summary && self.hub.panel, "Painel de insights  ⇧⌘I", Cmd::InsightsPanel),
            (iv::Icon::Summary, summary, "Resumo do arquivo  ⌃⌘I", Cmd::InsightsSummary),
            (
                iv::Icon::Inspector,
                !summary && self.settings.inspector && !self.hub.panel,
                "Inspetor da linha  ⌘I",
                Cmd::Inspector,
            ),
        ];
        let size = 26.0;
        let y = bar.top() + 6.0 + (bar.height() - 6.0) / 2.0;
        let mut x = bar.right() - TOOLS_W + 6.0;
        ui.painter().rect_filled(Rect::from_min_max(pos2(x - 6.0, bar.top()), bar.max), 0.0, t::CHROME);
        for (i, (icon, on, tip, cmd)) in items.into_iter().enumerate() {
            if i == 3 {
                ui.painter().vline(x + 3.5, (y - 8.0)..=(y + 8.0), Stroke::new(1.0, t::LINE_STRONG));
                x += 9.0;
            }
            let r = Rect::from_min_size(pos2(x, y - 12.0), vec2(size, 24.0));
            if iv::tool_button(ui, r, icon, on, tip, Id::unique(("titlebar.tool", i))).clicked() {
                self.pending.push(cmd);
                ui.ctx().request_repaint();
            }
            x += size + 2.0;
        }
    }
}

impl eframe::App for GridApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        #[cfg(target_os = "macos")]
        for p in crate::macos::take_pending() {
            self.open(p, &ctx);
        }
        let dropped: Vec<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        for p in dropped {
            self.open(p, &ctx);
        }

        let mut loading = false;
        for d in &mut self.docs {
            d.poll();
            loading |= d.loading();
        }
        if loading {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        self.check_files(&ctx);
        for cmd in std::mem::take(&mut self.pending) {
            self.exec(cmd, &ctx);
        }
        self.update_queries(&ctx);
        self.update_search(&ctx);
        self.update_insights(&ctx);
        self.update_title(&ctx);
        self.drive_snapshot(&ctx);

        let has_table = self.view().is_some_and(|v| v.table.is_some());
        // The summary page takes the grid's place, and its bars with it.
        let summary = has_table && self.summary_on();
        let has_query = has_table && !summary && self.view().is_some_and(|v| !v.query.is_empty());
        let strip = has_table && !summary && self.doc().is_some_and(|d| self.hub.strip(&d.path));
        let mut insights_acts: Vec<iv::Action> = Vec::new();
        let mut side_click = None;

        egui::Panel::top("grid.tabs")
            .exact_size(34.0)
            .frame(Frame::new().fill(t::CHROME))
            .show(ui, |ui| self.tab_bar(ui));
        if has_table && !summary {
            egui::Panel::top("grid.cellbar")
                .exact_size(28.0)
                .frame(Frame::new().fill(t::HEADER_BG))
                .show(ui, |ui| self.cell_bar(ui));
        }
        if strip {
            egui::Panel::top("grid.insights.strip")
                .exact_size(iv::STRIP_HEIGHT)
                .frame(Frame::new())
                .show(ui, |ui| insights_acts.extend(self.insights_ui(ui, iv::Part::Strip)));
        }
        if has_query {
            egui::Panel::top("grid.filters")
                .exact_size(30.0)
                .frame(Frame::new().fill(t::PANEL))
                .show(ui, |ui| self.filter_strip(ui));
        }
        egui::Panel::bottom("grid.status")
            .exact_size(24.0)
            .frame(Frame::new().fill(t::CHROME))
            .show(ui, |ui| self.status_bar(ui));
        if self.find_open && !summary {
            egui::Panel::bottom("grid.find")
                .exact_size(36.0)
                .frame(Frame::new().fill(t::PANEL))
                .show(ui, |ui| self.find_bar(ui));
        }
        // The row inspector and the insights share the side panel, as tabs.
        let side_insights = self.hub.panel;
        if (self.settings.inspector || side_insights) && has_table && !summary {
            egui::Panel::right("grid.inspector")
                .resizable(true)
                .default_size(340.0)
                .size_range(240.0..=640.0)
                .frame(Frame::new().fill(t::PANEL).inner_margin(Margin::symmetric(14, 0)))
                .show(ui, |ui| {
                    side_click = iv::side_tabs(ui, side_insights);
                    if side_insights {
                        insights_acts.extend(self.insights_ui(ui, iv::Part::Panel));
                    } else {
                        self.inspector(ui);
                    }
                });
        }

        let mut open_cell = false;
        let mut grid_resp = None;
        let (mut menu_click, mut menu_anchor) = (None, None);
        egui::CentralPanel::no_frame().show(ui, |ui| {
            if self.docs.is_empty() {
                self.welcome(ui);
                return;
            }
            if summary {
                insights_acts.extend(self.insights_ui(ui, iv::Part::Summary));
                return;
            }
            let interactive = self.overlay == Overlay::None;
            let menu_col = self.menu.as_ref().map(|m| m.col);
            let font_size = self.settings.font_size;
            let matcher = match (&self.matcher, self.find_open && !self.find_query.is_empty()) {
                (Some((_, _, _, Ok(m))), true) => Some(m.clone()),
                _ => None,
            };
            let Some(doc) = self.docs.get_mut(self.active) else { return };
            if let Some(err) = &doc.failed {
                message_view(ui, &format!("Não foi possível abrir {}", doc.name), err);
                return;
            }
            let progress = doc.loader.as_ref().map(|l| l.progress.clone());
            match doc.sheets.get_mut(doc.active) {
                Some(view) if view.table.is_some() => {
                    let current_match = view.search.as_ref().and_then(|s| s.index_of(view.cur)).map(|_| view.cur);
                    let opts = GridOpts { font_size, matcher: matcher.as_deref(), current_match, interactive, menu_col };
                    let out = grid::show(ui, view, &opts);
                    open_cell = out.open_cell;
                    grid_resp = out.response;
                    menu_click = out.menu_click;
                    menu_anchor = out.menu_anchor;
                }
                Some(view) if view.error.is_some() => {
                    let err = view.error.clone().unwrap_or_default();
                    message_view(ui, &format!("Não foi possível ler a planilha {}", view.name), &err);
                }
                _ => loading_view(ui, &doc.name, progress.as_deref()),
            }
        });
        if open_cell {
            self.overlay = Overlay::Cell;
        }
        match side_click {
            Some(iv::SideClick::Insights) => insights_acts.push(iv::Action::Panel(true)),
            Some(iv::SideClick::Row) => {
                self.hub.panel = false;
                self.settings.inspector = true;
            }
            Some(iv::SideClick::Close) => {
                self.hub.panel = false;
                self.settings.inspector = false;
            }
            None => {}
        }
        for a in insights_acts {
            self.insights_act(a, &ctx);
        }
        self.menu_anchor = menu_anchor;
        if let Some(resp) = grid_resp.filter(|_| self.overlay == Overlay::None) {
            let mut menu = egui::Popup::context_menu(&resp);
            if self.snapshot.as_ref().is_some_and(|s| s.menu) {
                // Snapshots cannot right-click; open it at the cursor's cell.
                let at = resp.rect.left_top() + vec2(260.0, 120.0);
                menu = menu.open_memory(Some(egui::SetOpenCommand::Bool(true))).at_position(at);
            }
            let mut picked = None;
            menu.show(|ui| picked = self.grid_menu(ui));
            if let Some(cmd) = picked {
                self.exec(cmd, &ctx);
            }
        }

        let menu_before = self.menu.as_ref().map(|m| m.col);
        match self.overlay {
            Overlay::Columns | Overlay::Commands => self.palette(&ctx),
            Overlay::Goto => self.goto_overlay(&ctx),
            Overlay::Cell => self.cell_overlay(&ctx),
            Overlay::Filter => self.menu_overlay(&ctx),
            Overlay::None => {}
        }
        // The ▾ in a column's header opens its menu, or closes it (the
        // click outside the menu applied it above).
        let was = self.menu.as_ref().map(|m| m.col).or(menu_before);
        if let Some(c) = menu_click
            && was != Some(c)
            && self.overlay == Overlay::None
        {
            self.open_menu(c, None, &ctx);
        }

        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("grid.drop")));
            let r = ctx.content_rect();
            painter.rect_filled(r, 0.0, t::DROP_VEIL);
            painter.rect_stroke(r.shrink(14.0), 12.0, Stroke::new(2.0, t::ACCENT), StrokeKind::Inside);
            painter.text(r.center(), Align2::CENTER_CENTER, "Solte para abrir", FontId::proportional(22.0), t::TEXT);
        }
    }

    /// Takes keyboard shortcuts before egui sees them, so Tab, arrows and
    /// Enter drive the grid instead of moving focus between widgets.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let focused = ctx.memory(|m| m.focused());
        let typing = focused.is_some_and(|id| {
            [find_id(), goto_id(), palette_id(), cellbar_id(), cellview_id(), colmenu::field_id(), colmenu::field2_id()]
                .contains(&id)
        });
        let overlay = self.overlay;
        let summary = overlay == Overlay::None && !typing && self.summary_on();
        let mut cmds = Vec::new();
        raw.events.retain(|ev| match ev {
            Event::Key { key, pressed: true, modifiers, .. } => match map_key(*key, *modifiers, typing, overlay) {
                Some(Cmd::Move(1, 0, false)) if summary && *key == Key::Enter => {
                    cmds.push(Cmd::InsightsSummary);
                    false
                }
                Some(
                    Cmd::Move(..)
                    | Cmd::Edge(..)
                    | Cmd::Jump(..)
                    | Cmd::Page(..)
                    | Cmd::DocStart(_)
                    | Cmd::DocEnd(_)
                    | Cmd::OpenCell
                    | Cmd::SelectAll,
                ) if summary => true,
                Some(cmd) => {
                    cmds.push(cmd);
                    false
                }
                None => true,
            },
            Event::Copy if !typing => {
                cmds.push(Cmd::Copy);
                false
            }
            _ => true,
        });
        self.pending.extend(cmds);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        t::BG.to_normalized_gamma_f32()
    }
}

fn map_key(key: Key, m: Modifiers, typing: bool, overlay: Overlay) -> Option<Cmd> {
    use Key::*;
    let (cmd, shift, alt, ctrl) = (m.mac_cmd || (m.command && !m.ctrl), m.shift, m.alt, m.ctrl);

    if cmd && !ctrl {
        let found = match (key, shift, alt) {
            (O, false, false) => Some(Cmd::Open),
            (W, false, false) => Some(Cmd::Close),
            (T, true, false) => Some(Cmd::Reopen),
            (R, false, false) => Some(Cmd::Reload),
            (F, false, false) => Some(Cmd::Find),
            (F, true, false) => Some(Cmd::FilterColumn),
            (F, false, true) => Some(Cmd::FilterByCell),
            (L, true, false) => Some(Cmd::ClearFilters),
            (ArrowUp, false, true) => Some(Cmd::SortAsc),
            (ArrowDown, false, true) => Some(Cmd::SortDesc),
            (G, false, false) => Some(Cmd::FindNext),
            (G, true, false) => Some(Cmd::FindPrev),
            (L, false, false) => Some(Cmd::Goto),
            (P, false, false) => Some(Cmd::Columns),
            (P, true, false) => Some(Cmd::Commands),
            (I, false, false) => Some(Cmd::Inspector),
            (I, true, false) => Some(Cmd::InsightsPanel),
            (I, false, true) => Some(Cmd::InsightsStrip),
            (H, true, false) => Some(Cmd::Freeze),
            (C, false, true) => Some(Cmd::ToggleCase),
            (R, false, true) => Some(Cmd::ToggleRegex),
            (Equals | Plus, _, false) => Some(Cmd::ZoomIn),
            (Minus, _, false) => Some(Cmd::ZoomOut),
            (Num0, false, false) => Some(Cmd::ZoomReset),
            (CloseBracket, true, false) => Some(Cmd::NextTab),
            (OpenBracket, true, false) => Some(Cmd::PrevTab),
            (ArrowRight, false, true) => Some(Cmd::NextSheet),
            (ArrowLeft, false, true) => Some(Cmd::PrevSheet),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
        if !shift && !alt {
            let tab = match key {
                Num1 => Some(0),
                Num2 => Some(1),
                Num3 => Some(2),
                Num4 => Some(3),
                Num5 => Some(4),
                Num6 => Some(5),
                Num7 => Some(6),
                Num8 => Some(7),
                Num9 => Some(8),
                _ => None,
            };
            if let Some(i) = tab {
                return Some(Cmd::Tab(i));
            }
        }
    }
    if cmd && ctrl && key == I && !shift && !alt {
        return Some(Cmd::InsightsSummary);
    }
    if ctrl && !cmd {
        match (key, shift) {
            (Tab, false) => return Some(Cmd::NextTab),
            (Tab, true) => return Some(Cmd::PrevTab),
            (G, false) => return Some(Cmd::Goto),
            (PageDown, _) => return Some(Cmd::NextSheet),
            (PageUp, _) => return Some(Cmd::PrevSheet),
            _ => {}
        }
    }
    if key == Escape {
        return Some(Cmd::Escape);
    }
    let in_list = matches!(overlay, Overlay::Columns | Overlay::Commands);
    if typing {
        return match key {
            Enter => Some(if shift { Cmd::AcceptAlt } else { Cmd::Accept }),
            ArrowUp if in_list => Some(Cmd::ListUp),
            ArrowDown if in_list => Some(Cmd::ListDown),
            _ => None,
        };
    }
    if overlay == Overlay::Cell {
        return match key {
            Space | Enter => Some(Cmd::Escape),
            _ => None,
        };
    }
    if overlay == Overlay::Filter && key == Enter {
        return Some(Cmd::Accept);
    }
    if overlay != Overlay::None {
        return None;
    }
    match key {
        ArrowUp | ArrowDown | ArrowLeft | ArrowRight => {
            let (dr, dc) = match key {
                ArrowUp => (-1, 0),
                ArrowDown => (1, 0),
                ArrowLeft => (0, -1),
                _ => (0, 1),
            };
            Some(if cmd {
                Cmd::Edge(dr, dc, shift)
            } else if alt {
                Cmd::Jump(dr, dc, shift)
            } else {
                Cmd::Move(dr, dc, shift)
            })
        }
        Tab => Some(Cmd::Move(0, if shift { -1 } else { 1 }, false)),
        Enter => Some(Cmd::Move(if shift { -1 } else { 1 }, 0, false)),
        PageDown => Some(Cmd::Page(1, shift)),
        PageUp => Some(Cmd::Page(-1, shift)),
        Home => Some(if cmd { Cmd::DocStart(shift) } else { Cmd::Edge(0, -1, shift) }),
        End => Some(if cmd { Cmd::DocEnd(shift) } else { Cmd::Edge(0, 1, shift) }),
        Space if !cmd => Some(Cmd::OpenCell),
        A if cmd => Some(Cmd::SelectAll),
        _ => None,
    }
}

// ---- small widgets and views ------------------------------------------------

fn chip(ui: &mut Ui, text: &str, on: bool) -> egui::Response {
    let color = if on { t::TEXT } else { t::TEXT_DIM };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(12.0), color);
    let size = vec2(galley.size().x + 14.0, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::CLICK);
    let fill = if on {
        t::CHIP_ON
    } else if resp.hovered() {
        t::HOVER
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 4.0, fill);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    resp
}

fn action_row(ui: &mut Ui, label: &str, detail: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::CLICK);
    if resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, t::HOVER);
    }
    ui.painter().text(
        rect.left_center() + vec2(10.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.5),
        t::TEXT,
    );
    let detail: String = if detail.chars().count() > 38 {
        let tail: String = detail.chars().rev().take(37).collect::<Vec<_>>().into_iter().rev().collect();
        format!("…{tail}")
    } else {
        detail.to_string()
    };
    ui.painter().text(
        rect.right_center() - vec2(10.0, 0.0),
        Align2::RIGHT_CENTER,
        detail,
        FontId::proportional(12.0),
        t::TEXT_DIM,
    );
    resp
}

fn overlay_frame() -> Frame {
    Frame::new()
        .fill(t::PANEL)
        .stroke(Stroke::new(1.0, t::LINE_STRONG))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
        .shadow(egui::Shadow {
            offset: [0, 10],
            blur: 30,
            spread: 0,
            color: Color32::from_rgba_premultiplied(0, 0, 0, 150),
        })
}

fn clicked_outside(ctx: &egui::Context, rect: Rect) -> bool {
    ctx.input(|i| {
        i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p))
    })
}

fn message_view(ui: &mut Ui, title: &str, detail: &str) {
    let rect = ui.max_rect();
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, t::BG);
    painter.text(rect.center() - vec2(0.0, 12.0), Align2::CENTER_CENTER, title, FontId::proportional(15.0), t::TEXT);
    painter.text(rect.center() + vec2(0.0, 12.0), Align2::CENTER_CENTER, detail, FontId::proportional(12.0), t::ERROR);
}

fn loading_view(ui: &mut Ui, name: &str, progress: Option<&data::Progress>) {
    let rect = ui.max_rect();
    let time = ui.input(|i| i.time) as f32;
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, t::BG);
    let c = rect.center();
    painter.text(c - vec2(0.0, 26.0), Align2::CENTER_CENTER, format!("Abrindo {name}"), FontId::proportional(15.0), t::TEXT);
    let bar = Rect::from_center_size(c, vec2(260.0, 4.0));
    painter.rect_filled(bar, 2.0, t::LINE_STRONG);
    let (fraction, label) = match progress {
        Some(p) => {
            let done = p.done.load(Ordering::Relaxed);
            let total = p.total.load(Ordering::Relaxed).max(1);
            let f = (done as f32 / total as f32).clamp(0.0, 1.0);
            match p.phase.load(Ordering::Relaxed) {
                0 => (Some(f), format!("lendo {} de {}", util::fmt_bytes(done), util::fmt_bytes(total))),
                1 => (Some(f), "indexando linhas…".to_string()),
                _ => (None, "lendo planilha…".to_string()),
            }
        }
        None => (None, String::new()),
    };
    match fraction {
        Some(f) => {
            painter.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * f, bar.height())), 2.0, t::ACCENT);
        }
        None => {
            let w = 70.0;
            let x = bar.left() + (time * 0.8).fract() * (bar.width() + w) - w;
            let seg = Rect::from_min_max(
                pos2(x.max(bar.left()), bar.top()),
                pos2((x + w).min(bar.right()), bar.bottom()),
            );
            painter.rect_filled(seg, 2.0, t::ACCENT);
        }
    }
    painter.text(c + vec2(0.0, 22.0), Align2::CENTER_CENTER, label, FontId::proportional(12.0), t::TEXT_DIM);
}

/// "1.234 de 50.000 linhas" while filtered or sorted (data rows, without
/// the header).
fn view_rows(view: &SheetView) -> Option<String> {
    let t = view.table.as_ref()?;
    if view.shown.is_empty() {
        return None;
    }
    let p = view.shown.pinned;
    let (shown, all) = (t.rows().saturating_sub(p), t.source_rows().saturating_sub(p));
    Some(format!("{} de {} linhas", fmt_int(shown), fmt_int(all)))
}

/// What a running filter or sort is doing.
fn stage_text(view: &SheetView) -> Option<String> {
    let pct = |f: f32| (f * 100.0) as u32;
    Some(match view.query_stage()? {
        Stage::Indexing(f) => format!("filtro aguarda a indexação ({}%)", pct(f)),
        Stage::Scanning(f) if view.query.filters.is_empty() => format!("ordenando… {}%", pct(f)),
        Stage::Scanning(f) => format!("filtrando… {}%", pct(f)),
        Stage::Sorting => "ordenando…".into(),
    })
}

/// A chip for an active filter or sort: the column dim, the condition
/// bright, and an × to remove it. Returns (body, ×).
fn removable_chip(ui: &mut Ui, name: &str, detail: &str, mono: bool) -> (egui::Response, egui::Response) {
    let detail: String = match detail.char_indices().nth(36) {
        Some((i, _)) => format!("{}…", &detail[..i]),
        None => detail.to_string(),
    };
    let g_name = ui.painter().layout_no_wrap(name.to_owned(), FontId::proportional(12.0), t::TEXT_DIM);
    let font = if mono { FontId::monospace(12.0) } else { FontId::proportional(12.5) };
    let g_detail = ui.painter().layout_no_wrap(detail, font, t::TEXT);
    let close_w = 18.0;
    let w = 10.0 + g_name.size().x + 6.0 + g_detail.size().x + 2.0 + close_w;
    let (rect, body) = ui.allocate_exact_size(vec2(w, 20.0), Sense::CLICK);
    let close_rect = Rect::from_min_max(pos2(rect.right() - close_w, rect.top() + 2.0), pos2(rect.right() - 2.0, rect.bottom() - 2.0));
    let close = ui.interact(close_rect, body.id.with("close"), Sense::CLICK);
    let p = ui.painter();
    p.rect_filled(rect, 4.0, if body.hovered() && !close.hovered() { t::CHIP_ON_HOT } else { t::CHIP_ON });
    let mut x = rect.left() + 10.0;
    let y = rect.center().y;
    let h = g_name.size().y;
    p.galley(pos2(x, y - h / 2.0), g_name.clone(), t::TEXT_DIM);
    x += g_name.size().x + 6.0;
    p.galley(pos2(x, y - g_detail.size().y / 2.0), g_detail, t::TEXT);
    if close.hovered() {
        p.rect_filled(close_rect, 3.0, t::HOVER);
    }
    p.text(close_rect.center(), Align2::CENTER_CENTER, "×", FontId::proportional(13.0), t::TEXT_DIM);
    (body, close)
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// /Users/me/Downloads → ~/Downloads
fn tilde(path: &Path) -> String {
    let s = path.display().to_string();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && s.starts_with(&home) => format!("~{}", &s[home.len()..]),
        _ => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_drive_grid_unless_typing() {
        let none = Modifiers::NONE;
        assert_eq!(map_key(Key::ArrowDown, none, false, Overlay::None), Some(Cmd::Move(1, 0, false)));
        assert_eq!(map_key(Key::ArrowDown, none, true, Overlay::None), None);
        assert_eq!(map_key(Key::ArrowDown, none, true, Overlay::Columns), Some(Cmd::ListDown));
        assert_eq!(map_key(Key::Enter, Modifiers::SHIFT, true, Overlay::None), Some(Cmd::AcceptAlt));
        assert_eq!(map_key(Key::Tab, none, false, Overlay::None), Some(Cmd::Move(0, 1, false)));
        assert_eq!(map_key(Key::F, Modifiers::COMMAND, true, Overlay::None), Some(Cmd::Find));
        assert_eq!(map_key(Key::A, Modifiers::COMMAND, true, Overlay::None), None);
        assert_eq!(map_key(Key::Space, none, false, Overlay::Cell), Some(Cmd::Escape));
        assert_eq!(map_key(Key::Escape, none, true, Overlay::Goto), Some(Cmd::Escape));
        let cmd_alt = Modifiers::COMMAND | Modifiers::ALT;
        assert_eq!(map_key(Key::ArrowUp, cmd_alt, false, Overlay::None), Some(Cmd::SortAsc));
        assert_eq!(map_key(Key::ArrowDown, cmd_alt, false, Overlay::None), Some(Cmd::SortDesc));
        assert_eq!(map_key(Key::ArrowUp, Modifiers::COMMAND, false, Overlay::None), Some(Cmd::Edge(-1, 0, false)));
        assert_eq!(map_key(Key::F, Modifiers::COMMAND | Modifiers::SHIFT, false, Overlay::None), Some(Cmd::FilterColumn));
        assert_eq!(map_key(Key::F, cmd_alt, false, Overlay::None), Some(Cmd::FilterByCell));
        assert_eq!(map_key(Key::Enter, none, true, Overlay::Filter), Some(Cmd::Accept));
        assert_eq!(map_key(Key::I, Modifiers::COMMAND, false, Overlay::None), Some(Cmd::Inspector));
        assert_eq!(map_key(Key::I, Modifiers::COMMAND | Modifiers::SHIFT, false, Overlay::None), Some(Cmd::InsightsPanel));
        assert_eq!(map_key(Key::I, cmd_alt, true, Overlay::None), Some(Cmd::InsightsStrip));
        let cmd_ctrl = Modifiers { ctrl: true, mac_cmd: true, command: true, ..Modifiers::NONE };
        assert_eq!(map_key(Key::I, cmd_ctrl, false, Overlay::None), Some(Cmd::InsightsSummary));
    }
}
