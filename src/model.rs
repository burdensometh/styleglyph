use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Direction { Ltr, Rtl, Neutral }

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Script { Latin, Arabic, Hebrew, Cyrillic, Greek, Han, Hiragana, Katakana, Devanagari, Thai, Common, Inherited, Unknown }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Affinity { Leading, Trailing }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaretKind { ClusterEdge, Internal }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span { pub start: usize, pub end: usize }
impl Span {
    pub fn new(start: usize, end: usize) -> Self { Self { start, end } }
    pub fn len(&self) -> usize { self.end.saturating_sub(self.start) }
    pub fn contains(&self, p: usize) -> bool { self.start <= p && p < self.end }
    pub fn intersects(&self, other: Span) -> bool { self.start < other.end && other.start < self.end }
    pub fn union(self, other: Span) -> Span { Span::new(self.start.min(other.start), self.end.max(other.end)) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodePoint { pub ch: char, pub byte_span: Span, pub script: Script, pub direction: Direction }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AtomicSpan {
    pub source: Span,
    pub codepoints: Vec<CodePoint>,
    pub script: Script,
    pub direction: Direction,
    pub level: u8,
    pub is_control: bool,
}
impl AtomicSpan {
    pub fn first_char(&self) -> Option<char> { self.codepoints.first().map(|c| c.ch) }
    pub fn last_char(&self) -> Option<char> { self.codepoints.last().map(|c| c.ch) }
    pub fn is_mark_cluster(&self) -> bool { self.codepoints.iter().skip(1).any(|c| is_mark(c.ch)) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Analysis { pub text: String, pub points: Vec<CodePoint>, pub atoms: Vec<AtomicSpan>, pub direction: Direction, pub policy_revision: u64 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontFace {
    pub id: String,
    pub revision: u64,
    pub coverage: Vec<(char, char)>,
    pub advances: BTreeMap<char, i32>,
    pub mark_anchors: BTreeMap<char, (i32, i32)>,
    pub default_advance: i32,
    pub color: bool,
}
impl FontFace {
    pub fn covers(&self, c: char) -> bool { self.coverage.iter().any(|(a,b)| *a <= c && c <= *b) }
    pub fn advance(&self, c: char) -> i32 { self.advances.get(&c).copied().unwrap_or(self.default_advance) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontBook { pub revision: u64, pub faces: Vec<FontFace>, pub preferred: Vec<String> }
impl FontBook {
    pub fn face(&self, id: &str) -> Option<&FontFace> { self.faces.iter().find(|f| f.id == id) }
    pub fn preferred_faces(&self) -> Vec<&FontFace> { self.preferred.iter().filter_map(|id| self.face(id)).collect() }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontDecision { pub face_id: String, pub uncovered: Vec<char>, pub reason: String }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Glyph { pub id: u32, pub source: Span, pub advance: i32, pub offset: (i32, i32), pub face_id: String, pub missing: bool }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaretStop { pub byte_offset: usize, pub x: i32, pub affinity: Affinity, pub kind: CaretKind }

/// One link of the stable source→glyph map: a source byte segment and the
/// glyph indices that realize it, with cluster-local geometry on the same
/// advance basis as the line width. Entries are ordered and partition the
/// owning cluster's source span without overlap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceMapEntry {
    pub source: Span,
    pub glyphs: Vec<usize>,
    pub x_start: i32,
    pub x_end: i32,
}

/// The deterministic source→glyph mapping produced for one shaped cluster.
/// `rule_id` is `Some` for clusters emitted by a configured replacement
/// rule; legacy shaping clusters carry a coarse whole-span map with `None`.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SourceMap {
    pub rule_id: Option<String>,
    pub entries: Vec<SourceMapEntry>,
}
impl SourceMap {
    pub fn legacy(source: Span, glyph_count: usize, advance: i32) -> Self {
        Self { rule_id: None, entries: vec![SourceMapEntry { source, glyphs: (0..glyph_count).collect(), x_start: 0, x_end: advance }] }
    }
    pub fn is_rule_replacement(&self) -> bool { self.rule_id.is_some() }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShapedCluster {
    pub source: Span,
    pub glyphs: Vec<Glyph>,
    pub advance: i32,
    pub script: Script,
    pub direction: Direction,
    pub level: u8,
    pub face_id: String,
    pub carets: Vec<CaretStop>,
    pub decision: FontDecision,
    /// Stable source→glyph mapping; both line width and caret geometry are
    /// derived from this map's advance prefixes.
    pub source_map: SourceMap,
}
impl ShapedCluster {
    pub fn visual_width(&self) -> i32 { self.advance.max(0) }
    pub fn byte_start(&self) -> usize { self.source.start }
    pub fn byte_end(&self) -> usize { self.source.end }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShapedRun { pub source: Span, pub script: Script, pub direction: Direction, pub level: u8, pub clusters: Vec<ShapedCluster>, pub feature_revision: u64 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionedCluster { pub cluster_index: usize, pub source: Span, pub x: i32, pub y: i32, pub width: i32, pub line: usize, pub visual_index: usize, pub direction: Direction, pub carets: Vec<CaretStop> }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualLine { pub index: usize, pub y: i32, pub height: i32, pub width: i32, pub clusters: Vec<PositionedCluster> }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutResult { pub width: i32, pub line_height: i32, pub lines: Vec<VisualLine>, pub carets: Vec<CaretStop> }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Point { pub x: i32, pub y: i32 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit { pub byte_offset: usize, pub affinity: Affinity, pub line: usize, pub cluster_index: usize, pub distance: i32 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Highlight { pub line: usize, pub x: i32, pub width: i32, pub source: Span }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection { pub source: Span, pub anchor: Hit, pub focus: Hit, pub highlights: Vec<Highlight>, pub copied: String }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeatureSet { pub ligatures: bool, pub contextual_forms: bool, pub mark_positioning: bool, pub emoji_presentation: bool, pub revision: u64 }
impl Default for FeatureSet { fn default() -> Self { Self { ligatures: true, contextual_forms: true, mark_positioning: true, emoji_presentation: true, revision: 1 } } }

/// Cardinality shape of a configured replacement rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplacementCardinality { OneToOne, OneToMany, ManyToOne, ManyToMany }

/// The replacement side of a configurable source rule.
///
/// - [`ReplacementKind::ManyToOne`] collapses several source characters into
///   one glyph (a ligature). The match is an indivisible layout unit: line
///   wrapping must keep the whole match on one line.
/// - [`ReplacementKind::OneToMany`] expands one source character into several
///   replacement glyphs; the mapped glyph sequence owns the source span and
///   every caret offset stays at a legal UTF-8 boundary of the source.
/// - [`ReplacementKind::Sequence`] is the general ordered form with an
///   explicit atomicity flag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplacementKind {
    ManyToOne { glyph: char },
    OneToMany { glyphs: Vec<char> },
    Sequence { glyphs: Vec<char>, atomic: bool },
}
impl ReplacementKind {
    pub fn replacement_chars(&self) -> Vec<char> {
        match self {
            ReplacementKind::ManyToOne { glyph } => vec![*glyph],
            ReplacementKind::OneToMany { glyphs } | ReplacementKind::Sequence { glyphs, .. } => glyphs.clone(),
        }
    }
    /// Whether the replacement is a single indivisible glyph unit.
    pub fn is_atomic(&self) -> bool {
        match self {
            ReplacementKind::ManyToOne { .. } => true,
            ReplacementKind::OneToMany { .. } => false,
            ReplacementKind::Sequence { atomic, .. } => *atomic,
        }
    }
    pub fn cardinality(&self, pattern_chars: usize) -> ReplacementCardinality {
        let out = self.replacement_chars().len();
        match (pattern_chars, out) {
            (1, 1) => ReplacementCardinality::OneToOne,
            (1, _) => ReplacementCardinality::OneToMany,
            (_, 1) => ReplacementCardinality::ManyToOne,
            _ => ReplacementCardinality::ManyToMany,
        }
    }
}

/// One configurable literal replacement rule. Rules are applied in a stable,
/// deterministic order: higher [`ReplacementRule::priority`] wins overlaps,
/// then longer patterns, then configuration order. Toggling `enabled` and
/// changing advance-bearing output invalidates cached layout identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplacementRule {
    pub id: String,
    /// Literal source text matched as a whole sequence of atomic spans.
    pub pattern: String,
    pub kind: ReplacementKind,
    pub enabled: bool,
    pub priority: i32,
}
impl ReplacementRule {
    pub fn many_to_one(id: impl Into<String>, pattern: impl Into<String>, glyph: char) -> Self {
        Self { id: id.into(), pattern: pattern.into(), kind: ReplacementKind::ManyToOne { glyph }, enabled: true, priority: 0 }
    }
    pub fn one_to_many(id: impl Into<String>, pattern: impl Into<String>, glyphs: Vec<char>) -> Self {
        Self { id: id.into(), pattern: pattern.into(), kind: ReplacementKind::OneToMany { glyphs }, enabled: true, priority: 0 }
    }
    pub fn sequence(id: impl Into<String>, pattern: impl Into<String>, glyphs: Vec<char>, atomic: bool) -> Self {
        Self { id: id.into(), pattern: pattern.into(), kind: ReplacementKind::Sequence { glyphs, atomic }, enabled: true, priority: 0 }
    }
    /// Build a rule from a literal `pattern -> replacement` pair, inferring
    /// the cardinality from character counts.
    pub fn substitution(id: impl Into<String>, pattern: impl Into<String>, replacement: &str) -> Self {
        let id = id.into();
        let pattern = pattern.into();
        let glyphs: Vec<char> = replacement.chars().collect();
        let pcount = pattern.chars().count();
        let kind = if pcount > 1 && glyphs.len() == 1 {
            ReplacementKind::ManyToOne { glyph: glyphs[0] }
        } else if pcount == 1 && glyphs.len() > 1 {
            ReplacementKind::OneToMany { glyphs }
        } else {
            let atomic = glyphs.len() <= 1;
            ReplacementKind::Sequence { glyphs, atomic }
        };
        Self { id, pattern, kind, enabled: true, priority: 0 }
    }
    pub fn disabled(mut self) -> Self { self.enabled = false; self }
    pub fn with_priority(mut self, priority: i32) -> Self { self.priority = priority; self }
    pub fn set_enabled(&mut self, enabled: bool) { self.enabled = enabled; }
    pub fn replacement_chars(&self) -> Vec<char> { self.kind.replacement_chars() }
    pub fn is_atomic(&self) -> bool { self.kind.is_atomic() }
    pub fn cardinality(&self) -> ReplacementCardinality { self.kind.cardinality(self.pattern.chars().count()) }
    pub fn validate(&self) -> Result<(), EngineError> {
        if self.pattern.is_empty() { return Err(EngineError::Parse(format!("replacement rule {} has an empty pattern", self.id))); }
        if self.replacement_chars().is_empty() { return Err(EngineError::Parse(format!("replacement rule {} has an empty replacement", self.id))); }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParagraphOptions { pub direction: Direction, pub width: i32, pub line_height: i32, pub features: FeatureSet, pub rules: Vec<ReplacementRule> }
impl ParagraphOptions {
    /// Attach a configurable replacement rule set to these options.
    pub fn with_rules(mut self, rules: Vec<ReplacementRule>) -> Self { self.rules = rules; self }
}
impl Default for ParagraphOptions { fn default() -> Self { Self { direction: Direction::Ltr, width: 640, line_height: 20, features: FeatureSet::default(), rules: Vec::new() } } }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paragraph { pub analysis: Analysis, pub runs: Vec<ShapedRun>, pub layout: LayoutResult }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit { pub replace: Span, pub insert: String }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot { pub revision: u64, pub text: String, pub analysis: Analysis, pub runs: Vec<ShapedRun>, pub layout: LayoutResult, pub key: String }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheReceipt { pub old_revision: u64, pub new_revision: u64, pub invalidated: Vec<Span>, pub reused_runs: usize, pub published: bool }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffReport { pub equal: bool, pub first_cluster: Option<usize>, pub reason: String, pub fast_width: i32, pub reference_width: i32 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineError { InvalidUtf8Boundary(usize), InvalidRange(Span), EmptyFontBook, NoFaceForCluster(Span), InvalidWidth, InvalidLineHeight, CacheConflict(String), Invariant(String), Parse(String) }
impl std::fmt::Display for EngineError { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{:?}", self) } }
impl std::error::Error for EngineError {}

pub fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x300..=0x36f | 0x483..=0x489 | 0x591..=0x5bd | 0x610..=0x61a | 0x64b..=0x65f | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff | 0x20d0..=0x20ff | 0xfe20..=0xfe2f)
}
pub fn is_variation_selector(c: char) -> bool { matches!(c as u32, 0xfe00..=0xfe0f | 0xe0100..=0xe01ef) }
pub fn is_join_control(c: char) -> bool { matches!(c, '\u{200c}' | '\u{200d}') }
pub fn is_directional_control(c: char) -> bool { matches!(c as u32, 0x202a..=0x202e | 0x2066..=0x2069) }
pub fn is_whitespace(c: char) -> bool { c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\u{3000}' }
pub fn is_rtl(c: char) -> bool { matches!(c as u32, 0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfefc) }
pub fn script_of(c: char) -> Script {
    let n = c as u32;
    if (0x0041..=0x024f).contains(&n) { Script::Latin }
    else if (0x0370..=0x03ff).contains(&n) { Script::Greek }
    else if (0x0400..=0x052f).contains(&n) { Script::Cyrillic }
    else if (0x0590..=0x05ff).contains(&n) { Script::Hebrew }
    else if (0x0600..=0x08ff).contains(&n) { Script::Arabic }
    else if (0x0900..=0x097f).contains(&n) { Script::Devanagari }
    else if (0x0e00..=0x0e7f).contains(&n) { Script::Thai }
    else if (0x3040..=0x309f).contains(&n) { Script::Hiragana }
    else if (0x30a0..=0x30ff).contains(&n) { Script::Katakana }
    else if (0x4e00..=0x9fff).contains(&n) { Script::Han }
    else if is_mark(c) || is_join_control(c) || is_variation_selector(c) { Script::Inherited }
    else if c.is_ascii_punctuation() || c.is_ascii_digit() || is_whitespace(c) || is_directional_control(c) { Script::Common }
    else { Script::Unknown }
}
pub fn direction_of(c: char) -> Direction { if is_rtl(c) { Direction::Rtl } else if script_of(c) == Script::Common || script_of(c) == Script::Inherited { Direction::Neutral } else { Direction::Ltr } }
