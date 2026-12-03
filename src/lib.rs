//! StyleGlyph: a small, inspectable multilingual shaping and selection engine.
//! The public model deliberately keeps byte offsets authoritative and leaves
//! visual reordering to layout rather than hiding it in the shaper.

pub mod model;
pub mod text;
pub mod shaping;
pub mod fallback;
pub mod layout;
pub mod justify;
pub mod selection;
pub mod cache;
pub mod reference;

pub use model::*;
pub use justify::{distribute, editor_config, is_stretch_gap, parse_code_spans, parse_name_spans, resolve_regions};

/// One complete cold pipeline. Incremental clients can call the individual
/// modules when they need to retain a cache or inspect an intermediate stage.
pub fn shape_paragraph(input: &str, options: &ParagraphOptions, fonts: &FontBook) -> Result<Paragraph, EngineError> {
    let analysis = text::analyze(input, options.direction);
    let runs = shaping::shape(&analysis, fonts, &options.features)?;
    let laid_out = layout::layout_with_options(&analysis, &runs, options)?;
    Ok(Paragraph { analysis, runs, layout: laid_out })
}

/// Hit test and make a logical selection in one operation, useful to small
/// integrations that do not need to retain the intermediate hit record.
pub fn select_between(paragraph: &Paragraph, start: Point, end: Point) -> Result<Selection, EngineError> {
    let a = selection::hit_test(&paragraph.layout, start)?;
    let b = selection::hit_test(&paragraph.layout, end)?;
    selection::make_selection(&paragraph.analysis, &paragraph.layout, a, b)
}
