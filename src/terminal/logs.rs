//! Color only the operator's view. Keep source IDs, timestamps and message bytes intact.

use console::{Style, style};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::fmt;

pub(super) fn print(host: &str, line: &str, timestamps: bool) {
    let host = style(host).cyan();
    let Some((source, text)) = line.strip_prefix('[').and_then(|s| s.split_once("] ")) else {
        println!("[{host}] {}", Message(line));
        return;
    };
    let source = style(source).magenta();
    if timestamps && let Some((time, body)) = text.split_once(' ') {
        println!(
            "[{host}] [{source}] {} {}",
            style(time).dim(),
            Message(body)
        );
    } else {
        println!("[{host}] [{source}] {}", Message(text));
    }
}

pub(super) fn audit(host: &str, line: &str) {
    let host = style(host).cyan();
    let Some((time, event)) = line.split_once(' ') else {
        println!("[{host}] {line}");
        return;
    };
    let time = style(time).dim();
    if let Some((origin, action)) = event.split_once(' ') {
        let outcome = match action.split_ascii_whitespace().next() {
            Some("ok") => style(action).green(),
            Some("failed") => style(action).red().bold(),
            Some("start") => style(action).cyan(),
            _ => style(action),
        };
        println!("[{host}] {time} {origin} {outcome}");
    } else {
        println!("[{host}] {time} {event}");
    }
}

// Borrow just the top-level field, not a parsed copy of the whole event. A
// nested error or a word in the message shouldn't override the logged level.
#[derive(Deserialize)]
struct Fields<'a> {
    #[serde(
        borrow,
        alias = "severity",
        alias = "severity_text",
        alias = "severityText",
        alias = "log.level",
        alias = "levelname",
        alias = "lvl"
    )]
    level: &'a RawValue,
}

fn level_style(level: &str) -> Option<Style> {
    let is = |names: &[&str]| names.iter().any(|s| level.eq_ignore_ascii_case(s));
    let style = Style::new();
    if is(&[
        "error", "err", "fatal", "panic", "crit", "critical", "alert", "emerg", "failed",
    ]) {
        Some(style.red().bright().bold())
    } else if is(&["warning", "warn", "wrn"]) {
        Some(style.yellow().bold())
    } else if is(&["info", "inf", "notice", "log", "success"]) {
        Some(style.green())
    } else if is(&["debug", "dbg"]) {
        Some(style.blue().bright())
    } else if is(&["trace", "trc"]) {
        Some(style.dim())
    } else {
        None
    }
}

fn level(text: &str) -> Option<(&str, Style)> {
    let text = text.trim_start();
    if text.starts_with('{') {
        let raw = serde_json::from_str::<Fields>(text).ok()?.level.get();
        let token = raw.trim_matches('"');
        // Pino's numeric levels are meaningful in a structured field only.
        let name = match raw {
            "10" => "trace",
            "20" => "debug",
            "30" => "info",
            "40" => "warn",
            "50" | "60" => "error",
            _ => token,
        };
        return Some((token, level_style(name)?));
    }

    // Redis writes "PID:role DD Mon YYYY HH:MM:SS.sss <level> message".
    let mut fields = text.split_ascii_whitespace();
    let first = fields.next()?;
    if let Some((pid, "C" | "M" | "S" | "X")) = first.split_once(':')
        && pid.parse::<u32>().is_ok()
        && let Some(marker) = fields.nth(4)
    {
        let name = match marker {
            "#" => "warn",
            "*" => "notice",
            "-" | "." => "debug",
            _ => return None,
        };
        return Some((marker, level_style(name)?));
    }
    if first == "control" {
        match fields.next()? {
            token @ "allowed" => return Some((token, Style::new().green())),
            token @ "rejected" => return Some((token, Style::new().red().bold())),
            _ => return None,
        }
    }

    // Allow dates, times, process IDs and logger tags before a text level.
    // Stop treating bare words as levels as soon as the message starts.
    let mut header = true;
    for field in text.split_ascii_whitespace().take(10) {
        if let Some((key, value)) = field.split_once('=') {
            if matches!(key, "level" | "lvl" | "severity" | "log.level") {
                let token = value.trim_matches(['"', '\'']);
                return Some((token, level_style(token)?));
            }
            header = false;
        } else if header {
            let token = field.trim_matches(['[', ']', '(', ')', ':', ',']);
            if let Some(style) = level_style(token) {
                return Some((token, style));
            }
            header = field.starts_with(['[', '('])
                || field.starts_with(|c: char| c.is_ascii_digit())
                || matches!(field, "UTC" | "GMT" | "-" | "|");
        }
    }
    None
}

struct Message<'a>(&'a str);

impl fmt::Display for Message<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some((token, style)) = level(self.0) else {
            return f.write_str(self.0);
        };
        // The borrowed token identifies the exact occurrence even if the same
        // word appeared earlier in a JSON string or another field.
        let start = token.as_ptr() as usize - self.0.as_ptr() as usize;
        f.write_str(&self.0[..start])?;
        style.apply_to(token).fmt(f)?;
        f.write_str(&self.0[start + token.len()..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_the_actual_level_not_message_content() {
        for (text, expected) in [
            ("[WaRn] queue is full", "WaRn"),
            ("2026-03-04T12:34:56Z INF connected", "INF"),
            ("2026-03-04 12:34:56 UTC [27] ERROR: failed", "ERROR"),
            ("ts=123 level=\"debug\" msg=error", "debug"),
            ("1:M 17 Dec 2026 07:03:04.235 * Ready", "*"),
            ("control rejected peer", "rejected"),
            (
                r#" {"msg":"café error","data":{"level":"info"},"level":"error"}"#,
                "error",
            ),
            (r#"{"severityText":"FATAL","msg":"halt"}"#, "FATAL"),
            (r#"{"level":40,"msg":"delayed"}"#, "40"),
        ] {
            let (token, _) = level(text).unwrap();
            assert_eq!(token, expected);
            let start = token.as_ptr() as usize - text.as_ptr() as usize;
            assert_eq!(start, text.rfind(expected).unwrap());
        }
    }

    #[test]
    fn unclassified_and_malformed_events_remain_verbatim() {
        for line in [
            "",
            "no error occurred",
            "error_count=3",
            "GET /info 200",
            "50 rows",
            r#"{"message":"ERROR","child":{"level":"warn"}}"#,
            r#"{"level":"error"#,
            "\x1b[33mWARN\x1b[0m already styled",
        ] {
            assert!(level(line).is_none());
            assert_eq!(Message(line).to_string(), line);
        }
    }
}
