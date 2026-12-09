# Changelog

All notable changes to AsisLog are documented here, newest first.
Dates are YYYY-MM-DD. Performance claims always reference measured
numbers in BENCHMARK.md.

## [Unreleased] — 2026-10-15

Performance + responsiveness pass (P0) and a more capable SQL panel.

### Follow-up 12: big blocks (no more 16 MB wall), scrolling while searching

Verified in the real window: 600k-line / 70 MB block copied to the
Windows clipboard in < 1 s; 342 MB block -> clear message, Ctrl+S saves
it (byte-identical to the source); wheel scrolls with the full-screen
search HUD open and focused.

Fixed

- "Pilihan melebihi 16 MB": the clipboard cap is now 256 MB and copying
  reads each contiguous range as ONE byte span + one decode (per-line
  lookups re-scanned from the nearest checkpoint, so big blocks were
  slow). The 5-million-line guards are gone. Over the cap the status
  says the size and points to Ctrl+S.
- Layar Penuh + Ctrl+F froze the mouse wheel: the search HUD counted as
  a modal dialog, and the wheel was also blocked whenever a text field
  had focus. The HUD is non-modal now (wheel, arrows, F3 keep working;
  typing stays in its field) and the wheel ignores keyboard focus. The
  HUD moved left so it no longer covers the scrollbar.

Added

- "Simpan seleksi ke file…" (Ctrl+S, Salin menu, right-click menu): no
  size cap. Small selections are written exactly as Ctrl+C copies them;
  big ones stream the original bytes of the selected (visible) lines.

### Follow-up 11: copying a block during a search (verified in the real window)

Verified end-to-end on the real Windows window (injected mouse/keyboard,
clipboard read back): click / Shift+click / Shift+arrows / Ctrl+C, with
and without a search, "Hanya cocok", Layar Penuh + HUD, user config.

Fixed

- Block over search results in "Hanya cocok" (or with a filter / marks
  view) copied every HIDDEN line between the visible rows; on a big log
  that exceeded the 16 MB cap, so Ctrl+C failed while searching. The
  block now copies (and counts) exactly the visible rows.
- The current search hit inside a block kept its hit color, so the block
  looked broken and that line looked unselected; the block color wins.
- Ctrl+F in Layar Penuh opened the HUD without focusing its field (a new
  egui Window's first frame is a hidden sizing pass): typing went
  nowhere. Focus is retried for a few frames.
- First run (no config) started at 70% zoom: `Config::default()` has
  zeros; missing config now uses the serde defaults (zoom 100%, follow
  250 ms, log font 14 pt).
- A config/session/workspace file with a UTF-8 BOM (Notepad, PowerShell
  `Out-File`) was rejected and every setting reset; the BOM is skipped.

Added

- Right-click on a log row: Salin seleksi (N baris), Salin baris ini,
  Pilih semua, Batalkan seleksi. Right-click outside the block moves the
  selection there.
- "Salin" menu: first item "Salin seleksi (N baris) — Ctrl+C". The SQL /
  transaction block menu is renamed "Salin blok" -> "Blok SQL" (it never
  copied the line selection, which the old name suggested).
- Copy status reports the line count ("4 baris disalin ke papan klip.").

### Follow-up 10: Ctrl+C after Shift blocking, one-click size reset

Fixed

- Block made with Shift+panah / Shift+klik could not be copied: egui-winit
  emits `Event::Copy` only when Ctrl is the SOLE modifier, so with Shift
  still held it sends Key::C + Ctrl+Shift, which the fallback rejected.
  Ctrl+C now copies with Shift held. Copy and Shift-selection keys are
  gated only on a focused TEXT field (any focused widget, e.g. the font
  size box, or the full-screen search HUD used to swallow them). Ctrl+C
  with no block copies the current line. Regression test fails on the
  old code.

Added

- Back to default size in one click: a status-bar button "Teks N% (x pt)
  · Reset 100%" appears whenever log font or UI zoom differs from the
  defaults; Ctrl+0, the menu button "Bawaan (100%)" and the palette reset
  BOTH log font (14 pt) and zoom (100%). The Ctrl+wheel status message
  mentions Ctrl+0.

### Follow-up 9: selection keys, search indicator, results panel, log font

Fixed

- Shift+click did nothing on the empty part of a row (right of a short
  line): only the text label sensed clicks. The whole row now senses
  click/drag behind the gutter/text widgets. Shift+click on the line
  number extends the block too. With no selection yet, Shift+click blocks
  from the current line (last click / search hit / goto) instead of
  selecting only the clicked line; a word selection is promoted to its
  line. Regression tests (fail on the old code).
- Shift+Up/Down (1 line) and Shift+PgUp/PgDn (1 screen) now grow/shrink a
  line block from the current line and keep the caret on screen; Ctrl+C
  copies it. Plain arrows still scroll.
- Layar Penuh (F11) showed no sign of a running search (the HUD showed a
  bare "…"). Now: spinner + "Mencari… N hasil" + progress bar in the HUD,
  a clickable "Mencari… x% · N hasil" chip in the slim toolbar (opens the
  HUD), and a 3 px progress line on top of the log in every layout
  (indeterminate for filters / unknown totals).

Added

- Results panel: "Sembunyikan" button / Ctrl+J / Tampilan menu hide it
  completely (the status bar "Cari: N hasil · tampilkan" link brings it
  back); minimizing to the header is now sticky (new searches no longer
  pop it open) and saved in config. Chevron directions fixed for a bottom
  panel (up = open, down = minimize).
- Log font size separate from UI zoom: Ctrl+mouse wheel over the log
  (1 pt per notch, touchpads accumulated), Tampilan > Ukuran font log
  (−/+/value/Reset) and Command Palette. 8–32 pt, saved in config
  (`log_font`, default 14).

### Follow-up 8: drag stutter, compact results, Rust 2024

Fixed

- Thumb drag stuttered with word wrap OFF (smooth with wrap on): the
  horizontal lane appeared/disappeared as long lines scrolled in and out
  (Follow-up 5 auto-hide), so the list height changed by 14 px, visible
  rows flipped 28<->29 and the thumb resized mid-drag; a long line at the
  bottom edge could toggle it every frame. The lane now latches on once a
  line overflows in that tab. Regression test fails on the old code.
- Results panel covered too much of the screen: fixed 180 px default
  (320 in Bagi) with a 460 px cap and two rows of buttons. Now one action
  row, ~3 result rows by default (<= 20% of the window), capped at 40%
  (55% in Bagi), still resizable. Regression test.

Changed

- Rust edition 2021 -> 2024 (`cargo fix --edition`): `gen` is a keyword
  now (field renamed `generation`), let-chains replace nested `if`s,
  env mutation in tests is `unsafe` (documented SAFETY). The 6 tail-
  expression drop-order changes were reviewed (regex builders, mmap
  results, layout responses: no locks or side effects).
- GitHub Actions: checkout v7, upload-artifact v7, download-artifact v8,
  action-gh-release v3 (Node 24 runtime).

### Follow-up 7: platform migration — every dependency current & maintained

Changed

- egui / eframe 0.32 -> 0.38. The app now implements `App::logic` +
  `App::ui` (was `App::update`): panels are laid out inside the root `Ui`,
  and background work (worker channels, follow/tail, search debounce,
  session flush, downloads, IPC) runs in `logic`, which eframe keeps
  calling while the window is minimized or fully covered — `ui` is then
  skipped. Input (shortcuts, drag & drop) stays in `ui`, since a hidden
  window only sees the last shown frame's input. Regression test included.
- Renderer stays glow (OpenGL), as in the 0.32 builds; eframe 0.38's
  default wgpu is not compiled in (smaller binary, safer on old office
  GPUs / RDP).
- Other majors: rfd 0.18, notify 9, fancy-regex 0.21, base64 0.23,
  roaring 0.12 (+ every semver-compatible update).
- Dormant crates replaced: winres -> winresource (maintained fork; EXE
  icon + version info), lzma-rs -> lzma-rust2 (maintained; the same XZ
  codec zip 9 and sevenz-rust2 already use).
- Mouse wheel reads the raw wheel events itself (`ui::raw_wheel`): egui
  0.38 removed `raw_scroll_delta`, and its smoothed delta would scroll
  twice / keep drifting.

Security

- RustSec: 0 vulnerabilities and 0 unmaintained warnings.
  - ttf-parser (unmaintained) only came in through winit's Adwaita
    client-side decorations for Wayland; that winit feature is off (GNOME
    on Wayland uses winit's plain fallback title bar).
  - Screen-reader support (AccessKit) is enabled on Windows and macOS.
    Not on Linux: accesskit_unix 0.24 (latest) still uses zbus 5's split
    crates zvariant / zbus_names (unmaintained, merged into zbus 6). No
    binary compiles them (`cargo tree -i zvariant --target <t>` is empty
    for all three targets); they stay in the target-independent
    Cargo.lock only, documented and ignored in `.cargo/audit.toml`.

### Follow-up 6: dependency security

Security

- RustSec audit: 14 vulnerabilities -> 0. `cargo update` (semver-compatible)
  picked up the fixed rustls / rustls-webpki / webpki-roots / url / rustix.
  `zip` 2.6 -> 9 (RUSTSEC-2026-0367/0368/0369/0429/0545/0548); entry
  names are now decoded fallibly. `sevenz-rust` (unmaintained, RUSTSEC-
  2026-0245 with no fix) replaced by the maintained fork `sevenz-rust2`
  (decoder only in release builds; AES and the encoder are off).
- Remaining audit output is 5 "unmaintained" notices, all transitive
  through egui 0.32 (ttf-parser via ab_glyph; zbus/zvariant via the Linux
  accessibility bridge; paste). Clearing them needs the egui/eframe
  0.32 -> 0.38 migration.
- Linux/macOS clippy fixed (`cli` flag is only read on Windows).

### Follow-up 5: UI/UX pass — scrollbar, leaner chrome, density strip

Fixed

- Right scrollbar could only LEAP: any click on it mapped straight to a
  proportional position (on a 337 M-line file one pixel ≈ 1 M lines).
  It is now a standard desktop scrollbar: ▲/▼ arrows step one line (hold
  = auto-repeat), a click on the track pages toward the pointer (hold =
  repeat until the thumb reaches it), the thumb drags relative to where
  it was grabbed (pressing it never jumps), Shift+drag = fine mode
  (1 px = 1 line), Shift+click = jump there, right click = scroll menu
  (here / top / bottom / page up / page down). Headless + unit tests.
- Strip map was solid red on big files: it stored one "has ERROR" bit per
  1/512 of the file. It now counts every ERROR/WARN at its byte position
  and paints density relative to the file's typical level, so hotspots
  stand out and evenly spread errors show as a faint tint. ERROR (red),
  WARN (amber, right edge) and ERROR/minute (violet, left edge) no longer
  share one colour.
- Filter placeholder "ERROR -DEBUG (Enter=Terapkan)" looked like an active
  filter and Enter did not actually apply it. Placeholder is now a dim
  italic "contoh: …" and Enter applies.

Changed

- Chrome is two rows shorter: tabs share the menu row; the Filter moved
  into the context row (search row first, it is the main action). The
  empty "Hasil (0)" panel is hidden until there is a query or results.
- One position indicator: "Baris a–b / total · %" (visible range) in the
  log footer; the status bar no longer repeats it, and the left label
  says "Dipilih: baris N" (cursor) so the two numbers are not confused.
- Active tab no longer shows a "* " prefix (means "unsaved" everywhere).
- "Sorot / Saring" view toggle renamed "Semua baris / Hanya cocok" (it
  clashed with the Filter row, "saring" = filter); duplicate "Alat" menu
  and the "Konteks:/Navigasi:" captions removed from the context row.
- Horizontal scroll lane only appears when a line is wider than the view.
- Search progress shows throughput and ETA; disabled "Jadikan filter"
  explains why; hit navigation uses the 24 px icon buttons.
- Command palette: go to start/end, all lines / matches only, focus
  Filter, line scope, time range.
- `AsisLogApp`: highlight form, bookmark rename dialog, scratchpad, Top-N
  and update-check state grouped into sub-structs (20 fields fewer).
- Release: the main Windows/Linux download is no longer UPX-packed (UPX
  is a classic antivirus heuristic trigger); a `-upx` copy is still
  published as an optional small download.

### Follow-up 4: zstd archives

Added

- Zstandard archives open like the other compressed formats: `.zst` /
  `.zstd` (single file) and `.tar.zst` / `.tar.zstd` / `.tzst` (largest
  text entry picked), plus magic-byte detection (`28 B5 2F FD`) for
  extensionless or misnamed files. Pure-Rust decoder (`ruzstd`), so the
  build stays a single portable binary with no C compiler. Streams
  concatenated frames and skips skippable frames like `zstd -d`, verifies
  content checksums, and keeps memory bounded by the frame window
  (128 MB cap, same as `zstd` without `--long`). `.tar.zst` streams
  straight into the tar flow (no intermediate temp file).

### Follow-up 3: Ctrl+C and block rendering

Fixed

- Ctrl+C did nothing in the real window: egui-winit converts Ctrl+C /
  Ctrl+Insert / Ctrl+X into `Event::Copy` / `Event::Cut` and never reports
  `Key::C` as pressed, while the viewport only listened for the key. Copy
  now reacts to the events (key path kept). Whole-line copies no longer
  end with a stray newline.
- Multi-line blocks rendered "gappy": selected middle lines used a faint
  background over part of the row, with item spacing between rows. Rows
  now touch, and blocked lines paint the same strong color as partial
  selections across the full row width — one continuous block.
- Headless copy matrix through the real event path: click one line, drag
  inside a line, drag across lines, Ctrl+A — each asserts the exact text
  on the clipboard (`OutputCommand::CopyText`). Fails on the old code.

### Follow-up 2: block copy, full merge timeline, log formats, code layout

Fixed

- Block selection could only cover ONE line: egui keeps routing a drag to
  the row where the press began and other rows never report "hovered"
  mid-drag. Selection is now resolved each frame against the row under
  the pointer (editor-style): partial first/last line, full middle lines,
  auto-scroll when dragging past the top/bottom edge, Ctrl+C copies the
  exact multi-line block (e.g. a SQL INSERT wrapped over several lines).
  Headless regression test.

Added

- Full k-way merge timeline (Analyze → Gabung): EVERY line of every open
  tab (no 200k cap), millisecond ordering, unstamped lines (stack traces,
  wrapped SQL) stay attached to their record. Stored as runs (~32 B each),
  so the merged view is navigable: virtual list, position slider, wheel,
  "go to time", click a row to jump to its tab. Streaming export (one
  sequential pass per file). 2 × 5 M lines merge in ~1.6 s.
- Log format library: log4j/logback, Tomcat catalina.out, Apache/Nginx
  access, Nginx error, syslog RFC 3164/5424, logfmt (+ JSON, SQL-dump,
  generic). Auto-detected per file; used by SQL (named columns such as
  thread, logger, status, host), the merge timeline and timestamp jump.
- Reference time zone (Analyze → Parser, persisted): explicit-offset
  stamps (`Z`, `+07:00`, Apache `+0700`) convert into it; naive stamps are
  taken as already in it — aligns logs from servers in different zones.
- Column views: "Kolom format" toggle in the log view (aligned, colored
  columns of the detected format; stack traces stay plain text) and
  "Tabel kolom seluruh file" (sortable/filterable grid of the whole file
  through the parallel SQL engine; click a row to jump).

Changed

- Code layout: `app/jobs_search.rs` (2.4k lines) split into
  `jobs_search/{mod,literal,fancy,boolean,tests}.rs`; `app/tab.rs`
  (2.6k lines) into `tab/{mod,jobs,follow,selection,quickfind,tests}.rs`.
- Translations are data, not code: the 1,000-line `match` in `i18n.rs`
  moved to `src/locale/en.tsv` (embedded; `source<TAB>english`), loaded
  into a map. External locale files may now be TSV as well as JSON.

### Follow-up (same day): stability, platform, UX, CLI

Fixed

- Text selection "moved with the scroll" (the block stayed on the same
  screen rows while the log scrolled): egui's built-in label selection
  (keyed by screen position) is now off in the log view; AsisLog's own
  selection is by line number. Headless regression test included.
- UTF-16 reader carried one byte too many on every chunk without a
  newline, mis-pairing all following units (filters on large UTF-16
  files broke after the first 64 KiB line).
- Histogram panel overlapped the log (laid out after the central panel)
  and bar clicks jumped proportionally; now exact first line of the
  bucket + time label in the tooltip.
- Word wrap: paging used the first row's height; now pages by the rows
  that were fully visible (no skipped lines) and the base pitch is the
  smallest row.

Changed

- Follow mode reads through a paged positional-read backing (64 KiB page
  cache) instead of a long-lived mmap: on Windows the writer can truncate /
  copytruncate the log while AsisLog follows it; on Linux/macOS a shrink can
  no longer SIGBUS. Bulk operations map transiently. Toggling follow off
  returns to the mapping.
- One hit per matching LINE everywhere (GUI workers, fancy regex, wide
  paths, CLI); totals count lines (klogg/grep semantics). Inline highlight
  still shows every occurrence.
- Goto timestamp and time-range filter run in the background: byte
  bisection on monotonic logs (milliseconds on any size), parallel scan
  otherwise; the 2 M-line time-range cap is gone (roaring range).
- Top-N is EXACT over the whole file (parallel, background, cancellable)
  instead of a ~50k-line sample on the UI thread. Timeline merge and
  multi-file search run in the background too.
- Split mode ("Bagi") lower pane is a real filtered log view: gutter,
  level/syntax colors, inline matches, two-way sync with the main view.
- CI: new `ci.yml` on every push/PR — clippy `-D warnings` (codebase is
  clippy-clean), tests on Windows/Linux/macOS, release build + CLI smoke
  test, RustSec audit (informational). Release workflow adds a macOS
  (Apple Silicon) build and hard clippy gate.

Added

- `asislog grep` is ripgrep-style: `-E` regex (literal stays default),
  `-i`, `-w`, `-v`, `-n`, `-c`, `-l`, `-H/--no-filename`, `-A/-B/-C`
  context, `-m`, `-r` directories, multiple files, stdin (`-` or a pipe),
  bundled flags (`-niE`), `-e`/`--`. Parallel per file.
- `... | asislog -` opens piped text in the GUI.

Changed

- Search streams for real: workers pull chunks in file order and an
  ordered emitter sends hits as soon as the top of the file is done; the
  serial full-file newline pre-count before the first hit is gone (each
  chunk counts its own lines). Stored hits share one global cap.
- GUI indexer is parallel (mmap + rayon, `index::build_streaming`) and
  sends only NEW checkpoints per update instead of cloning the whole list
  every 50 ms. Sidecar hits / small files no longer re-index at all.
  Indexing 522 MB / 5 M lines (warm cache): 52 ms.
- memchr everywhere on the line hot paths (line lookup, line end, snap,
  follow `index_tail`); UTF-16 follow appends index the tail only (was a
  full rebuild per append on the UI thread). Display lines scan at most
  16 KiB + memoized length for giant lines (was a full-line scan per frame).
- A growing file no longer restarts the indexer from byte 0 on every
  append; the tail is indexed when the background result lands.
- Release profile `opt-level = 3` (was "z").
- Index sidecars live in the per-user cache dir (`%LOCALAPPDATA%\AsisLog\idx`
  / `~/.cache/asislog/idx`), written atomically, keyed per newline width
  (UTF-16 vs narrow). Legacy `*.asisidx` next to logs are still read.
- Config is written atomically; an unreadable config is kept as
  `config.json.corrupt` instead of being silently overwritten.

Added

- Inline match highlight of the active search (and the QuickFind text)
  in the log view; matchers compile once per query.
- QuickFind searches raw bytes (SIMD, Unicode case-insensitive) over the
  whole file — no 500k-line cap, no per-line decode.
- Shrink guard: a file truncated under the mapping is remapped within
  100 ms (all tabs), before the view touches pages past the new EOF.
- SQL panel: whole-file parallel scan in the background with progress
  bar, MB/s and cancel (was 2 M lines on the UI thread); `COUNT(DISTINCT)`,
  `SUM/AVG/MIN/MAX`, `AS` aliases, `HAVING`, multi-key typed `ORDER BY`,
  `LIKE`, `IN`, `REGEXP`, `IS [NOT] EMPTY`, `BETWEEN`, `-- comments`,
  time buckets `date/hour/minute`, `len`; syntax-colored editor,
  Ctrl+Enter, example queries, field chips, cheat sheet; result table
  with click-to-sort, filter, paging, level colors, numeric alignment,
  click line to jump, copy cell/row/table (TSV); painted bar chart.

Fixed

- Non-modal panels (QuickFind, histogram, Top-N, Hex Peek) no longer
  block wheel/arrow scrolling and F3.
- Case-insensitive literal highlight rules no longer compile a regex per
  row per frame.
- Regex search ignored a raised max-hits setting (hard 200k cap).
- SQL lexer garbled non-ASCII literals (`'café'`); SQL-dump column parse
  could panic on multi-byte text in the first 19 bytes.
- Multi-member gzip (`bgzip`, concatenated `.gz`) was silently truncated.
- Changing encoding left the index provisional (no re-index).

## [0.5.0] — 2026-09-30

Notepad++-style syntax coloring: content-language detection with a
manual override, like the encoding combo (Auto / Off / fixed pick).

Added

- Syntax coloring (Sintaks combo in the toolbar, next to Encoding).
  Auto mode detects the content language from a decoded head sample
  (bounded at 256 KiB, cached per file size + encoding — no rescan per
  frame); Off renders plain text; a fixed language can be forced from:
  JSON, XML, HTML, SQL, CSV, INI, YAML, Java.
- Per-line tokenizer (`engine/langdet.rs`, UI-free): keywords, strings,
  numbers, comments, markup tags/attributes, JSON/YAML/INI keys, and
  structural punctuation. Only VISIBLE lines are tokenized, so the
  per-frame cost tracks the viewport, never the file size.
- Theme-aware token palette (9 themes): separate dark/light hues tuned
  against the existing level colors; timestamp prefix keeps its color;
  user highlight rules still win over syntax spans; stack-trace lines
  stay dim regardless of language.
- Syntax mode persists per tab in the session (`"syntax"` key in
  session.json); legacy sessions without the key default to Auto.
- New i18n strings (ID/EN) for the combo label and options.

Notes

- Detection is whole-file-signature based (like Notepad++ language
  selection): a mixed log (timestamp prefix + SQL payload) colors as
  SQL; a plain timestamped log resolves to Plain (no tokens).
- Tokenization is line-oriented: multi-line constructs (block comments,
  heredocs) are not tracked across lines. Display cap (16 KB/line)
  applies before tokenizing, same as before.
- 7 new unit tests: detection signatures, tokenizer spans (disjoint,
  ordered, char-boundary safe incl. CJK/accented text), LangSel key
  roundtrip, key-length helpers. Suite: 259 tests green.

## [0.4.0] — 2026-09-16

Performance indexing, honest binary handling, exact search totals, and
scroll/window fixes. Verified against a 12 GB / 338M-line production log.

Fixed

- Startup window now reliably opens maximized on Windows. Previous
  releases could start at a small default size until minimized and
  restored; the conflicting default size was removed and the maximize
  request is re-asserted during the first frames (manual un-maximize
  is still respected).
- Scrolling no longer freezes when follow (LIVE) mode is pinned at the
  bottom. Previously every scroll input near the end of the file snapped
  back, making wheel, scrollbar, and keyboard appear dead. The bottom pin
  now engages only while new rows arrive; any manual scroll releases it.
- Follow tail line counts are now exact for every append shape (clean
  appends previously undercounted by one; fresh partial tails
  overcounted, proven by a full-scan oracle test).
- Mouse wheel no longer double-applies from smoothed echo events.

Added

- Binary file detection. Files with dense NUL bytes (for example
  database blobs misnamed as .log) are refused honestly by the count
  and grep commands with a clear message, and open in the GUI with a
  warning that points to Hex Peek instead of showing meaningless
  line counts.
- Paged search results. When matches exceed the display cap, a "next
  page" button (and F3 at the last stored hit) loads the next page in
  order with bounded memory, until the exact known total is fully
  explorable. Completing the set un-truncates and becomes cacheable.
- Parallel literal grep command. Full-file counts and matches now use
  all CPU cores with byte-identical semantics to the old loop
  (per-line matching, CRLF aware, proven by an oracle test).

Improved

- Parallel indexing: a full index of the 12 GB reference file dropped
  from about 22 seconds to about 9 seconds on a 6-core machine, with
  byte-identical checkpoints (see BENCHMARK.md section 13).
- Search results show the exact total match count in a single pass
  (for example 15,257,710 matches) while display memory stays capped;
  export-all remains unlimited via streaming export.
- CLI output is explicitly flushed, and the README documents the
  correct PowerShell invocation patterns for GUI-subsystem apps.
- Headless GUI measurements: open plus index of a 50 MB file in
  40 ms, first content frame in 2 ms, 25,000-match search done in
  31 ms (see BENCHMARK.md section 14; klogg column left empty until
  measured on the same file).

## [0.3.2] — 2026-09-12

Interface clarity, deeper analyzer caps, and first-run simplification.

Changed

- "Zen mode" renamed to Full Screen everywhere user-visible (F11,
  palette, status, help). Stored config keys unchanged, so existing
  configurations keep working.
- SQL-lite scan cap raised from 500k to 2M rows; timeline merge raised
  from 20k to 200k rows per file.
- Tools (bookmarks, highlights, notes, analysis) moved into a single
  Tools menu so first-run chrome stays slim; new empty state with
  drag-drop hints and basic shortcuts.

Fixed

- Parallel search emitter no longer panics on lock poisoning in the
  hot path.
- Removed a duplicated UTF-16 line reader shared by search and filter
  workers, plus UTF-16 carry tests.

## [0.3.1] — 2026-09-10

Complex regex support (look-around, backreferences) without hangs.

Added

- Required-literal prefilter: lines that cannot match skip decoding
  and backtracking via fast byte scanning. Measured on a 210 MB
  synthetic log: look-around patterns 12–59 s down to under 0.5 s
  with identical hit counts (see BENCHMARK.md section 12).
- Explicit backtrack limit per line: pathological lines report an
  error instead of hanging; search cancel stays per-line.

Noted limits

- Complex patterns scan at most 256 KB per line in search (display
  shows 16 KB; copy and export stay complete). Streaming export has
  no cap: export never loses rows.
- Hardware regex acceleration (Hyperscan/Vectorscan) evaluated and
  rejected for Windows MSVC builds (requires a C++ port).

## [0.3.0] — 2026-09-09

Log analysis panel: parser, SQL-lite, and multi-log merge.

Added

- Parser tab: automatic format detection (JSON, SQL-like columns,
  generic), four built-in presets, a regex wizard with match preview,
  and custom parsers and columns stored in the config file.
- SQL-lite tab: SELECT with WHERE, GROUP BY, ORDER BY count, LIMIT,
  Top-N bar chart, CSV export. Honest limit: first 2M rows of the
  active tab. Not full Transact-SQL (no JOINs or date functions).
- Merge tab: one-click time-sorted timeline across all tabs, server
  skew report, cross-tab pattern search, combined export.
- Full bilingual UI for every new string.

## [0.2.1] — 2026-09-07

Archive parity, investigation tools, and portable release.

Added

- Archive support matching klogg: zip, tar.gz, gz, bz2, xz, 7z with
  magic-byte sniffing and per-format benchmarks.
- Investigation views: per-minute ERROR histogram, Top-N errors and
  sessions, hex peek for binary files, SQL column view, density map
  with hover preview.
- Dual-pane split view, pinnable result snapshots, configurable
  shortcuts with editor, system fonts, full bilingual UI
  (Indonesian/English, menus, palette, CLI language flag), nine
  themes, full-screen mode with search HUD, scratchpad decoders,
  shareable workspaces, Markdown tickets.
- Portable release: single binary compressed with UPX, ZIP archive
  and SHA-256 sums via CI.

## [0.1.0] — 2026-09-04

Initial release: read-only log viewer for 10 GB+ files, proven on a
12 GB / 338M-line file with under 110 MB heap. Sparse index with
sidecar files for instant reopen, literal/regex/boolean search,
filter, LIVE follow with rotation handling, persistent bookmarks,
automatic encoding detection with override, sessions, history,
favorites, count/grep/version CLI, single portable binaries for
Windows and Linux.
