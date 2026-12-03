//! Deliberately slow full-paragraph reference and structural comparison.

use crate::model::*;

pub fn cold(text: &str, options: &ParagraphOptions, fonts: &FontBook) -> Result<Paragraph, EngineError> {
    // Recreate public stages and clone every intermediate value. This remains
    // intentionally allocation-heavy so optimization work can compare against
    // an independent cold rebuild rather than another cache path.
    let analysis = crate::text::analyze(&text.to_string(), options.direction);
    let runs = crate::shaping::shape_with_rules(&analysis.clone(), &fonts.clone(), &options.features.clone(), &options.rules)?;
    let layout = crate::layout::layout(&analysis.clone(), &runs.clone(), options.width, options.line_height)?;
    Ok(Paragraph { analysis, runs, layout })
}

pub fn compare(fast: &Paragraph, reference: &Paragraph) -> DiffReport {
    let fc: Vec<&ShapedCluster> = fast.runs.iter().flat_map(|r| &r.clusters).collect();
    let rc: Vec<&ShapedCluster> = reference.runs.iter().flat_map(|r| &r.clusters).collect();
    let fast_width = fast.layout.lines.iter().map(|l| l.width).max().unwrap_or(0);
    let reference_width = reference.layout.lines.iter().map(|l| l.width).max().unwrap_or(0);
    for i in 0..fc.len().max(rc.len()) {
        match (fc.get(i), rc.get(i)) {
            (Some(a), Some(b)) if a.source == b.source && a.glyphs == b.glyphs && a.face_id == b.face_id && a.advance == b.advance && a.carets == b.carets => {}
            (Some(_), Some(_)) => return DiffReport { equal: false, first_cluster: Some(i), reason: "cluster source, glyph, face, advance or caret mismatch".into(), fast_width, reference_width },
            _ => return DiffReport { equal: false, first_cluster: Some(i), reason: "cluster count mismatch".into(), fast_width, reference_width },
        }
    }
    if fast.layout != reference.layout { return DiffReport { equal: false, first_cluster: None, reason: "line ownership, visual order or caret geometry mismatch".into(), fast_width, reference_width }; }
    DiffReport { equal: true, first_cluster: None, reason: "all structural fields agree".into(), fast_width, reference_width }
}

pub fn exhaustive_hits(paragraph: &Paragraph) -> Result<Vec<(Point, Hit, Point)>, EngineError> {
    let mut out = Vec::new();
    for line in &paragraph.layout.lines {
        for x in 0..=line.width {
            let p = Point { x, y: line.y + line.height / 2 };
            let hit = crate::selection::hit_test(&paragraph.layout, p.clone())?;
            let q = crate::selection::project_hit(&paragraph.layout, &hit).ok_or_else(|| EngineError::Invariant("unprojectable reference hit".into()))?;
            out.push((p, hit, q));
        }
    }
    Ok(out)
}

pub fn validate_round_trips(paragraph: &Paragraph) -> Result<(), EngineError> {
    for (_, hit, projected) in exhaustive_hits(paragraph)? {
        let second = crate::selection::hit_test(&paragraph.layout, projected)?;
        if hit.byte_offset != second.byte_offset || hit.affinity != second.affinity { return Err(EngineError::Invariant(format!("hit round-trip changed {:?} into {:?}", hit, second))); }
    }
    Ok(())
}

pub fn corpus() -> Vec<&'static str> { vec!["office file", "abc אבג 123", "Latin العربية 中文", "a\u{301} fi ب\u{64e}", "emoji ☀\u{fe0f} text", "wrapped אב mixed text for selection"] }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn public_pipeline_matches_cold_reference() { let f=crate::fallback::fixture_fonts(); for s in corpus(){let o=ParagraphOptions{width:60,..Default::default()};let a=crate::shape_paragraph(s,&o,&f).unwrap();let b=cold(s,&o,&f).unwrap();assert!(compare(&a,&b).equal);} }
}
