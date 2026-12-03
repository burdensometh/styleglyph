//! Cluster-level font fallback.
//!
//! A complete display sequence (base + variation selector, or a ZWJ emoji
//! sequence) is chosen for as one atomic cluster: a single face must cover
//! every visible codepoint. When no face does, exactly one missing cluster is
//! produced that names all uncovered characters. The text/emoji presentation
//! preference of the sequence participates in the choice.

use crate::model::*;

fn wants_color(presentation: Presentation, features: &FeatureSet) -> bool {
    presentation == Presentation::Emoji && features.emoji_presentation
}

fn prefers_text(presentation: Presentation, features: &FeatureSet) -> bool {
    presentation == Presentation::Text || (presentation == Presentation::Emoji && !features.emoji_presentation)
}

fn decision(face: &FontFace, uncovered: Vec<char>, reason: &str, presentation: Presentation) -> FontDecision {
    FontDecision { face_id: face.id.clone(), missing: !uncovered.is_empty(), uncovered, reason: reason.into(), presentation }
}

pub fn choose_face(atom: &AtomicSpan, fonts: &FontBook, features: &FeatureSet) -> Result<FontDecision, EngineError> {
    if fonts.faces.is_empty() { return Err(EngineError::EmptyFontBook); }
    let presentation = atom.presentation;
    let color = wants_color(presentation, features);
    let text_style = prefers_text(presentation, features);
    let visible = atom.visible_chars();
    let covers = |face: &FontFace| visible.iter().all(|c| face.covers(*c));

    // Preference order: presentation, then the preferred list, then the rest.
    // Faces contradicting an explicit presentation are only considered after
    // every conforming face has been ruled out, and never mix within a cluster.
    let mut ordered: Vec<&FontFace> = fonts.preferred_faces();
    for face in &fonts.faces { if !ordered.iter().any(|f| f.id == face.id) { ordered.push(face); } }
    let mut strict: Vec<&FontFace> = Vec::new();
    let mut relaxed: Vec<&FontFace> = Vec::new();
    for face in ordered.iter().copied() {
        let conforms = if color { face.color } else if text_style { !face.color } else { true };
        if conforms { strict.push(face); } else { relaxed.push(face); }
    }

    for (faces, relaxed_pass) in [(strict.clone(), false), (relaxed.clone(), true)] {
        for face in faces {
            if covers(face) {
                let reason = if relaxed_pass {
                    "presentation preference relaxed because no conforming face covers the complete sequence"
                } else if color {
                    "one color face covers the complete display sequence with requested emoji presentation"
                } else if text_style {
                    "one text-style face covers the complete display sequence with requested text presentation"
                } else if atom.is_display_sequence() {
                    "one face covers the complete display sequence"
                } else {
                    "first preferred face covering the atomic cluster"
                };
                return Ok(decision(face, Vec::new(), reason, presentation));
            }
        }
    }

    // No face covers the whole sequence: keep the base face and emit a single
    // missing cluster that lists every codepoint that face cannot render.
    let base = atom.codepoints.iter().map(|p| p.ch)
        .find(|c| !is_mark(*c) && !is_join_control(*c) && !is_directional_control(*c) && !is_variation_selector(*c));
    let base_face = base
        .and_then(|b| strict.iter().chain(relaxed.iter()).find(|f| f.covers(b)).copied())
        .or_else(|| strict.first().copied())
        .or_else(|| relaxed.first().copied())
        .or_else(|| ordered.first().copied())
        .unwrap_or(&fonts.faces[0]);
    let mut uncovered: Vec<char> = Vec::new();
    for c in &visible { if !base_face.covers(*c) && !uncovered.contains(c) { uncovered.push(*c); } }
    let reason = if atom.is_display_sequence() {
        "no face covers the complete display sequence; one missing cluster keeps the base face and lists all uncovered characters"
    } else {
        "no face covers the atomic cluster; one missing cluster keeps the base face and lists all uncovered characters"
    };
    Ok(decision(base_face, uncovered, reason, presentation))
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
        let mut missing: Vec<char> = Vec::new();
        for c in atom.visible_chars() { if !face.covers(c) && !missing.contains(&c) { missing.push(c); } }
        (face.id.clone(), missing)
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn atom(s: &str) -> AtomicSpan { crate::text::analyze(s, Direction::Ltr).atoms.into_iter().next().unwrap() }
    #[test] fn fallback_is_cluster_safe() { let a = crate::text::analyze("ب\u{64e}", Direction::Rtl); let d = choose_face(&a.atoms[0], &fixture_fonts(), &FeatureSet::default()).unwrap(); assert_eq!(d.face_id, "ArabicNaskh"); assert!(d.uncovered.is_empty()); }
    #[test] fn zwj_sequence_is_one_atom() {
        let a = atom("\u{1f469}\u{200d}\u{1f4bb}");
        assert_eq!(a.codepoints.len(), 3);
        assert!(a.is_display_sequence());
    }
    #[test] fn emoji_sequence_uses_one_color_face_or_one_missing_cluster() {
        let fonts = fixture_fonts();
        for s in ["\u{1f469}\u{200d}\u{1f4bb}", "\u{2764}\u{fe0f}"] {
            let a = atom(s);
            let d = choose_face(&a, &fonts, &FeatureSet::default()).unwrap();
            if d.missing { assert!(d.uncovered.len() >= 1); } else { assert!(d.uncovered.is_empty()); }
            assert!(fonts.face(&d.face_id).unwrap().covers(*a.visible_chars().first().unwrap()));
        }
    }
    #[test] fn emoji_sequence_without_full_face_lists_every_missing_codepoint() {
        // A font book where one face covers each half of a ZWJ sequence but no
        // face covers both, so the sequence cannot be rendered by one face.
        use std::collections::BTreeMap;
        let mk = |id: &str, lo: char, hi: char| FontFace { id: id.into(), revision: 1, coverage: vec![(lo,hi)], advances: BTreeMap::new(), mark_anchors: BTreeMap::new(), default_advance: 18, color: true };
        let fonts = FontBook { revision: 1, preferred: vec!["WomanOnly".into(), "LaptopOnly".into()], faces: vec![mk("WomanOnly", '\u{1f469}', '\u{1f469}'), mk("LaptopOnly", '\u{1f4bb}', '\u{1f4bb}')] };
        let a = atom("\u{1f469}\u{200d}\u{1f4bb}");
        let d = choose_face(&a, &fonts, &FeatureSet::default()).unwrap();
        assert!(d.missing);
        assert_eq!(d.face_id, "WomanOnly");
        // The retained face renders one side, so only the other side is
        // reported missing; the cluster is still single and never mixed.
        assert_eq!(d.uncovered, vec!['\u{1f4bb}']);
    }
    #[test] fn text_presentation_prefers_non_color_face() {
        use std::collections::BTreeMap;
        let mut fonts = fixture_fonts();
        fonts.faces.push(FontFace { id: "TextSymbols".into(), revision: 1, coverage: vec![('\u{25a0}','\u{27ff}')], advances: BTreeMap::new(), mark_anchors: BTreeMap::new(), default_advance: 12, color: false });
        fonts.preferred = vec!["EmojiColor".into(), "TextSymbols".into()];
        let emoji = choose_face(&atom("\u{2764}\u{fe0f}"), &fonts, &FeatureSet::default()).unwrap();
        let text = choose_face(&atom("\u{2764}\u{fe0e}"), &fonts, &FeatureSet::default()).unwrap();
        assert_eq!(emoji.presentation, Presentation::Emoji);
        assert_eq!(emoji.face_id, "EmojiColor");
        assert_eq!(text.presentation, Presentation::Text);
        assert_eq!(text.face_id, "TextSymbols");
        assert!(!fonts.face(&text.face_id).unwrap().color);
    }
}
