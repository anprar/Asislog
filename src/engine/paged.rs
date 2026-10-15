// English comments: positional-read file backing with a small page cache.
// Used while a tab FOLLOWS a live file: no long-lived memory mapping, so
// (a) on Windows the writer can still truncate / copytruncate the log
//     (a mapped view makes SetEndOfFile fail with ERROR_USER_MAPPED_FILE),
// (b) on Linux/macOS a shrink can never SIGBUS — reads past EOF are short.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Mutex;

/// Page size for cached reads.
pub const PAGE: u64 = 64 * 1024;
/// Max cached pages (64 KiB each => 32 MiB).
pub const MAX_PAGES: usize = 512;

/// Page index -> bytes, plus FIFO eviction order.
type PageCache = (HashMap<u64, std::sync::Arc<Vec<u8>>>, VecDeque<u64>);

pub struct PagedFile {
    file: std::fs::File,
    len: u64,
    cache: Mutex<PageCache>,
}

impl PagedFile {
    /// Open read-only. Rust opens with FILE_SHARE_READ|WRITE|DELETE on
    /// Windows, so writers may append, truncate, rename or delete.
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self { file, len, cache: Mutex::new((HashMap::new(), VecDeque::new())) })
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn read_at(&self, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            self.file.read_at(buf, off)
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileExt;
            self.file.seek_read(buf, off)
        }
    }

    /// One page (shorter at EOF / after a concurrent truncate).
    fn page(&self, idx: u64) -> std::sync::Arc<Vec<u8>> {
        {
            let c = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(p) = c.0.get(&idx) {
                return p.clone();
            }
        }
        let start = idx * PAGE;
        let want = PAGE.min(self.len.saturating_sub(start)) as usize;
        let mut v = vec![0u8; want];
        let mut got = 0usize;
        while got < want {
            match self.read_at(&mut v[got..], start + got as u64) {
                Ok(0) => break, // file shrank under us: short page
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        v.truncate(got);
        let page = std::sync::Arc::new(v);
        // Only full pages are cached: the last (growing) page re-reads.
        if got as u64 == PAGE {
            let mut c = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            if c.0.len() >= MAX_PAGES {
                if let Some(old) = c.1.pop_front() {
                    c.0.remove(&old);
                }
            }
            c.0.insert(idx, page.clone());
            c.1.push_back(idx);
        }
        page
    }

    /// Bytes [start, end) clamped to the known length. Short when the file
    /// shrank concurrently (never panics, never faults).
    pub fn read_range(&self, start: u64, end: u64) -> Vec<u8> {
        let end = end.min(self.len);
        if start >= end {
            return Vec::new();
        }
        let mut out = Vec::with_capacity((end - start) as usize);
        let mut pos = start;
        while pos < end {
            let idx = pos / PAGE;
            let page = self.page(idx);
            let off = (pos - idx * PAGE) as usize;
            if off >= page.len() {
                break;
            }
            let take = ((end - pos) as usize).min(page.len() - off);
            out.extend_from_slice(&page[off..off + take]);
            pos += take as u64;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_across_pages_and_short_reads() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.log");
        let data: Vec<u8> = (0..(PAGE as usize * 3 + 123)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&p, &data).unwrap();
        let f = PagedFile::open(&p).unwrap();
        assert_eq!(f.len(), data.len() as u64);
        for (s, e) in [(0u64, 10u64), (PAGE - 5, PAGE + 5), (10, PAGE * 3 + 100), (PAGE * 3, PAGE * 4)] {
            let got = f.read_range(s, e);
            let e2 = (e as usize).min(data.len());
            assert_eq!(got, data[s as usize..e2].to_vec(), "{}..{}", s, e);
        }
        // Truncate under the reader: short result, no panic.
        std::fs::write(&p, &data[..100]).unwrap();
        let tail = f.read_range(PAGE * 3, PAGE * 3 + 50);
        assert!(tail.len() <= 50);
    }

    /// The reason this backing exists: while a PagedFile is open the file
    /// can still be truncated in place (copytruncate). With a live mmap
    /// Windows refuses `set_len` (ERROR_USER_MAPPED_FILE).
    #[test]
    fn writer_can_truncate_while_open() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("live.log");
        std::fs::write(&p, vec![b'x'; 300_000]).unwrap();
        let f = PagedFile::open(&p).unwrap();
        let _ = f.read_range(0, 200_000);
        let w = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
        w.set_len(0).expect("truncate must succeed while PagedFile is open");
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 0);
    }
}
