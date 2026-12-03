//! Synthetic shaping rules with explicit cluster maps.

use crate::fallback;
use crate::model::*;

fn glyph_id(face: &str, ch: char, salt: u32) -> u32 {
    let mut h = 2166136261u32;
    for b in face.as_bytes().iter().copied().chain(ch.to_string().bytes()) { h = (h ^ b as u32).wrapping_mul(16777619); }
    h ^ salt
}

fn control_cluster(atom: &AtomicSpan, decision: FontDecision) -> ShapedCluster {
    ShapedCluster { source: atom.source.clone(), glyphs: Vec::new(), advance: 0, script: atom.script, direction: atom.direction, level: atom.level, face_id: decision.face_id.clone(), carets: vec![CaretStop { byte_offset: atom.source.start, x: 0, affinity: Affinity::Leading, kind: CaretKind::ClusterEdge }, CaretStop { byte_offset: atom.source.end, x: 0, affinity: Affinity::Trailing, kind: CaretKind::ClusterEdge }], decision }
}

fn simple_cluster(atom: &AtomicSpan, face: &FontFace, decision: FontDecision, features: &FeatureSet) -> ShapedCluster {
    if atom.is_control { return control_cluster(atom, decision); }
    let missing = !decision.uncovered.is_empty();
    let mut glyphs = Vec::new();
    let mut advance = 0;
    let base = atom.codepoints.iter().find(|p| !is_mark(p.ch) && !is_variation_selector(p.ch) && !is_join_control(p.ch));
    if missing {
        advance = face.default_advance;
        glyphs.push(Glyph { id: 0, source: atom.source.clone(), advance, offset: (0,0), face_id: face.id.clone(), missing: true });
    } else {
        for point in &atom.codepoints {
            if is_variation_selector(point.ch) || is_join_control(point.ch) { continue; }
            if is_mark(point.ch) && features.mark_positioning {
                glyphs.push(Glyph { id: glyph_id(&face.id, point.ch, 9), source: atom.source.clone(), advance: 0, offset: (advance / 2, -4), face_id: face.id.clone(), missing: false });
            } else {
                let a = face.advance(point.ch);
                glyphs.push(Glyph { id: glyph_id(&face.id, point.ch, 0), source: atom.source.clone(), advance: a, offset: (0,0), face_id: face.id.clone(), missing: false });
                advance += a;
            }
        }
    }
    let mut carets = vec![CaretStop { byte_offset: atom.source.start, x: 0, affinity: Affinity::Leading, kind: CaretKind::ClusterEdge }];
    if glyphs.len() > 1 && base.is_some() && atom.codepoints.iter().filter(|p| !is_mark(p.ch)).count() > 1 {
        let count = atom.codepoints.len() as i32;
        for (i,p) in atom.codepoints.iter().enumerate().skip(1) { carets.push(CaretStop { byte_offset: p.byte_span.start, x: advance * i as i32 / count, affinity: Affinity::Leading, kind: CaretKind::Internal }); }
    }
    carets.push(CaretStop { byte_offset: atom.source.end, x: advance, affinity: Affinity::Trailing, kind: CaretKind::ClusterEdge });
    ShapedCluster { source: atom.source.clone(), glyphs, advance, script: atom.script, direction: atom.direction, level: atom.level, face_id: face.id.clone(), carets, decision }
}

pub(crate) fn can_ligate(a: &AtomicSpan, b: &AtomicSpan, text: &str) -> bool {
    a.direction == Direction::Ltr && b.direction == Direction::Ltr && &text[a.source.start..b.source.end] == "fi"
}

fn ligature(a: &AtomicSpan, b: &AtomicSpan, face: &FontFace, decision: FontDecision) -> ShapedCluster {
    let source = a.source.clone().union(b.source.clone());
    let advance = face.advance('f') + face.advance('i') - 2;
    let middle = a.source.end;
    ShapedCluster {
        source: source.clone(), glyphs: vec![Glyph { id: glyph_id(&face.id, 'ﬁ', 1), source: source.clone(), advance, offset: (0,0), face_id: face.id.clone(), missing: false }], advance,
        script: Script::Latin, direction: Direction::Ltr, level: a.level, face_id: face.id.clone(), decision,
        carets: vec![CaretStop { byte_offset: source.start, x: 0, affinity: Affinity::Leading, kind: CaretKind::ClusterEdge }, CaretStop { byte_offset: middle, x: advance / 2, affinity: Affinity::Leading, kind: CaretKind::Internal }, CaretStop { byte_offset: source.end, x: advance, affinity: Affinity::Trailing, kind: CaretKind::ClusterEdge }]
    }
}

fn contextual_arabic(cluster: &mut ShapedCluster, left: Option<(Script, Direction)>, right: Option<(Script, Direction)>) {
    if cluster.script != Script::Arabic || cluster.glyphs.is_empty() { return; }
    let joins = |side: Option<(Script, Direction)>| side.map(|(s, d)| s == Script::Arabic && d == cluster.direction).unwrap_or(false);
    let salt = match (joins(left), joins(right)) { (true,true) => 3, (true,false) => 2, (false,true) => 1, _ => 0 };
    cluster.glyphs[0].id ^= salt;
}

fn push_run(runs: &mut Vec<ShapedRun>, cluster: ShapedCluster, feature_revision: u64) {
    if let Some(run) = runs.last_mut() {
        if run.script == cluster.script && run.direction == cluster.direction && run.level == cluster.level {
            run.source.end = cluster.source.end;
            run.clusters.push(cluster);
            return;
        }
    }
    runs.push(ShapedRun { source: cluster.source.clone(), script: cluster.script, direction: cluster.direction, level: cluster.level, clusters: vec![cluster], feature_revision });
}

/// Group ordered clusters into runs. Shared by the cold pipeline and the
/// incremental splice so both produce identical run boundaries.
pub(crate) fn group_runs(clusters: Vec<ShapedCluster>, feature_revision: u64) -> Vec<ShapedRun> {
    let mut runs = Vec::new();
    for cluster in clusters { push_run(&mut runs, cluster, feature_revision); }
    runs
}

/// Shape `analysis.atoms[range]` into clusters. The atoms outside the range
/// are not reshaped, but the immediate neighbours still supply the only two
/// kinds of cross-atom context this engine has: Arabic contextual joining
/// looks one cluster to each side, and ligatures pair adjacent atoms. The
/// caller must guarantee no ligature pair straddles the range boundary
/// (the incremental reshaper expands the range until that holds).
pub(crate) fn shape_window(analysis: &Analysis, range: std::ops::Range<usize>, fonts: &FontBook, features: &FeatureSet) -> Result<Vec<ShapedCluster>, EngineError> {
    let atoms = &analysis.atoms[range.clone()];
    let mut clusters = Vec::new();
    let mut i = 0;
    while i < atoms.len() {
        let atom = &atoms[i];
        let decision = fallback::choose_face(atom, fonts, features)?;
        let face = fonts.face(&decision.face_id).ok_or_else(|| EngineError::Invariant("fallback selected an absent face".into()))?;
        if features.ligatures && i + 1 < atoms.len() && can_ligate(atom, &atoms[i+1], &analysis.text) {
            let other = fallback::choose_face(&atoms[i+1], fonts, features)?;
            if other.face_id == decision.face_id && decision.uncovered.is_empty() && other.uncovered.is_empty() { clusters.push(ligature(atom, &atoms[i+1], face, decision)); i += 2; continue; }
        }
        clusters.push(simple_cluster(atom, face, decision, features));
        i += 1;
    }
    if features.contextual_forms {
        let side = |atom: Option<&AtomicSpan>| atom.map(|a| (a.script, a.direction));
        for i in 0..clusters.len() {
            let left = if i > 0 { Some((clusters[i-1].script, clusters[i-1].direction)) } else { side(range.start.checked_sub(1).and_then(|p| analysis.atoms.get(p))) };
            let right = if i + 1 < clusters.len() { Some((clusters[i+1].script, clusters[i+1].direction)) } else { side(analysis.atoms.get(range.end)) };
            contextual_arabic(&mut clusters[i], left, right);
        }
    }
    Ok(clusters)
}

pub fn shape(analysis: &Analysis, fonts: &FontBook, features: &FeatureSet) -> Result<Vec<ShapedRun>, EngineError> {
    let clusters = shape_window(analysis, 0..analysis.atoms.len(), fonts, features)?;
    let runs = group_runs(clusters, features.revision);
    validate_partition(analysis, &runs)?;
    Ok(runs)
}

pub fn validate_partition(analysis: &Analysis, runs: &[ShapedRun]) -> Result<(), EngineError> {
    let clusters: Vec<&ShapedCluster> = runs.iter().flat_map(|r| r.clusters.iter()).collect();
    if clusters.is_empty() && analysis.text.is_empty() { return Ok(()); }
    let mut cursor = 0;
    for c in clusters {
        if c.source.start != cursor || c.source.end <= c.source.start { return Err(EngineError::Invariant(format!("cluster partition gap/overlap at {cursor}: {:?}", c.source))); }
        cursor = c.source.end;
    }
    if cursor != analysis.text.len() { return Err(EngineError::Invariant(format!("cluster partition ends at {cursor}, expected {}", analysis.text.len()))); }
    Ok(())
}

pub fn flatten(runs: &[ShapedRun]) -> Vec<ShapedCluster> { runs.iter().flat_map(|r| r.clusters.clone()).collect() }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn fi_ligature_has_internal_caret() { let a = crate::text::analyze("fix", Direction::Ltr); let r = shape(&a, &fallback::fixture_fonts(), &FeatureSet::default()).unwrap(); assert_eq!(r[0].clusters[0].source.end, 2); assert!(r[0].clusters[0].carets.iter().any(|c| c.kind == CaretKind::Internal)); }
    #[test] fn missing_mark_is_not_split() { let a = crate::text::analyze("中\u{301}", Direction::Ltr); let r = shape(&a, &fallback::fixture_fonts(), &FeatureSet::default()).unwrap(); assert_eq!(r[0].clusters.len(), 1); assert!(r[0].clusters[0].glyphs[0].missing); }
}
