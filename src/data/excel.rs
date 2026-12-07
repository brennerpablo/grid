//! Workbooks (xlsx, xlsm, xlsb, xls, ods) through calamine. Sheets are loaded
//! one after the other, so the first one shows up before the rest are read.

use std::borrow::Cow;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::Arc;

use calamine::{Data, ExcelDateTime, Range, Reader, open_workbook_auto};

use super::{Cell, Kind, LoadMsg, Progress, Table, measure_widths};
use crate::util::format_float;

pub struct SheetTable {
    range: Range<Data>,
    rows: usize,
    cols: usize,
}

impl SheetTable {
    pub fn new(range: Range<Data>) -> Self {
        // Absolute coordinates, so "C12" here is C12 in Excel too.
        let (rows, cols) = match range.end() {
            Some((r, c)) => (r as usize + 1, c as usize + 1),
            None => (0, 0),
        };
        Self { range, rows, cols }
    }

    fn first_row(&self) -> usize {
        self.range.start().map_or(0, |(r, _)| r as usize)
    }

    fn get(&self, r: usize, c: usize) -> Option<&Data> {
        if r >= self.rows || c >= self.cols {
            return None;
        }
        self.range.get_value((r as u32, c as u32))
    }
}

impl Table for SheetTable {
    fn rows(&self) -> usize {
        self.rows
    }

    fn cols(&self) -> usize {
        self.cols
    }

    fn row_cells(&self, r: usize, c0: usize, c1: usize) -> Vec<Cell<'_>> {
        let c1 = c1.min(self.cols);
        (c0..c1)
            .map(|c| self.get(r, c).map_or_else(Cell::empty, data_cell))
            .collect()
    }

    fn info(&self) -> String {
        "planilha".into()
    }
}

fn data_cell(d: &Data) -> Cell<'_> {
    let (text, kind): (Cow<'_, str>, Kind) = match d {
        Data::Empty => return Cell::empty(),
        Data::String(s) => {
            let kind = if s.trim().is_empty() { Kind::Empty } else { Kind::Text };
            (Cow::Borrowed(s.as_str()), kind)
        }
        Data::Int(i) => (Cow::Owned(i.to_string()), Kind::Number),
        Data::Float(f) => (Cow::Owned(format_float(*f)), Kind::Number),
        Data::Bool(b) => (Cow::Borrowed(if *b { "TRUE" } else { "FALSE" }), Kind::Bool),
        Data::DateTime(dt) => (Cow::Owned(format_datetime(dt)), Kind::Date),
        Data::DateTimeIso(s) | Data::DurationIso(s) => (Cow::Borrowed(s.as_str()), Kind::Date),
        Data::Error(e) => (Cow::Owned(e.to_string()), Kind::Error),
    };
    Cell { text, kind }
}

fn format_datetime(dt: &ExcelDateTime) -> String {
    let v = dt.as_f64();
    if dt.is_duration() || (0.0..1.0).contains(&v) {
        let secs = (v * 86_400.0).round() as i64;
        let sign = if secs < 0 { "-" } else { "" };
        let secs = secs.abs();
        return format!("{sign}{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60);
    }
    let (y, mo, d, h, mi, s, _) = dt.to_ymd_hms_milli();
    if h == 0 && mi == 0 && s == 0 {
        format!("{y:04}-{mo:02}-{d:02}")
    } else {
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
    }
}

/// Every sheet that reads, on this thread.
pub fn open_blocking(path: &Path) -> Result<Vec<(String, Arc<dyn Table>)>, String> {
    let mut wb = open_workbook_auto(path).map_err(|e| e.to_string())?;
    let names = wb.sheet_names();
    Ok(names
        .into_iter()
        .filter_map(|name| {
            let range = wb.worksheet_range(&name).ok()?;
            Some((name, Arc::new(SheetTable::new(range)) as Arc<dyn Table>))
        })
        .collect())
}

pub fn load(
    path: &Path,
    tx: &Sender<LoadMsg>,
    progress: &Progress,
    ctx: &eframe::egui::Context,
) -> Result<(), String> {
    progress.phase.store(2, Ordering::Relaxed);
    let mut wb = open_workbook_auto(path).map_err(|e| e.to_string())?;
    let names = wb.sheet_names();
    if names.is_empty() {
        return Err("a pasta de trabalho não tem planilhas".into());
    }
    let _ = tx.send(LoadMsg::Sheets(names.clone()));
    ctx.request_repaint();
    for (index, name) in names.iter().enumerate() {
        if progress.cancelled() {
            return Ok(());
        }
        let msg = match wb.worksheet_range(name) {
            Ok(range) => {
                let table = SheetTable::new(range);
                let widths = measure_widths(&table);
                let first = table.first_row();
                let frozen_rows = if table.rows() > first + 1 && first < 10 { first + 1 } else { 0 };
                LoadMsg::Sheet { index, table: Arc::new(table), widths, frozen_rows }
            }
            Err(e) => LoadMsg::SheetError { index, error: e.to_string() },
        };
        if tx.send(msg).is_err() {
            return Ok(());
        }
        ctx.request_repaint();
    }
    Ok(())
}
