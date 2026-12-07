//! A table seen through a filter or a sort: some of the source's rows, maybe
//! in another order. The first `pinned` rows (the header) stay on top.
//!
//! Single rows are read from the source as they are drawn. Scans that touch
//! many rows (search, totals) visit the source in file order instead, which a
//! memory-mapped CSV reads quickly, and translate positions back.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::{Cell, FindJob, IndexState, Matcher, Table};

pub struct ViewTable {
    base: Arc<dyn Table>,
    pinned: usize,
    /// Source rows shown below the pinned ones, in display order.
    rows: Vec<u32>,
    /// `rows` is increasing: filtered only, still in file order.
    in_order: bool,
    /// (source row, display row) of `rows`, by source row. Sorted views only.
    inverse: Vec<(u32, u32)>,
}

impl ViewTable {
    /// `rows` must be source rows at or past `pinned`, each at most once.
    pub fn new(base: Arc<dyn Table>, pinned: usize, rows: Vec<u32>, in_order: bool) -> Self {
        let pinned = pinned.min(base.rows());
        let inverse = if in_order {
            Vec::new()
        } else {
            let mut inv: Vec<(u32, u32)> =
                rows.iter().enumerate().map(|(i, &s)| (s, (pinned + i) as u32)).collect();
            inv.sort_unstable();
            inv
        };
        Self { base, pinned, rows, in_order, inverse }
    }

    fn src(&self, r: usize) -> Option<usize> {
        if r < self.pinned {
            Some(r)
        } else {
            self.rows.get(r - self.pinned).map(|&s| s as usize)
        }
    }

    /// Calls `f(display row, cells)` for (source row, display row) pairs
    /// given in increasing source order, reading each run of consecutive
    /// rows in one pass. False if `f` stopped it.
    fn walk(
        &self,
        pairs: impl Iterator<Item = (usize, usize)>,
        c0: usize,
        c1: usize,
        f: &mut dyn FnMut(usize, &[Cell<'_>]) -> bool,
    ) -> bool {
        let mut pairs = pairs.peekable();
        while let Some((s0, d0)) = pairs.next() {
            let mut n = 1;
            while pairs.peek() == Some(&(s0 + n, d0 + n)) {
                pairs.next();
                n += 1;
            }
            let (mut k, mut stopped) = (0, false);
            self.base.each_row(s0, s0 + n, c0, c1, &mut |_, cells| {
                let go = f(d0 + k, cells);
                k += 1;
                stopped = !go;
                go
            });
            if stopped {
                return false;
            }
        }
        true
    }
}

impl Table for ViewTable {
    fn rows(&self) -> usize {
        self.pinned + self.rows.len()
    }

    fn cols(&self) -> usize {
        self.base.cols()
    }

    fn row_cells(&self, r: usize, c0: usize, c1: usize) -> Vec<Cell<'_>> {
        match self.src(r) {
            Some(s) => self.base.row_cells(s, c0, c1),
            None => Vec::new(),
        }
    }

    fn decimal_comma(&self) -> bool {
        self.base.decimal_comma()
    }

    fn info(&self) -> String {
        self.base.info()
    }

    /// Views are made once the source is fully indexed.
    fn indexing(&self) -> Option<IndexState> {
        None
    }

    fn each_row(&self, r0: usize, r1: usize, c0: usize, c1: usize, f: &mut dyn FnMut(usize, &[Cell<'_>]) -> bool) {
        let r1 = r1.min(self.rows());
        if self.in_order {
            self.walk((r0..r1).filter_map(|r| self.src(r).map(|s| (s, r))), c0, c1, f);
            return;
        }
        for r in r0..r1 {
            if let Some(s) = self.src(r)
                && !f(r, &self.base.row_cells(s, c0, c1))
            {
                return;
            }
        }
    }

    fn each_row_any_order(
        &self,
        r0: usize,
        r1: usize,
        c0: usize,
        c1: usize,
        f: &mut dyn FnMut(usize, &[Cell<'_>]) -> bool,
    ) {
        if self.in_order {
            return self.each_row(r0, r1, c0, c1, f);
        }
        let r1 = r1.min(self.rows());
        // Pinned rows come first in the file too.
        let head = (r0..r1.min(self.pinned)).map(|r| (r, r));
        let body = self
            .inverse
            .iter()
            .map(|&(s, d)| (s as usize, d as usize))
            .filter(|&(_, d)| d >= r0 && d < r1);
        self.walk(head.chain(body), c0, c1, f);
    }

    fn source_row(&self, r: usize) -> usize {
        self.src(r).unwrap_or(r)
    }

    fn display_row(&self, src: usize) -> Option<usize> {
        if src < self.pinned {
            return Some(src);
        }
        let s = u32::try_from(src).ok()?;
        if self.in_order {
            self.rows.binary_search(&s).ok().map(|i| self.pinned + i)
        } else {
            let i = self.inverse.binary_search_by_key(&s, |p| p.0).ok()?;
            Some(self.inverse[i].1 as usize)
        }
    }

    fn source_rows(&self) -> usize {
        self.base.rows()
    }

    /// Searches the source (fast, in file order) on a helper thread and
    /// moves what it finds to where it is shown. A filtered view gets its
    /// results in order as they come; a sorted one only at the end.
    fn find_all(&self, m: &Matcher, job: &FindJob, limit: usize) {
        let sub = FindJob::default();
        let mut later: Vec<(usize, usize)> = Vec::new();
        let drain = |later: &mut Vec<(usize, usize)>| {
            let mut batch: Vec<(usize, usize)> = sub
                .take()
                .into_iter()
                .filter_map(|(r, c)| self.display_row(r).map(|d| (d, c)))
                .collect();
            if self.in_order {
                batch.truncate(limit.saturating_sub(job.found()));
                job.push(&mut batch);
            } else {
                later.append(&mut batch);
                if later.len() > limit.saturating_mul(2) {
                    later.sort_unstable();
                    later.truncate(limit);
                }
            }
            job.set_progress(sub.progress() as f64);
            if job.cancelled() || job.found() >= limit {
                sub.cancel.store(true, Ordering::Relaxed);
            }
        };
        std::thread::scope(|s| {
            let search = s.spawn(|| self.base.find_all(m, &sub, usize::MAX));
            loop {
                let finished = search.is_finished();
                drain(&mut later);
                if finished {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        drain(&mut later);
        if job.cancelled() {
            return;
        }
        later.sort_unstable();
        later.truncate(limit.saturating_sub(job.found()));
        job.push(&mut later);
        job.set_progress(1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::csv::CsvTable;

    fn csv(rows: usize) -> Arc<dyn Table> {
        let mut s = String::from("n,dobro\n");
        for i in 0..rows {
            s.push_str(&format!("{i},{}\n", i * 2));
        }
        Arc::new(CsvTable::from_text(s, b',', "UTF-8"))
    }

    fn texts(t: &dyn Table, col: usize) -> Vec<String> {
        (0..t.rows()).map(|r| t.cell(r, col).text.into_owned()).collect()
    }

    #[test]
    fn maps_rows_both_ways() {
        let base = csv(10);
        // Rows 1..=10 hold 0..=9; keep 2, 5, 6 (rows 3, 6, 7).
        let v = ViewTable::new(base.clone(), 1, vec![3, 6, 7], true);
        assert_eq!(texts(&v, 0), ["n", "2", "5", "6"]);
        assert_eq!((v.source_row(0), v.source_row(2)), (0, 6));
        assert_eq!((v.display_row(0), v.display_row(7), v.display_row(4)), (Some(0), Some(3), None));
        assert_eq!(v.source_rows(), 11);

        let v = ViewTable::new(base, 1, vec![7, 3, 6], false);
        assert_eq!(texts(&v, 0), ["n", "6", "2", "5"]);
        assert_eq!((v.display_row(3), v.display_row(7), v.display_row(5)), (Some(2), Some(1), None));
    }

    #[test]
    fn walks_in_runs_and_any_order() {
        let base = csv(50);
        let rows: Vec<u32> = (1..=50).filter(|r| r % 3 != 0).collect();
        let v = ViewTable::new(base.clone(), 1, rows.clone(), true);
        let mut seen = Vec::new();
        v.each_row(0, v.rows(), 0, 1, &mut |r, cells| {
            assert_eq!(cells[0].text, v.cell(r, 0).text);
            seen.push(r);
            true
        });
        assert_eq!(seen, (0..v.rows()).collect::<Vec<_>>());

        let mut rev = rows;
        rev.reverse();
        let v = ViewTable::new(base, 1, rev, false);
        let mut seen = Vec::new();
        v.each_row_any_order(2, 20, 0, 2, &mut |r, cells| {
            assert_eq!(cells[1].text, v.cell(r, 1).text);
            seen.push(r);
            true
        });
        seen.sort();
        assert_eq!(seen, (2..20).collect::<Vec<_>>());
    }

    #[test]
    fn finds_in_display_order() {
        let base = csv(30);
        let find = |t: &dyn Table, q: &str| {
            let job = FindJob::default();
            t.find_all(&Matcher::new(q, false, false).unwrap(), &job, usize::MAX);
            job.take()
        };
        // Values 0..30 in reverse; "1" appears in n=1, 10..19, 21 and their doubles.
        let rows: Vec<u32> = (1..=30).rev().collect();
        let v = ViewTable::new(base.clone(), 1, rows, false);
        let got = find(&v, "1");
        let mut want: Vec<(usize, usize)> = Vec::new();
        for r in 0..v.rows() {
            for c in 0..2 {
                if v.cell(r, c).text.contains('1') {
                    want.push((r, c));
                }
            }
        }
        assert_eq!(got, want);
        let v = ViewTable::new(base, 1, vec![2, 12, 20], true);
        // Shown: 1 (dobro 2), 11 (22), 19 (38).
        assert_eq!(find(&v, "1"), [(1, 0), (2, 0), (3, 0)]);
    }
}
