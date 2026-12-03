//! Hit testing, logical selection and visual highlight fragments.

use crate::model::*;

fn nearest_line(layout: &LayoutResult, y: i32) -> &VisualLine {
    layout.lines.iter().min_by_key(|line| {
        let top = line.y; let bottom = line.y + line.height;
        if y < top { top - y } else if y > bottom { y - bottom } else { 0 }
    }).expect("layout always has a line")
}

fn line_carets(line: &VisualLine) -> Vec<(usize, Affinity, usize, i32)> {
    let mut out = Vec::new();
    for c in &line.clusters { for caret in &c.carets { out.push((caret.byte_offset, caret.affinity, c.cluster_index, caret.x)); } }
    out.sort_by_key(|entry| entry.3);
    out.dedup();
    out
}

pub fn hit_test(layout: &LayoutResult, point: Point) -> Result<Hit, EngineError> {
    let line = nearest_line(layout, point.y);
    let carets = line_carets(line);
    if carets.is_empty() { return Ok(Hit { byte_offset: 0, affinity: Affinity::Leading, line: line.index, cluster_index: 0, distance: point.x.abs() }); }
    let mut best = carets[0];
    let mut distance = (point.x - best.3).abs();
    for candidate in carets.into_iter().skip(1) {
        let d = (point.x - candidate.3).abs();
        if d < distance || (d == distance && candidate.3 <= point.x && best.3 > point.x) { best = candidate; distance = d; }
    }
    Ok(Hit { byte_offset: best.0, affinity: best.1, line: line.index, cluster_index: best.2, distance })
}

fn clamp_offset(text: &str, offset: usize) -> usize {
    let mut x = offset.min(text.len());
    while x > 0 && !text.is_char_boundary(x) { x -= 1; }
    x
}

pub fn make_selection(analysis: &Analysis, layout: &LayoutResult, anchor: Hit, focus: Hit) -> Result<Selection, EngineError> {
    let a = clamp_offset(&analysis.text, anchor.byte_offset);
    let b = clamp_offset(&analysis.text, focus.byte_offset);
    let source = Span::new(a.min(b), a.max(b));
    let mut highlights = Vec::new();
    for line in &layout.lines {
        let mut current: Option<Highlight> = None;
        for cluster in &line.clusters {
            if cluster.source.intersects(source.clone()) {
                match current.as_mut() {
                    Some(h) if h.x + h.width == cluster.x => { h.width += cluster.width; h.source = h.source.clone().union(cluster.source.clone()); }
                    Some(_) => { highlights.push(current.take().unwrap()); current = Some(Highlight { line: line.index, x: cluster.x, width: cluster.width, source: cluster.source.clone() }); }
                    None => current = Some(Highlight { line: line.index, x: cluster.x, width: cluster.width, source: cluster.source.clone() }),
                }
            } else if let Some(h) = current.take() { highlights.push(h); }
        }
        if let Some(h) = current { highlights.push(h); }
    }
    let copied = analysis.text[source.start..source.end].to_owned();
    Ok(Selection { source, anchor, focus, highlights, copied })
}

pub fn project_hit(layout: &LayoutResult, hit: &Hit) -> Option<Point> {
    let line = layout.lines.get(hit.line)?;
    if line.clusters.is_empty() { return Some(Point { x: 0, y: line.y + line.height / 2 }); }
    let preferred = line.clusters.iter().find(|cluster| cluster.cluster_index == hit.cluster_index)
        .and_then(|cluster| cluster.carets.iter().find(|caret| caret.byte_offset == hit.byte_offset && caret.affinity == hit.affinity));
    let caret = preferred.or_else(|| line.clusters.iter().flat_map(|cluster| &cluster.carets)
        .find(|caret| caret.byte_offset == hit.byte_offset && caret.affinity == hit.affinity))
        .or_else(|| line.clusters.iter().flat_map(|cluster| &cluster.carets)
            .find(|caret| caret.byte_offset == hit.byte_offset))?;
    Some(Point { x: caret.x, y: line.y + line.height / 2 })
}

pub fn round_trip(layout: &LayoutResult, point: Point) -> Result<(Hit, Point), EngineError> {
    let hit = hit_test(layout, point)?;
    let projected = project_hit(layout, &hit).ok_or_else(|| EngineError::Invariant("hit has no projectable caret".into()))?;
    Ok((hit, projected))
}

pub fn move_caret(layout: &LayoutResult, hit: &Hit, visual_delta: i32) -> Result<Hit, EngineError> {
    let line = layout.lines.get(hit.line).ok_or_else(|| EngineError::Invariant("hit line is stale".into()))?;
    let carets = line_carets(line);
    let pos = carets.iter().position(|c| c.0 == hit.byte_offset && c.1 == hit.affinity).unwrap_or(0);
    let next = (pos as i32 + visual_delta).clamp(0, carets.len().saturating_sub(1) as i32) as usize;
    let c = carets[next];
    Ok(Hit { byte_offset: c.0, affinity: c.1, line: line.index, cluster_index: c.2, distance: 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn para(s:&str)->Paragraph { crate::shape_paragraph(s,&ParagraphOptions{width:80,..Default::default()},&crate::fallback::fixture_fonts()).unwrap() }
    #[test] fn copy_is_logical_not_visual() { let p=para("ab אב"); let s=make_selection(&p.analysis,&p.layout,Hit{byte_offset:0,affinity:Affinity::Leading,line:0,cluster_index:0,distance:0},Hit{byte_offset:p.analysis.text.len(),affinity:Affinity::Trailing,line:0,cluster_index:0,distance:0}).unwrap(); assert_eq!(s.copied,"ab אב"); }
    #[test] fn hit_projects_to_caret() { let p=para("office"); let (h,q)=round_trip(&p.layout,Point{x:15,y:0}).unwrap(); let h2=hit_test(&p.layout,q).unwrap(); assert_eq!((h.byte_offset,h.affinity),(h2.byte_offset,h2.affinity)); }
    #[test] fn empty_paragraph_hit_round_trips() { let p=para(""); let h=hit_test(&p.layout,Point{x:0,y:0}).unwrap(); let q=project_hit(&p.layout,&h).expect("empty-line hit projects"); let h2=hit_test(&p.layout,q).unwrap(); assert_eq!((h.byte_offset,h.affinity),(h2.byte_offset,h2.affinity)); assert_eq!(h.byte_offset,0); }
}
