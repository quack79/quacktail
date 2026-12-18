// SPDX-License-Identifier: GPL-3.0-only
//! Keyword highlighting: text or regex rules mapped to a line colour.
//!
//! Contract (do not change without updating `src/app.rs`):
//! - Rules are evaluated in order; the first enabled matching rule wins.
//! - `color: None` means "normal/default text colour" (no colour override).
//! - Text rules honour `case_sensitive`. Regex rules are compiled with the `regex`
//!   crate; `case_sensitive == false` adds the `(?i)` flag. Invalid patterns are
//!   rejected by `validate_rule` and ignored by `Highlighter`.

use regex::{Regex, RegexBuilder};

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
        vec![
            HighlightRule {
                pattern: "ERROR".to_string(),
                is_regex: false,
                case_sensitive: true,
                color: Some(ERROR_RGB),
                enabled: true,
            },
            HighlightRule {
                pattern: "WARN".to_string(),
                is_regex: false,
                case_sensitive: true,
                color: Some(WARN_RGB),
                enabled: true,
            },
            HighlightRule {
                pattern: "INFO".to_string(),
                is_regex: false,
                case_sensitive: true,
                color: INFO_RGB,
                enabled: true,
            },
        ]
    }
}

/// Default RGB values used by the built-in rules (also usable for the UI colour picker).
pub const ERROR_RGB: Rgb = [239, 83, 80];
pub const WARN_RGB: Rgb = [255, 179, 0];
pub const INFO_RGB: Option<Rgb> = None;

/// Returns `Ok(())` when the rule can never fail at match time (non-empty text, or a
/// regex that compiles), otherwise a short user-facing error message.
pub fn validate_rule(rule: &HighlightRule) -> Result<(), String> {
    if rule.pattern.is_empty() {
        return Err("Pattern must not be empty".to_string());
    }
    if rule.is_regex {
        compile_regex(&rule.pattern, rule.case_sensitive)
            .map(|_| ())
            .map_err(|err| short_error(&err))
    } else {
        Ok(())
    }
}

fn compile_regex(pattern: &str, case_sensitive: bool) -> Result<Regex, regex::Error> {
    RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .build()
}

fn short_error(err: &regex::Error) -> String {
    let message = err.to_string();
    let first_line = message.lines().next().unwrap_or("Invalid regex");
    format!("Invalid regex: {first_line}")
}

enum Matcher {
    Text {
        needle: String,
        case_sensitive: bool,
    },
    Regex(Regex),
}

struct CompiledRule {
    matcher: Matcher,
    color: Option<Rgb>,
}

impl CompiledRule {
    fn matches(&self, line: &str, lower_line: &mut Option<String>) -> bool {
        match &self.matcher {
            Matcher::Text {
                needle,
                case_sensitive: true,
            } => line.contains(needle.as_str()),
            Matcher::Text {
                needle,
                case_sensitive: false,
            } => {
                let lowered = lower_line.get_or_insert_with(|| line.to_lowercase());
                lowered.contains(needle.as_str())
            }
            Matcher::Regex(regex) => regex.is_match(line),
        }
    }
}

/// Compiled rule set.
pub struct Highlighter {
    rules: Vec<CompiledRule>,
}

impl Highlighter {
    /// Compiles enabled rules; invalid regexes are skipped.
    pub fn new(rules: &[HighlightRule]) -> Highlighter {
        let compiled = rules
            .iter()
            .filter(|rule| rule.enabled && !rule.pattern.is_empty())
            .filter_map(|rule| {
                let matcher = if rule.is_regex {
                    Matcher::Regex(compile_regex(&rule.pattern, rule.case_sensitive).ok()?)
                } else if rule.case_sensitive {
                    Matcher::Text {
                        needle: rule.pattern.clone(),
                        case_sensitive: true,
                    }
                } else {
                    Matcher::Text {
                        needle: rule.pattern.to_lowercase(),
                        case_sensitive: false,
                    }
                };
                Some(CompiledRule {
                    matcher,
                    color: rule.color,
                })
            })
            .collect();
        Highlighter { rules: compiled }
    }

    /// Highlighter for `HighlightRule::defaults()`.
    pub fn defaults() -> Highlighter {
        Highlighter::new(&HighlightRule::defaults())
    }

    /// Colour of the first enabled matching rule, or `None` when no rule matches or the
    /// matching rule wants the normal text colour.
    pub fn color_for(&self, line: &str) -> Option<Rgb> {
        let mut lower_line = None;
        for rule in &self.rules {
            if rule.matches(line, &mut lower_line) {
                return rule.color;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_rule(pattern: &str, color: Option<Rgb>, case_sensitive: bool) -> HighlightRule {
        HighlightRule {
            pattern: pattern.to_string(),
            is_regex: false,
            case_sensitive,
            color,
            enabled: true,
        }
    }

    fn regex_rule(pattern: &str, color: Option<Rgb>, case_sensitive: bool) -> HighlightRule {
        HighlightRule {
            pattern: pattern.to_string(),
            is_regex: true,
            case_sensitive,
            color,
            enabled: true,
        }
    }

    #[test]
    fn defaults_have_expected_order_and_colors() {
        let rules = HighlightRule::defaults();
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[0].pattern, "ERROR");
        assert_eq!(rules[0].color, Some(ERROR_RGB));
        assert_eq!(rules[1].pattern, "WARN");
        assert_eq!(rules[1].color, Some(WARN_RGB));
        assert_eq!(rules[2].pattern, "INFO");
        assert_eq!(rules[2].color, INFO_RGB);
        for rule in &rules {
            assert!(!rule.is_regex);
            assert!(rule.case_sensitive);
            assert!(rule.enabled);
        }
    }

    #[test]
    fn defaults_priority_error_wins_over_warn() {
        let highlighter = Highlighter::defaults();
        assert_eq!(
            highlighter.color_for("ERROR something WARN"),
            Some(ERROR_RGB)
        );
        assert_eq!(highlighter.color_for("WARN then ERROR"), Some(ERROR_RGB));
        assert_eq!(highlighter.color_for("plain INFO line"), None);
        assert_eq!(highlighter.color_for("nothing noteworthy"), None);
    }

    #[test]
    fn disabled_rule_is_ignored() {
        let mut rules = HighlightRule::defaults();
        rules[0].enabled = false;
        let highlighter = Highlighter::new(&rules);
        assert_eq!(highlighter.color_for("ERROR WARN"), Some(WARN_RGB));
        assert_eq!(highlighter.color_for("ERROR only"), None);
    }

    #[test]
    fn custom_text_and_regex_rules() {
        let rules = vec![
            text_rule("needle", Some([1, 2, 3]), true),
            regex_rule(r"id=\d+", Some([4, 5, 6]), true),
        ];
        let highlighter = Highlighter::new(&rules);
        assert_eq!(highlighter.color_for("a needle here"), Some([1, 2, 3]));
        assert_eq!(highlighter.color_for("request id=42 done"), Some([4, 5, 6]));
        assert_eq!(highlighter.color_for("no matches"), None);
    }

    #[test]
    fn case_sensitivity_both_ways() {
        let sensitive = Highlighter::new(&[text_rule("Error", Some(ERROR_RGB), true)]);
        assert_eq!(sensitive.color_for("Error here"), Some(ERROR_RGB));
        assert_eq!(sensitive.color_for("error here"), None);

        let insensitive = Highlighter::new(&[text_rule("Error", Some(ERROR_RGB), false)]);
        assert_eq!(insensitive.color_for("ERROR here"), Some(ERROR_RGB));
        assert_eq!(insensitive.color_for("error here"), Some(ERROR_RGB));
        assert_eq!(insensitive.color_for("Error here"), Some(ERROR_RGB));

        let regex_sensitive = Highlighter::new(&[regex_rule("Err+", Some(ERROR_RGB), true)]);
        assert_eq!(regex_sensitive.color_for("Err here"), Some(ERROR_RGB));
        assert_eq!(regex_sensitive.color_for("err here"), None);

        let regex_insensitive = Highlighter::new(&[regex_rule("Err+", Some(ERROR_RGB), false)]);
        assert_eq!(regex_insensitive.color_for("ERR here"), Some(ERROR_RGB));
    }

    #[test]
    fn non_ascii_case_insensitive_text_rule() {
        let highlighter = Highlighter::new(&[text_rule("CAFÉ", Some(WARN_RGB), false)]);
        assert_eq!(highlighter.color_for("un café ici"), Some(WARN_RGB));
    }

    #[test]
    fn invalid_regex_is_skipped_by_highlighter_and_rejected_by_validate() {
        let bad = regex_rule(r"([unclosed", Some(ERROR_RGB), true);
        assert!(validate_rule(&bad).is_err());
        let good = text_rule("good", Some(WARN_RGB), true);
        let highlighter = Highlighter::new(&[bad, good]);
        assert_eq!(highlighter.color_for("good line"), Some(WARN_RGB));
    }

    #[test]
    fn empty_pattern_is_rejected_and_skipped() {
        let empty_text = text_rule("", Some(ERROR_RGB), true);
        assert!(validate_rule(&empty_text).is_err());
        let empty_regex = regex_rule("", Some(ERROR_RGB), true);
        assert!(validate_rule(&empty_regex).is_err());
        let highlighter = Highlighter::new(&[empty_text, empty_regex]);
        assert_eq!(highlighter.color_for("anything"), None);
        assert!(validate_rule(&text_rule("x", None, true)).is_ok());
        assert!(validate_rule(&regex_rule(r"\d+", None, false)).is_ok());
    }

    #[test]
    fn first_match_wins_even_with_normal_color() {
        let rules = vec![
            text_rule("skip", None, true),
            text_rule("skip", Some(ERROR_RGB), true),
        ];
        let highlighter = Highlighter::new(&rules);
        assert_eq!(highlighter.color_for("skip this"), None);

        let rules = vec![
            text_rule("warn", Some(WARN_RGB), true),
            text_rule("warn", Some(ERROR_RGB), true),
        ];
        let highlighter = Highlighter::new(&rules);
        assert_eq!(highlighter.color_for("warn"), Some(WARN_RGB));
    }

    #[test]
    fn case_insensitive_text_rule_shares_lowercase_buffer() {
        let rules = vec![
            text_rule("first", None, false),
            text_rule("second", Some(WARN_RGB), false),
        ];
        let highlighter = Highlighter::new(&rules);
        assert_eq!(highlighter.color_for("FIRST and SECOND"), None);
        assert_eq!(highlighter.color_for("SECOND only"), Some(WARN_RGB));
    }
}
