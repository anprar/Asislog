// English comments: Background workers: literal/regex and boolean search (split from app.rs; behavior unchanged).
#![allow(unused_imports)]
// English comments: AsisLog egui app (tabs, shortcuts, background jobs).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use crate::engine::decode::Encoding;
use crate::engine::filter::{parse_filter, ParsedFilter};
use crate::engine::follow::{check_follow, load_identity, FollowEvent};
use crate::engine::index::{self, SparseIndex};
use crate::engine::search::{self, CacheKey, FileRev, Hit, SearchCache};
use crate::engine::{format_count, format_size, BlockKind, BookmarkColor, Doc, WideLineReader};
use crate::store::{HighlightRule, HighlightSet, HistEntry, Preset};
use crate::ui::{
    dialogs::parse_goto,
    dialogs::GotoTarget,
    icons::{icon_button, Icon},
    results::result_row,
    theme::Tema,
    viewer::{self, CompiledRule},
};
use super::*;
use rayon::prelude::*;

/// Shared plumbing for background search workers (keeps spawn_* signatures small).
pub(crate) struct SearchJobParams {
    pub path: PathBuf,
    pub generation: u64,
    pub gen_shared: Arc<AtomicU64>,
    pub tx: mpsc::Sender<SearchBatchMsg>,
    pub cancel: Arc<AtomicBool>,
}

/// True when the job must abort: superseded query (gen) or tab closed (cancel).
fn job_stale(gen_shared: &Arc<AtomicU64>, generation: u64, cancel: &Arc<AtomicBool>) -> bool {
    cancel.load(Ordering::Relaxed) || gen_shared.load(Ordering::Relaxed) != generation
}


/// UTF-16 newline scanner: count wide newlines (0A 00 / 00 0A) in bytes,
/// stopping at the last COMPLETE unit. Returns (count, consumed_pairs).
fn count_nl_wide(bytes: &[u8], le: bool) -> u64 {
    let mut n = 0u64;
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        let is_nl = if le {
            bytes[i] == 0x0A && bytes[i + 1] == 0x00
        } else {
            bytes[i] == 0x00 && bytes[i + 1] == 0x0A
        };
        if is_nl {
            n += 1;
        }
        i += 2;
    }
    n
}

/// Byte offset (raw) of the wide newline at/after `from` (even alignment).
fn find_nl_wide(bytes: &[u8], from: usize, le: bool) -> Option<usize> {
    let mut i = from + (from & 1); // snap to even
    while i + 1 < bytes.len() {
        let is_nl = if le {
            bytes[i] == 0x0A && bytes[i + 1] == 0x00
        } else {
            bytes[i] == 0x00 && bytes[i + 1] == 0x0A
        };
        if is_nl {
            return Some(i);
        }
        i += 2;
    }
    None
}

/// C-D2: Ekstrak cabang alternasi literal dari pola regex (contoh: `A|B|C` atau `(A|B|C)`).
/// Mengembalikan `Some(Vec<String>)` jika seluruh cabang adalah literal tanpa metakarakter regex.
pub(crate) fn extract_literal_alternations(pattern: &str) -> Option<Vec<String>> {
    let s = pattern.trim();
    let s = if s.starts_with('(') && s.ends_with(')') {
        &s[1..s.len() - 1]
    } else {
        s
    };
    if !s.contains('|') {
        return None;
    }
    let parts: Vec<&str> = s.split('|').collect();
    if parts.len() < 2 {
        return None;
    }
    let mut literals = Vec::new();
    for part in parts {
        let p = part.trim();
        if p.is_empty() {
            return None;
        }
        if p.chars().any(|c| {
            matches!(
                c,
                '\\' | '^' | '$' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
            )
        }) {
            return None;
        }
        literals.push(p.to_string());
    }
    Some(literals)
}

/// Case-insensitive substring find on already-lowercased text (memchr).
fn find_sub_ci(hay_lower: &str, needle_lower: &str, from: usize) -> Option<usize> {
    if needle_lower.is_empty() {
        return None;
    }
    let h = hay_lower.as_bytes();
    let n = needle_lower.as_bytes();
    if from >= h.len() {
        return None;
    }
    memchr::memmem::Finder::new(n).find(&h[from..]).map(|m| from + m)
}

/// True when a stripped wide line still has content (not just padding 00).
fn body_nonempty(lb: &[u8]) -> bool {
    // All-zero body (e.g. from odd padding) decodes to NULs â€” skip those.
    !lb.is_empty() && lb.iter().any(|&b| b != 0)
}


mod boolean;
mod fancy;
mod literal;
#[cfg(test)]
mod tests;

pub(crate) use boolean::spawn_bool_search;
pub(crate) use fancy::spawn_fancy_search;
pub(crate) use literal::spawn_search;
