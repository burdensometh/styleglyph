//! Contract tests for justified spacing with non-stretchable name and
//! inline-code glyph regions.
//!
//! These exercise the public library surface exactly as a product integrator
//! would: configure [`ParagraphOptions`], run the cold pipeline, and check
//! target-width edges, deterministic integer allocation, caret/hit/highlight
//! coordinate follow-through, logical copy across RTL wraps, and fresh
//! re-allocation after cache edits.

use styleglyph::*;
use styleglyph::cache::ParagraphCache;

fn fonts() -> FontBook {
    styleglyph::fallback::fixture_fonts()
}

fn opts(width: i32) -> ParagraphOptions {
    // Defaults enable the editor justification policy over ASCII spaces.
    ParagraphOptions { width, line_height: 16, ..Default::default() }
}

fn opts_with(width: i32, justification: Justification) -> ParagraphOptions {
    ParagraphOptions { width, line_height: 16, justification, ..Default::default() }
}

fn shape(text: &str, o: &ParagraphOptions) -> Paragraph {
    styleglyph::shape_paragraph(text, o, &fonts()).unwrap()
}

fn gap_clusters<'a>(p: &'a Paragraph, line: usize) -> Vec<&'a PositionedCluster> {
    p.layout.lines[line].clusters.iter().filter(|c| c.stretch > 0).collect()
}

#[test]
fn non_last_lines_fill_target_width_with_equal_integer_split() {
    // "aa bb cc": every ordinary letter advances 10, ASCII space 5 in the
    // fixture. Width 54 wraps after the trailing space of "aa bb " whose
    // natural width is 50. Surplus 4 over two visual gaps -> +2 each.
    let p = shape("aa bb cc", &opts(54));
    assert_eq!(p.layout.lines.len(), 2);
    let line0 = &p.layout.lines[0];
    assert_eq!(line0.width, 54, "justified line must hold the target width");
    assert_eq!(line0.clusters.first().unwrap().x, 0, "left edge stays at 0");
    let last = line0.clusters.last().unwrap();
    assert_eq!(last.x + last.width, 54, "right edge must reach target");

    let gaps = gap_clusters(&p, 0);
    assert_eq!(gaps.len(), 2);
    for g in &gaps {
        assert_eq!(g.stretch, 2);
        assert_eq!(g.width, 7, "natural space 5 + 2");
    }
    // Exact coordinates of the two widened gaps.
    let first = line0.clusters.iter().find(|c| c.source == Span::new(2, 3)).unwrap();
    let second = line0.clusters.iter().find(|c| c.source == Span::new(5, 6)).unwrap();
    assert_eq!((first.x, first.width, first.stretch), (20, 7, 2));
    assert_eq!((second.x, second.width, second.stretch), (47, 7, 2));

    // Allocation records mirror the cluster geometry exactly.
    assert_eq!(p.layout.allocations.len(), 2);
    for a in &p.layout.allocations {
        assert_eq!(a.line, 0);
        assert_eq!(a.width, a.natural_width + a.added);
        let c = &line0.clusters.iter().find(|c| c.cluster_index == a.cluster_index).unwrap();
        assert_eq!((c.x, c.width, c.stretch), (a.x, a.width, a.added));
    }

    // The paragraph's final line ("cc") keeps its natural width.
    let last_line = &p.layout.lines[1];
    assert_eq!(last_line.width, 20);
    assert!(last_line.clusters.iter().all(|c| c.stretch == 0));
}

#[test]
fn final_line_and_lines_without_gaps_keep_natural_width() {
    // One short line: it is the paragraph end, so no allocation even though
    // the target width is much larger.
    let p = shape("abcdef", &opts(80));
    assert_eq!(p.layout.lines.len(), 1);
    assert_eq!(p.layout.lines[0].width, 60);
    assert!(p.layout.allocations.is_empty());

    // A mixed paragraph where the Arabic-only wrapped line has no stretchable
    // whitespace: it stays at its natural 66 while the office line justifies.
    let p = shape("office العربية 中文", &opts(72));
    let arabic_line = p
        .layout
        .lines
        .iter()
        .find(|l| l.clusters.iter().all(|c| c.direction == Direction::Rtl || c.source.start >= 7 && c.source.end <= 21)
            && l.clusters.iter().any(|c| c.direction == Direction::Rtl))
        .expect("Arabic-only wrapped line");
    assert_eq!(arabic_line.width, 66);
    assert!(arabic_line.clusters.iter().all(|c| c.stretch == 0));
    // The first line ("office " with one ordinary space) is justified to 72.
    assert_eq!(p.layout.lines[0].width, 72);
    assert_eq!(gap_clusters(&p, 0).len(), 1);
}

#[test]
fn surplus_remainder_goes_to_leftmost_visual_gaps() {
    // Construct a line whose fitted content has three spaces and surplus 7:
    // use a wide enough width that "a a a a" stays on one wrapped line pair.
    // "a a a a" natural = 4*10 + 3*5 = 55; force a wrap by using width 46 so
    // the first fitted line ends at the second space (verified below).
    let p = shape("a a a a", &opts(46));
    // Find a justified line and check the integer split rule.
    for line in &p.layout.lines {
        let adds: Vec<i32> = line.clusters.iter().filter(|c| c.stretch > 0).map(|c| c.stretch).collect();
        if !adds.is_empty() {
            let total: i32 = adds.iter().sum();
            let n = adds.len() as i32;
            let base = total / n;
            let rem = (total % n) as usize;
            for (i, add) in adds.iter().enumerate() {
                assert_eq!(*add, base + if i < rem { 1 } else { 0 }, "remainder ordering");
            }
            assert_eq!(line.width, 46);
        }
    }
}

#[test]
fn explicit_name_and_code_regions_are_never_stretched() {
    // Region [3,8) is "bb cc", containing the space at byte 5. The ordinary
    // space at byte 2 is the only eligible gap on the first fitted line.
    let cfg = Justification::default().with_regions(vec![InlineRegion::name(3, 8)]);
    let p = shape("aa bb cc", &opts_with(54, cfg));
    let line0 = &p.layout.lines[0];
    let ordinary = line0.clusters.iter().find(|c| c.source == Span::new(2, 3)).unwrap();
    let protected = line0.clusters.iter().find(|c| c.source == Span::new(5, 6)).unwrap();
    assert_eq!(protected.stretch, 0);
    assert_eq!(protected.width, 5);
    assert_eq!(ordinary.stretch, 4, "the sole eligible gap absorbs all surplus");
    assert_eq!(ordinary.width, 9);
    assert_eq!(line0.width, 54);
    // No allocation record touches the protected space.
    assert!(!p.layout.allocations.iter().any(|a| a.source == Span::new(5, 6)));

    // A Code region declared with the constructor works the same way.
    let cfg = Justification::default().with_region(InlineRegion::code(3, 8));
    let p = shape("aa bb cc", &opts_with(54, cfg));
    let protected = p.layout.lines[0].clusters.iter().find(|c| c.source == Span::new(5, 6)).unwrap();
    assert_eq!(protected.stretch, 0);
}

#[test]
fn flat_name_and_code_span_option_fields_merge_into_regions() {
    let o = ParagraphOptions {
        width: 54,
        line_height: 16,
        names: vec![Span::new(3, 8)],
        ..Default::default()
    };
    let p = shape("aa bb cc", &o);
    let protected = p.layout.lines[0].clusters.iter().find(|c| c.source == Span::new(5, 6)).unwrap();
    assert_eq!(protected.stretch, 0);
    let ordinary = p.layout.lines[0].clusters.iter().find(|c| c.source == Span::new(2, 3)).unwrap();
    assert_eq!(ordinary.stretch, 4);

    let o2 = ParagraphOptions::default().with_code_spans(vec![Span::new(3, 8)]).with_justify(true);
    assert_eq!(o2.effective_justification().regions.len(), 1);
    assert_eq!(o2.effective_justification().regions[0].kind, InlineRegionKind::Code);
}

#[test]
fn markup_scanning_protects_code_and_name_spans() {
    let text = "hello @Alice use `a b` ok";
    let cfg = Justification::default().with_markup(MarkupMode::Auto);
    let regions = styleglyph::justify::resolve_regions(text, &cfg);
    let slices: Vec<&str> = regions.iter().map(|r| &text[r.span.start..r.span.end]).collect();
    assert!(slices.contains(&"@Alice"));
    assert!(slices.contains(&"`a b`"));
    assert!(regions.iter().any(|r| r.kind == InlineRegionKind::Name));
    assert!(regions.iter().any(|r| r.kind == InlineRegionKind::Code));

    let p = shape(text, &opts_with(96, cfg));
    // Universal invariant: no cluster overlapping a protected region is stretched.
    for line in &p.layout.lines {
        for c in &line.clusters {
            if regions.iter().any(|r| r.overlaps(&c.source)) {
                assert_eq!(c.stretch, 0, "protected cluster {:?} was stretched", c.source);
            }
        }
    }
    // The code-internal space (byte 19) is specifically never an allocation.
    let code_space = Span::new(19, 20);
    assert_eq!(&text[code_space.start..code_space.end], " ");
    for line in &p.layout.lines {
        if let Some(c) = line.clusters.iter().find(|c| c.source == code_space) {
            assert_eq!(c.stretch, 0);
        }
    }
    // And the layout still validates and round-trips every hit.
    styleglyph::reference::validate_round_trips(&p).unwrap();
}

#[test]
fn clicks_caret_projection_and_highlights_follow_new_coordinates() {
    let p = shape("aa bb cc", &opts(54));
    // The first widened gap occupies [20,27). Clicks inside it must resolve to
    // one of its legal source boundaries and project back to the same caret.
    for x in 20..=27 {
        let hit = styleglyph::selection::hit_test(&p.layout, Point { x, y: 8 }).unwrap();
        assert!(hit.byte_offset == 2 || hit.byte_offset == 3, "gap click {x} -> {}", hit.byte_offset);
        let q = styleglyph::selection::project_hit(&p.layout, &hit).unwrap();
        let again = styleglyph::selection::hit_test(&p.layout, q).unwrap();
        assert_eq!((hit.byte_offset, hit.affinity), (again.byte_offset, again.affinity));
    }

    // A selection spanning exactly the widened space yields a highlight whose
    // rectangle uses the new stretched x/width.
    let h1 = styleglyph::selection::hit_test(&p.layout, Point { x: 21, y: 8 }).unwrap();
    let h2 = styleglyph::selection::hit_test(&p.layout, Point { x: 26, y: 8 }).unwrap();
    let sel = styleglyph::selection::make_selection(&p.analysis, &p.layout, h1, h2).unwrap();
    assert_eq!(sel.source, Span::new(2, 3));
    let h = sel.highlights.iter().find(|h| h.source == Span::new(2, 3)).expect("space highlight");
    assert_eq!((h.line, h.x, h.width), (0, 20, 7));
    assert_eq!(sel.copied, " ");

    // Exhaustive point sweep over every justified line coordinate.
    styleglyph::reference::validate_round_trips(&p).unwrap();
}

#[test]
fn rtl_wrapped_lines_copy_logical_order_and_round_trip() {
    let text = "left אבג right";
    let p = shape(text, &opts(48));
    assert!(p.layout.lines.len() >= 2, "fixture must wrap");
    // Every justified line still ends at the target.
    for line in &p.layout.lines {
        if p.layout.allocations.iter().any(|a| a.line == line.index) {
            assert_eq!(line.width, 48);
        }
    }
    let anchor = Hit { byte_offset: 0, affinity: Affinity::Leading, line: 0, cluster_index: 0, distance: 0 };
    let focus = Hit { byte_offset: text.len(), affinity: Affinity::Trailing, line: p.layout.lines.len() - 1, cluster_index: 0, distance: 0 };
    let sel = styleglyph::selection::make_selection(&p.analysis, &p.layout, anchor, focus).unwrap();
    // Copy is the original logical byte order, never the visual reordered one.
    assert_eq!(sel.copied, text);
    assert_eq!(sel.source, Span::new(0, text.len()));
    // Highlight fragments cover every source byte.
    let mut covered = vec![false; text.len()];
    for h in &sel.highlights {
        for i in h.source.start..h.source.end {
            covered[i] = true;
        }
    }
    for (i, _) in text.char_indices() {
        assert!(covered[i], "logical byte {i} has no highlight");
    }
    styleglyph::reference::validate_round_trips(&p).unwrap();

    // A fully RTL paragraph with stretched mirrored gaps also round-trips.
    let rtl = shape("اب جد اب جد", &opts(60));
    assert_eq!(rtl.layout.lines[0].width, 60);
    styleglyph::reference::validate_round_trips(&rtl).unwrap();
}

#[test]
fn base_rtl_paragraph_justifies_and_copies_logical_order() {
    let text = "اب جد اب جد و جد";
    let o = ParagraphOptions { width: 64, line_height: 16, direction: Direction::Rtl, ..Default::default() };
    let p = styleglyph::shape_paragraph(text, &o, &fonts()).unwrap();
    assert!(p.layout.lines.len() >= 2);
    for line in &p.layout.lines {
        if p.layout.allocations.iter().any(|a| a.line == line.index) {
            assert_eq!(line.width, 64);
            assert_eq!(line.clusters.first().unwrap().x, 0);
            let last = line.clusters.last().unwrap();
            assert_eq!(last.x + last.width, 64);
        }
    }
    let anchor = Hit { byte_offset: 0, affinity: Affinity::Leading, line: 0, cluster_index: 0, distance: 0 };
    let focus = Hit { byte_offset: text.len(), affinity: Affinity::Trailing, line: p.layout.lines.len() - 1, cluster_index: 0, distance: 0 };
    let sel = styleglyph::selection::make_selection(&p.analysis, &p.layout, anchor, focus).unwrap();
    assert_eq!(sel.copied, text);
    styleglyph::reference::validate_round_trips(&p).unwrap();
    // Cold reference with the same RTL options agrees.
    let cold = styleglyph::reference::cold(text, &o, &fonts()).unwrap();
    assert!(styleglyph::reference::compare(&p, &cold).equal);
    // Empty paragraph still round-trips after the layout pass.
    let empty = styleglyph::shape_paragraph("", &o, &fonts()).unwrap();
    let h = styleglyph::selection::hit_test(&empty.layout, Point { x: 0, y: 0 }).unwrap();
    let q = styleglyph::selection::project_hit(&empty.layout, &h).unwrap();
    let h2 = styleglyph::selection::hit_test(&empty.layout, q).unwrap();
    assert_eq!((h.byte_offset, h.affinity), (h2.byte_offset, h2.affinity));
}

#[test]
fn disable_switch_and_disabled_config_keep_natural_geometry() {
    let off_switch = ParagraphOptions { width: 54, line_height: 16, justify: false, ..Default::default() };
    let p = shape("aa bb cc", &off_switch);
    assert_eq!(p.layout.lines[0].width, 50);
    assert!(p.layout.allocations.is_empty());

    let off_cfg = opts_with(54, Justification::disabled());
    let p = shape("aa bb cc", &off_cfg);
    assert_eq!(p.layout.lines[0].width, 50);
    assert!(p.layout.allocations.is_empty());

    // The stable four-argument layout entry applies the default policy.
    let fonts = fonts();
    let analysis = styleglyph::text::analyze("aa bb cc", Direction::Ltr);
    let runs = styleglyph::shaping::shape(&analysis, &fonts, &FeatureSet::default()).unwrap();
    let direct = styleglyph::layout::layout(&analysis, &runs, 54, 16).unwrap();
    assert_eq!(direct.lines[0].width, 54);
    assert_eq!(direct.allocations.len(), 2);
}

#[test]
fn cold_reference_agrees_with_justified_pipeline() {
    let texts = [
        "aa bb cc",
        "hello world foo bar",
        "left אבג right",
        "office العربية 中文",
        "use `a b` and @Alice here",
        "The quick brown fox jumps over the lazy dog repeatedly",
    ];
    for text in texts {
        for width in [48, 60, 72, 96, 160] {
            let o = opts_with(width, Justification::default().with_markup(MarkupMode::Auto));
            let fast = styleglyph::shape_paragraph(text, &o, &fonts()).unwrap();
            let cold = styleglyph::reference::cold(text, &o, &fonts()).unwrap();
            let report = styleglyph::reference::compare(&fast, &cold);
            assert!(report.equal, "text={text:?} width={width}: {}", report.reason);
            styleglyph::reference::validate_round_trips(&fast).unwrap();
        }
    }
}

#[test]
fn cache_edit_reflows_and_never_keeps_old_allocations() {
    let fonts = fonts();
    let o = opts(54);
    let cache = ParagraphCache::new();
    cache.insert_cold("p", "aa bb cc", &o, &fonts).unwrap();

    // Edit the whole paragraph to a short single line: the new layout must have
    // no allocations at all (the previous +2/+2 distribution is gone).
    let (snap, receipt) = cache
        .edit("p", 1, &Edit { replace: Span::new(0, 8), insert: "aa bb".into() }, &o, &fonts)
        .unwrap();
    assert!(receipt.published);
    assert_eq!(snap.text, "aa bb");
    assert!(snap.layout.allocations.is_empty());
    assert_eq!(snap.layout.lines[0].width, 45);
    let cold = styleglyph::reference::cold(&snap.text, &o, &fonts).unwrap();
    let inc = Paragraph { analysis: snap.analysis.clone(), runs: snap.runs.clone(), layout: snap.layout.clone() };
    assert!(styleglyph::reference::compare(&inc, &cold).equal);

    // Editing back to the long text rebuilds the allocation from scratch and
    // matches a cold rebuild with the same options.
    let (snap2, _) = cache
        .edit("p", 2, &Edit { replace: Span::new(0, 5), insert: "aa bb cc".into() }, &o, &fonts)
        .unwrap();
    assert_eq!(snap2.text, "aa bb cc");
    assert_eq!(snap2.layout.allocations.len(), 2);
    assert!(snap2.layout.allocations.iter().all(|a| a.added == 2));
    let cold2 = styleglyph::reference::cold(&snap2.text, &o, &fonts).unwrap();
    let inc2 = Paragraph { analysis: snap2.analysis.clone(), runs: snap2.runs.clone(), layout: snap2.layout.clone() };
    assert!(styleglyph::reference::compare(&inc2, &cold2).equal);

    // An edit under a region-bearing option also agrees with cold reference
    // and the protected space stays unallocated after the edit.
    let o_regions = opts_with(54, Justification::default().with_region(InlineRegion::name(3, 8)));
    let cache2 = ParagraphCache::new();
    cache2.insert_cold("q", "aa bb cc", &o_regions, &fonts).unwrap();
    let (snap3, _) = cache2
        .edit("q", 1, &Edit { replace: Span::new(0, 2), insert: "aa".into() }, &o_regions, &fonts)
        .unwrap();
    let cold3 = styleglyph::reference::cold(&snap3.text, &o_regions, &fonts).unwrap();
    let inc3 = Paragraph { analysis: snap3.analysis.clone(), runs: snap3.runs.clone(), layout: snap3.layout.clone() };
    assert!(styleglyph::reference::compare(&inc3, &cold3).equal);
    styleglyph::reference::validate_round_trips(&inc3).unwrap();
}

#[test]
fn contract_key_includes_justification_identity() {
    let fonts = fonts();
    let base = opts(54);
    let off = ParagraphOptions { width: 54, line_height: 16, justify: false, ..Default::default() };
    let regions = opts_with(54, Justification::default().with_region(InlineRegion::code(2, 5)));
    let markup = opts_with(54, Justification::default().with_markup(MarkupMode::Auto));
    let k_base = styleglyph::cache::contract_key("aa bb cc", &base, &fonts);
    assert_ne!(k_base, styleglyph::cache::contract_key("aa bb cc", &off, &fonts));
    assert_ne!(k_base, styleglyph::cache::contract_key("aa bb cc", &regions, &fonts));
    assert_ne!(k_base, styleglyph::cache::contract_key("aa bb cc", &markup, &fonts));
    // Same config is stable across calls.
    assert_eq!(k_base, styleglyph::cache::contract_key("aa bb cc", &base, &fonts));
}

#[test]
fn config_aliases_and_builders_are_usable() {
    // The benchmark-facing vocabulary aliases all name the same config type.
    let cfg: styleglyph::JustifyConfig = styleglyph::Justification::default()
        .with_region(InlineRegion::name(0, 2));
    let _opts = ParagraphOptions { width: 80, line_height: 16, justification: cfg.clone(), ..Default::default() };
    let _o2 = ParagraphOptions::default().with_justify(true).with_regions(vec![InlineRegion::code(0, 3)]);
    assert!(styleglyph::JustifyOptions::default().enabled);
    assert!(styleglyph::JustificationOptions::default().enabled);
    // RegionKind / InlineKind aliases expose the same variants.
    let k: styleglyph::RegionKind = InlineRegionKind::Name;
    assert_eq!(k, styleglyph::RegionKind::Name);
    assert_eq!(styleglyph::InlineKind::Code, InlineRegionKind::Code);
    assert_eq!(InlineRegion::new(Span::new(0, 1), InlineRegionKind::Code).kind, InlineRegionKind::Code);
}

#[test]
fn direct_regions_field_and_region_aliases_work() {
    // Alternative integrator vocabulary: top-level `regions` field and the
    // `Region` / `RegionType` aliases.
    let r: styleglyph::Region = styleglyph::Region::new(Span::new(3, 8), styleglyph::RegionType::Name);
    let o = ParagraphOptions {
        width: 54,
        line_height: 16,
        regions: vec![r],
        ..Default::default()
    };
    let p = shape("aa bb cc", &o);
    let protected = p.layout.lines[0].clusters.iter().find(|c| c.source == Span::new(5, 6)).unwrap();
    assert_eq!(protected.stretch, 0);
    let o2 = ParagraphOptions::default();
    assert!(o2.regions.is_empty() && o2.inline_regions.is_empty() && o2.names.is_empty() && o2.code_spans.is_empty());
}
