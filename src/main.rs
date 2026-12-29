mod app;
mod buffer;
mod editor;
mod events;
mod filesystem;
mod git;
mod process;
mod state;
mod theme;
mod ui;
mod viewer;

use std::io;
use std::path::{Path, PathBuf};

use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    if args.len() > 1 {
        let first = &args[1];
        if first == "--help" || first == "-h" {
            println!(
                "peek {} - Minimal terminal file explorer",
                env!("CARGO_PKG_VERSION")
            );
            println!();
            println!("Usage: peek [directory]");
            println!();
            println!("Options:");
            println!("  -h, --help         Show this help");
            println!("  -v, -V, --version  Show version");
            println!();
            println!("Keys:");
            println!("  \u{2191}\u{2193}/j/k            Move / scroll");
            println!("  Ctrl+\u{2191}\u{2193}/PgUp/Dn  Fast scroll (10 lines)");
            println!("  Ctrl+\u{2190}\u{2192}           Fast pan (16 cols) / word jump in Edit");
            println!("  Home/End          Jump to top / bottom (line start/end in Edit)");
            println!("  Enter/l           Open directory or file");
            println!(
                "  Space/\u{2192}           Expand/collapse or open/focus preview (full View if narrow)"
            );
            println!(
                "  \u{2190}                 Pan left / unfocus / close preview / collapse / parent"
            );
            println!("  Esc               Parent directory / exit mode");
            println!("  e                 Quick edit file (built-in)");
            println!("  E                 Edit file in $EDITOR / edit");
            println!("  y                 Copy file path to clipboard (OSC 52)");
            println!("  a / Ctrl+Enter    Action menu for selected entry");
            println!("  n / N             New file (trailing / for dir) / new folder");
            println!("  r / d             Rename / delete (with confirm)");
            println!("  .                 Toggle OS-hidden files/folders (Win/macOS)");
            println!("  g                 Git status / cycle diffs");
            println!("  s                 Stage or unstage file/group (Git mode)");
            println!("  u                 Discard unstaged changes with confirm (Git mode)");
            println!("  c                 Commit staged changes (Git mode)");
            println!("  h                 View recent commit log (Git mode)");
            println!("  r                 Refresh Git status (auto-refreshes every 2s)");
            println!("  Ctrl+G / :        Go to line ([line][:col] in Edit)");
            println!("  w                 Toggle wrap / unwrap in Viewer");
            println!("  q                 Quit (Browse mode)");
            println!("  f                 File name search");
            println!("  / / Ctrl+F        Text content search (Ctrl+F in Edit)");
            println!("  Alt+c             Toggle case sensitivity");
            println!("  Alt+w             Toggle whole word");
            return Ok(());
        }
        if first == "--version" || first == "-v" || first == "-V" {
            println!("peek {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        if first.starts_with('-') {
            eprintln!("Unknown option: {}", first);
            eprintln!("Usage: peek [directory]");
            std::process::exit(1);
        }
        // First argument is a directory path
        let dir = PathBuf::from(first);
        if !dir.is_dir() {
            eprintln!("Error: {} is not a directory", first);
            std::process::exit(1);
        }
        return run_app(&dir);
    }

    let dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    run_app(&dir)
}

pub(crate) fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), DisableBracketedPaste, LeaveAlternateScreen);
    let mut stdout = io::stdout();
    let _ = execute!(stdout, crossterm::cursor::Show);
}

pub(crate) struct TerminalGuard {
    active: bool,
}

impl TerminalGuard {
    pub(crate) fn new() -> Self {
        Self { active: true }
    }

    pub(crate) fn deactivate(&mut self) {
        self.active = false;
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.active {
            restore_terminal();
        }
    }
}

fn run_app(dir: &Path) -> io::Result<()> {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));

    enable_raw_mode()?;
    let mut guard = TerminalGuard::new();
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = app::run(&mut terminal, dir);

    guard.deactivate();
    let cleanup_raw = disable_raw_mode();
    let cleanup_alt = execute!(
        terminal.backend_mut(),
        DisableBracketedPaste,
        LeaveAlternateScreen
    );
    let cleanup_cur = terminal.show_cursor();
    cleanup_raw?;
    cleanup_alt?;
    cleanup_cur?;

    if let Err(e) = res {
        eprintln!("Error: {}", e);
    }

    Ok(())
}
