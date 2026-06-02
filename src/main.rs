mod app;
mod editor;
mod events;
mod filesystem;
mod state;
mod ui;
mod viewer;

use std::io;
use std::path::{Path, PathBuf};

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
            println!("  -h, --help     Show this help");
            println!("  -v, -V, --version  Show version");
            println!();
            println!("Keys:");
            println!("  \u{2191}\u{2192}/j/k  Move / scroll");
            println!("  Enter/l      Open directory or file");
            println!("  b            Parent directory");
            println!("  e            Edit file in $EDITOR");
            println!("  q            Quit / exit viewer");
            println!("  f            File name search");
            println!("  /            Text content search");
            println!("  Alt+c        Toggle case sensitivity");
            println!("  Alt+w        Toggle whole word");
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

fn run_app(dir: &Path) -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = app::run(&mut terminal, dir);

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    if let Err(e) = res {
        eprintln!("Error: {}", e);
    }

    Ok(())
}
