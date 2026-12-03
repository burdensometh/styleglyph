//! Configurable source→glyph replacement rules.
//!
//! The module is the single place where configured replacement rules are
//! planned against analyzed source and where the stable source→glyph map
//! geometry is derived. Two invariants are enforced here and re-checked by
//! shaping/layout:
//!
//! * rule matches are atom-aligned and selected by a deterministic rank, so
//!   the same configuration always yields the same `RuleMatch` sequence;
//! * caret `x` coordinates are prefix sums of mapped glyph advances (with a
//!   documented deterministic projection for many-to-one collapses), so line
//!   width and caret position share one basis. Every emitted byte offset is a
//!   UTF-8 char boundary of the source text.

use crate::model::*;

// Re-export the configuration/map data types so integrators can name them as
// `styleglyph::rules::ReplacementRule` as well as through the crate root.
pub use crate::model::{
    ReplacementCardinality, ReplacementKind, ReplacementRule, SourceMap, SourceMapEntry,
};

/// A resolved, non-overlapping rule match over analyzed atomic spans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleMatch {
    pub rule_id: String,
    pub priority: i32,
    /// Whole matched source byte span (equal to `source`).
    pub start: usize,
    pub end: usize,
    /// Index of the first covered [`AtomicSpan`] in [`Analysis::atoms`].
    pub atom_start: usize,
    /// Exclusive index of the last covered atomic span.
    pub atom_end: usize,
    pub source: Span,
    /// All source codepoints covered by the match, in logical order.
    pub source_points: Vec<CodePoint>,
    /// Ordered replacement glyph characters produced by the rule.
    pub outputs: Vec<char>,
    /// Whether the replacement is an indivisible wrap unit.
    pub atomic: bool,
    pub script: Script,
    pub direction: Direction,
    pub level: u8,
}

/// Stable FNV-1a 64-bit feed used by rule fingerprints and cache identity.
pub fn fnv1a64(mut hash: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    hash
}

fn feed_char(hash: u64, ch: char) -> u64 {
    fnv1a64(hash, ch.to_string().as_bytes())
}

/// Canonical, order-sensitive fingerprint of a rule configuration. Toggling a
/// rule, changing its pattern/output/priority or adding/removing a rule changes
/// the fingerprint, which makes cache contract identity reflect advance-bearing
/// rule changes.
pub fn fingerprint_rules(rules: &[ReplacementRule]) -> u64 {
    let mut h = 1469598103934665603u64;
    h = fnv1a64(h, b"styleglyph-rules-v1");
    for rule in rules {
        h = fnv1a64(h, rule.id.as_bytes());
        h = fnv1a64(h, &[0]);
        h = fnv1a64(h, rule.pattern.as_bytes());
        h = fnv1a64(h, &[0]);
        h = fnv1a64(h, &[rule.enabled as u8]);
        h = fnv1a64(h, &rule.priority.to_le_bytes());
        match &rule.kind {
            ReplacementKind::ManyToOne { glyph } => {
                h = fnv1a64(h, &[1]);
                h = feed_char(h, *glyph);
            }
            ReplacementKind::OneToMany { glyphs } => {
                h = fnv1a64(h, &[2]);
                for g in glyphs {
                    h = feed_char(h, *g);
                    h = fnv1a64(h, &[0]);
                }
            }
            ReplacementKind::Sequence { glyphs, atomic } => {
                h = fnv1a64(h, &[3, *atomic as u8]);
                for g in glyphs {
                    h = feed_char(h, *g);
                    h = fnv1a64(h, &[0]);
                }
            }
        }
        h = fnv1a64(h, &[0xff]);
    }
    h
}

/// Validate every rule in a configuration.
pub fn validate_rules(rules: &[ReplacementRule]) -> Result<(), EngineError> {
    let mut ids = std::collections::BTreeSet::new();
    for rule in rules {
        rule.validate()?;
        if !ids.insert(rule.id.clone()) {
            return Err(EngineError::Parse(format!(
                "duplicate replacement rule id {}",
                rule.id
            )));
        }
    }
    Ok(())
}

/// A configured rule set with stable planning and fingerprinting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleSet {
    pub rules: Vec<ReplacementRule>,
}
impl RuleSet {
    pub fn new() -> Self {
        Self { rules: Vec::new() }
    }
    pub fn from_rules(rules: Vec<ReplacementRule>) -> Self {
        Self { rules }
    }
    pub fn push(&mut self, rule: ReplacementRule) {
        self.rules.push(rule);
    }
    pub fn with(mut self, rule: ReplacementRule) -> Self {
        self.rules.push(rule);
        self
    }
    pub fn len(&self) -> usize {
        self.rules.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
    pub fn iter(&self) -> std::slice::Iter<'_, ReplacementRule> {
        self.rules.iter()
    }
    pub fn enabled(&self) -> impl Iterator<Item = &ReplacementRule> {
        self.rules.iter().filter(|r| r.enabled)
    }
    pub fn validate(&self) -> Result<(), EngineError> {
        validate_rules(&self.rules)
    }
    pub fn fingerprint(&self) -> u64 {
        fingerprint_rules(&self.rules)
    }
    /// Plan non-overlapping atom-aligned matches against an analysis.
    pub fn plan(&self, analysis: &Analysis) -> Vec<RuleMatch> {
        plan_matches(analysis, &self.rules)
    }
}
impl From<Vec<ReplacementRule>> for RuleSet {
    fn from(rules: Vec<ReplacementRule>) -> Self {
        Self::from_rules(rules)
    }
}
impl From<RuleSet> for Vec<ReplacementRule> {
    fn from(set: RuleSet) -> Self {
        set.rules
    }
}
impl std::ops::Deref for RuleSet {
    type Target = [ReplacementRule];
    fn deref(&self) -> &[ReplacementRule] {
        &self.rules
    }
}
impl std::ops::DerefMut for RuleSet {
    fn deref_mut(&mut self) -> &mut [ReplacementRule] {
        &mut self.rules
    }
}
impl<'a> IntoIterator for &'a RuleSet {
    type Item = &'a ReplacementRule;
    type IntoIter = std::slice::Iter<'a, ReplacementRule>;
    fn into_iter(self) -> Self::IntoIter {
        self.rules.iter()
    }
}

/// Plan the deterministic sequence of rule matches for an analysis.
///
/// Scan atomic spans left to right. At each atom start, among enabled rules
/// that match a whole sequence of atoms beginning there, the winner is the
/// highest `(priority, pattern character length, -config index)` rank. The
/// winner consumes the whole matched atom range; otherwise the scan advances
/// one atom and the built-in shaping path owns that atom (including the
/// legacy `fi` ligature, which never crosses a rule-owned atom).
pub fn plan_matches(analysis: &Analysis, rules: &[ReplacementRule]) -> Vec<RuleMatch> {
    let atoms = &analysis.atoms;
    // Rank key for a candidate starting at the same atom: higher priority,
    // then a longer pattern (more specific), then earlier configuration order.
    fn better(cand: (i32, usize, usize), best: (i32, usize, usize)) -> bool {
        cand.0 > best.0
            || (cand.0 == best.0 && (cand.1 > best.1 || (cand.1 == best.1 && cand.2 < best.2)))
    }
    let mut matches = Vec::new();
    let mut i = 0;
    while i < atoms.len() {
        let mut best: Option<((i32, usize, usize), RuleMatch)> = None;
        for (order, rule) in rules.iter().enumerate() {
            if !rule.enabled {
                continue;
            }
            let pattern_chars = rule.pattern.chars().count();
            // A fixed literal pattern can equal exactly one growing atom slice.
            for j in (i + 1)..=atoms.len() {
                let start = atoms[i].source.start;
                let end = atoms[j - 1].source.end;
                let slice = &analysis.text[start..end];
                if slice == rule.pattern {
                    let covered = &atoms[i..j];
                    let source_points: Vec<CodePoint> = covered
                        .iter()
                        .flat_map(|a| a.codepoints.iter().cloned())
                        .collect();
                    let first = &atoms[i];
                    let m = RuleMatch {
                        rule_id: rule.id.clone(),
                        priority: rule.priority,
                        start,
                        end,
                        atom_start: i,
                        atom_end: j,
                        source: Span::new(start, end),
                        source_points,
                        outputs: rule.replacement_chars(),
                        atomic: rule.is_atomic(),
                        script: first.script,
                        direction: first.direction,
                        level: first.level,
                    };
                    let rank = (rule.priority, pattern_chars, order);
                    if best.as_ref().map_or(true, |(br, _)| better(rank, *br)) {
                        best = Some((rank, m));
                    }
                    break;
                }
                // Atom slices grow monotonically in byte length; once the
                // slice is at least the pattern and differs, no later slice
                // can match.
                if slice.len() >= rule.pattern.len() {
                    break;
                }
            }
        }
        if let Some((_, m)) = best {
            let next = m.atom_end;
            matches.push(m);
            i = next;
        } else {
            i += 1;
        }
    }
    matches
}

/// Geometry produced from a rule mapping: cluster-local caret stops plus the
/// partitioned [`SourceMap`]. Coordinates are in logical cluster order with
/// the cluster origin at x=0; layout applies LTR placement/RTL mirroring.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleGeometry {
    pub carets: Vec<CaretStop>,
    pub map: SourceMap,
}

/// Derive the common-basis geometry for one applied rule match.
///
/// * With a single output glyph (many-to-one collapse) the glyph owns the
///   whole source span; internal source boundaries get a deterministic
///   integer projection of the glyph advance weighted by the source
///   characters' metric advances (falling back to equal weights).
/// * With multiple output glyphs the source codepoints are partitioned across
///   glyph prefixes by a stable proportional cut; every internal caret x is
///   then an exact cumulative glyph advance. Single-codepoint source spans
///   have no internal legal boundary and therefore only edge carets.
///
/// All caret byte offsets are copied from [`CodePoint::byte_span`] values,
/// hence always legal UTF-8 boundaries.
pub fn rule_geometry(
    rule_id: &str,
    source: Span,
    source_points: &[CodePoint],
    glyph_advances: &[i32],
    source_weights: &[i32],
) -> RuleGeometry {
    let n = source_points.len();
    let m = glyph_advances.len();
    let total: i32 = glyph_advances.iter().sum();
    let mut carets: Vec<CaretStop> = Vec::new();
    carets.push(CaretStop {
        byte_offset: source.start,
        x: 0,
        affinity: Affinity::Leading,
        kind: CaretKind::ClusterEdge,
    });
    let mut entries = Vec::new();

    if n == 0 {
        // Defensive path for direct callers with no source codepoints: the
        // whole span maps to every supplied glyph as one entry.
        entries.push(SourceMapEntry {
            source: source.clone(),
            glyphs: (0..m).collect(),
            x_start: 0,
            x_end: total,
        });
        carets.push(CaretStop {
            byte_offset: source.end,
            x: total,
            affinity: Affinity::Trailing,
            kind: CaretKind::ClusterEdge,
        });
        let map = SourceMap {
            rule_id: Some(rule_id.to_owned()),
            entries,
        };
        return RuleGeometry { carets, map };
    }

    if m <= 1 {
        let advance = glyph_advances.first().copied().unwrap_or(0);
        entries.push(SourceMapEntry {
            source: source.clone(),
            glyphs: (0..m).collect(),
            x_start: 0,
            x_end: advance,
        });
        let weights: Vec<i64> = if source_weights.len() == source_points.len() {
            source_weights.iter().map(|w| (*w).max(0) as i64).collect()
        } else {
            vec![1i64; source_points.len()]
        };
        let weight_sum: i64 = weights.iter().sum();
        let mut prefix_weight = 0i64;
        for (k, point) in source_points.iter().enumerate() {
            prefix_weight += weights.get(k).copied().unwrap_or(1);
            if k + 1 < source_points.len() {
                let x = if weight_sum > 0 && advance > 0 {
                    ((advance as i64) * prefix_weight / weight_sum) as i32
                } else {
                    0
                };
                carets.push(CaretStop {
                    byte_offset: point.byte_span.end,
                    x,
                    affinity: Affinity::Leading,
                    kind: CaretKind::Internal,
                });
            }
        }
    } else {
        let mut prefix = vec![0i32; m + 1];
        for (idx, advance) in glyph_advances.iter().enumerate() {
            prefix[idx + 1] = prefix[idx] + advance;
        }
        let cuts: Vec<usize> = (0..=source_points.len()).map(|k| m * k / n).collect();
        for (k, point) in source_points.iter().enumerate() {
            let g0 = cuts[k];
            let g1 = cuts[k + 1];
            entries.push(SourceMapEntry {
                source: point.byte_span.clone(),
                glyphs: (g0..g1).collect(),
                x_start: prefix[g0],
                x_end: prefix[g1],
            });
            if k + 1 < source_points.len() {
                carets.push(CaretStop {
                    byte_offset: point.byte_span.end,
                    x: prefix[g1],
                    affinity: Affinity::Leading,
                    kind: CaretKind::Internal,
                });
            }
        }
    }

    carets.push(CaretStop {
        byte_offset: source.end,
        x: total,
        affinity: Affinity::Trailing,
        kind: CaretKind::ClusterEdge,
    });
    carets.sort_by_key(|c| {
        (
            c.byte_offset,
            c.x,
            match c.affinity {
                Affinity::Leading => 0,
                Affinity::Trailing => 1,
            },
        )
    });
    carets.dedup();
    let map = SourceMap {
        rule_id: Some(rule_id.to_owned()),
        entries,
    };
    RuleGeometry { carets, map }
}

/// Parse the simple line-oriented rule configuration used by the CLI and
/// scripts. Supported lines:
///
/// * `pattern => replacement` (id generated);
/// * `id<TAB>pattern<TAB>replacement`;
/// * blank lines and lines starting with `#` are ignored.
///
/// Replacement characters are taken literally; cardinality is inferred with
/// [`ReplacementRule::substitution`].
pub fn parse_rules_text(text: &str) -> Result<Vec<ReplacementRule>, EngineError> {
    let mut rules = Vec::new();
    for (line_no, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let rule = if let Some((lhs, rhs)) = line.split_once("=>") {
            ReplacementRule::substitution(format!("rule-{}", line_no + 1), lhs.trim(), rhs.trim())
        } else if line.contains('\t') {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() != 3 {
                return Err(EngineError::Parse(format!(
                    "rules line {} expects id<TAB>pattern<TAB>replacement",
                    line_no + 1
                )));
            }
            ReplacementRule::substitution(fields[0].trim().to_owned(), fields[1], fields[2])
        } else {
            return Err(EngineError::Parse(format!(
                "rules line {} must be `pattern => replacement`",
                line_no + 1
            )));
        };
        rule.validate()?;
        rules.push(rule);
    }
    Ok(rules)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::analyze;

    fn fonts() -> FontBook {
        crate::fallback::fixture_fonts()
    }

    #[test]
    fn constructors_and_cardinality_are_explicit() {
        let m2o = ReplacementRule::many_to_one("fi", "fi", 'ﬁ');
        assert_eq!(m2o.cardinality(), ReplacementCardinality::ManyToOne);
        assert!(m2o.is_atomic() && m2o.enabled);
        assert_eq!(m2o.replacement_chars(), vec!['ﬁ']);
        let o2m = ReplacementRule::one_to_many("ae", "æ", vec!['a', 'e']);
        assert_eq!(o2m.cardinality(), ReplacementCardinality::OneToMany);
        assert!(!o2m.is_atomic());
        let inferred = ReplacementRule::substitution("x", "ff", "f");
        assert!(matches!(
            inferred.kind,
            ReplacementKind::ManyToOne { glyph: 'f' }
        ));
        let inferred = ReplacementRule::substitution("x", "ø", "oe");
        assert!(matches!(inferred.kind, ReplacementKind::OneToMany { .. }));
        assert!(ReplacementRule::substitution("bad", "", "a")
            .validate()
            .is_err());
        assert!(ReplacementRule::substitution("bad", "a", "")
            .validate()
            .is_err());
        assert!(m2o.disabled().validate().is_ok());
    }

    #[test]
    fn plan_is_stable_atom_aligned_and_deterministic() {
        let analysis = analyze("ff æ fi", Direction::Ltr);
        let rules = vec![
            ReplacementRule::many_to_one("ff-to-f", "ff", 'f'),
            ReplacementRule::one_to_many("ae-exp", "æ", vec!['a', 'e']),
        ];
        let first = plan_matches(&analysis, &rules);
        let second = plan_matches(&analysis, &rules);
        assert_eq!(first, second);
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].rule_id, "ff-to-f");
        assert_eq!(first[0].source, Span::new(0, 2));
        assert_eq!(first[0].atom_start, 0);
        assert_eq!(first[0].atom_end, 2);
        assert_eq!(first[0].source_points.len(), 2);
        assert_eq!(first[1].rule_id, "ae-exp");
        // æ is U+00E6 = two UTF-8 bytes at 3..5 (space at 2..3).
        assert_eq!(first[1].source, Span::new(3, 5));
        assert!(analysis.text.is_char_boundary(first[1].start));
        assert!(analysis.text.is_char_boundary(first[1].end));
        // Disabling removes the match; configuration order never mutates results.
        let disabled = rules[0].clone().disabled();
        let only_ae = plan_matches(&analysis, &[disabled, rules[1].clone()]);
        assert_eq!(only_ae.len(), 1);
        assert_eq!(only_ae[0].rule_id, "ae-exp");
        let swapped = plan_matches(&analysis, &[rules[1].clone(), rules[0].clone()]);
        assert_eq!(swapped, first);
    }

    #[test]
    fn priority_and_length_resolve_overlaps_stably() {
        let analysis = analyze("abc", Direction::Ltr);
        let rules = vec![
            ReplacementRule::substitution("short", "ab", "X"),
            ReplacementRule::substitution("long", "abc", "Y").with_priority(10),
        ];
        let m = plan_matches(&analysis, &rules);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].rule_id, "long");
        let rules = vec![
            ReplacementRule::substitution("low", "ab", "X").with_priority(1),
            ReplacementRule::substitution("high", "ab", "Z").with_priority(5),
        ];
        let m = plan_matches(&analysis, &rules);
        assert_eq!(m[0].rule_id, "high");
    }

    #[test]
    fn fingerprint_tracks_toggles_and_advances() {
        let r1 = ReplacementRule::one_to_many("ae", "æ", vec!['a', 'e']);
        let r2 = r1.clone().disabled();
        let r3 = ReplacementRule::one_to_many("ae", "æ", vec!['a', 'f']);
        assert_ne!(
            fingerprint_rules(std::slice::from_ref(&r1)),
            fingerprint_rules(std::slice::from_ref(&r2))
        );
        assert_ne!(
            fingerprint_rules(std::slice::from_ref(&r1)),
            fingerprint_rules(std::slice::from_ref(&r3))
        );
        assert_eq!(fingerprint_rules(&[]), fingerprint_rules(&[]));
        // RuleSet wrapper agrees with the slice function.
        let set = RuleSet::from_rules(vec![r1.clone()]);
        assert_eq!(set.fingerprint(), fingerprint_rules(&set.rules));
        assert_eq!(
            RuleSet::from_rules(vec![r1]).fingerprint(),
            set.fingerprint()
        );
    }

    #[test]
    fn geometry_keeps_carets_on_boundaries_and_advance_basis() {
        let analysis = analyze("ff", Direction::Ltr);
        let m = plan_matches(&analysis, &[ReplacementRule::many_to_one("ff", "ff", 'f')]).remove(0);
        let fonts = fonts();
        let face = fonts.face("LatinSans").unwrap();
        let advances = vec![face.advance('f')];
        let weights: Vec<i32> = m.source_points.iter().map(|p| face.advance(p.ch)).collect();
        let geo = rule_geometry(&m.rule_id, m.source, &m.source_points, &advances, &weights);
        // One collapsed glyph: edge carets plus the f|f boundary at byte 1.
        let internal: Vec<_> = geo
            .carets
            .iter()
            .filter(|c| c.kind == CaretKind::Internal)
            .collect();
        assert_eq!(internal.len(), 1);
        assert_eq!(internal[0].byte_offset, 1);
        assert!(analysis.text.is_char_boundary(internal[0].byte_offset));
        assert_eq!(geo.map.entries.len(), 1);
        assert_eq!(geo.map.entries[0].x_end, advances[0]);
        // Caret x coordinates are non-decreasing and inside [0, advance].
        let xs: Vec<i32> = geo.carets.iter().map(|c| c.x).collect();
        for w in xs.windows(2) {
            assert!(w[0] <= w[1]);
        }
        assert_eq!(*xs.first().unwrap(), 0);
        assert_eq!(*xs.last().unwrap(), advances[0]);

        // Multi-glyph expansion of a single source char has no internal
        // source boundary; only the two legal edge carets exist.
        let analysis = analyze("æ", Direction::Ltr);
        let m = plan_matches(
            &analysis,
            &[ReplacementRule::one_to_many("ae", "æ", vec!['a', 'e'])],
        )
        .remove(0);
        let advances = vec![10, 10];
        let weights = vec![10];
        let geo = rule_geometry("ae", m.source, &m.source_points, &advances, &weights);
        assert_eq!(geo.carets.len(), 2);
        assert!(geo
            .carets
            .iter()
            .all(|c| analysis.text.is_char_boundary(c.byte_offset)));
        assert_eq!(geo.map.entries[0].glyphs, vec![0, 1]);
        assert_eq!(geo.map.entries[0].x_end, 20);

        // Multibyte pattern with aligned multi-glyph output: internal caret
        // must use the char boundary (é = 2 bytes, boundary at 2), with exact
        // cumulative-advance x.
        let analysis = analyze("éa", Direction::Ltr);
        let m = plan_matches(
            &analysis,
            &[ReplacementRule::sequence("r", "éa", vec!['x', 'y'], false)],
        )
        .remove(0);
        assert_eq!(m.source, Span::new(0, 3));
        let geo = rule_geometry("r", m.source, &m.source_points, &[10, 7], &[10, 10]);
        let internal: Vec<_> = geo
            .carets
            .iter()
            .filter(|c| c.kind == CaretKind::Internal)
            .collect();
        assert_eq!(internal.len(), 1);
        assert_eq!(internal[0].byte_offset, 2);
        assert!(analysis.text.is_char_boundary(internal[0].byte_offset));
        assert_eq!(internal[0].x, 10);
        assert_eq!(geo.carets.last().unwrap().x, 17);
    }

    #[test]
    fn parse_rules_text_supports_both_formats() {
        let text = "# comment\nff => f\nid-ae\tæ\tae\n";
        let rules = parse_rules_text(text).unwrap();
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].pattern, "ff");
        assert!(matches!(
            rules[0].kind,
            ReplacementKind::ManyToOne { glyph: 'f' }
        ));
        assert_eq!(rules[1].id, "id-ae");
        assert_eq!(rules[1].pattern, "æ");
        assert!(matches!(rules[1].kind, ReplacementKind::OneToMany { .. }));
        assert!(parse_rules_text("no separator").is_err());
        assert!(parse_rules_text("a\tb").is_err());
    }
}
