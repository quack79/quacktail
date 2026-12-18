// SPDX-License-Identifier: GPL-3.0-only
//! Keyword highlighting: ordered rules over log lines.
//!
//! The rule model is [`crate::config::KeywordRule`] so rules serialize directly
//! into `ViewConfig::keywords` / `ViewDefaults::keywords` and sessions.
//!
//! Contract for the view (F12R):
//! - Rules are evaluated in order; the first matching rule with text colouring
//!   enabled decides the colours. Alert and hit-counter flags are collected
//!   from every matching rule.
//! - `spans(line)` returns the coloured ranges of a keyword-only rule, with
//!   byte offsets into `line` and adjacent/overlapping matches merged.
//! - `line_style(line)` returns whole-line colours and the left-edge marker.
//! - `highlight(line)` computes both in one pass for the row cache.
//! - `color_for(line)` is the legacy whole-line text colour helper.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

use regex::{Regex, RegexBuilder};

use crate::config::{HexColor, KeywordRule};

/// RGB colour used by the highlighter/UI.
pub type Rgb = [u8; 3];

/// Default RGB values used by the built-in rules.
pub const ERROR_RGB: Rgb = [239, 83, 80];
pub const WARN_RGB: Rgb = [255, 179, 0];
pub const INFO_RGB: Option<Rgb> = None;
/// Marker colour for alert rules that set no explicit colour.
pub const ALERT_RGB: Rgb = [239, 83, 80];

/// Built-in rules for new views (also the default `ViewDefaults::keywords`).
///
/// `ERROR` red, `WARN` amber, `INFO` normal, in that order, colouring the whole
/// line's text; all other colouring flags stay off.
pub fn default_rules() -> Vec<KeywordRule> {
    vec![
        KeywordRule {
            keyword: "ERROR".to_string(),
            match_case_sensitive: true,
            text_coloring: Some(true),
            whole_line: Some(true),
            text_color: Some(HexColor::new(ERROR_RGB)),
            alert_highlight: Some(false),
            ..KeywordRule::default()
        },
        KeywordRule {
            keyword: "WARN".to_string(),
            match_case_sensitive: true,
            text_coloring: Some(true),
            whole_line: Some(true),
            text_color: Some(HexColor::new(WARN_RGB)),
            alert_highlight: Some(false),
            ..KeywordRule::default()
        },
        KeywordRule {
            keyword: "INFO".to_string(),
            match_case_sensitive: true,
            text_coloring: Some(true),
            whole_line: Some(true),
            text_color: INFO_RGB.map(HexColor::new),
            alert_highlight: Some(false),
            ..KeywordRule::default()
        },
    ]
}

impl Default for Highlighter {
    fn default() -> Self {
        Highlighter::defaults()
    }
}

/// A coloured byte range inside a line, produced by a keyword-only rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    /// Byte range into the line text.
    pub range: Range<usize>,
    /// Foreground colour for the span; `None` keeps the normal text colour
    /// (unless `background` forces a contrasting colour, in which case it is
    /// resolved here).
    pub text_color: Option<Rgb>,
    /// Span background colour.
    pub background: Option<Rgb>,
}

/// Whole-line style: background/text colour and the left-edge marker block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineStyle {
    pub text_color: Option<Rgb>,
    pub background: Option<Rgb>,
    /// Colour block drawn at the left edge of a matching line.
    pub marker: Option<Rgb>,
}

/// Counters/alert flags for a line (new-line tracking uses these).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineActivity {
    pub hit_counter: bool,
    pub alert: bool,
}

/// Everything the view needs for one row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HighlightedLine {
    pub spans: Vec<Span>,
    pub style: LineStyle,
    pub hit_counter: bool,
    pub alert: bool,
}

/// Returns `Ok(())` when the rule can never fail at match time (non-empty
/// keyword, or a regex that compiles), otherwise a short user-facing message.
pub fn validate_rule(rule: &KeywordRule) -> Result<(), String> {
    if rule.keyword.is_empty() {
        return Err("Keyword must not be empty".to_string());
    }
    if rule.match_regular_expression {
        compile_rule_regex(&rule.keyword, rule.match_case_sensitive)
            .map(|_| ())
            .map_err(|err| short_error(&err))
    } else {
        Ok(())
    }
}

fn compile_rule_regex(pattern: &str, case_sensitive: bool) -> Result<Regex, regex::Error> {
    RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .build()
}

fn compile_text_regex(text: &str, case_sensitive: bool) -> Result<Regex, regex::Error> {
    RegexBuilder::new(&regex::escape(text))
        .case_insensitive(!case_sensitive)
        .build()
}

fn short_error(err: &regex::Error) -> String {
    let message = err.to_string();
    let first_line = message.lines().next().unwrap_or("Invalid regex");
    format!("Invalid regex: {first_line}")
}

/// Black or white, whichever contrasts with `background` (same brightness
/// formula as the C# `GetContrastColor`).
pub fn contrast_color(background: Rgb) -> Rgb {
    let brightness = (u32::from(background[0]) * 299
        + u32::from(background[1]) * 587
        + u32::from(background[2]) * 114)
        / 1000;
    if brightness > 128 {
        [0, 0, 0]
    } else {
        [255, 255, 255]
    }
}

#[derive(Clone)]
struct CompiledRule {
    regex: Regex,
    text_coloring: bool,
    whole_line: bool,
    text_color: Option<Rgb>,
    background: Option<Rgb>,
    hit_counter: bool,
    alert: bool,
}

impl CompiledRule {
    fn compile(rule: &KeywordRule) -> Option<CompiledRule> {
        if rule.keyword.is_empty() {
            return None;
        }
        let regex = if rule.match_regular_expression {
            compile_rule_regex(&rule.keyword, rule.match_case_sensitive).ok()?
        } else {
            compile_text_regex(&rule.keyword, rule.match_case_sensitive).ok()?
        };
        Some(CompiledRule {
            regex,
            text_coloring: rule.text_coloring_enabled(),
            whole_line: rule.whole_line_enabled(),
            text_color: rule.text_color.map(HexColor::rgb),
            background: rule.background_color.map(HexColor::rgb),
            hit_counter: rule.log_hit_counter,
            alert: rule.alert_highlight_enabled(),
        })
    }

    fn matches(&self, line: &str) -> bool {
        self.regex.is_match(line)
    }
}

/// Compiled rule set for one view.
#[derive(Clone)]
pub struct Highlighter {
    rules: Vec<CompiledRule>,
    activity_signature: u64,
}

fn rule_activity_signature(rules: &[KeywordRule]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for rule in rules {
        rule.keyword.hash(&mut hasher);
        rule.match_regular_expression.hash(&mut hasher);
        rule.match_case_sensitive.hash(&mut hasher);
        rule.log_hit_counter.hash(&mut hasher);
        rule.alert_highlight.hash(&mut hasher);
    }
    hasher.finish()
}

impl Highlighter {
    /// Compiles rules in order; empty keywords and invalid regexes are skipped
    /// (the dialog rejects them before saving).
    pub fn new(rules: &[KeywordRule]) -> Highlighter {
        Highlighter {
            rules: rules.iter().filter_map(CompiledRule::compile).collect(),
            activity_signature: rule_activity_signature(rules),
        }
    }

    /// Highlighter for [`default_rules`].
    pub fn defaults() -> Highlighter {
        Highlighter::new(&default_rules())
    }

    /// Evaluates the rules once for a line: spans, line style and activity.
    pub fn highlight(&self, line: &str) -> HighlightedLine {
        let mut out = HighlightedLine::default();
        let mut coloring: Option<&CompiledRule> = None;
        for rule in &self.rules {
            if !rule.matches(line) {
                continue;
            }
            out.hit_counter |= rule.hit_counter;
            out.alert |= rule.alert;
            if coloring.is_none() && rule.text_coloring {
                coloring = Some(rule);
            }
        }
        let Some(rule) = coloring else {
            return out;
        };
        let base_marker = rule.background.or(rule.text_color);
        if rule.whole_line {
            let text_color = match rule.text_color {
                Some(color) => Some(color),
                None => rule.background.map(contrast_color),
            };
            out.style = LineStyle {
                text_color,
                background: rule.background,
                marker: base_marker,
            };
            return out;
        }

        let text_color = match rule.text_color {
            Some(color) => Some(color),
            None => rule.background.map(contrast_color),
        };
        out.style = LineStyle {
            text_color: None,
            background: None,
            marker: base_marker,
        };
        for found in rule.regex.find_iter(line) {
            push_span(
                &mut out.spans,
                Span {
                    range: found.range(),
                    text_color,
                    background: rule.background,
                },
            );
        }
        out
    }

    /// Coloured spans of a keyword-only rule (empty for a whole-line rule).
    pub fn spans(&self, line: &str) -> Vec<Span> {
        self.highlight(line).spans
    }

    /// Whole-line style and left-edge marker for a line.
    pub fn line_style(&self, line: &str) -> LineStyle {
        self.highlight(line).style
    }

    /// Hit-counter/alert flags for a line; true when any matching rule asks for
    /// them (matching rules are merged, as in C# `MatchesKeyword`).
    pub fn activity(&self, line: &str) -> LineActivity {
        let mut activity = LineActivity::default();
        for rule in &self.rules {
            if !rule.matches(line) {
                continue;
            }
            activity.hit_counter |= rule.hit_counter;
            activity.alert |= rule.alert;
        }
        activity
    }

    /// Whether any rule matches the line (used by go-to-highlight navigation).
    pub fn matches_any(&self, line: &str) -> bool {
        self.rules.iter().any(|rule| rule.matches(line))
    }

    /// Whether any rule asks for a window-title hit counter.
    pub fn has_hit_counter(&self) -> bool {
        self.rules.iter().any(|rule| rule.hit_counter)
    }

    /// Whether any rule asks for an alert highlight.
    pub fn has_alert(&self) -> bool {
        self.rules.iter().any(|rule| rule.alert)
    }

    /// Whether any rule asks for hit-counter or alert activity tracking. When
    /// this is false appended lines never need to be decoded for activity.
    pub fn has_activity_rules(&self) -> bool {
        self.has_hit_counter() || self.has_alert()
    }

    pub(crate) fn activity_signature(&self) -> u64 {
        self.activity_signature
    }

    /// Legacy helper: whole-line foreground colour from the first matching
    /// colouring rule, or `None` when no rule matches or the line keeps the
    /// default text colour.
    pub fn color_for(&self, line: &str) -> Option<Rgb> {
        self.line_style(line).text_color
    }
}

/// Spans of every non-overlapping occurrence of `keyword` in `line`, merged
/// when adjacent, with the given colours. Empty keyword yields no spans.
pub fn keyword_spans(
    line: &str,
    keyword: &str,
    case_sensitive: bool,
    text_color: Option<Rgb>,
    background: Option<Rgb>,
) -> Vec<Span> {
    if keyword.is_empty() {
        return Vec::new();
    }
    let Ok(regex) = compile_text_regex(keyword, case_sensitive) else {
        return Vec::new();
    };
    let mut spans = Vec::new();
    for found in regex.find_iter(line) {
        push_span(
            &mut spans,
            Span {
                range: found.range(),
                text_color,
                background,
            },
        );
    }
    spans
}

/// Outcome of one [`ActivityTracker::sync`] over appended lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ActivityUpdate {
    /// Current total hits after this sync.
    pub hits: u32,
    /// Whether at least one appended line incremented the hit counter.
    pub counted: bool,
    /// Whether at least one appended line matched an alert rule.
    pub alert: bool,
    /// The baseline was reset (initial load, indexing finished, reload or
    /// truncation) and no old lines were counted.
    pub reset: bool,
}

/// Lines evaluated synchronously per call (and per background worker chunk).
const ACTIVITY_CHUNK_LINES: usize = 1024;

/// Appended ranges larger than this are matched on a background thread so
/// catching up after Pause or an offline period never blocks the UI frame.
const ACTIVITY_BACKGROUND_LINES: usize = 4096;

struct ActivityJob {
    generation: u64,
    start: usize,
    signature: u64,
    cancel: Arc<AtomicBool>,
    receiver: Receiver<ActivityJobResult>,
}

struct ActivityJobResult {
    lines_processed: usize,
    counted: usize,
    alert: bool,
}

/// Tracks appended lines of one view for hit counters and alert markers.
///
/// The initial load is never counted: a baseline is recorded at open and
/// refreshed without counting when indexing finishes or the file is reloaded
/// (rotation/truncation). Later appends are matched against the rules and
/// increment the counter at most once per line (merged matching rules, as in C#
/// `MatchesKeyword`). Large catch-up ranges are scanned in bounded chunks on a
/// background worker (discarded when the log generation changes), and views
/// with no counter/alert rules skip appended-line decoding entirely.
#[derive(Default)]
pub struct ActivityTracker {
    baseline: Option<(u64, usize)>,
    hits: u32,
    job: Option<ActivityJob>,
}

fn scan_activity_chunked(
    reader: &mut crate::engine::LogFile,
    highlighter: &Highlighter,
    start: usize,
    target: usize,
    cancel: &AtomicBool,
) -> ActivityJobResult {
    let mut cursor = start;
    let mut counted = 0usize;
    let mut alert = false;
    while cursor < target {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let chunk = (target - cursor).min(ACTIVITY_CHUNK_LINES);
        let lines = reader.lines(cursor, chunk);
        if lines.is_empty() {
            break;
        }
        let got = lines.len();
        for line in &lines {
            let activity = highlighter.activity(line);
            if activity.hit_counter {
                counted += 1;
            }
            alert |= activity.alert;
        }
        cursor += got;
    }
    ActivityJobResult {
        lines_processed: cursor.saturating_sub(start),
        counted,
        alert,
    }
}

impl ActivityTracker {
    /// Creates a tracker whose baseline is `line_count` at `generation`.
    pub fn new(generation: u64, line_count: usize) -> Self {
        Self {
            baseline: Some((generation, line_count)),
            hits: 0,
            job: None,
        }
    }

    pub fn hits(&self) -> u32 {
        self.hits
    }

    /// Whether a background activity scan is still running.
    pub fn is_busy(&self) -> bool {
        self.job.is_some()
    }

    /// Resets the counter and baseline without counting anything.
    pub fn reset(&mut self) {
        self.discard_job();
        self.baseline = None;
        self.hits = 0;
    }

    fn discard_job(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Syncs against `log` after polling it. `reset_baseline` is true while the
    /// file is still indexing or right when indexing finishes (the initial
    /// load must not count), and also discards old hits.
    pub fn sync(
        &mut self,
        highlighter: &Highlighter,
        log: &mut crate::engine::LogFile,
        reload_generation: u64,
        reset_baseline: bool,
    ) -> ActivityUpdate {
        let line_count = log.line_count();
        if reset_baseline {
            self.discard_job();
            self.baseline = Some((reload_generation, line_count));
            self.hits = 0;
            return ActivityUpdate {
                reset: true,
                ..ActivityUpdate::default()
            };
        }
        let Some((baseline_generation, baseline_lines)) = self.baseline else {
            self.discard_job();
            self.baseline = Some((reload_generation, line_count));
            return ActivityUpdate {
                hits: self.hits,
                reset: true,
                ..ActivityUpdate::default()
            };
        };
        if baseline_generation != reload_generation || line_count < baseline_lines {
            self.discard_job();
            self.baseline = Some((reload_generation, line_count));
            self.hits = 0;
            return ActivityUpdate {
                reset: true,
                ..ActivityUpdate::default()
            };
        }

        let signature = highlighter.activity_signature();
        if self.job.as_ref().is_some_and(|job| {
            job.generation != reload_generation
                || job.signature != signature
                || job.start < baseline_lines
        }) {
            self.discard_job();
        }
        if let Some(job) = self.job.as_ref() {
            match job.receiver.try_recv() {
                Ok(result) => {
                    let job = self.job.take().expect("job was checked above");
                    self.hits = self
                        .hits
                        .saturating_add(u32::try_from(result.counted).unwrap_or(u32::MAX));
                    let processed = result.lines_processed;
                    self.baseline = Some((reload_generation, job.start.saturating_add(processed)));
                    return ActivityUpdate {
                        hits: self.hits,
                        counted: result.counted > 0,
                        alert: result.alert,
                        reset: false,
                    };
                }
                Err(TryRecvError::Empty) => {
                    return ActivityUpdate {
                        hits: self.hits,
                        reset: false,
                        ..ActivityUpdate::default()
                    };
                }
                Err(TryRecvError::Disconnected) => {
                    self.discard_job();
                    return ActivityUpdate {
                        hits: self.hits,
                        reset: false,
                        ..ActivityUpdate::default()
                    };
                }
            }
        }

        if !highlighter.has_activity_rules() {
            self.baseline = Some((reload_generation, line_count));
            return ActivityUpdate {
                hits: self.hits,
                ..ActivityUpdate::default()
            };
        }
        if line_count == baseline_lines {
            return ActivityUpdate {
                hits: self.hits,
                ..ActivityUpdate::default()
            };
        }

        let count = line_count - baseline_lines;
        if count > ACTIVITY_BACKGROUND_LINES {
            if let Ok(mut reader) = log.clone_for_search() {
                let highlighter = highlighter.clone();
                let cancel = Arc::new(AtomicBool::new(false));
                let worker_cancel = Arc::clone(&cancel);
                let (sender, receiver) = mpsc::channel();
                let start = baseline_lines;
                let target = line_count;
                let spawn = std::thread::Builder::new()
                    .name("quacktail-activity".to_owned())
                    .spawn(move || {
                        let result = scan_activity_chunked(
                            &mut reader,
                            &highlighter,
                            start,
                            target,
                            &worker_cancel,
                        );
                        let _ = sender.send(result);
                    });
                if spawn.is_ok() {
                    self.job = Some(ActivityJob {
                        generation: reload_generation,
                        start: baseline_lines,
                        signature,
                        cancel,
                        receiver,
                    });
                    return ActivityUpdate {
                        hits: self.hits,
                        reset: false,
                        ..ActivityUpdate::default()
                    };
                }
            }
        }

        let mut cursor = baseline_lines;
        let mut counted = false;
        let mut alert = false;
        while cursor < line_count {
            let chunk = (line_count - cursor).min(ACTIVITY_CHUNK_LINES);
            let lines = log.lines(cursor, chunk);
            if lines.is_empty() {
                break;
            }
            for line in &lines {
                let activity = highlighter.activity(line);
                if activity.hit_counter {
                    counted = true;
                    self.hits = self.hits.saturating_add(1);
                }
                alert |= activity.alert;
            }
            cursor += lines.len();
            self.baseline = Some((reload_generation, cursor));
        }
        ActivityUpdate {
            hits: self.hits,
            counted,
            alert,
            reset: false,
        }
    }
}

/// Whether `line` contains `text` (optionally case-sensitive).
pub fn contains_keyword(line: &str, text: &str, case_sensitive: bool) -> bool {
    if text.is_empty() {
        return false;
    }
    if case_sensitive {
        line.contains(text)
    } else {
        line.to_lowercase().contains(&text.to_lowercase())
    }
}

/// Appends `span`, merging it with the previous span when they touch or
/// overlap and share the same colours.
fn push_span(spans: &mut Vec<Span>, span: Span) {
    if let Some(last) = spans.last_mut() {
        if span.range.start <= last.range.end
            && span.text_color == last.text_color
            && span.background == last.background
        {
            last.range.end = last.range.end.max(span.range.end);
            return;
        }
    }
    spans.push(span);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HexColor;

    fn text_rule(keyword: &str) -> KeywordRule {
        KeywordRule {
            keyword: keyword.to_string(),
            match_case_sensitive: true,
            text_coloring: Some(true),
            whole_line: Some(true),
            text_color: Some(HexColor::new(ERROR_RGB)),
            alert_highlight: Some(false),
            ..KeywordRule::default()
        }
    }

    #[test]
    fn default_rules_order_and_colors() {
        let rules = default_rules();
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[0].keyword, "ERROR");
        assert_eq!(rules[0].text_color, Some(HexColor::new(ERROR_RGB)));
        assert_eq!(rules[1].keyword, "WARN");
        assert_eq!(rules[1].text_color, Some(HexColor::new(WARN_RGB)));
        assert_eq!(rules[2].keyword, "INFO");
        assert_eq!(rules[2].text_color, None);
        let highlighter = Highlighter::defaults();
        assert_eq!(
            highlighter.highlight("ERROR something WARN").style,
            LineStyle {
                text_color: Some(ERROR_RGB),
                marker: Some(ERROR_RGB),
                ..LineStyle::default()
            }
        );
        assert_eq!(
            highlighter.highlight("WARN only").style.text_color,
            Some(WARN_RGB)
        );
        assert_eq!(
            highlighter.highlight("plain INFO line").style.text_color,
            None
        );
        // INFO still matches (stops later rules) even though it has no colour.
        assert!(highlighter
            .highlight("plain INFO line")
            .style
            .marker
            .is_none());
        assert_eq!(highlighter.color_for("nothing noteworthy"), None);
    }

    #[test]
    fn keyword_only_coloring_produces_spans() {
        let rule = KeywordRule {
            keyword: "needle".into(),
            match_case_sensitive: true,
            text_coloring: Some(true),
            whole_line: Some(false),
            text_color: Some(HexColor::new([1, 2, 3])),
            background_color: Some(HexColor::new([10, 20, 30])),
            alert_highlight: Some(false),
            ..KeywordRule::default()
        };
        let highlighter = Highlighter::new(&[rule]);
        let hit = highlighter.highlight("a needle here");
        assert_eq!(
            hit.spans,
            vec![Span {
                range: 2..8,
                text_color: Some([1, 2, 3]),
                background: Some([10, 20, 30]),
            }]
        );
        assert!(hit.style.text_color.is_none());
        assert_eq!(hit.style.marker, Some([10, 20, 30]));
        assert_eq!(highlighter.spans("no match"), vec![]);
    }

    #[test]
    fn span_merging_joins_adjacent_and_overlapping_matches() {
        let rule = KeywordRule {
            keyword: "aa".into(),
            match_case_sensitive: true,
            text_coloring: Some(true),
            whole_line: Some(false),
            text_color: Some(HexColor::new([0, 0, 0])),
            background_color: Some(HexColor::new([255, 255, 255])),
            alert_highlight: Some(false),
            ..KeywordRule::default()
        };
        let highlighter = Highlighter::new(&[rule]);
        // "aaaa" yields adjacent matches [0,2) and [2,4) which merge to [0,4).
        let spans = highlighter.spans("aaaa");
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].range, 0..4);
        // Separate matches stay separate.
        let spans = highlighter.spans("aa aa");
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].range, 0..2);
        assert_eq!(spans[1].range, 3..5);
    }

    #[test]
    fn regex_rule_spans_and_case() {
        let rule = KeywordRule {
            keyword: r"id=(\d+)".into(),
            match_regular_expression: true,
            match_case_sensitive: true,
            text_coloring: Some(true),
            whole_line: Some(false),
            background_color: Some(HexColor::new([0, 0, 0])),
            alert_highlight: Some(false),
            ..KeywordRule::default()
        };
        let highlighter = Highlighter::new(&[rule]);
        let spans = highlighter.spans("request id=42 done id=7");
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].range, 8..13);
        assert_eq!(spans[1].range, 19..23);
        // Background with no explicit text colour resolves to white contrast.
        assert_eq!(spans[0].text_color, Some([255, 255, 255]));
        assert_eq!(highlighter.spans("ID=42"), vec![]);
    }

    #[test]
    fn rule_order_first_matching_coloring_rule_wins() {
        let first = text_rule("warn");
        let mut second = text_rule("warn");
        second.text_color = Some(HexColor::new(WARN_RGB));
        let highlighter = Highlighter::new(&[first, second.clone()]);
        assert_eq!(highlighter.line_style("warn").text_color, Some(ERROR_RGB));

        // A rule with text colouring off does not stop a later colouring rule.
        let mut quiet = text_rule("warn");
        quiet.text_coloring = Some(false);
        let highlighter = Highlighter::new(&[quiet, second]);
        assert_eq!(highlighter.line_style("warn").text_color, Some(WARN_RGB));
    }

    #[test]
    fn matching_rules_merge_activity_flags() {
        let color_only = text_rule("ERROR");
        let counter = KeywordRule {
            keyword: "ERROR".into(),
            match_case_sensitive: true,
            text_coloring: Some(false),
            log_hit_counter: true,
            alert_highlight: Some(false),
            ..KeywordRule::default()
        };
        let alert = KeywordRule {
            keyword: "boom".into(),
            text_coloring: Some(false),
            alert_highlight: Some(true),
            ..KeywordRule::default()
        };
        let highlighter = Highlighter::new(&[color_only, counter, alert]);
        let activity = highlighter.activity("ERROR boom");
        assert!(activity.hit_counter);
        assert!(activity.alert);
        let activity = highlighter.activity("ERROR only");
        assert!(activity.hit_counter);
        assert!(!activity.alert);
        let activity = highlighter.activity("boom only");
        assert!(!activity.hit_counter);
        assert!(activity.alert);
        let hit = highlighter.highlight("ERROR boom");
        assert!(hit.hit_counter && hit.alert);
        assert_eq!(hit.style.text_color, Some(ERROR_RGB));
        assert!(highlighter.matches_any("boom"));
        assert!(!highlighter.matches_any("plain"));
    }

    #[test]
    fn case_sensitivity_both_ways() {
        let sensitive = Highlighter::new(&[text_rule("Error")]);
        assert_eq!(
            sensitive.line_style("Error here").text_color,
            Some(ERROR_RGB)
        );
        assert_eq!(sensitive.line_style("error here").text_color, None);

        let mut insensitive_rule = text_rule("Error");
        insensitive_rule.match_case_sensitive = false;
        let insensitive = Highlighter::new(&[insensitive_rule]);
        assert_eq!(
            insensitive.line_style("ERROR here").text_color,
            Some(ERROR_RGB)
        );
        assert_eq!(
            insensitive.line_style("error here").text_color,
            Some(ERROR_RGB)
        );
        assert_eq!(
            insensitive.line_style("Error here").text_color,
            Some(ERROR_RGB)
        );
    }

    #[test]
    fn non_ascii_case_insensitive_spans_keep_byte_offsets() {
        let rule = KeywordRule {
            keyword: "CAFÉ".into(),
            match_case_sensitive: false,
            text_coloring: Some(true),
            whole_line: Some(false),
            background_color: Some(HexColor::new([0, 0, 0])),
            alert_highlight: Some(false),
            ..KeywordRule::default()
        };
        let highlighter = Highlighter::new(&[rule]);
        let line = "un café ici";
        let spans = highlighter.spans(line);
        assert_eq!(spans.len(), 1);
        assert_eq!(&line[spans[0].range.clone()], "café");
    }

    #[test]
    fn whole_line_background_resolves_contrast_text() {
        let rule = KeywordRule {
            keyword: "dark".into(),
            match_case_sensitive: true,
            text_coloring: Some(true),
            whole_line: Some(true),
            text_color: None,
            background_color: Some(HexColor::new([0, 0, 0])),
            alert_highlight: Some(false),
            ..KeywordRule::default()
        };
        let highlighter = Highlighter::new(&[rule]);
        let style = highlighter.line_style("dark line");
        assert_eq!(style.background, Some([0, 0, 0]));
        assert_eq!(style.text_color, Some([255, 255, 255]));
        assert_eq!(style.marker, Some([0, 0, 0]));
        assert_eq!(highlighter.spans("dark line"), vec![]);
    }

    #[test]
    fn invalid_regex_is_skipped_by_highlighter_and_rejected_by_validate() {
        let bad = KeywordRule {
            keyword: "([unclosed".into(),
            match_regular_expression: true,
            text_coloring: Some(true),
            whole_line: Some(true),
            text_color: Some(HexColor::new(ERROR_RGB)),
            alert_highlight: Some(false),
            ..KeywordRule::default()
        };
        assert!(validate_rule(&bad).is_err());
        let good = text_rule("good");
        let highlighter = Highlighter::new(&[bad, good]);
        assert_eq!(
            highlighter.line_style("good line").text_color,
            Some(ERROR_RGB)
        );
        let valid_regex = KeywordRule {
            keyword: r"\d+".into(),
            match_regular_expression: true,
            ..KeywordRule::default()
        };
        assert!(validate_rule(&valid_regex).is_ok());
    }

    #[test]
    fn empty_keyword_is_rejected_and_skipped() {
        let empty = KeywordRule {
            keyword: String::new(),
            text_coloring: Some(true),
            whole_line: Some(true),
            ..KeywordRule::default()
        };
        assert!(validate_rule(&empty).is_err());
        let highlighter = Highlighter::new(&[empty]);
        assert!(highlighter.line_style("anything").text_color.is_none());
        assert!(validate_rule(&text_rule("x")).is_ok());
    }

    #[test]
    fn hit_counter_rule_with_default_text_coloring_off() {
        let rule = KeywordRule {
            keyword: "BANG".into(),
            log_hit_counter: true,
            ..KeywordRule::default()
        };
        // Neither text colouring nor alert defaults on for a counter rule.
        assert!(!rule.text_coloring_enabled());
        assert!(!rule.alert_highlight_enabled());
        let highlighter = Highlighter::new(&[rule]);
        let hit = highlighter.highlight("BANG");
        assert!(hit.hit_counter);
        assert!(!hit.alert);
        assert_eq!(hit.style, LineStyle::default());
    }

    #[test]
    fn activity_tracker_counts_only_appended_lines() {
        use crate::config::KeywordRule;
        use std::fs;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "quacktail_activity_test_{}_{}",
            std::process::id(),
            id
        ));
        fs::create_dir_all(&dir).unwrap();
        let path: PathBuf = dir.join("activity.log");
        fs::write(&path, "ERROR old\nplain\n").unwrap();
        let mut log = crate::engine::LogFile::open(&path).unwrap();
        let highlighter = Highlighter::new(&[
            KeywordRule {
                keyword: "ERROR".into(),
                log_hit_counter: true,
                alert_highlight: Some(true),
                ..KeywordRule::default()
            },
            KeywordRule {
                keyword: "BANG".into(),
                log_hit_counter: true,
                text_coloring: Some(false),
                alert_highlight: Some(false),
                ..KeywordRule::default()
            },
        ]);
        assert!(highlighter.has_hit_counter());
        assert!(highlighter.has_alert());
        let generation = log.reload_generation();
        let mut tracker = ActivityTracker::new(generation, log.line_count());
        let update = tracker.sync(&highlighter, &mut log, generation, false);
        assert_eq!(update.hits, 0);
        assert!(!update.counted);
        assert!(!update.alert);
        assert_eq!(
            tracker.sync(&highlighter, &mut log, generation, false).hits,
            0
        );

        // Append one line matching both rules: one increment (rules merge).
        {
            use std::io::Write;
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            writeln!(file, "ERROR BANG").unwrap();
        }
        log.poll();
        let update = tracker.sync(&highlighter, &mut log, generation, false);
        assert!(update.counted);
        assert!(update.alert);
        assert_eq!(update.hits, 1);
        assert_eq!(tracker.hits(), 1);

        // Append a plain line: no change.
        {
            use std::io::Write;
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            writeln!(file, "still plain").unwrap();
        }
        log.poll();
        let update = tracker.sync(&highlighter, &mut log, generation, false);
        assert!(!update.counted);
        assert!(!update.alert);
        assert_eq!(update.hits, 1);

        // Append alert-only line (counter rule text coloring off still counts).
        {
            use std::io::Write;
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            writeln!(file, "BANG").unwrap();
        }
        log.poll();
        let update = tracker.sync(&highlighter, &mut log, generation, false);
        assert!(update.counted);
        assert_eq!(update.hits, 2);

        // Reset baseline (initial load / rotation): hits clear without counting.
        let update = tracker.sync(&highlighter, &mut log, generation + 1, true);
        assert!(update.reset);
        assert_eq!(update.hits, 0);
        assert_eq!(tracker.hits(), 0);

        // Truncation: generation change or shorter file resets and counts none.
        tracker.baseline = Some((generation + 1, 100));
        let update = tracker.sync(&highlighter, &mut log, generation + 1, false);
        assert!(update.reset);
        assert_eq!(update.hits, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn contrast_color_threshold() {
        assert_eq!(contrast_color([255, 255, 255]), [0, 0, 0]);
        assert_eq!(contrast_color([0, 0, 0]), [255, 255, 255]);
        assert_eq!(contrast_color(ERROR_RGB), [0, 0, 0]);
        assert_eq!(contrast_color(WARN_RGB), [0, 0, 0]);
    }

    #[test]
    fn activity_sync_skips_reading_when_no_activity_rules() {
        use std::fs;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "quacktail_activity_skip_{}_{}",
            std::process::id(),
            id
        ));
        fs::create_dir_all(&dir).unwrap();
        let path: PathBuf = dir.join("skip.log");
        fs::write(&path, "ERROR one\nplain\n").unwrap();

        let highlighter = Highlighter::defaults();
        assert!(!highlighter.has_activity_rules());
        let mut log = crate::engine::LogFile::open(&path).unwrap();
        let generation = log.reload_generation();
        let mut tracker = ActivityTracker::new(generation, 0);

        // Truncate the file behind the reader's back: the tracker must update
        // its baseline from the line count without decoding appended lines.
        drop(
            fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&path)
                .unwrap(),
        );

        let update = tracker.sync(&highlighter, &mut log, generation, false);
        assert!(!update.counted);
        assert!(!update.alert);
        assert!(!update.reset);
        assert!(!tracker.is_busy());
        assert_eq!(tracker.baseline, Some((generation, 2)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn activity_large_catch_up_runs_in_background_and_counts_all_lines() {
        use crate::config::KeywordRule;
        use std::fs;
        use std::io::Write as _;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{Duration, Instant};
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "quacktail_activity_bg_{}_{}",
            std::process::id(),
            id
        ));
        fs::create_dir_all(&dir).unwrap();
        let path: PathBuf = dir.join("large.log");
        let total = 60_000usize;
        let mut content = String::with_capacity(total * 12);
        for i in 0..total {
            if i % 100 == 0 {
                content.push_str("ERROR boom\n");
            } else {
                content.push_str("plain line\n");
            }
        }
        fs::write(&path, &content).unwrap();

        let highlighter = Highlighter::new(&[KeywordRule {
            keyword: "ERROR".into(),
            log_hit_counter: true,
            alert_highlight: Some(true),
            ..KeywordRule::default()
        }]);
        assert!(highlighter.has_activity_rules());
        let mut log = crate::engine::LogFile::open(&path).unwrap();
        let generation = log.reload_generation();
        let mut tracker = ActivityTracker::new(generation, 0);

        let first = tracker.sync(&highlighter, &mut log, generation, false);
        assert!(
            !first.counted,
            "large catch-up must not block the first sync"
        );
        assert_eq!(first.hits, 0);
        assert!(tracker.is_busy());

        let deadline = Instant::now() + Duration::from_secs(10);
        let update = loop {
            let update = tracker.sync(&highlighter, &mut log, generation, false);
            if !tracker.is_busy() {
                break update;
            }
            assert!(
                Instant::now() < deadline,
                "background activity scan timed out"
            );
            std::thread::sleep(Duration::from_millis(1));
        };
        let expected = total.div_ceil(100);
        assert!(update.counted);
        assert!(update.alert);
        assert_eq!(update.hits, expected as u32);
        assert_eq!(tracker.hits(), expected as u32);
        assert_eq!(tracker.baseline, Some((generation, total)));

        // New large appends start another background job; a baseline reset
        // discards it without letting its counts leak into the new generation.
        {
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            for _ in 0..20_000 {
                writeln!(file, "ERROR new").unwrap();
            }
        }
        assert!(log.poll());
        let started = tracker.sync(&highlighter, &mut log, generation, false);
        assert_eq!(started.hits, expected as u32);
        assert!(tracker.is_busy());
        let reset = tracker.sync(&highlighter, &mut log, generation, true);
        assert!(reset.reset);
        assert!(!tracker.is_busy());
        assert_eq!(tracker.hits(), 0);
        std::thread::sleep(Duration::from_millis(20));
        let after = tracker.sync(&highlighter, &mut log, generation, false);
        assert_eq!(after.hits, 0);
        assert!(!after.counted);
        let _ = fs::remove_dir_all(&dir);
    }
}
