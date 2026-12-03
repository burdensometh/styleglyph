# StyleGlyph

StyleGlyph is a compact Rust engine for multilingual shaping, synthetic font fallback, width-constrained visual layout and cluster-safe interactive selection. UTF-8 byte offsets are authoritative from analysis through copy. The bundled fonts are inspectable coverage/metric tables; the project does not embed a production font engine or font data.

## Product flows

- Analyze Latin, Arabic, Hebrew, CJK and inherited marks into atomic source spans and direction/script runs.
- Shape visible clusters with synthetic ligature, contextual and mark-positioning rules; choose one face for the entire atomic cluster and explain fallback.
- Wrap shaped clusters, reorder opposite-direction runs visually, expose legal caret geometry and hit points.
- Select across lines and bidi runs while copying the original logical byte range.
- Publish immutable cached snapshots after edits, reshape only the invalidated context, reuse verified clusters and compare the result with a full cold reference.

## Run

```sh
cargo test --all-targets
cargo run -- shape 'office العربية 中文' 72
cargo run -- hit 'left אבג right' 80 35 0
cargo run -- select 'left אבג right' 80 0 0 70 0
cargo run -- edit 'office אב' 0 1 O 60
sh scripts/demo.sh
```

The output names source byte spans, font faces, glyph IDs, advances, caret counts, visual line positions, hit affinity and copied text. `samples/legacy-v1.snapshot` is a representative old artifact used only by migration author variants; the normal engine does not silently interpret it as current state.

## Invariants

Clusters partition every shaped run without overlap. One cluster uses one face. Shaping keeps logical cluster order and layout owns visual order. A hit result always names a legal source boundary and affinity. Selection geometry is visual, but copied data is logical. Failed edits and injected failures never replace a published snapshot, and readers only ever see a complete old or new snapshot. Cache identity includes text, paragraph geometry, shaping features and font revision. An edit reshapes only the invalidated atom range, expanded across script, direction, ligature and joining context; a cluster is reused only when its text, feature revision, font chain and source mapping all match, and anything else falls back to a cold rebuild.

## Validation boundary

`reference::cold` rebuilds the complete paragraph and structural comparison covers source spans, glyphs, faces, advances, legal carets, line ownership, visual order and geometry. The workload script only reports elapsed work after output can be checked against this correctness reference.
