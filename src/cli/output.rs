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
        println!("{}", board::render_detail(detail));
        Ok(())
    }
}

pub fn print_pretty_json<T: Serialize>(value: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}
