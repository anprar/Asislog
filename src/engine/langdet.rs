// English comments: content-language detection + per-line tokenizer for
// Notepad++-style syntax highlighting. UI-free by design: returns byte-offset
// spans plus token kinds; color mapping lives in `ui/viewer.rs`. Only VISIBLE
// lines are tokenized, so per-frame cost is bounded by the viewport, never by
// file size. Detection samples a decoded head of the file once and is cached
// per (size, encoding) by the caller.
//
// Honest limitation: tokenization is line-oriented (log lines are), so
// multi-line constructs (block comments, heredocs) are not tracked across
// lines. Mixed logs (timestamp prefix + JSON/SQL payload) are detected by
// whole-file signature, same as Notepad++ whole-file language selection.

/// Per-tab syntax mode (like the encoding combo: automatic or manual pick).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LangSel {
    /// Detect from file content (cached per size+encoding).
    #[default]
    Auto,
    /// Plain text: no tokens (explicit off).
    Off,
    /// Manually picked language.
    Fixed(SourceLang),
}

impl LangSel {
    pub fn key(self) -> &'static str {
        match self {
            LangSel::Auto => "auto",
            LangSel::Off => "off",
            LangSel::Fixed(l) => l.key(),
        }
    }

    pub fn from_key(s: &str) -> Option<LangSel> {
        match s {
            "auto" => Some(LangSel::Auto),
            "off" => Some(LangSel::Off),
            other => SourceLang::from_key(other).map(LangSel::Fixed),
        }
    }
}

/// Languages worth coloring in a log/trace viewer.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SourceLang {
    /// Detection result "nothing recognized" (renders like Off).
    #[default]
    Plain,
    Json,
    Xml,
    Html,
    Sql,
    Csv,
    Ini,
    Yaml,
    Java,
}

impl SourceLang {
    pub fn key(self) -> &'static str {
        match self {
            SourceLang::Plain => "plain",
            SourceLang::Json => "json",
            SourceLang::Xml => "xml",
            SourceLang::Html => "html",
            SourceLang::Sql => "sql",
            SourceLang::Csv => "csv",
            SourceLang::Ini => "ini",
            SourceLang::Yaml => "yaml",
            SourceLang::Java => "java",
        }
    }

    pub fn from_key(s: &str) -> Option<SourceLang> {
        match s {
            "plain" => Some(SourceLang::Plain),
            "json" => Some(SourceLang::Json),
            "xml" => Some(SourceLang::Xml),
            "html" => Some(SourceLang::Html),
            "sql" => Some(SourceLang::Sql),
            "csv" => Some(SourceLang::Csv),
            "ini" => Some(SourceLang::Ini),
            "yaml" => Some(SourceLang::Yaml),
            "java" => Some(SourceLang::Java),
            _ => None,
        }
    }

    /// Neutral label (combo shows the Indonesian wrapper via i18n for Plain).
    pub fn label(self) -> &'static str {
        match self {
            SourceLang::Plain => "Plain text",
            SourceLang::Json => "JSON",
            SourceLang::Xml => "XML",
            SourceLang::Html => "HTML",
            SourceLang::Sql => "SQL",
            SourceLang::Csv => "CSV",
            SourceLang::Ini => "INI",
            SourceLang::Yaml => "YAML",
            SourceLang::Java => "Java",
        }
    }

    /// Manual picker order (Plain is reachable via Off).
    pub fn all() -> &'static [SourceLang] {
        &[
            SourceLang::Json,
            SourceLang::Xml,
            SourceLang::Html,
            SourceLang::Sql,
            SourceLang::Csv,
            SourceLang::Ini,
            SourceLang::Yaml,
            SourceLang::Java,
        ]
    }
}

/// Token classes produced by the tokenizer; colors are theme-aware in the UI.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TokKind {
    Keyword,
    /// Quoted string / quoted CSV field.
    Str,
    Number,
    Comment,
    /// Markup tag name (`<div`, `</div>`) or INI section header.
    Tag,
    /// Markup/XML attribute name or Java annotation.
    Attr,
    /// Object key before `:` (JSON/YAML/INI).
    Key,
    /// Structural punctuation (`{}[](),:=`).
    Punct,
    /// true/false/null-style literal words.
    Literal,
}

/// Byte-offset spans `(start, end, kind)` within ONE line, disjoint and
/// char-boundary safe (every span slices cleanly; verify via `line.get`).
pub fn tokenize(lang: SourceLang, line: &str) -> Vec<(usize, usize, TokKind)> {
    let mut out: Vec<(usize, usize, TokKind)> = Vec::new();
    let mut taken: Vec<(usize, usize)> = Vec::new();
    match lang {
        SourceLang::Plain => {}
        SourceLang::Json => tok_json(line, &mut out, &mut taken),
        SourceLang::Xml => tok_markup(line, false, &mut out, &mut taken),
        SourceLang::Html => tok_markup(line, true, &mut out, &mut taken),
        SourceLang::Sql => tok_regex_based(line, &mut out, &mut taken, &SQL_SHAPES),
        SourceLang::Csv => tok_csv(line, &mut out, &mut taken),
        SourceLang::Ini => tok_ini(line, &mut out, &mut taken),
        SourceLang::Yaml => tok_yaml(line, &mut out, &mut taken),
        SourceLang::Java => tok_regex_based(line, &mut out, &mut taken, &JAVA_SHAPES),
    }
    out.sort_by_key(|&(s, e, _)| (s, e));
    out
}

/// Claim a span unless it overlaps an already-claimed (higher-priority) one.
/// Keeps the output disjoint without post-passes. `line` is only used for the
/// char-boundary check (spans must slice cleanly for egui coloring).
fn claim(
    line: &str,
    out: &mut Vec<(usize, usize, TokKind)>,
    taken: &mut Vec<(usize, usize)>,
    s: usize,
    e: usize,
    k: TokKind,
) {
    if e <= s || s > line.len() || e > line.len() || !line.is_char_boundary(s) || !line.is_char_boundary(e)
    {
        return;
    }
    for &(a, b) in taken.iter() {
        if s < b && a < e {
            return;
        }
    }
    taken.push((s, e));
    out.push((s, e, k));
}

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

/// Detect the language of a decoded head sample (caller bounds the sample,
/// e.g. 256 KiB). Structural signatures first, then keyword statistics.
pub fn detect(sample: &str) -> SourceLang {
    let t = sample.trim();
    if t.is_empty() {
        return SourceLang::Plain;
    }
    let bytes = t.as_bytes();
    let first = bytes[0];

    // JSON: object/array (ndjson works too) or any `"key":` pairing.
    if first == b'{' || first == b'[' {
        let last = bytes[t.len() - 1]; // trim removed only ASCII ws: boundary-safe
        if last == b'}' || last == b']' || t.contains("\":") {
            return SourceLang::Json;
        }
    }

    let head = &t[..t.len().min(4096)];
    let head_lower = head.to_ascii_lowercase();
    if head_lower.contains("<!doctype html") || head_lower.contains("<html") {
        return SourceLang::Html;
    }
    if t.starts_with("<?xml") {
        return SourceLang::Xml;
    }
    if first == b'<' {
        let second = bytes.get(1).copied().unwrap_or(0);
        if second.is_ascii_alphabetic() || second == b'!' || second == b'/' {
            return SourceLang::Xml;
        }
    }

    // Java source: strict anchored signatures, not loose words.
    if RE_JAVA_PKG.is_match(t) || RE_JAVA_IMPORT.is_match(t) || RE_JAVA_CLASS.is_match(t) {
        return SourceLang::Java;
    }

    // SQL: >=3 DISTINCT keyword hints in the sample (traces embed keywords
    // around timestamps; prose rarely reaches three distinct ones).
    let lower = t.to_ascii_lowercase();
    let mut hits = 0usize;
    for k in SQL_HINTS {
        if lower.contains(k) {
            hits += 1;
        }
    }
    if hits >= 3 {
        return SourceLang::Sql;
    }

    if looks_csv(t) {
        return SourceLang::Csv;
    }
    if looks_ini(t) {
        return SourceLang::Ini;
    }
    if looks_yaml(t) {
        return SourceLang::Yaml;
    }
    SourceLang::Plain
}

const SQL_HINTS: &[&str] = &[
    "select ",
    "insert into",
    "delete from",
    "update ",
    "commit",
    "values (",
    "create table",
    "alter table",
    "begin transaction",
    "commit work",
    "commit;",
    "rollback",
    "execute statement",
    "set transaction",
    "grant ",
    "truncate table",
    "inner join",
    "left join",
    "group by",
    "order by",
];

static RE_JAVA_PKG: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(?m)^\s*package\s+[\w.]+\s*;").expect("static regex")
});
static RE_JAVA_IMPORT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(?m)^\s*import\s+(java|javax|com|org)\.").expect("static regex")
});
static RE_JAVA_CLASS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(?m)^\s*(public|private|protected)?\s*(final |abstract |static )*(class|interface|enum)\s+\w+")
        .expect("static regex")
});

fn looks_csv(t: &str) -> bool {
    use std::collections::HashMap;
    let mut counts: HashMap<usize, usize> = HashMap::new();
    let mut n = 0;
    for line in t.lines().filter(|l| !l.trim().is_empty()).take(60) {
        if line.len() > 4096 {
            return false;
        }
        if line.matches('"').count() % 2 == 1 {
            return false; // unbalanced quotes: not CSV
        }
        let c = line.matches(',').count() + 1;
        *counts.entry(c).or_insert(0) += 1;
        n += 1;
    }
    if n < 5 {
        return false;
    }
    let (modal, freq) = counts
        .into_iter()
        .max_by_key(|(c, f)| (*f, *c))
        .unwrap_or((0, 0));
    modal >= 2 && freq * 5 >= n * 4 // >=80% lines share the modal field count
}

/// Length of an INI key (`name` + `=`/`:`) at the start of a trimmed line.
fn ini_key_len(l: &str) -> Option<usize> {
    let b = l.as_bytes();
    if b.is_empty() || !(b[0].is_ascii_alphabetic() || b[0] == b'_') {
        return None;
    }
    let mut i = 0;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.' || b[i] == b'-') {
        i += 1;
    }
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    if i < b.len() && (b[i] == b'=' || b[i] == b':') {
        Some(i + 1)
    } else {
        None
    }
}

fn looks_ini(t: &str) -> bool {
    let (mut sections, mut eq_kv, mut colon_kv, mut other) = (0usize, 0usize, 0usize, 0usize);
    for line in t.lines().take(60) {
        let l = line.trim_start();
        if l.is_empty() || l.starts_with(';') || l.starts_with('#') {
            continue;
        }
        if l.starts_with('[') && l.contains(']') {
            sections += 1;
        } else if let Some(sep) = ini_key_len(l) {
            // Distinguish `key=value` (ini/properties) from `key: value` (yaml).
            let sep_byte = l.as_bytes()[sep - 1];
            if sep_byte == b'=' {
                eq_kv += 1;
            } else {
                colon_kv += 1;
            }
        } else {
            other += 1;
        }
    }
    let kv = eq_kv + colon_kv;
    // Sections settle it; without sections require `=`-style keys (colon
    // line-start keys are YAML's signature — see `looks_yaml`).
    if sections >= 1 {
        return sections + kv >= 2;
    }
    eq_kv >= 3 && eq_kv * 3 >= (eq_kv + colon_kv + other) * 2
}

fn looks_yaml(t: &str) -> bool {
    let (mut keys, mut n) = (0usize, 0usize);
    for line in t.lines().take(40) {
        if line.trim().is_empty() {
            continue;
        }
        n += 1;
        if yaml_key_len(line).is_some() {
            keys += 1;
        }
    }
    n >= 5 && keys * 5 >= n * 3
}

/// Length of a YAML key (`key:` followed by space/EOL) incl. the colon.
fn yaml_key_len(line: &str) -> Option<usize> {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    let start = i;
    while i < b.len()
        && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'_' | b'.' | b'/' | b'-'))
    {
        i += 1;
    }
    if i == start || i >= b.len() || b[i] != b':' {
        return None;
    }
    if i + 1 == b.len() || b[i + 1] == b' ' || b[i + 1] == b'\t' {
        Some(i + 1)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Tokenizers (JSON/CSV/INI/YAML/markup are char-scans; SQL/Java are regex)
// ---------------------------------------------------------------------------

fn tok_json(line: &str, out: &mut Vec<(usize, usize, TokKind)>, taken: &mut Vec<(usize, usize)>) {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                // Scan a JSON string with escapes; find a boundary-safe end.
                let start = i;
                let mut j = i + 1;
                while j < b.len() {
                    if b[j] == b'\\' && j + 1 < b.len() {
                        j += 2;
                        continue;
                    }
                    if b[j] == b'"' {
                        j += 1;
                        break;
                    }
                    j += 1;
                }
                let end = j.min(b.len());
                // Lookahead: `key":` -> Key, else Str.
                let mut k = end;
                while k < b.len() && (b[k] == b' ' || b[k] == b'\t') {
                    k += 1;
                }
                let kind = if k < b.len() && b[k] == b':' {
                    TokKind::Key
                } else {
                    TokKind::Str
                };
                claim(line, out, taken, start, end, kind);
                i = end;
            }
            b'0'..=b'9' | b'-' => {
                let start = i;
                let mut j = i + 1;
                while j < b.len()
                    && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'.' | b'+' | b'-'))
                {
                    j += 1;
                }
                if b[i].is_ascii_digit() || j > start + 1 {
                    claim(line, out, taken, start, j, TokKind::Number);
                }
                i = j;
            }
            b'{' | b'}' | b'[' | b']' | b',' | b':' => {
                claim(line, out, taken, i, i + 1, TokKind::Punct);
                i += 1;
            }
            b'a'..=b'z' | b'A'..=b'Z' => {
                let start = i;
                let mut j = i;
                while j < b.len() && b[j].is_ascii_alphabetic() {
                    j += 1;
                }
                if matches!(&line[start..j], "true" | "false" | "null") {
                    claim(line, out, taken, start, j, TokKind::Literal);
                }
                i = j;
            }
            _ => i += 1,
        }
    }
}

fn tok_csv(line: &str, out: &mut Vec<(usize, usize, TokKind)>, taken: &mut Vec<(usize, usize)>) {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                let start = i;
                let mut j = i + 1;
                while j < b.len() {
                    if b[j] == b'"' {
                        if j + 1 < b.len() && b[j + 1] == b'"' {
                            j += 2; // escaped quote
                            continue;
                        }
                        j += 1;
                        break;
                    }
                    j += 1;
                }
                let end = j.min(b.len());
                claim(line, out, taken, start, end, TokKind::Str);
                i = end;
            }
            b',' => {
                claim(line, out, taken, i, i + 1, TokKind::Punct);
                i += 1;
            }
            b'0'..=b'9' => {
                let start = i;
                let mut j = i;
                while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'.' || b[j] == b'-') {
                    j += 1;
                }
                claim(line, out, taken, start, j, TokKind::Number);
                i = j;
            }
            _ => i += 1,
        }
    }
}

fn tok_ini(line: &str, out: &mut Vec<(usize, usize, TokKind)>, taken: &mut Vec<(usize, usize)>) {
    let trimmed = line.trim_start();
    if trimmed.starts_with(';') || trimmed.starts_with('#') {
        claim(line, out, taken, 0, line.len(), TokKind::Comment);
        return;
    }
    if trimmed.starts_with('[') {
        if let Some(rel) = trimmed.find(']') {
            let start = line.len() - trimmed.len();
            let end = (start + rel + 1).min(line.len());
            claim(line, out, taken, start, end, TokKind::Tag);
            return;
        }
    }
    if let Some(sep) = ini_key_len(trimmed) {
        let off = line.len() - trimmed.len();
        let name_end = off + sep - 1;
        claim(line, out, taken, off, name_end, TokKind::Key);
        claim(line, out, taken, name_end, off + sep, TokKind::Punct);
    }
}

fn tok_yaml(line: &str, out: &mut Vec<(usize, usize, TokKind)>, taken: &mut Vec<(usize, usize)>) {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        claim(line, out, taken, 0, line.len(), TokKind::Comment);
        return;
    }
    if let Some(sep) = yaml_key_len(line) {
        claim(line, out, taken, 0, sep - 1, TokKind::Key);
        claim(line, out, taken, sep - 1, sep, TokKind::Punct);
    }
    // Inline comment after content (naive: first " #").
    if let Some(p) = line.find(" #") {
        claim(line, out, taken, p, line.len(), TokKind::Comment);
    }
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                let q = b[i];
                let start = i;
                let mut j = i + 1;
                while j < b.len() && b[j] != q {
                    j += 1;
                }
                let end = (j + 1).min(b.len());
                claim(line, out, taken, start, end, TokKind::Str);
                i = end;
            }
            b'0'..=b'9' | b'-' => {
                let start = i;
                let mut j = i + 1;
                while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'.') {
                    j += 1;
                }
                if b[i].is_ascii_digit() {
                    claim(line, out, taken, start, j, TokKind::Number);
                }
                i = j;
            }
            b'a'..=b'z' | b'A'..=b'Z' => {
                let start = i;
                let mut j = i;
                while j < b.len() && b[j].is_ascii_alphabetic() {
                    j += 1;
                }
                if matches!(&line[start..j], "true" | "false" | "null" | "yes" | "no" | "on" | "off")
                {
                    claim(line, out, taken, start, j, TokKind::Literal);
                }
                i = j;
            }
            _ => i += 1,
        }
    }
}

/// Markup (XML/HTML): comments, tags, attribute names, quoted values.
fn tok_markup(
    line: &str,
    _html: bool,
    out: &mut Vec<(usize, usize, TokKind)>,
    taken: &mut Vec<(usize, usize)>,
) {
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'<' {
            if line[i..].starts_with("<!--") {
                let end = line[i + 4..]
                    .find("-->")
                    .map(|p| i + 4 + p + 3)
                    .unwrap_or(line.len());
                claim(line, out, taken, i, end, TokKind::Comment);
                i = end;
                continue;
            }
            let end = line[i..].find('>').map(|p| i + p + 1).unwrap_or(line.len());
            let inner = &line[i..end];
            // Tag name: first identifier after optional `</` (e.g. `<div`, `</div`).
            let after_bracket = inner.trim_start_matches('<').trim_start_matches('/');
            let name_len = after_bracket
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-' && c != ':')
                .unwrap_or(after_bracket.len());
            let base = i + (inner.len() - after_bracket.len());
            if name_len > 0 {
                claim(line, out, taken, base, base + name_len, TokKind::Tag);
            }
            // Attributes inside the tag: `name="value"` or `name=value`.
            let attr = ATTR_RE.find_iter(inner);
            for m in attr {
                let as_ = i + m.start();
                let ae = i + m.end() - 1; // exclude the trailing `=`
                claim(line, out, taken, as_, ae, TokKind::Attr);
            }
            // Quoted strings inside the tag.
            for m in QSTR_RE.find_iter(inner) {
                claim(line, out, taken, i + m.start(), i + m.end(), TokKind::Str);
            }
            // Structural punctuation.
            for (k, ch) in inner.char_indices() {
                if matches!(ch, '<' | '>' | '/' | '=') {
                    claim(line, out, taken, i + k, i + k + 1, TokKind::Punct);
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }
}

static ATTR_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"[A-Za-z_:][\w:.-]*\s*=").expect("static regex")
});
static QSTR_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#""[^"]*"?|'[^']*'?"#).expect("static regex")
});

// SQL / Java share one regex-driven driver with per-language shapes.
struct Shape {
    re: std::sync::LazyLock<regex::Regex>,
    kind: TokKind,
}

static SQL_SHAPES: [Shape; 5] = [
    // Priority order: comment > string > keyword > number > punct.
    Shape {
        re: std::sync::LazyLock::new(|| regex::Regex::new(r"--.*$").expect("static regex")),
        kind: TokKind::Comment,
    },
    Shape {
        re: std::sync::LazyLock::new(|| {
            regex::Regex::new(r"'[^']*'?").expect("static regex")
        }),
        kind: TokKind::Str,
    },
    Shape {
        re: std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r"(?i)\b(SELECT|FROM|WHERE|AND|OR|NOT|NULL|AS|DISTINCT|INSERT|INTO|VALUES|UPDATE|SET|DELETE|CREATE|TABLE|INDEX|VIEW|TRIGGER|PROCEDURE|ALTER|DROP|TRUNCATE|JOIN|INNER|LEFT|RIGHT|FULL|OUTER|CROSS|ON|GROUP|BY|ORDER|HAVING|LIMIT|OFFSET|UNION|ALL|EXISTS|BETWEEN|LIKE|IN|IS|BEGIN|TRANSACTION|COMMIT|ROLLBACK|WORK|SAVEPOINT|CASE|WHEN|THEN|ELSE|END|WHILE|DECLARE|EXECUTE|EXEC|GRANT|REVOKE|PRIMARY|KEY|FOREIGN|REFERENCES|CONSTRAINT|UNIQUE|DEFAULT|CHECK|ASC|DESC|COUNT|SUM|AVG|MIN|MAX|FIRST|SKIP|PLAN|RETURNING|ISOLATION|LEVEL|READ|WRITE|ONLY|WAIT|IF)\b",
            )
            .expect("static regex")
        }),
        kind: TokKind::Keyword,
    },
    Shape {
        re: std::sync::LazyLock::new(|| {
            regex::Regex::new(r"\b\d[\d_]*(?:\.\d+)?\b").expect("static regex")
        }),
        kind: TokKind::Number,
    },
    Shape {
        re: std::sync::LazyLock::new(|| {
            regex::Regex::new(r"[(),;*=<>+\-/.]").expect("static regex")
        }),
        kind: TokKind::Punct,
    },
];

static JAVA_SHAPES: [Shape; 6] = [
    Shape {
        re: std::sync::LazyLock::new(|| {
            regex::Regex::new(r"//[^\n]*").expect("static regex")
        }),
        kind: TokKind::Comment,
    },
    Shape {
        re: std::sync::LazyLock::new(|| {
            regex::Regex::new(r#""(?:[^"\\\n]|\\.)*"?"#).expect("static regex")
        }),
        kind: TokKind::Str,
    },
    Shape {
        re: std::sync::LazyLock::new(|| {
            regex::Regex::new(r"'(?:[^'\\\n]|\\.)'?").expect("static regex")
        }),
        kind: TokKind::Str,
    },
    Shape {
        re: std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r"(?i)\b(public|private|protected|static|final|abstract|class|interface|enum|extends|implements|new|return|if|else|for|while|do|switch|case|break|continue|try|catch|finally|throw|throws|import|package|this|super|null|true|false|void|int|long|short|byte|char|float|double|boolean|instanceof)\b",
            )
            .expect("static regex")
        }),
        kind: TokKind::Keyword,
    },
    Shape {
        re: std::sync::LazyLock::new(|| {
            regex::Regex::new(r"@\w+|\b\d[\d_]*(?:\.\d+)?[fFdDlL]?\b").expect("static regex")
        }),
        kind: TokKind::Number,
    },
    Shape {
        re: std::sync::LazyLock::new(|| {
            regex::Regex::new(r"[{}()\[\];,.<>=+\-*/%!&|]").expect("static regex")
        }),
        kind: TokKind::Punct,
    },
];

fn tok_regex_based(
    line: &str,
    out: &mut Vec<(usize, usize, TokKind)>,
    taken: &mut Vec<(usize, usize)>,
    shapes: &[Shape],
) {
    for shape in shapes {
        for m in shape.re.find_iter(line) {
            claim(line, out, taken, m.start(), m.end(), shape.kind);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slices<'a>(line: &'a str, spans: &'a [(usize, usize, TokKind)]) -> Vec<(&'a str, TokKind)> {
        spans
            .iter()
            .map(|(s, e, k)| (line.get(*s..*e).expect("char-boundary span"), *k))
            .collect()
    }

    #[test]
    fn detect_basic_formats() {
        assert_eq!(detect("{\"a\": 1\n\"b\": 2}"), SourceLang::Json);
        assert_eq!(detect("[\n {\"x\": 1},\n {\"x\": 2}\n]"), SourceLang::Json);
        assert_eq!(
            detect("<html><body>hi</body></html>"),
            SourceLang::Html
        );
        assert_eq!(detect("<?xml version=\"1.0\"?><a/>"), SourceLang::Xml);
        assert_eq!(
            detect("<note><to>User</to></note>"),
            SourceLang::Xml
        );
        assert_eq!(
            detect("public class Main {\n import java.util.List;\n}"),
            SourceLang::Java
        );
        assert_eq!(
            detect("DELETE FROM orders\nINSERT INTO orders VALUES (1)\nCOMMIT"),
            SourceLang::Sql
        );
        assert_eq!(detect("a,b,c\n1,2,3\n4,5,6\n7,8,9\n10,11,12"), SourceLang::Csv);
        assert_eq!(
            detect("[main]\nlevel=info\n[net]\nport=8080"),
            SourceLang::Ini
        );
        assert_eq!(
            detect("name: asislog\nversion: 5\nport: 8080\nroot: /var\nmode: live"),
            SourceLang::Yaml
        );
        // Timestamped log lines are NOT yaml (10:00:01 is not a line-start key).
        assert_eq!(
            detect("2026-09-04 10:00:01 INFO started\n2026-09-04 10:00:02 INFO ok\n2026-09-04 10:00:03 INFO done"),
            SourceLang::Plain
        );
        assert_eq!(detect(""), SourceLang::Plain);
    }

    #[test]
    fn tokenize_sql_spans() {
        let line = "SELECT * FROM t WHERE id=42 -- check";
        let sp = tokenize(SourceLang::Sql, line);
        let got = slices(line, &sp);
        assert!(got.contains(&("SELECT", TokKind::Keyword)));
        assert!(got.contains(&("FROM", TokKind::Keyword)));
        assert!(got.contains(&("42", TokKind::Number)));
        assert!(got.contains(&("-- check", TokKind::Comment)));
        // Disjoint and ordered.
        for w in sp.windows(2) {
            assert!(w[0].1 <= w[1].0, "spans overlap: {:?}", sp);
        }
    }

    #[test]
    fn tokenize_json_keys_vs_strings() {
        let line = "{\"level\": \"ERROR\", \"n\": 3, \"ok\": true}";
        let spans = tokenize(SourceLang::Json, line);
        let got = slices(line, &spans);
        assert!(got.contains(&("\"level\"", TokKind::Key)));
        assert!(got.contains(&("\"ERROR\"", TokKind::Str)));
        assert!(got.contains(&("3", TokKind::Number)));
        assert!(got.contains(&("true", TokKind::Literal)));
        assert!(got.contains(&("{", TokKind::Punct)));
    }

    #[test]
    fn tokenize_xml_tag_attr() {
        let line = r#"<request id="42" timeout="30">body</request>"#;
        let spans = tokenize(SourceLang::Xml, line);
        let got = slices(line, &spans);
        assert!(got.contains(&("<", TokKind::Punct)));
        assert!(got.contains(&("request", TokKind::Tag)));
        assert!(got.contains(&("id", TokKind::Attr)));
        assert!(got.contains(&("\"42\"", TokKind::Str)));
        assert!(got.contains(&("/", TokKind::Punct)));
        assert!(got.contains(&(">", TokKind::Punct)));
    }

    #[test]
    fn spans_are_char_boundary_safe() {
        // Non-ASCII payload must never produce mid-char spans.
        let line = "SELECT 'café—中' -- koméntäri中";
        for (s, e, _) in tokenize(SourceLang::Sql, line) {
            assert!(line.get(s..e).is_some(), "bad span {}..{}", s, e);
        }
        let jline = "{\"k\": \"välé\"}";
        for (s, e, _) in tokenize(SourceLang::Json, jline) {
            assert!(jline.get(s..e).is_some(), "bad span {}..{}", s, e);
        }
    }

    #[test]
    fn langsel_keys_roundtrip() {
        for l in SourceLang::all() {
            assert_eq!(LangSel::from_key(LangSel::Fixed(*l).key()), Some(LangSel::Fixed(*l)));
        }
        assert_eq!(LangSel::from_key("auto"), Some(LangSel::Auto));
        assert_eq!(LangSel::from_key("off"), Some(LangSel::Off));
        assert_eq!(LangSel::from_key("nonsense"), None);
    }

    #[test]
    fn ini_and_yaml_key_detection() {
        // Key length includes the separator char (`=` / `:`).
        assert_eq!(ini_key_len("level=info"), Some(6));
        assert_eq!(ini_key_len("port : 80"), Some(6));
        assert_eq!(ini_key_len("just text"), None);
        assert_eq!(yaml_key_len("name: asislog"), Some(5));
        assert_eq!(yaml_key_len("- item"), None);
    }
}
