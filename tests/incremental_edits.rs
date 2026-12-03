use styleglyph::*;
use styleglyph::cache::ParagraphCache;
use styleglyph::fallback::fixture_fonts;
use styleglyph::reference;
use styleglyph::selection;

fn opts(width: i32) -> ParagraphOptions { ParagraphOptions { width, line_height: 16, ..Default::default() } }

/// Apply one edit through the cache and prove the published snapshot is
/// indistinguishable from a full cold rebuild: clusters, line breaking and
/// hit results must all agree.
fn assert_matches_cold(before: &str, edit: &Edit, options: &ParagraphOptions) -> (Snapshot, CacheReceipt) {
    let fonts = fixture_fonts();
    let cache = ParagraphCache::new();
    cache.insert_cold("p", before, options, &fonts).unwrap();
    let (snap, receipt) = cache.edit("p", 1, edit, options, &fonts).unwrap();
    assert!(receipt.published);
    let cold = reference::cold(&snap.text, options, &fonts).unwrap();
    let inc = Paragraph { analysis: snap.analysis.clone(), runs: snap.runs.clone(), layout: snap.layout.clone() };
    let report = reference::compare(&inc, &cold);
    assert!(report.equal, "incremental mismatch for {before:?} after {edit:?}: {} (first cluster {:?})", report.reason, report.first_cluster);
    for line in &cold.layout.lines {
        let stride = (line.width / 8).max(1);
        let mut x = 0;
        while x <= line.width {
            let p = Point { x, y: line.y + line.height / 2 };
            assert_eq!(selection::hit_test(&inc.layout, p.clone()).unwrap(), selection::hit_test(&cold.layout, p.clone()).unwrap(), "hit mismatch at {p:?} for {before:?} after {edit:?}");
            x += stride;
        }
        let p = Point { x: line.width, y: line.y + line.height / 2 };
        assert_eq!(selection::hit_test(&inc.layout, p.clone()).unwrap(), selection::hit_test(&cold.layout, p).unwrap(), "edge hit mismatch for {before:?} after {edit:?}");
    }
    ((*snap).clone(), receipt)
}

fn total_clusters(snap: &Snapshot) -> usize { snap.runs.iter().map(|r| r.clusters.len()).sum() }

#[test]
fn exhaustive_edit_sweep_matches_cold() {
    let mut texts: Vec<String> = reference::corpus().iter().map(|s| s.to_string()).collect();
    texts.push("fi fi fi office".into());
    texts.push("ببب ب بب".into());
    texts.push("a\u{301}b\u{302} \u{200d} c".into());
    texts.push("line one\nline two אבג\nthird".into());
    texts.push("☀\u{fe0f} and 中\u{301} end".into());
    texts.push("The quick brown office file jumps over العربية and 中文 words again and again".into());
    let inserts = ["", "x", "f", "i", "fi", "ب", "بب", "א", "中", "\u{301}", "☀\u{fe0f}", " ", "\n", "\u{200d}", "Office"];
    let mut total = 0usize;
    let mut with_reuse = 0usize;
    for text in &texts {
        let boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).chain(std::iter::once(text.len())).collect();
        for (bi, &start) in boundaries.iter().enumerate() {
            let ends = [start, boundaries.get(bi + 1).copied().unwrap_or(start), boundaries.get(bi + 2).copied().unwrap_or(start), boundaries.get(bi + 5).copied().unwrap_or(start)];
            for &end in &ends {
                for ins in &inserts {
                    let edit = Edit { replace: Span::new(start, end), insert: ins.to_string() };
                    let (_snap, receipt) = assert_matches_cold(text, &edit, &opts(72));
                    total += 1;
                    if receipt.reused_clusters > 0 { with_reuse += 1; }
                }
            }
        }
    }
    assert!(with_reuse * 4 >= total, "too few edits reused clusters: {with_reuse}/{total}");
    eprintln!("sweep: {with_reuse}/{total} edits reused at least one cluster");
}

#[test]
fn rtl_base_direction_sweep_matches_cold() {
    let texts = ["abc אבג 123", "Latin العربية 中文", "left אבג right", "ببب ب بب"];
    let inserts = ["", "x", "fi", "ب", "א", "\u{301}", " "];
    for text in texts {
        let options = ParagraphOptions { direction: Direction::Rtl, ..opts(72) };
        let boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).chain(std::iter::once(text.len())).collect();
        for (bi, &start) in boundaries.iter().enumerate() {
            let end = boundaries.get(bi + 1).copied().unwrap_or(start);
            for &replace_end in &[start, end] {
                for ins in &inserts {
                    assert_matches_cold(text, &Edit { replace: Span::new(start, replace_end), insert: ins.to_string() }, &options);
                }
            }
        }
    }
}

#[test]
fn ligature_forms_and_breaks_at_edit_boundary() {
    // Typing the "i" completes an "fi" ligature across the edit boundary.
    let (snap, receipt) = assert_matches_cold("fx", &Edit { replace: Span::new(1, 2), insert: "i".into() }, &opts(72));
    assert_eq!(total_clusters(&snap), 1);
    assert_eq!(receipt.reused_clusters, 0);
    // Replacing the "i" breaks the ligature again.
    let (snap, receipt) = assert_matches_cold("fi", &Edit { replace: Span::new(1, 2), insert: "x".into() }, &opts(72));
    assert_eq!(total_clusters(&snap), 2);
    assert_eq!(receipt.reused_clusters, 0);
    // Deleting the middle letter fuses "f" and "i" into one ligature.
    let (snap, _receipt) = assert_matches_cold("fxi", &Edit { replace: Span::new(1, 2), insert: "".into() }, &opts(72));
    assert_eq!(total_clusters(&snap), 1);
    // An edit far from the pair keeps the ligature reusable.
    let (_snap, receipt) = assert_matches_cold("office", &Edit { replace: Span::new(0, 1), insert: "O".into() }, &opts(72));
    assert_eq!(receipt.reused_clusters, 4);
    assert_eq!(receipt.reused_runs, 0, "the single Latin run is only partially reused");
}

#[test]
fn arabic_joining_context_expands_invalidation() {
    // A new Arabic neighbour changes the previous cluster's joining form.
    let (_snap, receipt) = assert_matches_cold("بx", &Edit { replace: Span::new(2, 3), insert: "ب".into() }, &opts(72));
    assert_eq!(receipt.reused_clusters, 0);
    // Removing an Arabic neighbour likewise.
    let (_snap, receipt) = assert_matches_cold("بب", &Edit { replace: Span::new(2, 4), insert: "x".into() }, &opts(72));
    assert_eq!(receipt.reused_clusters, 0);
    // A Latin edit between Arabic letters leaves both of them reusable.
    let (_snap, receipt) = assert_matches_cold("ب xب", &Edit { replace: Span::new(3, 4), insert: "y".into() }, &opts(72));
    assert_eq!(receipt.reused_clusters, 3);
}

#[test]
fn long_paragraph_edit_reshapes_only_the_local_context() {
    let text = "The quick brown office file jumps over العربية and 中文 words again and again";
    let start = text.find("jumps").unwrap() + 1;
    let (snap, receipt) = assert_matches_cold(text, &Edit { replace: Span::new(start, start + 1), insert: "a".into() }, &opts(96));
    assert_eq!(receipt.invalidated[1], Span::new(start, start + 1));
    assert_eq!(receipt.reused_clusters + 1, total_clusters(&snap));
    assert!(receipt.reused_runs > 5, "whole runs around the edit are reused: {}", receipt.reused_runs);
}

#[test]
fn multibyte_suffix_shifts_source_mapping() {
    let (snap, receipt) = assert_matches_cold("a中b", &Edit { replace: Span::new(1, 1), insert: "XY".into() }, &opts(72));
    assert_eq!(snap.text, "aXY中b");
    assert_eq!(receipt.reused_clusters, 3);
    let cjk = snap.runs.iter().flat_map(|r| &r.clusters).find(|c| c.script == Script::Han).unwrap();
    assert_eq!(cjk.source, Span::new(3, 6));
}

#[test]
fn no_op_edit_reuses_everything() {
    let text = "office אב";
    let (snap, receipt) = assert_matches_cold(text, &Edit { replace: Span::new(0, 0), insert: "".into() }, &opts(60));
    assert_eq!(snap.text, text);
    assert_eq!(receipt.reused_clusters, total_clusters(&snap));
    assert_eq!(receipt.reused_runs, snap.runs.len());
    assert_eq!(snap.revision, 2);
}

#[test]
fn delete_everything_matches_cold() {
    let text = "office אב";
    let (snap, receipt) = assert_matches_cold(text, &Edit { replace: Span::new(0, text.len()), insert: "".into() }, &opts(60));
    assert_eq!(snap.text, "");
    assert_eq!(receipt.reused_clusters, 0);
}

#[test]
fn feature_change_falls_back_to_cold_but_stays_correct() {
    let fonts = fixture_fonts();
    let cache = ParagraphCache::new();
    cache.insert_cold("p", "office fi", &opts(72), &fonts).unwrap();
    let no_lig = ParagraphOptions { features: FeatureSet { ligatures: false, ..FeatureSet::default() }, ..opts(72) };
    let (snap, receipt) = cache.edit("p", 1, &Edit { replace: Span::new(0, 1), insert: "O".into() }, &no_lig, &fonts).unwrap();
    assert_eq!(receipt.reused_clusters, 0, "feature change must not reuse clusters");
    assert_eq!(receipt.invalidated[1], Span::new(0, snap.text.len()));
    let cold = reference::cold(&snap.text, &no_lig, &fonts).unwrap();
    let inc = Paragraph { analysis: snap.analysis.clone(), runs: snap.runs.clone(), layout: snap.layout.clone() };
    assert!(reference::compare(&inc, &cold).equal);
    assert!(!inc.runs.iter().flat_map(|r| &r.clusters).any(|c| c.source.len() == 2 && c.glyphs.len() == 1 && c.script == Script::Latin && c.source.start == 7));
}

#[test]
fn direction_change_falls_back_to_cold_but_stays_correct() {
    let fonts = fixture_fonts();
    let cache = ParagraphCache::new();
    cache.insert_cold("p", "ab אב", &opts(72), &fonts).unwrap();
    let rtl = ParagraphOptions { direction: Direction::Rtl, ..opts(72) };
    let (snap, receipt) = cache.edit("p", 1, &Edit { replace: Span::new(0, 1), insert: "a".into() }, &rtl, &fonts).unwrap();
    assert_eq!(receipt.reused_clusters, 0);
    let cold = reference::cold(&snap.text, &rtl, &fonts).unwrap();
    let inc = Paragraph { analysis: snap.analysis.clone(), runs: snap.runs.clone(), layout: snap.layout.clone() };
    assert!(reference::compare(&inc, &cold).equal);
}

#[test]
fn width_change_during_edit_still_reuses_shaping() {
    let fonts = fixture_fonts();
    let cache = ParagraphCache::new();
    cache.insert_cold("p", "office file office file", &opts(200), &fonts).unwrap();
    let narrow = opts(40);
    let (snap, receipt) = cache.edit("p", 1, &Edit { replace: Span::new(0, 1), insert: "O".into() }, &narrow, &fonts).unwrap();
    assert!(receipt.reused_clusters > 0, "geometry is not part of the shaping identity");
    let cold = reference::cold(&snap.text, &narrow, &fonts).unwrap();
    let inc = Paragraph { analysis: snap.analysis.clone(), runs: snap.runs.clone(), layout: snap.layout.clone() };
    assert!(reference::compare(&inc, &cold).equal);
    assert!(snap.layout.lines.len() > 1);
}

#[test]
fn chained_edits_match_cold_at_every_revision() {
    let fonts = fixture_fonts();
    let cache = ParagraphCache::new();
    let options = opts(72);
    cache.insert_cold("p", "office العربية 中文", &options, &fonts).unwrap();
    // Each span is a valid char boundary in the text produced so far:
    // "office العربية 中文" -> "Office العربية 中文" -> "Office fi العربية 中文"
    // -> "Office fi بلعربية 中文" -> " fi بلعربية 中文" -> " f中\u{301}i بلعربية 中文".
    let edits = [
        Edit { replace: Span::new(0, 1), insert: "O".into() },
        Edit { replace: Span::new(6, 7), insert: " fi ".into() },
        Edit { replace: Span::new(10, 12), insert: "ب".into() },
        Edit { replace: Span::new(0, 6), insert: "".into() },
        Edit { replace: Span::new(2, 2), insert: "中\u{301}".into() },
    ];
    let mut revision = 1;
    for edit in &edits {
        let (snap, _) = cache.edit("p", revision, edit, &options, &fonts).unwrap();
        revision += 1;
        assert_eq!(snap.revision, revision);
        let cold = reference::cold(&snap.text, &options, &fonts).unwrap();
        let inc = Paragraph { analysis: snap.analysis.clone(), runs: snap.runs.clone(), layout: snap.layout.clone() };
        let report = reference::compare(&inc, &cold);
        assert!(report.equal, "chained edit {edit:?} diverged: {}", report.reason);
        reference::validate_round_trips(&inc).unwrap();
    }
}

#[test]
fn failed_edit_after_incremental_success_keeps_latest_snapshot() {
    let fonts = fixture_fonts();
    let cache = ParagraphCache::new();
    let options = opts(60);
    cache.insert_cold("p", "office", &options, &fonts).unwrap();
    let (snap, _) = cache.edit("p", 1, &Edit { replace: Span::new(0, 1), insert: "O".into() }, &options, &fonts).unwrap();
    cache.set_failpoint(styleglyph::cache::PublishFailpoint::AfterBuildBeforePublish);
    assert!(cache.edit("p", 2, &Edit { replace: Span::new(1, 2), insert: "F".into() }, &options, &fonts).is_err());
    let published = cache.get("p").unwrap();
    assert_eq!(published.text, snap.text);
    assert_eq!(published.revision, 2);
}
