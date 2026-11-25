//! Source analysis and byte-boundary validation.

use crate::model::*;

pub fn validate_boundary(text: &str, byte: usize) -> Result<(), EngineError> {
    if byte > text.len() || !text.is_char_boundary(byte) { return Err(EngineError::InvalidUtf8Boundary(byte)); }
    Ok(())
}

pub fn validate_span(text: &str, span: Span) -> Result<(), EngineError> {
    validate_boundary(text, span.start)?;
    validate_boundary(text, span.end)?;
    if span.start > span.end { return Err(EngineError::InvalidRange(span)); }
    Ok(())
}

pub fn codepoints(text: &str) -> Vec<CodePoint> {
    text.char_indices().map(|(start, ch)| {
        let end = start + ch.len_utf8();
        CodePoint { ch, byte_span: Span::new(start, end), script: script_of(ch), direction: direction_of(ch) }
    }).collect()
}

fn resolve_scripts(points: &mut [CodePoint]) {
    let mut prior = Script::Latin;
    for p in points.iter_mut() {
        if !matches!(p.script, Script::Common | Script::Inherited | Script::Unknown) { prior = p.script; }
        else if p.script == Script::Inherited { p.script = prior; }
    }
    let mut next = Script::Latin;
    for p in points.iter_mut().rev() {
        if !matches!(p.script, Script::Common | Script::Inherited | Script::Unknown) { next = p.script; }
        else if p.script == Script::Unknown { p.script = next; }
    }
}

fn resolve_directions(points: &mut [CodePoint], base: Direction) {
    let mut prior = if base == Direction::Rtl { Direction::Rtl } else { Direction::Ltr };
    for p in points.iter_mut() {
        if p.direction == Direction::Neutral { p.direction = prior; } else { prior = p.direction; }
    }
    // A common run between two unlike strong runs follows its nearest left
    // strong direction. The second pass makes the result deterministic at a
    // paragraph ending without trying to emulate a full Unicode Bidi engine.
    let mut next = prior;
    for p in points.iter_mut().rev() { if p.direction == Direction::Neutral { p.direction = next; } else { next = p.direction; } }
}

fn level_for(direction: Direction, base: Direction) -> u8 {
    if direction == base || direction == Direction::Neutral { 0 } else { 1 }
}

pub fn make_atoms(points: &[CodePoint], base: Direction) -> Vec<AtomicSpan> {
    let mut atoms = Vec::new();
    let mut i = 0;
    while i < points.len() {
        let first = &points[i];
        let mut end = i + 1;
        let control = is_directional_control(first.ch) || is_join_control(first.ch);
        // A base consumes following marks, selectors and join controls. A
        // leading mark is retained as its own atom so a malformed paragraph
        // is still observable rather than silently dropped.
        while end < points.len() {
            let c = points[end].ch;
            if is_mark(c) || is_variation_selector(c) || is_join_control(c) { end += 1; } else { break; }
        }
        let source = first.byte_span.clone().union(points[end - 1].byte_span.clone());
        let cps = points[i..end].to_vec();
        atoms.push(AtomicSpan { source, script: first.script, direction: first.direction, level: level_for(first.direction, base), codepoints: cps, is_control: control || is_directional_control(first.ch) });
        i = end;
    }
    atoms
}

pub fn analyze(text: &str, base: Direction) -> Analysis {
    let mut points = codepoints(text);
    resolve_scripts(&mut points);
    resolve_directions(&mut points, base);
    let atoms = make_atoms(&points, base);
    Analysis { text: text.to_owned(), points, atoms, direction: base, policy_revision: 1 }
}

pub fn edit_text(text: &str, edit: &Edit) -> Result<String, EngineError> {
    validate_span(text, edit.replace.clone())?;
    let mut out = String::with_capacity(text.len() + edit.insert.len());
    out.push_str(&text[..edit.replace.start]);
    out.push_str(&edit.insert);
    out.push_str(&text[edit.replace.end..]);
    Ok(out)
}

pub fn surrounding_context(analysis: &Analysis, changed: Span) -> Span {
    let mut result = changed.clone();
    for atom in &analysis.atoms {
        if atom.source.intersects(changed.clone()) || atom.source.start == changed.end || atom.source.end == changed.start {
            result = result.union(atom.source.clone());
            if let Some(index) = analysis.atoms.iter().position(|a| a.source == atom.source) {
                if index > 0 { result = result.union(analysis.atoms[index - 1].source.clone()); }
                if index + 1 < analysis.atoms.len() { result = result.union(analysis.atoms[index + 1].source.clone()); }
            }
        }
    }
    result
}

pub fn atom_at(analysis: &Analysis, byte: usize) -> Option<&AtomicSpan> { analysis.atoms.iter().find(|a| a.source.contains(byte) || byte == a.source.end) }

pub fn paragraph_words(analysis: &Analysis) -> Vec<Span> {
    let mut words = Vec::new();
    let mut current: Option<Span> = None;
    for atom in &analysis.atoms {
        let whitespace = atom.codepoints.iter().all(|p| is_whitespace(p.ch));
        if whitespace { if let Some(span) = current.take() { words.push(span); } }
        else { current = Some(current.map(|s| s.union(atom.source.clone())).unwrap_or(atom.source.clone())); }
    }
    if let Some(span) = current { words.push(span); }
    words
}

pub fn debug_boundaries(analysis: &Analysis) -> Vec<(usize, usize, Script, Direction)> { analysis.atoms.iter().map(|a| (a.source.start, a.source.end, a.script, a.direction)).collect() }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn combining_marks_stay_with_base() { let a = analyze("a\u{301}b", Direction::Ltr); assert_eq!(a.atoms.len(), 2); assert_eq!(&a.text[a.atoms[0].source.start..a.atoms[0].source.end], "a\u{301}"); }
    #[test] fn continuation_byte_is_rejected() { assert!(validate_boundary("é", 1).is_err()); }
    #[test] fn edit_preserves_utf8() { let out = edit_text("ab", &Edit { replace: Span::new(1,2), insert: "中".into() }).unwrap(); assert_eq!(out, "a中"); }
}
