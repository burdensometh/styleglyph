# StyleGlyph

StyleGlyph is a compact Rust engine for multilingual shaping, synthetic font fallback, width-constrained visual layout and cluster-safe interactive selection. UTF-8 byte offsets are authoritative from analysis through copy. The bundled fonts are inspectable coverage/metric tables; the project does not embed a production font engine or font data.

## Product flows

- Analyze Latin, Arabic, Hebrew, CJK and inherited marks into atomic source spans and direction/script runs.
- Keep complete display sequences — base + variation selectors, and ZWJ emoji sequences — as one atomic cluster, even when the joiner separates two bases.
- Shape visible clusters with synthetic ligature, contextual and mark-positioning rules; choose one face for the entire atomic cluster and explain fallback. A sequence is never split across faces: if no single face covers it, it becomes one missing cluster listing every uncovered codepoint.
- Let text/emoji presentation take part in face choice: VS16 or an emoji-default codepoint prefers a color face, VS15 or `emoji_presentation=false` prefers a text face; the preference is relaxed only if no conforming face covers the whole sequence.
- Wrap shaped clusters, reorder opposite-direction runs visually, expose legal caret geometry and hit points.
- Select across lines and bidi runs while copying the original logical byte range.
- Publish immutable cached snapshots after edits, expand invalidation across context and compare the result with a full cold reference.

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

Clusters partition every shaped run without overlap. Complete display sequences are atomic: one cluster, one face. One cluster uses one face. Shaping keeps logical cluster order and layout owns visual order. A hit result always names a legal source boundary and affinity. Selection geometry is visual, but copied data is logical. Failed edits and injected failures never replace a published snapshot. Cache identity includes text, paragraph geometry, shaping features and font coverage; if any face's coverage, advance tables or per-face revision changes, the old face choices are not reused.

## Validation boundary

`reference::cold` rebuilds the complete paragraph and structural comparison covers source spans, glyphs, faces, advances, legal carets, line ownership, visual order and geometry. The workload script only reports elapsed work after output can be checked against this correctness reference.
