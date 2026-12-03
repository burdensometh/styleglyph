use std::env;
use std::fs;
use std::process::ExitCode;

use styleglyph::*;

fn usage() {
    eprintln!("styleglyph shape <text> [width]\nstyleglyph hit <text> <width> <x> <y>\nstyleglyph select <text> <width> <x1> <y1> <x2> <y2>\nstyleglyph edit <text> <start> <end> <insert> [width]\nstyleglyph annotate <text> <start> <end> <policy> [rev:start:end:insert ...]\nstyleglyph demo <sample-file>");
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
        }
    }
    for line in &p.layout.lines {
        let spans:Vec<_>=line.clusters.iter().map(|c|format!("{}..{}@{}+{}",c.source.start,c.source.end,c.x,c.width)).collect();
        println!("line {} y={} width={} [{}]",line.index,line.y,line.width,spans.join(" "));
    }
}

fn shape(text:String,width:i32)->Result<Paragraph,EngineError>{let o=ParagraphOptions{width,..Default::default()};styleglyph::shape_paragraph(&text,&o,&styleglyph::fallback::fixture_fonts())}

/// `styleglyph annotate <text> <start> <end> <policy> [rev:start:end:insert ...]`
///
/// Saves an annotation over the given logical byte span (revision 1) and maps
/// it through the supplied committed edits. Each edit spec is
/// `revision:start:end:insert`; the insert may itself contain colons. With no
/// specs the command prints the saved annotation unchanged.
fn annotate(mut args: impl Iterator<Item = String>) -> Result<(), EngineError> {
    let text = args.next().ok_or_else(|| EngineError::Parse("missing text".into()))?;
    let start = u(args.next(), "start")?;
    let end = u(args.next(), "end")?;
    let policy_code = args.next().ok_or_else(|| EngineError::Parse("missing policy (include|exclude)".into()))?;
    let policy = styleglyph::annotation::EndpointPolicy::parse(&policy_code)?;
    styleglyph::text::validate_span(&text, Span::new(start, end))?;
    let saved_text = text[start..end].to_owned();
    let annotation = styleglyph::annotation::Annotation::new("cli-annotation", 1, Span::new(start, end), policy)
        .with_content(saved_text.clone());
    println!("annotation id={} saved_revision=1 source={}..{} content={:?} policy=start:{} end:{}",
        annotation.id, start, end, saved_text, policy.start.code(), policy.end.code());
    let mut history = Vec::new();
    for spec in args {
        let parts: Vec<&str> = spec.splitn(4, ':').collect();
        if parts.len() != 4 {
            return Err(EngineError::Parse(format!("bad edit spec {spec:?}; expected rev:start:end:insert")));
        }
        let rev: u64 = parts[0].parse().map_err(|_| EngineError::Parse(format!("invalid revision in {spec:?}")))?;
        let s: usize = parts[1].parse().map_err(|_| EngineError::Parse(format!("invalid start in {spec:?}")))?;
        let e: usize = parts[2].parse().map_err(|_| EngineError::Parse(format!("invalid end in {spec:?}")))?;
        let insert = parts[3].to_owned();
        history.push(styleglyph::annotation::CommittedEdit::new(rev, Edit { replace: Span::new(s, e), insert }));
    }
    let resolution = styleglyph::annotation::rebase(&annotation, &history);
    for step in &resolution.steps {
        match &step.after {
            Some(after) => println!("step revision={} outcome={:?} before={}..{} after={}..{}",
                step.revision, step.outcome, step.before.start, step.before.end, after.start, after.end),
            None => println!("step revision={} outcome={:?} before={}..{} after=<deleted>",
                step.revision, step.outcome, step.before.start, step.before.end),
        }
    }
    match resolution.status {
        styleglyph::annotation::AnnotationStatus::Active => {
            let source = resolution.source.clone().expect("active resolution has source");
            let mut current = text.clone();
            for committed in &history { current = styleglyph::text::edit_text(&current, &committed.edit)?; }
            styleglyph::text::validate_span(&current, source.clone())?;
            let enclosed = current[source.start..source.end].to_owned();
            println!("resolution status=active applied_revision={} revisions=[{}] source={}..{} text={:?}",
                resolution.applied_revision,
                resolution.crossed_revisions().iter().map(|r| r.to_string()).collect::<Vec<_>>().join(","),
                source.start, source.end, enclosed);
        }
        styleglyph::annotation::AnnotationStatus::Invalid => {
            println!("resolution status=invalid applied_revision={} reason={} revisions=[{}]",
                resolution.applied_revision,
                resolution.reason.map(|r| r.code()).unwrap_or("unknown"),
                resolution.crossed_revisions().iter().map(|r| r.to_string()).collect::<Vec<_>>().join(","));
        }
    }
    Ok(())
}

fn run() -> Result<(), EngineError> {
    let mut a=env::args().skip(1); let cmd=a.next().ok_or_else(||EngineError::Parse("missing command".into()))?;
    match cmd.as_str() {
        "shape"=>{let text=a.next().ok_or_else(||EngineError::Parse("missing text".into()))?;let width=a.next().map(|v|v.parse().unwrap_or(80)).unwrap_or(80);dump(&shape(text,width)?);}
        "hit"=>{let text=a.next().ok_or_else(||EngineError::Parse("missing text".into()))?;let width=n(a.next(),"width")?;let x=n(a.next(),"x")?;let y=n(a.next(),"y")?;let p=shape(text,width)?;let h=styleglyph::selection::hit_test(&p.layout,Point{x,y})?;println!("offset={} affinity={:?} line={} cluster={} distance={}",h.byte_offset,h.affinity,h.line,h.cluster_index,h.distance);}
        "select"=>{let text=a.next().ok_or_else(||EngineError::Parse("missing text".into()))?;let width=n(a.next(),"width")?;let p=shape(text,width)?;let h1=styleglyph::selection::hit_test(&p.layout,Point{x:n(a.next(),"x1")?,y:n(a.next(),"y1")?})?;let h2=styleglyph::selection::hit_test(&p.layout,Point{x:n(a.next(),"x2")?,y:n(a.next(),"y2")?})?;let s=styleglyph::selection::make_selection(&p.analysis,&p.layout,h1,h2)?;println!("source={}..{} copied={:?}",s.source.start,s.source.end,s.copied);for h in s.highlights{println!("highlight line={} x={} width={} source={}..{}",h.line,h.x,h.width,h.source.start,h.source.end);}}
        "edit"=>{let text=a.next().ok_or_else(||EngineError::Parse("missing text".into()))?;let start=u(a.next(),"start")?;let end=u(a.next(),"end")?;let insert=a.next().ok_or_else(||EngineError::Parse("missing insert".into()))?;let width=a.next().map(|v|v.parse().unwrap_or(80)).unwrap_or(80);let fonts=styleglyph::fallback::fixture_fonts();let options=ParagraphOptions{width,..Default::default()};let cache=styleglyph::cache::ParagraphCache::new();cache.insert_cold("demo",&text,&options,&fonts)?;let (snap,receipt)=cache.edit("demo",1,&Edit{replace:Span::new(start,end),insert},&options,&fonts)?;println!("revision={} text={:?} invalidated={:?} reused_runs={}",snap.revision,snap.text,receipt.invalidated,receipt.reused_runs);}
        "annotate"=>{ annotate(a)?; }
        "demo"=>{let path=a.next().ok_or_else(||EngineError::Parse("missing sample file".into()))?;let text=fs::read_to_string(path).map_err(|e|EngineError::Parse(e.to_string()))?;dump(&shape(text.trim_end().into(),72)?);}
        _=>return Err(EngineError::Parse(format!("unknown command {cmd}")))
    } Ok(())
}

fn main()->ExitCode{match run(){Ok(())=>ExitCode::SUCCESS,Err(e)=>{usage();eprintln!("error: {e}");ExitCode::from(2)}}}
