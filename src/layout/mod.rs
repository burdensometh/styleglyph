//! Width-constrained layout, visual run ordering and justified spacing.
//!
//! Wrapping and bidi reordering own line ownership and visual order. After
//! that, the justification pass distributes a line's surplus target width
//! over eligible stretchable whitespace gaps (ordinary paragraph spaces),
//! while name and inline-code regions stay fixed. Cluster boxes and every
//! absolute caret are rebuilt from the allocated widths so hit testing,
//! caret projection and highlights all follow the new coordinates.

use std::collections::BTreeMap;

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

/// Build absolute carets for a cluster whose effective box width may differ
/// from its shaped advance because a stretchable whitespace gap was widened.
/// The legacy formula is used unchanged when nothing was stretched, preserving
/// every baseline coordinate exactly. A stretched gap is a single whitespace
/// cluster with only its two edge carets; those endpoints are moved to the new
/// box edges with the cluster's bidi mirroring. Internal stops (not expected
/// on gaps) are scaled proportionally as a defensive fallback.
fn positioned_carets(cluster: &ShapedCluster, x: i32, natural: i32, effective: i32) -> Vec<CaretStop> {
    if effective == natural {
        return absolute_carets(cluster, x);
    }
    cluster.carets.iter().map(|c| {
        let nx = if c.kind == CaretKind::ClusterEdge {
            if cluster.direction == Direction::Rtl {
                // Logical start (local x=0) sits at the visual right edge.
                if c.x <= 0 { x + effective } else { x }
            } else if c.x <= 0 {
                x
            } else {
                x + effective
            }
        } else if natural > 0 {
            let scaled = (c.x as i64 * effective as i64 / natural as i64) as i32;
            if cluster.direction == Direction::Rtl { x + effective - scaled } else { x + scaled }
        } else {
            x
        };
        CaretStop { byte_offset: c.byte_offset, x: nx, affinity: c.affinity, kind: c.kind }
    }).collect()
}

/// Layout with the default editor justification policy (justification on over
/// ordinary ASCII spaces, no explicit regions). The four-argument signature is
/// the stable engine entry point used by direct callers and older tests.
pub fn layout(analysis: &Analysis, runs: &[ShapedRun], width: i32, line_height: i32) -> Result<LayoutResult, EngineError> {
    layout_with_justification(analysis, runs, width, line_height, &Justification::default())
}

/// Layout using the paragraph options' effective justification configuration.
/// Both the cold pipeline and the incremental cache path go through this so
/// cached snapshots and cold reference rebuilds always agree.
pub fn layout_with_options(analysis: &Analysis, runs: &[ShapedRun], options: &ParagraphOptions) -> Result<LayoutResult, EngineError> {
    layout_with_justification(analysis, runs, options.width, options.line_height, &options.effective_justification())
}

/// Full layout with an explicit justification configuration.
pub fn layout_with_justification(analysis: &Analysis, runs: &[ShapedRun], width: i32, line_height: i32, justify: &Justification) -> Result<LayoutResult, EngineError> {
    if width <= 0 { return Err(EngineError::InvalidWidth); }
    if line_height <= 0 { return Err(EngineError::InvalidLineHeight); }
    let flattened = shaping::flatten(runs);
    let logical: Vec<LogicalCluster> = flattened.into_iter().enumerate().map(|(index, cluster)| LogicalCluster {
        index, break_after: break_opportunity(&analysis.text, &cluster), hard_break: hard_break(&analysis.text, &cluster), cluster
    }).collect();
    let line_indices = fit_lines(&logical, width);
    let regions = crate::justify::resolve_regions(&analysis.text, justify);
    let mut lines = Vec::new();
    let mut all_carets = Vec::new();
    let mut allocations = Vec::new();
    let last_line = line_indices.len().saturating_sub(1);
    for (line_no, indices) in line_indices.iter().enumerate() {
        let visual = bidi_reorder(indices, &logical, analysis.direction);
        let natural_total: i32 = visual.iter().map(|&idx| logical[idx].cluster.visual_width()).sum();
        let is_paragraph_end = line_no == last_line;

        // Eligible stretchable gaps, in visual (coordinate) order.
        let mut gap_visual_positions: Vec<usize> = Vec::new();
        if justify.enabled && !is_paragraph_end {
            for (visual_index, &idx) in visual.iter().enumerate() {
                let item = &logical[idx];
                if crate::justify::is_stretch_gap(&analysis.text, &item.cluster.source, justify.stretch, &regions) {
                    gap_visual_positions.push(visual_index);
                }
            }
        }
        let surplus = width - natural_total;
        let increments = crate::justify::distribute(surplus, gap_visual_positions.len());
        let mut add_at_visual = vec![0i32; visual.len()];
        for (k, &visual_index) in gap_visual_positions.iter().enumerate() {
            add_at_visual[visual_index] = increments[k];
        }

        let mut x = 0;
        let mut positioned = Vec::new();
        for (visual_index, idx) in visual.iter().copied().enumerate() {
            let item = &logical[idx];
            let natural = item.cluster.visual_width();
            let added = add_at_visual[visual_index];
            let effective = natural + added;
            let carets = positioned_carets(&item.cluster, x, natural, effective);
            all_carets.extend(carets.clone());
            if added != 0 {
                allocations.push(GapAllocation {
                    line: line_no,
                    cluster_index: item.index,
                    source: item.cluster.source.clone(),
                    x,
                    natural_width: natural,
                    added,
                    width: effective,
                });
            }
            positioned.push(PositionedCluster {
                cluster_index: item.index, source: item.cluster.source.clone(), x,
                y: line_no as i32 * line_height, width: effective, line: line_no,
                visual_index, direction: item.cluster.direction, carets, stretch: added,
            });
            x += effective;
        }
        lines.push(VisualLine { index: line_no, y: line_no as i32 * line_height, height: line_height, width: x, clusters: positioned });
    }
    all_carets.sort_by_key(|c| (c.byte_offset, c.x, match c.affinity { Affinity::Leading => 0, Affinity::Trailing => 1 }));
    all_carets.dedup();
    let result = LayoutResult { width, line_height, lines, carets: all_carets, allocations };
    validate_layout(&result)?;
    Ok(result)
}

pub fn validate_layout(layout: &LayoutResult) -> Result<(), EngineError> {
    let mut allocation_by_cluster: BTreeMap<(usize, usize), &GapAllocation> = BTreeMap::new();
    for a in &layout.allocations { allocation_by_cluster.insert((a.line, a.cluster_index), a); }
    for line in &layout.lines {
        let mut x = 0;
        for cluster in &line.clusters {
            if cluster.x != x || cluster.width < 0 || cluster.stretch < 0 { return Err(EngineError::Invariant(format!("line {} has non-contiguous geometry", line.index))); }
            if let Some(a) = allocation_by_cluster.get(&(line.index, cluster.cluster_index)) {
                if cluster.stretch != a.added || cluster.width != a.width || cluster.x != a.x
                    || a.natural_width + a.added != a.width {
                    return Err(EngineError::Invariant(format!("line {} allocation disagrees with cluster geometry", line.index)));
                }
            } else if cluster.stretch != 0 {
                return Err(EngineError::Invariant(format!("line {} cluster has stretch without allocation", line.index)));
            }
            x += cluster.width;
        }
        if x != line.width { return Err(EngineError::Invariant(format!("line {} width mismatch", line.index))); }
        if x > layout.width && line.clusters.len() > 1 { return Err(EngineError::Invariant(format!("line {} exceeds target width", line.index))); }
        // Every justified line that received allocations must end exactly at
        // the target width; natural lines keep whatever width they had.
        let line_alloc: i32 = layout.allocations.iter().filter(|a| a.line == line.index).map(|a| a.added).sum();
        if line_alloc > 0 && line.width != layout.width {
            return Err(EngineError::Invariant(format!("line {} allocations do not reach target width", line.index)));
        }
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
    fn para_cfg(text: &str, width: i32, cfg: &Justification) -> Paragraph {
        let fonts = crate::fallback::fixture_fonts();
        let a = crate::text::analyze(text, Direction::Ltr);
        let r = crate::shaping::shape(&a, &fonts, &FeatureSet::default()).unwrap();
        let l = layout_with_justification(&a, &r, width, 16, cfg).unwrap();
        Paragraph { analysis: a, runs: r, layout: l }
    }
    #[test] fn wraps_without_splitting_ligature() { let fonts=crate::fallback::fixture_fonts(); let a=crate::text::analyze("fi fi",Direction::Ltr); let r=crate::shaping::shape(&a,&fonts,&FeatureSet::default()).unwrap(); let l=layout(&a,&r,20,10).unwrap(); assert!(l.lines.len()>=2); assert_eq!(l.lines[0].clusters[0].source,Span::new(0,2)); }
    #[test] fn rtl_run_is_visualized() { let fonts=crate::fallback::fixture_fonts(); let a=crate::text::analyze("ab اب",Direction::Ltr); let r=crate::shaping::shape(&a,&fonts,&FeatureSet::default()).unwrap(); let l=layout(&a,&r,200,10).unwrap(); let rtl:Vec<_>=l.lines[0].clusters.iter().filter(|c|c.direction==Direction::Rtl).collect(); assert!(rtl.len()>=2); assert!(rtl[0].source.start>rtl[1].source.start); }

    #[test]
    fn justified_line_reaches_target_with_equal_gap_split() {
        // "aa bb cc" at width 54 wraps after the trailing space of "aa bb ";
        // line 0 natural 50 with two ASCII spaces; surplus 4 splits 2/2.
        let p = para_cfg("aa bb cc", 54, &Justification::default());
        assert_eq!(p.layout.lines.len(), 2);
        let line0 = &p.layout.lines[0];
        assert_eq!(line0.width, 54);
        assert_eq!(line0.clusters[0].x, 0);
        let spaces: Vec<&PositionedCluster> = line0.clusters.iter().filter(|c| c.source == Span::new(2, 3) || c.source == Span::new(5, 6)).collect();
        assert_eq!(spaces.len(), 2);
        for s in &spaces { assert_eq!(s.width, 7); assert_eq!(s.stretch, 2); }
        // Contiguous edges.
        let last = line0.clusters.last().unwrap();
        assert_eq!(last.x + last.width, 54);
        // The final line ("cc") keeps natural width.
        assert_eq!(p.layout.lines[1].width, 20);
        assert!(p.layout.allocations.iter().all(|a| a.line == 0));
    }

    #[test]
    fn last_line_and_no_gap_keep_natural_width() {
        // "abcdef" has no fi ligature and no spaces: six default-advance letters.
        let p = para_cfg("abcdef", 80, &Justification::default());
        assert_eq!(p.layout.lines.len(), 1);
        assert_eq!(p.layout.lines[0].width, 60);
        assert!(p.layout.allocations.is_empty());
        // A wrapped line without any whitespace gap (single long token breaks
        // only by cluster overflow) stays natural.
        let p2 = para_cfg("aaaaaaaaaa", 30, &Justification::default());
        assert!(p2.layout.lines.len() >= 2);
        assert!(p2.layout.allocations.is_empty());
        for line in &p2.layout.lines { assert!(line.width <= 30 || line.clusters.len() == 1); }
    }

    #[test]
    fn protected_name_and_code_regions_are_not_stretched() {
        // Region covers "bb cc" (bytes 3..8), including the space at byte 5.
        let cfg = Justification::default().with_region(InlineRegion::name(3, 8));
        let p = para_cfg("aa bb cc", 54, &cfg);
        let line0 = &p.layout.lines[0];
        // Only the ordinary space at byte 2 is eligible; it absorbs all 4.
        let ordinary = line0.clusters.iter().find(|c| c.source == Span::new(2, 3)).unwrap();
        let protected = line0.clusters.iter().find(|c| c.source == Span::new(5, 6)).unwrap();
        assert_eq!(protected.stretch, 0);
        assert_eq!(protected.width, 5);
        assert_eq!(ordinary.stretch, 4);
        assert_eq!(ordinary.width, 9);
        assert_eq!(line0.width, 54);
    }

    #[test]
    fn stretched_gap_carets_follow_new_coordinates() {
        let p = para_cfg("aa bb cc", 54, &Justification::default());
        let line0 = &p.layout.lines[0];
        // First stretched space is source [2,3) at x=20, width 7 -> [20,27).
        let gap = line0.clusters.iter().find(|c| c.source == Span::new(2, 3)).unwrap();
        assert_eq!(gap.x, 20);
        let leading = gap.carets.iter().find(|c| c.affinity == Affinity::Leading).unwrap();
        let trailing = gap.carets.iter().find(|c| c.affinity == Affinity::Trailing).unwrap();
        assert_eq!((leading.byte_offset, leading.x), (2, 20));
        assert_eq!((trailing.byte_offset, trailing.x), (3, 27));
        // Hit at the new middle of the widened gap round-trips to a legal edge.
        let h = crate::selection::hit_test(&p.layout, Point { x: 23, y: 8 }).unwrap();
        assert!(h.byte_offset == 2 || h.byte_offset == 3);
        let q = crate::selection::project_hit(&p.layout, &h).unwrap();
        let h2 = crate::selection::hit_test(&p.layout, q).unwrap();
        assert_eq!((h.byte_offset, h.affinity), (h2.byte_offset, h2.affinity));
    }
}
