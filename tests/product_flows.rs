use styleglyph::*;

fn options(width:i32)->ParagraphOptions{ParagraphOptions{width,line_height:16,..Default::default()}}

#[test]
fn mixed_script_shaping_and_layout_are_observable(){
    let fonts=styleglyph::fallback::fixture_fonts();
    let p=styleglyph::shape_paragraph("office العربية 中文",&options(72),&fonts).unwrap();
    assert!(p.runs.iter().any(|r|r.script==Script::Latin));
    assert!(p.runs.iter().any(|r|r.script==Script::Arabic));
    assert!(p.runs.iter().any(|r|r.script==Script::Han));
    assert!(p.layout.lines.len()>1);
    assert!(p.runs.iter().flat_map(|r|&r.clusters).any(|c|c.carets.iter().any(|s|s.kind==CaretKind::Internal)));
}

#[test]
fn fallback_keeps_base_and_mark_in_one_missing_cluster(){
    let fonts=styleglyph::fallback::fixture_fonts();
    let p=styleglyph::shape_paragraph("中\u{301}",&options(100),&fonts).unwrap();
    let clusters:Vec<_>=p.runs.iter().flat_map(|r|&r.clusters).collect();
    assert_eq!(clusters.len(),1);
    assert_eq!(clusters[0].source,Span::new(0,"中\u{301}".len()));
    assert_eq!(clusters[0].glyphs.len(),1);
    assert!(clusters[0].glyphs[0].missing);
    assert!(clusters[0].decision.uncovered.contains(&'\u{301}'));
}

#[test]
fn selection_crosses_visual_runs_but_copies_logical_bytes(){
    let fonts=styleglyph::fallback::fixture_fonts();
    let p=styleglyph::shape_paragraph("left אבג right",&options(48),&fonts).unwrap();
    let anchor=Hit{byte_offset:0,affinity:Affinity::Leading,line:0,cluster_index:0,distance:0};
    let focus=Hit{byte_offset:p.analysis.text.len(),affinity:Affinity::Trailing,line:p.layout.lines.len()-1,cluster_index:0,distance:0};
    let s=styleglyph::selection::make_selection(&p.analysis,&p.layout,anchor,focus).unwrap();
    assert_eq!(s.copied,"left אבג right");
    assert!(s.highlights.len()>=p.layout.lines.len());
}

#[test]
fn edit_is_atomic_and_matches_cold_reference(){
    let fonts=styleglyph::fallback::fixture_fonts(); let o=options(60);
    let c=styleglyph::cache::ParagraphCache::new(); c.insert_cold("p","office אב",&o,&fonts).unwrap();
    let (s,r)=c.edit("p",1,&Edit{replace:Span::new(0,1),insert:"O".into()},&o,&fonts).unwrap();
    assert_eq!(s.revision,2);assert!(r.published);
    let cold=styleglyph::reference::cold(&s.text,&o,&fonts).unwrap();
    let inc=Paragraph{analysis:s.analysis.clone(),runs:s.runs.clone(),layout:s.layout.clone()};
    assert!(styleglyph::reference::compare(&inc,&cold).equal);
}

#[test]
fn invalid_edit_does_not_publish(){
    let fonts=styleglyph::fallback::fixture_fonts();let o=options(60);let c=styleglyph::cache::ParagraphCache::new();c.insert_cold("p","éx",&o,&fonts).unwrap();
    assert!(matches!(c.edit("p",1,&Edit{replace:Span::new(1,2),insert:"z".into()},&o,&fonts),Err(EngineError::InvalidUtf8Boundary(1))));
    assert_eq!(c.get("p").unwrap().revision,1);
}

#[test]
fn failpoint_preserves_published_snapshot(){
    let fonts=styleglyph::fallback::fixture_fonts();let o=options(60);let c=styleglyph::cache::ParagraphCache::new();c.insert_cold("p","abc",&o,&fonts).unwrap();
    c.set_failpoint(styleglyph::cache::PublishFailpoint::AfterBuildBeforePublish);
    assert!(c.edit("p",1,&Edit{replace:Span::new(0,1),insert:"A".into()},&o,&fonts).is_err());
    assert_eq!(c.get("p").unwrap().text,"abc");
}

#[test]
fn all_reference_corpus_hits_round_trip(){
    let fonts=styleglyph::fallback::fixture_fonts();
    for text in styleglyph::reference::corpus(){let p=styleglyph::shape_paragraph(text,&options(72),&fonts).unwrap();styleglyph::reference::validate_round_trips(&p).unwrap();}
}
