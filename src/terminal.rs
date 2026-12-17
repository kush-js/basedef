//! Human-only terminal presentation. Keep the wire protocol and captured records plain.

mod logs;

use crate::{
    report::{self, Row},
    rpc::Request,
};
use clap::builder::styling::{AnsiColor, Styles};
use console::{Term, style};
use indicatif::{ProgressBar, ProgressStyle};
use std::{
    env, fmt,
    io::{self, IsTerminal},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

static TTY: LazyLock<bool> = LazyLock::new(|| {
    io::stdout().is_terminal()
        && io::stderr().is_terminal()
        && env::var_os("CI").is_none()
        && env::var_os("NO_COLOR").is_none()
        && !console::is_dumb()
        && console::colors_enabled()
        && console::colors_enabled_stderr()
});
// A command runs one phase at a time. Host messages can arrive concurrently
// within it; suspend only the live line, never an earlier completed phase.
static LIVE: Mutex<Option<ProgressBar>> = Mutex::new(None);

fn above_progress(print: impl FnOnce()) {
    if let Some(bar) = LIVE.lock().unwrap().as_ref() {
        bar.suspend(print);
    } else {
        print();
    }
}

pub(crate) fn enabled() -> bool {
    !report::unattended() && *TTY
}

fn width() -> usize {
    usize::from(Term::stderr().size().1)
}

pub(crate) fn styles() -> Styles {
    let heading = AnsiColor::BrightGreen.on_default().bold();
    Styles::styled()
        .header(heading)
        .usage(heading)
        .literal(AnsiColor::Cyan.on_default().bold())
        .placeholder(clap::builder::styling::Style::new())
        .error(AnsiColor::BrightRed.on_default().bold())
}

pub(crate) fn heading(action: &str, base: &str) {
    if !enabled() {
        return;
    }
    let cols = width();
    let stacked = cols < 16 + action.len() + base.len();
    let brand = style("BASEDEF").green().bright().bold();
    let action = style(action).bold();
    let scope = style(base).cyan();
    if stacked {
        println!("\n  {brand}  {action}\n  {scope}");
    } else {
        println!("\n  {brand}  {action}  {}  {scope}", style("/").dim());
    }
    println!("  {}", style("─".repeat(cols.clamp(2, 74) - 2)).dim());
}

pub(crate) fn complete(action: &str, start: Instant) {
    if enabled() {
        println!(
            "\n  {}  {} complete  {}",
            style("✓").green().bright().bold(),
            style(action).bold(),
            style(format_args!("{:.1}s", start.elapsed().as_secs_f32())).dim()
        );
    }
}

pub(crate) fn error(err: &anyhow::Error) {
    if !enabled() {
        eprintln!("Error: {err:#}");
        return;
    }
    eprintln!(
        "\n  {}  {}",
        style("×").red().bright().bold(),
        style(err).bold()
    );
    for cause in err.chain().skip(1) {
        eprintln!("     {} {cause}", style("↳").red());
    }
}

pub(crate) fn progress(message: fmt::Arguments<'_>) {
    if !enabled() {
        println!("{message}");
        return;
    }
    above_progress(|| println!("  {}  {message}", style("›").green().bright().bold()));
}

pub(crate) fn host(name: &str, req: &Request, line: &str) {
    if !enabled() || matches!(req, Request::Exec { .. }) {
        println!("[{name}] {line}");
        return;
    }
    match req {
        Request::Logs { options, .. } => return logs::print(name, line, options.timestamps),
        Request::Audit => return logs::audit(name, line),
        _ => {}
    }
    above_progress(|| {
        let host = style(name).cyan();
        match report::row(req, line) {
            Row::Online { base } => {
                let dot = style("●").green();
                let online = style("online").green();
                if width() < 15 + name.len() + base.len() {
                    println!("  {dot}  {host}  {online}");
                } else {
                    println!("  {dot}  {host}  {online}  {}", style(base).dim());
                }
            }
            Row::Status {
                service,
                state,
                ready,
                replicas,
                release,
            } => {
                let status = match state {
                    "healthy" => style(state).green().bright(),
                    "degraded" => style(state).red().bright().bold(),
                    "stopped" => style(state).yellow(),
                    _ => style(state).dim(),
                };
                let count = match (ready, replicas) {
                    (Some(n), Some(total)) => format!("{n}/{total}"),
                    _ => "–".into(),
                };
                let release = release.unwrap_or("–");
                let cols = width();
                if cols >= 62 + release.len() && name.len() <= 14 && service.len() <= 18 {
                    println!(
                        "     {host:<14}  {:<18}  {status:<12}  {count:>5}  {}",
                        style(service).bold(),
                        style(release).cyan()
                    );
                } else if cols
                    < 14 + name.len() + service.len() + state.len() + count.len() + release.len()
                {
                    println!(
                        "  {host} / {}  {status}\n     {count}  {}",
                        style(service).bold(),
                        style(release).cyan()
                    );
                } else {
                    println!(
                        "     {host} / {}  {status}  {count}  {}",
                        style(service).bold(),
                        style(release).cyan()
                    );
                }
            }
            Row::Route { address, target } => {
                let target = if target == "unavailable" {
                    style(target).yellow()
                } else {
                    style(target)
                };
                println!(
                    "  {host}  {} {} {target}",
                    style(address).bold(),
                    style("→").green()
                );
            }
            Row::Release {
                state,
                version,
                image,
                containers,
            } => {
                let tag = if state == "current" {
                    style(state).green().bright().bold()
                } else {
                    style(state).dim()
                };
                println!("  {host}  {tag}  {}", style(version).bold());
                println!("     {}  {image}", style("image").dim());
                for id in containers.split_ascii_whitespace() {
                    println!("     {}  {id}", style("container").dim());
                }
            }
            Row::Other => println!("     {host}  {line}"),
        }
    });
}

/// A single live line below concurrent Host output. Count only completed RPCs,
/// not requests started, time elapsed, or a guessed fraction of image bytes.
pub(crate) struct Activity(Option<ProgressBar>);

impl Activity {
    pub(crate) fn new(label: &str, count: Option<usize>) -> Self {
        if !enabled() || label.is_empty() {
            return Self(None);
        }
        let cols = width();
        let template = match (count, cols) {
            (Some(_), 60..) => {
                "  {spinner:.green.bold}  {prefix:<13.bold} {bar:16.green/dim}  {pos}/{len}  {elapsed_precise:.dim}  {wide_msg:.cyan}"
            }
            (Some(_), 36..) => {
                "  {spinner:.green} {prefix} {bar:8.green/dim} {pos}/{len} {wide_msg:.cyan}"
            }
            (Some(_), _) => " {spinner:.green} {pos}/{len} {wide_msg}",
            (None, 36..) => {
                "  {spinner:.green}  {prefix:.bold}  {elapsed_precise:.dim}  {wide_msg:.cyan}"
            }
            _ => " {spinner:.green} {wide_msg}",
        };
        let style = ProgressStyle::with_template(template)
            .expect("valid terminal progress format")
            .tick_chars("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏✓")
            .progress_chars("━╸─");
        let bar = match count {
            Some(n) => ProgressBar::new(n as u64),
            None => ProgressBar::new_spinner(),
        };
        let bar = bar.with_style(style).with_prefix(label.to_owned());
        *LIVE.lock().unwrap() = Some(bar.clone());
        if cols < 36 {
            bar.set_message(label.to_owned());
        }
        bar.enable_steady_tick(Duration::from_millis(90));
        Self(Some(bar))
    }

    pub(crate) fn detail(&self, detail: fmt::Arguments<'_>) {
        if let Some(bar) = &self.0
            && width() >= 36
        {
            bar.set_message(detail.to_string());
        }
    }

    pub(crate) fn advance(&self) {
        if let Some(bar) = &self.0
            && bar.length().is_some()
        {
            bar.inc(1);
        }
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        let Some(bar) = &self.0 else { return };
        if let Some(total) = bar.length()
            && bar.position() == total
        {
            if width() >= 36 {
                bar.set_message("");
            }
            bar.finish();
        } else {
            bar.finish_and_clear();
        }
        LIVE.lock().unwrap().take();
    }
}
