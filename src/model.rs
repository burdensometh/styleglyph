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
    pub presentation: Presentation,
}
impl AtomicSpan {
    pub fn first_char(&self) -> Option<char> { self.codepoints.first().map(|c| c.ch) }
    pub fn last_char(&self) -> Option<char> { self.codepoints.last().map(|c| c.ch) }
    pub fn is_mark_cluster(&self) -> bool { self.codepoints.iter().skip(1).any(|c| is_mark(c.ch)) }
    /// The codepoints a face must actually render for this atomic cluster.
    /// Variation selectors and join controls are directives, not glyphs.
    pub fn visible_chars(&self) -> Vec<char> {
        self.codepoints.iter().map(|p| p.ch)
            .filter(|c| !is_join_control(*c) && !is_directional_control(*c) && !is_variation_selector(*c))
            .collect()
    }
    /// Complete display sequences (VS/ZWJ joined emoji or any inherited tail)
    /// that must resolve to a single face.
    pub fn is_display_sequence(&self) -> bool { self.codepoints.len() > 1 }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presentation { Unspecified, Text, Emoji }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontDecision {
    pub face_id: String,
    pub uncovered: Vec<char>,
    pub reason: String,
    pub presentation: Presentation,
    pub missing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Glyph { pub id: u32, pub source: Span, pub advance: i32, pub offset: (i32, i32), pub face_id: String, pub missing: bool }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaretStop { pub byte_offset: usize, pub x: i32, pub affinity: Affinity, pub kind: CaretKind }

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParagraphOptions { pub direction: Direction, pub width: i32, pub line_height: i32, pub features: FeatureSet }
impl Default for ParagraphOptions { fn default() -> Self { Self { direction: Direction::Ltr, width: 640, line_height: 20, features: FeatureSet::default() } } }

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
/// Codepoints whose default presentation is emoji (Unicode
/// Emoji_Presentation=Yes, restricted to the ranges the fixture fonts use).
pub fn is_emoji_presentation_default(c: char) -> bool {
    matches!(c as u32,
        0x1f1e6..=0x1f1ff | 0x1f300..=0x1f5ff | 0x1f600..=0x1f64f | 0x1f680..=0x1f6ff
        | 0x1f900..=0x1f9ff | 0x1fa70..=0x1faff
        | 0x231a..=0x231b | 0x23e9..=0x23ec | 0x23f0 | 0x23f3 | 0x25fd..=0x25fe
        | 0x2614..=0x2615 | 0x2648..=0x2653 | 0x267f | 0x2693 | 0x26a1 | 0x26aa..=0x26ab
        | 0x26bd..=0x26be | 0x26c4..=0x26c5 | 0x26ce | 0x26d4 | 0x26ea | 0x26f2..=0x26f3
        | 0x26f5 | 0x26fa | 0x26fd | 0x2705 | 0x270a..=0x270b | 0x2728 | 0x274c | 0x274e
        | 0x2753..=0x2755 | 0x2757 | 0x2795..=0x2797 | 0x27b0 | 0x27bf | 0x2b1b..=0x2b1c
        | 0x2b50 | 0x2b55)
}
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
