// English comments: `asislog grep` — ripgrep-style line search for the CLI.
// Literal by default (backward compatible); -E regex, -i, -w, -v, -n, -c,
// -l, -A/-B/-C context, -m, -r (directories), multiple files, stdin ("-"
// or no file with a pipe). Parallel per file (rayon, line-aligned chunks).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GrepOpts {
    pub pattern: String,
    pub regex: bool,
    pub ignore_case: bool,
    pub word: bool,
    pub invert: bool,
    pub line_numbers: bool,
    pub count: bool,
    pub files_with_matches: bool,
    /// None = automatic (prefix when more than one input).
    pub with_filename: Option<bool>,
    pub before: usize,
    pub after: usize,
    pub max_count: Option<u64>,
    pub recursive: bool,
    pub paths: Vec<String>,
}

pub const GREP_USAGE_ID: &str = "Penggunaan: asislog grep [OPSI] <POLA> [FILE|FOLDER|-]...
  -E, --regex           pola = regex (bawaan: teks literal)
  -F, --fixed-strings   pola = teks literal
  -i, --ignore-case     abaikan huruf besar/kecil (Unicode)
  -w, --word-regexp     cocok kata utuh
  -v, --invert-match    tampilkan baris yang TIDAK cocok
  -n, --line-number     tampilkan nomor baris
  -c, --count           hanya jumlah baris cocok
  -l, --files-with-matches  hanya nama file yang cocok
  -H / --no-filename    paksa / hilangkan prefiks nama file
  -A N / -B N / -C N    konteks N baris sesudah / sebelum / keduanya
  -m N, --max-count N   berhenti setelah N baris per file
  -r, --recursive       telusuri folder
Tanpa FILE (atau '-') = baca stdin. Exit: 0 cocok, 1 tidak ada, 2 galat.";

pub const GREP_USAGE_EN: &str = "Usage: asislog grep [OPTIONS] <PATTERN> [FILE|DIR|-]...
  -E, --regex           pattern is a regex (default: literal text)
  -F, --fixed-strings   pattern is literal text
  -i, --ignore-case     case-insensitive (Unicode)
  -w, --word-regexp     whole-word match
  -v, --invert-match    print lines that do NOT match
  -n, --line-number     print line numbers
  -c, --count           only the number of matching lines
  -l, --files-with-matches  only names of matching files
  -H / --no-filename    force / suppress the file name prefix
  -A N / -B N / -C N    N lines of context after / before / both
  -m N, --max-count N   stop after N lines per file
  -r, --recursive       search directories
No FILE (or '-') = read stdin. Exit: 0 match, 1 none, 2 error.";

/// Parse `grep` arguments (everything after the subcommand).
pub fn parse_grep_args(args: &[String]) -> Result<GrepOpts, String> {
    let mut o = GrepOpts::default();
    let mut pattern: Option<String> = None;
    let mut i = 0usize;
    let mut only_positional = false;
    let num = |v: Option<&String>, flag: &str| -> Result<u64, String> {
        v.and_then(|s| s.parse::<u64>().ok()).ok_or_else(|| format!("{} perlu angka", flag))
    };
    while i < args.len() {
        let a = &args[i];
        if only_positional || a == "-" || !a.starts_with('-') || a.len() == 1 {
            if pattern.is_none() {
                pattern = Some(a.clone());
            } else {
                o.paths.push(a.clone());
            }
            i += 1;
            continue;
        }
        match a.as_str() {
            "--" => only_positional = true,
            "--regex" => o.regex = true,
            "--fixed-strings" => o.regex = false,
            "--ignore-case" => o.ignore_case = true,
            "--word-regexp" => o.word = true,
            "--invert-match" => o.invert = true,
            "--line-number" => o.line_numbers = true,
            "--count" => o.count = true,
            "--files-with-matches" => o.files_with_matches = true,
            "--with-filename" => o.with_filename = Some(true),
            "--no-filename" => o.with_filename = Some(false),
            "--recursive" => o.recursive = true,
            "--max-count" => {
                o.max_count = Some(num(args.get(i + 1), "--max-count")?);
                i += 1;
            }
            "-e" | "--regexp" => {
                // Pattern given explicitly (may start with '-').
                pattern = Some(args.get(i + 1).cloned().ok_or("-e perlu pola")?);
                i += 1;
            }
            _ if a.starts_with("--") => return Err(format!("Opsi tak dikenal: {}", a)),
            _ => {
                // Short flags, bundled (-ni) or with a value (-A3 / -A 3).
                let chars: Vec<char> = a[1..].chars().collect();
                let mut k = 0usize;
                while k < chars.len() {
                    let c = chars[k];
                    match c {
                        'E' => o.regex = true,
                        'F' => o.regex = false,
                        'i' => o.ignore_case = true,
                        'w' => o.word = true,
                        'v' => o.invert = true,
                        'n' => o.line_numbers = true,
                        'c' => o.count = true,
                        'l' => o.files_with_matches = true,
                        'H' => o.with_filename = Some(true),
                        'r' | 'R' => o.recursive = true,
                        'A' | 'B' | 'C' | 'm' => {
                            let rest: String = chars[k + 1..].iter().collect();
                            let v = if !rest.is_empty() {
                                rest.parse::<u64>().map_err(|_| format!("-{} perlu angka", c))?
                            } else {
                                i += 1;
                                num(args.get(i), &format!("-{}", c))?
                            };
                            match c {
                                'A' => o.after = v as usize,
                                'B' => o.before = v as usize,
                                'C' => {
                                    o.after = v as usize;
                                    o.before = v as usize;
                                }
                                _ => o.max_count = Some(v),
                            }
                            k = chars.len();
                            continue;
                        }
                        _ => return Err(format!("Opsi tak dikenal: -{}", c)),
                    }
                    k += 1;
                }
            }
        }
        i += 1;
    }
    o.pattern = pattern.ok_or("Pola belum diberikan")?;
    Ok(o)
}

/// One input to search.
enum Input {
    Stdin,
    File(PathBuf),
}

fn collect_inputs(o: &GrepOpts, err: &mut dyn Write, is_id: bool, had_error: &mut bool) -> Vec<Input> {
    let mut out = Vec::new();
    if o.paths.is_empty() {
        out.push(if o.recursive { Input::File(PathBuf::from(".")) } else { Input::Stdin });
    } else {
        for p in &o.paths {
            out.push(if p == "-" { Input::Stdin } else { Input::File(PathBuf::from(p)) });
        }
    }
    // Expand directories (only with -r; otherwise an error like grep).
    let mut expanded = Vec::new();
    for inp in out {
        match inp {
            Input::File(p) if p.is_dir() => {
                if o.recursive {
                    walk_dir(&p, &mut expanded);
                } else {
                    let _ = writeln!(
                        err,
                        "{}",
                        if is_id {
                            format!("asislog: '{}' adalah folder (pakai -r)", p.display())
                        } else {
                            format!("asislog: '{}' is a directory (use -r)", p.display())
                        }
                    );
                    *had_error = true;
                }
            }
            other => expanded.push(other),
        }
    }
    expanded
}

/// Recursive walk, skipping hidden entries (.git etc.), sorted for
/// deterministic output.
fn walk_dir(dir: &Path, out: &mut Vec<Input>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        let hidden = p.file_name().map(|n| n.to_string_lossy().starts_with('.')).unwrap_or(false);
        if hidden {
            continue;
        }
        if p.is_dir() {
            walk_dir(&p, out);
        } else if p.is_file() {
            out.push(Input::File(p));
        }
    }
}

/// Run `grep`. Returns the process exit code (0 match, 1 none, 2 error).
pub fn run_grep(o: &GrepOpts, out: &mut dyn Write, err: &mut dyn Write, stdin: &mut dyn Read, is_id: bool) -> i32 {
    let re = match crate::engine::search::build_line_regex(&o.pattern, o.regex, o.ignore_case, o.word) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(err, "{}: {}", if is_id { "Pola tidak valid" } else { "Invalid pattern" }, e);
            return 2;
        }
    };
    let mut had_error = false;
    let inputs = collect_inputs(o, err, is_id, &mut had_error);
    let multi = o.paths.len() > 1 || o.recursive;
    let show_name = o.with_filename.unwrap_or(multi);
    let mut any = false;
    for inp in &inputs {
        let (name, holder): (String, Data) = match inp {
            Input::Stdin => {
                let mut v = Vec::new();
                if stdin.read_to_end(&mut v).is_err() {
                    had_error = true;
                    continue;
                }
                ("(stdin)".to_string(), Data::Owned(v))
            }
            Input::File(p) => {
                let md = match std::fs::metadata(p) {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = writeln!(
                            err,
                            "{}",
                            if is_id {
                                format!("Gagal membuka file '{}': {}", p.display(), e)
                            } else {
                                format!("Failed to open file '{}': {}", p.display(), e)
                            }
                        );
                        had_error = true;
                        continue;
                    }
                };
                if md.len() == 0 {
                    (p.display().to_string(), Data::Owned(Vec::new()))
                } else {
                    match crate::engine::mmap::open_mmap(p) {
                        Ok(m) => (p.display().to_string(), Data::Mapped(m)),
                        Err(e) => {
                            let _ = writeln!(err, "{}: {}", p.display(), e);
                            had_error = true;
                            continue;
                        }
                    }
                }
            }
        };
        let raw: &[u8] = holder.bytes();
        let head = &raw[..raw.len().min(8 * 1024)];
        if !raw.is_empty() && crate::engine::decode::is_binary_sample(head) {
            if !multi {
                let nul = crate::engine::decode::count_nul_head(head);
                let _ = writeln!(
                    err,
                    "{}",
                    if is_id {
                        format!("File biner terdeteksi ('{}'): {} NUL di 8 KB pertama. Pencarian baris tak valid — gunakan Hex Peek di GUI.", name, nul)
                    } else {
                        format!("Binary file detected ('{}'): {} NULs in first 8 KB. Line search invalid — use Hex Peek in the GUI.", name, nul)
                    }
                );
                had_error = true;
            }
            continue; // recursive / multi: binaries are skipped silently
        }
        let (enc, bom) = crate::engine::decode::detect_encoding(&raw[..raw.len().min(64 * 1024)]);
        // UTF-16: transcode once to UTF-8 so the byte regex applies.
        let utf8_holder;
        let (data, bom) = if enc.is_wide() {
            utf8_holder = crate::engine::decode::decode_bytes(&raw[bom.min(raw.len())..], enc).into_bytes();
            (&utf8_holder[..], 0usize)
        } else {
            (raw, bom)
        };
        let want_lines = !o.count && !o.files_with_matches;
        let (n, mut lines) = crate::engine::search::grep_lines(data, bom, &re, o.invert, !want_lines);
        let n = match o.max_count {
            Some(m) => {
                lines.truncate(m as usize);
                n.min(m)
            }
            None => n,
        };
        if n > 0 {
            any = true;
        }
        let prefix = |ln: Option<u64>, sep: char| -> String {
            let mut s = String::new();
            if show_name {
                s.push_str(&name);
                s.push(sep);
            }
            if let Some(l) = ln {
                s.push_str(&l.to_string());
                s.push(sep);
            }
            s
        };
        let res = if o.files_with_matches {
            if n > 0 {
                writeln!(out, "{}", name)
            } else {
                Ok(())
            }
        } else if o.count {
            if show_name {
                writeln!(out, "{}:{}", name, n)
            } else {
                writeln!(out, "{}", n)
            }
        } else {
            print_lines(out, data, bom, enc_for_display(enc), &lines, o, &prefix)
        };
        if res.is_err() {
            return if any { 0 } else { 1 }; // broken pipe: stop quietly
        }
    }
    let _ = out.flush();
    if had_error {
        2
    } else if any {
        0
    } else {
        1
    }
}

/// Wide files were transcoded to UTF-8 before matching.
fn enc_for_display(enc: crate::engine::decode::Encoding) -> crate::engine::decode::Encoding {
    if enc.is_wide() {
        crate::engine::decode::Encoding::Utf8
    } else {
        enc
    }
}

enum Data {
    Owned(Vec<u8>),
    Mapped(memmap2::Mmap),
}

impl Data {
    fn bytes(&self) -> &[u8] {
        match self {
            Data::Owned(v) => v,
            Data::Mapped(m) => m,
        }
    }
}

/// Print selected lines with optional -A/-B context ("--" between groups;
/// ':' after the prefix of selected lines, '-' for context, like grep).
fn print_lines(
    out: &mut dyn Write,
    data: &[u8],
    bom: usize,
    enc: crate::engine::decode::Encoding,
    lines: &[(u64, usize, usize)],
    o: &GrepOpts,
    prefix: &dyn Fn(Option<u64>, char) -> String,
) -> std::io::Result<()> {
    let text = |s: usize, e: usize| crate::engine::decode::decode_bytes(&data[s..e], enc);
    let strip_cr = |s: usize, e: usize| if e > s && data[e - 1] == b'\r' { e - 1 } else { e };
    let ln_of = |l: u64| if o.line_numbers { Some(l) } else { None };
    if o.before == 0 && o.after == 0 {
        for &(l, s, e) in lines {
            writeln!(out, "{}{}", prefix(ln_of(l), ':'), text(s, e))?;
        }
        return Ok(());
    }
    let start = bom.min(data.len());
    let mut last_printed: u64 = 0;
    for (idx, &(l, s, e)) in lines.iter().enumerate() {
        // Before-context: walk back up to `before` lines from s.
        let mut ctx: Vec<(u64, usize, usize)> = Vec::new();
        let mut ls = s;
        let mut ln = l;
        for _ in 0..o.before {
            if ls <= start || ln <= last_printed + 1 {
                break;
            }
            let prev_end = ls - 1; // the '\n' ending the previous line
            let prev_start = memchr::memrchr(b'\n', &data[start..prev_end]).map(|r| start + r + 1).unwrap_or(start);
            ln -= 1;
            ctx.push((ln, prev_start, strip_cr(prev_start, prev_end)));
            ls = prev_start;
        }
        ctx.reverse();
        let first = ctx.first().map(|c| c.0).unwrap_or(l);
        if last_printed > 0 && first > last_printed + 1 {
            writeln!(out, "--")?;
        }
        for (cl, cs, ce) in ctx {
            writeln!(out, "{}{}", prefix(ln_of(cl), '-'), text(cs, ce))?;
        }
        writeln!(out, "{}{}", prefix(ln_of(l), ':'), text(s, e))?;
        last_printed = l;
        // After-context, stopping before the next selected line.
        let next_sel = lines.get(idx + 1).map(|n| n.0).unwrap_or(u64::MAX);
        let mut pos = memchr::memchr(b'\n', &data[e..]).map(|r| e + r + 1).unwrap_or(data.len());
        let mut cl = l;
        for _ in 0..o.after {
            if pos >= data.len() || cl + 1 >= next_sel {
                break;
            }
            let le = memchr::memchr(b'\n', &data[pos..]).map(|r| pos + r).unwrap_or(data.len());
            cl += 1;
            writeln!(out, "{}{}", prefix(ln_of(cl), '-'), text(pos, strip_cr(pos, le)))?;
            last_printed = cl;
            pos = le + 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    fn run(a: &[&str], stdin: &str) -> (i32, String, String) {
        let o = parse_grep_args(&args(a)).unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_grep(&o, &mut out, &mut err, &mut stdin.as_bytes(), false);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn parse_flags_bundles_and_values() {
        let o = parse_grep_args(&args(&["-niE", "-C2", "-m", "5", "err.*", "a.log", "b.log"])).unwrap();
        assert!(o.line_numbers && o.ignore_case && o.regex);
        assert_eq!((o.before, o.after, o.max_count), (2, 2, Some(5)));
        assert_eq!(o.pattern, "err.*");
        assert_eq!(o.paths, vec!["a.log", "b.log"]);
        let o = parse_grep_args(&args(&["-e", "-dash", "--", "-file"])).unwrap();
        assert_eq!(o.pattern, "-dash");
        assert_eq!(o.paths, vec!["-file"]);
        assert!(parse_grep_args(&args(&["-Z", "x"])).is_err());
        assert!(parse_grep_args(&args(&["-n"])).is_err());
    }

    #[test]
    fn stdin_literal_regex_invert_count() {
        let input = "a ERROR one\nb info\nc error two\r\nd WARN\n";
        assert_eq!(run(&["ERROR"], input), (0, "a ERROR one\n".into(), String::new()));
        assert_eq!(run(&["-in", "error"], input).1, "1:a ERROR one\n3:c error two\n");
        assert_eq!(run(&["-c", "-v", "-i", "error"], input).1, "2\n");
        assert_eq!(run(&["-E", "^[bd] "], input).1, "b info\nd WARN\n");
        assert_eq!(run(&["a.b"], "axb\na.b\n").1, "a.b\n", "literal by default");
        assert_eq!(run(&["NOPE"], input).0, 1);
        assert_eq!(run(&["-E", "("], input).0, 2);
    }

    #[test]
    fn context_and_multi_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.log");
        let b = dir.path().join("b.log");
        std::fs::write(&a, "1\n2\nHIT\n4\n5\n6\n7\nHIT\n9\n").unwrap();
        std::fs::write(&b, "x\ny\n").unwrap();
        let (code, out, _) = run(&["-n", "-C1", "HIT", a.to_str().unwrap()], "");
        assert_eq!(code, 0);
        assert_eq!(out, "2-2\n3:HIT\n4-4\n--\n7-7\n8:HIT\n9-9\n");
        let (_, out, _) = run(&["-c", "HIT", a.to_str().unwrap(), b.to_str().unwrap()], "");
        assert_eq!(out, format!("{}:2\n{}:0\n", a.display(), b.display()));
        let (_, out, _) = run(&["-rl", "y", dir.path().to_str().unwrap()], "");
        assert_eq!(out, format!("{}\n", b.display()));
        let (code, _, err) = run(&["x", dir.path().join("nope.log").to_str().unwrap()], "");
        assert_eq!(code, 2);
        assert!(!err.is_empty());
    }
}
