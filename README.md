# StyleGlyph

StyleGlyph is a compact Rust engine for multilingual shaping, synthetic font fallback, width-constrained visual layout and cluster-safe interactive selection. UTF-8 byte offsets are authoritative from analysis through copy. The bundled fonts are inspectable coverage/metric tables; the project does not embed a production font engine or font data.

## Product flows

- Analyze Latin, Arabic, Hebrew, CJK and inherited marks into atomic source spans and direction/script runs.
- Shape visible clusters with synthetic ligature, contextual and mark-positioning rules; choose one face for the entire atomic cluster and explain fallback.
- Wrap shaped clusters, reorder opposite-direction runs visually, expose legal caret geometry and hit points.
- Justify ordinary paragraphs to the target width: surplus width is distributed deterministically (equal shares, remainder to the leftmost visual gaps) only over stretchable ASCII spaces. Editor **name** (`@mention`/explicit spans) and **inline-code** regions are non-stretchable glyph boxes, and whitespace inside them is never a gap. The paragraph's final line and lines without an eligible gap keep their natural width; every widened gap moves its carets, hit points and highlight rectangles with the new coordinates.
- Select across lines and bidi runs while copying the original logical byte range.
- Publish immutable cached snapshots after edits, expand invalidation across context and compare the result with a full cold reference.

## Run

```sh
cargo test --all-targets
cargo run -- shape 'office العربية 中文' 72
cargo run -- hit 'left אבג right' 80 35 0
cargo run -- select 'left אבג right' 80 0 0 70 0
cargo run -- edit 'office אב' 0 1 O 60
cargo run -- justify 'aa bb cc' 54 plain
cargo run -- justify 'hello @Alice use `a b`' 96 markup
sh scripts/demo.sh
sh scripts/justify_demo.sh
```

The output names source byte spans, font faces, glyph IDs, advances, caret counts, visual line positions, hit affinity and copied text. `samples/legacy-v1.snapshot` is a representative old artifact used only by migration author variants; the normal engine does not silently interpret it as current state.

## Invariants

Clusters partition every shaped run without overlap. One cluster uses one face. Shaping keeps logical cluster order and layout owns visual order. A hit result always names a legal source boundary and affinity. Selection geometry is visual, but copied data is logical. Justification is a pure per-line allocation over stretchable whitespace: protected name/code regions and the paragraph-final line keep natural width, every justified line ends at the target width, and caret/highlight coordinates are rebuilt from the allocated boxes so hit round-trips hold at every x. Re-layout after an edit rebuilds allocations from the new text and options; no allocation state is cached outside the immutable snapshot. Failed edits and injected failures never replace a published snapshot. Cache identity includes text, paragraph geometry, shaping features, font revision and the justification policy/regions.

## Validation boundary

`reference::cold` rebuilds the complete paragraph and structural comparison covers source spans, glyphs, faces, advances, legal carets, line ownership, visual order and geometry. The workload script only reports elapsed work after output can be checked against this correctness reference.
