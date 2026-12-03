use std::env;
use std::fs;
use std::process::ExitCode;

use styleglyph::*;

fn usage() {
    eprintln!("styleglyph shape <text> [width]\nstyleglyph rshape <text> <width> <rules-file>\nstyleglyph hit <text> <width> <x> <y>\nstyleglyph select <text> <width> <x1> <y1> <x2> <y2>\nstyleglyph edit <text> <start> <end> <insert> [width]\nstyleglyph demo <sample-file>");
}

fn n(s: Option<String>, name: &str) -> Result<i32, EngineError> { s.ok_or_else(|| EngineError::Parse(format!("missing {name}")))?.parse().map_err(|_| EngineError::Parse(format!("invalid {name}"))) }
fn u(s: Option<String>, name: &str) -> Result<usize, EngineError> { Ok(n(s,name)? as usize) }

fn dump(p: &Paragraph) {
    println!("text_bytes={} atoms={} runs={} lines={}", p.analysis.text.len(), p.analysis.atoms.len(), p.runs.len(), p.layout.lines.len());
    for run in &p.runs {
        println!("run {}..{} script={:?} dir={:?} level={}", run.source.start, run.source.end, run.script, run.direction, run.level);
        for c in &run.clusters {
            let glyphs:Vec<_>=c.glyphs.iter().map(|g|format!("{}{}",g.id,if g.missing{"!"}else{""})).collect();
            println!("  cluster {}..{} face={} advance={} glyphs=[{}] carets={} reason={}",c.source.start,c.source.end,c.face_id,c.advance,glyphs.join(","),c.carets.len(),c.decision.reason);
            if let Some(rule_id) = &c.source_map.rule_id {
                let entries: Vec<String> = c.source_map.entries.iter().map(|e| format!("{}..{}->g[{}]@{}..{}", e.source.start, e.source.end, e.glyphs.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(","), e.x_start, e.x_end)).collect();
                println!("    map rule={rule_id} entries=[{}]", entries.join(" "));
                let caret_geom: Vec<String> = c.carets.iter().map(|k| format!("{}@{}", k.byte_offset, k.x)).collect();
                println!("    carets_geom=[{}]", caret_geom.join(" "));
            }
        }
    }
    for line in &p.layout.lines {
        let spans:Vec<_>=line.clusters.iter().map(|c|format!("{}..{}@{}+{}",c.source.start,c.source.end,c.x,c.width)).collect();
        println!("line {} y={} width={} [{}]",line.index,line.y,line.width,spans.join(" "));
    }
}

fn shape(text:String,width:i32)->Result<Paragraph,EngineError>{let o=ParagraphOptions{width,..Default::default()};styleglyph::shape_paragraph(&text,&o,&styleglyph::fallback::fixture_fonts())}

fn shape_with_rules(text:String,width:i32,rules:Vec<ReplacementRule>)->Result<Paragraph,EngineError>{let o=ParagraphOptions{width,rules,..Default::default()};styleglyph::shape_paragraph(&text,&o,&styleglyph::fallback::fixture_fonts())}

fn run() -> Result<(), EngineError> {
    let mut a=env::args().skip(1); let cmd=a.next().ok_or_else(||EngineError::Parse("missing command".into()))?;
    match cmd.as_str() {
        "shape"=>{let text=a.next().ok_or_else(||EngineError::Parse("missing text".into()))?;let width=a.next().map(|v|v.parse().unwrap_or(80)).unwrap_or(80);dump(&shape(text,width)?);}
        "rshape"=>{let text=a.next().ok_or_else(||EngineError::Parse("missing text".into()))?;let width=n(a.next(),"width")?;let path=a.next().ok_or_else(||EngineError::Parse("missing rules file".into()))?;let rules_text=fs::read_to_string(path).map_err(|e|EngineError::Parse(e.to_string()))?;let rules=styleglyph::parse_rules_text(&rules_text)?;dump(&shape_with_rules(text,width,rules)?);}
        "hit"=>{let text=a.next().ok_or_else(||EngineError::Parse("missing text".into()))?;let width=n(a.next(),"width")?;let x=n(a.next(),"x")?;let y=n(a.next(),"y")?;let p=shape(text,width)?;let h=styleglyph::selection::hit_test(&p.layout,Point{x,y})?;println!("offset={} affinity={:?} line={} cluster={} distance={}",h.byte_offset,h.affinity,h.line,h.cluster_index,h.distance);}
        "select"=>{let text=a.next().ok_or_else(||EngineError::Parse("missing text".into()))?;let width=n(a.next(),"width")?;let p=shape(text,width)?;let h1=styleglyph::selection::hit_test(&p.layout,Point{x:n(a.next(),"x1")?,y:n(a.next(),"y1")?})?;let h2=styleglyph::selection::hit_test(&p.layout,Point{x:n(a.next(),"x2")?,y:n(a.next(),"y2")?})?;let s=styleglyph::selection::make_selection(&p.analysis,&p.layout,h1,h2)?;println!("source={}..{} copied={:?}",s.source.start,s.source.end,s.copied);for h in s.highlights{println!("highlight line={} x={} width={} source={}..{}",h.line,h.x,h.width,h.source.start,h.source.end);}}
        "edit"=>{let text=a.next().ok_or_else(||EngineError::Parse("missing text".into()))?;let start=u(a.next(),"start")?;let end=u(a.next(),"end")?;let insert=a.next().ok_or_else(||EngineError::Parse("missing insert".into()))?;let width=a.next().map(|v|v.parse().unwrap_or(80)).unwrap_or(80);let fonts=styleglyph::fallback::fixture_fonts();let options=ParagraphOptions{width,..Default::default()};let cache=styleglyph::cache::ParagraphCache::new();cache.insert_cold("demo",&text,&options,&fonts)?;let (snap,receipt)=cache.edit("demo",1,&Edit{replace:Span::new(start,end),insert},&options,&fonts)?;println!("revision={} text={:?} invalidated={:?} reused_runs={}",snap.revision,snap.text,receipt.invalidated,receipt.reused_runs);}
        "demo"=>{let path=a.next().ok_or_else(||EngineError::Parse("missing sample file".into()))?;let text=fs::read_to_string(path).map_err(|e|EngineError::Parse(e.to_string()))?;dump(&shape(text.trim_end().into(),72)?);}
        _=>return Err(EngineError::Parse(format!("unknown command {cmd}")))
    } Ok(())
}

fn main()->ExitCode{match run(){Ok(())=>ExitCode::SUCCESS,Err(e)=>{usage();eprintln!("error: {e}");ExitCode::from(2)}}}
