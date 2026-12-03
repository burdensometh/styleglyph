//! Cluster-level font fallback.

use crate::model::*;

fn presentation_requires_color(atom: &AtomicSpan, features: &FeatureSet) -> bool {
    features.emoji_presentation && atom.codepoints.iter().any(|p| p.ch == '\u{fe0f}')
}

pub fn choose_face(atom: &AtomicSpan, fonts: &FontBook, features: &FeatureSet) -> Result<FontDecision, EngineError> {
    if fonts.faces.is_empty() { return Err(EngineError::EmptyFontBook); }
    let wants_color = presentation_requires_color(atom, features);
    let visible: Vec<char> = atom.codepoints.iter().map(|p| p.ch).filter(|c| !is_join_control(*c) && !is_directional_control(*c) && !is_variation_selector(*c)).collect();
    Ok(choose_for_visible(&visible, wants_color, fonts))
}

/// Choose one face for an explicit replacement glyph sequence produced by a
/// configured rule. The rule mapping keeps the sequence together in one
/// cluster, so the same "one face per cluster" rule applies.
pub fn choose_face_for_chars(chars: &[char], fonts: &FontBook, features: &FeatureSet) -> Result<FontDecision, EngineError> {
    if fonts.faces.is_empty() { return Err(EngineError::EmptyFontBook); }
    let wants_color = features.emoji_presentation && chars.iter().any(|c| *c == '\u{fe0f}');
    let visible: Vec<char> = chars.iter().copied().filter(|c| !is_join_control(*c) && !is_directional_control(*c) && !is_variation_selector(*c)).collect();
    Ok(choose_for_visible(&visible, wants_color, fonts))
}

fn choose_for_visible(visible: &[char], wants_color: bool, fonts: &FontBook) -> FontDecision {
    for face in fonts.preferred_faces() {
        if wants_color && !face.color { continue; }
        if visible.iter().all(|c| face.covers(*c)) {
            return FontDecision { face_id: face.id.clone(), uncovered: Vec::new(), reason: if wants_color { "full cluster coverage with requested emoji presentation".into() } else { "first preferred face covering the atomic cluster".into() } };
        }
    }
    for face in &fonts.faces {
        if wants_color && !face.color { continue; }
        if visible.iter().all(|c| face.covers(*c)) {
            return FontDecision { face_id: face.id.clone(), uncovered: Vec::new(), reason: "fallback face covers the atomic cluster".into() };
        }
    }
    let base = visible.iter().copied().find(|c| !is_mark(*c) && !is_join_control(*c) && !is_directional_control(*c) && !is_variation_selector(*c));
    let first = base
        .and_then(|base| fonts.preferred_faces().into_iter().find(|face| face.covers(base)))
        .or_else(|| fonts.preferred_faces().first().copied())
        .unwrap_or(&fonts.faces[0]);
    let uncovered = visible.iter().copied().filter(|c| !first.covers(*c)).collect();
    FontDecision { face_id: first.id.clone(), uncovered, reason: "no face covers the full atomic cluster; preserve the base face and emit one missing cluster".into() }
}

pub fn fixture_fonts() -> FontBook {
    use std::collections::BTreeMap;
    fn face(id: &str, coverage: Vec<(char,char)>, default_advance: i32, color: bool) -> FontFace {
        let mut advances = BTreeMap::new();
        advances.insert(' ', default_advance / 2);
        advances.insert('i', default_advance / 2);
        advances.insert('W', default_advance + default_advance / 2);
        FontFace { id: id.into(), revision: 1, coverage, advances, mark_anchors: BTreeMap::new(), default_advance, color }
    }
    FontBook {
        revision: 1,
        preferred: vec!["LatinSans".into(), "ArabicNaskh".into(), "CjkSquare".into(), "EmojiColor".into()],
        faces: vec![
            face("LatinSans", vec![('\u{0020}','\u{024f}'), ('\u{0300}','\u{036f}')], 10, false),
            face("ArabicNaskh", vec![('\u{0600}','\u{06ff}'), ('\u{0750}','\u{077f}')], 11, false),
            face("CjkSquare", vec![('\u{3000}','\u{30ff}'), ('\u{4e00}','\u{9fff}')], 16, false),
            face("EmojiColor", vec![('\u{2600}','\u{27ff}'), ('\u{1f300}','\u{1faff}')], 18, true),
        ],
    }
}

pub fn coverage_report(atom: &AtomicSpan, fonts: &FontBook) -> Vec<(String, Vec<char>)> {
    fonts.faces.iter().map(|face| {
        let missing = atom.codepoints.iter().map(|p| p.ch).filter(|c| !is_variation_selector(*c) && !is_join_control(*c) && !face.covers(*c)).collect();
        (face.id.clone(), missing)
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn fallback_is_cluster_safe() { let a = crate::text::analyze("ب\u{64e}", Direction::Rtl); let d = choose_face(&a.atoms[0], &fixture_fonts(), &FeatureSet::default()).unwrap(); assert_eq!(d.face_id, "ArabicNaskh"); assert!(d.uncovered.is_empty()); }
}
