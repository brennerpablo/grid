//! Data sources. Every file becomes one or more [`Table`]s that the grid reads
//! lazily, a visible row at a time, so huge files stay cheap to draw.

pub mod csv;
pub mod excel;
pub mod view;

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use crate::util::parse_number;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Empty,
    Text,
    Number,
    Bool,
    Date,
    Error,
}

#[derive(Debug, Clone)]
pub struct Cell<'a> {
    pub text: Cow<'a, str>,
    pub kind: Kind,
}

impl Cell<'_> {
    pub fn empty() -> Self {
        Cell { text: Cow::Borrowed(""), kind: Kind::Empty }
    }
}

pub trait Table: Send + Sync {
    fn rows(&self) -> usize;
    fn cols(&self) -> usize;

    /// Cells `c0..c1` of row `r`, padded with empties: always `c1 - c0` long
    /// once `c1` is clamped to [`Table::cols`].
    fn row_cells(&self, r: usize, c0: usize, c1: usize) -> Vec<Cell<'_>>;

    fn cell(&self, r: usize, c: usize) -> Cell<'_> {
        self.row_cells(r, c, c + 1).into_iter().next().unwrap_or_else(Cell::empty)
    }

    /// Whether a lone comma is a decimal separator in this source.
    fn decimal_comma(&self) -> bool {
        false
    }

    /// Short description for the status bar, e.g. "UTF-8 · ponto e vírgula".
    fn info(&self) -> String {
        String::new()
    }

    /// Some while rows are still being found (the table keeps growing).
    fn indexing(&self) -> Option<IndexState> {
        None
    }

    /// Calls `f` with cells `c0..c1` of rows `r0..r1`, in order, until it
    /// returns false. Sources that can stream rows override this.
    fn each_row(&self, r0: usize, r1: usize, c0: usize, c1: usize, f: &mut dyn FnMut(usize, &[Cell<'_>]) -> bool) {
        for r in r0..r1.min(self.rows()) {
            if !f(r, &self.row_cells(r, c0, c1)) {
                return;
            }
        }
    }

    /// Like [`Table::each_row`], but free to visit the rows in any order
    /// (each once). A sorted view reads its rows in file order this way.
    fn each_row_any_order(
        &self,
        r0: usize,
        r1: usize,
        c0: usize,
        c1: usize,
        f: &mut dyn FnMut(usize, &[Cell<'_>]) -> bool,
    ) {
        self.each_row(r0, r1, c0, c1, f);
    }

    /// The row of the file shown as row `r`. They differ once the table is
    /// filtered or sorted.
    fn source_row(&self, r: usize) -> usize {
        r
    }

    /// Where row `src` of the file is shown, if it is.
    fn display_row(&self, src: usize) -> Option<usize> {
        (src < self.rows()).then_some(src)
    }

    /// Rows in the file, shown or not.
    fn source_rows(&self) -> usize {
        self.rows()
    }

    /// Hands every cell matching `m` to `job`, in row-major order, up to
    /// `limit`, as they are found.
    fn find_all(&self, m: &Matcher, job: &FindJob, limit: usize) {
        let mut batch = Vec::new();
        let (rows, cols) = (self.rows(), self.cols());
        self.each_row(0, rows, 0, cols, &mut |r, cells| {
            if r % 2048 == 0 {
                job.push(&mut batch);
                job.set_progress(r as f64 / rows as f64);
                if job.cancelled() {
                    return false;
                }
            }
            for (c, cell) in cells.iter().enumerate() {
                if !cell.text.is_empty() && m.is_match(&cell.text) {
                    batch.push((r, c));
                }
            }
            job.found() + batch.len() < limit
        });
        batch.truncate(limit.saturating_sub(job.found()));
        job.push(&mut batch);
        job.set_progress(1.0);
    }
}

#[derive(Debug, Clone, Copy)]
pub struct IndexState {
    /// Share of the file scanned.
    pub fraction: f32,
    /// Rows the whole file probably has, judging by what was scanned.
    pub estimated_rows: usize,
}

/// A search in progress, shared by the thread running it and the UI.
#[derive(Default)]
pub struct FindJob {
    pub cancel: AtomicBool,
    /// Found and not yet taken.
    pending: Mutex<Vec<(usize, usize)>>,
    found: AtomicUsize,
    /// Share of the table searched, in millionths.
    progress: AtomicU32,
}

impl FindJob {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Moves `batch` into the pending results.
    pub fn push(&self, batch: &mut Vec<(usize, usize)>) {
        if batch.is_empty() {
            return;
        }
        self.found.fetch_add(batch.len(), Ordering::Relaxed);
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).append(batch);
    }

    /// Results pushed since the last call.
    pub fn take(&self) -> Vec<(usize, usize)> {
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Results pushed so far.
    pub fn found(&self) -> usize {
        self.found.load(Ordering::Relaxed)
    }

    pub fn set_progress(&self, f: f64) {
        self.progress.store((f.clamp(0.0, 1.0) * 1e6) as u32, Ordering::Relaxed);
    }

    pub fn progress(&self) -> f32 {
        self.progress.load(Ordering::Relaxed) as f32 / 1e6
    }
}

/// Compiled search query. The bytes regex scans raw CSV text; the str regex
/// checks single cells.
pub struct Matcher {
    pub bytes: regex::bytes::Regex,
    pub text: regex::Regex,
}

impl Matcher {
    pub fn new(query: &str, case_sensitive: bool, is_regex: bool) -> Result<Self, String> {
        let pat = if is_regex { query.to_string() } else { regex::escape(query) };
        let pat = if case_sensitive { pat } else { format!("(?i){pat}") };
        let bytes = regex::bytes::Regex::new(&pat).map_err(|e| e.to_string())?;
        let text = regex::Regex::new(&pat).map_err(|e| e.to_string())?;
        Ok(Self { bytes, text })
    }

    pub fn is_match(&self, s: &str) -> bool {
        self.text.is_match(s)
    }
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    /// 0 reading, 1 indexing, 2 workbook (no byte progress).
    pub phase: AtomicU8,
    pub cancel: AtomicBool,
}

impl Progress {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

pub enum LoadMsg {
    /// Sheet names, in order. Sent first.
    Sheets(Vec<String>),
    Sheet {
        index: usize,
        table: Arc<dyn Table>,
        /// Column widths in characters.
        widths: Vec<f32>,
        frozen_rows: usize,
    },
    /// Better column widths, measured once a growing table is complete.
    /// Columns only ever get wider.
    Widths {
        index: usize,
        widths: Vec<f32>,
    },
    SheetError {
        index: usize,
        error: String,
    },
    Failed(String),
}

pub struct Loader {
    pub rx: Receiver<LoadMsg>,
    pub progress: Arc<Progress>,
}

pub fn is_workbook(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    matches!(ext.as_str(), "xlsx" | "xlsm" | "xlsb" | "xls" | "xla" | "xlam" | "ods")
}

/// Loads `path` on a background thread. Messages arrive on [`Loader::rx`];
/// the channel closes when loading ends.
pub fn spawn_load(path: PathBuf, ctx: eframe::egui::Context) -> Loader {
    let (tx, rx) = mpsc::channel();
    let progress = Arc::new(Progress::default());
    let p = progress.clone();
    let spawned = std::thread::Builder::new().name("grid-load".into()).spawn(move || {
        let result = if is_workbook(&path) {
            excel::load(&path, &tx, &p, &ctx)
        } else {
            csv::load(&path, &tx, &p)
        };
        if let Err(e) = result {
            let _ = tx.send(LoadMsg::Failed(e));
        }
        ctx.request_repaint();
    });
    if let Err(e) = spawned {
        eprintln!("grid: could not start loader thread: {e}");
    }
    Loader { rx, progress }
}

/// Opens every sheet of `path` on this thread, fully indexed, for tools that
/// run without the window (`grid --insights`).
pub fn open_blocking(path: &Path) -> Result<Vec<(String, Arc<dyn Table>)>, String> {
    if is_workbook(path) {
        excel::open_blocking(path)
    } else {
        let name = path.file_name().map_or_else(|| "dados".into(), |s| s.to_string_lossy().into_owned());
        Ok(vec![(name, Arc::new(csv::open_blocking(path)?) as Arc<dyn Table>)])
    }
}

/// Column widths in characters from a sample of rows: the start, a few
/// stretches spread through the middle, and the end.
pub fn measure_widths(table: &dyn Table) -> Vec<f32> {
    let cols = table.cols();
    let rows = table.rows();
    let mut w = vec![0usize; cols];
    let sample = (400_000 / cols.max(1)).clamp(20, 1000).min(rows);
    let mut visit = |r0: usize, r1: usize| {
        table.each_row_any_order(r0, r1, 0, cols, &mut |_, cells| {
            for (c, cell) in cells.iter().enumerate() {
                let n = cell.text.chars().take(64).count();
                if n > w[c] {
                    w[c] = n;
                }
            }
            true
        });
    };
    visit(0, sample);
    if rows > sample * 2 {
        for i in 1..8 {
            let r = sample + (rows - sample) / 8 * i;
            visit(r, (r + 20).min(rows));
        }
    }
    visit(rows.saturating_sub(50).max(sample), rows);
    w.into_iter().map(|n| n.clamp(3, 48) as f32).collect()
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    pub filled: usize,
    pub numeric: usize,
    pub sum: f64,
}

/// Count, and sum of the numeric cells, over an inclusive block
/// `(r0, c0, r1, c1)`. Big blocks are split over the cores. `done` counts
/// rows as they go. None if cancelled.
pub fn stats(
    table: &dyn Table,
    (r0, c0, r1, c1): (usize, usize, usize, usize),
    cancel: &AtomicBool,
    done: &AtomicUsize,
) -> Option<Stats> {
    let r1 = r1.min(table.rows().saturating_sub(1));
    if r0 > r1 {
        return Some(Stats::default());
    }
    let rows = r1 - r0 + 1;
    let threads = if rows < 100_000 {
        1
    } else {
        std::thread::available_parallelism().map_or(4, |n| n.get()).min(8)
    };
    let per = rows.div_ceil(threads);
    let parts: Vec<Option<Stats>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|i| {
                let a = r0 + i * per;
                let b = (a + per).min(r1 + 1);
                scope.spawn(move || stats_part(table, a, b, c0, c1 + 1, cancel, done))
            })
            .collect();
        handles.into_iter().map(|h| h.join().ok().flatten()).collect()
    });
    let mut s = Stats::default();
    for p in parts {
        let p = p?;
        s.filled += p.filled;
        s.numeric += p.numeric;
        s.sum += p.sum;
    }
    Some(s)
}

fn stats_part(
    table: &dyn Table,
    r0: usize,
    r1: usize,
    c0: usize,
    c1: usize,
    cancel: &AtomicBool,
    done: &AtomicUsize,
) -> Option<Stats> {
    const STEP: usize = 4096;
    let dc = table.decimal_comma();
    let mut s = Stats::default();
    let mut stopped = false;
    // Every row is visited once, so the multiples of STEP still count them.
    table.each_row_any_order(r0, r1, c0, c1, &mut |r, cells| {
        if (r - r0).is_multiple_of(STEP) && r > r0 {
            done.fetch_add(STEP, Ordering::Relaxed);
            if cancel.load(Ordering::Relaxed) {
                stopped = true;
                return false;
            }
        }
        for cell in cells {
            match cell.kind {
                Kind::Empty => {}
                Kind::Number => {
                    s.filled += 1;
                    if let Some(v) = parse_number(&cell.text, dc) {
                        s.numeric += 1;
                        s.sum += v;
                    }
                }
                _ => s.filled += 1,
            }
        }
        true
    });
    (!stopped).then_some(s)
}

/// Header names: the given row's text, or the column letter when empty.
pub fn header_names(table: &dyn Table, header_row: Option<usize>) -> Vec<String> {
    let cols = table.cols();
    let cells = match header_row {
        Some(r) if r < table.rows() => table.row_cells(r, 0, cols),
        _ => Vec::new(),
    };
    (0..cols)
        .map(|c| {
            cells
                .get(c)
                .map(|cell| cell.text.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| crate::util::col_name(c))
        })
        .collect()
}
