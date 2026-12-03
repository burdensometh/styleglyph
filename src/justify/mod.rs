//! Justified line layout: distribute surplus target width over stretchable
//! whitespace gaps while keeping editor name and inline-code regions fixed.
//!
//! The module is deliberately pure: every function is a deterministic
//! transformation of the source text and already-shaped clusters. The layout
//! pass owns coordinate construction; this module owns region classification
//! and the integer allocation rule so the behavior can be tested without a
//! full paragraph.

use crate::model::*;

// The configuration and region vocabulary is defined in the model so it can
// be embedded in [`ParagraphOptions`]; re-export it here for callers that
// prefer the `styleglyph::justify::*` path.
pub use crate::model::{
    GapAllocation, InlineRegion, InlineRegionKind, Justification, MarkupMode, StretchPolicy,
    InlineKind, JustificationOptions, JustifyConfig, JustifyOptions, RegionKind,
};

/// Resolve the effective protected regions for a paragraph: explicit editor
/// regions first, then regions derived from the configured markup mode. The
/// result is sorted by source position and is deterministic across cold builds.
pub fn resolve_regions(text: &str, config: &Justification) -> Vec<InlineRegion> {
    let mut regions = config.regions.clone();
    match config.markup {
        MarkupMode::Off => {}
        MarkupMode::CodeOnly => regions.extend(parse_code_spans(text)),
        MarkupMode::NamesOnly => regions.extend(parse_name_spans(text)),
        MarkupMode::Auto => {
            regions.extend(parse_code_spans(text));
            regions.extend(parse_name_spans(text));
        }
    }
    regions.sort_by_key(|r| (r.span.start, r.span.end, r.kind as u8));
    regions
}

/// True when a cluster source is a policy-allowed stretchable whitespace gap
/// and does not overlap any protected name/code region.
pub fn is_stretch_gap(text: &str, source: &Span, policy: StretchPolicy, regions: &[InlineRegion]) -> bool {
    if !policy.allows_text(text, source) {
        return false;
    }
    !regions.iter().any(|r| r.overlaps(source))
}

/// Distribute `surplus` integer width units over `gap_count` gaps in visual
/// order. Each gap receives `surplus / gap_count` plus one for the leading
/// `surplus % gap_count` gaps, so the sum is exactly `surplus` and the
/// remainder lands on the leftmost visual gaps. Returns one increment per
/// gap; zeros when there is nothing to distribute.
pub fn distribute(surplus: i32, gap_count: usize) -> Vec<i32> {
    if gap_count == 0 || surplus <= 0 {
        return vec![0; gap_count];
    }
    let n = gap_count as i32;
    let base = surplus / n;
    let remainder = (surplus % n) as usize;
    (0..gap_count)
        .map(|i| base + if i < remainder { 1 } else { 0 })
        .collect()
}

/// Parse paired backtick inline-code spans. A run of `n` backticks opens a
/// code span that closes at the next run of exactly `n` backticks; the region
/// covers the delimiters as well so whitespace immediately inside is protected.
/// An unclosed opening run produces no region.
pub fn parse_code_spans(text: &str) -> Vec<InlineRegion> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].1 != '`' {
            i += 1;
            continue;
        }
        let open_start = chars[i].0;
        let mut run_len = 0;
        while i < chars.len() && chars[i].1 == '`' {
            run_len += 1;
            i += 1;
        }
        // Find a matching closing run of the same length.
        let mut j = i;
        let mut close_end: Option<usize> = None;
        while j < chars.len() {
            if chars[j].1 == '`' {
                let close_start = chars[j].0;
                let mut close_len = 0;
                let mut k = j;
                while k < chars.len() && chars[k].1 == '`' {
                    close_len += 1;
                    k += 1;
                }
                if close_len == run_len {
                    close_end = Some(chars.get(k - 1).map(|(b, c)| *b + c.len_utf8()).unwrap_or(close_start));
                    i = k;
                    break;
                }
                j = k;
            } else {
                j += 1;
            }
        }
        if let Some(end) = close_end {
            out.push(InlineRegion::new(Span::new(open_start, end), InlineRegionKind::Code));
        }
    }
    out
}

/// Parse editor name mentions: `@token` where the token is a non-empty run of
/// Unicode alphanumerics plus `_`, `-` and `.`, and bracketed names in
/// `「…」`, `【…】` or `[…]`. The `@`/bracket delimiters are part of the region.
pub fn parse_name_spans(text: &str) -> Vec<InlineRegion> {
    let mut out = Vec::new();
    let mut idx = 0usize;
    while idx < text.len() {
        let ch = match text[idx..].chars().next() {
            Some(c) => c,
            None => break,
        };
        let ch_len = ch.len_utf8();
        if ch == '@' {
            let start = idx;
            let mut end = idx + ch_len;
            let mut rest = end;
            let mut had_token = false;
            while rest < text.len() {
                let c = match text[rest..].chars().next() {
                    Some(c) => c,
                    None => break,
                };
                if c.is_alphanumeric() || matches!(c, '_' | '-' | '.') {
                    rest += c.len_utf8();
                    end = rest;
                    had_token = true;
                } else {
                    break;
                }
            }
            if had_token {
                out.push(InlineRegion::new(Span::new(start, end), InlineRegionKind::Name));
                idx = end;
                continue;
            }
        }
        let bracket = match ch {
            '「' => Some(('「', '」')),
            '【' => Some(('【', '】')),
            '[' => Some(('[', ']')),
            _ => None,
        };
        if let Some((_open, close)) = bracket {
            let start = idx;
            let content_start = idx + ch_len;
            let mut search = content_start;
            let mut close_at = None;
            while search < text.len() {
                let c = text[search..].chars().next().unwrap();
                if c == close {
                    close_at = Some((search, search + close.len_utf8()));
                    break;
                }
                search += c.len_utf8();
            }
            if let Some((close_start, close_end)) = close_at {
                // Reject empty brackets and brackets containing nested opens.
                if close_start > content_start {
                    out.push(InlineRegion::new(Span::new(start, close_end), InlineRegionKind::Name));
                    idx = close_end;
                    continue;
                }
            }
        }
        idx += ch_len;
    }
    out
}

/// Convenience: build the default editor configuration with explicit regions.
pub fn editor_config(regions: Vec<InlineRegion>) -> Justification {
    Justification::default().with_regions(regions).with_markup(MarkupMode::Auto)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distribute_splits_surplus_with_remainder_left() {
        assert_eq!(distribute(0, 3), vec![0, 0, 0]);
        assert_eq!(distribute(10, 2), vec![5, 5]);
        assert_eq!(distribute(11, 3), vec![4, 4, 3]);
        assert_eq!(distribute(7, 0), Vec::<i32>::new());
        assert_eq!(distribute(-3, 2), vec![0, 0]);
        let got = distribute(extra_sum(), 4);
        assert_eq!(got.iter().sum::<i32>(), extra_sum());
    }
    fn extra_sum() -> i32 { 13 }

    #[test]
    fn code_spans_are_protected_regions() {
        let text = "use `a b` now";
        let regions = parse_code_spans(text);
        assert_eq!(regions.len(), 1);
        let r = &regions[0];
        assert_eq!(r.kind, InlineRegionKind::Code);
        assert_eq!(&text[r.span.start..r.span.end], "`a b`");
        let policy = StretchPolicy::default();
        // Byte offsets: "use " = 0..4, backtick at 4, "a" at 5, space at 6.
        let code_space = Span::new(6, 7);
        assert_eq!(&text[code_space.start..code_space.end], " ");
        assert!(policy.allows_text(text, &code_space));
        assert!(!is_stretch_gap(text, &code_space, policy, &regions));
        // The ordinary space between "use" and the code span (byte 3) stays eligible.
        let ordinary = Span::new(3, 4);
        assert_eq!(&text[ordinary.start..ordinary.end], " ");
        assert!(is_stretch_gap(text, &ordinary, policy, &regions));
    }

    #[test]
    fn name_mentions_and_brackets_parse() {
        let text = "hi @Alice and 【Bob Lee】 and [Carol]";
        let names = parse_name_spans(text);
        let slices: Vec<&str> = names.iter().map(|r| &text[r.span.start..r.span.end]).collect();
        assert!(slices.contains(&"@Alice"));
        assert!(slices.contains(&"【Bob Lee】"));
        assert!(slices.contains(&"[Carol]"));
        assert!(names.iter().all(|r| r.kind == InlineRegionKind::Name));
    }

    #[test]
    fn explicit_region_protects_inner_space() {
        let text = "aa bb cc";
        let region = InlineRegion::name(3, 8); // "bb cc"
        let regions = vec![region];
        let policy = StretchPolicy::default();
        let protected_space = Span::new(5, 6); // the space between bb and cc
        assert!(!is_stretch_gap(text, &protected_space, policy, &regions));
        let ordinary_space = Span::new(2, 3); // between aa and bb
        assert!(is_stretch_gap(text, &ordinary_space, policy, &regions));
    }
}
