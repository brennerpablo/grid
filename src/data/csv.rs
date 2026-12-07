//! Delimited text (CSV, TSV, …) of any size.
//!
//! The file is memory-mapped, not read: the OS brings in only the pages that
//! are looked at and can drop them again whenever it likes, so a 200 GB file
//! costs about as much memory as a 2 MB one.
//!
//! Rows are found by one background pass that remembers only every `k`-th
//! row start, a few MB of index for billions of rows. The table is usable
//! while that pass runs: [`Table::rows`] grows as it goes. A row is read by
//! jumping to the checkpoint before it and walking the rest of the way; the
//! walk for each block of `k` rows is cached.
//!
//! Text is decoded lazily, a row at a time, so UTF-8 and Windows-1252 need no
//! copy. UTF-16 (rare, and not ASCII-compatible) is transcoded up front.

use std::borrow::Cow;
use std::fs::File;
use std::ops::Deref;
use std::path::Path;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use memchr::{memchr, memchr_iter, memchr2, memrchr};

use super::{Cell, FindJob, IndexState, LoadMsg, Matcher, Progress, Table, measure_widths};
use crate::util::classify;

/// Bytes indexed before the table is first shown.
const EARLY: usize = 16 << 20;
/// Bytes the indexer handles between publishing its progress.
const SPAN: usize = 1 << 20;
/// Bytes a search decodes and scans at once.
const CHUNK: usize = 8 << 20;
/// How far ahead of a sequential scan to ask the OS to read.
const READ_AHEAD: usize = 64 << 20;
/// Bytes of rows per index block (decides `k`).
const BLOCK_BYTES: usize = 256 << 10;
/// Index blocks whose row starts are kept.
const CACHED_BLOCKS: usize = 64;
/// UTF-16 must be transcoded into memory; refuse beyond this.
const UTF16_MAX: u64 = 1 << 30;

const RUNNING: u8 = 0;
const DONE: u8 = 1;
const ABORTED: u8 = 2;

enum Data {
    Mapped(memmap2::Mmap),
    Owned(Vec<u8>),
}

impl Data {
    /// Asks the OS to start reading `from..from + len` in the background, so
    /// a sequential scan does not wait on one page fault after another.
    fn prefetch(&self, from: usize, len: usize) {
        if let Data::Mapped(m) = self {
            let len = len.min(m.len().saturating_sub(from));
            if len > 0 {
                let _ = m.advise_range(memmap2::Advice::WillNeed, from, len);
            }
        }
    }
}

/// Keeps the OS reading ahead of a sequential scan.
struct ReadAhead {
    upto: usize,
}

impl ReadAhead {
    fn new(from: usize) -> Self {
        Self { upto: from }
    }

    fn at(&mut self, data: &Data, pos: usize) {
        if pos + READ_AHEAD / 2 >= self.upto {
            let from = self.upto.max(pos);
            data.prefetch(from, READ_AHEAD);
            self.upto = from + READ_AHEAD;
        }
    }
}

impl Deref for Data {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Data::Mapped(m) => m,
            Data::Owned(v) => v,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Enc {
    Utf8,
    Windows1252,
}

/// Every `k`-th row start, filled in by the indexer while readers use it.
struct Index {
    /// `cps[i]` is the byte offset where row `i * k` starts.
    cps: RwLock<Vec<u64>>,
    /// Rows whose end has been found. All of them can be read.
    rows: AtomicUsize,
    /// Bytes scanned so far.
    scanned: AtomicU64,
    state: AtomicU8,
}

pub struct CsvTable {
    data: Data,
    /// Where row 0 starts (past a byte order mark).
    base: usize,
    enc: Enc,
    label: &'static str,
    delim: u8,
    /// Rows per checkpoint.
    k: usize,
    /// Indexer publish interval and search chunk, in bytes (small in tests).
    span: usize,
    chunk: usize,
    /// Widest row seen so far; grows if a later row turns out wider.
    ncols: AtomicUsize,
    index: Index,
    /// Recently walked blocks: (block, row starts plus the end of the last row).
    blocks: Mutex<Vec<(usize, Arc<[u64]>)>>,
}

impl CsvTable {
    fn new(data: Data, base: usize, enc: Enc, label: &'static str, delim: u8, k: usize) -> Self {
        Self {
            data,
            base,
            enc,
            label,
            delim,
            k: k.max(1),
            span: SPAN,
            chunk: CHUNK,
            ncols: AtomicUsize::new(0),
            index: Index {
                cps: RwLock::new(Vec::new()),
                rows: AtomicUsize::new(0),
                scanned: AtomicU64::new(0),
                state: AtomicU8::new(RUNNING),
            },
            blocks: Mutex::new(Vec::new()),
        }
    }

    /// Maps the file and works out its encoding and separator.
    fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        let data = if len == 0 {
            Data::Owned(Vec::new())
        } else {
            // SAFETY: the mapping is read-only and lives as long as the table.
            // If another program truncates the file in place while it is open
            // the read faults; editors replace files instead, which is safe
            // (the old inode stays mapped) and is picked up by auto-reload.
            Data::Mapped(unsafe { memmap2::Mmap::map(&file) }.map_err(|e| e.to_string())?)
        };
        let (data, base, enc, label) = if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
            (data, 3, Enc::Utf8, "UTF-8 BOM")
        } else if data.starts_with(&[0xFF, 0xFE]) || data.starts_with(&[0xFE, 0xFF]) {
            if len > UTF16_MAX {
                return Err("Arquivos UTF-16 acima de 1 GB não são suportados; converta para UTF-8.".into());
            }
            let codec = if data[0] == 0xFF { encoding_rs::UTF_16LE } else { encoding_rs::UTF_16BE };
            let text = codec.decode_with_bom_removal(&data).0.into_owned();
            (Data::Owned(text.into_bytes()), 0, Enc::Utf8, "UTF-16")
        } else {
            let (enc, label) = sniff(&data);
            (data, 0, enc, label)
        };
        let sample = head(&data[base..]);
        let delim = detect_delimiter(&String::from_utf8_lossy(sample), path);
        // Aim for blocks of about BLOCK_BYTES so one walk stays cheap.
        let lines = memchr_iter(b'\n', sample).count().max(1);
        let avg = (sample.len() / lines).max(1);
        let k = (BLOCK_BYTES / avg).clamp(16, 4096);
        Ok(Self::new(data, base, enc, label, delim, k))
    }

    #[cfg(test)]
    pub fn from_text(text: String, delim: u8, encoding: &'static str) -> Self {
        Self::from_bytes(text.into_bytes(), Enc::Utf8, encoding, delim, 4096, SPAN, CHUNK)
    }

    #[cfg(test)]
    fn from_bytes(b: Vec<u8>, enc: Enc, label: &'static str, delim: u8, k: usize, span: usize, chunk: usize) -> Self {
        let mut t = Self::new(Data::Owned(b), 0, enc, label, delim, k);
        t.span = span;
        t.chunk = chunk;
        let mut ix = Indexer::new(&t);
        ix.run(&t, usize::MAX, &Progress::default());
        t.index.state.store(DONE, Ordering::Release);
        t
    }

    fn decode<'a>(&self, b: &'a [u8]) -> Cow<'a, str> {
        match self.enc {
            Enc::Utf8 => String::from_utf8_lossy(b),
            Enc::Windows1252 => encoding_rs::WINDOWS_1252.decode_without_bom_handling(b).0,
        }
    }

    /// Row starts of block `b` for the rows readable now, plus the end of
    /// the last of them.
    fn block(&self, b: usize) -> Option<Arc<[u64]>> {
        let first = b.checked_mul(self.k)?;
        let rows = self.rows();
        if first >= rows {
            return None;
        }
        let want = (rows - first).min(self.k);
        {
            let mut cache = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = cache.iter().rposition(|(cb, s)| *cb == b && s.len() > want) {
                let hit = cache.remove(i);
                let starts = hit.1.clone();
                cache.push(hit);
                return Some(starts);
            }
        }
        let start = *self.index.cps.read().unwrap_or_else(|e| e.into_inner()).get(b)?;
        let mut starts = Vec::with_capacity(want + 1);
        let mut pos = start as usize;
        starts.push(start);
        for _ in 0..want {
            pos = row_end(&self.data, pos, self.delim).0;
            starts.push(pos as u64);
        }
        let starts: Arc<[u64]> = starts.into();
        let mut cache = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|(cb, _)| *cb != b);
        cache.push((b, starts.clone()));
        if cache.len() > CACHED_BLOCKS {
            cache.remove(0);
        }
        Some(starts)
    }

    /// Bytes of row `r` without its line ending.
    fn row_span(&self, r: usize) -> Option<(usize, usize)> {
        let starts = self.block(r / self.k)?;
        let i = r % self.k;
        let (s, e) = (*starts.get(i)? as usize, *starts.get(i + 1)? as usize);
        Some((s, trim_eol(&self.data, s, e)))
    }

    /// Cells `c0..c1` of the row stored in `bytes`, padded with empties.
    fn cells<'a>(&'a self, bytes: &'a [u8], c0: usize, c1: usize) -> Vec<Cell<'a>> {
        let dc = self.decimal_comma();
        let mut fields: Vec<Cow<'a, str>> = Vec::with_capacity(c1.min(64));
        let more = match self.decode(bytes) {
            Cow::Borrowed(line) => split_fields(line, self.delim, c1, &mut fields),
            Cow::Owned(line) => {
                let mut tmp = Vec::with_capacity(c1.min(64));
                let more = split_fields(&line, self.delim, c1, &mut tmp);
                fields.extend(tmp.into_iter().map(|f| Cow::Owned(f.into_owned())));
                more
            }
        };
        // A row wider than any seen while indexing (the indexer only
        // samples uniform stretches): widen the table.
        if more && c1 >= self.cols() {
            self.ncols.fetch_max(row_end(bytes, 0, self.delim).1, Ordering::Relaxed);
        }
        let mut fields = fields.into_iter().skip(c0);
        (c0..c1)
            .map(|_| match fields.next() {
                Some(text) => {
                    let kind = classify(&text, dc);
                    Cell { text, kind }
                }
                None => Cell::empty(),
            })
            .collect()
    }
}

impl Table for CsvTable {
    fn rows(&self) -> usize {
        self.index.rows.load(Ordering::Acquire)
    }

    fn cols(&self) -> usize {
        self.ncols.load(Ordering::Relaxed)
    }

    fn row_cells(&self, r: usize, c0: usize, c1: usize) -> Vec<Cell<'_>> {
        let c1 = c1.min(self.cols());
        if c0 >= c1 {
            return Vec::new();
        }
        match self.row_span(r) {
            Some((s, e)) => self.cells(&self.data[s..e], c0, c1),
            None => Vec::new(),
        }
    }

    /// Walks the rows in order instead of looking each one up.
    fn each_row(&self, r0: usize, r1: usize, c0: usize, c1: usize, f: &mut dyn FnMut(usize, &[Cell<'_>]) -> bool) {
        let (r1, c1) = (r1.min(self.rows()), c1.min(self.cols()));
        if r0 >= r1 || c0 >= c1 {
            return;
        }
        let Some(starts) = self.block(r0 / self.k) else { return };
        let mut pos = starts[r0 % self.k] as usize;
        for r in r0..r1 {
            let next = row_end(&self.data, pos, self.delim).0;
            let e = trim_eol(&self.data, pos, next);
            if !f(r, &self.cells(&self.data[pos..e], c0, c1)) {
                return;
            }
            pos = next;
        }
    }

    fn decimal_comma(&self) -> bool {
        self.delim == b';'
    }

    fn info(&self) -> String {
        let sep = match self.delim {
            b',' => "vírgula",
            b';' => "ponto e vírgula",
            b'\t' => "tab",
            b'|' => "barra vertical",
            _ => "?",
        };
        format!("{} · {sep}", self.label)
    }

    fn indexing(&self) -> Option<IndexState> {
        if self.index.state.load(Ordering::Acquire) != RUNNING {
            return None;
        }
        let total = (self.data.len() - self.base).max(1) as f64;
        let scanned = (self.index.scanned.load(Ordering::Relaxed) as usize).saturating_sub(self.base) as f64;
        let fraction = (scanned / total).clamp(0.0, 1.0);
        let rows = self.rows();
        let estimated_rows = if fraction > 0.0 { (rows as f64 / fraction) as usize } else { rows };
        Some(IndexState { fraction: fraction as f32, estimated_rows: estimated_rows.max(rows) })
    }

    /// Scans decoded chunks of whole index blocks with the regex and splits
    /// only the rows that matched. Follows the indexer if it is still going.
    fn find_all(&self, m: &Matcher, job: &FindJob, limit: usize) {
        let total = (self.data.len() - self.base).max(1) as f64;
        let mut blk = 0usize;
        let mut batch = Vec::new();
        let mut ahead = ReadAhead::new(self.base);
        loop {
            if job.cancelled() {
                return;
            }
            let state = self.index.state.load(Ordering::Acquire);
            let rows = self.rows();
            let avail = if state == DONE { rows.div_ceil(self.k) } else { rows / self.k };
            if blk >= avail {
                if state != RUNNING {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            let (s, e, end_blk) = {
                let cps = self.index.cps.read().unwrap_or_else(|e| e.into_inner());
                let s = cps[blk] as usize;
                let mut end_blk = blk + 1;
                while end_blk < avail && (cps[end_blk] as usize) - s < self.chunk {
                    end_blk += 1;
                }
                let e = cps.get(end_blk).map_or(self.data.len(), |&o| o as usize);
                (s, e, end_blk)
            };
            ahead.at(&self.data, s);
            let text = self.decode(&self.data[s..e]);
            let hay = text.as_bytes();
            let row0 = blk * self.k;
            let mut starts: Option<Vec<usize>> = None;
            let mut at = 0;
            while at < hay.len() {
                let Some(hit) = m.bytes.find_at(hay, at) else { break };
                let starts = starts.get_or_insert_with(|| row_starts(hay, self.delim));
                let i = starts.partition_point(|&p| p <= hit.start()) - 1;
                let ls = starts[i];
                let le = starts.get(i + 1).copied().unwrap_or(hay.len());
                let line = &text[ls..trim_eol(hay, ls, le)];
                let mut fields = Vec::new();
                split_fields(line, self.delim, usize::MAX, &mut fields);
                for (c, f) in fields.iter().enumerate() {
                    if !f.is_empty() && m.is_match(f) {
                        batch.push((row0 + i, c));
                    }
                }
                if job.found() + batch.len() >= limit {
                    batch.truncate(limit.saturating_sub(job.found()));
                    job.push(&mut batch);
                    return;
                }
                at = le.max(at + 1);
            }
            job.push(&mut batch);
            job.set_progress((e - self.base) as f64 / total);
            blk = end_blk;
        }
        job.set_progress(1.0);
    }
}

/// Finds rows from where it left off; the loader thread drives it.
struct Indexer {
    /// Start of the next row to find.
    pos: usize,
    /// Rows whose end has been found.
    rows: usize,
    ncols: usize,
    /// Checkpoints found but not yet published.
    pending: Vec<u64>,
}

impl Indexer {
    fn new(t: &CsvTable) -> Self {
        let mut pending = Vec::new();
        if t.base < t.data.len() {
            pending.push(t.base as u64);
        }
        Self { pos: t.base, rows: 0, ncols: 0, pending }
    }

    #[inline]
    fn row_done(&mut self, next: usize, len: usize, k: usize) {
        self.rows += 1;
        if self.rows.is_multiple_of(k) && next < len {
            self.pending.push(next as u64);
        }
    }

    /// Indexes whole rows until byte `limit` or the end of the file,
    /// publishing every span. True when the whole file is indexed.
    fn run(&mut self, t: &CsvTable, limit: usize, progress: &Progress) -> bool {
        let b: &[u8] = &t.data;
        let len = b.len();
        let mut ahead = ReadAhead::new(self.pos);
        while self.pos < len {
            if self.pos >= limit || progress.cancelled() {
                return false;
            }
            ahead.at(&t.data, self.pos);
            let span_end = (self.pos + t.span).min(len);
            let span = &b[self.pos..span_end];
            match memrchr(b'\n', span) {
                // No quotes: every newline ends a row.
                Some(last) if memchr(b'"', &span[..=last]).is_none() => self.plain(t, self.pos + last + 1),
                // Quoted fields (which may hold newlines), or a row longer
                // than the span: walk row by row.
                _ => {
                    while self.pos < span_end {
                        let (next, fields) = row_end(b, self.pos, t.delim);
                        self.ncols = self.ncols.max(fields);
                        self.row_done(next, len, t.k);
                        self.pos = next;
                    }
                }
            }
            self.publish(t);
            progress.done.store(self.pos as u64, Ordering::Relaxed);
        }
        true
    }

    /// Rows in `pos..to`, which holds no quote and ends right after a newline.
    fn plain(&mut self, t: &CsvTable, to: usize) {
        let (from, len, k) = (self.pos, t.data.len(), t.k);
        let s = &t.data[from..to];
        let (lines, delims) = count2(s, b'\n', t.delim);
        if self.ncols > 0 && delims == lines * (self.ncols - 1) {
            // As wide as the widest row so far, every one (barring rows that
            // balance each other out; those widen the table when shown).
            // Only checkpoints need exact positions.
            let mut nth = k - self.rows % k;
            let (mut at, mut seen) = (0, 0);
            while nth <= lines {
                let p = nth_byte(s, at, nth - seen, b'\n');
                if from + p + 1 < len {
                    self.pending.push((from + p + 1) as u64);
                }
                (at, seen) = (p + 1, nth);
                nth += k;
            }
            self.rows += lines;
        } else {
            let mut row = 0;
            for p in memchr_iter(b'\n', s) {
                self.ncols = self.ncols.max(count2(&s[row..p], t.delim, t.delim).0 + 1);
                self.row_done(from + p + 1, len, k);
                row = p + 1;
            }
        }
        self.pos = to;
    }

    fn publish(&mut self, t: &CsvTable) {
        if !self.pending.is_empty() {
            t.index.cps.write().unwrap_or_else(|e| e.into_inner()).append(&mut self.pending);
        }
        t.ncols.fetch_max(self.ncols, Ordering::Relaxed);
        t.index.scanned.store(self.pos as u64, Ordering::Relaxed);
        t.index.rows.store(self.rows, Ordering::Release);
    }
}

/// Counts bytes equal to `x` and to `y` (pass the same byte twice to count
/// one). Written so the compiler turns it into SIMD.
fn count2(s: &[u8], x: u8, y: u8) -> (usize, usize) {
    let (mut nx, mut ny) = (0usize, 0usize);
    // 255 rounds of 16 lanes fit u8 counters.
    for chunk in s.chunks(255 * 16) {
        let (mut ax, mut ay) = ([0u8; 16], [0u8; 16]);
        let (vs, rest) = chunk.as_chunks::<16>();
        for v in vs {
            for i in 0..16 {
                ax[i] += u8::from(v[i] == x);
                ay[i] += u8::from(v[i] == y);
            }
        }
        nx += ax.iter().map(|&n| n as usize).sum::<usize>();
        ny += ay.iter().map(|&n| n as usize).sum::<usize>();
        for &c in rest {
            nx += usize::from(c == x);
            ny += usize::from(c == y);
        }
    }
    (nx, ny)
}

/// Position of the `nth` (from 1) byte `x` at or after `from`. Skips ahead
/// by counting, then finds the exact spot. `s` must hold that many.
fn nth_byte(s: &[u8], mut from: usize, mut nth: usize, x: u8) -> usize {
    const STEP: usize = 4080;
    loop {
        let end = (from + STEP).min(s.len());
        let n = count2(&s[from..end], x, x).0;
        if n >= nth || end == s.len() {
            return memchr_iter(x, &s[from..end]).nth(nth - 1).map_or(s.len() - 1, |p| from + p);
        }
        nth -= n;
        from = end;
    }
}

/// Walks one row from `i` (a row start), honoring quoted fields. Returns
/// where the next row starts (or the end) and how many fields it has.
fn row_end(b: &[u8], mut i: usize, delim: u8) -> (usize, usize) {
    let n = b.len();
    let mut fields = 1;
    let mut field_start = true;
    while i < n {
        if field_start && b[i] == b'"' {
            i += 1;
            loop {
                match memchr(b'"', &b[i..]) {
                    None => return (n, fields),
                    Some(p) => {
                        i += p + 1;
                        if i < n && b[i] == b'"' {
                            i += 1;
                        } else {
                            break;
                        }
                    }
                }
            }
            field_start = false;
            continue;
        }
        match memchr2(delim, b'\n', &b[i..]) {
            None => return (n, fields),
            Some(p) => {
                i += p;
                if b[i] == b'\n' {
                    return (i + 1, fields);
                }
                fields += 1;
                i += 1;
                field_start = true;
            }
        }
    }
    (n, fields)
}

/// Start of every row in `b`.
fn row_starts(b: &[u8], delim: u8) -> Vec<usize> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < b.len() {
        out.push(pos);
        pos = row_end(b, pos, delim).0;
    }
    out
}

/// `e` moved back over a trailing `\n` or `\r\n`.
fn trim_eol(b: &[u8], s: usize, mut e: usize) -> usize {
    if e > s && b[e - 1] == b'\n' {
        e -= 1;
    }
    if e > s && b[e - 1] == b'\r' {
        e -= 1;
    }
    e
}

/// The first 64 KB, cut after the last whole line.
fn head(b: &[u8]) -> &[u8] {
    const MAX: usize = 64 * 1024;
    if b.len() <= MAX {
        return b;
    }
    let h = &b[..MAX];
    memrchr(b'\n', h).map_or(h, |p| &h[..=p])
}

/// Opens and indexes the whole file on this thread.
pub fn open_blocking(path: &Path) -> Result<CsvTable, String> {
    let table = CsvTable::open(path)?;
    let mut ix = Indexer::new(&table);
    ix.run(&table, usize::MAX, &Progress::default());
    table.index.state.store(DONE, Ordering::Release);
    Ok(table)
}

pub fn load(path: &Path, tx: &Sender<LoadMsg>, progress: &Progress) -> Result<(), String> {
    let started = Instant::now();
    progress.phase.store(1, Ordering::Relaxed);
    let table = Arc::new(CsvTable::open(path)?);
    progress.total.store(table.data.len() as u64, Ordering::Relaxed);
    let mut ix = Indexer::new(&table);
    // Small files are shown once fully indexed; big ones after the first
    // stretch, with the rest indexed while the user looks around.
    let mut done = ix.run(&table, table.base + EARLY, progress);
    if progress.cancelled() {
        return Ok(());
    }
    if done {
        table.index.state.store(DONE, Ordering::Release);
    }
    let widths = measure_widths(&*table);
    let frozen_rows = usize::from(table.rows() > 1);
    let name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "dados".into());
    let _ = tx.send(LoadMsg::Sheets(vec![name]));
    let _ = tx.send(LoadMsg::Sheet { index: 0, table: table.clone(), widths, frozen_rows });
    if !done {
        done = ix.run(&table, usize::MAX, progress);
        table.index.state.store(if done { DONE } else { ABORTED }, Ordering::Release);
        if done {
            // Only the start was measured; later rows may be wider.
            let _ = tx.send(LoadMsg::Widths { index: 0, widths: measure_widths(&*table) });
        }
    }
    if std::env::var_os("GRID_DEBUG").is_some() {
        eprintln!(
            "grid: {} rows, {} bytes, k={}, {} checkpoints, {:.2?}",
            table.rows(),
            table.data.len(),
            table.k,
            table.index.cps.read().map_or(0, |c| c.len()),
            started.elapsed()
        );
    }
    Ok(())
}

/// UTF-8 (possibly with a few bad bytes) or Windows-1252, what Excel in
/// Portuguese writes when you "save as CSV". Big files are judged on samples
/// from the start, the middle and the end.
fn sniff(b: &[u8]) -> (Enc, &'static str) {
    let (mut multibyte, mut invalid) = (0usize, 0usize);
    for sample in samples(b) {
        for chunk in sample.utf8_chunks() {
            multibyte += chunk.valid().chars().filter(|c| !c.is_ascii()).count();
            invalid += chunk.invalid().len();
        }
    }
    if invalid == 0 {
        (Enc::Utf8, "UTF-8")
    } else if multibyte > invalid * 10 {
        // Mostly UTF-8 with a few bad bytes: keep UTF-8.
        (Enc::Utf8, "UTF-8 (com erros)")
    } else {
        (Enc::Windows1252, "Windows-1252")
    }
}

/// Slices to judge the encoding on, cut at line breaks so no UTF-8
/// sequence is split.
fn samples(b: &[u8]) -> Vec<&[u8]> {
    const WHOLE: usize = 32 << 20;
    const PIECE: usize = 1 << 20;
    if b.len() <= WHOLE {
        return vec![b];
    }
    let lines = |s: &[u8], first: bool| -> Option<(usize, usize)> {
        let a = if first { 0 } else { memchr(b'\n', s)? + 1 };
        let z = memrchr(b'\n', s)? + 1;
        (a < z).then_some((a, z))
    };
    let mut out = Vec::new();
    let mut take = |at: usize, n: usize, first: bool| {
        let s = &b[at..(at + n).min(b.len())];
        if let Some((x, y)) = lines(s, first) {
            out.push(&s[x..y]);
        }
    };
    take(0, 8 << 20, true);
    for i in 1..=8 {
        take((b.len() - PIECE) / 8 * i, PIECE, false);
    }
    out
}

/// Picks the separator that splits the most lines into the same number of
/// fields. Lines of title above the header (bank statements, reports) have
/// none and do not count.
pub fn detect_delimiter(text: &str, path: &Path) -> u8 {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if ext == "tsv" || ext == "tab" {
        return b'\t';
    }
    let mut lines: Vec<&str> = text.split('\n').collect();
    lines.retain(|l| !l.trim().is_empty());
    lines.truncate(40);
    if lines.is_empty() {
        return b',';
    }
    // One column of numbers with decimal commas ("12,5"): the comma is part
    // of the number, so pick a separator the text does not have.
    let decimal = |l: &str| {
        let t = l.trim().trim_matches('"');
        let t = t.strip_prefix('-').unwrap_or(t);
        t.split_once(',').is_some_and(|(a, b)| {
            !a.is_empty() && !b.is_empty() && a.bytes().all(|c| c.is_ascii_digit() || c == b'.') && b.bytes().all(|c| c.is_ascii_digit())
        })
    };
    if !lines.iter().any(|l| l.bytes().any(|b| matches!(b, b';' | b'\t' | b'|')))
        && lines.iter().filter(|l| decimal(l)).count() * 10 >= lines.len() * 8
    {
        return b';';
    }
    let count = |line: &str, d: u8| -> usize {
        let mut in_q = false;
        let mut n = 0;
        for &b in line.as_bytes() {
            if b == b'"' {
                in_q = !in_q;
            } else if b == d && !in_q {
                n += 1;
            }
        }
        n
    };
    let mut best = (b',', 0usize);
    for d in *b",;\t|" {
        let counts: Vec<usize> = lines.iter().map(|l| count(l, d)).collect();
        // The count most lines share, the larger one on a tie.
        let mut mode = (0usize, 0usize);
        for &n in counts.iter().filter(|&&n| n > 0) {
            let same = counts.iter().filter(|&&m| m == n).count();
            if (same, n) > (mode.1, mode.0) {
                mode = (n, same);
            }
        }
        if mode.0 == 0 {
            continue;
        }
        let score = mode.1 * 1000 + mode.0.min(999);
        if score > best.1 {
            best = (d, score);
        }
    }
    best.0
}

/// Splits one row into at most `max` fields. Quoted fields lose their quotes
/// and `""` becomes `"`; anything after a closing quote is kept, as Excel does.
/// True if it stopped at `max` with more of the row left.
pub fn split_fields<'a>(line: &'a str, delim: u8, max: usize, out: &mut Vec<Cow<'a, str>>) -> bool {
    let b = line.as_bytes();
    let n = b.len();
    let mut i = 0;
    while out.len() < max {
        if i < n && b[i] == b'"' {
            let start = i + 1;
            let mut j = start;
            let mut escaped = false;
            let end;
            loop {
                match memchr(b'"', &b[j..]) {
                    None => {
                        end = n;
                        j = n;
                        break;
                    }
                    Some(p) => {
                        let q = j + p;
                        if q + 1 < n && b[q + 1] == b'"' {
                            escaped = true;
                            j = q + 2;
                        } else {
                            end = q;
                            j = q + 1;
                            break;
                        }
                    }
                }
            }
            let inner = &line[start..end];
            let rest_end = memchr(delim, &b[j..]).map_or(n, |p| j + p);
            let mut field = if escaped {
                Cow::Owned(inner.replace("\"\"", "\""))
            } else {
                Cow::Borrowed(inner)
            };
            if rest_end > j {
                field = Cow::Owned(format!("{field}{}", &line[j..rest_end]));
            }
            out.push(field);
            if rest_end >= n {
                return false;
            }
            i = rest_end + 1;
        } else {
            let end = memchr(delim, &b[i..]).map_or(n, |p| i + p);
            out.push(Cow::Borrowed(&line[i..end]));
            if end >= n {
                return false;
            }
            i = end + 1;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::Kind;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;

    fn split(line: &str, d: u8) -> Vec<String> {
        let mut out = Vec::new();
        split_fields(line, d, usize::MAX, &mut out);
        out.into_iter().map(|c| c.into_owned()).collect()
    }

    /// Every row's text, read through the index.
    fn all_rows(t: &CsvTable) -> Vec<String> {
        (0..t.rows())
            .map(|r| {
                let (s, e) = t.row_span(r).unwrap();
                String::from_utf8_lossy(&t.data[s..e]).into_owned()
            })
            .collect()
    }

    /// Rows and widest row by walking from the start, the plain definition.
    fn reference(b: &[u8], d: u8) -> (Vec<String>, usize) {
        let (mut rows, mut cols, mut pos) = (Vec::new(), 0, 0);
        while pos < b.len() {
            let (next, f) = row_end(b, pos, d);
            rows.push(String::from_utf8_lossy(&b[pos..trim_eol(b, pos, next)]).into_owned());
            cols = cols.max(f);
            pos = next;
        }
        (rows, cols)
    }

    fn find(t: &dyn Table, q: &str, case: bool) -> Vec<(usize, usize)> {
        let job = FindJob::default();
        t.find_all(&Matcher::new(q, case, false).unwrap(), &job, usize::MAX);
        job.take()
    }

    /// Row-by-row search through `row_cells`, to check the chunked one.
    struct Plain<'a>(&'a CsvTable);
    impl Table for Plain<'_> {
        fn rows(&self) -> usize {
            self.0.rows()
        }
        fn cols(&self) -> usize {
            self.0.cols()
        }
        fn row_cells(&self, r: usize, c0: usize, c1: usize) -> Vec<Cell<'_>> {
            self.0.row_cells(r, c0, c1)
        }
    }

    /// A messy file: quotes, quoted newlines, CRLF, ragged and empty rows.
    fn messy(rows: usize) -> String {
        let mut s = String::from("id,nome,valor\n");
        for i in 0..rows {
            match i % 11 {
                3 => s.push_str(&format!("{i},\"multi\nlinha {i}\",1\n")),
                5 => s.push_str(&format!("{i},\"diz \"\"oi\"\", {i}\",2\r\n")),
                7 => s.push_str(&format!("{i}\n")),
                8 => s.push('\n'),
                9 => s.push_str(&format!("{i},a,b,extra,{i}\n")),
                _ => s.push_str(&format!("{i},nome {i},{}\n", i * 3)),
            }
        }
        s.push_str("fim,sem quebra");
        s
    }

    #[test]
    fn splits_fields() {
        assert_eq!(split("a,b,c", b','), ["a", "b", "c"]);
        assert_eq!(split("a,,c,", b','), ["a", "", "c", ""]);
        assert_eq!(split("", b','), [""]);
        assert_eq!(split("\"a,b\",c", b','), ["a,b", "c"]);
        assert_eq!(split("\"say \"\"hi\"\"\",x", b','), ["say \"hi\"", "x"]);
        assert_eq!(split("\"a\"b,c", b','), ["ab", "c"]);
        assert_eq!(split("\"open", b','), ["open"]);
        assert_eq!(split("x;\"multi\nline\";z", b';'), ["x", "multi\nline", "z"]);
        let mut out = Vec::new();
        assert!(split_fields("a,b,c", b',', 2, &mut out));
        out.clear();
        assert!(!split_fields("a,b", b',', 2, &mut out));
    }

    #[test]
    fn indexes_rows() {
        let t = CsvTable::from_text("h1,h2\n1,2\n\"a\nb\",3\n4,5,6".into(), b',', "UTF-8");
        assert_eq!(all_rows(&t), ["h1,h2", "1,2", "\"a\nb\",3", "4,5,6"]);
        assert_eq!(t.cols(), 3);

        let t = CsvTable::from_text("a,b\r\nc,d\r\n".into(), b',', "UTF-8");
        assert_eq!(all_rows(&t), ["a,b", "c,d"]);
        assert_eq!(t.cols(), 2);

        let t = CsvTable::from_text(String::new(), b',', "UTF-8");
        assert_eq!((t.rows(), t.cols()), (0, 0));

        let t = CsvTable::from_text("\n".into(), b',', "UTF-8");
        assert_eq!((t.rows(), t.cols()), (1, 1));
    }

    /// The fast paths (no quotes, uniform width) and the row walker must
    /// agree, whatever the block size and wherever spans happen to cut.
    #[test]
    fn index_matches_walk_for_any_block_and_span() {
        let text = messy(500);
        let (want, cols) = reference(text.as_bytes(), b',');
        for k in [1, 2, 3, 7, 64, 4096] {
            for span in [1, 5, 13, 64, 1000, 1 << 20] {
                let t = CsvTable::from_bytes(text.clone().into_bytes(), Enc::Utf8, "UTF-8", b',', k, span, 100);
                assert_eq!(all_rows(&t), want, "k={k} span={span}");
                assert_eq!(t.cols(), cols, "k={k} span={span}");
            }
        }
        // Uniform rows take the counting path.
        let mut text = String::from("a,b\n");
        for i in 0..10_000 {
            text.push_str(&format!("{i},{}\n", i % 7));
        }
        let (want, _) = reference(text.as_bytes(), b',');
        for k in [1, 3, 1000, 4096] {
            let t = CsvTable::from_bytes(text.clone().into_bytes(), Enc::Utf8, "UTF-8", b',', k, 4096, 1000);
            assert_eq!(all_rows(&t), want, "k={k}");
            assert_eq!(t.cols(), 2);
        }
    }

    #[test]
    fn readable_while_indexing() {
        let mut text = String::from("n\n");
        for i in 0..1000 {
            text.push_str(&format!("{i}\n"));
        }
        let mut t = CsvTable::new(Data::Owned(text.into_bytes()), 0, Enc::Utf8, "UTF-8", b',', 16);
        t.span = 64;
        let mut ix = Indexer::new(&t);
        let p = Progress::default();
        assert!(!ix.run(&t, 300, &p));
        let partial = t.rows();
        assert!(partial > 10 && partial < 1001, "{partial}");
        assert!(t.indexing().is_some());
        // Read the last row of a partly indexed block, then index on.
        let last = partial - 1;
        assert_eq!(t.cell(last, 0).text, (last - 1).to_string());
        assert!(ix.run(&t, usize::MAX, &p));
        t.index.state.store(DONE, Ordering::Release);
        assert_eq!(t.rows(), 1001);
        assert!(t.indexing().is_none());
        // The cached block was partial; later rows in it are found.
        for r in [last, last + 1, (last / 16 + 1) * 16 - 1, 1000] {
            assert_eq!(t.cell(r, 0).text, (r - 1).to_string(), "row {r}");
        }
    }

    #[test]
    fn table_reads_cells() {
        let t = CsvTable::from_text("nome;valor\r\nAna;1.234,50\r\n\"Bia; Jr\";7\r\n".into(), b';', "UTF-8");
        assert_eq!(t.rows(), 3);
        assert_eq!(t.cols(), 2);
        assert_eq!(t.cell(1, 0).text, "Ana");
        assert_eq!(t.cell(1, 1).kind, Kind::Number);
        let s = crate::data::stats(&t, (1, 1, 2, 1), &AtomicBool::new(false), &AtomicUsize::new(0)).unwrap();
        assert_eq!((s.filled, s.numeric, s.sum), (2, 2, 1241.5));
        assert_eq!(t.cell(2, 0).text, "Bia; Jr");
        assert_eq!(t.row_cells(1, 1, 5).len(), 1);
        assert_eq!(t.row_cells(1, 0, 2).len(), 2);
    }

    #[test]
    fn walks_rows_like_lookups() {
        let text = messy(200);
        let t = CsvTable::from_bytes(text.into_bytes(), Enc::Utf8, "UTF-8", b',', 5, 50, 100);
        let mut seen = Vec::new();
        t.each_row(17, 150, 1, 3, &mut |r, cells| {
            let by_lookup = t.row_cells(r, 1, 3);
            assert_eq!(cells.iter().map(|c| &c.text).collect::<Vec<_>>(), by_lookup.iter().map(|c| &c.text).collect::<Vec<_>>());
            seen.push(r);
            r < 100
        });
        assert_eq!(seen, (17..=100).collect::<Vec<_>>());
    }

    #[test]
    fn pads_short_rows() {
        let t = CsvTable::from_text("a,b,c\n1\n".into(), b',', "UTF-8");
        let cells = t.row_cells(1, 0, 3);
        assert_eq!(cells.len(), 3);
        assert_eq!(cells[0].text, "1");
        assert_eq!(cells[2].kind, Kind::Empty);
    }

    #[test]
    fn widens_for_rows_the_indexer_did_not_count() {
        // Two rows that balance each other out pass the uniform check.
        let mut text = String::from("a,b,c\n");
        for _ in 0..50 {
            text.push_str("1,2,3\n");
        }
        text.push_str("1,2,3,4\n1,2\n");
        let t = CsvTable::from_bytes(text.into_bytes(), Enc::Utf8, "UTF-8", b',', 8, 64, 100);
        assert_eq!(t.cols(), 3);
        assert_eq!(t.row_cells(51, 0, 3).len(), 3);
        assert_eq!(t.cols(), 4);
        assert_eq!(t.cell(51, 3).text, "4");
    }

    #[test]
    fn finds_matches() {
        let t = CsvTable::from_text("nome,cidade\nAna,São Paulo\nBia,Rio\nCaio,são carlos\n".into(), b',', "UTF-8");
        assert_eq!(find(&t, "SÃO", false), [(1, 1), (3, 1)]);
        assert_eq!(find(&t, "a", true), [(0, 1), (1, 0), (1, 1), (2, 0), (3, 0), (3, 1)]);
    }

    #[test]
    fn chunked_search_matches_row_by_row() {
        let text = messy(700);
        for (k, chunk) in [(1, 1), (3, 40), (16, 300), (4096, CHUNK)] {
            let t = CsvTable::from_bytes(text.clone().into_bytes(), Enc::Utf8, "UTF-8", b',', k, 64, chunk);
            for q in ["1", "linha", "oi", "extra", "nome 69", "zzz"] {
                assert_eq!(find(&t, q, false), find(&Plain(&t), q, false), "k={k} chunk={chunk} q={q}");
            }
        }
        let t = CsvTable::from_text(text, b',', "UTF-8");
        let job = FindJob::default();
        t.find_all(&Matcher::new("1", false, false).unwrap(), &job, 10);
        assert_eq!(job.take().len(), 10);
    }

    #[test]
    fn decodes_windows_1252_lazily() {
        let b = b"cidade;n\nS\xE3o Paulo;1\nBel\xE9m;2\n".to_vec();
        assert_eq!(sniff(&b).0, Enc::Windows1252);
        let t = CsvTable::from_bytes(b, Enc::Windows1252, "Windows-1252", b';', 2, 8, 10);
        assert_eq!(t.cell(1, 0).text, "São Paulo");
        assert_eq!(t.cell(2, 0).text, "Belém");
        assert_eq!(find(&t, "são", false), [(1, 0)]);
        assert_eq!(find(&t, "LÉM", false), [(2, 0)]);
        assert_eq!(sniff("São".as_bytes()), (Enc::Utf8, "UTF-8"));
    }

    #[test]
    fn counts_bytes() {
        let s: Vec<u8> = (0..20_000u32).map(|i| if i % 7 == 0 { b'\n' } else if i % 5 == 0 { b',' } else { b'x' }).collect();
        let want_nl = s.iter().filter(|&&c| c == b'\n').count();
        let want_d = s.iter().filter(|&&c| c == b',').count();
        assert_eq!(count2(&s, b'\n', b','), (want_nl, want_d));
        let all: Vec<usize> = memchr_iter(b'\n', &s).collect();
        for nth in [1, 2, 583, 584, 2000, want_nl] {
            assert_eq!(nth_byte(&s, 0, nth, b'\n'), all[nth - 1]);
        }
        assert_eq!(nth_byte(&s, all[9] + 1, 5, b'\n'), all[14]);
    }

    #[test]
    fn detects_delimiters() {
        let p = PathBuf::from("x.csv");
        assert_eq!(detect_delimiter("a,b,c\n1,2,3\n", &p), b',');
        assert_eq!(detect_delimiter("a;b;c\n1,5;2;3\n", &p), b';');
        assert_eq!(detect_delimiter("a\tb\n1\t2\n", &p), b'\t');
        assert_eq!(detect_delimiter("a|b\n1|2\n", &p), b'|');
        assert_eq!(detect_delimiter("a,b\n", &PathBuf::from("x.tsv")), b'\t');
        // A title above the header has no separator at all.
        let statement = "BANCO EXEMPLO S.A. - EXTRATO\nPeríodo: 01/01/2026 a 30/06/2026\n\nData;Histórico;Valor\n02/01/2026;PIX;75,69-\n03/01/2026;TED;1.234,56\n";
        assert_eq!(detect_delimiter(statement, &p), b';');
        assert_eq!(detect_delimiter("x;y\n1,5;2,5\n3,5;4,5\n", &p), b';');
        // A single column of decimal-comma numbers is one column.
        assert_eq!(detect_delimiter("12,5\n13,1\nERR\n-11,75\n1.234,5\n", &p), b';');
        assert_eq!(detect_delimiter("a,b\n1,2\n3,4\n", &p), b',');
    }

    /// `GRID_BENCH=path cargo test --release bench_index -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_index() {
        let Some(path) = std::env::var_os("GRID_BENCH") else { return };
        let t0 = Instant::now();
        let t = CsvTable::open(Path::new(&path)).unwrap();
        let mut ix = Indexer::new(&t);
        assert!(ix.run(&t, usize::MAX, &Progress::default()));
        t.index.state.store(DONE, Ordering::Release);
        let secs = t0.elapsed().as_secs_f64();
        println!(
            "{} rows × {} cols, {:.1} GB in {secs:.2}s = {:.2} GB/s, k={}",
            t.rows(),
            t.cols(),
            t.data.len() as f64 / 1e9,
            t.data.len() as f64 / 1e9 / secs,
            t.k
        );
        let t1 = Instant::now();
        for r in [0, t.rows() / 3, t.rows() / 2, t.rows() - 1] {
            println!("row {r}: {:?}", t.row_cells(r, 0, t.cols()).iter().map(|c| c.text.to_string()).collect::<Vec<_>>());
        }
        println!("4 random rows in {:.2?}", t1.elapsed());
        if let Ok(n) = std::env::var("GRID_BENCH_STATS") {
            let n: usize = n.parse().unwrap_or(t.rows());
            let t2 = Instant::now();
            let s = crate::data::stats(&t, (1, 1, n, 1), &AtomicBool::new(false), &AtomicUsize::new(0)).unwrap();
            let secs = t2.elapsed().as_secs_f64();
            println!("stats over {n} rows: {s:?} in {secs:.2}s = {:.0} ns/row", secs * 1e9 / n as f64);
        }
    }
}
