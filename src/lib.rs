//! StyleGlyph: a small, inspectable multilingual shaping and selection engine.
//! The public model deliberately keeps byte offsets authoritative and leaves
//! visual reordering to layout rather than hiding it in the shaper.

pub mod model;
pub mod text;
pub mod shaping;
pub mod fallback;
pub mod layout;
pub mod selection;
pub mod cache;
pub mod reference;
pub mod legacy;
pub mod migration;

pub use model::*;
pub use legacy::{
    load_legacy_snapshot, parse_legacy_snapshot, select as legacy_select, LegacyRun,
    LegacySelection, LegacySnapshot,
};
pub use migration::{
    compare_runs, diff_legacy_runs, import_file, import_legacy_file, migrate, migrate_file,
    migrate_legacy, migrate_legacy_snapshot, ActiveLayout, DiffCounts, MigrationCheckpoint,
    MigrationFailpoint, MigrationManager, MigrationOutcome, MigrationPlan, MigrationReceipt,
    MigrationReport, MigrationStore, JobRecord, JobStage, RunComparison, RunDifference, RunDiff,
    RunDiffKind, StagedMigration,
};

/// Compatibility alias for callers that prefer the "migrator" module name.
pub mod migrator {
    pub use crate::migration::*;
    pub use crate::legacy::{LegacyRun, LegacySelection, LegacySnapshot};
}

/// One complete cold pipeline. Incremental clients can call the individual
/// modules when they need to retain a cache or inspect an intermediate stage.
pub fn shape_paragraph(input: &str, options: &ParagraphOptions, fonts: &FontBook) -> Result<Paragraph, EngineError> {
    let analysis = text::analyze(input, options.direction);
    let runs = shaping::shape(&analysis, fonts, &options.features)?;
    let laid_out = layout::layout(&analysis, &runs, options.width, options.line_height)?;
    Ok(Paragraph { analysis, runs, layout: laid_out })
}

/// Hit test and make a logical selection in one operation, useful to small
/// integrations that do not need to retain the intermediate hit record.
pub fn select_between(paragraph: &Paragraph, start: Point, end: Point) -> Result<Selection, EngineError> {
    let a = selection::hit_test(&paragraph.layout, start)?;
    let b = selection::hit_test(&paragraph.layout, end)?;
    selection::make_selection(&paragraph.analysis, &paragraph.layout, a, b)
}
