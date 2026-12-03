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

#[test]
fn zwj_sequence_is_one_cluster_with_one_face(){
    let fonts=styleglyph::fallback::fixture_fonts();
    // The ZWJ sequence is fully covered by the color face: one atomic cluster,
    // one face, no face mixing at the join control.
    let p=styleglyph::shape_paragraph("\u{1f469}\u{200d}\u{1f4bb}",&options(100),&fonts).unwrap();
    let clusters:Vec<_>=p.runs.iter().flat_map(|r|&r.clusters).collect();
    assert_eq!(clusters.len(),1);
    assert_eq!(clusters[0].source,Span::new(0,"\u{1f469}\u{200d}\u{1f4bb}".len()));
    assert_eq!(clusters[0].face_id,"EmojiColor");
    assert!(!clusters[0].decision.missing);
    // The sequence is indivisible for selection too: no caret inside it.
    assert!(clusters[0].carets.iter().all(|c|c.kind==CaretKind::ClusterEdge));
}

#[test]
fn zwj_sequence_without_full_coverage_is_one_missing_cluster(){
    use std::collections::BTreeMap;
    let mk=|id:&str,lo:char,hi:char|styleglyph::FontFace{id:id.into(),revision:1,coverage:vec![(lo,hi)],advances:BTreeMap::new(),mark_anchors:BTreeMap::new(),default_advance:18,color:true};
    let fonts=styleglyph::FontBook{revision:1,preferred:vec!["WomanOnly".into(),"LaptopOnly".into()],faces:vec![mk("WomanOnly",'\u{1f469}','\u{1f469}'),mk("LaptopOnly",'\u{1f4bb}','\u{1f4bb}')]};
    let p=styleglyph::shape_paragraph("\u{1f469}\u{200d}\u{1f4bb}",&options(100),&fonts).unwrap();
    let clusters:Vec<_>=p.runs.iter().flat_map(|r|&r.clusters).collect();
    assert_eq!(clusters.len(),1,"a sequence that no face covers must stay one cluster");
    assert!(clusters[0].decision.missing);
    assert_eq!(clusters[0].glyphs.len(),1);
    assert!(clusters[0].glyphs[0].missing);
    // The retained face renders one side; the other side is reported missing
    // and the sequence is never silently split across two faces.
    assert_eq!(clusters[0].decision.uncovered,vec!['\u{1f4bb}']);
}

#[test]
fn presentation_preference_selects_the_face(){
    use std::collections::BTreeMap;
    let mut fonts=styleglyph::fallback::fixture_fonts();
    fonts.faces.push(styleglyph::FontFace{id:"TextSymbols".into(),revision:1,coverage:vec![('\u{25a0}','\u{27ff}')],advances:BTreeMap::new(),mark_anchors:BTreeMap::new(),default_advance:12,color:false});
    fonts.preferred=vec!["EmojiColor".into(),"TextSymbols".into()];
    let emoji=styleglyph::shape_paragraph("\u{2764}\u{fe0f}",&options(100),&fonts).unwrap();
    let text=styleglyph::shape_paragraph("\u{2764}\u{fe0e}",&options(100),&fonts).unwrap();
    let ec:Vec<_>=emoji.runs.iter().flat_map(|r|&r.clusters).collect();
    let tc:Vec<_>=text.runs.iter().flat_map(|r|&r.clusters).collect();
    assert_eq!(ec[0].face_id,"EmojiColor");
    assert_eq!(tc[0].face_id,"TextSymbols");
    // Disabling emoji presentation must also flip the choice back to text.
    let mut disabled=options(100);disabled.features.emoji_presentation=false;
    let off=styleglyph::shape_paragraph("\u{2764}\u{fe0f}",&disabled,&fonts).unwrap();
    let oc:Vec<_>=off.runs.iter().flat_map(|r|&r.clusters).collect();
    assert_eq!(oc[0].face_id,"TextSymbols");
}

#[test]
fn font_coverage_change_invalidates_cached_choices(){
    use std::collections::BTreeMap;
    let c=styleglyph::cache::ParagraphCache::new();
    let o=options(100);
    let mut fonts=styleglyph::fallback::fixture_fonts();
    // Cover the ZWJ sequence with no color face first.
    fonts.faces.push(styleglyph::FontFace{id:"BlackBits".into(),revision:1,coverage:vec![('\u{1f469}','\u{1f469}'),('\u{1f4bb}','\u{1f4bb}')],advances:BTreeMap::new(),mark_anchors:BTreeMap::new(),default_advance:12,color:false});
    fonts.preferred=vec!["BlackBits".into(),"EmojiColor".into()];
    let before=c.insert_cold("p","\u{1f469}\u{fe0f}\u{200d}\u{1f4bb}",&o,&fonts).unwrap();
    assert_eq!(before.runs[0].clusters[0].face_id,"EmojiColor");
    let key_before=before.key.clone();
    // Grow the text face's coverage without touching any revision counter.
    let mut grown=styleglyph::fallback::fixture_fonts();
    grown.faces.push(styleglyph::FontFace{id:"BlackBits".into(),revision:1,coverage:vec![('\u{1f469}','\u{1f469}'),('\u{1f4bb}','\u{1f4bb}'),('\u{2764}','\u{2764}')],advances:BTreeMap::new(),mark_anchors:BTreeMap::new(),default_advance:12,color:false});
    grown.preferred=vec!["BlackBits".into(),"EmojiColor".into()];
    assert_ne!(styleglyph::cache::contract_key("x",&o,&fonts),styleglyph::cache::contract_key("x",&o,&grown),"coverage changes must change the contract key");
    assert_ne!(key_before,styleglyph::cache::contract_key(&before.text,&o,&grown));
    // Editing against the changed font book must be refused instead of
    // silently reusing the old face choice.
}

#[test]
fn stale_font_coverage_rejects_edit(){
    let c=styleglyph::cache::ParagraphCache::new();
    let o=options(100);
    let fonts=styleglyph::fallback::fixture_fonts();
    let snap=c.insert_cold("p","office",&o,&fonts).unwrap();
    let mut changed=fonts.clone();
    changed.faces[0].coverage.push(('a','a'));
    let err=c.edit("p",snap.revision,&Edit{replace:Span::new(0,1),insert:"O".into()},&o,&changed);
    assert!(matches!(err,Err(EngineError::CacheConflict(_))));
    // The published snapshot is untouched.
    assert_eq!(c.get("p").unwrap().revision,1);
}
