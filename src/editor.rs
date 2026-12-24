use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus};

const FALLBACK_EDITORS: &[&str] = &["edit", "nano", "nvim", "vim", "vi"];

pub fn get_editor() -> Option<String> {
    if let Ok(val) = std::env::var("EDITOR")
        && !val.trim().is_empty()
    {
        return Some(val);
    }
    if let Ok(val) = std::env::var("VISUAL")
        && !val.trim().is_empty()
    {
        return Some(val);
    }

    for &candidate in FALLBACK_EDITORS {
        if command_exists(candidate) {
            return Some(candidate.to_string());
        }
    }

    None
}

fn command_exists(name: &str) -> bool {
    let checker = if cfg!(windows) { "where" } else { "which" };
    Command::new(checker)
        .arg(name)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn open_file(editor: &str, path: &Path) -> io::Result<ExitStatus> {
    let parts = split_command(editor);
    let Some(program) = parts.first() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Empty editor command",
        ));
    };
    Command::new(program).args(&parts[1..]).arg(path).status()
}

/// Split a command string respecting single and double quotes (e.g. `"C:\Program Files\...\Code.exe" --wait`).
fn split_command(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;

    for ch in input.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
            }
            Some(_) => {
                current.push(ch);
            }
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                in_token = true;
            }
            None if ch.is_whitespace() => {
                if in_token {
                    args.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            None => {
                current.push(ch);
                in_token = true;
            }
        }
    }

    if in_token {
        args.push(current);
    }

    args
}

#[cfg(test)]
mod tests {
    use super::split_command;

    #[test]
    fn splits_quoted_editor_commands() {
        assert_eq!(split_command("edit"), vec!["edit"]);
        assert_eq!(split_command("code --wait"), vec!["code", "--wait"]);
        assert_eq!(
            split_command(r#""C:\Program Files\VS Code\Code.exe" --wait"#),
            vec![r"C:\Program Files\VS Code\Code.exe", "--wait"]
        );
        assert_eq!(split_command("'my editor' -w"), vec!["my editor", "-w"]);
        assert!(split_command("   ").is_empty());
    }
}
