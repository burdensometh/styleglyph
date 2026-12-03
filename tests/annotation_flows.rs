//! End-to-end flows for saved annotations and revision-safe re-anchoring.
//!
//! These tests encode the product contract from the task: a saved selection is
//! a logical byte range; edits before it shift it; endpoint insertion
//! inclusion is fixed at save time; full deletion invalidates without
//! re-binding to same text; line width never moves the logical range; and
//! crossing multiple committed edits names the applied revision.

use styleglyph::annotation::*;
use styleglyph::*;

fn fonts() -> FontBook {
    styleglyph::fallback::fixture_fonts()
}

fn opts(width: i32) -> ParagraphOptions {
    ParagraphOptions {
        width,
        line_height: 16,
        ..Default::default()
    }
}

fn hit(offset: usize) -> Hit {
    Hit {
        byte_offset: offset,
        affinity: Affinity::Leading,
        line: 0,
        cluster_index: 0,
        distance: 0,
    }
}

/// Build a real Selection over `[start, end)` of the shaped paragraph text.
fn selection_over(text: &str, width: i32, start: usize, end: usize) -> (Paragraph, Selection) {
    let p = styleglyph::shape_paragraph(text, &opts(width), &fonts()).unwrap();
    let s = styleglyph::selection::make_selection(
        &p.analysis,
        &p.layout,
        hit(start),
        Hit {
            byte_offset: end,
            affinity: Affinity::Trailing,
            line: 0,
            cluster_index: 0,
            distance: 0,
        },
    )
    .unwrap();
    (p, s)
}

fn ce(rev: u64, s: usize, e: usize, insert: &str) -> CommittedEdit {
    CommittedEdit::at(rev, s, e, insert)
}

fn merge_spans(spans: &[Span]) -> Vec<Span> {
    let mut sorted: Vec<Span> = spans.to_vec();
    sorted.sort_by_key(|s| s.start);
    let mut out: Vec<Span> = Vec::new();
    for s in sorted {
        if let Some(last) = out.last_mut() {
            if s.start <= last.end {
                last.end = last.end.max(s.end);
            } else {
                out.push(s);
            }
        } else {
            out.push(s);
        }
    }
    out
}

#[test]
fn annotation_is_saved_from_the_logical_selection() {
    let (_, sel) = selection_over("alpha beta gamma", 200, 6, 10); // "beta"
    assert_eq!(sel.source, Span::new(6, 10));
    assert_eq!(sel.copied, "beta");
    let book = AnnotationBook::new();
    let ann = book.save_selection("note-1", 1, &sel, EndpointPolicy::exclude_all());
    assert_eq!(ann.id, "note-1");
    assert_eq!(ann.revision, 1);
    assert_eq!(ann.source, Span::new(6, 10));
    assert_eq!(ann.content, "beta");
    assert_eq!(ann.policy, EndpointPolicy::exclude_all());
    let stored = book.resolution("note-1").unwrap();
    assert!(stored.is_active());
    assert_eq!(stored.applied_revision, 1);
    assert_eq!(stored.source, Some(Span::new(6, 10)));
}

#[test]
fn edits_before_the_selection_shift_it_but_keep_the_same_content() {
    let ann =
        Annotation::new("a", 1, Span::new(2, 4), EndpointPolicy::exclude_all()).with_content("cd");

    // Insert before: "abcd" -> "Xabcd", "cd" moves 2..4 -> 3..5.
    let r = resolve_history(&ann, "abcd", &[ce(2, 0, 0, "X")]).unwrap();
    assert_eq!(r.source, Some(Span::new(3, 5)));
    assert_eq!(r.text.as_deref(), Some("cd"));
    assert_eq!(r.steps[0].outcome, StepOutcome::Shifted);

    // Delete before: "abcd" -> "bcd", "cd" -> 1..3.
    let r = resolve_history(&ann, "abcd", &[ce(2, 0, 1, "")]).unwrap();
    assert_eq!(r.source, Some(Span::new(1, 3)));
    assert_eq!(r.text.as_deref(), Some("cd"));

    // Replace before with a different length: "ab" -> "ABX" at 0..2.
    let r = resolve_history(&ann, "abcd", &[ce(2, 0, 2, "ABX")]).unwrap();
    // delta = 3 - 2 = +1; both edges shift +1.
    assert_eq!(r.source, Some(Span::new(3, 5)));
    assert_eq!(r.text.as_deref(), Some("cd"));
}

#[test]
fn endpoint_insertion_inclusion_is_fixed_at_save_time() {
    // "abcd": saved "cd" at 2..4. Two committed endpoint inserts, with the
    // second edit's coordinates expressed in the post-first-edit text.
    let history = vec![ce(2, 2, 2, "X"), ce(3, 5, 5, "Y")];

    let include = Annotation::new("inc", 1, Span::new(2, 4), EndpointPolicy::include_all())
        .with_content("cd");
    let r = resolve_history(&include, "abcd", &history).unwrap();
    assert!(r.is_active());
    assert_eq!(r.source, Some(Span::new(2, 6)));
    assert_eq!(r.text.as_deref(), Some("XcdY"));

    let exclude = Annotation::new("exc", 1, Span::new(2, 4), EndpointPolicy::exclude_all())
        .with_content("cd");
    let r = resolve_history(&exclude, "abcd", &history).unwrap();
    assert!(r.is_active());
    assert_eq!(r.source, Some(Span::new(3, 5)));
    assert_eq!(r.text.as_deref(), Some("cd"));

    // The policy is carried by the stored annotation and never mutated.
    let book = AnnotationBook::new();
    book.save(exclude.clone());
    book.apply_history("exc", &history, Some("abXcdY")).unwrap();
    let again = book.get("exc").unwrap();
    assert_eq!(again.policy, EndpointPolicy::exclude_all());
    assert_eq!(book.resolution("exc").unwrap().text.as_deref(), Some("cd"));
}

#[test]
fn deleting_the_whole_selection_marks_invalid_and_never_rebinds() {
    // The annotated "cd" is the first of two identical occurrences.
    let ann = Annotation::new("dup", 1, Span::new(0, 2), EndpointPolicy::exclude_all())
        .with_content("cd");
    let r = resolve_history(&ann, "cd cd", &[ce(2, 0, 2, "")]).unwrap();
    assert!(r.is_invalid());
    assert_eq!(r.status, AnnotationStatus::Invalid);
    assert_eq!(r.source, None);
    assert_eq!(r.span(), None);
    assert_eq!(r.text, None);
    assert_eq!(r.reason, Some(InvalidReason::WholeSelectionDeleted));
    assert_eq!(r.invalidated_at(), Some(2));
    // The same text still exists at bytes 3..5 in " cd"; a text-search rebind
    // would have produced Span(1, 3) in the new " cd". The resolver does not.
    assert_eq!(&" cd"[1..3], "cd");

    // Replacing the whole range with other text is invalid too, even under the
    // include policy.
    let inc = Annotation::new("rep", 1, Span::new(2, 4), EndpointPolicy::include_all())
        .with_content("cd");
    let r = rebase(&inc, &[ce(2, 2, 4, "ZZ")]);
    assert!(r.is_invalid());

    // A registry keeps the annotation terminal across later committed edits.
    let book = AnnotationBook::new();
    book.save(ann);
    book.apply_committed("dup", &ce(2, 0, 2, ""), Some(" cd"))
        .unwrap();
    let late = book
        .apply_committed("dup", &ce(3, 3, 3, "!"), Some(" cd!"))
        .unwrap();
    assert!(late.is_invalid());
    assert_eq!(late.applied_revision, 3);
    assert_eq!(late.steps.len(), 2);
    assert!(book.resolution("dup").unwrap().is_invalid());
}

#[test]
fn changing_line_width_does_not_change_the_logical_interval() {
    let text = "alpha beta gamma delta";
    let ann = Annotation::new("w", 1, Span::new(6, 10), EndpointPolicy::exclude_all())
        .with_content("beta");
    // One edit before the selection shifts it by +1.
    let history = [ce(2, 0, 0, "Z")];
    let r = resolve_history(&ann, text, &history).unwrap();
    let final_text = "Zalpha beta gamma delta";
    assert_eq!(r.source, Some(Span::new(7, 11)));
    assert_eq!(r.text.as_deref(), Some("beta"));

    // Re-layout the same final paragraph at very different widths. The logical
    // interval is a pure function of the edit history and must be identical.
    let narrow = styleglyph::shape_paragraph(final_text, &opts(26), &fonts()).unwrap();
    let wide = styleglyph::shape_paragraph(final_text, &opts(220), &fonts()).unwrap();
    assert!(narrow.layout.lines.len() > wide.layout.lines.len());
    let source = r.source.clone().unwrap();
    for p in [&narrow, &wide] {
        assert_eq!(&p.analysis.text[source.start..source.end], "beta");
        let highlights = r.highlights(&p.layout);
        assert!(!highlights.is_empty());
        // Highlight fragments project the stable logical range into geometry;
        // their source spans must tile exactly the resolved logical interval.
        let covered = merge_spans(
            &highlights
                .iter()
                .map(|h| h.source.clone())
                .collect::<Vec<_>>(),
        );
        assert_eq!(
            covered,
            vec![Span::new(7, 11)],
            "width {} coverage {covered:?}",
            p.layout.width
        );
    }
}

#[test]
fn crossing_multiple_committed_edits_reports_the_applied_revision() {
    let fonts = fonts();
    let o = opts(200);
    let cache = styleglyph::cache::ParagraphCache::new();
    let snap1 = cache
        .insert_cold("p", "alpha beta gamma", &o, &fonts)
        .unwrap();
    let sel = styleglyph::selection::make_selection(
        &snap1.analysis,
        &snap1.layout,
        hit(6),
        Hit {
            byte_offset: 10,
            affinity: Affinity::Trailing,
            line: 0,
            cluster_index: 0,
            distance: 0,
        },
    )
    .unwrap();
    assert_eq!(sel.copied, "beta");

    let book = AnnotationBook::new();
    book.save_selection("ann", 1, &sel, EndpointPolicy::exclude_all());

    // rev2: insert X at the very beginning.
    let edit1 = Edit {
        replace: Span::new(0, 0),
        insert: "X".into(),
    };
    let (s2, receipt2, r2) = book
        .edit_and_reanchor("ann", "p", 1, &edit1, &o, &fonts, &cache)
        .unwrap();
    assert_eq!(receipt2.old_revision, 1);
    assert_eq!(receipt2.new_revision, 2);
    assert_eq!(s2.revision, 2);
    assert_eq!(r2.applied_revision, 2);
    assert_eq!(r2.source, Some(Span::new(7, 11)));
    assert_eq!(r2.text.as_deref(), Some("beta"));

    // rev3: append "!" at end (offset 17 in "Xalpha beta gamma").
    let edit2 = Edit {
        replace: Span::new(17, 17),
        insert: "!".into(),
    };
    let (_, _, r3) = book
        .edit_and_reanchor("ann", "p", 2, &edit2, &o, &fonts, &cache)
        .unwrap();
    assert_eq!(r3.applied_revision, 3);
    assert_eq!(r3.source, Some(Span::new(7, 11)));

    // rev4: insert Z at the beta start endpoint (offset 7) under exclude.
    let edit3 = Edit {
        replace: Span::new(7, 7),
        insert: "Z".into(),
    };
    let (s4, _, r4) = book
        .edit_and_reanchor("ann", "p", 3, &edit3, &o, &fonts, &cache)
        .unwrap();
    assert_eq!(s4.text, "Xalpha Zbeta gamma!");
    assert_eq!(
        r4.applied_revision, 4,
        "actual applied revision must be named"
    );
    assert_eq!(r4.revision, 4);
    assert_eq!(r4.crossed_revisions(), vec![2, 3, 4]);
    assert_eq!(r4.source, Some(Span::new(8, 12)));
    assert_eq!(r4.text.as_deref(), Some("beta"));
    assert_eq!(r4.steps.len(), 3);

    // A stale-revision edit is fenced by the cache and never reaches the book.
    let stale = Edit {
        replace: Span::new(0, 0),
        insert: "Y".into(),
    };
    assert!(cache.edit("p", 2, &stale, &o, &fonts).is_err());
    let current = book.resolution("ann").unwrap();
    assert_eq!(current.applied_revision, 4);
    assert_eq!(current.crossed_revisions(), vec![2, 3, 4]);
}

#[test]
fn multibyte_and_bidi_text_keep_byte_authority() {
    // Arabic + CJK: byte offsets are not character counts.
    let text = "ab中文אב";
    // a=0 b=1 中=2..5 文=5..8 א=8..10 ב=10..12.
    let ann = Annotation::new("mb", 1, Span::new(2, 8), EndpointPolicy::exclude_all())
        .with_content("中文");
    let r = resolve_history(&ann, text, &[ce(2, 0, 2, "XY")]).unwrap(); // replace "ab" (2 bytes) with "XY"
    assert_eq!(r.source, Some(Span::new(2, 8))); // delta 0
    assert_eq!(r.text.as_deref(), Some("中文"));

    let insert_cjk = Annotation::new("mb2", 1, Span::new(2, 8), EndpointPolicy::include_all())
        .with_content("中文");
    let r = resolve_history(&insert_cjk, text, &[ce(2, 2, 2, "日")]).unwrap();
    assert_eq!(r.source, Some(Span::new(2, 11)));
    assert_eq!(r.text.as_deref(), Some("日中文"));
}

#[test]
fn alias_modules_and_root_reexports_expose_the_same_contract() {
    // The plural module alias and crate-root re-exports must resolve.
    let a1 = styleglyph::annotations::Annotation::new(
        "x",
        1,
        Span::new(0, 1),
        styleglyph::annotations::EndpointPolicy::exclude_all(),
    );
    let a2: Annotation = Annotation::new("x", 1, Span::new(0, 1), EndpointPolicy::exclude_all());
    assert_eq!(a1, a2);
    let r1 = styleglyph::annotations::rebase(&a1, &[]);
    let r2 = rebase(&a2, &[]);
    assert_eq!(r1, r2);
    assert_eq!(r1.status, AnnotationStatus::Active);
    // Policy aliases agree.
    let p: BoundaryPolicy = EndpointInclusion::Include;
    assert!(p.includes_inserted());
}

#[test]
fn invalid_history_edit_is_reported_through_text_backed_resolution() {
    let ann = Annotation::new("bad", 1, Span::new(0, 2), EndpointPolicy::exclude_all());
    // Edit span is not a UTF-8 boundary in "éx" (byte 1 is inside é).
    let err = resolve_history(&ann, "éx", &[ce(2, 1, 2, "z")]);
    assert!(matches!(err, Err(EngineError::InvalidUtf8Boundary(1))));
}
