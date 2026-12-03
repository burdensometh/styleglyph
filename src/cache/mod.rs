//! Immutable paragraph snapshots and revision-fenced incremental edits.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use crate::model::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishFailpoint { None, BeforeBuild, AfterBuildBeforePublish }

#[derive(Debug)]
pub struct ParagraphCache { inner: RwLock<BTreeMap<String, Arc<Snapshot>>>, failpoint: RwLock<PublishFailpoint> }

impl ParagraphCache {
    pub fn new() -> Self { Self { inner: RwLock::new(BTreeMap::new()), failpoint: RwLock::new(PublishFailpoint::None) } }
    pub fn set_failpoint(&self, point: PublishFailpoint) { *self.failpoint.write().expect("cache failpoint lock") = point; }
    pub fn get(&self, id: &str) -> Option<Arc<Snapshot>> { self.inner.read().expect("cache read lock").get(id).cloned() }
    pub fn ids(&self) -> Vec<String> { self.inner.read().expect("cache read lock").keys().cloned().collect() }

    pub fn insert_cold(&self, id: &str, text: &str, options: &ParagraphOptions, fonts: &FontBook) -> Result<Arc<Snapshot>, EngineError> {
        let paragraph = crate::shape_paragraph(text, options, fonts)?;
        let snap = Arc::new(Snapshot { revision: 1, text: text.into(), key: contract_key(text, options, fonts), analysis: paragraph.analysis, runs: paragraph.runs, layout: paragraph.layout });
        self.inner.write().expect("cache write lock").insert(id.into(), snap.clone());
        Ok(snap)
    }

    pub fn edit(&self, id: &str, expected_revision: u64, edit: &Edit, options: &ParagraphOptions, fonts: &FontBook) -> Result<(Arc<Snapshot>, CacheReceipt), EngineError> {
        let old = self.get(id).ok_or_else(|| EngineError::CacheConflict(format!("unknown paragraph {id}")))?;
        if old.revision != expected_revision { return Err(EngineError::CacheConflict(format!("revision {} is stale; current is {}", expected_revision, old.revision))); }
        // The snapshot's identity must still match the inputs. If font
        // coverage, features or paragraph geometry changed, the stored face
        // choices are not valid to reuse even before any text is edited.
        if contract_key(&old.text, options, fonts) != old.key {
            return Err(EngineError::CacheConflict("cached snapshot was shaped with different options, features or font coverage".into()));
        }
        crate::text::validate_span(&old.text, edit.replace.clone())?;
        if *self.failpoint.read().expect("cache failpoint lock") == PublishFailpoint::BeforeBuild { return Err(EngineError::CacheConflict("injected failure before build".into())); }
        let changed_old = crate::text::surrounding_context(&old.analysis, edit.replace.clone());
        let new_text = crate::text::edit_text(&old.text, edit)?;
        let paragraph = crate::shape_paragraph(&new_text, options, fonts)?;
        let delta = edit.insert.len() as isize - edit.replace.len() as isize;
        let changed_new_end = (changed_old.end as isize + delta).max(changed_old.start as isize) as usize;
        let changed_new = Span::new(changed_old.start.min(new_text.len()), changed_new_end.min(new_text.len()));
        let reused = reusable_run_count(&old.runs, &paragraph.runs, changed_old.clone(), changed_new.clone());
        let next = Arc::new(Snapshot { revision: old.revision + 1, text: new_text.clone(), key: contract_key(&new_text, options, fonts), analysis: paragraph.analysis, runs: paragraph.runs, layout: paragraph.layout });
        if *self.failpoint.read().expect("cache failpoint lock") == PublishFailpoint::AfterBuildBeforePublish { return Err(EngineError::CacheConflict("injected failure after build before publication".into())); }
        let mut guard = self.inner.write().expect("cache write lock");
        let current = guard.get(id).ok_or_else(|| EngineError::CacheConflict("paragraph disappeared".into()))?;
        if current.revision != expected_revision { return Err(EngineError::CacheConflict("concurrent edit won publication".into())); }
        guard.insert(id.into(), next.clone());
        Ok((next.clone(), CacheReceipt { old_revision: old.revision, new_revision: next.revision, invalidated: vec![changed_old, changed_new], reused_runs: reused, published: true }))
    }
}

impl Default for ParagraphCache { fn default() -> Self { Self::new() } }

fn same_run(a: &ShapedRun, b: &ShapedRun) -> bool {
    a.script == b.script && a.direction == b.direction && a.feature_revision == b.feature_revision && a.clusters.len() == b.clusters.len() && a.clusters.iter().zip(&b.clusters).all(|(x,y)| x.glyphs == y.glyphs && x.advance == y.advance && x.face_id == y.face_id)
}

fn reusable_run_count(old: &[ShapedRun], new: &[ShapedRun], old_changed: Span, new_changed: Span) -> usize {
    let prefix = old.iter().zip(new).take_while(|(a,b)| a.source.end <= old_changed.start && b.source.end <= new_changed.start && same_run(a,b)).count();
    let suffix = old.iter().rev().zip(new.iter().rev()).take_while(|(a,b)| a.source.start >= old_changed.end && b.source.start >= new_changed.end && same_run(a,b)).count();
    prefix + suffix
}

/// Identity of everything a shaping/layout result depends on. Font coverage
/// participates directly, so adding or removing a range on any face — even
/// without bumping a counter — invalidates old choices instead of letting a
/// previous face selection be reused.
pub fn contract_key(text: &str, options: &ParagraphOptions, fonts: &FontBook) -> String {
    let mut h = 1469598103934665603u64;
    let mut push = |bytes: &[u8]| { for b in bytes.iter().copied() { h = (h ^ b as u64).wrapping_mul(1099511628211); } };
    push(text.as_bytes());
    push(&options.width.to_le_bytes());
    push(&options.line_height.to_le_bytes());
    push(&options.features.revision.to_le_bytes());
    push(&[options.features.ligatures as u8, options.features.contextual_forms as u8, options.features.mark_positioning as u8, options.features.emoji_presentation as u8]);
    push(&fonts.revision.to_le_bytes());
    for id in &fonts.preferred { push(id.as_bytes()); push(&[0]); }
    for face in &fonts.faces {
        push(face.id.as_bytes()); push(&[0]);
        push(&face.revision.to_le_bytes());
        push(&[face.color as u8]);
        for (a, b) in &face.coverage { push(&(*a as u32).to_le_bytes()); push(&(*b as u32).to_le_bytes()); }
        for (c, a) in &face.advances { push(&(*c as u32).to_le_bytes()); push(&a.to_le_bytes()); }
        push(&face.default_advance.to_le_bytes());
    }
    format!("sg2-{h:016x}-{:?}", options.direction)
}

pub fn diff_snapshots(a: &Snapshot, b: &Snapshot) -> Vec<String> {
    let mut out = Vec::new();
    if a.text != b.text { out.push("text".into()); }
    if a.runs != b.runs { out.push("runs".into()); }
    if a.layout != b.layout { out.push("layout".into()); }
    if a.key != b.key { out.push("contract-key".into()); }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn failed_publication_keeps_old_snapshot() { let c=ParagraphCache::new(); let f=crate::fallback::fixture_fonts(); let o=ParagraphOptions::default(); c.insert_cold("p","office",&o,&f).unwrap(); c.set_failpoint(PublishFailpoint::AfterBuildBeforePublish); assert!(c.edit("p",1,&Edit{replace:Span::new(0,1),insert:"O".into()},&o,&f).is_err()); assert_eq!(c.get("p").unwrap().text,"office"); }
    #[test] fn stale_revision_is_fenced() { let c=ParagraphCache::new(); let f=crate::fallback::fixture_fonts(); let o=ParagraphOptions::default(); c.insert_cold("p","abc",&o,&f).unwrap(); c.edit("p",1,&Edit{replace:Span::new(0,1),insert:"A".into()},&o,&f).unwrap(); assert!(c.edit("p",1,&Edit{replace:Span::new(1,2),insert:"B".into()},&o,&f).is_err()); }
}
