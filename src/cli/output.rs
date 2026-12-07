//! Terminal formatting, brand-aligned ANSI styling, and JSON output helpers (ADR 0019).

use crate::{
    board::{self, Detail, Row},
    cli_config::ColorPreference,
};
use anyhow::Result;
use serde::Serialize;
use std::io::IsTerminal;

#[derive(Debug, Clone, Copy)]
pub struct Printer {
    pub json: bool,
    pub color: bool,
}

impl Printer {
    pub fn resolve(json: bool, no_color_flag: bool, pref: ColorPreference) -> Self {
        let color =
            if json || no_color_flag || std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
            {
                false
            } else {
                match pref {
                    ColorPreference::Always => true,
                    ColorPreference::Never => false,
                    ColorPreference::Auto => std::io::stdout().is_terminal(),
                }
            };
        Self { json, color }
    }

    pub fn print_json<T: Serialize>(&self, value: &T) -> Result<()> {
        println!("{}", serde_json::to_string_pretty(value)?);
        Ok(())
    }

    pub fn orange(&self, text: &str) -> String {
        if self.color {
            format!("\x1b[38;2;255;117;79m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn teal(&self, text: &str) -> String {
        if self.color {
            format!("\x1b[38;2;102;216;206m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn muted(&self, text: &str) -> String {
        if self.color {
            format!("\x1b[90m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn red(&self, text: &str) -> String {
        if self.color {
            format!("\x1b[31m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn bold(&self, text: &str) -> String {
        if self.color {
            format!("\x1b[1m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn print_board(&self, rows: &[Row]) -> Result<()> {
        if self.json {
            return self.print_json(&rows);
        }
        println!("{}", board::render_table(rows));
        Ok(())
    }

    pub fn print_detail(&self, detail: &Detail) -> Result<()> {
        if self.json {
            return self.print_json(&detail);
        }
        println!("{}", self.format_detail(detail));
        Ok(())
    }

    pub fn format_detail(&self, detail: &Detail) -> String {
        let mut out = board::render_detail(detail);
        let (process_verdict, verification_verdict) = match detail.attempts.last() {
            Some(last) => {
                let outcome = last.outcome.as_deref().unwrap_or(detail.status.as_str());
                let proc_str = if outcome.contains("verification") || outcome == "awaiting_review" {
                    "exited (see attempt outcome)".to_string()
                } else {
                    outcome.to_string()
                };
                let ver_str = match detail.status.as_str() {
                    "awaiting_review" | "accepted" | "rejected" => "passed".to_string(),
                    _ if outcome.contains("verification") || outcome.contains("verify") => {
                        format!("failed ({outcome})")
                    }
                    "verifying" => "in_progress".to_string(),
                    _ => "not_passed / pending".to_string(),
                };
                (proc_str, ver_str)
            }
            None => ("not_run".to_string(), "not_run".to_string()),
        };
        let review_verdict = match detail.accepted {
            Some(true) => format!(
                "accepted by {}",
                detail.reviewer.as_deref().unwrap_or("operator")
            ),
            Some(false) => format!(
                "rejected by {}",
                detail.reviewer.as_deref().unwrap_or("operator")
            ),
            None => "pending".to_string(),
        };
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!(
            "{}\n  process:      {}\n  verification: {}\n  review:       {}\n",
            self.bold("verdicts:"),
            process_verdict,
            if verification_verdict == "passed" {
                self.teal(&verification_verdict)
            } else {
                verification_verdict
            },
            if detail.accepted == Some(true) {
                self.teal(&review_verdict)
            } else if detail.accepted == Some(false) {
                self.red(&review_verdict)
            } else {
                self.orange(&review_verdict)
            }
        ));
        out
    }

    pub fn format_diff_line(&self, line: &str) -> String {
        if line.starts_with("diff --git") || line.starts_with("+++ ") || line.starts_with("--- ") {
            self.bold(line)
        } else if line.starts_with("@@") {
            self.orange(line)
        } else if line.starts_with('+') {
            self.teal(line)
        } else if line.starts_with('-') {
            self.red(line)
        } else {
            line.to_string()
        }
    }

    pub fn format_diff(&self, diff: &str) -> String {
        diff.lines()
            .map(|line| self.format_diff_line(line))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub fn print_pretty_json<T: Serialize>(value: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_formatting_respects_color_toggle() {
        let colored = Printer {
            json: false,
            color: true,
        };
        assert!(colored.format_diff_line("+added").contains("\x1b["));
        assert!(colored.format_diff_line("-removed").contains("\x1b["));
        assert!(colored.format_diff_line("@@ -1 +1 @@").contains("\x1b["));
        assert!(colored.format_diff_line("+++ b/file").contains("\x1b["));

        let plain = Printer::resolve(false, true, ColorPreference::Always);
        assert!(!plain.color);
        assert_eq!(plain.format_diff_line("+added"), "+added");
        assert_eq!(plain.format_diff_line("-removed"), "-removed");
        assert_eq!(plain.format_diff_line("@@ -1 +1 @@"), "@@ -1 +1 @@");
        assert_eq!(plain.format_diff_line(" context"), " context");
    }
}
