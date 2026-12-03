//! Synthetic shaping rules with explicit cluster maps.
//!
//! The legacy built-in `fi` ligature and per-atom shaping paths are preserved
//! verbatim for source that no configured replacement rule claims. Configured
//! rules are planned by [`crate::rules`] and emit mapping-backed clusters whose
//! advance and caret geometry share one source→glyph basis.

use crate::fallback;
use crate::model::*;
use crate::rules::{self, RuleMatch};

pub use crate::model::ReplacementRule;

/// Salt separating rule-generated glyph ids from ordinary/mark/ligature ids.
const RULE_GLYPH_SALT: u32 = 11;

fn glyph_id(face: &str, ch: char, salt: u32) -> u32 {
    let mut h = 2166136261u32;
    for b in face.as_bytes().iter().copied().chain(ch.to_string().bytes()) { h = (h ^ b as u32).wrapping_mul(16777619); }
    h ^ salt
}

fn control_cluster(atom: &AtomicSpan, decision: FontDecision) -> ShapedCluster {
    ShapedCluster { source: atom.source.clone(), glyphs: Vec::new(), advance: 0, script: atom.script, direction: atom.direction, level: atom.level, face_id: decision.face_id.clone(), carets: vec![CaretStop { byte_offset: atom.source.start, x: 0, affinity: Affinity::Leading, kind: CaretKind::ClusterEdge }, CaretStop { byte_offset: atom.source.end, x: 0, affinity: Affinity::Trailing, kind: CaretKind::ClusterEdge }], decision, source_map: SourceMap::legacy(atom.source.clone(), 0, 0) }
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
    let glyph_count = glyphs.len();
    ShapedCluster { source: atom.source.clone(), glyphs, advance, script: atom.script, direction: atom.direction, level: atom.level, face_id: face.id.clone(), carets, decision, source_map: SourceMap::legacy(atom.source.clone(), glyph_count, advance) }
}

fn can_ligate(a: &AtomicSpan, b: &AtomicSpan, text: &str) -> bool {
    a.direction == Direction::Ltr && b.direction == Direction::Ltr && &text[a.source.start..b.source.end] == "fi"
}

fn ligature(a: &AtomicSpan, b: &AtomicSpan, face: &FontFace, decision: FontDecision) -> ShapedCluster {
    let source = a.source.clone().union(b.source.clone());
    let advance = face.advance('f') + face.advance('i') - 2;
    let middle = a.source.end;
    let glyph = Glyph { id: glyph_id(&face.id, 'ﬁ', 1), source: source.clone(), advance, offset: (0,0), face_id: face.id.clone(), missing: false };
    let carets = vec![CaretStop { byte_offset: source.start, x: 0, affinity: Affinity::Leading, kind: CaretKind::ClusterEdge }, CaretStop { byte_offset: middle, x: advance / 2, affinity: Affinity::Leading, kind: CaretKind::Internal }, CaretStop { byte_offset: source.end, x: advance, affinity: Affinity::Trailing, kind: CaretKind::ClusterEdge }];
    ShapedCluster { source: source.clone(), glyphs: vec![glyph], advance, script: Script::Latin, direction: Direction::Ltr, level: a.level, face_id: face.id.clone(), carets, decision, source_map: SourceMap::legacy(source, 1, advance) }
}

/// Build the mapping-backed cluster for one configured rule match. The rule
/// mapping is authoritative for glyph sequence, advance sum and caret basis.
fn rule_cluster(match_: &RuleMatch, fonts: &FontBook, features: &FeatureSet) -> Result<ShapedCluster, EngineError> {
    let decision = fallback::choose_face_for_chars(&match_.outputs, fonts, features)?;
    let face = fonts.face(&decision.face_id).ok_or_else(|| EngineError::Invariant("fallback selected an absent face".into()))?;
    let mut glyphs = Vec::with_capacity(match_.outputs.len());
    let mut advances = Vec::with_capacity(match_.outputs.len());
    for ch in &match_.outputs {
        if is_mark(*ch) && features.mark_positioning {
            glyphs.push(Glyph { id: glyph_id(&face.id, *ch, RULE_GLYPH_SALT), source: match_.source.clone(), advance: 0, offset: (0, -4), face_id: face.id.clone(), missing: !face.covers(*ch) });
            advances.push(0);
        } else {
            let advance = face.advance(*ch);
            glyphs.push(Glyph { id: glyph_id(&face.id, *ch, RULE_GLYPH_SALT), source: match_.source.clone(), advance, offset: (0, 0), face_id: face.id.clone(), missing: !face.covers(*ch) });
            advances.push(advance);
        }
    }
    let weights: Vec<i32> = match_.source_points.iter().map(|p| face.advance(p.ch)).collect();
    let geometry = rules::rule_geometry(&match_.rule_id, match_.source.clone(), &match_.source_points, &advances, &weights);
    let advance: i32 = advances.iter().sum();
    Ok(ShapedCluster {
        source: match_.source.clone(),
        glyphs,
        advance,
        script: match_.script,
        direction: match_.direction,
        level: match_.level,
        face_id: face.id.clone(),
        carets: geometry.carets,
        decision,
        source_map: geometry.map,
    })
}

fn contextual_arabic(cluster: &mut ShapedCluster, joins_left: bool, joins_right: bool) {
    if cluster.script != Script::Arabic || cluster.glyphs.is_empty() { return; }
    let salt = match (joins_left, joins_right) { (true,true) => 3, (true,false) => 2, (false,true) => 1, _ => 0 };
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

/// Shape with no configured replacement rules; preserves the original public
/// signature and the exact built-in `fi` behavior.
pub fn shape(analysis: &Analysis, fonts: &FontBook, features: &FeatureSet) -> Result<Vec<ShapedRun>, EngineError> {
    shape_with_rules(analysis, fonts, features, &[])
}

/// Shape with a configurable rule set. Planned rule matches own whole atomic
/// spans; every other atom follows the legacy path (face fallback, synthetic
/// clusters and the built-in `fi` ligature), so rule misses keep their exact
/// old glyph results.
pub fn shape_with_rules(analysis: &Analysis, fonts: &FontBook, features: &FeatureSet, rules: &[ReplacementRule]) -> Result<Vec<ShapedRun>, EngineError> {
    rules::validate_rules(rules)?;
    let planned = rules::plan_matches(analysis, rules);
    // Atom ownership lets the sequential loop skip rule spans and prevents
    // the built-in fi merge from swallowing a rule-owned second atom.
    let mut owner: Vec<Option<usize>> = vec![None; analysis.atoms.len()];
    for (match_index, m) in planned.iter().enumerate() {
        for atom_index in m.atom_start..m.atom_end { owner[atom_index] = Some(match_index); }
    }
    let mut clusters = Vec::new();
    let mut i = 0;
    while i < analysis.atoms.len() {
        if let Some(match_index) = owner[i] {
            let m = &planned[match_index];
            if i == m.atom_start { clusters.push(rule_cluster(m, fonts, features)?); }
            i = m.atom_end;
            continue;
        }
        let atom = &analysis.atoms[i];
        let decision = fallback::choose_face(atom, fonts, features)?;
        let face = fonts.face(&decision.face_id).ok_or_else(|| EngineError::Invariant("fallback selected an absent face".into()))?;
        if features.ligatures && i + 1 < analysis.atoms.len() && owner[i + 1].is_none() && can_ligate(atom, &analysis.atoms[i + 1], &analysis.text) {
            let other = fallback::choose_face(&analysis.atoms[i + 1], fonts, features)?;
            if other.face_id == decision.face_id && decision.uncovered.is_empty() && other.uncovered.is_empty() { clusters.push(ligature(atom, &analysis.atoms[i + 1], face, decision)); i += 2; continue; }
        }
        clusters.push(simple_cluster(atom, face, decision, features));
        i += 1;
    }
    if features.contextual_forms {
        for i in 0..clusters.len() {
            let left = i > 0 && clusters[i-1].script == Script::Arabic && clusters[i-1].direction == clusters[i].direction;
            let right = i + 1 < clusters.len() && clusters[i+1].script == Script::Arabic && clusters[i+1].direction == clusters[i].direction;
            contextual_arabic(&mut clusters[i], left, right);
        }
    }
    let mut runs = Vec::new();
    for cluster in clusters { push_run(&mut runs, cluster, features.revision); }
    validate_partition(analysis, &runs)?;
    validate_caret_boundaries(analysis, &runs)?;
    validate_source_maps(&runs)?;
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

/// Every caret offset must name a legal UTF-8 byte boundary of the source.
pub fn validate_caret_boundaries(analysis: &Analysis, runs: &[ShapedRun]) -> Result<(), EngineError> {
    for c in runs.iter().flat_map(|r| &r.clusters) {
        for caret in &c.carets {
            if caret.byte_offset > analysis.text.len() || !analysis.text.is_char_boundary(caret.byte_offset) {
                return Err(EngineError::InvalidUtf8Boundary(caret.byte_offset));
            }
        }
    }
    Ok(())
}

/// Rule mappings must be ordered partitions of their cluster source, reference
/// valid glyph indices and close on the cluster advance (the common basis).
pub fn validate_source_maps(runs: &[ShapedRun]) -> Result<(), EngineError> {
    for c in runs.iter().flat_map(|r| &r.clusters) {
        let Some(rule_id) = &c.source_map.rule_id else { continue; };
        let entries = &c.source_map.entries;
        if entries.is_empty() { return Err(EngineError::Invariant(format!("rule {rule_id} cluster {:?} has an empty source map", c.source))); }
        let mut cursor = c.source.start;
        let mut expected_x = 0i32;
        for entry in entries {
            if entry.source.start != cursor || entry.source.end <= entry.source.start {
                return Err(EngineError::Invariant(format!("rule {rule_id} map entry {:?} does not partition cluster {:?}", entry.source, c.source)));
            }
            for gi in &entry.glyphs {
                if *gi >= c.glyphs.len() { return Err(EngineError::Invariant(format!("rule {rule_id} map references glyph {gi} out of range"))); }
            }
            if entry.x_start != expected_x {
                return Err(EngineError::Invariant(format!("rule {rule_id} map x discontinuity at {:?}: {} != {}", entry.source, entry.x_start, expected_x)));
            }
            if entry.x_end < entry.x_start {
                return Err(EngineError::Invariant(format!("rule {rule_id} map negative-width entry {:?}", entry.source)));
            }
            expected_x = entry.x_end;
            cursor = entry.source.end;
        }
        if cursor != c.source.end { return Err(EngineError::Invariant(format!("rule {rule_id} map ends at {cursor}, cluster ends at {}", c.source.end))); }
        let last = entries.last().unwrap();
        if last.x_end != c.advance {
            return Err(EngineError::Invariant(format!("rule {rule_id} map advance {} != cluster advance {}", last.x_end, c.advance)));
        }
        // Caret x coordinates must stay on the shared advance axis.
        for caret in &c.carets {
            if caret.x < 0 || caret.x > c.advance.max(0) {
                return Err(EngineError::Invariant(format!("rule {rule_id} caret at {} x={} outside advance {}", caret.byte_offset, caret.x, c.advance)));
            }
        }
    }
    Ok(())
}

pub fn flatten(runs: &[ShapedRun]) -> Vec<ShapedCluster> { runs.iter().flat_map(|r| r.clusters.clone()).collect() }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn fi_ligature_has_internal_caret() { let a = crate::text::analyze("fix", Direction::Ltr); let r = shape(&a, &fallback::fixture_fonts(), &FeatureSet::default()).unwrap(); assert_eq!(r[0].clusters[0].source.end, 2); assert!(r[0].clusters[0].carets.iter().any(|c| c.kind == CaretKind::Internal)); }
    #[test] fn missing_mark_is_not_split() { let a = crate::text::analyze("中\u{301}", Direction::Ltr); let r = shape(&a, &fallback::fixture_fonts(), &FeatureSet::default()).unwrap(); assert_eq!(r[0].clusters.len(), 1); assert!(r[0].clusters[0].glyphs[0].missing); }
}
