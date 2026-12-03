//! Local reshaping after an edit: diff the old and new atom streams, expand
//! the invalidated range across shaping context, reshape only that range and
//! splice it with verified reusable clusters from the published snapshot.
//!
//! Correctness argument, in short. In this engine an atom's shaped cluster
//! depends only on (a) the atom itself, (b) the feature set, (c) the font
//! chain, and (d) its immediate neighbours — and only through two rules:
//! ligature pairing (`fi`) and Arabic contextual joining (see
//! `shaping::shape_window`). Script/direction/level resolution can also
//! change an atom's *properties* when distant text changes (the backward
//! Unknown-script pass, the forward mark/neutral passes), but the atom diff
//! below compares resolved properties, so any such change shortens the
//! common prefix/suffix and lands inside the reshaped range. The boundary
//! fixpoint then absorbs any outside atom whose ligature or joining context
//! differs between the old and new text. Every atom left outside is
//! therefore guaranteed to shape identically to a full cold rebuild, so the
//! spliced cluster stream — and hence run grouping, line breaking and hit
//! geometry, which are deterministic functions of it — matches the cold
//! reference exactly.

use crate::model::*;
use crate::{layout, shaping, text};

pub struct IncrementalOutcome {
    pub analysis: Analysis,
    pub runs: Vec<ShapedRun>,
    pub layout: LayoutResult,
    pub changed_old: Span,
    pub changed_new: Span,
    pub reused_clusters: usize,
    pub reused_runs: usize,
}

fn shift_span(span: &Span, delta: isize) -> Option<Span> {
    let start = span.start as isize + delta;
    let end = span.end as isize + delta;
    if start < 0 || end < 0 { return None; }
    Some(Span::new(start as usize, end as usize))
}

fn shift_cluster(cluster: &ShapedCluster, delta: isize) -> Option<ShapedCluster> {
    let mut shifted = cluster.clone();
    shifted.source = shift_span(&cluster.source, delta)?;
    for glyph in &mut shifted.glyphs { glyph.source = shift_span(&glyph.source, delta)?; }
    for caret in &mut shifted.carets {
        let offset = caret.byte_offset as isize + delta;
        if offset < 0 { return None; }
        caret.byte_offset = offset as usize;
    }
    Some(shifted)
}

fn atom_matches(old: &AtomicSpan, new: &AtomicSpan, delta: isize) -> bool {
    old.script == new.script && old.direction == new.direction && old.level == new.level && old.is_control == new.is_control
        && shift_span(&old.source, delta) == Some(new.source.clone())
        && old.codepoints.len() == new.codepoints.len()
        && old.codepoints.iter().zip(&new.codepoints).all(|(a, b)| {
            a.ch == b.ch && a.script == b.script && a.direction == b.direction && shift_span(&a.byte_span, delta) == Some(b.byte_span.clone())
        })
}

/// Would `owner`'s shaped cluster depend on `neighbour` through Arabic
/// contextual joining? Mirrors the neighbour test in `shaping`.
fn arabic_join(owner: &AtomicSpan, neighbour: &AtomicSpan, features: &FeatureSet) -> bool {
    features.contextual_forms && owner.script == Script::Arabic && neighbour.script == Script::Arabic && neighbour.direction == owner.direction
}

/// The atom just left of the range (`new_atoms[pn - 1]`, identical to
/// `old_atoms[po - 1]`) must be absorbed if its cluster could differ between
/// the old shaping and a cold rebuild of the new text: a ligature pair
/// straddles the boundary in either text, or its Arabic joining context
/// changed.
fn left_coupled(old_atoms: &[AtomicSpan], po: usize, new_atoms: &[AtomicSpan], pn: usize, old_text: &str, new_text: &str, features: &FeatureSet) -> bool {
    let outside_old = &old_atoms[po - 1];
    let outside_new = &new_atoms[pn - 1];
    let old_next = old_atoms.get(po);
    let new_next = new_atoms.get(pn);
    if features.ligatures {
        if let Some(next) = new_next { if shaping::can_ligate(outside_new, next, new_text) { return true; } }
        if let Some(next) = old_next { if shaping::can_ligate(outside_old, next, old_text) { return true; } }
    }
    let join_old = old_next.map(|n| arabic_join(outside_old, n, features)).unwrap_or(false);
    let join_new = new_next.map(|n| arabic_join(outside_new, n, features)).unwrap_or(false);
    join_old != join_new
}

/// Mirror of `left_coupled` for the atom just right of the range.
fn right_coupled(old_atoms: &[AtomicSpan], eo: usize, new_atoms: &[AtomicSpan], en: usize, old_text: &str, new_text: &str, features: &FeatureSet) -> bool {
    let outside_old = &old_atoms[eo];
    let outside_new = &new_atoms[en];
    let old_prev = eo.checked_sub(1).and_then(|p| old_atoms.get(p));
    let new_prev = en.checked_sub(1).and_then(|p| new_atoms.get(p));
    if features.ligatures {
        if let Some(prev) = new_prev { if shaping::can_ligate(prev, outside_new, new_text) { return true; } }
        if let Some(prev) = old_prev { if shaping::can_ligate(prev, outside_old, old_text) { return true; } }
    }
    let join_old = old_prev.map(|p| arabic_join(outside_old, p, features)).unwrap_or(false);
    let join_new = new_prev.map(|p| arabic_join(outside_new, p, features)).unwrap_or(false);
    join_old != join_new
}

fn atom_byte_span(atoms: &[AtomicSpan], start: usize, end: usize, text_len: usize) -> Span {
    if start < end { return Span::new(atoms[start].source.start, atoms[end - 1].source.end); }
    let point = atoms.get(start).map(|a| a.source.start).unwrap_or(text_len);
    Span::new(point, point)
}

fn text_matches(old_text: &str, old_span: &Span, new_text: &str, new_span: &Span) -> bool {
    old_span.len() == new_span.len()
        && old_text.get(old_span.start..old_span.end).zip(new_text.get(new_span.start..new_span.end)).map(|(a, b)| a == b).unwrap_or(false)
}

/// Reshape only the part of `old` invalidated by the edit that produced
/// `new_text`, reusing verified clusters for the rest. Returns `Ok(None)`
/// when reuse cannot be proven safe; the caller then falls back to a full
/// cold rebuild. The font chain and feature set are matched by the caller
/// via the snapshot's `shape_key` before this is called; every reused
/// cluster is additionally checked here against the old run's feature
/// revision, its source mapping and its text.
pub fn reshape_edit(old: &Snapshot, new_text: &str, options: &ParagraphOptions, fonts: &FontBook) -> Result<Option<IncrementalOutcome>, EngineError> {
    let features = &options.features;
    let analysis = text::analyze(new_text, options.direction);
    if analysis.policy_revision != old.analysis.policy_revision { return Ok(None); }
    let delta = new_text.len() as isize - old.text.len() as isize;
    let old_atoms = &old.analysis.atoms;
    let new_atoms = &analysis.atoms;

    // Common prefix (identical coordinates) and suffix (shifted by delta) of
    // the atom streams, comparing resolved script, direction and level so
    // non-local resolution changes land inside the reshaped range.
    let mut prefix = 0;
    while prefix < old_atoms.len().min(new_atoms.len()) && atom_matches(&old_atoms[prefix], &new_atoms[prefix], 0) { prefix += 1; }
    let mut suffix = 0;
    let max_suffix = old_atoms.len().min(new_atoms.len()) - prefix;
    while suffix < max_suffix && atom_matches(&old_atoms[old_atoms.len() - 1 - suffix], &new_atoms[new_atoms.len() - 1 - suffix], delta) { suffix += 1; }

    // Atom-index ranges to reshape: old [po, eo), new [pn, en). Invariants:
    // pn == po, en - eo == new_atoms.len() - old_atoms.len(), pn <= en.
    let (mut po, mut pn) = (prefix, prefix);
    let (mut eo, mut en) = (old_atoms.len() - suffix, new_atoms.len() - suffix);

    // Expand across ligature and joining context until neither boundary
    // atom's cluster can differ between the old shaping and a cold rebuild.
    loop {
        let mut grew = false;
        if pn > 0 && left_coupled(old_atoms, po, new_atoms, pn, &old.text, new_text, features) { po -= 1; pn -= 1; grew = true; }
        if en < new_atoms.len() && right_coupled(old_atoms, eo, new_atoms, en, &old.text, new_text, features) { eo += 1; en += 1; grew = true; }
        if !grew { break; }
    }

    let changed_old = atom_byte_span(old_atoms, po, eo, old.text.len());
    let changed_new = atom_byte_span(new_atoms, pn, en, new_text.len());

    // Classify the old clusters. The expansion guarantees none straddles the
    // changed span; a straddler means the proof broke, so bail out to cold.
    let mut prefix_clusters: Vec<ShapedCluster> = Vec::new();
    let mut suffix_clusters: Vec<ShapedCluster> = Vec::new();
    for run in &old.runs {
        if run.feature_revision != features.revision { return Ok(None); }
        for cluster in &run.clusters {
            if cluster.source.end <= changed_old.start {
                if !text_matches(&old.text, &cluster.source, new_text, &cluster.source) { return Ok(None); }
                prefix_clusters.push(cluster.clone());
            } else if cluster.source.start >= changed_old.end {
                let Some(mapped) = shift_span(&cluster.source, delta) else { return Ok(None) };
                if !text_matches(&old.text, &cluster.source, new_text, &mapped) { return Ok(None); }
                let Some(shifted) = shift_cluster(cluster, delta) else { return Ok(None) };
                suffix_clusters.push(shifted);
            } else if cluster.source.start < changed_old.start || cluster.source.end > changed_old.end {
                return Ok(None);
            }
        }
    }

    let prefix_len = prefix_clusters.len();
    let suffix_len = suffix_clusters.len();
    let reused_clusters = prefix_len + suffix_len;
    let middle = shaping::shape_window(&analysis, pn..en, fonts, features)?;
    let middle_len = middle.len();
    let mut clusters = prefix_clusters;
    clusters.extend(middle);
    clusters.extend(suffix_clusters);
    let reused_flags: Vec<bool> = std::iter::repeat(true).take(prefix_len)
        .chain(std::iter::repeat(false).take(middle_len))
        .chain(std::iter::repeat(true).take(suffix_len))
        .collect();
    let runs = shaping::group_runs(clusters, features.revision);
    if shaping::validate_partition(&analysis, &runs).is_err() { return Ok(None); }
    let laid_out = layout::layout(&analysis, &runs, options.width, options.line_height)?;

    let mut reused_runs = 0;
    let mut cursor = 0;
    for run in &runs {
        let n = run.clusters.len();
        if reused_flags[cursor..cursor + n].iter().all(|&r| r) { reused_runs += 1; }
        cursor += n;
    }

    Ok(Some(IncrementalOutcome { analysis, runs, layout: laid_out, changed_old, changed_new, reused_clusters, reused_runs }))
}
