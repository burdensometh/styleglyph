//! Saved annotations (批注) and revision-safe re-anchoring.
//!
//! An annotation tool saves the logical byte range of the current selection
//! together with the revision it was saved at and a per-endpoint policy that
//! decides whether text inserted at an endpoint is enclosed by the annotation.
//!
//! When the paragraph is later edited through committed revisions, the saved
//! range is mapped through the edit history **positionally**:
//!
//! * edits strictly before the range shift both edges and keep enclosing the
//!   same original content;
//! * text inserted exactly at an endpoint is included or excluded according to
//!   the policy recorded at save time (the policy never changes afterwards);
//! * an edit that consumes the whole saved range makes the annotation
//!   [`AnnotationStatus::Invalid`] permanently for that history. The resolver
//!   never searches the new text for the saved string and never re-binds to a
//!   same-looking occurrence elsewhere;
//! * layout width is irrelevant: only text edits move logical byte ranges, so
//!   re-wrapping at another width leaves the resolved [`Span`] untouched;
//! * mapping across several committed edits records every crossed revision and
//!   names the revision the resolved range actually refers to.
//!
//! All offsets are UTF-8 byte offsets, matching the rest of the engine.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use crate::model::*;

/// Policy for one saved endpoint when text is inserted or replaced exactly at
/// that edge after the annotation was saved.
///
/// The policy is fixed when the annotation is saved; later edits cannot change
/// it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EndpointInclusion {
    /// New text at the endpoint stays outside the annotation; the edge keeps
    /// attached to the original enclosed content. This is the default and
    /// matches a plain selection range.
    #[default]
    Exclude,
    /// New text at the endpoint is enclosed by the annotation.
    Include,
}

impl EndpointInclusion {
    /// Whether endpoint-adjacent inserted text should be enclosed.
    pub fn includes_inserted(self) -> bool {
        matches!(self, EndpointInclusion::Include)
    }

    /// Build the policy from a boolean (`true` = include endpoint inserts).
    pub fn from_bool(include: bool) -> Self {
        if include {
            EndpointInclusion::Include
        } else {
            EndpointInclusion::Exclude
        }
    }

    /// Compact stable code used by CLI / snapshots.
    pub fn code(self) -> &'static str {
        match self {
            EndpointInclusion::Exclude => "exclude",
            EndpointInclusion::Include => "include",
        }
    }

    /// Parse the compact code (`include` / `exclude`, also `in` / `out`).
    pub fn parse(code: &str) -> Result<Self, EngineError> {
        match code.to_ascii_lowercase().as_str() {
            "include" | "included" | "in" | "inside" | "1" | "true" => {
                Ok(EndpointInclusion::Include)
            }
            "exclude" | "excluded" | "out" | "outside" | "0" | "false" => {
                Ok(EndpointInclusion::Exclude)
            }
            other => Err(EngineError::Parse(format!(
                "unknown endpoint inclusion policy {other:?}"
            ))),
        }
    }
}

/// Backwards/descriptive alias for the endpoint insertion policy.
pub type BoundaryPolicy = EndpointInclusion;
/// Alias used by callers that think of the saved edge as an anchor affinity.
pub type AnchorPolicy = EndpointInclusion;
/// Alias for the single-endpoint insertion choice.
pub type InsertionPolicy = EndpointInclusion;

/// Save-time policy for both endpoints of an annotation.
///
/// The start and end edges may choose independently; the common case is the
/// same choice for both, via [`EndpointPolicy::both`], [`EndpointPolicy::include_all`]
/// or [`EndpointPolicy::exclude_all`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct EndpointPolicy {
    pub start: EndpointInclusion,
    pub end: EndpointInclusion,
}

impl EndpointPolicy {
    pub fn new(start: EndpointInclusion, end: EndpointInclusion) -> Self {
        Self { start, end }
    }

    /// Apply the same endpoint choice to both edges.
    pub fn both(mode: EndpointInclusion) -> Self {
        Self {
            start: mode,
            end: mode,
        }
    }

    /// Enclose text inserted at either endpoint.
    pub fn include_all() -> Self {
        Self::both(EndpointInclusion::Include)
    }

    /// Keep text inserted at either endpoint outside the annotation.
    pub fn exclude_all() -> Self {
        Self::both(EndpointInclusion::Exclude)
    }

    /// Return a copy with the start-edge policy replaced.
    pub fn with_start(mut self, start: EndpointInclusion) -> Self {
        self.start = start;
        self
    }

    /// Return a copy with the end-edge policy replaced.
    pub fn with_end(mut self, end: EndpointInclusion) -> Self {
        self.end = end;
        self
    }

    pub fn start_includes_insert(self) -> bool {
        self.start.includes_inserted()
    }

    pub fn end_includes_insert(self) -> bool {
        self.end.includes_inserted()
    }

    /// Parse a compact policy code. A single word applies to both endpoints;
    /// `start,end` (or `start:end`) allows different choices.
    pub fn parse(code: &str) -> Result<Self, EngineError> {
        let normalized = code.replace(':', ",");
        let parts: Vec<&str> = normalized.split(',').filter(|p| !p.is_empty()).collect();
        match parts.len() {
            1 => Ok(Self::both(EndpointInclusion::parse(parts[0])?)),
            2 => Ok(Self::new(
                EndpointInclusion::parse(parts[0])?,
                EndpointInclusion::parse(parts[1])?,
            )),
            _ => Err(EngineError::Parse(format!(
                "invalid endpoint policy {code:?}"
            ))),
        }
    }
}

impl From<EndpointInclusion> for EndpointPolicy {
    fn from(mode: EndpointInclusion) -> Self {
        Self::both(mode)
    }
}

impl From<bool> for EndpointPolicy {
    fn from(include_endpoint_inserts: bool) -> Self {
        Self::both(EndpointInclusion::from_bool(include_endpoint_inserts))
    }
}

/// A saved annotation: the immutable record of a selection at save time.
///
/// `content` is the text enclosed by [`Annotation::source`] at save time and
/// exists for display and identity. Re-anchoring never uses it to search the
/// current paragraph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Annotation {
    /// Caller-provided stable identity (e.g. the annotation id in a document).
    pub id: String,
    /// Paragraph snapshot revision the selection was saved against.
    pub revision: u64,
    /// Logical UTF-8 byte span of the saved selection in that revision.
    pub source: Span,
    /// Text copied from the saved selection (display/identity only).
    pub content: String,
    /// Endpoint inclusion policy captured at save time.
    pub policy: EndpointPolicy,
    /// Optional annotation note / label.
    pub label: Option<String>,
}

impl Annotation {
    /// Create an annotation from a saved logical span. The enclosed content is
    /// left empty; chain [`Annotation::with_content`] or use
    /// [`Annotation::from_selection`].
    pub fn new(id: impl Into<String>, revision: u64, source: Span, policy: EndpointPolicy) -> Self {
        Self {
            id: id.into(),
            revision,
            source,
            content: String::new(),
            policy,
            label: None,
        }
    }

    /// Create an annotation directly from a live [`Selection`], capturing its
    /// logical byte range and copied text.
    pub fn from_selection(
        id: impl Into<String>,
        revision: u64,
        selection: &Selection,
        policy: EndpointPolicy,
    ) -> Self {
        Self {
            id: id.into(),
            revision,
            source: selection.source.clone(),
            content: selection.copied.clone(),
            policy,
            label: None,
        }
    }

    /// Convenience constructor with a single boolean controlling both endpoints.
    pub fn save(
        id: impl Into<String>,
        revision: u64,
        selection: &Selection,
        include_endpoint_inserts: bool,
    ) -> Self {
        Self::from_selection(
            id,
            revision,
            selection,
            EndpointPolicy::from(include_endpoint_inserts),
        )
    }

    /// Attach the saved selected text.
    pub fn with_content(mut self, content: impl Into<String>) -> Self {
        self.content = content.into();
        self
    }

    /// Attach a note/label.
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// The saved logical span (alias for [`Annotation::source`]).
    pub fn span(&self) -> Span {
        self.source.clone()
    }

    /// The saved selected text (alias for [`Annotation::content`]).
    pub fn text(&self) -> &str {
        &self.content
    }

    /// Whether text inserted at the start endpoint is included by policy.
    pub fn start_includes_insert(&self) -> bool {
        self.policy.start_includes_insert()
    }

    /// Whether text inserted at the end endpoint is included by policy.
    pub fn end_includes_insert(&self) -> bool {
        self.policy.end_includes_insert()
    }
}

/// One committed paragraph edit together with the revision it produced.
///
/// Coordinates in [`CommittedEdit::edit`] are byte offsets in the paragraph
/// text at the revision the edit was applied to (the cache fences this with
/// `expected_revision`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommittedEdit {
    /// Revision of the snapshot published after this edit (e.g. receipt
    /// `new_revision`).
    pub revision: u64,
    pub edit: Edit,
}

impl CommittedEdit {
    pub fn new(revision: u64, edit: Edit) -> Self {
        Self { revision, edit }
    }

    /// Build a committed edit from a byte span and replacement string.
    pub fn at(revision: u64, start: usize, end: usize, insert: impl Into<String>) -> Self {
        Self::new(
            revision,
            Edit {
                replace: Span::new(start, end),
                insert: insert.into(),
            },
        )
    }
}

/// Lifecycle status of an annotation after re-anchoring.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AnnotationStatus {
    /// The annotation still maps to a non-empty logical range in the current
    /// paragraph.
    #[default]
    Active,
    /// The saved content no longer exists as a contiguous range: the whole
    /// selection was consumed by a committed edit. This is terminal for the
    /// edit history; the annotation is never silently re-bound.
    Invalid,
}

impl AnnotationStatus {
    pub fn is_active(self) -> bool {
        matches!(self, AnnotationStatus::Active)
    }

    pub fn is_invalid(self) -> bool {
        matches!(self, AnnotationStatus::Invalid)
    }

    /// Compact stable code.
    pub fn code(self) -> &'static str {
        match self {
            AnnotationStatus::Active => "active",
            AnnotationStatus::Invalid => "invalid",
        }
    }
}

/// Why an annotation became invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InvalidReason {
    /// A committed edit's replaced region fully contained the current mapped
    /// range, so every byte of the saved selection was deleted or replaced.
    WholeSelectionDeleted,
    /// Defensive: mapping produced an empty range without a covering edit.
    MappedSpanEmpty,
}

impl InvalidReason {
    pub fn code(self) -> &'static str {
        match self {
            InvalidReason::WholeSelectionDeleted => "whole-selection-deleted",
            InvalidReason::MappedSpanEmpty => "mapped-span-empty",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            InvalidReason::WholeSelectionDeleted => {
                "the entire saved selection was removed by a committed edit; the annotation is invalid and is not re-bound to matching text"
            }
            InvalidReason::MappedSpanEmpty => "the mapped range became empty",
        }
    }
}

impl std::fmt::Display for InvalidReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// What a single committed edit did to the tracked range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StepOutcome {
    /// The edit did not intersect the range at all.
    Untouched,
    /// The range moved by a pure offset (edit strictly before/after it).
    Shifted,
    /// Edges were mapped through insertion/replacement geometry.
    Mapped,
    /// The edit consumed the whole range; the annotation became invalid.
    Deleted,
}

/// One entry in the re-anchoring trail: the range before/after a committed
/// revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevisionStep {
    pub revision: u64,
    pub before: Span,
    pub after: Option<Span>,
    pub outcome: StepOutcome,
}

/// The result of re-anchoring one annotation across committed edits.
///
/// When [`AnnotationResolution::status`] is [`AnnotationStatus::Active`],
/// [`AnnotationResolution::source`] is the logical byte range in the revision
/// named by [`AnnotationResolution::applied_revision`]. When invalid, both
/// `source` and `text` are `None`; the trail still records the revision that
/// destroyed the selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnnotationResolution {
    pub id: String,
    pub status: AnnotationStatus,
    /// Mapped logical range in the current revision (`None` when invalid).
    pub source: Option<Span>,
    /// Alias of [`AnnotationResolution::source`] for callers that call the
    /// saved range `span`.
    pub span: Option<Span>,
    /// Text enclosed by the mapped range in the current paragraph text, when
    /// a text-backed resolution was requested.
    pub text: Option<String>,
    /// Revision the resolved state refers to (last processed revision, or the
    /// save revision when no edits were crossed).
    pub revision: u64,
    /// The revision actually applied while mapping the selection: the last
    /// committed edit processed. "Crossing multiple edits" therefore names
    /// the final applied revision, while [`AnnotationResolution::steps`]
    /// records every crossed revision.
    pub applied_revision: u64,
    /// Per-edit mapping trail in commit order.
    pub steps: Vec<RevisionStep>,
    /// Present when status is invalid.
    pub reason: Option<InvalidReason>,
}

impl AnnotationResolution {
    pub fn is_active(&self) -> bool {
        self.status.is_active()
    }

    pub fn is_invalid(&self) -> bool {
        self.status.is_invalid()
    }

    /// The mapped logical range, if the annotation is still active.
    pub fn span(&self) -> Option<Span> {
        self.source.clone()
    }

    /// Revisions crossed by the mapping, in commit order.
    pub fn crossed_revisions(&self) -> Vec<u64> {
        self.steps.iter().map(|s| s.revision).collect()
    }

    /// The revision at which the selection was destroyed, if invalid.
    pub fn invalidated_at(&self) -> Option<u64> {
        self.steps
            .iter()
            .rev()
            .find(|s| s.outcome == StepOutcome::Deleted)
            .map(|s| s.revision)
    }

    /// Recompute visual highlight fragments for the resolved logical range on
    /// an already-laid-out paragraph. Width never participates in the mapping;
    /// this only projects the stable logical range into current geometry.
    pub fn highlights(&self, layout: &LayoutResult) -> Vec<Highlight> {
        self.source
            .as_ref()
            .map(|s| crate::selection::highlights_for_source(layout, s.clone()))
            .unwrap_or_default()
    }

    /// Return the mapped span or an invariant error for an invalid annotation.
    pub fn require_active(&self) -> Result<Span, EngineError> {
        self.source.clone().ok_or_else(|| {
            EngineError::Invariant(format!(
                "annotation {} is invalid: {}",
                self.id,
                self.reason.map(|r| r.code()).unwrap_or("unknown")
            ))
        })
    }
}

/// Result of mapping a single span through one edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpanMapping {
    /// Mapped span, or `None` when the whole span was consumed.
    pub span: Option<Span>,
    pub outcome: StepOutcome,
}

/// Map a range edge (left/start edge) through one edit.
///
/// In the intersecting region the replacement occupies `[s, s + insert.len())`
/// in the new text. For the start edge the enclosed content lies to the right,
/// so `include = true` places the edge at the replacement's left edge (the
/// inserted bytes are inside the range); `include = false` places it at the
/// replacement's right edge (the edge re-attaches to surviving original text).
fn map_start_edge(p: usize, edit: &Edit, include: bool) -> usize {
    let s = edit.replace.start;
    let e = edit.replace.end;
    let inserted = edit.insert.len();
    let delta = inserted as isize - (e as isize - s as isize);
    if p < s {
        return p;
    }
    if p > e {
        return (p as isize + delta) as usize;
    }
    if include {
        s
    } else {
        s + inserted
    }
}

/// Map a range edge (right/end edge) through one edit, mirrored from
/// [`map_start_edge`]: the enclosed content lies to the left, so including
/// endpoint inserts places the edge at the replacement's right edge.
fn map_end_edge(p: usize, edit: &Edit, include: bool) -> usize {
    let s = edit.replace.start;
    let e = edit.replace.end;
    let inserted = edit.insert.len();
    let delta = inserted as isize - (e as isize - s as isize);
    if p < s {
        return p;
    }
    if p > e {
        return (p as isize + delta) as usize;
    }
    if include {
        s + inserted
    } else {
        s
    }
}

/// Map a collapsed (zero-length) selection point. A caret behaves like a
/// trailing-affinity cursor: an insertion at the point leaves the caret after
/// the inserted bytes.
fn map_collapsed_point(p: usize, edit: &Edit) -> usize {
    let s = edit.replace.start;
    let e = edit.replace.end;
    let inserted = edit.insert.len();
    let delta = inserted as isize - (e as isize - s as isize);
    if p < s {
        p
    } else if p > e {
        (p as isize + delta) as usize
    } else {
        s + inserted
    }
}

fn classify_step(before: &Span, after: &Span, edit: &Edit) -> StepOutcome {
    if before == after {
        return StepOutcome::Untouched;
    }
    let edit_delta = edit.insert.len() as isize - (edit.replace.end - edit.replace.start) as isize;
    let moved_start = after.start as isize - before.start as isize;
    let moved_end = after.end as isize - before.end as isize;
    // Same length and both edges translate by exactly the edit's byte delta:
    // the original content moved wholesale (edit strictly before/after the
    // range, or an edge policy re-attaching at the shifted boundary).
    if before.len() == after.len() && moved_start == edit_delta && moved_end == edit_delta {
        StepOutcome::Shifted
    } else {
        StepOutcome::Mapped
    }
}

/// Map one logical span through a single committed edit using the saved
/// endpoint policy.
///
/// Returns [`SpanMapping::span`] as `None` exactly when the edit's replaced
/// region fully contains a non-empty span, i.e. the entire selected content
/// was deleted or replaced. This is positional mapping only: no text search.
pub fn map_span(span: &Span, edit: &Edit, policy: EndpointPolicy) -> SpanMapping {
    // A non-empty selection whose bytes are all inside the replaced region is
    // gone, even if the edit inserts replacement text. No re-binding.
    if span.len() > 0 && edit.replace.start <= span.start && span.end <= edit.replace.end {
        return SpanMapping {
            span: None,
            outcome: StepOutcome::Deleted,
        };
    }

    if span.len() == 0 {
        let q = map_collapsed_point(span.start, edit);
        let after = Span::new(q, q);
        let outcome = if after == *span {
            StepOutcome::Untouched
        } else {
            StepOutcome::Mapped
        };
        return SpanMapping {
            span: Some(after),
            outcome,
        };
    }

    let start = map_start_edge(span.start, edit, policy.start_includes_insert());
    let end = map_end_edge(span.end, edit, policy.end_includes_insert());
    if end < start {
        // Defensive: well-formed sequential edits cannot invert the edges;
        // treat an inversion as consumption rather than emitting a bad range.
        return SpanMapping {
            span: None,
            outcome: StepOutcome::Deleted,
        };
    }
    let after = Span::new(start, end);
    let outcome = classify_step(span, &after, edit);
    SpanMapping {
        span: Some(after),
        outcome,
    }
}

/// Re-anchor one annotation across a sequence of committed edits.
///
/// `history` must be ordered from the annotation's save revision forward; each
/// [`CommittedEdit`] carries the revision it produced. The mapping is purely
/// positional and never consults paragraph text, so this is infallible and
/// usable with offsets alone. Use [`resolve_history`] when the save-time text
/// is available and the result should include the enclosed current text and
/// full boundary validation.
pub fn rebase(annotation: &Annotation, history: &[CommittedEdit]) -> AnnotationResolution {
    let mut current = annotation.source.clone();
    let mut status = AnnotationStatus::Active;
    let mut reason: Option<InvalidReason> = None;
    let mut steps = Vec::with_capacity(history.len());
    let mut applied_revision = annotation.revision;

    for committed in history {
        applied_revision = committed.revision;
        if status == AnnotationStatus::Invalid {
            steps.push(RevisionStep {
                revision: committed.revision,
                before: current.clone(),
                after: None,
                outcome: StepOutcome::Deleted,
            });
            continue;
        }
        let before = current.clone();
        let mapped = map_span(&current, &committed.edit, annotation.policy);
        match mapped.span {
            Some(after) => {
                current = after.clone();
                steps.push(RevisionStep {
                    revision: committed.revision,
                    before,
                    after: Some(after),
                    outcome: mapped.outcome,
                });
            }
            None => {
                status = AnnotationStatus::Invalid;
                reason = Some(InvalidReason::WholeSelectionDeleted);
                steps.push(RevisionStep {
                    revision: committed.revision,
                    before,
                    after: None,
                    outcome: StepOutcome::Deleted,
                });
            }
        }
    }

    let source = if status == AnnotationStatus::Active {
        Some(current)
    } else {
        None
    };
    AnnotationResolution {
        id: annotation.id.clone(),
        status,
        source: source.clone(),
        span: source,
        text: None,
        revision: applied_revision,
        applied_revision,
        steps,
        reason,
    }
}

/// Text-backed re-anchoring: starts from the paragraph text at the annotation's
/// save revision, applies every committed edit through the validated engine
/// edit path (rejecting bad boundaries / ranges), maps the span, and slices
/// the final enclosed text.
pub fn resolve_history(
    annotation: &Annotation,
    base_text: &str,
    history: &[CommittedEdit],
) -> Result<AnnotationResolution, EngineError> {
    let mut text = base_text.to_owned();
    for committed in history {
        text = crate::text::edit_text(&text, &committed.edit)?;
    }
    let mut resolution = rebase(annotation, history);
    if let Some(source) = &resolution.source {
        crate::text::validate_span(&text, source.clone())?;
        resolution.text = Some(text[source.start..source.end].to_owned());
    }
    Ok(resolution)
}

/// Build an annotation from a selection and immediately re-anchor it across
/// history in one call.
pub fn annotate_selection(
    id: impl Into<String>,
    revision: u64,
    selection: &Selection,
    policy: EndpointPolicy,
    history: &[CommittedEdit],
) -> AnnotationResolution {
    let annotation = Annotation::from_selection(id, revision, selection, policy);
    rebase(&annotation, history)
}

/// Stateful annotation registry (the "批注工具" store).
///
/// Each annotation is saved once and then advanced through committed edits.
/// Invalid annotations stay invalid: later edits are recorded as terminal
/// steps and never trigger a text search or re-bind.
#[derive(Debug, Default)]
pub struct AnnotationBook {
    inner: RwLock<BTreeMap<String, AnnotationEntry>>,
}

/// One stored annotation plus its latest resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnnotationEntry {
    pub annotation: Annotation,
    pub resolution: AnnotationResolution,
}

impl AnnotationBook {
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(BTreeMap::new()),
        }
    }

    /// Save an annotation whose initial state is active at its save revision.
    pub fn save(&self, annotation: Annotation) -> AnnotationResolution {
        let resolution = initial_resolution(&annotation);
        let mut guard = self.inner.write().expect("annotation book lock");
        guard.insert(
            annotation.id.clone(),
            AnnotationEntry {
                annotation,
                resolution: resolution.clone(),
            },
        );
        resolution
    }

    /// Save directly from a live selection.
    pub fn save_selection(
        &self,
        id: impl Into<String>,
        revision: u64,
        selection: &Selection,
        policy: EndpointPolicy,
    ) -> Annotation {
        let annotation = Annotation::from_selection(id, revision, selection, policy);
        self.save(annotation.clone());
        annotation
    }

    /// All annotation ids in insertion/lexicographic order.
    pub fn ids(&self) -> Vec<String> {
        self.inner
            .read()
            .expect("annotation book lock")
            .keys()
            .cloned()
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<Annotation> {
        self.inner
            .read()
            .expect("annotation book lock")
            .get(id)
            .map(|e| e.annotation.clone())
    }

    pub fn entry(&self, id: &str) -> Option<AnnotationEntry> {
        self.inner
            .read()
            .expect("annotation book lock")
            .get(id)
            .cloned()
    }

    pub fn resolution(&self, id: &str) -> Option<AnnotationResolution> {
        self.inner
            .read()
            .expect("annotation book lock")
            .get(id)
            .map(|e| e.resolution.clone())
    }

    /// Advance one annotation through a single committed edit.
    ///
    /// `current_text` must be the paragraph text at the revision produced by
    /// `committed`; when provided it refreshes the enclosed `text` slice.
    pub fn apply_committed(
        &self,
        id: &str,
        committed: &CommittedEdit,
        current_text: Option<&str>,
    ) -> Result<AnnotationResolution, EngineError> {
        let mut guard = self.inner.write().expect("annotation book lock");
        let entry = guard
            .get_mut(id)
            .ok_or_else(|| EngineError::Parse(format!("unknown annotation {id}")))?;
        if entry.resolution.status == AnnotationStatus::Invalid {
            // Terminal: record the revision but never re-bind. The trail keeps
            // naming the span that was consumed when the annotation died.
            let last_known = entry
                .resolution
                .steps
                .iter()
                .rev()
                .find_map(|s| s.after.clone().or_else(|| Some(s.before.clone())))
                .unwrap_or_else(|| entry.annotation.source.clone());
            entry.resolution.steps.push(RevisionStep {
                revision: committed.revision,
                before: last_known,
                after: None,
                outcome: StepOutcome::Deleted,
            });
            entry.resolution.applied_revision = committed.revision;
            entry.resolution.revision = committed.revision;
            return Ok(entry.resolution.clone());
        }
        let current_source = entry.resolution.source.clone().ok_or_else(|| {
            EngineError::Invariant(format!("annotation {id} active without a source span"))
        })?;
        let before = current_source.clone();
        let mapped = map_span(&current_source, &committed.edit, entry.annotation.policy);
        let mut resolution = entry.resolution.clone();
        resolution.applied_revision = committed.revision;
        resolution.revision = committed.revision;
        match mapped.span {
            Some(after) => {
                let outcome = mapped.outcome;
                if let Some(text) = current_text {
                    crate::text::validate_span(text, after.clone())?;
                    resolution.text = Some(text[after.start..after.end].to_owned());
                }
                resolution.source = Some(after.clone());
                resolution.span = Some(after.clone());
                resolution.steps.push(RevisionStep {
                    revision: committed.revision,
                    before,
                    after: Some(after),
                    outcome,
                });
            }
            None => {
                resolution.status = AnnotationStatus::Invalid;
                resolution.reason = Some(InvalidReason::WholeSelectionDeleted);
                resolution.source = None;
                resolution.span = None;
                resolution.text = None;
                resolution.steps.push(RevisionStep {
                    revision: committed.revision,
                    before,
                    after: None,
                    outcome: StepOutcome::Deleted,
                });
            }
        }
        entry.resolution = resolution.clone();
        Ok(resolution)
    }

    /// Advance one annotation through an ordered history of committed edits,
    /// then slice the final enclosed text from `final_text`.
    pub fn apply_history(
        &self,
        id: &str,
        history: &[CommittedEdit],
        final_text: Option<&str>,
    ) -> Result<AnnotationResolution, EngineError> {
        for committed in history {
            self.apply_committed(id, committed, None)?;
        }
        if let Some(text) = final_text {
            let mut guard = self.inner.write().expect("annotation book lock");
            let entry = guard
                .get_mut(id)
                .ok_or_else(|| EngineError::Parse(format!("unknown annotation {id}")))?;
            if let Some(source) = &entry.resolution.source {
                crate::text::validate_span(text, source.clone())?;
                entry.resolution.text = Some(text[source.start..source.end].to_owned());
            }
            return Ok(entry.resolution.clone());
        }
        self.resolution(id)
            .ok_or_else(|| EngineError::Parse(format!("unknown annotation {id}")))
    }

    /// Convenience flow tied to [`crate::cache::ParagraphCache`]: perform a
    /// fenced cache edit and re-anchor one stored annotation against the
    /// published snapshot. The cache revision fence is unchanged.
    pub fn edit_and_reanchor(
        &self,
        annotation_id: &str,
        paragraph_id: &str,
        expected_revision: u64,
        edit: &Edit,
        options: &ParagraphOptions,
        fonts: &FontBook,
        cache: &crate::cache::ParagraphCache,
    ) -> Result<(Arc<Snapshot>, CacheReceipt, AnnotationResolution), EngineError> {
        let (snapshot, receipt) =
            cache.edit(paragraph_id, expected_revision, edit, options, fonts)?;
        let committed = CommittedEdit::new(receipt.new_revision, edit.clone());
        let resolution = self.apply_committed(annotation_id, &committed, Some(&snapshot.text))?;
        Ok((snapshot, receipt, resolution))
    }
}

impl std::fmt::Display for AnnotationResolution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            AnnotationStatus::Active => write!(
                f,
                "annotation {} active at revision {} span={}..{} text={:?}",
                self.id,
                self.applied_revision,
                self.source.as_ref().map(|s| s.start).unwrap_or(0),
                self.source.as_ref().map(|s| s.end).unwrap_or(0),
                self.text.as_deref().unwrap_or("")
            ),
            AnnotationStatus::Invalid => write!(
                f,
                "annotation {} invalid at revision {} ({})",
                self.id,
                self.applied_revision,
                self.reason.map(|r| r.code()).unwrap_or("unknown")
            ),
        }
    }
}

fn initial_resolution(annotation: &Annotation) -> AnnotationResolution {
    AnnotationResolution {
        id: annotation.id.clone(),
        status: AnnotationStatus::Active,
        source: Some(annotation.source.clone()),
        span: Some(annotation.source.clone()),
        text: if annotation.content.is_empty() {
            None
        } else {
            Some(annotation.content.clone())
        },
        revision: annotation.revision,
        applied_revision: annotation.revision,
        steps: Vec::new(),
        reason: None,
    }
}

// ---------------------------------------------------------------------------
// Vocabulary aliases. The canonical names above follow the engine's existing
// `Selection` / `Snapshot` / `Edit` vocabulary; these aliases let integrations
// that speak of anchors, registries or rebase results use their own terms
// without duplicating any logic.
// ---------------------------------------------------------------------------

/// Alias for a saved annotation record.
pub type SavedAnnotation = Annotation;
/// Alias emphasizing that the annotation anchors a logical range.
pub type AnnotationAnchor = Annotation;
/// Stored annotation plus its latest resolution.
pub type AnnotationRecord = AnnotationEntry;
/// Alias for a revision-fenced edit.
pub type RevisionedEdit = CommittedEdit;
/// Alias for an edit that has already been committed at a revision.
pub type AppliedEdit = CommittedEdit;
/// Alias for the annotation lifecycle status.
pub type AnnotationState = AnnotationStatus;
/// Alias for a re-anchoring result.
pub type ResolvedAnnotation = AnnotationResolution;
/// Alias for the outcome of rebasing an annotation.
pub type RebaseResult = AnnotationResolution;
/// Alias for the resolution of an anchored annotation.
pub type AnchorResolution = AnnotationResolution;
/// Aliases for the stateful annotation store.
pub type AnnotationRegistry = AnnotationBook;
pub type AnnotationStore = AnnotationBook;
pub type AnnotationTracker = AnnotationBook;

/// Pattern-friendly alias for [`AnnotationStatus::Active`].
pub use AnnotationStatus::Active as Valid;
/// Pattern-friendly alias for [`AnnotationStatus::Invalid`].
pub use AnnotationStatus::Invalid as Stale;

/// Alias of [`rebase`] for callers using "rebase an annotation" vocabulary.
pub fn rebase_annotation(
    annotation: &Annotation,
    history: &[CommittedEdit],
) -> AnnotationResolution {
    rebase(annotation, history)
}

/// Alias of [`resolve_history`] for text-backed resolution.
pub fn resolve_annotation(
    annotation: &Annotation,
    base_text: &str,
    history: &[CommittedEdit],
) -> Result<AnnotationResolution, EngineError> {
    resolve_history(annotation, base_text, history)
}

/// Alias of [`rebase`] using the "re-anchor" vocabulary of the annotation tool.
pub fn reanchor(annotation: &Annotation, history: &[CommittedEdit]) -> AnnotationResolution {
    rebase(annotation, history)
}

/// Map a saved selection range through committed edits (alias of [`rebase`]).
pub fn rebase_range(annotation: &Annotation, history: &[CommittedEdit]) -> AnnotationResolution {
    rebase(annotation, history)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ce(rev: u64, s: usize, e: usize, ins: &str) -> CommittedEdit {
        CommittedEdit::at(rev, s, e, ins)
    }

    #[test]
    fn edit_before_selection_shifts_but_keeps_content() {
        let ann = Annotation::new("a", 1, Span::new(2, 4), EndpointPolicy::exclude_all())
            .with_content("cd");
        let res = rebase(&ann, &[ce(2, 0, 0, "X")]);
        assert!(res.is_active());
        assert_eq!(res.source, Some(Span::new(3, 5)));
        assert_eq!(res.applied_revision, 2);
        assert_eq!(res.crossed_revisions(), vec![2]);
        let backed = resolve_history(&ann, "abcd", &[ce(2, 0, 0, "X")]).unwrap();
        assert_eq!(backed.text.as_deref(), Some("cd"));

        // Deletion before shifts left.
        let res = rebase(&ann, &[ce(2, 0, 1, "")]);
        assert_eq!(res.source, Some(Span::new(1, 3)));
        let backed = resolve_history(&ann, "abcd", &[ce(2, 0, 1, "")]).unwrap();
        assert_eq!(backed.text.as_deref(), Some("cd"));
    }

    #[test]
    fn endpoint_insertion_policy_is_captured_at_save() {
        let base = "abcd"; // "cd" is bytes 2..4
        for policy in [EndpointPolicy::exclude_all(), EndpointPolicy::include_all()] {
            let ann = Annotation::new("a", 1, Span::new(2, 4), policy).with_content("cd");
            // Insert X at the start endpoint (offset 2) and Y at the end (offset 4).
            let res = resolve_history(&ann, base, &[ce(2, 2, 2, "X"), ce(3, 5, 5, "Y")]).unwrap();
            // Second edit coordinates are in the already-once-edited text:
            // after inserting X at 2, the original end boundary 4 moved to 5.
            if policy == EndpointPolicy::include_all() {
                assert_eq!(res.source, Some(Span::new(2, 6)), "{policy:?}");
                assert_eq!(res.text.as_deref(), Some("XcdY"));
            } else {
                assert_eq!(res.source, Some(Span::new(3, 5)), "{policy:?}");
                assert_eq!(res.text.as_deref(), Some("cd"));
            }
        }
    }

    #[test]
    fn whole_deletion_is_invalid_and_never_rebinds() {
        // Two occurrences of "cd"; the annotated first one is deleted.
        let ann = Annotation::new("a", 1, Span::new(0, 2), EndpointPolicy::exclude_all())
            .with_content("cd");
        let res = resolve_history(&ann, "cd cd", &[ce(2, 0, 2, "")]).unwrap();
        assert!(res.is_invalid());
        assert_eq!(res.status, AnnotationStatus::Invalid);
        assert_eq!(res.source, None);
        assert_eq!(res.text, None);
        assert_eq!(res.reason, Some(InvalidReason::WholeSelectionDeleted));
        assert_eq!(res.invalidated_at(), Some(2));
        // The same string still exists later in the text; no rebind happened.
        assert_eq!(&" cd"[1..3], "cd");

        // Further edits keep the annotation terminal.
        let book = AnnotationBook::new();
        book.save(ann);
        book.apply_committed("a", &ce(2, 0, 2, ""), Some(" cd"))
            .unwrap();
        let after = book
            .apply_committed("a", &ce(3, 3, 3, "Z"), Some(" cdZ"))
            .unwrap();
        assert!(after.is_invalid());
        assert_eq!(after.steps.len(), 2);
    }

    #[test]
    fn replacing_whole_selection_is_invalid() {
        let ann = Annotation::new("a", 1, Span::new(2, 4), EndpointPolicy::include_all())
            .with_content("cd");
        let res = rebase(&ann, &[ce(2, 2, 4, "XY")]);
        assert!(res.is_invalid());
        assert_eq!(res.reason, Some(InvalidReason::WholeSelectionDeleted));
    }

    #[test]
    fn multiple_edits_report_final_applied_revision_and_trail() {
        // "abcd": annotate "bc" = bytes 1..3.
        let ann = Annotation::new("a", 1, Span::new(1, 3), EndpointPolicy::exclude_all())
            .with_content("bc");
        // Coordinates below are relative to the text at each committed revision:
        //   rev2 insert P at 0                 -> "Pabcd"
        //   rev3 insert Q at end (offset 5)    -> "PabcdQ"
        //   rev4 replace bytes 1..2 ("a") R   -> "PRbcdQ"
        let history = vec![ce(2, 0, 0, "P"), ce(3, 5, 5, "Q"), ce(4, 1, 2, "R")];
        let res = rebase(&ann, &history);
        assert!(res.is_active());
        assert_eq!(res.applied_revision, 4);
        assert_eq!(res.revision, 4);
        assert_eq!(res.crossed_revisions(), vec![2, 3, 4]);
        assert_eq!(res.steps.len(), 3);
        // The rev4 replacement abuts the start edge from the left; the
        // exclude-at-endpoint policy keeps the range on the original "bc".
        assert_eq!(res.source, Some(Span::new(2, 4)));
        let backed = resolve_history(&ann, "abcd", &history).unwrap();
        assert_eq!(backed.source, res.source);
        assert_eq!(backed.text.as_deref(), Some("bc"));
    }

    #[test]
    fn policy_can_differ_per_endpoint() {
        let ann = Annotation::new(
            "a",
            1,
            Span::new(2, 4),
            EndpointPolicy::new(EndpointInclusion::Include, EndpointInclusion::Exclude),
        )
        .with_content("cd");
        // Single edit inserting at both edges simultaneously is expressed as two
        // committed edits with coordinates tracked per revision; here one edit
        // inserts X at start only and one at end with shifted coordinates.
        let res = resolve_history(&ann, "abcd", &[ce(2, 2, 2, "X"), ce(3, 5, 5, "Y")]).unwrap();
        assert_eq!(res.source, Some(Span::new(2, 5)));
        assert_eq!(res.text.as_deref(), Some("Xcd"));
    }

    #[test]
    fn multibyte_offsets_are_authoritative() {
        // "ab中文cd": bytes a=0,b=1, 中=2..5, 文=5..8, c=8,d=9.
        let text = "ab中文cd";
        let ann = Annotation::new("cjk", 1, Span::new(2, 8), EndpointPolicy::exclude_all())
            .with_content("中文");
        let res = resolve_history(&ann, text, &[ce(2, 0, 0, "Z")]).unwrap();
        assert_eq!(res.source, Some(Span::new(3, 9)));
        assert_eq!(res.text.as_deref(), Some("中文"));
        // Endpoint insertion with inclusion policy, multibyte insert.
        let inc = Annotation::new("cjk2", 1, Span::new(2, 8), EndpointPolicy::include_all())
            .with_content("中文");
        let res = resolve_history(&inc, text, &[ce(2, 2, 2, "日")]).unwrap();
        assert_eq!(res.source, Some(Span::new(2, 11))); // 日 is 3 bytes
        assert_eq!(res.text.as_deref(), Some("日中文"));
    }

    #[test]
    fn book_tracks_incrementally_and_unknown_id_errors() {
        let fonts = crate::fallback::fixture_fonts();
        let paragraph = crate::shape_paragraph(
            "abcd",
            &ParagraphOptions {
                width: 80,
                line_height: 16,
                ..Default::default()
            },
            &fonts,
        )
        .unwrap();
        let sel = crate::selection::make_selection(
            &paragraph.analysis,
            &paragraph.layout,
            Hit {
                byte_offset: 1,
                affinity: Affinity::Leading,
                line: 0,
                cluster_index: 0,
                distance: 0,
            },
            Hit {
                byte_offset: 3,
                affinity: Affinity::Trailing,
                line: 0,
                cluster_index: 0,
                distance: 0,
            },
        )
        .unwrap();
        assert_eq!(sel.source, Span::new(1, 3));
        let book = AnnotationBook::new();
        let ann = book.save_selection("n1", 1, &sel, EndpointPolicy::exclude_all());
        assert_eq!(ann.source, Span::new(1, 3));
        let r1 = book
            .apply_committed("n1", &ce(2, 0, 0, "P"), Some("Pabcd"))
            .unwrap();
        assert_eq!(r1.source, Some(Span::new(2, 4)));
        assert_eq!(r1.text.as_deref(), Some("bc"));
        assert!(book
            .apply_committed("missing", &ce(3, 0, 0, ""), None)
            .is_err());
        assert_eq!(book.ids(), vec!["n1".to_string()]);
    }

    #[test]
    fn policy_parse_codes() {
        assert_eq!(
            EndpointPolicy::parse("include").unwrap(),
            EndpointPolicy::include_all()
        );
        assert_eq!(
            EndpointPolicy::parse("exclude").unwrap(),
            EndpointPolicy::exclude_all()
        );
        assert_eq!(
            EndpointPolicy::parse("include,exclude").unwrap(),
            EndpointPolicy::new(EndpointInclusion::Include, EndpointInclusion::Exclude)
        );
        assert!(EndpointPolicy::parse("bogus").is_err());
    }

    #[test]
    fn vocabulary_aliases_share_the_core_behavior() {
        let ann: SavedAnnotation =
            Annotation::new("a", 1, Span::new(0, 1), EndpointPolicy::exclude_all());
        // Insert "Z" before the selection ("ab" -> "Zab"): the range shifts
        // from 0..1 to 1..2 and still encloses "a".
        let history: Vec<RevisionedEdit> = vec![AppliedEdit::at(2, 0, 0, "Z")];
        let via_rebase = rebase_annotation(&ann, &history);
        let via_resolve = resolve_annotation(&ann, "ab", &history).unwrap();
        assert_eq!(via_rebase.source, Some(Span::new(1, 2)));
        assert_eq!(via_resolve.source, via_rebase.source);
        assert_eq!(via_resolve.text.as_deref(), Some("a"));

        let registry: AnnotationRegistry = AnnotationTracker::new();
        let saved = registry.save(ann.clone());
        assert_eq!(saved.status, AnnotationState::Active);
        assert!(matches!(saved.status, Valid));

        let deleted = rebase(&ann, &[CommittedEdit::at(2, 0, 1, "")]);
        assert!(matches!(deleted.status, Stale));
        let store: AnnotationStore = AnnotationBook::new();
        store.save(ann);
        assert_eq!(store.ids(), vec!["a".to_string()]);
    }
}
