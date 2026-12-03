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
    let logical: Vec<LogicalCluster> = flattened.into_iter().enumerate().map(|(index, cluster)| LogicalCluster {
        index, break_after: break_opportunity(&analysis.text, &cluster), hard_break: hard_break(&analysis.text, &cluster), cluster
    }).collect();
    let line_indices = fit_lines(&logical, width);
    let mut lines = Vec::new();
    let mut all_carets = Vec::new();
    for (line_no, indices) in line_indices.iter().enumerate() {
        let visual = bidi_reorder(indices, &logical, analysis.direction);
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
    validate_rule_placement(&result, &shaping::flatten(runs))?;
    Ok(result)
}

/// A configured replacement is one shaped cluster and must be placed as a
/// whole on exactly one line: wrapping must never split an indivisible rule
/// match (or any mapping-backed rule cluster).
fn validate_rule_placement(layout: &LayoutResult, clusters: &[ShapedCluster]) -> Result<(), EngineError> {
    for (index, cluster) in clusters.iter().enumerate() {
        if cluster.source_map.rule_id.is_none() { continue; }
        let placements: Vec<&PositionedCluster> = layout.lines.iter().flat_map(|line| &line.clusters).filter(|c| c.cluster_index == index).collect();
        if placements.len() != 1 {
            return Err(EngineError::Invariant(format!("rule replacement {:?} was split into {} line placements", cluster.source, placements.len())));
        }
        let placed = placements[0];
        if placed.source != cluster.source || placed.width != cluster.visual_width() {
            return Err(EngineError::Invariant(format!("rule replacement {:?} lost its source/width during placement", cluster.source)));
        }
    }
    Ok(())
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
}
