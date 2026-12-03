# StyleGlyph

StyleGlyph is a compact Rust engine for multilingual shaping, synthetic font fallback, width-constrained visual layout and cluster-safe interactive selection. UTF-8 byte offsets are authoritative from analysis through copy. The bundled fonts are inspectable coverage/metric tables; the project does not embed a production font engine or font data.

## Product flows

- Analyze Latin, Arabic, Hebrew, CJK and inherited marks into atomic source spans and direction/script runs.
- Shape visible clusters with synthetic ligature, contextual and mark-positioning rules; choose one face for the entire atomic cluster and explain fallback.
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
cargo run -- rshape 'ff æ fi' 40 samples/rules.txt
sh scripts/demo.sh
sh scripts/rules_demo.sh
```

The output names source byte spans, font faces, glyph IDs, advances, caret counts, visual line positions, hit affinity and copied text. `samples/legacy-v1.snapshot` is a representative old artifact used only by migration author variants; the normal engine does not silently interpret it as current state.

## Configurable replacement rules

The built-in `fi` ligature remains the default shaping behavior. Additional literal replacement rules are configured per paragraph via `ParagraphOptions.rules: Vec<ReplacementRule>` (or `ParagraphOptions::default().with_rules(...)`):

```rust
let rules = vec![
    ReplacementRule::many_to_one("ff-to-f", "ff", 'f'),       // 2 source chars -> 1 glyph (atomic)
    ReplacementRule::one_to_many("ae-exp", "æ", vec!['a', 'e']), // 1 source char -> 2 glyphs
    ReplacementRule::substitution("fi", "fi", "ﬁ"),          // cardinality inferred
    ReplacementRule::sequence("accent-strip", "á", vec!['a'], true).disabled(),
];
let options = ParagraphOptions { width: 120, rules, ..Default::default() };
let paragraph = styleglyph::shape_paragraph("ff æ fi", &options, &fonts)?;
```

Rules match whole sequences of atomic spans (a base plus its attached marks stays together), are planned deterministically (`priority`, then pattern length, then configuration order; disabled rules are skipped), and never overlap. Each applied rule produces a `ShapedCluster` carrying a stable `SourceMap` (`cluster.source_map`): ordered `SourceMapEntry`s partition the cluster source, name the glyph indices that realize each segment, and carry `x_start`/`x_end` on the cumulative-advance axis. Line width (`cluster.advance`/`visual_width`) and caret coordinates are both derived from this mapping, so they share one basis:

- A many-to-one (single-glyph) replacement is one cluster and is an indivisible wrap unit; `layout` verifies the rule cluster is placed whole on exactly one line, even when its advance exceeds the requested width.
- Internal carets are emitted only at source character boundaries copied from `CodePoint::byte_span`; `shaping::validate_caret_boundaries` rejects any non-boundary offset. Collapsed many-to-one boundaries get a deterministic advance-weighted projection; multi-glyph mappings place internal carets at exact cumulative glyph advances.
- Toggling a rule or changing its output changes the rule fingerprint (`rules::fingerprint_rules`) and therefore the cache contract key (`cache::contract_key`, which also includes feature toggles); every pipeline call rebuilds analysis/shaping/layout, so advance changes always produce a re-layout.
- Source text that no enabled rule claims goes through the unchanged legacy path; its glyph ids, advances, carets and line geometry are byte-for-byte the baseline results (covered by `tests/rules_contract.rs` and the golden CLI outputs).

The CLI reads the same configuration from a line file (`pattern => replacement`, or `id<TAB>pattern<TAB>replacement`; `#` comments and blank lines): `cargo run -- rshape '<text>' <width> samples/rules.txt`. `reference::cold` applies the same rule set, and `reference::compare` checks maps, carets, line ownership and geometry against the fast pipeline.

## Invariants

Clusters partition every shaped run without overlap. One cluster uses one face. Shaping keeps logical cluster order and layout owns visual order. A hit result always names a legal source boundary and affinity. Selection geometry is visual, but copied data is logical. Failed edits and injected failures never replace a published snapshot. Cache identity includes text, paragraph geometry, shaping features, replacement-rule configuration and font revision.

Configured replacement rules add: the planner yields one stable, deterministic `source -> glyph` map per rule match; rule matches are atom-aligned and non-overlapping; wrapping never splits an indivisible (many-to-one) replacement; every caret offset is a legal UTF-8 byte boundary and rule caret `x` coordinates derive from mapped glyph advances; toggling rules that change advance changes cache identity and re-runs layout; rule misses reproduce the legacy glyph and caret results exactly.

## Validation boundary

`reference::cold` rebuilds the complete paragraph and structural comparison covers source spans, glyphs, faces, advances, legal carets, line ownership, visual order and geometry. The workload script only reports elapsed work after output can be checked against this correctness reference.
