# StyleGlyph

StyleGlyph is a compact Rust engine for multilingual shaping, synthetic font fallback, width-constrained visual layout and cluster-safe interactive selection. UTF-8 byte offsets are authoritative from analysis through copy. The bundled fonts are inspectable coverage/metric tables; the project does not embed a production font engine or font data.

## Product flows

- Analyze Latin, Arabic, Hebrew, CJK and inherited marks into atomic source spans and direction/script runs.
- Shape visible clusters with synthetic ligature, contextual and mark-positioning rules; choose one face for the entire atomic cluster and explain fallback.
- Wrap shaped clusters, reorder opposite-direction runs visually, expose legal caret geometry and hit points.
- Select across lines and bidi runs while copying the original logical byte range.
- Save annotations on a logical selection and re-anchor them through later committed edits: ranges shift with edits before them, endpoint-insert inclusion follows the policy fixed at save time, fully deleted selections stay invalid instead of re-binding to matching text, and every resolution names the applied revision.
- Publish immutable cached snapshots after edits, expand invalidation across context and compare the result with a full cold reference.

## Run

```sh
cargo test --all-targets
cargo run -- shape 'office العربية 中文' 72
cargo run -- hit 'left אבג right' 80 35 0
cargo run -- select 'left אבג right' 80 0 0 70 0
cargo run -- edit 'office אב' 0 1 O 60
cargo run -- annotate 'abcd' 2 4 include 2:2:2:X 3:5:5:Y
cargo run -- annotate 'cd cd' 0 2 exclude 2:0:2:
sh scripts/demo.sh
```

The `annotate` command saves byte span `start..end` at revision 1 with policy
`include` or `exclude` (or `start,end` for per-edge choice), then maps it through
`revision:start:end:insert` committed-edit specs and prints the mapping trail
plus the resolved status, applied revision, logical span and enclosed text.

## Annotation anchoring

`styleglyph::annotation` treats a saved annotation as an immutable logical byte
range plus the endpoint policy captured at save time (`EndpointPolicy` with
`EndpointInclusion::Include` / `Exclude` per edge). `rebase` maps the range
through an ordered `&[CommittedEdit]` history positionally; `resolve_history`
adds validated text application and the final enclosed slice; `AnnotationBook`
is the stateful store and `AnnotationBook::edit_and_reanchor` drives a fenced
`ParagraphCache::edit` and re-anchors the stored annotation from the published
snapshot.

The mapping rules are the product contract:

- Edits strictly before the range translate both edges by the edit's byte delta;
  the range still encloses the original content (insert, delete or replace).
- Text inserted exactly at a saved endpoint is enclosed only when that edge's
  save-time policy is `Include`; `Exclude` re-attaches the edge to the original
  content. The policy never changes after saving.
- An edit whose replaced region fully contains the saved range marks the
  annotation `AnnotationStatus::Invalid` with
  `InvalidReason::WholeSelectionDeleted`, permanently for that history. The
  resolver never searches the current text for the saved string and never
  re-binds to a same-named or duplicate occurrence.
- Layout width is not an input to mapping: re-wrapping at another width leaves
  the resolved `Span` unchanged; `AnnotationResolution::highlights` only
  projects the stable logical range into current geometry.
- Mapping across several committed edits records one `RevisionStep` per
  revision and reports `applied_revision` (the last applied revision) plus
  `crossed_revisions()`; cache revision fencing ensures only committed edits
  enter the history.

The output names source byte spans, font faces, glyph IDs, advances, caret counts, visual line positions, hit affinity and copied text. `samples/legacy-v1.snapshot` is a representative old artifact used only by migration author variants; the normal engine does not silently interpret it as current state.

## Invariants

Clusters partition every shaped run without overlap. One cluster uses one face. Shaping keeps logical cluster order and layout owns visual order. A hit result always names a legal source boundary and affinity. Selection geometry is visual, but copied data is logical. Failed edits and injected failures never replace a published snapshot. Cache identity includes text, paragraph geometry, shaping features and font revision. Annotations are positional over UTF-8 byte ranges: save-time endpoint policy governs edge inserts, a fully consumed selection is terminal invalid and never text-rebound, width changes cannot move a logical range, and multi-edit rebasing names the applied revision.

## Validation boundary

`reference::cold` rebuilds the complete paragraph and structural comparison covers source spans, glyphs, faces, advances, legal carets, line ownership, visual order and geometry. The workload script only reports elapsed work after output can be checked against this correctness reference.
