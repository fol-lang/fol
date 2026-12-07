use std::cell::RefCell;
use std::io::{IsTerminal, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::ansi::{self, Colored, Styled};
use crate::OutputMode;

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const BAR_WIDTH: usize = 24;
const TICK_INTERVAL: Duration = Duration::from_millis(75);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageKind {
    Parse,
    Bind,
    Resolve,
    Check,
    Lower,
    Prove,
    Codegen,
    Runtime,
    Compile,
    Link,
    Install,
    Test,
    Fetch,
    Clean,
    Emit,
}

impl StageKind {
    pub fn verb(self) -> &'static str {
        match self {
            Self::Parse => "Parsing",
            Self::Bind => "Binding",
            Self::Resolve => "Resolving",
            Self::Check => "Checking",
            Self::Lower => "Lowering",
            Self::Prove => "Proving",
            Self::Codegen => "Codegen",
            Self::Runtime => "Runtime",
            Self::Compile => "Compiling",
            Self::Link => "Linking",
            Self::Install => "Installing",
            Self::Test => "Testing",
            Self::Fetch => "Fetching",
            Self::Clean => "Cleaning",
            Self::Emit => "Emitting",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            Self::Parse => "parse",
            Self::Bind => "bind",
            Self::Resolve => "resolve",
            Self::Check => "check",
            Self::Lower => "lower",
            Self::Prove => "prove",
            Self::Codegen => "codegen",
            Self::Runtime => "runtime",
            Self::Compile => "compile",
            Self::Link => "link",
            Self::Install => "install",
            Self::Test => "test",
            Self::Fetch => "fetch",
            Self::Clean => "clean",
            Self::Emit => "emit",
        }
    }

    pub fn style_text(self, text: impl Into<String>) -> Styled {
        let s = text.into();
        match self {
            Self::Parse | Self::Resolve => s.blue().bold(),
            Self::Check => s.bright_blue().bold(),
            Self::Lower | Self::Codegen | Self::Emit => s.cyan().bold(),
            Self::Bind | Self::Prove => s.magenta().bold(),
            Self::Runtime | Self::Fetch | Self::Clean => s.yellow().bold(),
            Self::Compile | Self::Link => s.bright_cyan().bold(),
            Self::Install | Self::Test => s.green().bold(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageTiming {
    pub label: String,
    pub duration: Duration,
    pub cached: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressSummary {
    pub total_elapsed: Duration,
    pub stages: Vec<StageTiming>,
}

struct SharedState {
    started: Instant,
    stage_started: Option<Instant>,
    completed: usize,
    total: usize,
    stage: StageKind,
    subject: String,
    detail: Option<String>,
    cached_stage: bool,
    timings: Vec<StageTiming>,
    frame: usize,
    stopped: bool,
    visible: bool,
}

pub struct BuildProgress {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    ticker: Option<JoinHandle<()>>,
    interactive: bool,
    color_enabled: bool,
}

impl BuildProgress {
    pub fn start(mode: OutputMode, total_steps: usize, initial_subject: impl Into<String>) -> Self {
        let stderr_tty = std::io::stderr().is_terminal();
        let interactive = !cfg!(test) && matches!(mode, OutputMode::Human) && stderr_tty;
        let color_enabled =
            matches!(mode, OutputMode::Human) && ansi::default_enabled_for_terminal(stderr_tty);
        let now = Instant::now();
        let shared = Arc::new((
            Mutex::new(SharedState {
                started: now,
                stage_started: None,
                completed: 0,
                total: total_steps,
                stage: StageKind::Parse,
                subject: initial_subject.into(),
                detail: None,
                cached_stage: false,
                timings: Vec::new(),
                frame: 0,
                stopped: false,
                visible: false,
            }),
            Condvar::new(),
        ));

        let ticker = if interactive {
            let shared_bg = Arc::clone(&shared);
            let _ = write!(std::io::stderr(), "\x1b[?25l");
            let _ = std::io::stderr().flush();
            Some(thread::spawn(move || {
                ansi::set_enabled(color_enabled);
                let (lock, cvar) = &*shared_bg;
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !state.stopped {
                    if state.visible {
                        let line = render_live_line(&state);
                        let mut err = std::io::stderr().lock();
                        let _ = write!(err, "\r\x1b[2K{line}");
                        let _ = err.flush();
                    }
                    state.frame = state.frame.wrapping_add(1);
                    let (guard, _) = cvar
                        .wait_timeout(state, TICK_INTERVAL)
                        .unwrap_or_else(|e| e.into_inner());
                    state = guard;
                }
            }))
        } else {
            None
        };

        Self {
            shared,
            ticker,
            interactive,
            color_enabled,
        }
    }

    pub fn handle(&self) -> ProgressHandle {
        ProgressHandle {
            shared: Arc::clone(&self.shared),
            interactive: self.interactive,
            color_enabled: self.color_enabled,
        }
    }

    pub fn set_stage(
        &self,
        stage: StageKind,
        subject: impl Into<String>,
        detail: Option<String>,
        advance: bool,
    ) {
        self.handle().set_stage(stage, subject, detail, advance);
    }

    #[cfg(test)]
    pub fn mark_cached(&self) {
        self.handle().mark_cached();
    }

    pub fn finish(mut self) -> ProgressSummary {
        self.shutdown()
    }

    fn shutdown(&mut self) -> ProgressSummary {
        let (lock, cvar) = &*self.shared;
        let summary = {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            if !state.stopped {
                record_active_stage(&mut state);
                state.stopped = true;
                cvar.notify_all();
            }
            ProgressSummary {
                total_elapsed: state.started.elapsed(),
                stages: state.timings.clone(),
            }
        };
        if let Some(handle) = self.ticker.take() {
            let _ = handle.join();
        }
        if self.interactive {
            let mut err = std::io::stderr().lock();
            let _ = write!(err, "\r\x1b[2K\x1b[?25h");
            let _ = err.flush();
        }
        summary
    }
}

impl Drop for BuildProgress {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[derive(Clone)]
pub struct ProgressHandle {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    interactive: bool,
    color_enabled: bool,
}

impl ProgressHandle {
    pub fn set_stage(
        &self,
        stage: StageKind,
        subject: impl Into<String>,
        detail: Option<String>,
        advance: bool,
    ) {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if state.stopped {
            return;
        }
        record_active_stage(&mut state);
        if advance && state.completed < state.total {
            state.completed += 1;
        }
        state.stage = stage;
        state.subject = subject.into();
        state.detail = detail;
        state.cached_stage = false;
        state.stage_started = Some(Instant::now());
        state.visible = true;
        cvar.notify_all();
    }

    pub fn mark_cached(&self) {
        let (lock, _) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state.cached_stage = true;
    }

    pub fn println_above(&self, line: &str) {
        let (lock, _) = &*self.shared;
        let state = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut err = std::io::stderr().lock();
        if self.interactive && !state.stopped {
            let _ = writeln!(err, "\r\x1b[2K{line}");
            if state.visible {
                let prev = ansi::enabled();
                ansi::set_enabled(self.color_enabled);
                let bar = render_live_line(&state);
                ansi::set_enabled(prev);
                let _ = write!(err, "{bar}");
            }
            let _ = err.flush();
        } else {
            let _ = writeln!(err, "{line}");
        }
    }
}

fn record_active_stage(state: &mut SharedState) {
    let Some(started) = state.stage_started.take() else {
        return;
    };
    let elapsed = started.elapsed();
    let label = state.stage.short_name().to_string();
    if let Some(existing) = state.timings.iter_mut().find(|item| item.label == label) {
        existing.duration += elapsed;
        existing.cached = existing.cached && state.cached_stage;
    } else {
        state.timings.push(StageTiming {
            label,
            duration: elapsed,
            cached: state.cached_stage,
        });
    }
}

fn render_live_line(state: &SharedState) -> String {
    let spinner = SPINNER_FRAMES[state.frame % SPINNER_FRAMES.len()];
    let bar = render_active_bar(state.completed, state.total, BAR_WIDTH);
    let counter = if state.total > 0 {
        let done = state.completed.min(state.total);
        let digits = state.total.to_string().len();
        format!(
            " {}{}{}",
            format!("{done:>digits$}").bright_white().bold(),
            "/".bright_black(),
            state.total.to_string().bright_black()
        )
    } else {
        String::new()
    };
    let verb = state
        .stage
        .style_text(format!("{:<10}", state.stage.verb()));
    let subject = state.subject.as_str().bold();
    let detail = match &state.detail {
        Some(text) if !text.is_empty() => format!("  {}", text.as_str().bright_black()),
        _ => String::new(),
    };
    let elapsed = format_duration(state.started.elapsed()).dim();
    format!(
        " {}  {}{counter}  {verb} {subject}{detail}  {elapsed}",
        state.stage.style_text(spinner),
        bar,
    )
}

fn render_active_bar(completed: usize, total: usize, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let ratio = if total == 0 {
        0.0
    } else {
        (completed.min(total) as f64) / (total as f64)
    };
    let filled = ((ratio * width as f64).round() as usize).clamp(1, width);
    let solid = filled.saturating_sub(1);
    let empty = width.saturating_sub(filled);
    let mut out = String::new();
    out.push_str(&format!("{}", "[".bright_black()));
    if solid > 0 {
        out.push_str(&format!("{}", "━".repeat(solid).cyan().bold()));
    }
    out.push_str(&format!("{}", "╸".bright_cyan().bold()));
    if empty > 0 {
        out.push_str(&format!("{}", "─".repeat(empty).bright_black()));
    }
    out.push_str(&format!("{}", "]".bright_black()));
    out
}

#[cfg(test)]
pub fn render_progress_bar(completed: usize, total: usize, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let ratio = if total == 0 {
        0.0
    } else {
        (completed.min(total) as f64) / (total as f64)
    };
    let filled = ((ratio * width as f64).round() as usize).min(width);
    let complete = total > 0 && completed >= total;

    let mut out = String::new();
    out.push_str(&format!("{}", "[".bright_black()));
    if complete {
        out.push_str(&format!("{}", "━".repeat(width).green().bold()));
    } else if filled == 0 {
        out.push_str(&format!("{}", "─".repeat(width).bright_black()));
    } else {
        let solid = filled.saturating_sub(1);
        let empty = width.saturating_sub(filled);
        if solid > 0 {
            out.push_str(&format!("{}", "━".repeat(solid).cyan().bold()));
        }
        out.push_str(&format!("{}", "╸".bright_cyan().bold()));
        if empty > 0 {
            out.push_str(&format!("{}", "─".repeat(empty).bright_black()));
        }
    }
    out.push_str(&format!("{}", "]".bright_black()));
    out
}

pub fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis == 0 {
        "<1ms".to_string()
    } else if millis < 1000 {
        format!("{millis}ms")
    } else if millis < 60_000 {
        format!("{:.2}s", duration.as_secs_f64())
    } else {
        let secs = duration.as_secs();
        let mins = secs / 60;
        let rem = duration.as_secs_f64() - (mins * 60) as f64;
        format!("{mins}m {rem:04.1}s")
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MIB {
        format!("{:.1} KiB", b / KIB)
    } else if b < GIB {
        format!("{:.2} MiB", b / MIB)
    } else {
        format!("{:.2} GiB", b / GIB)
    }
}

pub fn render_stage_timeline(timings: &[StageTiming]) -> String {
    let sep = format!(" {} ", "·".bright_black());
    timings
        .iter()
        .map(|item| {
            let label = item.label.as_str().bright_black();
            if item.cached {
                format!("{label} {}", "cached".green().dim())
            } else {
                format!("{label} {}", format_duration(item.duration).dim())
            }
        })
        .collect::<Vec<_>>()
        .join(&sep)
}

thread_local! {
    static ACTIVE_PROGRESS: RefCell<Option<ProgressHandle>> = const { RefCell::new(None) };
}

struct ActiveProgressGuard {
    previous: Option<ProgressHandle>,
}

impl Drop for ActiveProgressGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        ACTIVE_PROGRESS.with(|slot| {
            *slot.borrow_mut() = previous;
        });
    }
}

pub fn with_active_progress<F, R>(handle: ProgressHandle, f: F) -> R
where
    F: FnOnce() -> R,
{
    let previous = ACTIVE_PROGRESS.with(|slot| slot.borrow_mut().replace(handle));
    let _guard = ActiveProgressGuard { previous };
    f()
}

pub fn report_stage(
    stage: StageKind,
    subject: impl Into<String>,
    detail: Option<String>,
    advance: bool,
) {
    let subject = subject.into();
    ACTIVE_PROGRESS.with(|slot| {
        if let Some(handle) = slot.borrow().as_ref() {
            handle.set_stage(stage, subject, detail, advance);
        }
    });
}

pub fn emit_above(line: &str) {
    ACTIVE_PROGRESS.with(|slot| {
        if let Some(handle) = slot.borrow().as_ref() {
            handle.println_above(line);
        } else {
            eprintln!("{line}");
        }
    });
}

pub fn with_backend_progress<F, R>(label: &str, f: F) -> R
where
    F: FnOnce() -> R,
{
    let handle = ACTIVE_PROGRESS.with(|slot| slot.borrow().clone());
    let Some(handle) = handle else {
        return f();
    };
    let subject = label.to_string();
    fol_backend::with_progress_observer(
        move |event| match event {
            fol_backend::BackendProgressEvent::Codegen => {
                handle.set_stage(StageKind::Codegen, subject.clone(), None, true);
            }
            fol_backend::BackendProgressEvent::RuntimeCompiling { target } => {
                handle.set_stage(
                    StageKind::Runtime,
                    "fol_runtime",
                    Some(target.clone()),
                    true,
                );
            }
            fol_backend::BackendProgressEvent::RuntimeCached { target } => {
                handle.set_stage(
                    StageKind::Runtime,
                    "fol_runtime",
                    Some(format!("{target} · cached")),
                    true,
                );
                handle.mark_cached();
            }
            fol_backend::BackendProgressEvent::AuxCrateCompiling { name } => {
                handle.set_stage(StageKind::Compile, name.clone(), None, false);
            }
            fol_backend::BackendProgressEvent::CompileAndLink { product, target } => {
                handle.set_stage(
                    StageKind::Link,
                    subject.clone(),
                    Some(format!("{product} · {target}")),
                    true,
                );
            }
            fol_backend::BackendProgressEvent::WasmLink { target } => {
                handle.set_stage(
                    StageKind::Link,
                    subject.clone(),
                    Some(format!("wasm · {target}")),
                    true,
                );
            }
            fol_backend::BackendProgressEvent::FirmwareLink { board } => {
                handle.set_stage(
                    StageKind::Link,
                    subject.clone(),
                    Some(format!("firmware · {board}")),
                    true,
                );
            }
            fol_backend::BackendProgressEvent::ArchiveLink { target } => {
                handle.set_stage(
                    StageKind::Link,
                    subject.clone(),
                    Some(format!("archive · {target}")),
                    true,
                );
            }
        },
        f,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_bar_renders_clean_brackets_without_emojis() {
        ansi::set_enabled(false);
        assert_eq!(render_progress_bar(0, 8, 8), "[────────]");
        assert_eq!(render_progress_bar(4, 8, 8), "[━━━╸────]");
        assert_eq!(render_progress_bar(8, 8, 8), "[━━━━━━━━]");
    }

    #[test]
    fn duration_and_size_formatters_scale_across_units() {
        assert_eq!(format_duration(Duration::from_micros(200)), "<1ms");
        assert_eq!(format_duration(Duration::from_millis(42)), "42ms");
        assert_eq!(format_duration(Duration::from_millis(1250)), "1.25s");
        assert_eq!(format_duration(Duration::from_secs(65)), "1m 05.0s");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KiB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.00 MiB");
    }

    #[test]
    fn non_tty_progress_records_stage_timings_cleanly() {
        let progress = BuildProgress::start(OutputMode::Plain, 3, "demo");
        progress.set_stage(StageKind::Parse, "demo", None, true);
        progress.set_stage(StageKind::Runtime, "demo", Some("cached".into()), true);
        progress.mark_cached();
        progress.set_stage(StageKind::Link, "demo", None, true);
        let summary = progress.finish();
        assert_eq!(summary.stages.len(), 3);
        assert_eq!(summary.stages[0].label, "parse");
        assert!(summary.stages[1].cached);
        assert_eq!(summary.stages[2].label, "link");
    }
}
