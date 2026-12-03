//! Legacy-v1 → current-layout migration.
//!
//! The conversion has three strictly separated phases:
//!
//! 1. **Import** — parse and validate the old snapshot (see [`crate::legacy`]);
//!    cuts into multibyte characters and overlapping old boundaries are
//!    rejected here.
//! 2. **Rebuild** — run the current pipeline on the same original text with the
//!    recorded direction/width, producing a new [`Paragraph`]. The old snapshot
//!    and its view are retained untouched alongside it.
//! 3. **Compare + publish** — align old byte runs with the recomputed runs and
//!    mark every discrepancy by category. The active layout is only swapped
//!    after the whole conversion and comparison succeed; an injected or real
//!    interruption leaves the active layout in place and the same old file can
//!    be retried.
//!
//! [`MigrationStore`] mirrors the cache's publication fence: a staged conversion
//! is invisible to readers until [`MigrationStore::publish`].

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::legacy::{LegacyRun, LegacySnapshot};
use crate::model::*;

/// Category of one aligned old-vs-new run relationship. Each non-`Matched`
/// comparison is also emitted as a separate [`RunDifference`] so boundary,
/// script, direction and segmentation discrepancies are marked individually.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunDiffKind {
    /// Same byte span, script and direction.
    Matched,
    /// Exact same span; only the script label differs.
    ScriptChanged,
    /// Exact same span; only the direction label differs.
    DirectionChanged,
    /// Exact same span; both script and direction differ.
    AttributesChanged,
    /// Boundaries cross each other (neither span contains the other).
    BoundaryShifted,
    /// One old run spans several recomputed runs (old segmentation coarser).
    LegacyMergesNew,
    /// One old run is contained in a recomputed run (old segmentation finer).
    LegacySplitsNew,
    /// An old run has no overlapping new run.
    LegacyOnly,
    /// A new run has no overlapping old run.
    NewOnly,
}

impl RunDiffKind {
    /// Short machine-readable tag used in reports and CLI output.
    pub fn tag(self) -> &'static str {
        match self {
            RunDiffKind::Matched => "matched",
            RunDiffKind::ScriptChanged => "script",
            RunDiffKind::DirectionChanged => "direction",
            RunDiffKind::AttributesChanged => "attributes",
            RunDiffKind::BoundaryShifted => "boundary",
            RunDiffKind::LegacyMergesNew => "segmentation:old-merge",
            RunDiffKind::LegacySplitsNew => "segmentation:old-split",
            RunDiffKind::LegacyOnly => "old-only",
            RunDiffKind::NewOnly => "new-only",
        }
    }

    /// True when the entry is a discrepancy rather than an exact match.
    pub fn is_difference(self) -> bool {
        self != RunDiffKind::Matched
    }
}

/// One aligned pair (or unmatched run) in the overlay of the two partitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunComparison {
    pub kind: RunDiffKind,
    /// Byte range where the old and new runs overlap (the aligned segment).
    pub range: Span,
    pub old_index: Option<usize>,
    pub new_index: Option<usize>,
    pub old_span: Option<Span>,
    pub new_span: Option<Span>,
    pub old_script: Option<Script>,
    pub new_script: Option<Script>,
    pub old_direction: Option<Direction>,
    pub new_direction: Option<Direction>,
    /// Script or direction labels disagree on this segment.
    pub attribute_mismatch: bool,
    pub message: String,
}

/// A single separately-marked discrepancy between an old run and the
/// recomputed run(s).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunDifference {
    pub kind: RunDiffKind,
    pub range: Span,
    pub old_index: Option<usize>,
    pub new_index: Option<usize>,
    pub message: String,
}

/// Counters per discrepancy dimension.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffCounts {
    pub matched: usize,
    pub script: usize,
    pub direction: usize,
    pub boundary: usize,
    pub segmentation: usize,
    pub missing: usize,
}

/// The complete old-run vs new-run comparison report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationReport {
    pub fingerprint: String,
    pub text_bytes: usize,
    pub old_run_count: usize,
    pub new_run_count: usize,
    pub comparisons: Vec<RunComparison>,
    pub differences: Vec<RunDifference>,
    pub counts: DiffCounts,
    /// True iff every aligned segment matches in span, script and direction.
    pub identical: bool,
    /// The rebuilt layout was additionally checked against the cold reference.
    pub cold_reference_equal: bool,
}

impl MigrationReport {
    /// Human-readable, line-oriented marking of every comparison and every
    /// separately listed difference.
    pub fn render(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "migration diff: fingerprint={} text_bytes={} old_runs={} new_runs={} comparisons={} differences={} identical={} cold_reference={}",
            self.fingerprint, self.text_bytes, self.old_run_count, self.new_run_count,
            self.comparisons.len(), self.differences.len(), self.identical, self.cold_reference_equal
        );
        for c in &self.comparisons {
            let marker = if c.kind == RunDiffKind::Matched {
                "MATCH"
            } else {
                "DIFF "
            };
            let _ = writeln!(
                out,
                "  {marker} {:>4}..{:<4} [{}] {}",
                c.range.start,
                c.range.end,
                c.kind.tag(),
                c.message
            );
        }
        if !self.differences.is_empty() {
            out.push_str("  differences marked separately:\n");
            for d in &self.differences {
                let _ = writeln!(
                    out,
                    "    - [{}] bytes {}..{} old_run={:?} new_run={:?}: {}",
                    d.kind.tag(),
                    d.range.start,
                    d.range.end,
                    d.old_index,
                    d.new_index,
                    d.message
                );
            }
        }
        out
    }
}

/// Result of a pure conversion: the preserved old snapshot/view, the freshly
/// rebuilt new layout and the comparison report. Nothing is published.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationOutcome {
    pub snapshot: LegacySnapshot,
    pub paragraph: Paragraph,
    pub report: MigrationReport,
    pub reference: DiffReport,
}

/// Build the new-version layout from a validated legacy snapshot and compare its
/// runs with the recorded old runs. Differences never block conversion; only
/// engine failures or a cold-reference mismatch do.
pub fn migrate_legacy(
    snapshot: &LegacySnapshot,
    options: &ParagraphOptions,
    fonts: &FontBook,
) -> Result<MigrationOutcome, EngineError> {
    let paragraph = crate::shape_paragraph(&snapshot.text, options, fonts)?;
    let mut report = compare_runs(&snapshot.runs, &paragraph.runs);
    report.fingerprint = snapshot.fingerprint.clone();
    report.text_bytes = snapshot.text.len();
    let cold = crate::reference::cold(&snapshot.text, options, fonts)?;
    let reference = crate::reference::compare(&paragraph, &cold);
    report.cold_reference_equal = reference.equal;
    if !reference.equal {
        return Err(EngineError::Invariant(format!(
            "migrated layout failed the cold reference: {}",
            reference.reason
        )));
    }
    Ok(MigrationOutcome {
        snapshot: snapshot.clone(),
        paragraph,
        report,
        reference,
    })
}

/// Alias with the task vocabulary.
pub fn migrate_legacy_snapshot(
    snapshot: &LegacySnapshot,
    options: &ParagraphOptions,
    fonts: &FontBook,
) -> Result<MigrationOutcome, EngineError> {
    migrate_legacy(snapshot, options, fonts)
}

/// Load a legacy file and run the pure conversion. The file is read-only.
pub fn import_legacy_file(
    path: impl AsRef<Path>,
    options: &ParagraphOptions,
    fonts: &FontBook,
) -> Result<MigrationOutcome, EngineError> {
    let snapshot = LegacySnapshot::load(path)?;
    migrate_legacy(&snapshot, options, fonts)
}

/// Short alias for [`import_legacy_file`].
pub fn import_file(
    path: impl AsRef<Path>,
    options: &ParagraphOptions,
    fonts: &FontBook,
) -> Result<MigrationOutcome, EngineError> {
    import_legacy_file(path, options, fonts)
}

/// Alias for [`migrate_legacy`] with the shortest task vocabulary.
pub fn migrate(
    snapshot: &LegacySnapshot,
    options: &ParagraphOptions,
    fonts: &FontBook,
) -> Result<MigrationOutcome, EngineError> {
    migrate_legacy(snapshot, options, fonts)
}

/// Free-function file conversion returning a staged [`MigrationOutcome`].
pub fn migrate_file(
    path: impl AsRef<Path>,
    options: &ParagraphOptions,
    fonts: &FontBook,
) -> Result<MigrationOutcome, EngineError> {
    import_legacy_file(path, options, fonts)
}

/// Alias for [`compare_runs`].
pub fn diff_legacy_runs(old: &[LegacyRun], new: &[ShapedRun]) -> MigrationReport {
    compare_runs(old, new)
}

/// Compatibility aliases for callers using the manager/plan/diff vocabulary.
pub type MigrationManager = MigrationStore;
pub type MigrationPlan = StagedMigration;
pub type RunDiff = RunDifference;

fn run_labels(run: &LegacyRun) -> (Span, Script, Direction) {
    (run.source.clone(), run.script, run.direction)
}

fn new_run_labels(run: &ShapedRun) -> (Span, Script, Direction) {
    (run.source.clone(), run.script, run.direction)
}

/// Overlay the two byte partitions with a boundary sweep and classify every
/// aligned segment. The inputs are expected to be valid partitions of the same
/// text (legacy import enforces this; the shaping pipeline guarantees it).
pub fn compare_runs(old: &[LegacyRun], new: &[ShapedRun]) -> MigrationReport {
    let mut boundaries: Vec<usize> = old
        .iter()
        .flat_map(|r| [r.source.start, r.source.end])
        .chain(new.iter().flat_map(|r| [r.source.start, r.source.end]))
        .collect();
    boundaries.sort_unstable();
    boundaries.dedup();

    // Collect maximal sweep cells with a stable (old run, new run) key.
    struct Cell {
        old_index: usize,
        new_index: usize,
        range: Span,
    }
    let mut cells: Vec<Cell> = Vec::new();
    let mut window_start: Option<usize> = None;
    let mut current_key: Option<(usize, usize)> = None;
    let mut current_end = 0usize;

    for w in boundaries.windows(2) {
        let (a, b) = (w[0], w[1]);
        if b <= a {
            continue;
        }
        let oi = old
            .iter()
            .position(|r| r.source.contains(a))
            .or_else(|| old.iter().position(|r| r.source.end == a));
        let ni = new
            .iter()
            .position(|r| r.source.contains(a))
            .or_else(|| new.iter().position(|r| r.source.end == a));
        let key = match (oi, ni) {
            (Some(o), Some(n)) => Some((o, n)),
            _ => None,
        };
        match (current_key, key) {
            (Some(ck), Some(k)) if ck == k => {
                current_end = b;
            }
            _ => {
                if let (Some(start), Some((oi, ni))) = (window_start.take(), current_key) {
                    cells.push(Cell {
                        old_index: oi,
                        new_index: ni,
                        range: Span::new(start, current_end),
                    });
                }
                window_start = Some(a);
                current_key = key;
                current_end = b;
            }
        }
    }
    if let (Some(start), Some((oi, ni))) = (window_start.take(), current_key) {
        cells.push(Cell {
            old_index: oi,
            new_index: ni,
            range: Span::new(start, current_end),
        });
    }

    // Partner counts drive segmentation classification: a run overlapping
    // several runs on the other side is the coarser partition.
    let old_partners: Vec<usize> = old
        .iter()
        .enumerate()
        .map(|(oi, _)| {
            cells
                .iter()
                .filter(|c| c.old_index == oi)
                .map(|c| c.new_index)
                .collect::<std::collections::BTreeSet<usize>>()
                .len()
        })
        .collect();
    let new_partners: Vec<usize> = new
        .iter()
        .enumerate()
        .map(|(ni, _)| {
            cells
                .iter()
                .filter(|c| c.new_index == ni)
                .map(|c| c.old_index)
                .collect::<std::collections::BTreeSet<usize>>()
                .len()
        })
        .collect();

    let mut pairs: Vec<RunComparison> = cells
        .iter()
        .map(|c| {
            classify_cell(
                c.old_index,
                c.new_index,
                c.range,
                old.get(c.old_index),
                new.get(c.new_index),
                old_partners.get(c.old_index).copied().unwrap_or(1) > 1,
                new_partners.get(c.new_index).copied().unwrap_or(1) > 1,
            )
        })
        .collect();

    // Runs absent from the overlay (defensive; valid partitions cover all bytes).
    let seen_old: BTreeMap<usize, ()> = pairs
        .iter()
        .filter_map(|c| c.old_index.map(|i| (i, ())))
        .collect();
    let seen_new: BTreeMap<usize, ()> = pairs
        .iter()
        .filter_map(|c| c.new_index.map(|i| (i, ())))
        .collect();
    for (i, run) in old.iter().enumerate() {
        if !seen_old.contains_key(&i) {
            pairs.push(RunComparison {
                kind: RunDiffKind::LegacyOnly,
                range: run.source,
                old_index: Some(i),
                new_index: None,
                old_span: Some(run.source),
                new_span: None,
                old_script: Some(run.script),
                new_script: None,
                old_direction: Some(run.direction),
                new_direction: None,
                attribute_mismatch: false,
                message: format!("old run #{i} {} has no recomputed run", run.source),
            });
        }
    }
    for (i, run) in new.iter().enumerate() {
        if !seen_new.contains_key(&i) {
            pairs.push(RunComparison {
                kind: RunDiffKind::NewOnly,
                range: run.source,
                old_index: None,
                new_index: Some(i),
                old_span: None,
                new_span: Some(run.source),
                old_script: None,
                new_script: Some(run.script),
                old_direction: None,
                new_direction: Some(run.direction),
                attribute_mismatch: false,
                message: format!("new run #{i} {} has no old run", run.source),
            });
        }
    }

    let differences: Vec<RunDifference> = pairs
        .iter()
        .filter(|c| c.kind.is_difference())
        .map(|c| RunDifference {
            kind: c.kind,
            range: c.range,
            old_index: c.old_index,
            new_index: c.new_index,
            message: c.message.clone(),
        })
        .collect();

    let mut counts = DiffCounts::default();
    for c in &pairs {
        if c.kind == RunDiffKind::Matched {
            counts.matched += 1;
        }
        if c.old_script
            .zip(c.new_script)
            .map(|(a, b)| a != b)
            .unwrap_or(false)
        {
            counts.script += 1;
        }
        if c.old_direction
            .zip(c.new_direction)
            .map(|(a, b)| a != b)
            .unwrap_or(false)
        {
            counts.direction += 1;
        }
        match c.kind {
            RunDiffKind::BoundaryShifted => counts.boundary += 1,
            RunDiffKind::LegacyMergesNew | RunDiffKind::LegacySplitsNew => counts.segmentation += 1,
            RunDiffKind::LegacyOnly | RunDiffKind::NewOnly => counts.missing += 1,
            _ => {}
        }
    }

    MigrationReport {
        fingerprint: String::new(),
        text_bytes: old
            .iter()
            .map(|r| r.source.end)
            .max()
            .unwrap_or(0)
            .max(new.iter().map(|r| r.source.end).max().unwrap_or(0)),
        old_run_count: old.len(),
        new_run_count: new.len(),
        comparisons: pairs,
        identical: differences.is_empty(),
        differences,
        counts,
        cold_reference_equal: false,
    }
}

fn classify_cell(
    old_index: usize,
    new_index: usize,
    range: Span,
    old_run: Option<&LegacyRun>,
    new_run: Option<&ShapedRun>,
    old_coarser: bool,
    new_coarser: bool,
) -> RunComparison {
    let (old_span, old_script, old_dir) = match old_run {
        Some(r) => {
            let (span, script, direction) = run_labels(r);
            (Some(span), Some(script), Some(direction))
        }
        None => (None, None, None),
    };
    let (new_span, new_script, new_dir) = match new_run {
        Some(r) => {
            let (span, script, direction) = new_run_labels(r);
            (Some(span), Some(script), Some(direction))
        }
        None => (None, None, None),
    };
    let script_mismatch = old_script
        .zip(new_script)
        .map(|(a, b)| a != b)
        .unwrap_or(false);
    let dir_mismatch = old_dir.zip(new_dir).map(|(a, b)| a != b).unwrap_or(false);
    let attribute_mismatch = script_mismatch || dir_mismatch;

    let exact_span = matches!((old_span, new_span), (Some(o), Some(n)) if o == n);
    let kind = if exact_span {
        match (script_mismatch, dir_mismatch) {
            (false, false) => RunDiffKind::Matched,
            (true, false) => RunDiffKind::ScriptChanged,
            (false, true) => RunDiffKind::DirectionChanged,
            (true, true) => RunDiffKind::AttributesChanged,
        }
    } else if old_run.is_none() {
        RunDiffKind::LegacyOnly
    } else if new_run.is_none() {
        RunDiffKind::NewOnly
    } else if old_coarser && !new_coarser {
        RunDiffKind::LegacyMergesNew
    } else if new_coarser && !old_coarser {
        RunDiffKind::LegacySplitsNew
    } else {
        // Both sides shift boundaries across the cell grid, or a 1:1 pair has
        // moved edges.
        RunDiffKind::BoundaryShifted
    };

    let mut message = match kind {
        RunDiffKind::Matched => format!(
            "old run #{old_index} {span_o} {script_o:?}/{dir_o:?} matches new run #{new_index} {span_n} {script_n:?}/{dir_n:?}",
            span_o = old_span.unwrap_or(range),
            script_o = old_script.unwrap_or(Script::Unknown),
            dir_o = old_dir.unwrap_or(Direction::Ltr),
            span_n = new_span.unwrap_or(range),
            script_n = new_script.unwrap_or(Script::Unknown),
            dir_n = new_dir.unwrap_or(Direction::Ltr)
        ),
        RunDiffKind::ScriptChanged => format!(
            "same span {}: old script {:?} != recomputed {:?}",
            old_span.unwrap_or(range), old_script, new_script
        ),
        RunDiffKind::DirectionChanged => format!(
            "same span {}: old direction {:?} != recomputed {:?}",
            old_span.unwrap_or(range), old_dir, new_dir
        ),
        RunDiffKind::AttributesChanged => format!(
            "same span {}: old {:?}/{:?} != recomputed {:?}/{:?}",
            old_span.unwrap_or(range), old_script, old_dir, new_script, new_dir
        ),
        RunDiffKind::LegacyMergesNew => format!(
            "old run #{old_index} {} merges several recomputed runs; cell {} aligns with new run #{new_index} {}",
            old_span.unwrap_or(range), range, new_span.unwrap_or(range)
        ),
        RunDiffKind::LegacySplitsNew => format!(
            "old run #{old_index} {} is split across recomputed run #{new_index} {}; cell {}",
            old_span.unwrap_or(range), new_span.unwrap_or(range), range
        ),
        RunDiffKind::BoundaryShifted => format!(
            "boundary alignment differs on cell {}: old run #{old_index} {} vs new run #{new_index} {}",
            range,
            old_span.map(|s| s.to_string()).unwrap_or_else(|| "?".into()),
            new_span.map(|s| s.to_string()).unwrap_or_else(|| "?".into())
        ),
        RunDiffKind::LegacyOnly => format!("old run #{old_index} {} has no new counterpart", old_span.map(|s| s.to_string()).unwrap_or_default()),
        RunDiffKind::NewOnly => format!("new run #{new_index} {} has no old counterpart", new_span.map(|s| s.to_string()).unwrap_or_default()),
    };
    if attribute_mismatch
        && !matches!(
            kind,
            RunDiffKind::ScriptChanged
                | RunDiffKind::DirectionChanged
                | RunDiffKind::AttributesChanged
        )
    {
        message.push_str(&format!(
            "; attributes also differ: old {:?}/{:?} vs new {:?}/{:?}",
            old_script, old_dir, new_script, new_dir
        ));
    }

    RunComparison {
        kind,
        range,
        old_index: Some(old_index),
        new_index: Some(new_index),
        old_span,
        new_span,
        old_script,
        new_script,
        old_direction: old_dir,
        new_direction: new_dir,
        attribute_mismatch,
        message,
    }
}

/// Failure injection points for migration orchestration tests. The variant is
/// checked at the corresponding fence; the active layout is never replaced on
/// an injected error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MigrationFailpoint {
    #[default]
    None,
    /// After the old file parsed and validated, before rebuilding.
    AfterParseBeforeBuild,
    /// After the new paragraph was built, before run comparison.
    AfterBuildBeforeDiff,
    /// After the full conversion and report, immediately before publish.
    AfterReportBeforePublish,
}

/// Lifecycle stage of a migration job keyed by source-file fingerprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStage {
    Started,
    Staged,
    Interrupted,
    Published,
    Failed,
}

/// In-memory record of one import/retry attempt for an old file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobRecord {
    pub fingerprint: String,
    pub source_path: String,
    pub stage: JobStage,
    pub attempts: u32,
    pub last_error: Option<String>,
}

/// Durable checkpoint written next to an optional state directory. Checkpoints
/// are a small dependency-free line format; the source snapshot itself is the
/// authoritative retry input and is never modified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationCheckpoint {
    pub fingerprint: String,
    pub source_path: String,
    pub stage: String,
    pub old_runs: usize,
    pub new_runs: usize,
    pub differences: usize,
    pub error: Option<String>,
}

impl MigrationCheckpoint {
    fn from_staged(staged: &StagedMigration, stage: &str, error: Option<String>) -> Self {
        Self {
            fingerprint: staged.fingerprint.clone(),
            source_path: staged
                .source_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            stage: stage.to_owned(),
            old_runs: staged.snapshot.runs.len(),
            new_runs: staged.paragraph.runs.len(),
            differences: staged.report.differences.len(),
            error,
        }
    }

    fn render(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "STYLEGLYPH-MIGRATION/1");
        let _ = writeln!(out, "fingerprint={}", self.fingerprint);
        let _ = writeln!(out, "source_path={}", self.source_path);
        let _ = writeln!(out, "stage={}", self.stage);
        let _ = writeln!(out, "old_runs={}", self.old_runs);
        let _ = writeln!(out, "new_runs={}", self.new_runs);
        let _ = writeln!(out, "differences={}", self.differences);
        if let Some(err) = &self.error {
            let one_line: String = err
                .chars()
                .map(|c| {
                    if c == '\n' || c == '\r' || c == '=' {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
            let _ = writeln!(out, "error={one_line}");
        }
        out
    }

    /// Parse a checkpoint document (best effort; unknown lines are ignored).
    pub fn parse(input: &str) -> Option<Self> {
        let mut cp = Self {
            fingerprint: String::new(),
            source_path: String::new(),
            stage: String::new(),
            old_runs: 0,
            new_runs: 0,
            differences: 0,
            error: None,
        };
        for line in input.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            match k {
                "fingerprint" => cp.fingerprint = v.to_owned(),
                "source_path" => cp.source_path = v.to_owned(),
                "stage" => cp.stage = v.to_owned(),
                "old_runs" => cp.old_runs = v.parse().unwrap_or(0),
                "new_runs" => cp.new_runs = v.parse().unwrap_or(0),
                "differences" => cp.differences = v.parse().unwrap_or(0),
                "error" => cp.error = Some(v.to_owned()),
                _ => {}
            }
        }
        if cp.fingerprint.is_empty() || cp.stage.is_empty() {
            None
        } else {
            Some(cp)
        }
    }
}

/// A fully converted migration waiting for publication. Its data is owned by the
/// caller until [`MigrationStore::publish`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedMigration {
    pub fingerprint: String,
    pub source_path: Option<PathBuf>,
    pub snapshot: LegacySnapshot,
    pub paragraph: Paragraph,
    pub report: MigrationReport,
}

/// The currently active (published) layout. Migration never mutates an active
/// layout in place; publication replaces the stored `Arc`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveLayout {
    pub id: String,
    pub revision: u64,
    pub fingerprint: Option<String>,
    pub source_path: Option<PathBuf>,
    pub paragraph: Arc<Paragraph>,
    /// The old snapshot view, retained for as long as this layout is active.
    pub legacy: Option<Arc<LegacySnapshot>>,
    pub report: Option<Arc<MigrationReport>>,
}

/// Outcome of a one-call stage+publish migration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationReceipt {
    pub fingerprint: String,
    pub active: Arc<ActiveLayout>,
    pub report: MigrationReport,
    pub published: bool,
}

/// Transactional migration store. Keeps the active layout behind a lock, a
/// retryable job registry keyed by file fingerprint and optional durable
/// checkpoints.
pub struct MigrationStore {
    active: RwLock<Option<Arc<ActiveLayout>>>,
    jobs: RwLock<BTreeMap<String, JobRecord>>,
    failpoint: RwLock<MigrationFailpoint>,
    state_dir: RwLock<Option<PathBuf>>,
}

impl Default for MigrationStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MigrationStore {
    pub fn new() -> Self {
        Self {
            active: RwLock::new(None),
            jobs: RwLock::new(BTreeMap::new()),
            failpoint: RwLock::new(MigrationFailpoint::None),
            state_dir: RwLock::new(None),
        }
    }

    /// Directory for `<fingerprint>.state` checkpoints. Created on first write.
    pub fn set_state_dir(&self, dir: impl AsRef<Path>) {
        *self.state_dir.write().expect("migration state lock") = Some(dir.as_ref().to_path_buf());
    }

    pub fn set_failpoint(&self, failpoint: MigrationFailpoint) {
        *self.failpoint.write().expect("migration failpoint lock") = failpoint;
    }

    pub fn active(&self) -> Option<Arc<ActiveLayout>> {
        self.active.read().expect("migration active lock").clone()
    }

    pub fn jobs(&self) -> Vec<JobRecord> {
        self.jobs
            .read()
            .expect("migration jobs lock")
            .values()
            .cloned()
            .collect()
    }

    pub fn job(&self, fingerprint: &str) -> Option<JobRecord> {
        self.jobs
            .read()
            .expect("migration jobs lock")
            .get(fingerprint)
            .cloned()
    }

    /// Read a durable checkpoint for a fingerprint from the state directory.
    pub fn checkpoint(&self, fingerprint: &str) -> Option<MigrationCheckpoint> {
        let dir = self
            .state_dir
            .read()
            .expect("migration state lock")
            .clone()?;
        let path = checkpoint_path(&dir, fingerprint);
        let body = fs::read_to_string(path).ok()?;
        MigrationCheckpoint::parse(&body)
    }

    /// Install the layout currently in use before any migration (test/host
    /// integration hook). Returns the published active handle.
    pub fn install_active(&self, id: impl Into<String>, paragraph: Paragraph) -> Arc<ActiveLayout> {
        let mut guard = self.active.write().expect("migration active lock");
        let revision = guard.as_ref().map(|a| a.revision + 1).unwrap_or(1);
        let active = Arc::new(ActiveLayout {
            id: id.into(),
            revision,
            fingerprint: None,
            source_path: None,
            paragraph: Arc::new(paragraph),
            legacy: None,
            report: None,
        });
        *guard = Some(active.clone());
        active
    }

    /// Parse, validate and rebuild one legacy file without touching the active
    /// layout. The same path can be staged repeatedly; each call is a fresh,
    /// deterministic conversion from the unchanged old file.
    pub fn stage_file(
        &self,
        path: impl AsRef<Path>,
        options: &ParagraphOptions,
        fonts: &FontBook,
    ) -> Result<StagedMigration, EngineError> {
        let path = path.as_ref();
        let bytes = fs::read(path).map_err(|e| {
            EngineError::Io(format!(
                "cannot read legacy snapshot {}: {e}",
                path.display()
            ))
        })?;
        let text = std::str::from_utf8(&bytes).map_err(|e| {
            EngineError::LegacyFormat(format!(
                "legacy snapshot {} is not valid UTF-8: {e}",
                path.display()
            ))
        })?;
        let mut snapshot = LegacySnapshot::parse(text)?;
        snapshot.source_path = Some(path.to_path_buf());
        let fingerprint = snapshot.fingerprint.clone();
        self.touch_job(&fingerprint, path);

        if *self.failpoint.read().expect("failpoint lock")
            == MigrationFailpoint::AfterParseBeforeBuild
        {
            return self.interrupt(
                &fingerprint,
                path,
                JobStage::Failed,
                "injected failure after parse before build",
            );
        }

        let paragraph = match crate::shape_paragraph(&snapshot.text, options, fonts) {
            Ok(p) => p,
            Err(e) => {
                self.record_error(&fingerprint, &e);
                let _ = self.write_checkpoint(&MigrationCheckpoint {
                    fingerprint: fingerprint.clone(),
                    source_path: path.display().to_string(),
                    stage: "failed".into(),
                    old_runs: snapshot.runs.len(),
                    new_runs: 0,
                    differences: 0,
                    error: Some(e.to_string()),
                });
                return Err(e);
            }
        };

        if *self.failpoint.read().expect("failpoint lock")
            == MigrationFailpoint::AfterBuildBeforeDiff
        {
            let err = EngineError::Migration("injected failure after build before diff".into());
            self.record_error(&fingerprint, &err);
            let _ = self.write_checkpoint(&MigrationCheckpoint {
                fingerprint: fingerprint.clone(),
                source_path: path.display().to_string(),
                stage: "failed".into(),
                old_runs: snapshot.runs.len(),
                new_runs: paragraph.runs.len(),
                differences: 0,
                error: Some(err.to_string()),
            });
            return Err(err);
        }

        let mut report = compare_runs(&snapshot.runs, &paragraph.runs);
        report.fingerprint = fingerprint.clone();
        report.text_bytes = snapshot.text.len();
        let cold = crate::reference::cold(&snapshot.text, options, fonts)?;
        let reference = crate::reference::compare(&paragraph, &cold);
        report.cold_reference_equal = reference.equal;
        if !reference.equal {
            let err = EngineError::Invariant(format!(
                "migrated layout failed cold reference: {}",
                reference.reason
            ));
            self.record_error(&fingerprint, &err);
            return Err(err);
        }

        let staged = StagedMigration {
            fingerprint: fingerprint.clone(),
            source_path: Some(path.to_path_buf()),
            snapshot,
            paragraph,
            report,
        };
        self.set_stage(&fingerprint, JobStage::Staged, None);
        let cp = MigrationCheckpoint::from_staged(&staged, "staged", None);
        self.write_checkpoint(&cp)?;
        Ok(staged)
    }

    /// Atomically switch the active layout to a fully staged migration. This is
    /// the only operation that replaces the current layout. The published
    /// checkpoint is written before the in-memory swap, so a checkpoint IO
    /// failure cannot leave a half-switched active layout.
    pub fn publish(&self, staged: StagedMigration) -> Result<Arc<ActiveLayout>, EngineError> {
        let fingerprint = staged.fingerprint.clone();
        let cp = MigrationCheckpoint::from_staged(&staged, "published", None);
        self.write_checkpoint(&cp)?;
        let mut guard = self.active.write().expect("migration active lock");
        let revision = guard.as_ref().map(|a| a.revision + 1).unwrap_or(1);
        let active = Arc::new(ActiveLayout {
            id: format!("legacy-migration-{fingerprint}"),
            revision,
            fingerprint: Some(fingerprint.clone()),
            source_path: staged.source_path.clone(),
            paragraph: Arc::new(staged.paragraph),
            legacy: Some(Arc::new(staged.snapshot)),
            report: Some(Arc::new(staged.report)),
        });
        *guard = Some(active.clone());
        drop(guard);
        self.set_stage(&fingerprint, JobStage::Published, None);
        Ok(active)
    }

    /// Alias for [`MigrationStore::migrate_file`] using the import vocabulary.
    pub fn import_file(
        &self,
        path: impl AsRef<Path>,
        options: &ParagraphOptions,
        fonts: &FontBook,
    ) -> Result<MigrationReceipt, EngineError> {
        self.migrate_file(path, options, fonts)
    }

    /// Stage and publish one legacy file in a single retryable operation. Any
    /// failure before publication leaves the active layout untouched; calling
    /// again with the same path retries the whole conversion.
    pub fn migrate_file(
        &self,
        path: impl AsRef<Path>,
        options: &ParagraphOptions,
        fonts: &FontBook,
    ) -> Result<MigrationReceipt, EngineError> {
        let staged = self.stage_file(path, options, fonts)?;
        if *self.failpoint.read().expect("failpoint lock")
            == MigrationFailpoint::AfterReportBeforePublish
        {
            let err = EngineError::Migration(
                "injected failure after conversion before publish; active layout unchanged".into(),
            );
            let cp =
                MigrationCheckpoint::from_staged(&staged, "interrupted", Some(err.to_string()));
            self.write_checkpoint(&cp)?;
            self.set_stage(
                &staged.fingerprint,
                JobStage::Interrupted,
                Some(err.to_string()),
            );
            return Err(err);
        }
        let report = staged.report.clone();
        let active = self.publish(staged)?;
        Ok(MigrationReceipt {
            fingerprint: active.fingerprint.clone().unwrap_or_default(),
            active,
            report,
            published: true,
        })
    }

    fn state_dir(&self) -> Option<PathBuf> {
        self.state_dir.read().expect("migration state lock").clone()
    }

    fn write_checkpoint(&self, cp: &MigrationCheckpoint) -> Result<(), EngineError> {
        let Some(dir) = self.state_dir() else {
            return Ok(());
        };
        fs::create_dir_all(&dir)
            .map_err(|e| EngineError::Io(format!("create state dir {}: {e}", dir.display())))?;
        let path = checkpoint_path(&dir, &cp.fingerprint);
        let tmp = dir.join(format!(".{}.tmp-{}", cp.fingerprint, std::process::id()));
        fs::write(&tmp, cp.render())
            .map_err(|e| EngineError::Io(format!("write checkpoint {}: {e}", tmp.display())))?;
        fs::rename(&tmp, &path)
            .map_err(|e| EngineError::Io(format!("publish checkpoint {}: {e}", path.display())))?;
        Ok(())
    }

    fn touch_job(&self, fingerprint: &str, path: &Path) {
        let mut jobs = self.jobs.write().expect("migration jobs lock");
        let rec = jobs
            .entry(fingerprint.to_owned())
            .or_insert_with(|| JobRecord {
                fingerprint: fingerprint.to_owned(),
                source_path: String::new(),
                stage: JobStage::Started,
                attempts: 0,
                last_error: None,
            });
        rec.attempts += 1;
        rec.source_path = path.display().to_string();
        if rec.stage == JobStage::Failed || rec.stage == JobStage::Interrupted {
            rec.stage = JobStage::Started;
            rec.last_error = None;
        }
    }

    fn set_stage(&self, fingerprint: &str, stage: JobStage, error: Option<String>) {
        let mut jobs = self.jobs.write().expect("migration jobs lock");
        if let Some(rec) = jobs.get_mut(fingerprint) {
            rec.stage = stage;
            rec.last_error = error;
        }
    }

    fn record_error(&self, fingerprint: &str, err: &EngineError) {
        self.set_stage(fingerprint, JobStage::Failed, Some(err.to_string()));
    }

    fn interrupt<T>(
        &self,
        fingerprint: &str,
        path: &Path,
        stage: JobStage,
        message: &str,
    ) -> Result<T, EngineError> {
        let err = EngineError::Migration(message.to_owned());
        self.record_error(fingerprint, &err);
        self.write_checkpoint(&MigrationCheckpoint {
            fingerprint: fingerprint.to_owned(),
            source_path: path.display().to_string(),
            stage: if stage == JobStage::Failed {
                "failed"
            } else {
                "interrupted"
            }
            .into(),
            old_runs: 0,
            new_runs: 0,
            differences: 0,
            error: Some(err.to_string()),
        })?;
        Err(err)
    }
}

fn checkpoint_path(dir: &Path, fingerprint: &str) -> PathBuf {
    dir.join(format!("{fingerprint}.state"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_run(start: usize, end: usize, script: Script, dir: Direction) -> LegacyRun {
        LegacyRun {
            source: Span::new(start, end),
            script,
            direction: dir,
        }
    }

    fn new_run(start: usize, end: usize, script: Script, dir: Direction) -> ShapedRun {
        ShapedRun {
            source: Span::new(start, end),
            script,
            direction: dir,
            level: 0,
            clusters: Vec::new(),
            feature_revision: 1,
        }
    }

    #[test]
    fn identical_partitions_report_no_differences() {
        let old = vec![
            old_run(0, 6, Script::Latin, Direction::Ltr),
            old_run(6, 7, Script::Common, Direction::Ltr),
            old_run(7, 21, Script::Arabic, Direction::Rtl),
            old_run(21, 22, Script::Common, Direction::Rtl),
            old_run(22, 28, Script::Han, Direction::Ltr),
        ];
        let new = vec![
            new_run(0, 6, Script::Latin, Direction::Ltr),
            new_run(6, 7, Script::Common, Direction::Ltr),
            new_run(7, 21, Script::Arabic, Direction::Rtl),
            new_run(21, 22, Script::Common, Direction::Rtl),
            new_run(22, 28, Script::Han, Direction::Ltr),
        ];
        let report = compare_runs(&old, &new);
        assert!(report.identical);
        assert_eq!(report.differences.len(), 0);
        assert_eq!(report.comparisons.len(), 5);
        assert_eq!(report.counts.matched, 5);
        assert!(report.render().contains("identical=true"));
    }

    #[test]
    fn script_and_direction_changes_are_marked_separately() {
        let old = vec![old_run(0, 9, Script::Han, Direction::Rtl)];
        let new = vec![new_run(0, 9, Script::Latin, Direction::Ltr)];
        let report = compare_runs(&old, &new);
        assert!(!report.identical);
        let kinds: Vec<RunDiffKind> = report.differences.iter().map(|d| d.kind).collect();
        assert!(kinds.contains(&RunDiffKind::AttributesChanged));
        assert_eq!(report.counts.script, 1);
        assert_eq!(report.counts.direction, 1);
    }

    #[test]
    fn coarse_legacy_run_is_classified_as_merge() {
        // text "abc中文" = 9 bytes; new engine separates Latin (0..3) and Han (3..9).
        let old = vec![old_run(0, 9, Script::Latin, Direction::Ltr)];
        let new = vec![
            new_run(0, 3, Script::Latin, Direction::Ltr),
            new_run(3, 9, Script::Han, Direction::Ltr),
        ];
        let report = compare_runs(&old, &new);
        assert!(!report.identical);
        assert!(report
            .comparisons
            .iter()
            .any(|c| c.kind == RunDiffKind::LegacyMergesNew));
        assert_eq!(report.counts.segmentation, 2);
        // The Han segment also carries a script attribute difference.
        assert_eq!(report.counts.script, 1);
    }

    #[test]
    fn fine_legacy_runs_are_classified_as_split() {
        let old = vec![
            old_run(0, 3, Script::Latin, Direction::Ltr),
            old_run(3, 6, Script::Han, Direction::Ltr),
            old_run(6, 9, Script::Han, Direction::Ltr),
        ];
        let new = vec![
            new_run(0, 3, Script::Latin, Direction::Ltr),
            new_run(3, 9, Script::Han, Direction::Ltr),
        ];
        let report = compare_runs(&old, &new);
        assert!(report
            .comparisons
            .iter()
            .any(|c| c.kind == RunDiffKind::LegacySplitsNew));
        // Both fine Han cells align to the single merged new Han run.
        assert_eq!(report.counts.segmentation, 2);
    }

    #[test]
    fn shifted_boundary_grid_is_flagged_as_difference() {
        let old = vec![
            old_run(0, 5, Script::Latin, Direction::Ltr),
            old_run(5, 9, Script::Han, Direction::Ltr),
        ];
        let new = vec![
            new_run(0, 4, Script::Latin, Direction::Ltr),
            new_run(4, 9, Script::Han, Direction::Ltr),
        ];
        let report = compare_runs(&old, &new);
        assert!(!report.identical);
        assert!(report.differences.iter().any(|d| matches!(
            d.kind,
            RunDiffKind::BoundaryShifted
                | RunDiffKind::LegacyMergesNew
                | RunDiffKind::LegacySplitsNew
        )));
        assert!(report.render().contains("DIFF"));
    }

    #[test]
    fn checkpoint_round_trips() {
        let cp = MigrationCheckpoint {
            fingerprint: "leg1-abc".into(),
            source_path: "/tmp/x.snapshot".into(),
            stage: "interrupted".into(),
            old_runs: 5,
            new_runs: 5,
            differences: 0,
            error: Some("boom".into()),
        };
        let parsed = MigrationCheckpoint::parse(&cp.render()).unwrap();
        assert_eq!(parsed, cp);
    }
}
