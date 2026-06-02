use std::path::Path;
use std::process::Command;

pub fn get_editor() -> String {
    std::env::var("EDITOR")
        .or_else(|_| std::env::var("VISUAL"))
        .unwrap_or_else(|_| "nano".to_string())
}

pub fn open_file(editor: &str, path: &Path) -> std::io::Result<std::process::ExitStatus> {
    Command::new(editor).arg(path).status()
}
