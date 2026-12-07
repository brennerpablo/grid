//! Background search over a table. Results are every matching cell in
//! row-major order, so next/previous is a binary search from the cursor.
//! They stream in while the search runs, which on a huge file can take a
//! while.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::data::{FindJob, Matcher, Table};

pub const LIMIT: usize = 1_000_000;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SearchKey {
    pub query: String,
    pub case_sensitive: bool,
    pub regex: bool,
    /// Identity of the table searched (changes on reload).
    pub table: usize,
}

pub struct Search {
    pub key: SearchKey,
    job: Arc<FindJob>,
    finished: Arc<AtomicBool>,
    /// Found so far, in row-major order.
    pub matches: Vec<(usize, usize)>,
    /// The whole table has been searched.
    pub done: bool,
}

impl Search {
    pub fn start(
        key: SearchKey,
        matcher: Arc<Matcher>,
        table: Arc<dyn Table>,
        ctx: eframe::egui::Context,
    ) -> Self {
        let job = Arc::new(FindJob::default());
        let finished = Arc::new(AtomicBool::new(false));
        let (j2, f2) = (job.clone(), finished.clone());
        let spawned = std::thread::Builder::new().name("grid-search".into()).spawn(move || {
            table.find_all(&matcher, &j2, LIMIT);
            f2.store(true, Ordering::Release);
            ctx.request_repaint();
        });
        if spawned.is_err() {
            finished.store(true, Ordering::Release);
        }
        Self { key, job, finished, matches: Vec::new(), done: false }
    }

    /// Moves newly found results in. True if anything changed.
    pub fn poll(&mut self) -> bool {
        if self.done {
            return false;
        }
        // Read the flag first: once it is set every result has been pushed.
        let finished = self.finished.load(Ordering::Acquire);
        let new = self.job.take();
        let changed = !new.is_empty() || finished;
        self.matches.extend(new);
        self.done = finished;
        changed
    }

    /// Share of the table searched so far.
    pub fn progress(&self) -> f32 {
        if self.done { 1.0 } else { self.job.progress() }
    }

    pub fn truncated(&self) -> bool {
        self.matches.len() >= LIMIT
    }

    /// First match at or after `from`, without wrapping.
    pub fn first_from(&self, from: (usize, usize)) -> Option<(usize, usize)> {
        let m = &self.matches;
        m.get(m.partition_point(|&p| p < from)).copied()
    }

    /// Next (or previous) match from `from`, wrapping around. `inclusive`
    /// accepts `from` itself.
    pub fn step(&self, from: (usize, usize), forward: bool, inclusive: bool) -> Option<(usize, usize)> {
        let m = &self.matches;
        if m.is_empty() {
            return None;
        }
        let i = if forward {
            let i = if inclusive {
                m.partition_point(|&p| p < from)
            } else {
                m.partition_point(|&p| p <= from)
            };
            if i >= m.len() { 0 } else { i }
        } else {
            let i = if inclusive {
                m.partition_point(|&p| p <= from)
            } else {
                m.partition_point(|&p| p < from)
            };
            if i == 0 { m.len() - 1 } else { i - 1 }
        };
        Some(m[i])
    }

    pub fn index_of(&self, p: (usize, usize)) -> Option<usize> {
        self.matches.binary_search(&p).ok()
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.job.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(matches: Vec<(usize, usize)>) -> Search {
        Search {
            key: SearchKey { query: String::new(), case_sensitive: false, regex: false, table: 0 },
            job: Arc::default(),
            finished: Arc::new(AtomicBool::new(true)),
            matches,
            done: true,
        }
    }

    #[test]
    fn steps_and_wraps() {
        let s = with(vec![(1, 0), (1, 3), (5, 2)]);
        assert_eq!(s.step((0, 0), true, false), Some((1, 0)));
        assert_eq!(s.step((1, 0), true, false), Some((1, 3)));
        assert_eq!(s.step((1, 0), true, true), Some((1, 0)));
        assert_eq!(s.step((5, 2), true, false), Some((1, 0)));
        assert_eq!(s.step((1, 0), false, false), Some((5, 2)));
        assert_eq!(s.step((3, 0), false, false), Some((1, 3)));
        assert_eq!(s.index_of((1, 3)), Some(1));
        assert_eq!(s.first_from((1, 1)), Some((1, 3)));
        assert_eq!(s.first_from((6, 0)), None);
        assert_eq!(with(vec![]).step((0, 0), true, false), None);
    }

    #[test]
    fn streams_results() {
        let job = Arc::new(FindJob::default());
        let finished = Arc::new(AtomicBool::new(false));
        let mut s = Search {
            key: SearchKey { query: String::new(), case_sensitive: false, regex: false, table: 0 },
            job: job.clone(),
            finished: finished.clone(),
            matches: Vec::new(),
            done: false,
        };
        assert!(!s.poll());
        job.push(&mut vec![(3, 1)]);
        assert!(s.poll());
        assert_eq!((s.matches.len(), s.done), (1, false));
        job.push(&mut vec![(9, 0)]);
        finished.store(true, Ordering::Release);
        assert!(s.poll());
        assert_eq!((s.matches.len(), s.done), (2, true));
        assert!(!s.poll());
    }
}
