//! Keyword highlighting: text or regex rules mapped to a line colour.
//!
//! Contract (do not change without updating `src/app.rs`):
//! - Rules are evaluated in order; the first enabled matching rule wins.
//! - `color: None` means "normal/default text colour" (no colour override).
//! - Text rules honour `case_sensitive`. Regex rules are compiled with the `regex`
//!   crate; `case_sensitive == false` adds the `(?i)` flag. Invalid patterns are
//!   rejected by `validate_rule` and ignored by `Highlighter`.

/// RGB colour for a highlighted line; `None` = default text colour.
pub type Rgb = [u8; 3];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightRule {
    pub pattern: String,
    pub is_regex: bool,
    pub case_sensitive: bool,
    /// Foreground colour for matching lines; `None` keeps the normal text colour.
    pub color: Option<Rgb>,
    pub enabled: bool,
}

impl HighlightRule {
    /// `ERROR` red, `WARN` amber, `INFO` normal, in that order.
    pub fn defaults() -> Vec<HighlightRule> {
        todo!()
    }
}

/// Default RGB values used by the built-in rules (also usable for the UI colour picker).
pub const ERROR_RGB: Rgb = [239, 83, 80];
pub const WARN_RGB: Rgb = [255, 179, 0];
pub const INFO_RGB: Option<Rgb> = None;

/// Returns `Ok(())` when the rule can never fail at match time (non-empty text, or a
/// regex that compiles), otherwise a short user-facing error message.
pub fn validate_rule(rule: &HighlightRule) -> Result<(), String> {
    let _ = rule;
    todo!()
}

/// Compiled rule set.
pub struct Highlighter {
    _private: (),
}

impl Highlighter {
    /// Compiles enabled rules; invalid regexes are skipped.
    pub fn new(rules: &[HighlightRule]) -> Highlighter {
        let _ = rules;
        todo!()
    }

    /// Highlighter for `HighlightRule::defaults()`.
    pub fn defaults() -> Highlighter {
        Highlighter::new(&HighlightRule::defaults())
    }

    /// Colour of the first enabled matching rule, or `None` when no rule matches or the
    /// matching rule wants the normal text colour.
    pub fn color_for(&self, line: &str) -> Option<Rgb> {
        let _ = line;
        todo!()
    }
}
