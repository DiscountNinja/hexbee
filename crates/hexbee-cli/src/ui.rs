//! Amber framed terminal UI that clears and resizes with the window.
//! Line input uses rustyline so arrow keys / history work.

use std::future::Future;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
pub use hexbee_kernel::{term_height, FrameLayout};
use rustyline::error::ReadlineError;
use rustyline::DefaultEditor;

const AMBER: &str = "\x1b[38;5;214m";
const DIM_AMBER: &str = "\x1b[38;5;172m";
const ORANGE: &str = "\x1b[38;5;208m";
const NARRATION: &str = "\x1b[38;5;141m";
const GREEN: &str = "\x1b[32m";
const WHITE: &str = "\x1b[97m";
const RED: &str = "\x1b[31m";
const CYAN: &str = "\x1b[36m";
/// NPC spoken lines (`💬 … Name: "…"`). Distinct from amber frame / player white.
const YELLOW: &str = "\x1b[38;5;226m";
/// NPC physical beats (`🎬 👺 *…*`).
const PINK: &str = "\x1b[38;5;218m";
/// Typed commands in Options (`table pve`, `options model …`).
const COMMAND: &str = "\x1b[38;5;114m";
const BOLD: &str = "\x1b[1m";
const RESET: &str = "\x1b[0m";
const HIDE_CARET: &str = "\x1b[?25l";
const SHOW_CARET: &str = "\x1b[?25h";

/// Braille spinner frames — cheap to draw while waiting on the model.
const SPINNER_FRAMES: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

/// Keep the newest lines that fit in the scroll region.
pub fn scroll_tail(lines: &[String], max_rows: usize) -> Vec<String> {
    if max_rows == 0 {
        return Vec::new();
    }
    if lines.len() <= max_rows {
        return lines.to_vec();
    }
    let mut out = vec!["…".into()];
    out.extend(
        lines
            .iter()
            .skip(lines.len().saturating_sub(max_rows - 1))
            .cloned(),
    );
    out
}

fn amber_rule(width: usize) -> String {
    let unit = "===+";
    let mut s = String::new();
    while s.len() + unit.len() <= width {
        s.push_str(unit);
    }
    while s.len() < width {
        s.push('=');
    }
    s
}

pub fn clear_screen() {
    print!("\x1b[2J\x1b[H");
    let _ = io::stdout().flush();
}

/// Pad plain text to `inner_width` columns and close with the right frame rule.
fn framed_row(plain: &str, colored: &str, inner_width: usize) -> String {
    let pad = inner_width.saturating_sub(display_len(plain));
    format!(
        "{AMBER}|{RESET} {colored}{}{AMBER}|{RESET}",
        " ".repeat(pad)
    )
}

pub fn print_scroll_lines(lines: &[String], player_name: &str) {
    let frame = FrameLayout::from_terminal();
    for line in lines {
        let kind = line_kind(line);
        for chunk in wrap_line(line, frame.scroll_width()) {
            println!("{}", colorize_with_kind(&chunk, player_name, kind));
        }
    }
    let _ = io::stdout().flush();
}

/// Clear the terminal and draw an amber ===+ frame around `body` lines.
pub fn draw_board(title: &str, body: &str, footer: &str, player_name: &str) {
    clear_screen();
    let frame = FrameLayout::from_terminal();
    let inner = frame.inner_width;
    let rule = amber_rule(frame.outer_width);

    println!("{AMBER}{rule}{RESET}");
    let title_shown = format!("🐝 {title}");
    let title_colored = format!("{BOLD}{CYAN}{title_shown}{RESET}");
    println!("{}", framed_row(&title_shown, &title_colored, inner));
    println!("{AMBER}{rule}{RESET}");

    for line in body.lines() {
        let kind = line_kind(line);
        for chunk in wrap_line(line, inner) {
            let colored = colorize_with_kind(&chunk, player_name, kind);
            println!("{}", framed_row(&chunk, &colored, inner));
        }
    }

    if !footer.is_empty() {
        println!("{DIM_AMBER}{rule}{RESET}");
        for line in footer.lines() {
            for chunk in wrap_line(line, inner) {
                let colored = colorize_status_footer(&chunk, player_name);
                println!("{}", framed_row(&chunk, &colored, inner));
            }
        }
    }

    println!("{AMBER}{rule}{RESET}");
    let _ = io::stdout().flush();
}

/// Wrap multi-line prose to `width` display columns (same rules as the frame).
pub fn wrap_prose_lines(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        out.extend(wrap_line(line, width));
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// Split wrapped rows into pages of at most `max_rows` lines (last page non-empty when input is).
pub fn chunk_pages(rows: &[String], max_rows: usize) -> Vec<Vec<String>> {
    if rows.is_empty() {
        return vec![Vec::new()];
    }
    let cap = max_rows.max(1);
    let mut pages = Vec::new();
    for chunk in rows.chunks(cap) {
        pages.push(chunk.to_vec());
    }
    pages
}

fn wrap_line(line: &str, width: usize) -> Vec<String> {
    if line.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let mut current = String::new();
    for word in line.split(' ') {
        let candidate = if current.is_empty() {
            word.to_string()
        } else {
            format!("{current} {word}")
        };
        if display_len(&candidate) <= width {
            current = candidate;
        } else {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            if display_len(word) <= width {
                current = word.to_string();
            } else {
                let chars: Vec<char> = word.chars().collect();
                for chunk in chars.chunks(width) {
                    out.push(chunk.iter().collect());
                }
            }
        }
    }
    if !current.is_empty() || out.is_empty() {
        out.push(current);
    }
    out
}

fn display_len(s: &str) -> usize {
    use unicode_width::UnicodeWidthStr;
    s.width()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineKind {
    Plain,
    Narration,
    Action,
    Chat,
    Check,
    Success,
    Failure,
    Debug,
    OptionsHeader,
    OptionsSection,
    OptionsDetail,
}

fn line_kind(line: &str) -> LineKind {
    let trimmed = line.trim_start();
    if trimmed.starts_with("⚙️ Options") || trimmed.starts_with("🤖 Models set") {
        LineKind::OptionsHeader
    } else if trimmed == "🔗 Provider"
        || trimmed == "🧠 Models"
        || trimmed == "🎭 Session"
        || trimmed == "✏️ Change models"
        || trimmed == "📁 Prefs"
        || trimmed == "🃏 Play tips"
    {
        LineKind::OptionsSection
    } else if is_options_detail(trimmed) {
        LineKind::OptionsDetail
    } else if trimmed.starts_with('🔧') {
        // Organ traces — dim, not Narrator purple.
        LineKind::Debug
    } else if line.starts_with('🪶') {
        // Narrator wins even when the fallback prose still names ⚔️ / a hit.
        LineKind::Narration
    } else if line.starts_with("♟️")
        || line.contains('🎲')
        || line.contains('💥')
        || line.contains('💨')
        || line.contains("⚔️")
    {
        LineKind::Check
    } else if line.starts_with("🎬") {
        LineKind::Action
    } else if line.starts_with("💬") {
        LineKind::Chat
    } else if line.contains('✅')
        || line.contains('🏆')
        || line.contains("SUCCESS")
        || line.contains('✨')
    {
        LineKind::Success
    } else if line.contains('❌')
        || line.contains('💀')
        || line.contains("FAIL")
        || line.contains('🚫')
    {
        LineKind::Failure
    } else {
        LineKind::Plain
    }
}

fn is_options_detail(trimmed: &str) -> bool {
    trimmed.starts_with("⚡")
        || trimmed.starts_with("🪶 Narration")
        || trimmed.starts_with("💾")
        || trimmed.starts_with("🔄")
        || trimmed.starts_with("⚠️")
        || trimmed.starts_with('`')
        || trimmed.starts_with("openai-compatible")
        || trimmed.starts_with("Actor:")
        || trimmed.starts_with("Scene:")
        || trimmed.starts_with("Continue budget:")
        || trimmed.starts_with("Table:")
        || trimmed.starts_with("Scenarios:")
        || trimmed.starts_with("Parser:")
        || trimmed.starts_with("Runtime:")
        || trimmed.starts_with("Saved to")
        || (trimmed.starts_with('/') && trimmed.contains("hexbee"))
}

fn highlight_player_name(line: &str, base_color: &str, player_name: &str) -> String {
    let name = player_name.trim();
    if name.is_empty() || name.eq_ignore_ascii_case("you") || !line.contains(name) {
        return format!("{base_color}{line}{RESET}");
    }
    let mut out = String::from(base_color);
    let mut rest = line;
    while let Some(pos) = rest.find(name) {
        out.push_str(&rest[..pos]);
        out.push_str(&format!("{GREEN}{name}{RESET}{base_color}"));
        rest = &rest[pos + name.len()..];
    }
    out.push_str(rest);
    out.push_str(RESET);
    out
}

/// Paint `` `command` `` spans in COMMAND color; leave the rest in `base_color`.
fn highlight_backtick_commands(line: &str, base_color: &str) -> String {
    if !line.contains('`') {
        return format!("{base_color}{line}{RESET}");
    }
    let mut out = String::from(base_color);
    let mut rest = line;
    while let Some(open) = rest.find('`') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('`') else {
            break;
        };
        out.push_str(&rest[..open]);
        let command = &after_open[..close];
        out.push_str(&format!("{BOLD}{COMMAND}`{command}`{RESET}{base_color}"));
        rest = &after_open[close + 1..];
    }
    out.push_str(rest);
    out.push_str(RESET);
    out
}

fn colorize_status_footer(footer: &str, player_name: &str) -> String {
    let name = player_name.trim();
    if name.is_empty() {
        return format!("{DIM_AMBER}{footer}{RESET}");
    }
    let marker = format!("🎭 {name}");
    if let Some(pos) = footer.find(&marker) {
        let before = &footer[..pos];
        let after = &footer[pos + marker.len()..];
        format!(
            "{DIM_AMBER}{before}{RESET}{GREEN}{marker}{RESET}{DIM_AMBER}{after}{RESET}"
        )
    } else {
        format!("{DIM_AMBER}{footer}{RESET}")
    }
}

fn chat_is_player_speech(line: &str, player_name: &str) -> bool {
    let name = player_name.trim();
    if name.is_empty() {
        return false;
    }
    // Feed shape: `💬 🎭 Mira: "…"` or `💬 👺 Dewr: "…"`.
    let marker = format!("{name}:");
    line.contains(&marker)
}

/// Seat beats use 🎭; NPC beats use another icon then `*…*` with no seat name.
fn action_is_current_player(line: &str, player_name: &str) -> bool {
    let name = player_name.trim();
    if name.is_empty() {
        return line.contains("🎬 Act —");
    }
    let marker = format!(" {name} *");
    line.contains(&marker) || line.contains("🎬 Act —")
}

fn action_is_npc_beat(line: &str) -> bool {
    let rest = line.strip_prefix("🎬").unwrap_or(line).trim_start();
    let Some(star) = rest.find('*') else {
        return false;
    };
    let before = rest[..star].trim();
    // `👺 *ears*` — icon only. Seat beats are `🎭 Mira *bows*`.
    !before.is_empty() && !before.contains(char::is_whitespace)
}

fn action_base_color(line: &str, player_name: &str) -> &'static str {
    if action_is_current_player(line, player_name) {
        RED
    } else if action_is_npc_beat(line) {
        PINK
    } else {
        // Other seats: `🎬 🎭 Jules *…*`
        ORANGE
    }
}

fn chat_base_color(line: &str, player_name: &str) -> &'static str {
    if chat_is_player_speech(line, player_name) {
        WHITE
    } else if line.contains("💬 🎭") {
        // Other seat speech (same mask icon, different name).
        ORANGE
    } else {
        YELLOW
    }
}

fn colorize_with_kind(line: &str, player_name: &str, kind: LineKind) -> String {
    match kind {
        LineKind::Check => format!("{CYAN}{line}{RESET}"),
        LineKind::Action => {
            let base = action_base_color(line, player_name);
            highlight_player_name(line, base, player_name)
        }
        LineKind::Narration => format!("{NARRATION}{line}{RESET}"),
        LineKind::Chat => {
            let base = chat_base_color(line, player_name);
            if base == WHITE {
                highlight_player_name(line, WHITE, player_name)
            } else {
                format!("{base}{line}{RESET}")
            }
        }
        LineKind::Success => format!("{GREEN}{line}{RESET}"),
        LineKind::Failure => format!("{RED}{line}{RESET}"),
        LineKind::OptionsHeader => format!("{BOLD}{CYAN}{line}{RESET}"),
        LineKind::OptionsSection => format!("{BOLD}{AMBER}{line}{RESET}"),
        LineKind::OptionsDetail => highlight_backtick_commands(line, DIM_AMBER),
        LineKind::Debug => format!("{DIM_AMBER}{line}{RESET}"),
        LineKind::Plain => line.to_string(),
    }
}

#[allow(dead_code)] // exercised by unit tests in this module
pub fn colorize_event_line(line: &str, player_name: &str) -> String {
    colorize_with_kind(line, player_name, line_kind(line))
}

/// Await `fut` while showing a spinning status line.
///
/// `label` is the wait reason (e.g. "waiting on the model"). The same hook can
/// later surface longer background tasks you leave and return to.
pub async fn with_spinner<T>(label: &str, fut: impl Future<Output = T>) -> T {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let label = label.to_string();

    // Draw on stderr so we don't fight the framed board on stdout as much.
    let spin = tokio::spawn(async move {
        eprint!("{HIDE_CARET}");
        let _ = io::stderr().flush();
        let mut i = 0usize;
        while !stop_flag.load(Ordering::Relaxed) {
            let frame = SPINNER_FRAMES[i % SPINNER_FRAMES.len()];
            eprint!("\r{AMBER}{frame}{RESET} {DIM_AMBER}{label}…{RESET}   ");
            let _ = io::stderr().flush();
            i = i.wrapping_add(1);
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        // Clear the spinner line, restore caret.
        eprint!("\r{}\r{SHOW_CARET}", " ".repeat(label.len().saturating_add(12)));
        let _ = io::stderr().flush();
    });

    let result = fut.await;
    stop.store(true, Ordering::Relaxed);
    let _ = spin.await;
    result
}

/// Line editor with arrow-key movement, history, and Ctrl-C / Ctrl-D handling.
pub struct LineEditor {
    inner: DefaultEditor,
}

impl LineEditor {
    pub fn new() -> io::Result<Self> {
        DefaultEditor::new()
            .map(|inner| Self { inner })
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
    }

    /// Prompt for a line. Returns `Ok(None)` on Ctrl-C / Ctrl-D / EOF.
    pub fn prompt(&mut self, label: &str) -> io::Result<Option<String>> {
        // Amber prompt prefix (rustyline owns the editable line).
        let prompt = format!("{AMBER}{label}{RESET} ");
        match self.inner.readline(&prompt) {
            Ok(line) => {
                let _ = self.inner.add_history_entry(line.as_str());
                Ok(Some(line))
            }
            Err(ReadlineError::Interrupted) | Err(ReadlineError::Eof) => Ok(None),
            Err(e) => Err(io::Error::new(io::ErrorKind::Other, e)),
        }
    }
}

/// Wait for Space or Enter (raw key). Used for "press space to continue" gates.
///
/// Returns `Ok(true)` on Space/Enter, `Ok(false)` on Ctrl-C / Ctrl-D / Esc.
pub fn wait_for_space() -> io::Result<bool> {
    eprint!("{AMBER}press space{RESET} ");
    let _ = io::stderr().flush();
    enable_raw_mode()?;
    let result = (|| -> io::Result<bool> {
        loop {
            match event::read()? {
                Event::Key(key) => {
                    // Crossterm 0.28 may emit Press + Release; only act on Press / empty kind.
                    if key.kind != KeyEventKind::Press && key.kind != KeyEventKind::Repeat {
                        continue;
                    }
                    match key.code {
                        KeyCode::Char(' ') | KeyCode::Enter => return Ok(true),
                        KeyCode::Esc => return Ok(false),
                        KeyCode::Char('c')
                            if key
                                .modifiers
                                .contains(crossterm::event::KeyModifiers::CONTROL) =>
                        {
                            return Ok(false);
                        }
                        KeyCode::Char('d')
                            if key
                                .modifiers
                                .contains(crossterm::event::KeyModifiers::CONTROL) =>
                        {
                            return Ok(false);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    })();
    let _ = disable_raw_mode();
    eprintln!();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_tail_keeps_recent() {
        let lines: Vec<String> = (0..10).map(|i| i.to_string()).collect();
        let tail = scroll_tail(&lines, 4);
        assert_eq!(tail.len(), 4);
        assert_eq!(tail[0], "…");
        assert_eq!(tail[3], "9");
    }

    #[test]
    fn rule_matches_width() {
        let r = amber_rule(40);
        assert_eq!(r.len(), 40);
        assert!(r.contains("===+"));
    }

    #[test]
    fn framed_row_aligns_with_emoji() {
        let inner = 40;
        let plain = "🐝 Hexbee v0.2";
        let row = framed_row(plain, plain, inner);
        assert!(row.ends_with(&format!("{AMBER}|{RESET}")));
        assert!(display_len(plain) > plain.chars().count());
    }

    #[test]
    fn wrapped_narration_keeps_purple_on_continuation_chunk() {
        let long = format!("🪶 {}", "word ".repeat(30));
        let kind = line_kind(&long);
        let chunks = wrap_line(&long, 40);
        assert!(chunks.len() > 1);
        for chunk in &chunks[1..] {
            let colored = colorize_with_kind(chunk, "", kind);
            assert!(
                colored.contains(NARRATION),
                "continuation chunk lost narration color: {chunk}"
            );
        }
    }

    #[test]
    fn colorize_chat_highlights_player_name() {
        let line = r#"💬 🎭 Mira: "Hello there.""#;
        let colored = colorize_event_line(line, "Mira");
        assert!(colored.contains(GREEN));
        assert!(colored.contains(WHITE));
        assert!(
            !colored.contains(YELLOW),
            "player speech stays white, not NPC yellow"
        );
    }

    #[test]
    fn colorize_npc_chat_is_yellow() {
        let line = r#"💬 👺 Dewr: "Door tax. Ten gold.""#;
        let colored = colorize_event_line(line, "Mira");
        assert!(colored.contains(YELLOW), "NPC speech should be yellow, got {colored}");
        assert!(!colored.contains(WHITE) || colored.starts_with(YELLOW));
    }

    #[test]
    fn colorize_action_layers() {
        let you = colorize_event_line("🎬 🎭 Mira *draws a knife*", "Mira");
        assert!(you.contains(RED), "current player action is red, got {you}");
        assert!(you.contains(GREEN), "player name still greens, got {you}");

        let npc = colorize_event_line("🎬 👺 *ears flatten*", "Mira");
        assert!(npc.contains(PINK), "NPC action is pink, got {npc}");

        let other = colorize_event_line("🎬 🎭 Jules *opens the door*", "Mira");
        assert!(other.contains(ORANGE), "other seat action is orange, got {other}");
        assert!(!other.contains(RED), "other seat must not use player red");
    }

    #[test]
    fn colorize_other_seat_chat_is_orange() {
        let line = r#"💬 🎭 Jules: "After you.""#;
        let colored = colorize_event_line(line, "Mira");
        assert!(
            colored.contains(ORANGE),
            "other seat speech should be orange, got {colored}"
        );
    }

    #[test]
    fn colorize_narration_is_purple() {
        let line = "🪶 Smoke hangs low over the bar.";
        let colored = colorize_event_line(line, "");
        assert!(colored.contains(NARRATION));
    }

    #[test]
    fn colorize_organ_trace_is_dim() {
        let line = "🔧 Purpose Act targets=[Hall] hint=go";
        assert_eq!(line_kind(line), LineKind::Debug);
        let colored = colorize_event_line(line, "");
        assert!(colored.contains(DIM_AMBER), "got {colored}");
        assert!(!colored.contains(NARRATION));
    }

    #[test]
    fn colorize_director_pawn_is_cyan() {
        let line = "♟️ Goblin 1 attacks You with Knife: d20 14 → 16 vs TN 12 (margin +4) — hit";
        let colored = colorize_event_line(line, "");
        assert!(colored.contains(CYAN), "got {colored}");
        assert_eq!(line_kind(line), LineKind::Check);
    }

    #[test]
    fn chunk_pages_splits_and_last_not_empty() {
        let rows: Vec<String> = (0..10).map(|i| format!("line{i}")).collect();
        let pages = chunk_pages(&rows, 4);
        assert_eq!(pages.len(), 3);
        assert_eq!(pages[0].len(), 4);
        assert_eq!(pages[1].len(), 4);
        assert_eq!(pages[2].len(), 2);
        assert!(!pages[2].is_empty());
        let one = chunk_pages(&rows, 100);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].len(), 10);
    }

    #[test]
    fn colorize_options_menu_layers() {
        assert_eq!(line_kind("⚙️ Options"), LineKind::OptionsHeader);
        assert_eq!(line_kind("🧠 Models"), LineKind::OptionsSection);
        assert_eq!(
            line_kind("  ⚡ Fast JSON (classify): phi4-mini"),
            LineKind::OptionsDetail
        );
        assert_eq!(
            line_kind("  🪶 Narration & speech: qwen2.5"),
            LineKind::OptionsDetail
        );
        let header = colorize_event_line("⚙️ Options", "");
        assert!(header.contains(CYAN) && header.contains(BOLD));
        let section = colorize_event_line("🔗 Provider", "");
        assert!(section.contains(AMBER) && section.contains(BOLD));
        let detail = colorize_event_line("  Actor: Mira", "");
        assert!(detail.contains(DIM_AMBER));
        let with_cmd = colorize_event_line(
            "  Table: `table pve` or `table pvp` (antagonists fog every handoff)",
            "",
        );
        assert!(with_cmd.contains(COMMAND), "commands should use COMMAND color");
        assert!(with_cmd.contains(DIM_AMBER), "labels stay dim amber");
        assert!(with_cmd.contains("`table pve`"));
        // Real narration (no leading spaces) stays purple, not options-detail.
        assert_eq!(
            line_kind("🪶 Smoke hangs low over the bar."),
            LineKind::Narration
        );
    }

    #[tokio::test]
    async fn spinner_completes_with_future() {
        let v = with_spinner("test wait", async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            42
        })
        .await;
        assert_eq!(v, 42);
    }
}
