use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use crate::filesystem;
use crate::process::{
    bytes_to_utf8_capped, drop_partial_last_line, first_stderr_line, run_command_capped,
};
use crate::state::SearchResult;

const MAX_SEARCH_RESULTS: usize = 500;
const MAX_SEARCH_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

pub(super) fn filter_hidden_results(
    results: Vec<SearchResult>,
    base_dir: &Path,
    show_hidden: bool,
) -> Vec<SearchResult> {
    if show_hidden || !filesystem::SUPPORTS_OS_HIDDEN {
        return results;
    }
    let mut cache: std::collections::HashMap<PathBuf, bool> = std::collections::HashMap::new();
    results
        .into_iter()
        .filter(|r| !is_path_or_ancestor_hidden(&r.path, base_dir, &mut cache))
        .collect()
}

fn is_path_or_ancestor_hidden(
    path: &Path,
    base_dir: &Path,
    cache: &mut std::collections::HashMap<PathBuf, bool>,
) -> bool {
    let mut cur = path;
    loop {
        if cur == base_dir {
            return false;
        }
        let hidden = if let Some(&cached) = cache.get(cur) {
            cached
        } else {
            let is_hidden = std::fs::symlink_metadata(cur)
                .map(|m| filesystem::is_hidden_entry(&m))
                .unwrap_or(false);
            cache.insert(cur.to_path_buf(), is_hidden);
            is_hidden
        };
        if hidden {
            return true;
        }
        match cur.parent() {
            Some(parent) => cur = parent,
            None => return false,
        }
    }
}

pub(super) fn run_file_search(
    query: &str,
    dir: &Path,
    case_sensitive: bool,
    whole_word: bool,
    show_hidden: bool,
    cancel: Option<&AtomicBool>,
) -> (Vec<SearchResult>, Option<String>, bool) {
    let mut spawn_err = None;
    for cmd in ["fd", "fdfind"] {
        let mut args: Vec<String> = vec![
            "--hidden".to_string(),
            "--exclude".to_string(),
            ".git".to_string(),
        ];
        if !case_sensitive {
            args.push("-i".to_string());
        }
        args.push("--".to_string());
        args.push(query.to_string());
        let mut command = Command::new(cmd);
        command.args(&args).current_dir(dir);
        match run_command_capped(&mut command, MAX_SEARCH_OUTPUT_BYTES, cancel) {
            Ok(output) => {
                if output.cancelled {
                    return (Vec::new(), None, false);
                }
                if output.truncated || output.status.success() {
                    let complete = drop_partial_last_line(&output.stdout, output.truncated);
                    let stdout = bytes_to_utf8_capped(complete, output.truncated);
                    let mut results =
                        filter_hidden_results(parse_file_output(&stdout, dir), dir, show_hidden);
                    if whole_word {
                        let lower_query = query.to_lowercase();
                        results.retain(|r| {
                            let name = r.content.as_str();
                            let lower_name = if case_sensitive {
                                name.to_string()
                            } else {
                                name.to_lowercase()
                            };
                            let search = if case_sensitive {
                                query.to_string()
                            } else {
                                lower_query.clone()
                            };
                            is_whole_word(&lower_name, &search)
                        });
                    }
                    let truncated = output.truncated || results.len() > MAX_SEARCH_RESULTS;
                    results.truncate(MAX_SEARCH_RESULTS);
                    return (results, None, truncated);
                }
                let msg = first_stderr_line(
                    &output.stderr,
                    &format!("{} failed ({})", cmd, output.status),
                );
                return (Vec::new(), Some(msg), false);
            }
            Err(e) => {
                spawn_err = Some(e);
            }
        }
    }
    let err = if spawn_err.is_some_and(|e| e.kind() == io::ErrorKind::NotFound) {
        "fd/fdfind not found — install fd for file search".to_string()
    } else {
        "Failed to run fd/fdfind".to_string()
    };
    (Vec::new(), Some(err), false)
}

fn parse_file_output(output: &str, base_dir: &Path) -> Vec<SearchResult> {
    output
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            let rel = l.strip_prefix("./").unwrap_or(l);
            SearchResult {
                path: base_dir.join(rel),
                line: 0,
                content: rel.to_string(),
            }
        })
        .collect()
}

pub(super) fn run_content_search(
    query: &str,
    dir: &Path,
    case_sensitive: bool,
    whole_word: bool,
    show_hidden: bool,
    cancel: Option<&AtomicBool>,
) -> (Vec<SearchResult>, Option<String>, bool) {
    let mut args: Vec<String> = vec![
        "--no-heading".to_string(),
        "-n".to_string(),
        "--hidden".to_string(),
        "--glob".to_string(),
        "!.git".to_string(),
    ];
    if case_sensitive {
        args.push("--case-sensitive".to_string());
    } else {
        args.push("--ignore-case".to_string());
    }
    if whole_word {
        args.push("--word-regexp".to_string());
    }
    args.push("--".to_string());
    args.push(query.to_string());
    let mut command = Command::new("rg");
    command.args(&args).current_dir(dir);
    match run_command_capped(&mut command, MAX_SEARCH_OUTPUT_BYTES, cancel) {
        Ok(output) => {
            if output.cancelled {
                return (Vec::new(), None, false);
            }
            if output.truncated {
                let complete = drop_partial_last_line(&output.stdout, true);
                let stdout = bytes_to_utf8_capped(complete, true);
                let mut results =
                    filter_hidden_results(parse_search_output(&stdout, dir), dir, show_hidden);
                results.truncate(MAX_SEARCH_RESULTS);
                return (results, None, true);
            }
            match output.status.code() {
                Some(0) => {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    let mut results =
                        filter_hidden_results(parse_search_output(&stdout, dir), dir, show_hidden);
                    let truncated = results.len() > MAX_SEARCH_RESULTS;
                    results.truncate(MAX_SEARCH_RESULTS);
                    (results, None, truncated)
                }
                // rg exits 1 when there are simply no matches.
                Some(1) => (Vec::new(), None, false),
                _ => {
                    let msg = first_stderr_line(
                        &output.stderr,
                        &format!("rg failed ({})", output.status),
                    );
                    (Vec::new(), Some(msg), false)
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (
            Vec::new(),
            Some("rg not found — install ripgrep for text search".to_string()),
            false,
        ),
        Err(e) => (Vec::new(), Some(format!("Failed to run rg: {}", e)), false),
    }
}

fn parse_search_output(output: &str, base_dir: &Path) -> Vec<SearchResult> {
    output
        .lines()
        .filter_map(|line| {
            if line.is_empty() {
                return None;
            }
            let bytes = line.as_bytes();
            let colon_positions: Vec<usize> = bytes
                .iter()
                .enumerate()
                .filter(|&(_, &b)| b == b':')
                .map(|(i, _)| i)
                .collect();
            if colon_positions.len() < 2 {
                return None;
            }
            // Fast path: assume first colon pair is path:line
            let first_num_end = colon_positions[1];
            if let Ok(line_num) = line[colon_positions[0] + 1..first_num_end].parse::<usize>() {
                let path = base_dir.join(&line[..colon_positions[0]]);
                let content = line[colon_positions[1] + 1..].to_string();
                return Some(SearchResult {
                    path,
                    line: line_num,
                    content,
                });
            }
            // Fallback: path contains colons (Windows drive or colons in filename).
            // Find the first :NUMBER: pair that works as a line number.
            for i in 1..colon_positions.len() - 1 {
                let num_start = colon_positions[i] + 1;
                let num_end = colon_positions[i + 1];
                if let Ok(line_num) = line[num_start..num_end].parse::<usize>() {
                    let path = base_dir.join(&line[..colon_positions[i]]);
                    let content = line[colon_positions[i + 1] + 1..].to_string();
                    return Some(SearchResult {
                        path,
                        line: line_num,
                        content,
                    });
                }
            }
            None
        })
        .collect()
}

fn is_whole_word(text: &str, query: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let chars: Vec<char> = text.chars().collect();
    let query_len = query.chars().count();
    text.match_indices(query).any(|(byte_pos, _)| {
        let char_pos = text[..byte_pos].chars().count();
        let before_ok = char_pos == 0 || !is_word(chars[char_pos - 1]);
        let after_ok = char_pos + query_len >= chars.len() || !is_word(chars[char_pos + query_len]);
        before_ok && after_ok
    })
}

#[cfg(test)]
mod tests {
    use super::is_whole_word;

    #[test]
    fn whole_word_checks_later_occurrences() {
        assert!(is_whole_word("foobar-foo.txt", "foo"));
        assert!(!is_whole_word("foobar.txt", "foo"));
        assert!(is_whole_word("foo_bar-foo", "foo"));
        assert!(!is_whole_word("foo", ""));
    }
}
