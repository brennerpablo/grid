//! The spreadsheet grid: hand-painted and virtualized. Only visible rows are
//! read from the table, so a 10-million-row file draws as fast as a small one.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Painter, PointerButton, Pos2, Rect, Response, Sense,
    Shape, Stroke, StrokeKind, Ui, pos2, vec2,
};

use crate::data::{Cell, Kind, Matcher, Table};
use crate::query::{Query, QueryJob, Stage};
use crate::search::Search;
use crate::theme as t;
use crate::util::col_name;

const SCROLLBAR: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
    Rows,
    Cols,
    All,
}

#[derive(Debug, Clone, Copy)]
enum Drag {
    Cells,
    Rows,
    Cols,
    Resize(usize),
    /// Pointer offset from the thumb's top/left edge.
    VScroll(f32),
    HScroll(f32),
}

pub struct SheetView {
    pub name: String,
    /// What is shown: `source`, or a filtered or sorted view of it.
    pub table: Option<Arc<dyn Table>>,
    /// The table as loaded.
    pub source: Option<Arc<dyn Table>>,
    /// Filters and sort asked for.
    pub query: Query,
    /// The query `table` reflects. Lags `query` while a job runs.
    pub shown: Query,
    pub query_job: Option<QueryJob>,
    /// `query` must be run again; whether to keep the cursor on its record.
    query_pending: Option<bool>,
    pub error: Option<String>,
    /// (row, col) of the active cell.
    pub cur: (usize, usize),
    /// Other corner of the selection.
    pub anchor: (usize, usize),
    /// Whole rows/columns selected (by clicking a header).
    pub full: Option<Full>,
    pub scroll_x: f32,
    pub scroll_y: f64,
    /// Column widths, in characters.
    pub col_chars: Vec<f32>,
    pub frozen_rows: usize,
    pub frozen_cols: usize,
    /// Scroll the cursor into view on the next frame.
    pub reveal: bool,
    /// Body rows that fit on screen (for Page Up/Down).
    pub page_rows: usize,
    pub search: Option<Search>,
    drag: Option<Drag>,
}

impl SheetView {
    pub fn new(name: String) -> Self {
        Self {
            name,
            table: None,
            source: None,
            query: Query::default(),
            shown: Query::default(),
            query_job: None,
            query_pending: None,
            error: None,
            cur: (0, 0),
            anchor: (0, 0),
            full: None,
            scroll_x: 0.0,
            scroll_y: 0.0,
            col_chars: Vec::new(),
            frozen_rows: 0,
            frozen_cols: 0,
            reveal: false,
            page_rows: 20,
            search: None,
            drag: None,
        }
    }

    /// Installs a freshly loaded table. On a reload the view keeps its
    /// cursor, scroll, frozen panes, filters and (if the shape matches) widths.
    pub fn set_table(&mut self, table: Arc<dyn Table>, widths: Vec<f32>, frozen_rows: usize) {
        match &self.table {
            None => {
                self.col_chars = widths;
                self.frozen_rows = frozen_rows;
                // Start on the first data row, below the header.
                if self.cur == (0, 0) && frozen_rows < table.rows() {
                    self.cur = (frozen_rows, 0);
                    self.anchor = self.cur;
                }
            }
            Some(old) if old.cols() != table.cols() => self.col_chars = widths,
            Some(_) => {}
        }
        self.col_chars.resize(table.cols(), 10.0);
        self.source = Some(table.clone());
        if self.query.is_empty() || self.table.is_none() {
            self.table = Some(table);
            self.shown = Query::default();
        }
        // A reload keeps showing the old view until the query is run on
        // the new data.
        if !self.query.is_empty() {
            self.query_pending = Some(true);
        }
        self.error = None;
        self.search = None;
        let (nr, nc) = self.dims();
        let fix = |p: (usize, usize)| (p.0.min(nr.saturating_sub(1)), p.1.min(nc.saturating_sub(1)));
        self.cur = fix(self.cur);
        self.anchor = fix(self.anchor);
    }

    /// Asks for new filters or sort; [`SheetView::pump_query`] runs them.
    /// `keep_cursor` keeps the cursor on its record, else it goes to the top.
    pub fn set_query(&mut self, mut q: Query, keep_cursor: bool) {
        if q.is_empty() {
            q = Query::default();
        } else {
            // The header stays on top. Rows frozen when the first condition
            // comes in are the header from then on.
            q.pinned = if self.query.is_empty() { self.frozen_rows } else { self.query.pinned };
        }
        // Equal queries may still differ in how the menu wrote a filter.
        let changed = q != self.query;
        self.query = q;
        if changed {
            self.query_pending = Some(keep_cursor);
        }
    }

    /// Starts the query when asked and installs its result when done.
    /// Returns why it failed, if it did (the previous view stays).
    pub fn pump_query(&mut self, ctx: &egui::Context) -> Option<String> {
        if let Some(keep) = self.query_pending.take() {
            let Some(source) = self.source.clone() else {
                self.query_pending = Some(keep);
                return None;
            };
            if self.query.is_empty() {
                self.query_job = None;
                self.show(source, Query::default(), keep);
            } else {
                self.query_job = Some(QueryJob::start(self.query.clone(), source, ctx.clone(), keep));
            }
        }
        let result = self.query_job.as_ref()?.take();
        let Some(result) = result else {
            ctx.request_repaint_after(Duration::from_millis(100));
            return None;
        };
        let job = self.query_job.take()?;
        match result {
            Ok(view) => {
                self.show(view, job.query.clone(), job.keep_cursor);
                None
            }
            Err(e) => {
                self.query = self.shown.clone();
                Some(e)
            }
        }
    }

    pub fn query_stage(&self) -> Option<Stage> {
        self.query_job.as_ref().map(QueryJob::stage)
    }

    /// Shows `table`, the result of `query`.
    fn show(&mut self, table: Arc<dyn Table>, query: Query, keep_cursor: bool) {
        let old = self.table.as_ref().map(|t| t.source_row(self.cur.0));
        self.table = Some(table.clone());
        self.shown = query;
        self.search = None;
        let (nr, nc) = self.dims();
        if nr == 0 || nc == 0 {
            (self.cur, self.anchor, self.full) = ((0, 0), (0, 0), None);
            return;
        }
        let row = match old.filter(|_| keep_cursor) {
            Some(src) => table.display_row(src).unwrap_or(self.cur.0.min(nr - 1)),
            None => {
                self.scroll_y = 0.0;
                self.frozen_rows.min(nr - 1)
            }
        };
        self.cur = (row, self.cur.1.min(nc - 1));
        match self.full {
            Some(Full::Cols | Full::All) => self.anchor = (row, self.anchor.1.min(nc - 1)),
            _ => {
                self.anchor = self.cur;
                self.full = None;
            }
        }
        self.reveal = true;
    }

    /// Widens columns narrower than `widths` (in characters).
    pub fn widen(&mut self, widths: &[f32]) {
        for (have, &want) in self.col_chars.iter_mut().zip(widths) {
            *have = have.max(want);
        }
    }

    pub fn dims(&self) -> (usize, usize) {
        self.table.as_ref().map_or((0, 0), |t| (t.rows(), t.cols()))
    }

    /// Selected block as (r0, c0, r1, c1), inclusive.
    pub fn selection(&self) -> (usize, usize, usize, usize) {
        let (nr, nc) = self.dims();
        let (lr, hr) = (self.anchor.0.min(self.cur.0), self.anchor.0.max(self.cur.0));
        let (lc, hc) = (self.anchor.1.min(self.cur.1), self.anchor.1.max(self.cur.1));
        let (last_r, last_c) = (nr.saturating_sub(1), nc.saturating_sub(1));
        match self.full {
            None => (lr, lc, hr, hc),
            Some(Full::Rows) => (lr, 0, hr, last_c),
            Some(Full::Cols) => (0, lc, last_r, hc),
            Some(Full::All) => (0, 0, last_r, last_c),
        }
    }

    pub fn is_range(&self) -> bool {
        let (r0, c0, r1, c1) = self.selection();
        r0 != r1 || c0 != c1
    }

    pub fn header_row(&self) -> Option<usize> {
        self.frozen_rows.checked_sub(1)
    }

    pub fn go(&mut self, r: usize, c: usize, extend: bool) {
        let (nr, nc) = self.dims();
        if nr == 0 || nc == 0 {
            return;
        }
        self.cur = (r.min(nr - 1), c.min(nc - 1));
        if !extend {
            self.anchor = self.cur;
            self.full = None;
        }
        self.reveal = true;
    }

    pub fn move_by(&mut self, dr: isize, dc: isize, extend: bool) {
        let r = self.cur.0.saturating_add_signed(dr);
        let c = self.cur.1.saturating_add_signed(dc);
        self.go(r, c, extend);
    }

    /// Cmd+arrow: to the edge of the table. Going up/left stops first at the
    /// frozen panes, then at the very first row/column.
    pub fn edge(&mut self, dr: isize, dc: isize, extend: bool) {
        let (nr, nc) = self.dims();
        if nr == 0 || nc == 0 {
            return;
        }
        let (mut r, mut c) = self.cur;
        if dr < 0 {
            r = if r > self.frozen_rows { self.frozen_rows } else { 0 };
        } else if dr > 0 {
            r = nr - 1;
        }
        if dc < 0 {
            c = if c > self.frozen_cols { self.frozen_cols } else { 0 };
        } else if dc > 0 {
            c = nc - 1;
        }
        self.go(r, c, extend);
    }

    /// Option+arrow: to the edge of the current block of data, like
    /// Ctrl+arrow in Excel.
    pub fn jump(&mut self, dr: isize, dc: isize, extend: bool) {
        let Some(table) = self.table.clone() else { return };
        let (nr, nc) = (table.rows(), table.cols());
        let empty = |p: (usize, usize)| table.cell(p.0, p.1).text.trim().is_empty();
        let step = |p: (usize, usize)| -> Option<(usize, usize)> {
            let r = p.0.checked_add_signed(dr)?;
            let c = p.1.checked_add_signed(dc)?;
            (r < nr && c < nc).then_some((r, c))
        };
        let mut p = self.cur;
        let mut budget = 2_000_000usize;
        if let Some(n) = step(p) {
            if !empty(p) && !empty(n) {
                p = n;
                while let Some(q) = step(p) {
                    if budget == 0 || empty(q) {
                        break;
                    }
                    p = q;
                    budget -= 1;
                }
            } else {
                p = n;
                while empty(p) && budget > 0 {
                    match step(p) {
                        Some(q) => p = q,
                        None => break,
                    }
                    budget -= 1;
                }
            }
        }
        self.go(p.0, p.1, extend);
    }

    /// Freezes rows above and columns left of the cursor, or unfreezes.
    pub fn toggle_freeze(&mut self) {
        if self.frozen_rows > 0 || self.frozen_cols > 0 {
            self.frozen_rows = 0;
            self.frozen_cols = 0;
        } else {
            self.frozen_rows = if (1..=50).contains(&self.cur.0) { self.cur.0 } else { 1 };
            self.frozen_cols = if self.cur.1 <= 10 { self.cur.1 } else { 0 };
        }
        self.reveal = true;
    }

    /// Fits column `c` to its widest value among a sample of rows.
    pub fn autofit(&mut self, c: usize) {
        let Some(table) = self.table.clone() else { return };
        if c >= self.col_chars.len() {
            return;
        }
        let rows = table.rows();
        let near = self.cur.0.saturating_sub(200)..(self.cur.0 + 200).min(rows);
        let widest = (0..rows.min(2000))
            .chain(near)
            .map(|r| table.cell(r, c).text.chars().take(120).count())
            .max()
            .unwrap_or(3);
        self.col_chars[c] = widest.clamp(3, 120) as f32;
    }

    pub fn autofit_all(&mut self) {
        if let Some(table) = self.table.clone() {
            let mut w = crate::data::measure_widths(&*table);
            w.resize(table.cols(), 10.0);
            self.col_chars = w;
        }
    }
}

pub struct GridOpts<'a> {
    pub font_size: f32,
    pub matcher: Option<&'a Matcher>,
    pub current_match: Option<(usize, usize)>,
    /// False while an overlay sits on top of the grid.
    pub interactive: bool,
    /// The column whose menu is open.
    pub menu_col: Option<usize>,
}

#[derive(Default)]
pub struct GridOut {
    /// The user double-clicked a cell.
    pub open_cell: bool,
    /// The grid's own response, for its context menu.
    pub response: Option<Response>,
    /// The user clicked this column's menu button.
    pub menu_click: Option<usize>,
    /// Where the open column menu hangs from: its column, down to the
    /// header row of names.
    pub menu_anchor: Option<Rect>,
}

/// Screen geometry for one frame.
struct Layout {
    rect: Rect,
    cells: Rect,
    body: Rect,
    vbar: Rect,
    hbar: Rect,
    row_h: f32,
    fr: usize,
    fc: usize,
    nrows: usize,
    ncols: usize,
    col_x: Vec<f32>,
    sx: f32,
    sy: f64,
}

impl Layout {
    fn col_left(&self, c: usize) -> f32 {
        if c < self.fc {
            self.cells.left() + self.col_x[c]
        } else {
            self.body.left() + (self.col_x[c] - self.col_x[self.fc]) - self.sx
        }
    }

    fn col_w(&self, c: usize) -> f32 {
        self.col_x[c + 1] - self.col_x[c]
    }

    fn row_top(&self, r: usize) -> f32 {
        if r < self.fr {
            self.cells.top() + r as f32 * self.row_h
        } else {
            self.body.top() + ((r - self.fr) as f64 * self.row_h as f64 - self.sy) as f32
        }
    }

    fn content_w(&self) -> f32 {
        self.col_x[self.ncols] - self.col_x[self.fc]
    }

    fn content_h(&self) -> f64 {
        (self.nrows - self.fr) as f64 * self.row_h as f64
    }

    fn max_sx(&self) -> f32 {
        (self.content_w() - self.body.width()).max(0.0)
    }

    fn max_sy(&self) -> f64 {
        (self.content_h() - self.body.height() as f64).max(0.0)
    }

    fn clamp(&mut self) {
        self.sx = self.sx.clamp(0.0, self.max_sx());
        self.sy = self.sy.clamp(0.0, self.max_sy());
    }

    fn body_rows(&self) -> Range<usize> {
        let first = self.fr + (self.sy / self.row_h as f64).floor() as usize;
        let count = (self.body.height() / self.row_h).ceil() as usize + 1;
        first.min(self.nrows)..(first + count).min(self.nrows)
    }

    fn body_cols(&self) -> Range<usize> {
        let a = self.col_x[self.fc] + self.sx;
        let b = a + self.body.width();
        let first = self
            .col_x
            .partition_point(|&x| x <= a)
            .saturating_sub(1)
            .max(self.fc)
            .min(self.ncols);
        let end = self.col_x.partition_point(|&x| x < b).min(self.ncols).max(first);
        first..end
    }

    fn row_at(&self, y: f32) -> Option<usize> {
        if y < self.cells.top() {
            return None;
        }
        let r = if y < self.body.top() {
            ((y - self.cells.top()) / self.row_h) as usize
        } else {
            self.fr + (((y - self.body.top()) as f64 + self.sy) / self.row_h as f64) as usize
        };
        (r < self.nrows).then_some(r)
    }

    fn col_at(&self, x: f32) -> Option<usize> {
        if x < self.cells.left() {
            return None;
        }
        let cx = if x < self.body.left() {
            x - self.cells.left()
        } else {
            x - self.body.left() + self.sx + self.col_x[self.fc]
        };
        let c = self.col_x.partition_point(|&v| v <= cx).saturating_sub(1);
        (c < self.ncols).then_some(c)
    }

    fn row_at_clamped(&self, y: f32) -> usize {
        let y = y.clamp(self.cells.top(), self.body.bottom() - 1.0);
        self.row_at(y).unwrap_or(self.nrows - 1)
    }

    fn col_at_clamped(&self, x: f32) -> usize {
        let x = x.clamp(self.cells.left(), self.body.right() - 1.0);
        self.col_at(x).unwrap_or(self.ncols - 1)
    }

    fn vthumb(&self) -> Option<Rect> {
        let max = self.max_sy();
        if max <= 0.0 {
            return None;
        }
        let h = self.vbar.height();
        let ratio = (self.body.height() as f64 / self.content_h()).clamp(0.0, 1.0) as f32;
        let th = (h * ratio).max(28.0).min(h);
        let top = self.vbar.top() + (self.sy / max) as f32 * (h - th);
        Some(Rect::from_min_size(pos2(self.vbar.left() + 2.0, top), vec2(self.vbar.width() - 4.0, th)))
    }

    fn hthumb(&self) -> Option<Rect> {
        let max = self.max_sx();
        if max <= 0.0 {
            return None;
        }
        let w = self.hbar.width();
        let ratio = (self.body.width() / self.content_w()).clamp(0.0, 1.0);
        let tw = (w * ratio).max(28.0).min(w);
        let left = self.hbar.left() + (self.sx / max) * (w - tw);
        Some(Rect::from_min_size(pos2(left, self.hbar.top() + 2.0), vec2(tw, self.hbar.height() - 4.0)))
    }

    fn reveal(&mut self, (r, c): (usize, usize)) {
        if r >= self.fr && r < self.nrows {
            let top = (r - self.fr) as f64 * self.row_h as f64;
            let bottom = top + self.row_h as f64;
            let h = self.body.height() as f64;
            if top < self.sy {
                self.sy = top;
            } else if bottom > self.sy + h {
                self.sy = bottom - h;
            }
        }
        if c >= self.fc && c < self.ncols {
            let left = self.col_x[c] - self.col_x[self.fc];
            let right = self.col_x[c + 1] - self.col_x[self.fc];
            let w = self.body.width();
            if left < self.sx {
                self.sx = left;
            } else if right > self.sx + w {
                self.sx = (right - w).min(left);
            }
        }
    }

    /// Clip rectangle of the pane a cell lives in.
    fn pane(&self, frozen_row: bool, frozen_col: bool) -> Rect {
        let (x0, x1) = if frozen_col {
            (self.cells.left(), self.body.left())
        } else {
            (self.body.left(), self.cells.right())
        };
        let (y0, y1) = if frozen_row {
            (self.cells.top(), self.body.top())
        } else {
            (self.body.top(), self.cells.bottom())
        };
        Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Corner,
    ColHeader(usize),
    ColBorder(usize),
    /// The button that opens the column's menu.
    ColMenu(usize),
    RowHeader(usize),
    Cell(usize, usize),
    VBar,
    HBar,
    Nothing,
}

fn hit(l: &Layout, p: Pos2) -> Hit {
    if !l.rect.contains(p) {
        return Hit::Nothing;
    }
    if l.vbar.contains(p) {
        return Hit::VBar;
    }
    if l.hbar.contains(p) {
        return Hit::HBar;
    }
    let in_head = p.y < l.cells.top();
    let in_gutter = p.x < l.cells.left();
    match (in_head, in_gutter) {
        (true, true) => Hit::Corner,
        (true, false) => {
            if p.x > l.cells.right() {
                return Hit::Nothing;
            }
            for c in (0..l.fc).chain(l.body_cols()) {
                let right = l.col_left(c) + l.col_w(c);
                let shown = c < l.fc || right > l.body.left() + 2.0;
                if shown && (p.x - right).abs() <= 4.0 {
                    return Hit::ColBorder(c);
                }
            }
            match l.col_at(p.x) {
                Some(c) if menu_button(l, c).is_some_and(|b| b.x_range().contains(p.x)) => Hit::ColMenu(c),
                Some(c) => Hit::ColHeader(c),
                None => Hit::Nothing,
            }
        }
        (false, true) => l.row_at(p.y).map_or(Hit::Nothing, Hit::RowHeader),
        (false, false) => {
            if p.x > l.cells.right() || p.y > l.cells.bottom() {
                return Hit::Nothing;
            }
            match (l.row_at(p.y), l.col_at(p.x)) {
                (Some(r), Some(c)) => Hit::Cell(r, c),
                _ => Hit::Nothing,
            }
        }
    }
}

/// Columns narrower than this have no menu button (the menu is still in
/// the context menu and on ⇧⌘F).
const MENU_MIN_W: f32 = 40.0;

/// The x range of column `c`'s menu button, at the right of its header
/// (its full height, for an easy target); None if too narrow or hidden.
fn menu_button(l: &Layout, c: usize) -> Option<Rect> {
    let (left, w) = (l.col_left(c), l.col_w(c));
    let right = left + w - 4.0;
    let shown = c < l.fc || right - 16.0 > l.body.left();
    (w >= MENU_MIN_W && shown).then(|| Rect::from_min_max(pos2(right - 16.0, l.rect.top()), pos2(right, l.cells.top())))
}

fn char_width(painter: &Painter, font: &FontId) -> f32 {
    painter.layout_no_wrap("0000000000".to_owned(), font.clone(), Color32::WHITE).size().x / 10.0
}

/// One display line: newlines become ↵, tabs spaces, and text past `max`
/// characters ends in an ellipsis. Returns (text, was_cut).
fn clip_text(s: &str, max: usize) -> (String, bool) {
    let mut out = String::with_capacity(s.len().min(max * 4 + 4));
    let mut n = 0;
    for ch in s.chars() {
        if ch == '\r' {
            continue;
        }
        if n == max {
            out.pop();
            out.push('…');
            return (out, true);
        }
        out.push(match ch {
            '\n' => '↵',
            '\t' => ' ',
            c if c.is_control() => '·',
            c => c,
        });
        n += 1;
    }
    (out, false)
}

fn draw_cell_text(p: &Painter, cr: Rect, cell: &Cell<'_>, font: &FontId, char_w: f32, pad: f32) {
    let avail = cr.width() - 2.0 * pad;
    if cell.text.is_empty() || avail < char_w * 0.5 {
        return;
    }
    // Column widths are rounded to whole points; don't lose a character to that.
    let max_chars = (((avail + 1.0) / char_w).floor() as usize).max(1);
    let (s, cut) = clip_text(&cell.text, max_chars);
    let color = t::kind_color(cell.kind);
    let galley = p.layout_no_wrap(s, font.clone(), color);
    let size = galley.size();
    let x = match (cell.kind, cut) {
        (Kind::Number | Kind::Date, false) => cr.right() - pad - size.x,
        (Kind::Bool | Kind::Error, false) => cr.center().x - size.x / 2.0,
        _ => cr.left() + pad,
    };
    let y = cr.center().y - size.y / 2.0;
    p.with_clip_rect(cr.shrink2(vec2(1.0, 0.0))).galley(pos2(x.round(), y.round()), galley, color);
}

/// ▲ or ▼ in a `size` box around `c`.
fn sort_mark(p: &Painter, c: Pos2, size: f32, desc: bool, color: Color32) {
    let (w, h) = (size / 2.0, size * 0.32);
    let points = if desc {
        vec![pos2(c.x - w, c.y - h), pos2(c.x + w, c.y - h), pos2(c.x, c.y + h)]
    } else {
        vec![pos2(c.x, c.y - h), pos2(c.x + w, c.y + h), pos2(c.x - w, c.y + h)]
    };
    p.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

/// A funnel in a `size` box around `c`.
fn filter_mark(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let h = size / 2.0;
    let neck = c.y + size * 0.08;
    p.add(Shape::convex_polygon(
        vec![pos2(c.x - h, c.y - h), pos2(c.x + h, c.y - h), pos2(c.x, neck + size * 0.12)],
        color,
        Stroke::NONE,
    ));
    let stem = Rect::from_min_max(pos2(c.x - size * 0.11, neck - 1.0), pos2(c.x + size * 0.11, c.y + h));
    p.rect_filled(stem, 0.0, color);
}

/// A small ▾ around `c`.
fn menu_mark(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let (w, h) = (size * 0.36, size * 0.2);
    let points = vec![pos2(c.x - w, c.y - h), pos2(c.x + w, c.y - h), pos2(c.x, c.y + h)];
    p.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

fn cell_in<'b, 'a>(cells: &'b [Cell<'a>], base: usize, c: usize) -> Option<&'b Cell<'a>> {
    c.checked_sub(base).and_then(|i| cells.get(i))
}

pub fn show(ui: &mut Ui, view: &mut SheetView, opts: &GridOpts<'_>) -> GridOut {
    let mut out = GridOut::default();
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::CLICK | Sense::DRAG);
    out.response = Some(resp.clone());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, t::BG);

    let Some(table) = view.table.clone() else { return out };
    let (nrows, ncols) = (table.rows(), table.cols());
    let filtered = !view.shown.is_empty();
    const NO_MATCH: &str = "nenhuma linha passa pelo filtro";
    if nrows == 0 || ncols == 0 {
        let msg = if filtered { NO_MATCH } else { "arquivo vazio" };
        painter.text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(14.0), t::TEXT_DIM);
        return out;
    }
    view.col_chars.resize(ncols, 10.0);

    // Metrics.
    let font = FontId::monospace(opts.font_size);
    let small = FontId::monospace((opts.font_size - 1.5).max(8.0));
    let char_w = char_width(&painter, &font);
    let small_w = char_width(&painter, &small);
    let row_h = (opts.font_size * 1.75).round();
    let pad = (char_w * 0.8).round().max(4.0);
    // While rows are still being counted, size for the expected total so
    // the gutter does not keep widening. Row numbers are the file's.
    let label_rows = table.indexing().map_or(table.source_rows(), |ix| ix.estimated_rows.max(nrows));
    let gutter_w = ((label_rows.to_string().len().max(3)) as f32 * small_w + 2.0 * pad).round();

    let mut col_x = Vec::with_capacity(ncols + 1);
    col_x.push(0.0f32);
    let mut acc = 0.0f32;
    for &w in &view.col_chars {
        acc += (w * char_w + 2.0 * pad).round();
        col_x.push(acc);
    }

    let cells = Rect::from_min_max(
        pos2(rect.left() + gutter_w, rect.top() + row_h),
        pos2(rect.right() - SCROLLBAR, rect.bottom() - SCROLLBAR),
    );
    if cells.width() < 20.0 || cells.height() < row_h {
        return out;
    }
    let max_fr = ((cells.height() * 0.6) / row_h).floor() as usize;
    let fr = view.frozen_rows.min(nrows).min(max_fr);
    let mut fc = view.frozen_cols.min(ncols);
    while fc > 0 && col_x[fc] > cells.width() * 0.6 {
        fc -= 1;
    }
    let body = Rect::from_min_max(pos2(cells.left() + col_x[fc], cells.top() + fr as f32 * row_h), cells.max);
    let mut l = Layout {
        rect,
        cells,
        body,
        vbar: Rect::from_min_max(pos2(cells.right(), body.top()), pos2(rect.right(), body.bottom())),
        hbar: Rect::from_min_max(pos2(body.left(), cells.bottom()), pos2(body.right(), rect.bottom())),
        row_h,
        fr,
        fc,
        nrows,
        ncols,
        col_x,
        sx: view.scroll_x,
        sy: view.scroll_y,
    };
    view.page_rows = ((body.height() / row_h).floor() as usize).max(1);

    // Input.
    let (pressed, down, ptr, hover, shift, dbl, wheel, secondary) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_down(),
            i.pointer.interact_pos(),
            i.pointer.hover_pos(),
            i.modifiers.shift,
            i.pointer.button_double_clicked(PointerButton::Primary),
            i.smooth_scroll_delta,
            i.pointer.secondary_pressed(),
        )
    });
    let hovering = opts.interactive && resp.hovered();
    if hovering {
        l.sx -= wheel.x;
        l.sy -= wheel.y as f64;
    }
    if view.reveal {
        l.clamp();
        l.reveal(view.cur);
        view.reveal = false;
    }
    l.clamp();

    // With the column menu open, another column's button moves it there.
    if !opts.interactive && opts.menu_col.is_some() && pressed && resp.hovered()
        && let Some(Hit::ColMenu(c)) = ptr.map(|p| hit(&l, p)) {
            out.menu_click = Some(c);
        }
    if hovering && pressed
        && let Some(p) = ptr {
            match hit(&l, p) {
                Hit::Corner => {
                    view.full = Some(Full::All);
                }
                Hit::ColBorder(c) => view.drag = Some(Drag::Resize(c)),
                Hit::ColMenu(c) => {
                    let (_, c0, _, c1) = view.selection();
                    if view.full != Some(Full::Cols) || !(c0..=c1).contains(&c) {
                        view.anchor = (view.cur.0, c);
                        view.cur.1 = c;
                        view.full = Some(Full::Cols);
                    }
                    out.menu_click = Some(c);
                }
                Hit::ColHeader(c) => {
                    if !shift {
                        view.anchor = (view.cur.0, c);
                    }
                    view.cur.1 = c;
                    view.full = Some(Full::Cols);
                    view.drag = Some(Drag::Cols);
                }
                Hit::RowHeader(r) => {
                    if !shift {
                        view.anchor = (r, view.cur.1);
                    }
                    view.cur.0 = r;
                    view.full = Some(Full::Rows);
                    view.drag = Some(Drag::Rows);
                }
                Hit::Cell(r, c) => {
                    view.go(r, c, shift);
                    view.drag = Some(Drag::Cells);
                }
                Hit::VBar => {
                    if let Some(th) = l.vthumb() {
                        if th.contains(p) {
                            view.drag = Some(Drag::VScroll(p.y - th.top()));
                        } else {
                            let page = l.body.height() as f64 * 0.9;
                            l.sy += if p.y < th.top() { -page } else { page };
                        }
                    }
                }
                Hit::HBar => {
                    if let Some(th) = l.hthumb() {
                        if th.contains(p) {
                            view.drag = Some(Drag::HScroll(p.x - th.left()));
                        } else {
                            let page = l.body.width() * 0.9;
                            l.sx += if p.x < th.left() { -page } else { page };
                        }
                    }
                }
                Hit::Nothing => {}
            }
        }

    // Right click: the context menu acts on the cursor, so put it on what
    // was clicked, unless that is already selected.
    if hovering && secondary
        && let Some(p) = ptr {
            let (r0, c0, r1, c1) = view.selection();
            match hit(&l, p) {
                Hit::Cell(r, c) if !(r0..=r1).contains(&r) || !(c0..=c1).contains(&c) => view.go(r, c, false),
                Hit::ColHeader(c) | Hit::ColBorder(c) | Hit::ColMenu(c)
                    if view.full != Some(Full::Cols) || !(c0..=c1).contains(&c) =>
                {
                    view.anchor = (view.cur.0, c);
                    view.cur.1 = c;
                    view.full = Some(Full::Cols);
                }
                _ => {}
            }
        }

    if hovering && dbl
        && let Some(p) = ptr {
            match hit(&l, p) {
                Hit::ColBorder(c) => view.autofit(c),
                Hit::Cell(..) if !shift => out.open_cell = true,
                _ => {}
            }
        }

    if let (Some(drag), Some(p), true) = (view.drag, ptr, down) {
        let autoscroll = |l: &mut Layout, vertical: bool, horizontal: bool| {
            let mut moved = false;
            if vertical {
                if p.y > l.body.bottom() {
                    l.sy += ((p.y - l.body.bottom()) * 0.5) as f64;
                    moved = true;
                } else if p.y < l.cells.top() {
                    l.sy -= ((l.cells.top() - p.y) * 0.5) as f64;
                    moved = true;
                }
            }
            if horizontal {
                if p.x > l.body.right() {
                    l.sx += (p.x - l.body.right()) * 0.5;
                    moved = true;
                } else if p.x < l.cells.left() {
                    l.sx -= (l.cells.left() - p.x) * 0.5;
                    moved = true;
                }
            }
            if moved {
                ui.ctx().request_repaint();
            }
        };
        match drag {
            Drag::Cells => {
                view.cur = (l.row_at_clamped(p.y), l.col_at_clamped(p.x));
                autoscroll(&mut l, true, true);
            }
            Drag::Rows => {
                view.cur.0 = l.row_at_clamped(p.y);
                autoscroll(&mut l, true, false);
            }
            Drag::Cols => {
                view.cur.1 = l.col_at_clamped(p.x);
                autoscroll(&mut l, false, true);
            }
            Drag::Resize(c) => {
                if c < view.col_chars.len() {
                    let w = p.x - l.col_left(c);
                    view.col_chars[c] = ((w - 2.0 * pad) / char_w).clamp(1.0, 400.0);
                }
            }
            Drag::VScroll(grab) => {
                if let Some(th) = l.vthumb() {
                    let travel = (l.vbar.height() - th.height()).max(1.0);
                    let f = ((p.y - grab - l.vbar.top()) / travel).clamp(0.0, 1.0);
                    l.sy = f as f64 * l.max_sy();
                }
            }
            Drag::HScroll(grab) => {
                if let Some(th) = l.hthumb() {
                    let travel = (l.hbar.width() - th.width()).max(1.0);
                    let f = ((p.x - grab - l.hbar.left()) / travel).clamp(0.0, 1.0);
                    l.sx = f * l.max_sx();
                }
            }
        }
    }
    if !down {
        view.drag = None;
    }
    l.clamp();
    view.scroll_x = l.sx;
    view.scroll_y = l.sy;

    if opts.interactive {
        let resizing = matches!(view.drag, Some(Drag::Resize(_)));
        let on_border = hover.is_some_and(|p| resp.hovered() && matches!(hit(&l, p), Hit::ColBorder(_)));
        if resizing || on_border {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeColumn);
        } else if view.drag.is_none() && hover.is_some_and(|p| resp.hovered() && matches!(hit(&l, p), Hit::ColMenu(_))) {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
    }

    // Data for the visible rows.
    let body_rows = l.body_rows();
    let body_cols = l.body_cols();
    let base = if fc > 0 { 0 } else { body_cols.start };
    let end = body_cols.end.max(fc);
    let rows: Vec<(usize, Vec<Cell<'_>>)> = (0..fr)
        .chain(body_rows.clone())
        .map(|r| (r, table.row_cells(r, base, end)))
        .collect();

    let (s_r0, s_c0, s_r1, s_c1) = view.selection();
    let range = view.is_range();
    let in_sel = |r: usize, c: usize| r >= s_r0 && r <= s_r1 && c >= s_c0 && c <= s_c1;
    let frozen_cols: Vec<usize> = (0..fc).collect();
    let scroll_cols: Vec<usize> = body_cols.clone().collect();
    let line = Stroke::new(1.0, t::LINE);

    // Cells, pane by pane.
    for (frozen_row, frozen_col) in [(true, true), (true, false), (false, true), (false, false)] {
        let cols = if frozen_col { &frozen_cols } else { &scroll_cols };
        let clip = l.pane(frozen_row, frozen_col);
        if cols.is_empty() || clip.width() <= 0.0 || clip.height() <= 0.0 {
            continue;
        }
        let p = painter.with_clip_rect(clip);
        for (r, row_cells) in rows.iter().filter(|(r, _)| (*r < fr) == frozen_row) {
            let r = *r;
            let y = l.row_top(r);
            let row_rect = Rect::from_min_size(pos2(clip.left(), y), vec2(clip.width(), row_h));
            let bg = if r < fr {
                t::FROZEN_BG
            } else if r % 2 == 1 {
                t::BG_ALT
            } else {
                t::BG
            };
            if bg != t::BG {
                p.rect_filled(row_rect, 0.0, bg);
            }
            if !range && r == view.cur.0 && r >= fr {
                p.rect_filled(row_rect, 0.0, t::CUR_ROW_BG);
            }
            for &c in cols {
                let cr = Rect::from_min_size(pos2(l.col_left(c), y), vec2(l.col_w(c), row_h));
                if range && in_sel(r, c) {
                    p.rect_filled(cr, 0.0, t::SEL_BG);
                }
                let Some(cell) = cell_in(row_cells, base, c) else { continue };
                if let Some(m) = opts.matcher
                    && !cell.text.is_empty() && m.is_match(&cell.text) {
                        let fill = if opts.current_match == Some((r, c)) { t::MATCH_CUR_BG } else { t::MATCH_BG };
                        p.rect_filled(cr.shrink(1.0), 2.0, fill);
                    }
                draw_cell_text(&p, cr, cell, &font, char_w, pad);
            }
            p.hline(clip.x_range(), (y + row_h).round() - 0.5, line);
        }
        for &c in cols {
            p.vline((l.col_left(c) + l.col_w(c)).round() - 0.5, clip.y_range(), line);
        }
    }

    // Selection outline and cursor.
    for (frozen_row, frozen_col) in [(true, true), (true, false), (false, true), (false, false)] {
        let p = painter.with_clip_rect(l.pane(frozen_row, frozen_col));
        if range {
            let x0 = l.col_left(s_c0);
            let x1 = l.col_left(s_c1) + l.col_w(s_c1);
            let y0 = l.row_top(s_r0);
            let y1 = l.row_top(s_r1) + row_h;
            let block = Rect::from_min_max(pos2(x0, y0.max(-1e6)), pos2(x1, y1.min(1e6)));
            p.rect_stroke(block, 0.0, Stroke::new(1.0, t::ACCENT), StrokeKind::Inside);
        }
        let (cr, cc) = view.cur;
        if (cr < fr) == frozen_row && (cc < fc) == frozen_col && cr < nrows && cc < ncols {
            let cell = Rect::from_min_size(pos2(l.col_left(cc), l.row_top(cr)), vec2(l.col_w(cc), row_h));
            p.rect_stroke(cell, 1.0, Stroke::new(2.0, t::ACCENT), StrokeKind::Inside);
        }
    }
    if fr > 0 {
        painter.hline(cells.x_range(), body.top() - 0.5, Stroke::new(1.0, t::LINE_STRONG));
    }
    if fc > 0 {
        painter.vline(body.left() - 0.5, cells.y_range(), Stroke::new(1.0, t::LINE_STRONG));
    }
    if filtered && nrows <= fr {
        let at = pos2(cells.center().x, body.top() + 3.0 * row_h);
        let galley = painter.layout_no_wrap(NO_MATCH.to_owned(), FontId::proportional(14.0), t::TEXT_DIM);
        let r = Rect::from_center_size(at, galley.size() + vec2(28.0, 14.0));
        painter.rect_filled(r, 6.0, t::BG);
        painter.galley(r.center() - galley.size() / 2.0, galley, t::TEXT_DIM);
    }

    // Column letters, with marks for the sort and filters.
    let head = Rect::from_min_max(pos2(rect.left(), rect.top()), pos2(rect.right(), cells.top()));
    let live = opts.interactive || opts.menu_col.is_some();
    let hover_hit = hover.filter(|_| live && resp.hovered() && view.drag.is_none()).map(|p| hit(&l, p));
    let head_hover = match hover_hit {
        Some(Hit::ColHeader(c) | Hit::ColMenu(c)) => Some(c),
        _ => None,
    };
    if let Some(c) = opts.menu_col.filter(|&c| c < ncols && (c < l.fc || l.body_cols().contains(&c))) {
        let names = if fr > 0 { row_h } else { 0.0 };
        let left = l.col_left(c).max(if c < l.fc { cells.left() } else { body.left() });
        out.menu_anchor = Some(Rect::from_min_max(pos2(left, rect.top()), pos2(l.col_left(c) + l.col_w(c), cells.top() + names)));
    }
    painter.rect_filled(head, 0.0, t::HEADER_BG);
    let whole_cols = matches!(view.full, Some(Full::Cols | Full::All));
    for frozen_col in [true, false] {
        let cols = if frozen_col { &frozen_cols } else { &scroll_cols };
        let (x0, x1) = if frozen_col { (cells.left(), body.left()) } else { (body.left(), cells.right()) };
        let p = painter.with_clip_rect(Rect::from_min_max(pos2(x0, head.top()), pos2(x1, head.bottom())));
        for &c in cols {
            let hr = Rect::from_min_size(pos2(l.col_left(c), head.top()), vec2(l.col_w(c), head.height()));
            let selected = c >= s_c0 && c <= s_c1;
            if selected {
                p.rect_filled(hr, 0.0, if whole_cols { t::SEL_BG } else { t::HOVER });
            }
            let color = if selected { t::ACCENT } else { t::TEXT_DIM };
            let mark = (opts.font_size * 0.62).round();
            let filtered = view.query.is_filtered(c);
            let mut x = hr.right() - pad.min(8.0) - mark / 2.0;
            // The menu button: a funnel when filtered, else a ▾ on hover.
            if let Some(b) = menu_button(&l, c) {
                let open = opts.menu_col == Some(c);
                let over = head_hover == Some(c);
                let on_button = over && hover_hit == Some(Hit::ColMenu(c));
                let b = Rect::from_center_size(pos2(b.center().x, hr.center().y), vec2(16.0, 16.0_f32.min(hr.height() - 4.0)));
                if open || on_button {
                    p.rect_filled(b, 3.0, if open { t::CHIP_ON } else { t::HOVER });
                }
                if filtered {
                    filter_mark(&p, b.center(), mark, if open { t::TEXT } else { t::ACCENT });
                } else if open || over {
                    menu_mark(&p, b.center(), mark + 2.0, if open || on_button { t::TEXT } else { t::TEXT_DIM });
                }
                x = b.left() - 3.0 - mark / 2.0;
                if let Some(s) = view.query.sort.filter(|s| s.col == c) {
                    sort_mark(&p, pos2(x, hr.center().y), mark, s.desc, t::ACCENT);
                    x -= mark + 3.0;
                }
                x = x.min(b.left() - 1.0);
            } else {
                if let Some(s) = view.query.sort.filter(|s| s.col == c) {
                    sort_mark(&p, pos2(x, hr.center().y), mark, s.desc, t::ACCENT);
                    x -= mark + 3.0;
                }
                if filtered {
                    filter_mark(&p, pos2(x, hr.center().y), mark, t::ACCENT);
                    x -= mark + 3.0;
                }
            }
            // Keep the letter clear of the marks in narrow columns.
            let marks_left = x + mark / 2.0;
            let letter_x = if marks_left < hr.right() - 1.0 {
                hr.center().x.min((hr.left() + marks_left) / 2.0 + 1.0)
            } else {
                hr.center().x
            };
            p.text(pos2(letter_x, hr.center().y), Align2::CENTER_CENTER, col_name(c), small.clone(), color);
            p.vline(hr.right().round() - 0.5, hr.y_range(), line);
        }
    }
    painter.hline(rect.x_range(), cells.top() - 0.5, Stroke::new(1.0, t::LINE_STRONG));

    // Row numbers.
    let gutter = Rect::from_min_max(pos2(rect.left(), cells.top()), pos2(cells.left(), rect.bottom()));
    painter.rect_filled(gutter, 0.0, t::HEADER_BG);
    let whole_rows = matches!(view.full, Some(Full::Rows | Full::All));
    for (r, _) in &rows {
        let r = *r;
        let clip = if r < fr {
            Rect::from_min_max(gutter.min, pos2(gutter.right(), body.top()))
        } else {
            Rect::from_min_max(pos2(gutter.left(), body.top()), pos2(gutter.right(), cells.bottom()))
        };
        let p = painter.with_clip_rect(clip);
        let rr = Rect::from_min_size(pos2(gutter.left(), l.row_top(r)), vec2(gutter.width(), row_h));
        let selected = r >= s_r0 && r <= s_r1;
        if selected {
            p.rect_filled(rr, 0.0, if whole_rows { t::SEL_BG } else { t::HOVER });
        }
        // A filtered or sorted view numbers rows as in the file, tinted.
        let color = if selected {
            t::ACCENT
        } else if filtered && r >= view.shown.pinned {
            t::ROWNUM_VIEW
        } else {
            t::TEXT_FAINT
        };
        let label = (table.source_row(r) + 1).to_string();
        p.text(pos2(rr.right() - pad, rr.center().y), Align2::RIGHT_CENTER, label, small.clone(), color);
    }
    painter.vline(cells.left() - 0.5, rect.y_range(), Stroke::new(1.0, t::LINE_STRONG));
    painter.rect_filled(Rect::from_min_max(rect.min, pos2(cells.left(), cells.top())), 0.0, t::HEADER_BG);

    // Scrollbars.
    let thumb = |hot: bool| if hot { t::SCROLL_THUMB_HOT } else { t::SCROLL_THUMB };
    if let Some(th) = l.vthumb() {
        let hot = matches!(view.drag, Some(Drag::VScroll(_))) || hover.is_some_and(|p| l.vbar.contains(p));
        painter.rect_filled(th, 3.0, thumb(hot));
    }
    if let Some(th) = l.hthumb() {
        let hot = matches!(view.drag, Some(Drag::HScroll(_))) || hover.is_some_and(|p| l.hbar.contains(p));
        painter.rect_filled(th, 3.0, thumb(hot));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_text() {
        assert_eq!(clip_text("abc", 5), ("abc".to_string(), false));
        assert_eq!(clip_text("abcdef", 3), ("ab…".to_string(), true));
        assert_eq!(clip_text("a\r\nb", 5), ("a↵b".to_string(), false));
        assert_eq!(clip_text("çãé", 3), ("çãé".to_string(), false));
    }

    #[test]
    fn freeze_toggle() {
        let mut v = SheetView::new("x".into());
        v.cur = (3, 1);
        v.toggle_freeze();
        assert_eq!((v.frozen_rows, v.frozen_cols), (3, 1));
        v.toggle_freeze();
        assert_eq!((v.frozen_rows, v.frozen_cols), (0, 0));
    }

    #[test]
    fn navigation() {
        use crate::data::csv::CsvTable;
        let mut v = SheetView::new("x".into());
        let table = CsvTable::from_text("a,b,c\n1,,3\n4,,6\n,,\n7,8,9\n".into(), b',', "UTF-8");
        v.set_table(Arc::new(table), vec![3.0; 3], 1);
        v.go(1, 0, false);
        v.jump(1, 0, false);
        assert_eq!(v.cur, (2, 0));
        v.jump(1, 0, false);
        assert_eq!(v.cur, (4, 0));
        v.edge(-1, 0, false);
        assert_eq!(v.cur, (1, 0));
        v.edge(-1, 0, false);
        assert_eq!(v.cur, (0, 0));
        v.move_by(-5, -5, false);
        assert_eq!(v.cur, (0, 0));
        v.move_by(2, 2, true);
        assert_eq!(v.selection(), (0, 0, 2, 2));
        v.full = Some(Full::Cols);
        assert_eq!(v.selection(), (0, 0, 4, 2));
    }
}
