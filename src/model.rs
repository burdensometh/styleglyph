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
pub struct PositionedCluster { pub cluster_index: usize, pub source: Span, pub x: i32, pub y: i32, pub width: i32, pub line: usize, pub visual_index: usize, pub direction: Direction, pub carets: Vec<CaretStop>, /// Extra width (in font units) allocated to this cluster by justification;
    /// zero for every cluster that is not a stretched whitespace gap.
    pub stretch: i32 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualLine { pub index: usize, pub y: i32, pub height: i32, pub width: i32, pub clusters: Vec<PositionedCluster> }

/// One stretchable whitespace gap that received surplus line width. The
/// record keeps the natural advance and the new box so click/caret/highlight
/// consumers can audit the allocation that moved the visual coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GapAllocation {
    pub line: usize,
    pub cluster_index: usize,
    pub source: Span,
    pub x: i32,
    pub natural_width: i32,
    pub added: i32,
    pub width: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutResult { pub width: i32, pub line_height: i32, pub lines: Vec<VisualLine>, pub carets: Vec<CaretStop>, /// Deterministic per-gap allocations produced by the justification pass.
    /// Empty when justification is disabled, the line is the paragraph end,
    /// the line already fills the target width, or no stretchable gap exists.
    pub allocations: Vec<GapAllocation> }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Point { pub x: i32, pub y: i32 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit { pub byte_offset: usize, pub affinity: Affinity, pub line: usize, pub cluster_index: usize, pub distance: i32 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Highlight { pub line: usize, pub x: i32, pub width: i32, pub source: Span }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection { pub source: Span, pub anchor: Hit, pub focus: Hit, pub highlights: Vec<Highlight>, pub copied: String }

/// Kind of an editor inline region whose glyph box must never be stretched
/// by line justification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InlineRegionKind {
    /// A editor "name" region (a mention, identifier or named entity).
    Name,
    /// An inline-code region (for example a backtick code span).
    Code,
}

/// A source byte span marking a non-stretchable glyph region. Clusters that
/// overlap the span keep their natural advance; whitespace inside the span is
/// not an eligible justification gap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineRegion {
    pub span: Span,
    pub kind: InlineRegionKind,
}
impl InlineRegion {
    pub fn new(span: Span, kind: InlineRegionKind) -> Self { Self { span, kind } }
    pub fn name(start: usize, end: usize) -> Self { Self { span: Span::new(start, end), kind: InlineRegionKind::Name } }
    pub fn code(start: usize, end: usize) -> Self { Self { span: Span::new(start, end), kind: InlineRegionKind::Code } }
    pub fn named(span: Span) -> Self { Self::new(span, InlineRegionKind::Name) }
    pub fn inline_code(span: Span) -> Self { Self::new(span, InlineRegionKind::Code) }
    pub fn is_name(&self) -> bool { self.kind == InlineRegionKind::Name }
    pub fn is_code(&self) -> bool { self.kind == InlineRegionKind::Code }
    /// True when a cluster source span overlaps this protected region.
    pub fn overlaps(&self, source: &Span) -> bool { self.span.intersects(source.clone()) }
}

/// Lightweight inline markup scanning used to derive [`InlineRegion`]s from
/// the source text when the editor does not attach regions explicitly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MarkupMode {
    /// Only explicitly configured regions are protected.
    #[default]
    Off,
    /// Recognize backtick inline-code spans and `@name` mentions.
    Auto,
    /// Recognize only backtick inline-code spans.
    CodeOnly,
    /// Recognize only `@name` (and bracketed name) spans.
    NamesOnly,
}

/// Which whitespace characters are treated as stretchable justification gaps.
/// Line-break controls (`\n`, `\r`) are never stretchable regardless of
/// this policy because they terminate a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StretchPolicy {
    /// U+0020 SPACE — the ordinary inter-word gap.
    pub ascii_space: bool,
    /// U+3000 IDEOGRAPHIC SPACE.
    pub ideographic_space: bool,
    /// U+0009 TAB.
    pub tab: bool,
}
impl Default for StretchPolicy {
    fn default() -> Self { Self { ascii_space: true, ideographic_space: false, tab: false } }
}
impl StretchPolicy {
    pub fn spaces_only() -> Self { Self::default() }
    pub fn all_separators() -> Self { Self { ascii_space: true, ideographic_space: true, tab: true } }
    pub fn allows_char(self, c: char) -> bool {
        match c {
            ' ' => self.ascii_space,
            '\u{3000}' => self.ideographic_space,
            '\t' => self.tab,
            _ => false,
        }
    }
    /// A cluster is a stretchable whitespace gap when every source character
    /// is a policy-allowed separator.
    pub fn allows_text(self, text: &str, source: &Span) -> bool {
        if source.start >= source.end || source.end > text.len() { return false; }
        let slice = &text[source.start..source.end];
        !slice.is_empty() && slice.chars().all(|c| self.allows_char(c))
    }
}

/// Justification configuration for the layout pass.
///
/// When [`Justification::enabled`], every line except the paragraph's final
/// line distributes its surplus width (`target - natural`) evenly — the
/// integer remainder goes to the leftmost visual gaps — over eligible
/// stretchable whitespace clusters. Name and inline-code regions are fixed
/// glyph boxes: clusters overlapping them never receive stretch, and spaces
/// inside them are not gaps. A line at or beyond the target width, the final
/// line, or a line without an eligible gap keeps its natural width.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Justification {
    pub enabled: bool,
    /// Explicit non-stretchable name/code regions from the editor.
    pub regions: Vec<InlineRegion>,
    /// Optional markup-derived regions.
    pub markup: MarkupMode,
    /// Whitespace characters eligible for stretching.
    pub stretch: StretchPolicy,
}
impl Default for Justification {
    /// The editor default: justification on over ordinary ASCII spaces, with
    /// no explicit regions and no markup scanning.
    fn default() -> Self { Self { enabled: true, regions: Vec::new(), markup: MarkupMode::Off, stretch: StretchPolicy::default() } }
}
impl Justification {
    pub fn disabled() -> Self { Self { enabled: false, ..Self::default() } }
    pub fn off() -> Self { Self::disabled() }
    pub fn enabled() -> Self { Self::default() }
    pub fn with_regions(mut self, regions: Vec<InlineRegion>) -> Self { self.regions = regions; self }
    pub fn with_region(mut self, region: InlineRegion) -> Self { self.regions.push(region); self }
    pub fn with_markup(mut self, markup: MarkupMode) -> Self { self.markup = markup; self }
    pub fn with_stretch(mut self, stretch: StretchPolicy) -> Self { self.stretch = stretch; self }
    /// Deterministic identity fragment for the cache contract key.
    pub fn fingerprint(&self) -> String {
        let mut s = String::new();
        s.push_str(if self.enabled { "j1" } else { "j0" });
        s.push_str(match self.markup { MarkupMode::Off => ":m0", MarkupMode::Auto => ":m1", MarkupMode::CodeOnly => ":m2", MarkupMode::NamesOnly => ":m3" });
        s.push_str(&format!(":p{}{}{}", self.stretch.ascii_space as u8, self.stretch.ideographic_space as u8, self.stretch.tab as u8));
        let mut regions = self.regions.clone();
        regions.sort_by_key(|r| (r.span.start, r.span.end, r.kind as u8));
        for r in regions { s.push_str(&format!(":r{}-{}-{}", r.span.start, r.span.end, r.kind as u8)); }
        s
    }
}

/// Aliases used by integrators that prefer the "justify config/options"
/// vocabulary. All are the same canonical type.
pub type JustifyConfig = Justification;
pub type JustifyOptions = Justification;
pub type JustificationOptions = Justification;
pub type RegionKind = InlineRegionKind;
pub type InlineKind = InlineRegionKind;
pub type RegionRole = InlineRegionKind;
pub type RegionType = InlineRegionKind;
/// Aliases for the protected-region descriptor.
pub type Region = InlineRegion;
pub type InlineRegionSpan = InlineRegion;
pub type GlyphRegion = InlineRegion;
pub type ProtectedRegion = InlineRegion;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeatureSet { pub ligatures: bool, pub contextual_forms: bool, pub mark_positioning: bool, pub emoji_presentation: bool, pub revision: u64 }
impl Default for FeatureSet { fn default() -> Self { Self { ligatures: true, contextual_forms: true, mark_positioning: true, emoji_presentation: true, revision: 1 } } }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParagraphOptions {
    pub direction: Direction,
    pub width: i32,
    pub line_height: i32,
    pub features: FeatureSet,
    /// Master justification switch. `true` (the default) applies the
    /// configuration in [`ParagraphOptions::justification`]; set `false` to
    /// keep every line at its natural width regardless of that config.
    pub justify: bool,
    /// Detailed justification and protected name/code region configuration.
    pub justification: Justification,
    /// Convenience flat list of editor "name" byte spans; merged into
    /// [`Justification::regions`] as [`InlineRegionKind::Name`].
    pub names: Vec<Span>,
    /// Convenience flat list of inline-code byte spans; merged into
    /// [`Justification::regions`] as [`InlineRegionKind::Code`].
    pub code_spans: Vec<Span>,
    /// Direct protected-region list (the common integrator shorthand for
    /// `justification.regions`); merged into the effective configuration.
    pub regions: Vec<InlineRegion>,
    /// Alternative name for [`ParagraphOptions::regions`].
    pub inline_regions: Vec<InlineRegion>,
}
impl ParagraphOptions {
    /// Enable/disable justified spacing for these options.
    pub fn with_justify(mut self, justify: bool) -> Self { self.justify = justify; self }
    /// Attach a justification configuration.
    pub fn with_justification(mut self, justification: Justification) -> Self { self.justification = justification; self }
    /// Attach protected name/code regions.
    pub fn with_regions(mut self, regions: Vec<InlineRegion>) -> Self { self.justification.regions = regions; self.justify = true; self }
    /// Attach flat name byte spans.
    pub fn with_names(mut self, names: Vec<Span>) -> Self { self.names = names; self.justify = true; self }
    /// Attach flat inline-code byte spans.
    pub fn with_code_spans(mut self, code_spans: Vec<Span>) -> Self { self.code_spans = code_spans; self.justify = true; self }
    /// The effective justification configuration after applying the master
    /// switch and merging the flat name/code span lists and direct region
    /// lists.
    pub fn effective_justification(&self) -> Justification {
        let mut j = self.justification.clone();
        j.enabled = j.enabled && self.justify;
        for span in &self.names { j.regions.push(InlineRegion::name(span.start, span.end)); }
        for span in &self.code_spans { j.regions.push(InlineRegion::code(span.start, span.end)); }
        j.regions.extend(self.regions.iter().cloned());
        j.regions.extend(self.inline_regions.iter().cloned());
        j.regions.sort_by_key(|r| (r.span.start, r.span.end, r.kind as u8));
        j.regions.dedup();
        j
    }
}
impl Default for ParagraphOptions {
    fn default() -> Self {
        Self {
            direction: Direction::Ltr, width: 640, line_height: 20, features: FeatureSet::default(),
            justify: true, justification: Justification::default(),
            names: Vec::new(), code_spans: Vec::new(), regions: Vec::new(), inline_regions: Vec::new(),
        }
    }
}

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
