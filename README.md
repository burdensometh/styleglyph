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
cargo run -- migrate samples/legacy-v1.snapshot
cargo run -- legacy-select samples/legacy-v1.snapshot 7 21
sh scripts/demo.sh
sh scripts/migration_demo.sh
```

The output names source byte spans, font faces, glyph IDs, advances, caret counts, visual line positions, hit affinity and copied text. `samples/legacy-v1.snapshot` is a representative old artifact; the normal engine does not silently interpret it as current state — the explicit migration flow below imports it, preserves the old view and builds the new layout alongside it.

## Legacy v1 migration

The old mixed-layout snapshot contains only the original text, the base direction, the width and runs split on UTF-8 bytes (`start:end:Script:direction`, see `samples/legacy-v1.snapshot`). The migration flow keeps the old viewing result and old selection usable while generating the current layout:

```sh
cargo run --quiet -- migrate samples/legacy-v1.snapshot                     # old view + new layout + marked diff (staged)
cargo run --quiet -- migrate samples/legacy-v1.snapshot --publish --state-dir /tmp/sg-state
cargo run --quiet -- migrate samples/legacy-v1-divergent.snapshot            # old/new segmentation differences
cargo run --quiet -- legacy-select samples/legacy-v1.snapshot 7 21           # copies "العربية"
sh scripts/migration_demo.sh                                                 # happy path + rejection checks
```

Library surface: `styleglyph::legacy::LegacySnapshot::load/parse` and `legacy::select_range/select_run/render_view`; `styleglyph::migration::migrate_legacy` (pure rebuild plus report), `compare_runs` (boundary-sweep alignment), and `MigrationStore` (transactional stage/publish with failpoints and fingerprint-keyed checkpoints). The same items are re-exported at the crate root.

Migration contract:

- **Strict import.** Every run boundary must be a legal UTF-8 character boundary or import fails with `EngineError::InvalidUtf8Boundary(byte)` (a cut inside a multibyte character is rejected). Runs must be non-empty, ordered, non-overlapping and partition the whole text; overlaps raise `EngineError::LegacyOverlap` and malformed documents raise `EngineError::LegacyFormat`. The snapshot file is opened read-only and never rewritten, so a failed or interrupted import leaves the old file intact.
- **Differences marked separately.** `MigrationReport` aligns old runs with the recomputed `ShapedRun`s by a boundary sweep. Each aligned comparison carries a `RunDiffKind` (`Matched`, `ScriptChanged`, `DirectionChanged`, `AttributesChanged`, `BoundaryShifted`, `LegacyMergesNew`, `LegacySplitsNew`, `LegacyOnly`, `NewOnly`); every non-match is also listed individually in `differences` with counters per dimension and a rendered tag. For the bundled sample all five old runs equal the recomputed runs and `identical=true`; `samples/legacy-v1-divergent.snapshot` demonstrates a coarsely merged old run. The rebuilt paragraph is additionally checked against `reference::cold`.
- **Old selection copy fidelity.** `legacy::select_range`/`select_run` return `text[start..end]` from the unchanged original using validated byte boundaries; for the same logical range the copied string equals the one produced by the new visual hit/selection path (visual reordering never changes copied bytes).
- **No replacement before completion; retry from the same file.** `MigrationStore` holds the active `Arc<ActiveLayout>` and only `publish` swaps it, after parse, rebuild, diff and cold-reference checks succeed. `stage_file` leaves the active layout untouched; `migrate_file` stages and publishes in one retryable operation with injected failpoints (`AfterParseBeforeBuild`, `AfterBuildBeforeDiff`, `AfterReportBeforePublish`). Any failure preserves the active handle and revision; clearing the failure and calling the same path again re-runs the deterministic conversion. With `--state-dir` (or `MigrationStore::set_state_dir`) each job writes an atomic `<fingerprint>.state` checkpoint (`staged`/`interrupted`/`published`/`failed`) keyed by the file's content fingerprint.

## Invariants

Clusters partition every shaped run without overlap. One cluster uses one face. Shaping keeps logical cluster order and layout owns visual order. A hit result always names a legal source boundary and affinity. Selection geometry is visual, but copied data is logical. Failed edits and injected failures never replace a published snapshot. Cache identity includes text, paragraph geometry, shaping features and font revision. A legacy migration follows the same fence: invalid old boundaries/overlaps are rejected at import, old and recomputed run differences are reported by category, legacy selection copies the original bytes, and the active layout is swapped only after the full new conversion succeeds; the unchanged old file remains the retry input.

## Validation boundary

`reference::cold` rebuilds the complete paragraph and structural comparison covers source spans, glyphs, faces, advances, legal carets, line ownership, visual order and geometry. The workload script only reports elapsed work after output can be checked against this correctness reference.
