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
        let snap = Arc::new(Snapshot { revision: 1, text: text.into(), key: contract_key(text, options, fonts), shape_key: shape_env_key(options, fonts), analysis: paragraph.analysis, runs: paragraph.runs, layout: paragraph.layout });
        self.inner.write().expect("cache write lock").insert(id.into(), snap.clone());
        Ok(snap)
    }

    pub fn edit(&self, id: &str, expected_revision: u64, edit: &Edit, options: &ParagraphOptions, fonts: &FontBook) -> Result<(Arc<Snapshot>, CacheReceipt), EngineError> {
        let old = self.get(id).ok_or_else(|| EngineError::CacheConflict(format!("unknown paragraph {id}")))?;
        if old.revision != expected_revision { return Err(EngineError::CacheConflict(format!("revision {} is stale; current is {}", expected_revision, old.revision))); }
        crate::text::validate_span(&old.text, edit.replace.clone())?;
        if *self.failpoint.read().expect("cache failpoint lock") == PublishFailpoint::BeforeBuild { return Err(EngineError::CacheConflict("injected failure before build".into())); }
        let new_text = crate::text::edit_text(&old.text, edit)?;
        let shape_key = shape_env_key(options, fonts);
        // Local reshaping is only valid against a snapshot shaped with the
        // same features and font chain; anything else is rebuilt cold.
        let (analysis, runs, layout, invalidated, reused_runs, reused_clusters) = if old.shape_key == shape_key {
            match crate::incremental::reshape_edit(&old, &new_text, options, fonts)? {
                Some(outcome) => (outcome.analysis, outcome.runs, outcome.layout, vec![outcome.changed_old, outcome.changed_new], outcome.reused_runs, outcome.reused_clusters),
                None => rebuild_cold(&old, &new_text, options, fonts)?,
            }
        } else { rebuild_cold(&old, &new_text, options, fonts)? };
        let next = Arc::new(Snapshot { revision: old.revision + 1, text: new_text.clone(), key: contract_key(&new_text, options, fonts), shape_key, analysis, runs, layout });
        if *self.failpoint.read().expect("cache failpoint lock") == PublishFailpoint::AfterBuildBeforePublish { return Err(EngineError::CacheConflict("injected failure after build before publication".into())); }
        let mut guard = self.inner.write().expect("cache write lock");
        let current = guard.get(id).ok_or_else(|| EngineError::CacheConflict("paragraph disappeared".into()))?;
        if current.revision != expected_revision { return Err(EngineError::CacheConflict("concurrent edit won publication".into())); }
        guard.insert(id.into(), next.clone());
        Ok((next.clone(), CacheReceipt { old_revision: old.revision, new_revision: next.revision, invalidated, reused_runs, reused_clusters, published: true }))
    }
}

impl Default for ParagraphCache { fn default() -> Self { Self::new() } }

fn rebuild_cold(old: &Snapshot, new_text: &str, options: &ParagraphOptions, fonts: &FontBook) -> Result<(Analysis, Vec<ShapedRun>, LayoutResult, Vec<Span>, usize, usize), EngineError> {
    let paragraph = crate::shape_paragraph(new_text, options, fonts)?;
    let invalidated = vec![Span::new(0, old.text.len()), Span::new(0, new_text.len())];
    Ok((paragraph.analysis, paragraph.runs, paragraph.layout, invalidated, 0, 0))
}

pub fn contract_key(text: &str, options: &ParagraphOptions, fonts: &FontBook) -> String {
    let mut h = 1469598103934665603u64;
    for b in text.bytes().chain(options.width.to_le_bytes()).chain(options.line_height.to_le_bytes()).chain(options.features.revision.to_le_bytes()).chain(fonts.revision.to_le_bytes()) { h = (h ^ b as u64).wrapping_mul(1099511628211); }
    format!("sg1-{h:016x}-{:?}-{}", options.direction, fonts.faces.iter().map(|f| f.revision).sum::<u64>())
}

/// Identity of everything shaping depends on besides the text itself: base
/// direction, the full feature set and the ordered font chain (book revision,
/// preference order and every face's coverage, metrics and revision). Two
/// snapshots with equal shape keys shape the same atoms into the same
/// clusters, so clusters may be reused between them. Paragraph geometry
/// (width, line height) is deliberately excluded: it only affects layout,
/// which is always recomputed after an edit.
pub fn shape_env_key(options: &ParagraphOptions, fonts: &FontBook) -> String {
    let mut h = 1469598103934665603u64;
    let mut mix = |bytes: &[u8]| for &b in bytes { h = (h ^ b as u64).wrapping_mul(1099511628211); };
    mix(format!("{:?}", options.direction).as_bytes());
    let f = &options.features;
    mix(&[f.ligatures as u8, f.contextual_forms as u8, f.mark_positioning as u8, f.emoji_presentation as u8]);
    mix(&f.revision.to_le_bytes());
    mix(&fonts.revision.to_le_bytes());
    for id in &fonts.preferred { mix(id.as_bytes()); }
    for face in &fonts.faces {
        mix(face.id.as_bytes());
        mix(&face.revision.to_le_bytes());
        mix(&face.default_advance.to_le_bytes());
        mix(&[face.color as u8]);
        for (a, b) in &face.coverage { mix(&(*a as u32).to_le_bytes()); mix(&(*b as u32).to_le_bytes()); }
        for (c, a) in &face.advances { mix(&(*c as u32).to_le_bytes()); mix(&a.to_le_bytes()); }
        for (c, (x, y)) in &face.mark_anchors { mix(&(*c as u32).to_le_bytes()); mix(&x.to_le_bytes()); mix(&y.to_le_bytes()); }
    }
    format!("sgenv1-{h:016x}")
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
    #[test] fn shape_key_ignores_geometry_but_not_features_or_fonts() {
        let f=crate::fallback::fixture_fonts(); let o=ParagraphOptions::default();
        assert_eq!(shape_env_key(&o,&f), shape_env_key(&ParagraphOptions{width:10,line_height:3,..o.clone()},&f));
        assert_ne!(shape_env_key(&o,&f), shape_env_key(&ParagraphOptions{features:FeatureSet{ligatures:false,..o.features.clone()},..o.clone()},&f));
        assert_ne!(shape_env_key(&o,&f), shape_env_key(&o,&FontBook{revision:2,..f.clone()}));
        assert_ne!(shape_env_key(&o,&f), shape_env_key(&ParagraphOptions{direction:Direction::Rtl,..o.clone()},&f));
    }
}
