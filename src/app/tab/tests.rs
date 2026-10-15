// English comments: TabState tests (follow merges, snapshots, selection, state machine).

use super::*;

fn test_lines(n: u64, every: u64) -> Vec<u8> {
    let mut v = Vec::new();
    for i in 0..n {
        if i.is_multiple_of(every) {
            v.extend_from_slice(format!("2026-09-04 ERROR id={}\n", i).as_bytes());
        } else {
            v.extend_from_slice(format!("2026-09-04 INFO id={} pad\n", i).as_bytes());
        }
    }
    v
}

fn wait_index(tab: &mut TabState) {
    for _ in 0..500 {
        tab.poll_channels();
        if tab.doc.index.complete {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("indexer did not finish");
}

fn drain_search(tab: &mut TabState) {
    for _ in 0..500 {
        tab.poll_channels();
        if !tab.doc.search_in_progress && tab.search_rx.is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("search did not finish");
}

fn drain_filter(tab: &mut TabState) {
    for _ in 0..500 {
        tab.poll_channels();
        if tab.filter_rx.is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("filter did not finish");
}

fn open_tab(path: &std::path::Path) -> TabState {
    let doc = Doc::open(path.to_path_buf()).unwrap();
    let mut tab = TabState::new(doc);
    tab.doc.follow = true;
    wait_index(&mut tab);
    tab
}

#[test]
fn follow_append_merges_search_hits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f.log");
    std::fs::write(&path, test_lines(3000, 100)).unwrap();
    let mut tab = open_tab(&path);
    tab.search_text = String::from("ERROR");
    tab.case_sensitive = true;
    tab.start_search(&mut Vec::new());
    drain_search(&mut tab);
    assert_eq!(tab.doc.hits.len(), 30);

    // Append 500 lines (5 new ERRORs); throttle follow 400 ms.
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(&test_lines(500, 100)).unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(450));
    tab.poll_follow();
    drain_search(&mut tab);
    // 30 old + 5 new, ascending, no duplicates.
    assert_eq!(tab.doc.hits.len(), 35);
    let lines: Vec<u64> = tab.doc.hits.iter().map(|h| h.line).collect();
    let mut sorted = lines.clone();
    sorted.sort_unstable();
    assert_eq!(lines, sorted);
    assert_eq!(lines[30], 3001);
    assert!(!tab.doc.status.contains("dirotasi"));
}

#[test]
fn follow_append_merges_filter_map() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("g.log");
    std::fs::write(&path, test_lines(3000, 100)).unwrap();
    let mut tab = open_tab(&path);
    tab.case_sensitive = true;
    tab.filter_text = String::from("ERROR");
    tab.start_filter(String::from("ERROR"));
    drain_filter(&mut tab);
    assert_eq!(tab.doc.filter_map.len(), 30);

    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(&test_lines(500, 100)).unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(450));
    tab.poll_follow();
    drain_filter(&mut tab);
    assert_eq!(tab.doc.filter_map.len(), 35);
    assert!(tab.doc.filter_active);
    // Bitmap selalu terurut: iterasi == versi sort.
    let got: Vec<u64> = tab.doc.filter_map.iter().collect();
    let mut sorted = got.clone();
    sorted.sort_unstable();
    assert_eq!(got, sorted);
    // Spot-check isi: ERROR tiap 100 baris + 5 baris ekor.
    assert_eq!(got[0], 1);
    assert_eq!(got[30], 3001);
}

#[test]
fn superseding_filter_retires_running_worker() {
    use std::sync::atomic::Ordering;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("k.log");
    std::fs::write(&path, test_lines(3000, 100)).unwrap();
    let mut tab = open_tab(&path);
    tab.case_sensitive = true;
    // First filter claims a cancel flag; superseding must signal it
    // synchronously (no timing involved — the store itself is proof).
    tab.start_filter(String::from("ERROR"));
    let old = tab.filter_cancel.clone();
    assert!(!old.load(Ordering::Relaxed));
    tab.start_filter(String::from("WARN"));
    assert!(old.load(Ordering::Relaxed));
    drain_filter(&mut tab);
    assert!(tab.doc.filter_active);
}

#[test]
fn tail_refresh_retires_previous_filter_worker() {
    use std::sync::atomic::Ordering;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.log");
    std::fs::write(&path, test_lines(3000, 100)).unwrap();
    let mut tab = open_tab(&path);
    tab.case_sensitive = true;
    tab.filter_text = String::from("ERROR");
    tab.start_filter(String::from("ERROR"));
    drain_filter(&mut tab);
    assert!(tab.doc.filter_active);
    let old = tab.filter_cancel.clone();
    // Direct tail refresh (no throttle sleep): bytes/lines of the file.
    let bytes = std::fs::metadata(&path).unwrap().len();
    tab.refresh_filter_tail(bytes, 3000);
    assert!(old.load(Ordering::Relaxed));
    drain_filter(&mut tab);
    assert!(tab.doc.filter_active);
}

    #[test]
fn kept_snapshots_pin_view_and_drop() {
    use crate::engine::search::Hit;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("k.log");
    std::fs::write(&path, test_lines(3000, 100)).unwrap();
    let mut tab = open_tab(&path);
    // Nothing live: keeping fails honestly instead of snapshotting air.
    assert!(tab.keep_results(String::new()).is_err());
    assert!(tab.kept.is_empty());
    // Fake a finished search (30 hits like the ERROR queries above).
    tab.search_text = String::from("ERROR");
    tab.doc.hits = (1..=30)
        .map(|i| Hit { line: i * 100, byte: 0, col_start: 0, col_end: 5 })
        .collect();
    tab.keep_results(String::new()).unwrap();
    assert_eq!(tab.kept.len(), 1);
    assert_eq!(tab.kept_view, Some(0));
    assert!(tab.kept[0].name.contains("ERROR"));
    assert_eq!(tab.kept[0].hits.len(), 30);
    // New search returns to live; the snapshot survives untouched.
    tab.search_text = String::from("WARN");
    tab.doc.hits.clear();
    tab.kept_view = None; // (start_search does this; mirrored here)
    tab.keep_results("second".into()).ok();
    // Second keep failed (no hits) — still exactly one snapshot.
    assert_eq!(tab.kept.len(), 1);
    // Viewing then dropping falls back to live.
    tab.kept_view = Some(0);
    tab.drop_kept(0);
    assert!(tab.kept.is_empty());
    assert_eq!(tab.kept_view, None);
    // Cap: oldest drops past MAX_KEPT.
    for i in 0..(super::MAX_KEPT + 2) {
        tab.doc.hits = vec![Hit { line: i as u64 + 1, byte: 0, col_start: 0, col_end: 1 }];
        tab.keep_results(format!("s{}", i)).unwrap();
    }
    assert_eq!(tab.kept.len(), super::MAX_KEPT);
    assert_eq!(tab.kept[0].name, "s2");
}

#[test]
fn follow_rotation_clears_and_notifies() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.log");
    std::fs::write(&path, test_lines(3000, 100)).unwrap();
    let mut tab = open_tab(&path);
    tab.search_text = String::from("ERROR");
    tab.case_sensitive = true;
    tab.start_search(&mut Vec::new());
    drain_search(&mut tab);
    assert_eq!(tab.doc.hits.len(), 30);
    tab.filter_text = String::from("ERROR");
    tab.start_filter(String::from("ERROR"));
    drain_filter(&mut tab);
    assert!(tab.doc.filter_active);

    // Truncate = rotation. Di Windows file yang di-mmap tak bisa
    // di-truncate langsung (OS menolak); rotasi nyata = rename + baru.
    let rotated = path.with_extension("log.1");
    std::fs::rename(&path, &rotated).unwrap();
    std::fs::write(&path, test_lines(100, 10)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(450));
    tab.poll_follow();
    assert!(tab.doc.hits.is_empty());
    assert!(!tab.doc.filter_active);
    assert!(tab.doc.filter_map.is_empty());
    assert!(
        tab.doc.status.contains("dirotasi"),
        "status: {}",
        tab.doc.status
    );
}

#[test]
fn multi_selection_toggle_and_merge() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sel.log");
    std::fs::write(&path, test_lines(100, 10)).unwrap();
    let mut tab = open_tab(&path);
    assert!(!tab.sel_has_any());
    // Klik biasa lalu Ctrl+klik dua baris jauh.
    tab.sel_start(10, false);
    assert!(tab.sel_toggle(20));
    assert!(tab.sel_toggle(30));
    assert_eq!(tab.sel_all_ranges(), vec![(10, 10), (20, 20), (30, 30)]);
    assert_eq!(tab.sel_line_count(), 3);
    assert!(tab.sel_contains(20));
    assert!(!tab.sel_contains(21));
    // Toggle off baris tengah.
    assert!(!tab.sel_toggle(20));
    assert_eq!(tab.sel_all_ranges(), vec![(10, 10), (30, 30)]);
    // Ctrl+klik bersebelahan menggabung ke primer.
    tab.sel_clear();
    tab.sel_start(10, false);
    tab.sel_extend(12);
    assert!(tab.sel_toggle(13));
    assert_eq!(tab.sel_all_ranges(), vec![(10, 13)]);
    // Klik biasa mereset multi.
    tab.sel_toggle(50);
    tab.sel_start(5, false);
    assert_eq!(tab.sel_all_ranges(), vec![(5, 5)]);
    // Clear total.
    tab.sel_clear();
    assert!(!tab.sel_has_any());
    assert!(tab.sel_all_ranges().is_empty());
}

#[test]
fn multi_selection_copy_joins_ranges() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sel2.log");
    std::fs::write(&path, b"l1\nl2\nl3\nl4\nl5\n").unwrap();
    let mut tab = open_tab(&path);
    tab.sel_start(1, false);
    tab.sel_toggle(3);
    tab.sel_toggle(5);
    let s = tab.sel_copy_text().unwrap();
    assert!(s.contains("l1"), "got: {:?}", s);
    assert!(s.contains("l3"), "got: {:?}", s);
    assert!(s.contains("l5"), "got: {:?}", s);
    assert!(!s.contains("l2"), "got: {:?}", s);
}

#[test]
fn tab_alias_display_falls_back_to_filename() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nm.log");
    std::fs::write(&path, b"x\n").unwrap();
    let mut tab = open_tab(&path);
    assert_eq!(tab.display_name(), "nm.log");
    tab.alias = Some(String::from("  "));
    assert_eq!(tab.display_name(), "nm.log");
    tab.alias = Some(String::from("DB utama"));
    assert_eq!(tab.display_name(), "DB utama");
}

#[test]
fn search_state_machine_transitions() {        let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("st.log");
    std::fs::write(&path, b"a\nb\n").unwrap();
    let mut tab = open_tab(&path);
    // Kosong -> NoSearch.
    assert_eq!(tab.search_state(), super::SearchState::NoSearch);
    // Query aktif tanpa worker -> Static.
    tab.search_text = String::from("a");
    assert_eq!(tab.search_state(), super::SearchState::Static);
    // Worker jalan -> Searching; quiet -> AutoRefreshing.
    tab.doc.search_in_progress = true;
    assert_eq!(tab.search_state(), super::SearchState::Searching);
    tab.search_merge_quiet = true;
    assert_eq!(tab.search_state(), super::SearchState::AutoRefreshing);
    tab.search_merge_quiet = false;
    tab.doc.search_in_progress = false;
    // Galat menang atas pangkas.
    tab.doc.search_error = Some(String::from("x"));
    tab.doc.search_truncated = true;
    assert_eq!(tab.search_state(), super::SearchState::Error);
    tab.doc.search_error = None;
    assert_eq!(tab.search_state(), super::SearchState::Truncated);
    tab.doc.search_truncated = false;
    assert_eq!(tab.search_state(), super::SearchState::Static);
}

#[test]
fn partial_drag_portion_selection_copy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("portion.log");
    std::fs::write(&path, b"2026-09-09 checkpoint started successfully\n").unwrap();
    let mut tab = open_tab(&path);
    // Simulate intra-line drag from character 11 to 21 ("checkpoint")
    tab.sel_portion = Some((1, 11, 21));
    let copied = tab.sel_copy_text().unwrap();
    assert_eq!(copied, "checkpoint");

    // Verify sel_has_any is true
    assert!(tab.sel_has_any());

    // Clear selection
    tab.sel_clear();
    assert_eq!(tab.sel_portion, None);
    assert!(!tab.sel_has_any());
}

#[test]
fn search_suggestion_state_preserves_active() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sug.log");
    std::fs::write(&path, b"dummy\n").unwrap();
    let mut tab = open_tab(&path);
    assert!(!tab.sug_active);
    tab.sug_active = true;
    assert!(tab.sug_active);
}
