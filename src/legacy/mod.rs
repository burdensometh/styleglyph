//! Legacy v1 mixed-layout snapshots.
//!
//! The old artifact stores exactly four things: the original logical text, the
//! paragraph base direction, the wrapping width and a sequence of byte-offset
//! runs (`start:end:Script:direction`). It has no glyph or geometry tables, so
//! the preserved "old viewing result" is the ordered byte-run segmentation
//! itself. This module parses and validates that format strictly, keeps the old
//! view usable after a new-layout migration, and provides legacy selection that
//! copies the same logical original bytes.

use std::fs;
use std::path::{Path, PathBuf};

use crate::model::*;

/// Magic header of every `legacy-v1` snapshot.
pub const LEGACY_MAGIC: &str = "STYLEGLYPH/1";

/// One run as recorded by the old version: UTF-8 byte span plus the script and
/// direction the old analyzer assigned to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyRun {
    pub source: Span,
    pub script: Script,
    pub direction: Direction,
}

impl LegacyRun {
    /// The exact original-text slice covered by this old run.
    pub fn slice<'a>(&self, text: &'a str) -> &'a str {
        &text[self.source.start..self.source.end]
    }
}

/// A parsed and validated `legacy-v1` snapshot. All run boundaries are verified
/// to lie on UTF-8 character boundaries and the runs form one non-overlapping
/// partition of [`LegacySnapshot::text`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacySnapshot {
    pub format: u32,
    pub text: String,
    pub direction: Direction,
    pub width: i32,
    pub runs: Vec<LegacyRun>,
    /// Source path when loaded from disk; `None` when parsed from a string.
    pub source_path: Option<PathBuf>,
    /// Stable content fingerprint (`leg1-<fnv1a64>`) used as the retry key.
    pub fingerprint: String,
}

impl LegacySnapshot {
    /// Parse an in-memory snapshot document. The document is fully validated;
    /// any boundary cutting a multibyte character or any overlapping run is
    /// rejected with [`EngineError`].
    pub fn parse(input: &str) -> Result<Self, EngineError> {
        parse_snapshot(input, None)
    }

    /// Read and parse a snapshot file. The file is only ever read; migration
    /// never rewrites the old artifact, so an interrupted conversion can always
    /// be retried against the same path.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, EngineError> {
        let path = path.as_ref();
        let bytes = fs::read(path).map_err(|e| {
            EngineError::Io(format!(
                "cannot read legacy snapshot {}: {e}",
                path.display()
            ))
        })?;
        let text = std::str::from_utf8(&bytes).map_err(|e| {
            EngineError::LegacyFormat(format!(
                "legacy snapshot {} is not valid UTF-8: {e}",
                path.display()
            ))
        })?;
        parse_snapshot(text, Some(path.to_path_buf()))
    }

    /// Options that reproduce the old paragraph parameters: only direction and
    /// width are recorded by v1, so the remaining fields take the engine
    /// defaults (compact 16px line height, matching the product-flow samples).
    pub fn options(&self) -> ParagraphOptions {
        ParagraphOptions {
            direction: self.direction,
            width: self.width,
            line_height: 16,
            ..ParagraphOptions::default()
        }
    }

    /// Serialize back to the canonical v1 line format. This is deterministic
    /// and round-trips through [`LegacySnapshot::parse`].
    pub fn to_v1_string(&self) -> String {
        let dir = direction_token(self.direction);
        let runs = self
            .runs
            .iter()
            .map(|r| {
                format!(
                    "{}:{}:{:?}:{}",
                    r.source.start,
                    r.source.end,
                    r.script,
                    direction_token(r.direction)
                )
            })
            .collect::<Vec<_>>()
            .join(";");
        format!(
            "{LEGACY_MAGIC}\ndirection={dir}\nwidth={}\ntext={}\nruns={runs}\n",
            self.width, self.text
        )
    }
}

/// Parse an in-memory legacy snapshot document. Alias for
/// [`LegacySnapshot::parse`] with the module-level task vocabulary.
pub fn parse_legacy_snapshot(input: &str) -> Result<LegacySnapshot, EngineError> {
    LegacySnapshot::parse(input)
}

/// Load and validate a legacy snapshot file. Alias for [`LegacySnapshot::load`].
pub fn load_legacy_snapshot(path: impl AsRef<Path>) -> Result<LegacySnapshot, EngineError> {
    LegacySnapshot::load(path)
}

/// Select a byte range in legacy coordinates. Alias for [`select_range`].
pub fn select(
    snapshot: &LegacySnapshot,
    start: usize,
    end: usize,
) -> Result<LegacySelection, EngineError> {
    select_range(snapshot, start, end)
}

/// Result of a selection performed entirely in legacy coordinates. The copied
/// text is always a slice of the original snapshot text — never a visual
/// reordering or a recomputed run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacySelection {
    pub source: Span,
    pub copied: String,
    /// Indices of old runs touched by the selection, in file (logical) order.
    pub run_indices: Vec<usize>,
}

/// Select the original byte range `[start, end)` in a legacy snapshot.
/// Reversed endpoints are normalized; both endpoints must be legal UTF-8
/// boundaries, mirroring the authoritative byte-offset invariant of the new
/// engine.
pub fn select_range(
    snapshot: &LegacySnapshot,
    start: usize,
    end: usize,
) -> Result<LegacySelection, EngineError> {
    crate::text::validate_boundary(&snapshot.text, start)?;
    crate::text::validate_boundary(&snapshot.text, end)?;
    let (a, b) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    let wanted = Span::new(a, b);
    let run_indices = snapshot
        .runs
        .iter()
        .enumerate()
        .filter(|(_, run)| run.source.intersects(wanted))
        .map(|(i, _)| i)
        .collect();
    let copied = snapshot.text[a..b].to_owned();
    Ok(LegacySelection {
        source: wanted,
        copied,
        run_indices,
    })
}

/// Select exactly one recorded old run and copy its original slice.
pub fn select_run(
    snapshot: &LegacySnapshot,
    run_index: usize,
) -> Result<LegacySelection, EngineError> {
    let run = snapshot.runs.get(run_index).ok_or_else(|| {
        EngineError::Parse(format!(
            "legacy run index {run_index} out of range ({} runs)",
            snapshot.runs.len()
        ))
    })?;
    select_range(snapshot, run.source.start, run.source.end)
}

/// Render the preserved old viewing result as deterministic text: the v1
/// parameters followed by each old run's byte span, attributes and原文 slice.
pub fn render_view(snapshot: &LegacySnapshot) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "legacy v1 view: direction={} width={} text_bytes={} runs={}\n",
        direction_token(snapshot.direction),
        snapshot.width,
        snapshot.text.len(),
        snapshot.runs.len()
    ));
    for (i, run) in snapshot.runs.iter().enumerate() {
        let slice = run.slice(&snapshot.text);
        out.push_str(&format!(
            "  old-run #{i}: {}..{} script={:?} direction={} text={:?}\n",
            run.source.start,
            run.source.end,
            run.script,
            direction_token(run.direction),
            slice
        ));
    }
    out
}

/// Stable FNV-1a 64-bit fingerprint of raw artifact bytes.
pub fn content_fingerprint(bytes: &[u8]) -> String {
    let mut h = 14_695_981_039_346_656_03u64;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(1_099_511_628_211);
    }
    format!("leg1-{h:016x}")
}

fn direction_token(direction: Direction) -> &'static str {
    match direction {
        Direction::Ltr => "ltr",
        Direction::Rtl => "rtl",
        Direction::Neutral => "neutral",
    }
}

fn parse_direction_token(token: &str) -> Result<Direction, EngineError> {
    match token.trim().to_ascii_lowercase().as_str() {
        "ltr" | "left-to-right" => Ok(Direction::Ltr),
        "rtl" | "right-to-left" => Ok(Direction::Rtl),
        "neutral" | "auto" => Ok(Direction::Neutral),
        other => Err(EngineError::LegacyFormat(format!(
            "unknown legacy direction {other:?} (expected ltr|rtl|neutral)"
        ))),
    }
}

fn parse_script_token(token: &str) -> Result<Script, EngineError> {
    let t = token.trim();
    let canonical = match t {
        "Latin" => Script::Latin,
        "Arabic" => Script::Arabic,
        "Hebrew" => Script::Hebrew,
        "Cyrillic" => Script::Cyrillic,
        "Greek" => Script::Greek,
        "Han" => Script::Han,
        "Hiragana" => Script::Hiragana,
        "Katakana" => Script::Katakana,
        "Devanagari" => Script::Devanagari,
        "Thai" => Script::Thai,
        "Common" => Script::Common,
        "Inherited" => Script::Inherited,
        "Unknown" => Script::Unknown,
        _ => match t.to_ascii_lowercase().as_str() {
            "latin" => Script::Latin,
            "arabic" => Script::Arabic,
            "hebrew" => Script::Hebrew,
            "cyrillic" => Script::Cyrillic,
            "greek" => Script::Greek,
            "han" | "cjk" => Script::Han,
            "hiragana" => Script::Hiragana,
            "katakana" => Script::Katakana,
            "devanagari" => Script::Devanagari,
            "thai" => Script::Thai,
            "common" => Script::Common,
            "inherited" => Script::Inherited,
            "unknown" => Script::Unknown,
            other => {
                return Err(EngineError::LegacyFormat(format!(
                    "unknown legacy script {other:?}"
                )))
            }
        },
    };
    Ok(canonical)
}

fn parse_run_entry(entry: &str) -> Result<LegacyRun, EngineError> {
    let parts: Vec<&str> = entry.split(':').collect();
    if parts.len() != 4 {
        return Err(EngineError::LegacyFormat(format!(
            "legacy run {entry:?} must be start:end:script:direction (got {} colon fields)",
            parts.len()
        )));
    }
    let start = parts[0]
        .trim()
        .parse::<usize>()
        .map_err(|_| EngineError::LegacyFormat(format!("invalid run start {:?}", parts[0])))?;
    let end = parts[1]
        .trim()
        .parse::<usize>()
        .map_err(|_| EngineError::LegacyFormat(format!("invalid run end {:?}", parts[1])))?;
    let script = parse_script_token(parts[2])?;
    let direction = parse_direction_token(parts[3])?;
    Ok(LegacyRun {
        source: Span::new(start, end),
        script,
        direction,
    })
}

/// Validate the structural invariants of an old run partition. The two rejection
/// classes called out by the migration contract are enforced explicitly:
/// boundaries inside a multibyte UTF-8 sequence and overlapping old spans.
pub fn validate_legacy_runs(text: &str, runs: &[LegacyRun]) -> Result<(), EngineError> {
    for (i, run) in runs.iter().enumerate() {
        if !text.is_char_boundary(run.source.start) {
            return Err(EngineError::InvalidUtf8Boundary(run.source.start));
        }
        if !text.is_char_boundary(run.source.end) {
            return Err(EngineError::InvalidUtf8Boundary(run.source.end));
        }
        if run.source.start > run.source.end {
            return Err(EngineError::InvalidRange(run.source.clone()));
        }
        if run.source.start == run.source.end {
            return Err(EngineError::LegacyFormat(format!(
                "legacy run #{i} has an empty span {}",
                run.source
            )));
        }
    }
    let mut cursor = 0usize;
    for (i, run) in runs.iter().enumerate() {
        if run.source.start < cursor {
            return Err(EngineError::LegacyOverlap(format!(
                "legacy run #{i} {} overlaps the preceding boundary at byte {cursor}",
                run.source
            )));
        }
        if run.source.start > cursor {
            return Err(EngineError::LegacyFormat(format!(
                "legacy run #{i} starts at byte {} but the previous run ends at {cursor}; the old runs leave an uncovered gap",
                run.source.start
            )));
        }
        cursor = run.source.end;
    }
    if cursor != text.len() {
        return Err(EngineError::LegacyFormat(format!(
            "legacy runs partition {cursor} bytes but the text has {} bytes",
            text.len()
        )));
    }
    Ok(())
}

fn parse_snapshot(
    input: &str,
    source_path: Option<PathBuf>,
) -> Result<LegacySnapshot, EngineError> {
    let mut format = 0u32;
    let mut text: Option<String> = None;
    let mut direction: Option<Direction> = None;
    let mut width: Option<i32> = None;
    let mut run_spec: Option<String> = None;
    let mut seen: Vec<&'static str> = Vec::new();

    for (line_no, raw_line) in input.lines().enumerate() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if format == 0 {
            if line == LEGACY_MAGIC {
                format = 1;
                continue;
            }
            return Err(EngineError::LegacyFormat(format!(
                "line {}: first line must be {LEGACY_MAGIC}, found {line:?}",
                line_no + 1
            )));
        }
        let (key, value) = line.split_once('=').ok_or_else(|| {
            EngineError::LegacyFormat(format!("line {} is not key=value: {line:?}", line_no + 1))
        })?;
        match key {
            "direction" => {
                if seen.contains(&"direction") {
                    return Err(EngineError::LegacyFormat(
                        "duplicate direction field".into(),
                    ));
                }
                direction = Some(parse_direction_token(value)?);
                seen.push("direction");
            }
            "width" => {
                if seen.contains(&"width") {
                    return Err(EngineError::LegacyFormat("duplicate width field".into()));
                }
                let w = value
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| EngineError::LegacyFormat(format!("invalid width {value:?}")))?;
                if w <= 0 {
                    return Err(EngineError::InvalidWidth);
                }
                width = Some(w);
                seen.push("width");
            }
            "text" => {
                if seen.contains(&"text") {
                    return Err(EngineError::LegacyFormat("duplicate text field".into()));
                }
                // The text value is verbatim: it may contain spaces and '='.
                text = Some(value.to_owned());
                seen.push("text");
            }
            "runs" => {
                if seen.contains(&"runs") {
                    return Err(EngineError::LegacyFormat("duplicate runs field".into()));
                }
                run_spec = Some(value.to_owned());
                seen.push("runs");
            }
            other => {
                return Err(EngineError::LegacyFormat(format!(
                    "unknown legacy field {other:?}"
                )))
            }
        }
    }

    let text =
        text.ok_or_else(|| EngineError::LegacyFormat("missing required text= field".into()))?;
    let direction = direction
        .ok_or_else(|| EngineError::LegacyFormat("missing required direction= field".into()))?;
    let width =
        width.ok_or_else(|| EngineError::LegacyFormat("missing required width= field".into()))?;
    let run_spec =
        run_spec.ok_or_else(|| EngineError::LegacyFormat("missing required runs= field".into()))?;

    let mut runs = Vec::new();
    if !run_spec.trim().is_empty() {
        for entry in run_spec.split(';') {
            if entry.trim().is_empty() {
                return Err(EngineError::LegacyFormat(
                    "empty run entry in runs= list".into(),
                ));
            }
            runs.push(parse_run_entry(entry)?);
        }
    }
    validate_legacy_runs(&text, &runs)?;

    Ok(LegacySnapshot {
        format,
        fingerprint: content_fingerprint(input.as_bytes()),
        text,
        direction,
        width,
        runs,
        source_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../../samples/legacy-v1.snapshot");

    #[test]
    fn sample_snapshot_fields_and_runs() {
        let snap = LegacySnapshot::parse(SAMPLE).unwrap();
        assert_eq!(snap.format, 1);
        assert_eq!(snap.text, "office العربية 中文");
        assert_eq!(snap.direction, Direction::Ltr);
        assert_eq!(snap.width, 72);
        assert_eq!(snap.runs.len(), 5);
        assert_eq!(snap.runs[0].source, Span::new(0, 6));
        assert_eq!(snap.runs[0].script, Script::Latin);
        assert_eq!(snap.runs[0].direction, Direction::Ltr);
        assert_eq!(snap.runs[2].source, Span::new(7, 21));
        assert_eq!(snap.runs[2].script, Script::Arabic);
        assert_eq!(snap.runs[2].direction, Direction::Rtl);
        assert_eq!(snap.runs[4].source, Span::new(22, 28));
        assert_eq!(snap.runs[4].script, Script::Han);
        assert_eq!(snap.runs[4].slice(&snap.text), "中文");
    }

    #[test]
    fn canonical_serialization_round_trips() {
        let snap = LegacySnapshot::parse(SAMPLE).unwrap();
        let again = LegacySnapshot::parse(&snap.to_v1_string()).unwrap();
        assert_eq!(again.text, snap.text);
        assert_eq!(again.direction, snap.direction);
        assert_eq!(again.width, snap.width);
        assert_eq!(again.runs, snap.runs);
    }

    #[test]
    fn boundary_cutting_multibyte_is_rejected() {
        let bad =
            "STYLEGLYPH/1\ndirection=ltr\nwidth=72\ntext=éx\nruns=0:1:Latin:ltr;1:2:Latin:ltr\n";
        // Byte 1 is the continuation byte of 'é' (bytes 0..2).
        let err = LegacySnapshot::parse(bad).unwrap_err();
        assert!(
            matches!(err, EngineError::InvalidUtf8Boundary(1)),
            "got {err:?}"
        );

        let cut_han =
            "STYLEGLYPH/1\ndirection=ltr\nwidth=72\ntext=中文\nruns=0:2:Han:ltr;2:6:Han:ltr\n";
        let err = LegacySnapshot::parse(cut_han).unwrap_err();
        assert!(
            matches!(err, EngineError::InvalidUtf8Boundary(2)),
            "got {err:?}"
        );
    }

    #[test]
    fn overlapping_runs_are_rejected() {
        let overlap = "STYLEGLYPH/1\ndirection=ltr\nwidth=72\ntext=abcdef\nruns=0:4:Latin:ltr;3:6:Latin:ltr\n";
        let err = LegacySnapshot::parse(overlap).unwrap_err();
        assert!(matches!(err, EngineError::LegacyOverlap(_)), "got {err:?}");

        let duplicate =
            "STYLEGLYPH/1\ndirection=ltr\nwidth=72\ntext=ab\nruns=0:2:Latin:ltr;0:2:Latin:ltr\n";
        assert!(matches!(
            LegacySnapshot::parse(duplicate),
            Err(EngineError::LegacyOverlap(_))
        ));
    }

    #[test]
    fn malformed_documents_are_rejected() {
        let cases = [
            "WRONG/1\ndirection=ltr\nwidth=72\ntext=a\nruns=0:1:Latin:ltr\n",
            "STYLEGLYPH/1\ndirection=ttb\nwidth=72\ntext=a\nruns=0:1:Latin:ltr\n",
            "STYLEGLYPH/1\ndirection=ltr\nwidth=0\ntext=a\nruns=0:1:Latin:ltr\n",
            "STYLEGLYPH/1\ndirection=ltr\nwidth=72\ntext=a\nruns=0:1:Bogus:ltr\n",
            "STYLEGLYPH/1\ndirection=ltr\nwidth=72\ntext=a\nruns=0:1:Latin\n",
            "STYLEGLYPH/1\ndirection=ltr\nwidth=72\ntext=a\nruns=\n",
            "STYLEGLYPH/1\ndirection=ltr\nwidth=72\ntext=ab\nruns=0:1:Latin:ltr\n",
            "STYLEGLYPH/1\ndirection=ltr\nwidth=72\ntext=a\nruns=0:1:Latin:ltr\nunknown=1\n",
        ];
        for (i, doc) in cases.iter().enumerate() {
            assert!(
                LegacySnapshot::parse(doc).is_err(),
                "case {i} should be rejected"
            );
        }
    }

    #[test]
    fn legacy_selection_copies_logical_slice() {
        let snap = LegacySnapshot::parse(SAMPLE).unwrap();
        let arabic = select_run(&snap, 2).unwrap();
        assert_eq!(arabic.copied, "العربية");
        assert_eq!(arabic.source, Span::new(7, 21));
        let across = select_range(&snap, 6, 22).unwrap();
        assert_eq!(across.copied, " العربية ");
        assert_eq!(across.run_indices, vec![1, 2, 3]);
        let whole = select_range(&snap, snap.text.len(), 0).unwrap();
        assert_eq!(whole.copied, snap.text);
        // Byte 8 is a continuation byte inside the first Arabic character
        // (bytes 7..9), so a legacy selection endpoint there is rejected.
        assert!(matches!(
            select_range(&snap, 7, 8),
            Err(EngineError::InvalidUtf8Boundary(8))
        ));
    }

    #[test]
    fn legacy_selection_rejects_continuation_boundary() {
        let snap = LegacySnapshot::parse(
            "STYLEGLYPH/1\ndirection=ltr\nwidth=10\ntext=éx\nruns=0:2:Latin:ltr;2:3:Latin:ltr\n",
        )
        .unwrap();
        assert!(matches!(
            select_range(&snap, 1, 3),
            Err(EngineError::InvalidUtf8Boundary(1))
        ));
    }
}
