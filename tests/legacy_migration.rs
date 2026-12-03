//! End-to-end flows for the legacy-v1 snapshot import and the new-layout
//! migration: strict import rejection, separately marked run differences,
//! legacy copy fidelity, transactional publication and same-file retry.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use styleglyph::legacy::{self, LegacySnapshot};
use styleglyph::migration::{self, MigrationFailpoint, MigrationStore, RunDiffKind};
use styleglyph::*;

static COUNTER: AtomicU64 = AtomicU64::new(0);

const SAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/samples/legacy-v1.snapshot");

fn options(width: i32) -> ParagraphOptions {
    ParagraphOptions {
        width,
        line_height: 16,
        ..Default::default()
    }
}

fn fonts() -> FontBook {
    styleglyph::fallback::fixture_fonts()
}

fn unique_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("sg-r12-{label}-{}-{n}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_fixture(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    path
}

const SAMPLE_TEXT: &str = "office العربية 中文";

/// A legacy document whose run boundary at byte 8 cuts the first Arabic
/// character (bytes 7..9).
const CUT_MULTIBYTE_DOC: &str = "\
STYLEGLYPH/1
direction=ltr
width=72
text=office العربية 中文
runs=0:6:Latin:ltr;6:7:Common:ltr;7:8:Arabic:rtl;21:22:Common:rtl;22:28:Han:ltr
";

/// A legacy document with two overlapping Arabic runs (7..15 and 13..21).
const OVERLAP_DOC: &str = "\
STYLEGLYPH/1
direction=ltr
width=72
text=office العربية 中文
runs=0:6:Latin:ltr;6:7:Common:ltr;7:15:Arabic:rtl;13:21:Arabic:rtl;21:22:Common:rtl;22:28:Han:ltr
";

#[test]
fn sample_snapshot_drives_identical_new_layout_and_report() {
    let snap = LegacySnapshot::load(SAMPLE).unwrap();
    assert_eq!(snap.text, SAMPLE_TEXT);
    assert_eq!(snap.direction, Direction::Ltr);
    assert_eq!(snap.width, 72);
    assert_eq!(snap.runs.len(), 5);

    let outcome = migration::migrate_legacy(&snap, &options(72), &fonts()).unwrap();
    let expected = shape_paragraph(&snap.text, &options(72), &fonts()).unwrap();
    // The rebuilt layout is the ordinary current pipeline result.
    assert_eq!(outcome.paragraph, expected);
    assert!(outcome.report.cold_reference_equal);
    assert!(outcome.report.identical, "{}", outcome.report.render());
    assert!(outcome.report.differences.is_empty());
    assert_eq!(outcome.report.comparisons.len(), 5);
    assert_eq!(outcome.report.counts.matched, 5);

    // The old viewing result is preserved alongside the new layout.
    assert_eq!(outcome.snapshot.runs.len(), 5);
    let view = legacy::render_view(&outcome.snapshot);
    assert!(view.contains("old-run #2"));
    assert!(view.contains("العربية"));
    assert!(view.contains("legacy v1 view"));
}

#[test]
fn import_rejects_multibyte_cut_and_overlapping_old_boundaries() {
    let dir = unique_dir("reject");
    let cut = write_fixture(&dir, "cut.snapshot", CUT_MULTIBYTE_DOC);
    let overlap = write_fixture(&dir, "overlap.snapshot", OVERLAP_DOC);

    let err = LegacySnapshot::load(&cut).unwrap_err();
    assert!(
        matches!(err, EngineError::InvalidUtf8Boundary(8)),
        "cut error was {err:?}"
    );

    let err = LegacySnapshot::load(&overlap).unwrap_err();
    assert!(
        matches!(err, EngineError::LegacyOverlap(_)),
        "overlap error was {err:?}"
    );

    // The store path performs the same strict import before any conversion.
    let store = MigrationStore::new();
    assert!(store.migrate_file(&cut, &options(72), &fonts()).is_err());
    assert!(store
        .migrate_file(&overlap, &options(72), &fonts())
        .is_err());
    assert!(store.active().is_none());
}

#[test]
fn legacy_selection_copies_the_same_original_segment_as_new_selection() {
    let snap = LegacySnapshot::load(SAMPLE).unwrap();

    // Old-version selection of the recorded Arabic run copies the original.
    let old_sel = legacy::select_run(&snap, 2).unwrap();
    assert_eq!(old_sel.source, Span::new(7, 21));
    assert_eq!(old_sel.copied, "العربية");

    // Selection across old runs copies the exact logical byte slice too.
    let across = legacy::select_range(&snap, 6, 22).unwrap();
    assert_eq!(across.copied, " العربية ");

    // The new engine's visual/hit selection over the same logical range copies
    // the identical substring.
    let p = shape_paragraph(&snap.text, &options(72), &fonts()).unwrap();
    let anchor = Hit {
        byte_offset: 7,
        affinity: Affinity::Leading,
        line: 1,
        cluster_index: 0,
        distance: 0,
    };
    let focus = Hit {
        byte_offset: 21,
        affinity: Affinity::Trailing,
        line: 1,
        cluster_index: 0,
        distance: 0,
    };
    let new_sel = selection::make_selection(&p.analysis, &p.layout, anchor, focus).unwrap();
    assert_eq!(new_sel.copied, old_sel.copied);
    assert_eq!(new_sel.copied, &snap.text[7..21]);

    // Whole-document legacy selection copies the full原文, regardless of the
    // visual bidi reordering in the new layout.
    let whole = legacy::select_range(&snap, 0, snap.text.len()).unwrap();
    assert_eq!(whole.copied, SAMPLE_TEXT);

    // The preserved snapshot inside a migration outcome keeps selecting.
    let outcome = migration::migrate_legacy(&snap, &options(72), &fonts()).unwrap();
    let after = legacy::select_run(&outcome.snapshot, 4).unwrap();
    assert_eq!(after.copied, "中文");
}

#[test]
fn active_layout_stays_current_until_publish_and_retries_from_same_file() {
    let dir = unique_dir("retry");
    let state_dir = dir.join("state");
    let sample = PathBuf::from(SAMPLE);
    let source_bytes_before = fs::read(&sample).unwrap();
    let fingerprint = LegacySnapshot::load(&sample).unwrap().fingerprint;

    let store = MigrationStore::new();
    store.set_state_dir(&state_dir);

    // The layout currently in use before migration.
    let live = shape_paragraph("current live layout", &options(80), &fonts()).unwrap();
    let active_before = store.install_active("live-layout", live);
    assert_eq!(active_before.revision, 1);
    assert_eq!(active_before.paragraph.analysis.text, "current live layout");
    assert!(Arc::ptr_eq(&active_before, &store.active().unwrap()));

    // Interrupt after the full conversion, immediately before publication.
    store.set_failpoint(MigrationFailpoint::AfterReportBeforePublish);
    let err = store
        .migrate_file(&sample, &options(72), &fonts())
        .unwrap_err();
    assert!(matches!(err, EngineError::Migration(_)), "got {err:?}");

    // The现用布局 is untouched: same Arc handle, same text and revision.
    let active_after_failure = store.active().unwrap();
    assert!(Arc::ptr_eq(&active_before, &active_after_failure));
    assert_eq!(active_after_failure.revision, 1);
    assert_eq!(
        active_after_failure.paragraph.analysis.text,
        "current live layout"
    );

    // The interrupted job and a durable checkpoint record the retry key.
    let job = store.job(&fingerprint).expect("job recorded");
    assert_eq!(job.stage, styleglyph::migration::JobStage::Interrupted);
    assert_eq!(job.attempts, 1);
    let cp = store.checkpoint(&fingerprint).expect("checkpoint written");
    assert_eq!(cp.stage, "interrupted");
    assert_eq!(cp.old_runs, 5);
    assert_eq!(cp.new_runs, 5);

    // The old file was never modified.
    assert_eq!(fs::read(&sample).unwrap(), source_bytes_before);

    // Clear the injection and retry the SAME old file: it now completes and
    // only then replaces the active layout.
    store.set_failpoint(MigrationFailpoint::None);
    let receipt = store.migrate_file(&sample, &options(72), &fonts()).unwrap();
    assert!(receipt.published);
    assert!(receipt.report.identical);

    let active_new = store.active().unwrap();
    assert!(!Arc::ptr_eq(&active_before, &active_new));
    assert_eq!(active_new.revision, 2);
    assert_eq!(active_new.paragraph.analysis.text, SAMPLE_TEXT);
    let legacy = active_new
        .legacy
        .as_ref()
        .expect("old snapshot retained in active layout");
    assert_eq!(legacy.runs.len(), 5);
    assert!(active_new.report.as_ref().unwrap().identical);

    let job = store.job(&fingerprint).unwrap();
    assert_eq!(job.stage, styleglyph::migration::JobStage::Published);
    assert_eq!(job.attempts, 2);
    assert_eq!(store.checkpoint(&fingerprint).unwrap().stage, "published");
    assert_eq!(fs::read(&sample).unwrap(), source_bytes_before);
}

#[test]
fn every_pre_publish_failpoint_preserves_active_and_retry_succeeds() {
    for failpoint in [
        MigrationFailpoint::AfterParseBeforeBuild,
        MigrationFailpoint::AfterBuildBeforeDiff,
        MigrationFailpoint::AfterReportBeforePublish,
    ] {
        let dir = unique_dir("failpoint");
        let store = MigrationStore::new();
        let live = shape_paragraph("keep me", &options(80), &fonts()).unwrap();
        let before = store.install_active("live", live);
        store.set_failpoint(failpoint);
        let sample = PathBuf::from(SAMPLE);
        assert!(store.migrate_file(&sample, &options(72), &fonts()).is_err());
        let current = store.active().unwrap();
        assert!(
            Arc::ptr_eq(&before, &current),
            "failpoint {failpoint:?} replaced active"
        );
        assert_eq!(current.paragraph.analysis.text, "keep me");

        store.set_failpoint(MigrationFailpoint::None);
        let receipt = store.migrate_file(&sample, &options(72), &fonts()).unwrap();
        assert_eq!(receipt.active.paragraph.analysis.text, SAMPLE_TEXT);
        assert!(receipt.report.identical);
        let _ = dir;
    }
}

#[test]
fn stage_and_publish_are_separate_steps() {
    let store = MigrationStore::new();
    assert!(store.active().is_none());
    let sample = PathBuf::from(SAMPLE);
    let staged = store.stage_file(&sample, &options(72), &fonts()).unwrap();
    assert!(store.active().is_none(), "staging must not publish");
    assert!(staged.report.identical);
    let active = store.publish(staged).unwrap();
    assert_eq!(active.paragraph.analysis.text, SAMPLE_TEXT);
    assert_eq!(store.active().unwrap().revision, 1);
}

fn divergent_doc(name: &str, runs: &str) -> PathBuf {
    let dir = unique_dir("diff");
    write_fixture(
        &dir,
        name,
        &format!("STYLEGLYPH/1\ndirection=ltr\nwidth=200\ntext=abc中文\nruns={runs}\n"),
    )
}

#[test]
fn attribute_differences_are_marked_by_dimension() {
    let path = divergent_doc("attrs.snapshot", "0:3:Latin:ltr;3:9:Arabic:rtl");
    let outcome = migration::import_legacy_file(&path, &options(200), &fonts()).unwrap();
    let report = &outcome.report;
    assert!(!report.identical);
    let kinds: Vec<RunDiffKind> = report.differences.iter().map(|d| d.kind).collect();
    assert!(kinds.contains(&RunDiffKind::AttributesChanged));
    assert_eq!(report.counts.script, 1);
    assert_eq!(report.counts.direction, 1);
    // The new layout really was recomputed with the engine's own segmentation.
    assert_eq!(outcome.paragraph.runs.len(), 2);
    assert_eq!(outcome.paragraph.runs[1].script, Script::Han);
    assert!(report.render().contains("[attributes]"));
}

#[test]
fn coarse_old_run_is_marked_as_legacy_merge() {
    let path = divergent_doc("merge.snapshot", "0:9:Latin:ltr");
    let report = migration::import_legacy_file(&path, &options(200), &fonts())
        .unwrap()
        .report;
    assert!(!report.identical);
    assert!(report
        .differences
        .iter()
        .all(|d| d.kind == RunDiffKind::LegacyMergesNew));
    assert_eq!(report.counts.segmentation, 2);
    assert!(report.render().contains("segmentation:old-merge"));
}

#[test]
fn fine_old_runs_are_marked_as_legacy_split() {
    let path = divergent_doc("split.snapshot", "0:3:Latin:ltr;3:6:Han:ltr;6:9:Han:ltr");
    let report = migration::import_legacy_file(&path, &options(200), &fonts())
        .unwrap()
        .report;
    assert!(!report.identical);
    assert!(report
        .differences
        .iter()
        .any(|d| d.kind == RunDiffKind::LegacySplitsNew));
    assert_eq!(report.counts.segmentation, 2);
    assert!(report.render().contains("segmentation:old-split"));
}

#[test]
fn cli_migrate_and_legacy_select_are_observable() {
    let bin = env!("CARGO_BIN_EXE_styleglyph");
    let sample = PathBuf::from(SAMPLE);

    let out = Command::new(&bin)
        .args(["migrate", sample.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("legacy v1 view"));
    assert!(stdout.contains("old-run #2"));
    assert!(stdout.contains("MATCH"));
    assert!(stdout.contains("identical=true"));
    assert!(stdout.contains("staged only"));

    let out = Command::new(&bin)
        .args(["legacy-select", sample.to_str().unwrap(), "7", "21"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("source=7..21"));
    assert!(stdout.contains("\"العربية\""));

    // --publish with a state directory performs the transactional switch and
    // writes a checkpoint.
    let dir = unique_dir("cli-publish");
    let state = dir.join("state");
    let out = Command::new(&bin)
        .args([
            "migrate",
            sample.to_str().unwrap(),
            "--publish",
            "--state-dir",
            state.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("published active layout"));
    assert!(stdout.contains("revision=1"));
    assert!(fs::read_dir(&state).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".state")));

    // Invalid input exits non-zero with the structured rejection visible.
    let bad = write_fixture(&dir, "bad.snapshot", CUT_MULTIBYTE_DOC);
    let out = Command::new(&bin)
        .args(["migrate", bad.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("InvalidUtf8Boundary(8)"),
        "stderr was {stderr}"
    );
}
