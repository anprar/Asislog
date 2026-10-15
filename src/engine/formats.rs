// English comments: built-in log format library (lnav-style auto-detect).
// Each format: a start-of-record regex with named fields + a timestamp
// grammar. Lines that do not match the detected format are CONTINUATION
// lines (stack traces, wrapped SQL) of the previous record.
//
// Time zones: timestamps carrying an offset (ISO `Z`/`+07:00`, Apache
// `+0700`, RFC 5424) are converted into the REFERENCE zone; naive stamps are
// taken as already in the reference zone. One knob (`set_reference_offset`)
// aligns files from servers in different zones for merge / jump / SQL.

use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::LazyLock;

/// Reference zone offset in minutes east of UTC (0 = UTC).
static REF_OFFSET_MIN: AtomicI32 = AtomicI32::new(0);

pub fn set_reference_offset(minutes: i32) {
    REF_OFFSET_MIN.store(minutes.clamp(-14 * 60, 14 * 60), Ordering::Relaxed);
}

pub fn reference_offset() -> i32 {
    REF_OFFSET_MIN.load(Ordering::Relaxed)
}

/// "+07:00" style label for an offset in minutes.
pub fn offset_label(min: i32) -> String {
    let s = if min < 0 { '-' } else { '+' };
    format!("UTC{}{:02}:{:02}", s, min.abs() / 60, min.abs() % 60)
}

/// Parse "+07:00", "-0530", "7", "UTC+7" into minutes.
pub fn parse_offset(s: &str) -> Option<i32> {
    let t = s.trim().trim_start_matches("UTC").trim_start_matches("GMT").trim();
    if t.is_empty() || t == "Z" {
        return Some(0);
    }
    let (sign, rest) = match t.as_bytes()[0] {
        b'+' => (1, &t[1..]),
        b'-' => (-1, &t[1..]),
        _ => (1, t),
    };
    let digits: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
    let (h, m) = match (rest.contains(':'), digits.len()) {
        (true, _) => {
            let mut it = rest.split(':');
            (it.next()?.parse::<i32>().ok()?, it.next().unwrap_or("0").parse::<i32>().ok()?)
        }
        (false, 1 | 2) => (digits.parse().ok()?, 0),
        (false, 3 | 4) => (digits[..digits.len() - 2].parse().ok()?, digits[digits.len() - 2..].parse().ok()?),
        _ => return None,
    };
    if h > 14 || m > 59 {
        return None;
    }
    Some(sign * (h * 60 + m))
}

/// Timestamp grammar of a format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TsKind {
    /// `YYYY-MM-DD[ T]HH:MM:SS[.,frac][Z|±HH:MM|±HHMM]`
    Iso,
    /// `YYYY/MM/DD HH:MM:SS`
    Slash,
    /// `15/Oct/2026:13:37:20 +0700` (Apache/Nginx access)
    Clf,
    /// `15-Oct-2026 13:37:20.123` (Tomcat / catalina.out)
    Tomcat,
    /// `Oct 15 13:37:20` (RFC 3164 syslog; year not in the line)
    Syslog,
}

pub struct LogFormat {
    pub name: &'static str,
    pub re: regex::Regex,
    pub ts: TsKind,
    /// Field names in display order (columns).
    pub fields: Vec<&'static str>,
}

impl LogFormat {
    /// Fields of a record line, or None for a continuation line.
    pub fn parse<'a>(&self, line: &'a str) -> Option<Vec<(&'static str, &'a str)>> {
        let caps = self.re.captures(line)?;
        Some(self.fields.iter().map(|f| (*f, caps.name(f).map(|m| m.as_str()).unwrap_or(""))).collect())
    }

    /// Record timestamp in ms (reference zone).
    pub fn ts_ms(&self, line: &str) -> Option<i64> {
        let caps = self.re.captures(line)?;
        parse_ts(caps.name("ts")?.as_str(), self.ts)
    }
}

fn mk(name: &'static str, re: &str, ts: TsKind, fields: &[&'static str]) -> LogFormat {
    LogFormat { name, re: regex::Regex::new(re).expect("builtin format regex"), ts, fields: fields.to_vec() }
}

/// Built-in formats, most specific first (detection keeps the best score).
pub static FORMATS: LazyLock<Vec<LogFormat>> = LazyLock::new(|| {
    vec![
        mk(
            "log4j / logback",
            r"^(?P<ts>\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}:\d{2}(?:[.,]\d+)?(?:Z|[+-]\d{2}:?\d{2})?)\s+(?P<level>TRACE|DEBUG|INFO|WARN|WARNING|ERROR|FATAL|SEVERE)\s+(?:\[(?P<thread>[^\]]*)\]\s+)?(?P<logger>[\w.$]+)\s*(?:-|:)\s(?P<msg>.*)$",
            TsKind::Iso,
            &["ts", "level", "thread", "logger", "msg"],
        ),
        mk(
            "Tomcat (catalina.out)",
            r"^(?P<ts>\d{2}-[A-Z][a-z]{2}-\d{4} \d{2}:\d{2}:\d{2}(?:\.\d+)?)\s+(?P<level>\w+)\s+\[(?P<thread>[^\]]+)\]\s+(?P<logger>\S+)\s+(?P<msg>.*)$",
            TsKind::Tomcat,
            &["ts", "level", "thread", "logger", "msg"],
        ),
        mk(
            "Apache / Nginx access",
            r#"^(?P<ip>\S+) \S+ (?P<user>\S+) \[(?P<ts>\d{2}/[A-Z][a-z]{2}/\d{4}:\d{2}:\d{2}:\d{2} [+-]\d{4})\] "(?P<method>[A-Z]+) (?P<path>\S+)[^"]*" (?P<status>\d{3}) (?P<bytes>\d+|-)(?: "(?P<referer>[^"]*)" "(?P<agent>[^"]*)")?"#,
            TsKind::Clf,
            &["ts", "ip", "method", "path", "status", "bytes", "referer", "agent", "user"],
        ),
        mk(
            "Nginx error",
            r"^(?P<ts>\d{4}/\d{2}/\d{2} \d{2}:\d{2}:\d{2}) \[(?P<level>\w+)\] (?P<pid>\d+)#(?P<tid>\d+): (?P<msg>.*)$",
            TsKind::Slash,
            &["ts", "level", "pid", "tid", "msg"],
        ),
        mk(
            "Syslog RFC 5424",
            r"^<(?P<pri>\d{1,3})>1 (?P<ts>\S+) (?P<host>\S+) (?P<app>\S+) (?P<pid>\S+) (?P<msgid>\S+) (?:-|\[.*?\]) ?(?P<msg>.*)$",
            TsKind::Iso,
            &["ts", "host", "app", "pid", "msgid", "msg"],
        ),
        mk(
            "Syslog RFC 3164",
            r"^(?:<\d{1,3}>)?(?P<ts>[A-Z][a-z]{2} [ \d]\d \d{2}:\d{2}:\d{2}) (?P<host>\S+) (?P<app>[^:\[\s]+)(?:\[(?P<pid>\d+)\])?: (?P<msg>.*)$",
            TsKind::Syslog,
            &["ts", "host", "app", "pid", "msg"],
        ),
        mk(
            "Generik (cap waktu + level)",
            r"^\[?(?P<ts>\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}:\d{2}(?:[.,]\d+)?(?:Z|[+-]\d{2}:?\d{2})?)\]?\s+\[?(?P<level>TRACE|DEBUG|INFO|WARN|WARNING|ERROR|FATAL|SEVERE|CRITICAL)?\]?\s*(?P<msg>.*)$",
            TsKind::Iso,
            &["ts", "level", "msg"],
        ),
    ]
});

/// Indices of the specific formats a line can possibly match, from its
/// first bytes (cheap prefilter before any regex; generic excluded).
pub fn candidates(line: &str) -> &'static [usize] {
    let b = line.as_bytes();
    match b.first() {
        Some(c) if c.is_ascii_digit() => match (b.get(2), b.get(4)) {
            (_, Some(b'-')) => &[0],
            (Some(b'-'), _) => &[1],
            (_, Some(b'/')) => &[3],
            _ => &[2], // IPv4 client of an access log
        },
        Some(b'<') => &[4, 5],
        Some(c) if c.is_ascii_alphabetic() => &[5, 2],
        Some(b':') | Some(b'[') => &[2],
        _ => &[],
    }
}

/// logfmt detection: at least 3 `key=value` tokens and a `msg`/`level`/time key.
pub fn parse_logfmt(line: &str) -> Option<Vec<(String, String)>> {
    let mut out = Vec::new();
    let b = line.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        while i < b.len() && b[i] == b' ' {
            i += 1;
        }
        let ks = i;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.' || b[i] == b'-') {
            i += 1;
        }
        if i == ks || i >= b.len() || b[i] != b'=' {
            // Not k=v: skip token.
            while i < b.len() && b[i] != b' ' {
                i += 1;
            }
            continue;
        }
        let key = &line[ks..i];
        i += 1;
        let val = if i < b.len() && b[i] == b'"' {
            i += 1;
            let vs = i;
            while i < b.len() && !(b[i] == b'"' && b[i - 1] != b'\\') {
                i += 1;
            }
            let v = &line[vs..i.min(b.len())];
            i += 1;
            v.replace("\\\"", "\"")
        } else {
            let vs = i;
            while i < b.len() && b[i] != b' ' {
                i += 1;
            }
            line[vs..i].to_string()
        };
        out.push((key.to_ascii_lowercase(), val));
    }
    let has_key = out.iter().any(|(k, _)| matches!(k.as_str(), "msg" | "message" | "level" | "lvl" | "time" | "ts" | "t"));
    (out.len() >= 3 && has_key).then_some(out)
}

/// Detect the dominant format over sample lines: (index into FORMATS or
/// usize::MAX for logfmt, share of lines matched in percent). None when
/// nothing reaches 30 %.
pub fn detect(sample: &[String]) -> Option<(usize, usize)> {
    let n = sample.iter().filter(|l| !l.trim().is_empty()).count().max(1);
    let mut best: Option<(usize, usize)> = None;
    for (fi, f) in FORMATS.iter().enumerate() {
        let hits = sample.iter().filter(|l| f.re.is_match(l)).count();
        let pct = hits * 100 / n;
        // Specific formats win ties over the generic one (listed earlier).
        if pct >= 30 && best.map(|(_, p)| pct > p + 10).unwrap_or(true) {
            best = Some((fi, pct));
        }
    }
    let lf = sample.iter().filter(|l| parse_logfmt(l).is_some()).count() * 100 / n;
    if lf >= 50 && best.map(|(_, p)| lf > p).unwrap_or(true) {
        best = Some((usize::MAX, lf));
    }
    best
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn month_num(s: &str) -> Option<i64> {
    MONTHS.iter().position(|m| m.eq_ignore_ascii_case(s)).map(|p| p as i64 + 1)
}

/// Days since 1970-01-01 for a civil date (proleptic Gregorian).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn num(s: &str) -> Option<i64> {
    s.parse::<i64>().ok()
}

/// Year for year-less syslog stamps (current UTC year).
fn current_year() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Inverse of days_from_civil for the year only (good enough).
    1970 + secs / 31_556_952
}

/// Parse a timestamp string of the given grammar into ms in the reference zone.
pub fn parse_ts(s: &str, kind: TsKind) -> Option<i64> {
    let s = s.trim();
    let (y, mo, d, h, mi, se, rest): (i64, i64, i64, i64, i64, i64, &str) = match kind {
        TsKind::Iso | TsKind::Slash => {
            if s.len() < 19 {
                return None;
            }
            (num(&s[0..4])?, num(&s[5..7])?, num(&s[8..10])?, num(&s[11..13])?, num(&s[14..16])?, num(&s[17..19])?, &s[19..])
        }
        TsKind::Clf => {
            // 15/Oct/2026:13:37:20 +0700
            if s.len() < 20 {
                return None;
            }
            (num(&s[7..11])?, month_num(&s[3..6])?, num(&s[0..2])?, num(&s[12..14])?, num(&s[15..17])?, num(&s[18..20])?, &s[20..])
        }
        TsKind::Tomcat => {
            // 15-Oct-2026 13:37:20.123
            if s.len() < 20 {
                return None;
            }
            (num(&s[7..11])?, month_num(&s[3..6])?, num(&s[0..2])?, num(&s[12..14])?, num(&s[15..17])?, num(&s[18..20])?, &s[20..])
        }
        TsKind::Syslog => {
            // Oct 15 13:37:20
            if s.len() < 15 {
                return None;
            }
            (current_year(), month_num(&s[0..3])?, num(s[4..6].trim())?, num(&s[7..9])?, num(&s[10..12])?, num(&s[13..15])?, &s[15..])
        }
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    // Fraction.
    let mut r = rest;
    let mut ms = 0i64;
    if let Some(f) = r.strip_prefix(['.', ',']) {
        let digits: String = f.chars().take_while(|c| c.is_ascii_digit()).collect();
        let mut v = 0i64;
        for (k, c) in digits.chars().take(3).enumerate() {
            v += (c as i64 - '0' as i64) * [100, 10, 1][k];
        }
        ms = v;
        r = &f[digits.len()..];
    }
    let naive = (days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se) * 1000 + ms;
    let r = r.trim();
    let ref_off = reference_offset() as i64;
    match (r.is_empty(), r) {
        (true, _) => Some(naive),
        (false, z) => match parse_offset(z) {
            // Explicit offset: wall clock -> UTC -> reference zone.
            Some(off) => Some(naive - off as i64 * 60_000 + ref_off * 60_000),
            None => Some(naive),
        },
    }
}

/// Timestamp (ms, reference zone) of any line: tries every built-in
/// grammar on the line head, then logfmt `time=`/`ts=`.
pub fn line_ts_ms(line: &str) -> Option<i64> {
    let head = line.trim_start_matches(['[', ' ', '\t', '\u{feff}']);
    let h = &head[..head.len().min(64)];
    // Fast common path: ISO at the start.
    if h.len() >= 19 && h.as_bytes()[4] == b'-' && h.as_bytes()[10].is_ascii_whitespace() || h.get(10..11) == Some("T") {
        let end = h
            .char_indices()
            .skip(19)
            .find(|(_, c)| !(c.is_ascii_digit() || matches!(c, '.' | ',' | ':' | '+' | '-' | 'Z')))
            .map(|(i, _)| i)
            .unwrap_or(h.len());
        if let Some(t) = h.get(..end).and_then(|s| parse_ts(s, TsKind::Iso)) {
            return Some(t);
        }
    }
    for f in FORMATS.iter() {
        if let Some(c) = f.re.captures(line) {
            if let Some(t) = c.name("ts").and_then(|m| parse_ts(m.as_str(), f.ts)) {
                return Some(t);
            }
        }
    }
    if let Some(kv) = parse_logfmt(line) {
        if let Some((_, v)) = kv.iter().find(|(k, _)| matches!(k.as_str(), "time" | "ts" | "timestamp" | "t")) {
            return parse_ts(v, TsKind::Iso);
        }
    }
    None
}

/// Per-file timestamp reader, chosen ONCE from a head sample so big scans
/// (merge, jump) don't try every grammar on every line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TsParser {
    /// ISO-like stamp at the line start (fast byte checks, no regex).
    IsoPrefix,
    /// A built-in format (index into FORMATS).
    Format(usize),
    Logfmt,
}

impl TsParser {
    /// Pick the parser for sample lines (default: ISO prefix).
    pub fn detect(sample: &[String]) -> Self {
        match detect(sample) {
            Some((usize::MAX, _)) => TsParser::Logfmt,
            Some((i, _)) if FORMATS[i].ts == TsKind::Iso && FORMATS[i].name != "Syslog RFC 5424" => TsParser::IsoPrefix,
            Some((i, _)) => TsParser::Format(i),
            None => TsParser::IsoPrefix,
        }
    }

    /// Record timestamp (ms, reference zone); None for continuation lines.
    pub fn ts_ms(&self, line: &str) -> Option<i64> {
        match self {
            TsParser::IsoPrefix => {
                let head = line.trim_start_matches(['[', ' ', '\t', '\u{feff}']);
                let b = head.as_bytes();
                if b.len() < 19 || !b[0].is_ascii_digit() || b[4] != b'-' || b[7] != b'-' {
                    return None;
                }
                let end = head
                    .char_indices()
                    .skip(19)
                    .find(|(_, c)| !(c.is_ascii_digit() || matches!(c, '.' | ',' | ':' | '+' | '-' | 'Z')))
                    .map(|(i, _)| i)
                    .unwrap_or(head.len());
                parse_ts(head.get(..end)?, TsKind::Iso)
            }
            TsParser::Format(i) => FORMATS[*i].ts_ms(line),
            TsParser::Logfmt => {
                let kv = parse_logfmt(line)?;
                let (_, v) = kv.iter().find(|(k, _)| matches!(k.as_str(), "time" | "ts" | "timestamp" | "t"))?;
                parse_ts(v, TsKind::Iso)
            }
        }
    }
}

/// First `n` decoded lines of a byte buffer (for detection samples).
pub fn head_lines(data: &[u8], enc: super::decode::Encoding, bom: usize, n: usize) -> Vec<String> {
    let body = &data[bom.min(data.len())..data.len().min(bom + 256 * 1024)];
    let text = super::decode::decode_bytes(body, enc);
    text.lines().take(n).map(|l| l.trim_end_matches('\r').to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ts_parser_per_format() {
        set_reference_offset(0);
        let apache = r#"10.0.0.1 - - [15/Oct/2026:13:37:20 +0000] "GET / HTTP/1.1" 200 5 "-" "x""#;
        let p = TsParser::detect(&vec![apache.to_string(); 5]);
        assert!(matches!(p, TsParser::Format(_)));
        assert_eq!(p.ts_ms(apache), parse_ts("2026-10-15 13:37:20", TsKind::Iso));
        let iso = TsParser::detect(&["2026-10-15 13:37:20 INFO a".to_string()]);
        assert_eq!(iso, TsParser::IsoPrefix);
        assert!(iso.ts_ms("    at x.y(Z.java:1)").is_none());
        assert_eq!(iso.ts_ms("[2026-10-15 13:37:20.5] x"), parse_ts("2026-10-15 13:37:20.5", TsKind::Iso));
    }

    fn ms(s: &str) -> i64 {
        parse_ts(s, TsKind::Iso).unwrap()
    }

    #[test]
    fn grammars_and_offsets() {
        set_reference_offset(0);
        let base = ms("2026-10-15 13:37:20");
        assert_eq!(ms("2026-10-15T13:37:20.250"), base + 250);
        assert_eq!(ms("2026-10-15 13:37:20,5"), base + 500);
        assert_eq!(ms("2026-10-15T20:37:20+07:00"), base, "explicit offset converted to UTC");
        assert_eq!(ms("2026-10-15T13:37:20Z"), base);
        assert_eq!(parse_ts("15/Oct/2026:20:37:20 +0700", TsKind::Clf), Some(base));
        assert_eq!(parse_ts("15-Oct-2026 13:37:20.250", TsKind::Tomcat), Some(base + 250));
        assert_eq!(parse_ts("2026/10/15 13:37:20", TsKind::Slash), Some(base));
        // Reference zone +07:00: explicit-offset stamps land on +07 wall clock.
        set_reference_offset(7 * 60);
        assert_eq!(ms("2026-10-15T13:37:20Z"), ms("2026-10-15 20:37:20"));
        set_reference_offset(0);
        assert_eq!(parse_offset("+0530"), Some(330));
        assert_eq!(parse_offset("UTC-3"), Some(-180));
        assert_eq!(offset_label(-330), "UTC-05:30");
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
    }

    #[test]
    fn detect_and_parse_formats() {
        let cases: Vec<(&str, &str, &str)> = vec![
            ("log4j / logback", "2026-10-15 13:37:20,123 ERROR [http-nio-8080-exec-1] com.app.OrderService - boom", "level"),
            ("Tomcat (catalina.out)", "15-Oct-2026 13:37:20.123 INFO [main] org.apache.catalina.startup.Catalina.start Server startup", "thread"),
            ("Apache / Nginx access", r#"10.0.0.1 - budi [15/Oct/2026:13:37:20 +0700] "GET /api/x?y=1 HTTP/1.1" 500 1234 "-" "curl/8""#, "status"),
            ("Nginx error", "2026/10/15 13:37:20 [error] 123#45: *1 connect() failed", "pid"),
            ("Syslog RFC 3164", "Oct 15 13:37:20 web01 sshd[4242]: Accepted password for root", "app"),
            ("Syslog RFC 5424", "<34>1 2026-10-15T13:37:20.003Z web01 su 4242 ID47 - 'su root' failed", "msgid"),
        ];
        for (name, line, field) in cases {
            let sample: Vec<String> = (0..20).map(|_| line.to_string()).collect();
            let (fi, pct) = detect(&sample).unwrap_or_else(|| panic!("detect {}", name));
            assert!(fi != usize::MAX);
            let f = &FORMATS[fi];
            assert_eq!(f.name, name, "line: {}", line);
            assert_eq!(pct, 100);
            let rec = f.parse(line).unwrap();
            assert!(!rec.iter().find(|(k, _)| *k == field).unwrap().1.is_empty(), "{} field {}", name, field);
            assert!(f.ts_ms(line).is_some(), "{} ts", name);
            assert!(line_ts_ms(line).is_some(), "{} line_ts_ms", name);
        }
        // Continuation lines (stack trace) do not match a record.
        assert!(FORMATS[0].parse("    at com.app.Foo.bar(Foo.java:12)").is_none());
        // logfmt.
        let lf = r#"time=2026-10-15T13:37:20Z level=error msg="db timeout" user=budi dur=350ms"#;
        let kv = parse_logfmt(lf).unwrap();
        assert_eq!(kv[2], ("msg".to_string(), "db timeout".to_string()));
        let sample: Vec<String> = (0..10).map(|_| lf.to_string()).collect();
        assert_eq!(detect(&sample).map(|d| d.0), Some(usize::MAX));
        assert_eq!(line_ts_ms(lf), Some(ms("2026-10-15 13:37:20")));
    }
}
