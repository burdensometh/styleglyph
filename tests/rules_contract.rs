//! Contract tests for configurable source→glyph replacement rules.
//!
//! These exercise the public library surface exactly as a product integrator
//! would: configure rules on [`ParagraphOptions`], run the cold pipeline, and
//! check mapping stability, wrap atomicity, caret byte-boundary legality,
//! toggle-driven re-layout/cache identity and legacy regression.

use styleglyph::*;

fn fonts() -> FontBook {
    styleglyph::fallback::fixture_fonts()
}

fn opts(width: i32, rules: Vec<ReplacementRule>) -> ParagraphOptions {
    ParagraphOptions {
        width,
        line_height: 16,
        rules,
        ..Default::default()
    }
}

fn rule_clusters<'a>(p: &'a Paragraph) -> Vec<&'a ShapedCluster> {
    p.runs
        .iter()
        .flat_map(|r| &r.clusters)
        .filter(|c| c.source_map.rule_id.is_some())
        .collect()
}

fn all_caret_offsets(p: &Paragraph) -> Vec<usize> {
    p.runs
        .iter()
        .flat_map(|r| &r.clusters)
        .flat_map(|c| c.carets.iter().map(|k| k.byte_offset))
        .collect()
}

#[test]
fn one_to_many_and_many_to_one_rules_build_stable_maps() {
    let fonts = fonts();
    let rules = vec![
        ReplacementRule::many_to_one("ff-lig", "ff", 'f'),
        ReplacementRule::one_to_many("ae-exp", "æ", vec!['a', 'e']),
    ];
    let o = opts(200, rules.clone());
    let text = "ff æ";
    let p1 = styleglyph::shape_paragraph(text, &o, &fonts).unwrap();
    let p2 = styleglyph::shape_paragraph(text, &o, &fonts).unwrap();
    // Stable across independent cold builds.
    assert_eq!(p1.runs, p2.runs);
    assert_eq!(p1.layout, p2.layout);

    let mapped = rule_clusters(&p1);
    assert_eq!(mapped.len(), 2);

    let many = mapped
        .iter()
        .find(|c| c.source == Span::new(0, 2))
        .expect("ff many-to-one cluster");
    assert_eq!(many.source_map.rule_id.as_deref(), Some("ff-lig"));
    assert_eq!(many.glyphs.len(), 1);
    assert_eq!(many.advance, 10); // 'f' uses LatinSans default advance
    assert_eq!(many.source_map.entries.len(), 1);
    let e = &many.source_map.entries[0];
    assert_eq!(e.source, Span::new(0, 2));
    assert_eq!(e.glyphs, vec![0]);
    assert_eq!(e.x_start, 0);
    assert_eq!(e.x_end, many.advance);
    // The collapsed match keeps an internal logical caret at the f|f boundary.
    let internal: Vec<_> = many
        .carets
        .iter()
        .filter(|c| c.kind == CaretKind::Internal)
        .collect();
    assert_eq!(internal.len(), 1);
    assert_eq!(internal[0].byte_offset, 1);
    assert!(text.is_char_boundary(internal[0].byte_offset));

    // "ff æ": æ is U+00E6 (2 bytes) at bytes 3..5.
    let one = mapped
        .iter()
        .find(|c| c.source == Span::new(3, 5))
        .expect("æ one-to-many cluster");
    assert_eq!(one.source_map.rule_id.as_deref(), Some("ae-exp"));
    assert_eq!(one.glyphs.len(), 2);
    assert_eq!(one.glyphs[0].source, Span::new(3, 5));
    assert_eq!(one.glyphs[1].source, Span::new(3, 5));
    assert_eq!(one.advance, 20); // two default-advance glyphs
    assert_eq!(one.source_map.entries.len(), 1);
    assert_eq!(one.source_map.entries[0].glyphs, vec![0, 1]);
    assert_eq!(one.source_map.entries[0].x_end, 20);
    // A single source character has no internal legal byte boundary, so only
    // the two edge carets exist.
    assert_eq!(one.carets.len(), 2);
    assert!(one
        .carets
        .iter()
        .all(|c| text.is_char_boundary(c.byte_offset)));

    // The standalone planner agrees with the clusters the shaper emitted.
    let analysis = styleglyph::text::analyze(text, Direction::Ltr);
    let planned = styleglyph::rules::plan_matches(&analysis, &rules);
    assert_eq!(planned.len(), 2);
    assert_eq!(planned[0].source, Span::new(0, 2));
    assert_eq!(planned[1].source, Span::new(3, 5));
    assert_eq!(
        styleglyph::rules::fingerprint_rules(&rules),
        styleglyph::rules::fingerprint_rules(&rules)
    );
}

#[test]
fn wrapping_never_splits_an_indivisible_rule_replacement() {
    let fonts = fonts();
    let rules = vec![ReplacementRule::many_to_one("ff-lig", "ff", 'f')];
    // Width narrower than two ordinary f clusters but wider than the rule
    // glyph; the 10-wide atomic match must move as a whole.
    let p = styleglyph::shape_paragraph("ff ff", &opts(12, rules.clone()), &fonts).unwrap();
    assert!(p.layout.lines.len() >= 2);
    for target in [Span::new(0, 2), Span::new(3, 5)] {
        let placements: Vec<_> = p
            .layout
            .lines
            .iter()
            .flat_map(|l| &l.clusters)
            .filter(|c| c.source == target)
            .collect();
        assert_eq!(
            placements.len(),
            1,
            "match {target:?} must be placed exactly once"
        );
        assert_eq!(placements[0].width, 10);
        // It lives entirely on one line: no positioned cluster covers a
        // sub-span of the match on another line.
        let line = &p.layout.lines[placements[0].line];
        assert!(line.clusters.iter().any(|c| c.source == target));
    }
    // Every line geometry stays contiguous and within bookkeeping.
    styleglyph::layout::validate_layout(&p.layout).unwrap();

    // A width smaller than the replacement still renders it whole (the
    // oversized single cluster is forced onto its own line, never split).
    let tiny = styleglyph::shape_paragraph("ff", &opts(5, rules), &fonts).unwrap();
    assert_eq!(tiny.layout.lines.len(), 1);
    let only = &tiny.layout.lines[0].clusters[0];
    assert_eq!(only.source, Span::new(0, 2));
    assert_eq!(only.width, 10);
}

#[test]
fn splittable_rule_internal_carets_use_legal_byte_boundaries_and_advance_basis() {
    let fonts = fonts();
    // Multibyte pattern "éa": é occupies bytes 0..2, 'a' bytes 2..3. The
    // rule emits three glyphs; the internal source boundary is byte 2 and the
    // caret x must equal the cumulative advance of the first mapped glyph.
    let rules = vec![ReplacementRule::sequence(
        "ea-seq",
        "éa",
        vec!['x', 'y', 'z'],
        false,
    )];
    let text = "éa";
    let p = styleglyph::shape_paragraph(text, &opts(200, rules), &fonts).unwrap();
    for offset in all_caret_offsets(&p) {
        assert!(
            offset <= text.len() && text.is_char_boundary(offset),
            "illegal caret byte offset {offset}"
        );
    }
    let cluster = rule_clusters(&p).remove(0);
    let internal: Vec<_> = cluster
        .carets
        .iter()
        .filter(|c| c.kind == CaretKind::Internal)
        .collect();
    assert_eq!(internal.len(), 1);
    assert_eq!(internal[0].byte_offset, 2);
    assert_eq!(internal[0].x, cluster.glyphs[0].advance);
    // Caret coordinates walk the same advance axis as the map entries.
    let xs: Vec<i32> = cluster.carets.iter().map(|c| c.x).collect();
    for pair in xs.windows(2) {
        assert!(pair[0] <= pair[1]);
    }
    assert_eq!(cluster.carets.last().unwrap().x, cluster.advance);
    assert_eq!(
        cluster.source_map.entries.last().unwrap().x_end,
        cluster.advance
    );

    // Broad boundary property over a battery of multibyte rules and widths.
    let battery = [
        (
            "é é",
            vec![ReplacementRule::one_to_many("e", "é", vec!['e', 'e'])],
        ),
        (
            "中文",
            vec![ReplacementRule::many_to_one("cn", "中文", '中')],
        ),
        (
            "a\u{301}b",
            vec![ReplacementRule::sequence("mk", "á", vec!['a'], true)],
        ),
    ];
    for (text, rules) in battery {
        for width in [8i32, 24, 64, 200] {
            let p = styleglyph::shape_paragraph(text, &opts(width, rules.clone()), &fonts).unwrap();
            for offset in all_caret_offsets(&p) {
                assert!(
                    text.is_char_boundary(offset),
                    "text={text:?} width={width} offset={offset}"
                );
            }
            styleglyph::reference::validate_round_trips(&p).unwrap();
        }
    }
}

#[test]
fn toggling_rule_changes_advance_and_reflows_with_distinct_identity() {
    let fonts = fonts();
    let text = "æ æ æ";
    let plain = opts(24, vec![]);
    let enabled = opts(
        24,
        vec![ReplacementRule::one_to_many("ae", "æ", vec!['a', 'e'])],
    );
    let disabled = opts(
        24,
        vec![ReplacementRule::one_to_many("ae", "æ", vec!['a', 'e']).disabled()],
    );

    let p_plain = styleglyph::shape_paragraph(text, &plain, &fonts).unwrap();
    let p_on = styleglyph::shape_paragraph(text, &enabled, &fonts).unwrap();
    let p_off_rule = styleglyph::shape_paragraph(text, &disabled, &fonts).unwrap();

    // The expansion doubles each æ advance (10 -> 20), so layout must change.
    assert_ne!(p_on.layout, p_plain.layout);
    assert_ne!(p_on.runs, p_plain.runs);
    let on_max = p_on.layout.lines.iter().map(|l| l.width).max().unwrap();
    let plain_max = p_plain.layout.lines.iter().map(|l| l.width).max().unwrap();
    assert!(on_max > plain_max);
    assert!(p_on.layout.lines.len() >= p_plain.layout.lines.len());
    // A disabled rule is invisible: identical to having no rule at all.
    assert_eq!(p_off_rule.runs, p_plain.runs);
    assert_eq!(p_off_rule.layout, p_plain.layout);

    // Contract identity must distinguish the configurations.
    let key_plain = styleglyph::cache::contract_key(text, &plain, &fonts);
    let key_on = styleglyph::cache::contract_key(text, &enabled, &fonts);
    let key_disabled = styleglyph::cache::contract_key(text, &disabled, &fonts);
    assert_ne!(key_plain, key_on);
    assert_ne!(key_on, key_disabled);
    assert!(key_on.contains("rules"));

    // The cold reference honors rules and structurally agrees with the fast path.
    let cold = styleglyph::reference::cold(text, &enabled, &fonts).unwrap();
    assert!(styleglyph::reference::compare(&p_on, &cold).equal);
    styleglyph::reference::validate_round_trips(&p_on).unwrap();
}

#[test]
fn cache_edit_with_toggled_rules_rebuilds_layout_and_publishes() {
    let fonts = fonts();
    let off = opts(40, vec![]);
    let on = opts(40, vec![ReplacementRule::many_to_one("ff", "ff", 'f')]);
    let cache = styleglyph::cache::ParagraphCache::new();
    cache.insert_cold("p", "ff ff", &off, &fonts).unwrap();
    let old = cache.get("p").unwrap();
    assert_eq!(old.revision, 1);
    // Toggle the rule set through an identity-preserving no-op edit.
    let (next, receipt) = cache
        .edit(
            "p",
            1,
            &Edit {
                replace: Span::new(0, 0),
                insert: String::new(),
            },
            &on,
            &fonts,
        )
        .unwrap();
    assert!(receipt.published);
    assert_eq!(next.revision, 2);
    assert_ne!(next.layout, old.layout);
    assert!(next
        .runs
        .iter()
        .flat_map(|r| &r.clusters)
        .any(|c| c.source_map.rule_id.is_some()));
    let cold = styleglyph::reference::cold(&next.text, &on, &fonts).unwrap();
    let inc = Paragraph {
        analysis: next.analysis.clone(),
        runs: next.runs.clone(),
        layout: next.layout.clone(),
    };
    assert!(styleglyph::reference::compare(&inc, &cold).equal);
    // Stale revision is still fenced.
    assert!(cache
        .edit(
            "p",
            1,
            &Edit {
                replace: Span::new(0, 1),
                insert: "x".into()
            },
            &on,
            &fonts
        )
        .is_err());
}

#[test]
fn rules_that_do_not_match_keep_legacy_glyph_results() {
    let fonts = fonts();
    let text = "office fi fix";
    let plain = opts(120, vec![]);
    let unrelated = opts(
        120,
        vec![
            ReplacementRule::many_to_one("zz", "zz", 'z'),
            ReplacementRule::one_to_many("qq", "q", vec!['q', 'q']),
        ],
    );
    let p_plain = styleglyph::shape_paragraph(text, &plain, &fonts).unwrap();
    let p_rules = styleglyph::shape_paragraph(text, &unrelated, &fonts).unwrap();
    // Every glyph, advance, caret (including the built-in fi ligature) and
    // line geometry is exactly the legacy result.
    assert_eq!(p_rules.analysis, p_plain.analysis);
    assert_eq!(p_rules.runs, p_plain.runs);
    assert_eq!(p_rules.layout, p_plain.layout);

    // The built-in fi ligature retains its frozen cluster values and has no
    // rule map attached.
    let fi = p_plain
        .runs
        .iter()
        .flat_map(|r| &r.clusters)
        .find(|c| c.source == Span::new(7, 9))
        .unwrap();
    // "office fi fix": office=0..6, space=6..7, fi=7..9.
    assert_eq!(fi.advance, 13);
    assert_eq!(fi.glyphs.len(), 1);
    assert!(!fi.glyphs[0].missing);
    assert_eq!(fi.source_map.rule_id, None);
    let mid = fi
        .carets
        .iter()
        .find(|c| c.kind == CaretKind::Internal)
        .unwrap();
    assert_eq!(mid.byte_offset, 8);
    assert_eq!(mid.x, 6);
}

#[test]
fn rule_paragraphs_pass_exhaustive_hit_round_trips() {
    let fonts = fonts();
    let rule_sets = vec![
        vec![ReplacementRule::many_to_one("fi2", "fi", 'ﬁ')],
        vec![
            ReplacementRule::one_to_many("ae", "æ", vec!['a', 'e']),
            ReplacementRule::many_to_one("ff", "ff", 'f'),
        ],
        styleglyph::parse_rules_text("ff => f\næ => ae\néa => xyz\n").unwrap(),
    ];
    let texts = ["ff fi æ", "éa ff", "office æ ff"];
    for (rules, text) in rule_sets.iter().zip(texts.iter().copied()) {
        for width in [30i32, 60, 120] {
            let p = styleglyph::shape_paragraph(text, &opts(width, rules.clone()), &fonts).unwrap();
            styleglyph::reference::validate_round_trips(&p).unwrap();
        }
    }
}

#[test]
fn configured_rule_claims_atom_before_builtin_fi_merge() {
    let fonts = fonts();
    // A rule matching the 'i' atom inside "fi" must win over the hard-coded
    // fi ligature: the f stays a standalone legacy cluster and the i becomes
    // a mapping-backed rule cluster.
    let rules = vec![ReplacementRule::sequence("i-to-j", "i", vec!['j'], true)];
    let p = styleglyph::shape_paragraph("fi", &opts(120, rules), &fonts).unwrap();
    let clusters: Vec<_> = p.runs.iter().flat_map(|r| &r.clusters).collect();
    assert_eq!(clusters.len(), 2);
    assert_eq!(clusters[0].source, Span::new(0, 1));
    assert_eq!(clusters[0].source_map.rule_id, None);
    assert_eq!(clusters[1].source, Span::new(1, 2));
    assert_eq!(clusters[1].source_map.rule_id.as_deref(), Some("i-to-j"));
    assert_eq!(clusters[1].glyphs.len(), 1);
    // Partition validation and all boundary checks already ran inside shape.
    styleglyph::reference::validate_round_trips(&p).unwrap();

    // A configured rule for the whole "fi" span replaces the built-in merge.
    let rules = vec![ReplacementRule::many_to_one("custom-fi", "fi", 'f')];
    let p = styleglyph::shape_paragraph("fi", &opts(120, rules), &fonts).unwrap();
    let clusters: Vec<_> = p.runs.iter().flat_map(|r| &r.clusters).collect();
    assert_eq!(clusters.len(), 1);
    assert_eq!(clusters[0].source, Span::new(0, 2));
    assert_eq!(clusters[0].source_map.rule_id.as_deref(), Some("custom-fi"));
}

#[test]
fn rtl_rule_caret_geometry_mirrors_and_round_trips() {
    let fonts = fonts();
    // Arabic many-to-one collapse: "اب" (two RTL chars, 4 bytes) -> one ب glyph.
    let rules = vec![ReplacementRule::many_to_one("ab-lig", "اب", 'ب')];
    let text = "اب";
    let p = styleglyph::shape_paragraph(text, &opts(120, rules), &fonts).unwrap();
    let cluster = rule_clusters(&p).remove(0);
    assert_eq!(cluster.direction, Direction::Rtl);
    assert_eq!(cluster.source, Span::new(0, 4));
    for offset in all_caret_offsets(&p) {
        assert!(text.is_char_boundary(offset));
    }
    // After RTL mirroring the source-start caret is at the right edge and the
    // source-end caret at x=0 on the positioned line.
    let line = &p.layout.lines[0];
    let positioned = &line.clusters[0];
    let abs: Vec<(usize, i32, Affinity)> = positioned
        .carets
        .iter()
        .map(|c| (c.byte_offset, c.x, c.affinity.clone()))
        .collect();
    let start = abs.iter().find(|(o, _, _)| *o == 0).unwrap();
    let end = abs.iter().find(|(o, _, _)| *o == 4).unwrap();
    assert_eq!(end.1, 0);
    assert_eq!(start.1, positioned.width);
    // Exhaustive hit testing remains invertible under mirrored geometry.
    styleglyph::reference::validate_round_trips(&p).unwrap();
}

#[test]
fn options_builder_and_rule_module_paths_are_public() {
    let rule = ReplacementRule::one_to_many("r", "æ", vec!['a', 'e']);
    let o = ParagraphOptions::default().with_rules(vec![rule.clone()]);
    assert_eq!(o.rules, vec![rule]);
    // The rule types are reachable through the rules module as well as root.
    let _: styleglyph::rules::ReplacementRule = rule;
    let set = styleglyph::rules::RuleSet::from_rules(o.rules.clone());
    assert_eq!(set.len(), 1);
    assert!(set.validate().is_ok());
    assert_ne!(set.fingerprint(), 0);
}

#[test]
fn broad_rule_sweep_holds_all_invariants() {
    let fonts = fonts();
    let texts = [
        "office file",
        "abc אבג 123",
        "Latin العربية 中文",
        "á fi ب\u{64e}",
        "ff fi ff æ ø éa中文 ab اب",
        "   \n\t mixed  space",
        "a",
        "",
    ];
    let rule_sets: Vec<Vec<ReplacementRule>> = vec![
        vec![],
        vec![ReplacementRule::many_to_one("fi", "fi", 'ﬁ')],
        vec![
            ReplacementRule::many_to_one("ff", "ff", 'f'),
            ReplacementRule::one_to_many("ae", "æ", vec!['a', 'e']),
        ],
        vec![
            ReplacementRule::substitution("r1", "fi", "ﬁ").with_priority(1),
            ReplacementRule::substitution("r2", "fi", "x").with_priority(10),
        ],
        vec![ReplacementRule::sequence(
            "multi",
            "éa",
            vec!['X', 'Y', 'Z'],
            false,
        )],
        vec![
            ReplacementRule::many_to_one("cn", "中文", '中'),
            ReplacementRule::one_to_many("ar", "اب", vec!['ب', 'ا']),
        ],
        vec![ReplacementRule::substitution("ws", " ", "·")],
        vec![ReplacementRule::many_to_one("nl", "\n", '\n')],
        vec![ReplacementRule::one_to_many(
            "big",
            "a",
            vec!['a', 'b', 'c', 'd'],
        )],
        vec![ReplacementRule::many_to_one("disabled", "fi", 'ﬁ').disabled()],
        vec![
            ReplacementRule::many_to_one("a1", "ab", 'A'),
            ReplacementRule::one_to_many("a2", "a", vec!['x', 'y']).with_priority(5),
        ],
        styleglyph::parse_rules_text("ff => f\næ => ae\néa => xyz\n").unwrap(),
    ];
    let widths = [1i32, 3, 7, 12, 20, 40, 80, 200];
    let mut cases = 0;
    for text in texts {
        for rules in &rule_sets {
            styleglyph::rules::validate_rules(rules).unwrap();
            for width in widths {
                let o = opts(width, rules.clone());
                let p = styleglyph::shape_paragraph(text, &o, &fonts).unwrap_or_else(|e| {
                    panic!("shape failed text={text:?} w={width} rules={rules:?}: {e}")
                });
                for offset in all_caret_offsets(&p) {
                    assert!(
                        offset <= text.len() && text.is_char_boundary(offset),
                        "bad offset {offset} text={text:?}"
                    );
                }
                let cold = styleglyph::reference::cold(text, &o, &fonts).unwrap();
                let report = styleglyph::reference::compare(&p, &cold);
                assert!(
                    report.equal,
                    "compare mismatch text={text:?} w={width}: {}",
                    report.reason
                );
                styleglyph::reference::validate_round_trips(&p).unwrap_or_else(|e| {
                    panic!("roundtrip failed text={text:?} w={width} rules={rules:?}: {e}")
                });
                for c in p.runs.iter().flat_map(|r| &r.clusters) {
                    if c.source_map.rule_id.is_some() {
                        let placements = p
                            .layout
                            .lines
                            .iter()
                            .flat_map(|l| &l.clusters)
                            .filter(|pc| pc.source == c.source)
                            .count();
                        assert_eq!(
                            placements, 1,
                            "rule {:?} source {:?}",
                            c.source_map.rule_id, c.source
                        );
                    }
                }
                cases += 1;
            }
            let o = opts(40, rules.clone());
            let p1 = styleglyph::shape_paragraph(text, &o, &fonts).unwrap();
            let p2 = styleglyph::shape_paragraph(text, &o, &fonts).unwrap();
            assert_eq!(p1.runs, p2.runs);
            assert_eq!(p1.layout, p2.layout);
        }
    }
    assert!(cases > 500);
}
