//! Width-constrained layout and visual run ordering.

use crate::model::*;
use crate::shaping;

#[derive(Clone, Debug)]
struct LogicalCluster { index: usize, cluster: ShapedCluster, break_after: bool, hard_break: bool }

fn break_opportunity(text: &str, cluster: &ShapedCluster) -> bool {
    let slice = &text[cluster.source.start..cluster.source.end];
    slice.chars().last().map(|c| is_whitespace(c) || matches!(c, '-' | '/' | '\u{3001}' | '\u{3002}')).unwrap_or(false)
}

fn hard_break(text: &str, cluster: &ShapedCluster) -> bool { text[cluster.source.start..cluster.source.end].contains('\n') }

/// Source spans of atoms made solely of directional isolate/embedding
/// controls. They have no glyph and no caret, so they never take part in
/// fitting or visual ordering while their bytes stay in the logical text.
fn directional_control_spans(analysis: &Analysis) -> Vec<Span> {
    analysis.atoms.iter()
        .filter(|atom| !atom.codepoints.is_empty() && atom.codepoints.iter().all(|p| is_directional_control(p.ch)))
        .map(|atom| atom.source.clone())
        .collect()
}

fn bidi_reorder(indices: &[usize], clusters: &[LogicalCluster], base: Direction) -> Vec<usize> {
    let mut out = indices.to_vec();
    let mut i = 0;
    while i < out.len() {
        let level = clusters[out[i]].cluster.level;
        let mut j = i + 1;
        while j < out.len() && clusters[out[j]].cluster.level == level { j += 1; }
        if level % 2 == 1 { out[i..j].reverse(); }
        i = j;
    }
    if base == Direction::Rtl { out.reverse(); }
    out
}

fn fit_lines(clusters: &[LogicalCluster], width: i32) -> Vec<Vec<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    while start < clusters.len() {
        let mut used = 0;
        let mut end = start;
        let mut last_break = None;
        while end < clusters.len() {
            let w = clusters[end].cluster.visual_width();
            if end > start && used + w > width { break; }
            used += w;
            if clusters[end].break_after { last_break = Some(end + 1); }
            end += 1;
            if clusters[end - 1].hard_break { break; }
        }
        if end == start { end += 1; }
        else if end < clusters.len() && !clusters[end - 1].hard_break { if let Some(b) = last_break { if b > start { end = b; } } }
        lines.push((start..end).collect());
        start = end;
    }
    if lines.is_empty() { lines.push(Vec::new()); }
    lines
}

fn absolute_carets(cluster: &ShapedCluster, x: i32) -> Vec<CaretStop> {
    cluster.carets.iter().map(|c| CaretStop {
        byte_offset: c.byte_offset,
        x: if cluster.direction == Direction::Rtl { x + cluster.advance - c.x } else { x + c.x },
        affinity: c.affinity,
        kind: c.kind,
    }).collect()
}

pub fn layout(analysis: &Analysis, runs: &[ShapedRun], width: i32, line_height: i32) -> Result<LayoutResult, EngineError> {
    if width <= 0 { return Err(EngineError::InvalidWidth); }
    if line_height <= 0 { return Err(EngineError::InvalidLineHeight); }
    let flattened = shaping::flatten(runs);
    let hidden = directional_control_spans(analysis);
    let logical: Vec<LogicalCluster> = flattened.into_iter().enumerate()
        .filter(|(_, cluster)| !hidden.contains(&cluster.source))
        .map(|(index, cluster)| LogicalCluster {
            index, break_after: break_opportunity(&analysis.text, &cluster), hard_break: hard_break(&analysis.text, &cluster), cluster
        }).collect();
    // Line breaking stays logical; wrapping must not swallow the inline bidi
    // reorder, so every wrapped line is reordered independently against the
    // paragraph base direction.
    let line_indices = fit_lines(&logical, width);
    let base_direction = analysis.direction;
    let mut lines = Vec::new();
    let mut all_carets = Vec::new();
    for (line_no, indices) in line_indices.iter().enumerate() {
        let visual = bidi_reorder(indices, &logical, base_direction);
        let mut x = 0;
        let mut positioned = Vec::new();
        for (visual_index, idx) in visual.iter().copied().enumerate() {
            let item = &logical[idx];
            let w = item.cluster.visual_width();
            let carets = absolute_carets(&item.cluster, x);
            all_carets.extend(carets.clone());
            positioned.push(PositionedCluster { cluster_index: item.index, source: item.cluster.source.clone(), x, y: line_no as i32 * line_height, width: w, line: line_no, visual_index, direction: item.cluster.direction, carets });
            x += w;
        }
        lines.push(VisualLine { index: line_no, y: line_no as i32 * line_height, height: line_height, width: x, clusters: positioned });
    }
    all_carets.sort_by_key(|c| (c.byte_offset, c.x, match c.affinity { Affinity::Leading => 0, Affinity::Trailing => 1 }));
    all_carets.dedup();
    let result = LayoutResult { width, line_height, lines, carets: all_carets };
    validate_layout(&result)?;
    Ok(result)
}

pub fn validate_layout(layout: &LayoutResult) -> Result<(), EngineError> {
    for line in &layout.lines {
        let mut x = 0;
        for cluster in &line.clusters {
            if cluster.x != x || cluster.width < 0 { return Err(EngineError::Invariant(format!("line {} has non-contiguous geometry", line.index))); }
            x += cluster.width;
        }
        if x != line.width || x > layout.width && line.clusters.len() > 1 { return Err(EngineError::Invariant(format!("line {} width mismatch", line.index))); }
    }
    Ok(())
}

pub fn caret_geometry(layout: &LayoutResult, offset: usize, affinity: Affinity) -> Option<Point> {
    for line in &layout.lines {
        for cluster in &line.clusters {
            if let Some(c) = cluster.carets.iter().find(|c| c.byte_offset == offset && c.affinity == affinity) { return Some(Point { x: c.x, y: line.y + line.height / 2 }); }
        }
    }
    for line in &layout.lines {
        for cluster in &line.clusters {
            if let Some(c) = cluster.carets.iter().find(|c| c.byte_offset == offset) { return Some(Point { x: c.x, y: line.y + line.height / 2 }); }
        }
    }
    None
}

pub fn visual_sources(layout: &LayoutResult) -> Vec<Vec<Span>> { layout.lines.iter().map(|l| l.clusters.iter().map(|c| c.source.clone()).collect()).collect() }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn wraps_without_splitting_ligature() { let fonts=crate::fallback::fixture_fonts(); let a=crate::text::analyze("fi fi",Direction::Ltr); let r=crate::shaping::shape(&a,&fonts,&FeatureSet::default()).unwrap(); let l=layout(&a,&r,20,10).unwrap(); assert!(l.lines.len()>=2); assert_eq!(l.lines[0].clusters[0].source,Span::new(0,2)); }
    #[test] fn rtl_run_is_visualized() { let fonts=crate::fallback::fixture_fonts(); let a=crate::text::analyze("ab اب",Direction::Ltr); let r=crate::shaping::shape(&a,&fonts,&FeatureSet::default()).unwrap(); let l=layout(&a,&r,200,10).unwrap(); let rtl:Vec<_>=l.lines[0].clusters.iter().filter(|c|c.direction==Direction::Rtl).collect(); assert!(rtl.len()>=2); assert!(rtl[0].source.start>rtl[1].source.start); }

    fn shaped(text: &str, base: Direction) -> (Analysis, Vec<ShapedRun>) {
        let fonts = crate::fallback::fixture_fonts();
        let a = crate::text::analyze(text, base);
        let r = crate::shaping::shape(&a, &fonts, &FeatureSet::default()).unwrap();
        (a, r)
    }

    #[test]
    fn each_wrapped_line_reorders_on_its_own() {
        // Logical: five Latin, space, three Hebrew, space, four Latin. A tight
        // width splits the paragraph so the Hebrew run starts line 0 and ends
        // line 1; every line must still form its own visual order instead of
        // falling back to logical order after wrapping.
        let (a, r) = shaped("abcde אבג fghi", Direction::Ltr);
        let l = layout(&a, &r, 60, 10).unwrap();
        assert!(l.lines.len() >= 2, "paragraph must wrap");
        for line in &l.lines {
            for window in line.clusters.windows(2) {
                if window[0].direction == Direction::Rtl && window[1].direction == Direction::Rtl {
                    assert!(window[0].source.start > window[1].source.start, "RTL clusters must descend logically on screen");
                }
                if window[0].direction == Direction::Ltr && window[1].direction == Direction::Ltr {
                    assert!(window[0].source.start < window[1].source.start, "LTR clusters must ascend logically on screen");
                }
            }
        }
    }

    #[test]
    fn rtl_paragraph_anchors_lines_on_the_right_level() {
        let (a, r) = shaped("אב גד", Direction::Rtl);
        let l = layout(&a, &r, 200, 10).unwrap();
        let order: Vec<usize> = l.lines[0].clusters.iter().map(|c| c.source.start).collect();
        let mut logical: Vec<usize> = order.clone();
        logical.sort();
        assert_ne!(order, logical, "RTL paragraph level must reverse the line");
        assert_eq!(order, logical.into_iter().rev().collect::<Vec<_>>());
    }

    #[test]
    fn directional_isolate_controls_have_no_visual_presence() {
        // U+202B RLE and U+202C PDF bracket the middle letter.
        let text = format!("a\u{202b}b\u{202c}c");
        let (a, r) = shaped(&text, Direction::Ltr);
        let control_spans: Vec<Span> = a.atoms.iter()
            .filter(|atom| atom.codepoints.iter().all(|p| is_directional_control(p.ch)))
            .map(|atom| atom.source.clone()).collect();
        assert_eq!(control_spans.len(), 2);
        for run in &r {
            for cluster in &run.clusters {
                if control_spans.contains(&cluster.source) {
                    assert_eq!(cluster.advance, 0);
                    assert!(cluster.glyphs.is_empty());
                    assert!(cluster.carets.is_empty(), "isolate control must not create a caret");
                }
            }
        }
        let l = layout(&a, &r, 200, 10).unwrap();
        let visible: Vec<Span> = l.lines.iter().flat_map(|line| line.clusters.iter().map(|c| c.source.clone())).collect();
        for span in &control_spans { assert!(!visible.contains(span), "isolate control must not become a visible cluster"); }
        // All published carets belong to visible clusters; the control-only
        // clusters contributed none.
        let caret_owners: Vec<usize> = l.lines.iter().flat_map(|line| line.clusters.iter().flat_map(|c| c.carets.iter().map(|caret| caret.byte_offset))).collect();
        assert!(caret_owners.iter().all(|off| !control_spans.iter().any(|s| s.start < *off && *off < s.end)));
        // The visible letters keep their logical spans and contiguous geometry.
        assert_eq!(visible, vec![Span::new(0, 1), Span::new(4, 5), Span::new(8, 9)]);
    }
}
