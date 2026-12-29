use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;

use crate::process::{bytes_to_utf8_capped, run_command_capped};
use crate::state::{BrowseGitMark, GitCategory, GitEntry};
use crate::theme;
use crate::viewer;
use unicode_width::UnicodeWidthStr;

pub(crate) const MAX_GIT_STATUS_BYTES: usize = 4 * 1024 * 1024;
const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

pub(crate) type GitStatusGroups = (Vec<GitEntry>, Vec<GitEntry>, Vec<GitEntry>);

pub(crate) struct GitStatusResult {
    pub(crate) groups: GitStatusGroups,
    pub(crate) truncated: bool,
    pub(crate) branch: Option<String>,
}

/// Parse `git status --porcelain -z -uall` output into (staged, unstaged, untracked) groups.
/// In `-z` format, paths are unquoted raw bytes terminated by NUL; renames/copies emit
/// `XY <new_path>\0<old_path>\0`.
pub(crate) fn parse_git_status_z(output: &[u8], repo_root: &Path) -> GitStatusGroups {
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    let mut untracked = Vec::new();

    let mut fields = output.split(|&b| b == 0);
    while let Some(entry) = fields.next() {
        if entry.len() < 4 || entry[2] != b' ' {
            continue;
        }
        let x = entry[0];
        let y = entry[1];

        // In porcelain v1 -z, renames/copies follow the destination path with the source path.
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            let _ = fields.next();
        }

        let display_path = String::from_utf8_lossy(&entry[3..]).into_owned();
        if display_path.is_empty() {
            continue;
        }
        let abs_path = repo_root.join(&display_path);

        // 1. Staged Changes
        if !matches!(x, b' ' | b'?' | b'!') {
            staged.push(GitEntry {
                path: abs_path.clone(),
                display_path: display_path.clone(),
                status: (x as char).to_string(),
                is_header: false,
                category: GitCategory::Staged,
                count: 0,
                is_intent_to_add: false,
            });
        }

        // 2. Unstaged Changes
        if !matches!(y, b' ' | b'?' | b'!') {
            unstaged.push(GitEntry {
                path: abs_path.clone(),
                display_path: display_path.clone(),
                status: (y as char).to_string(),
                is_header: false,
                category: GitCategory::Unstaged,
                count: 0,
                is_intent_to_add: x == b' ' && y == b'A',
            });
        }

        // 3. Untracked Files
        if x == b'?' && y == b'?' {
            untracked.push(GitEntry {
                path: abs_path,
                display_path,
                status: "?".to_string(),
                is_header: false,
                category: GitCategory::Untracked,
                count: 0,
                is_intent_to_add: false,
            });
        }
    }

    (staged, unstaged, untracked)
}

pub(crate) fn read_status(
    repo_root: &Path,
    cancel: Option<&AtomicBool>,
) -> io::Result<GitStatusResult> {
    let mut cmd = Command::new("git");
    cmd.args(["status", "--porcelain", "-z", "-uall"])
        .current_dir(repo_root);
    let output = run_command_capped(&mut cmd, MAX_GIT_STATUS_BYTES, cancel)?;

    if output.cancelled {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    if !output.truncated && !output.status.success() {
        return Err(io::Error::other("Failed to get git status"));
    }

    let bytes = if output.truncated && !output.stdout.ends_with(&[0]) {
        match output.stdout.iter().rposition(|&b| b == 0) {
            Some(pos) => &output.stdout[..=pos],
            None => &[],
        }
    } else {
        &output.stdout
    };

    let mut groups = parse_git_status_z(bytes, repo_root);
    // Porcelain v1 reports deleted intent-to-add files as ` D`, so verify index flags for deletions.
    for entry in &mut groups.1 {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        if !entry.is_intent_to_add && entry.status == "D" {
            entry.is_intent_to_add = is_intent_to_add(repo_root, &entry.path);
        }
    }

    Ok(GitStatusResult {
        groups,
        truncated: output.truncated,
        branch: get_branch(repo_root),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitMetaPaths {
    pub index: PathBuf,
    pub head: PathBuf,
    pub branch_ref: Option<PathBuf>,
    pub packed_refs: PathBuf,
}

fn resolve_git_path(dir: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        dir.join(p)
    }
}

pub(crate) fn metadata_paths(dir: &Path) -> Option<GitMetaPaths> {
    let output = Command::new("git")
        .args([
            "rev-parse",
            "--git-path",
            "index",
            "--git-path",
            "HEAD",
            "--git-path",
            "packed-refs",
        ])
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout.lines().filter(|l| !l.is_empty());
    let index = resolve_git_path(dir, lines.next()?);
    let head = resolve_git_path(dir, lines.next()?);
    let packed_refs = resolve_git_path(dir, lines.next()?);

    // If HEAD is symbolic (normal branch), also resolve its ref file (worktree-safe).
    let branch_ref = std::fs::read_to_string(&head)
        .ok()
        .and_then(|s| s.trim().strip_prefix("ref: ").map(str::to_string))
        .and_then(|ref_name| {
            let ref_out = Command::new("git")
                .args(["rev-parse", "--git-path", &ref_name])
                .current_dir(dir)
                .stdin(Stdio::null())
                .output()
                .ok()?;
            if !ref_out.status.success() {
                return None;
            }
            let raw = String::from_utf8_lossy(&ref_out.stdout);
            raw.lines()
                .find(|l| !l.is_empty())
                .map(|r| resolve_git_path(dir, r))
        });

    Some(GitMetaPaths {
        index,
        head,
        branch_ref,
        packed_refs,
    })
}

pub(crate) fn ignored_paths(dir: &Path, entries: &[(PathBuf, bool)]) -> HashSet<PathBuf> {
    if entries.is_empty() {
        return HashSet::new();
    }

    let mut stdin_bytes = Vec::new();
    let mut lookup: HashMap<String, PathBuf> = HashMap::with_capacity(entries.len());

    for (path, is_dir) in entries {
        let Ok(rel) = path.strip_prefix(dir) else {
            continue;
        };
        let mut key = rel.to_string_lossy().replace('\\', "/");
        if key.is_empty() {
            continue;
        }
        if *is_dir && !key.ends_with('/') {
            key.push('/');
        }
        stdin_bytes.extend_from_slice(key.as_bytes());
        stdin_bytes.push(0);
        lookup.insert(key, path.clone());
    }

    if stdin_bytes.is_empty() {
        return HashSet::new();
    }

    let Ok(mut child) = Command::new("git")
        .args(["check-ignore", "--stdin", "-z"])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return HashSet::new();
    };

    let writer = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&stdin_bytes);
        })
    });

    let mut stdout_buf = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        let mut chunk = [0u8; 8192];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let remaining = MAX_GIT_STATUS_BYTES.saturating_sub(stdout_buf.len());
                    if remaining == 0 {
                        let _ = child.kill();
                        break;
                    }
                    stdout_buf.extend_from_slice(&chunk[..n.min(remaining)]);
                    if stdout_buf.len() >= MAX_GIT_STATUS_BYTES {
                        let _ = child.kill();
                        break;
                    }
                }
            }
        }
    }

    if let Some(h) = writer {
        let _ = h.join();
    }
    let Ok(status) = child.wait() else {
        return HashSet::new();
    };
    // git check-ignore exits 0 when matches are found, 1 when none are ignored.
    if !status.success() {
        return HashSet::new();
    }

    let mut ignored = HashSet::new();
    for field in stdout_buf.split(|&b| b == 0) {
        if field.is_empty() {
            continue;
        }
        let raw = String::from_utf8_lossy(field).replace('\\', "/");
        if let Some(path) = lookup
            .get(&raw)
            .or_else(|| lookup.get(&format!("{}/", raw.trim_end_matches('/'))))
        {
            ignored.insert(path.clone());
        }
    }
    ignored
}

fn show_prefix(dir: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--show-prefix"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let prefix = String::from_utf8_lossy(&output.stdout).replace('\r', "");
    Some(prefix.trim_end_matches('\n').to_string())
}

fn mark_priority(m: BrowseGitMark) -> u8 {
    match m {
        BrowseGitMark::Staged => 1,
        BrowseGitMark::Untracked => 2,
        BrowseGitMark::Unstaged => 3,
    }
}

fn insert_mark(map: &mut HashMap<String, BrowseGitMark>, key: String, mark: BrowseGitMark) {
    match map.get(&key).copied() {
        Some(existing) if mark_priority(existing) >= mark_priority(mark) => {}
        _ => {
            map.insert(key, mark);
        }
    }
}

/// Compute per-entry Git markers relative to `dir` (including propagated parent folder marks).
pub(crate) fn browse_status_marks(
    dir: &Path,
    cancel: Option<&AtomicBool>,
) -> Option<HashMap<String, BrowseGitMark>> {
    let root = repo_root(dir)?;
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
        return None;
    }
    let prefix = show_prefix(dir)?;
    let status = read_status(&root, cancel).ok()?;
    let (staged, unstaged, untracked) = status.groups;
    let mut marks: HashMap<String, BrowseGitMark> = HashMap::new();

    let mut apply = |entries: Vec<GitEntry>, mark: BrowseGitMark| {
        for entry in entries {
            let norm = entry.display_path.replace('\\', "/");
            let Some(rel) = norm.strip_prefix(&prefix) else {
                continue;
            };
            if rel.is_empty() {
                continue;
            }
            insert_mark(&mut marks, rel.to_string(), mark);
            let mut cur = rel;
            while let Some((parent, _)) = cur.rsplit_once('/') {
                if parent.is_empty() {
                    break;
                }
                insert_mark(&mut marks, parent.to_string(), mark);
                cur = parent;
            }
        }
    };

    apply(staged, BrowseGitMark::Staged);
    apply(untracked, BrowseGitMark::Untracked);
    apply(unstaged, BrowseGitMark::Unstaged);
    Some(marks)
}

pub(crate) fn repo_root(dir: &Path) -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!path_str.is_empty()).then(|| PathBuf::from(path_str))
}

pub(crate) fn section_paths(
    dir: &Path,
    section: &str,
    cancel: Option<&AtomicBool>,
) -> io::Result<Vec<PathBuf>> {
    let root = repo_root(dir).ok_or_else(|| io::Error::other("Not a git repository"))?;
    let mut cmd = Command::new("git");
    cmd.args(["status", "--porcelain", "-z", "-uall"])
        .current_dir(&root);
    let output = run_command_capped(&mut cmd, MAX_GIT_STATUS_BYTES, cancel)?;
    if output.cancelled {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    if !output.truncated && !output.status.success() {
        return Err(io::Error::other("Failed to get git status"));
    }
    let bytes = if output.truncated && !output.stdout.ends_with(&[0]) {
        match output.stdout.iter().rposition(|&b| b == 0) {
            Some(pos) => &output.stdout[..=pos],
            None => &[],
        }
    } else {
        &output.stdout
    };
    let (staged, unstaged, untracked) = parse_git_status_z(bytes, &root);
    let items = match section {
        "Staged Changes" => staged,
        "Unstaged Changes" => unstaged,
        "Untracked Files" => untracked,
        _ => Vec::new(),
    };
    Ok(items.into_iter().map(|e| e.path).collect())
}

pub(crate) fn get_branch(dir: &Path) -> Option<String> {
    let output = Command::new("git")
        .args(["symbolic-ref", "--short", "HEAD"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if output.status.success() {
        let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !branch.is_empty() {
            return Some(branch);
        }
    }
    // Fallback to rev-parse
    let output = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if output.status.success() {
        let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !branch.is_empty() {
            return Some(branch);
        }
    }
    None
}

pub(crate) fn has_head(dir: &Path) -> bool {
    Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub(crate) fn commit_message(dir: &Path, message: &str) -> Result<(), String> {
    match Command::new("git")
        .args(["commit", "-m", message])
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !stderr.is_empty() {
                Err(stderr)
            } else if !stdout.is_empty() {
                Err(stdout)
            } else {
                Err("git commit failed".to_string())
            }
        }
        Err(e) => Err(format!("Failed to run git commit: {}", e)),
    }
}

pub(crate) fn run_paths(dir: &Path, args: &[&str], paths: &[PathBuf]) -> Result<(), String> {
    let mut cmd = Command::new("git");
    cmd.arg("--literal-pathspecs")
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null());
    for p in paths {
        cmd.arg(p);
    }
    match cmd.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if err.is_empty() {
                Err(format!("git {} failed", args.join(" ")))
            } else {
                Err(err)
            }
        }
        Err(e) => Err(format!("Failed to run git: {}", e)),
    }
}

pub(crate) fn stage_paths(dir: &Path, paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    if paths.iter().any(|p| p.is_dir()) {
        return run_paths(dir, &["add", "-A", "--"], paths);
    }
    run_paths(dir, &["add", "--"], paths)
}

pub(crate) fn unstage_paths(dir: &Path, paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    if !has_head(dir) {
        return run_paths(dir, &["rm", "--cached", "-r", "--"], paths);
    }
    // Prefer `git restore --staged`; fall back to `git reset HEAD` for older git versions.
    if run_paths(dir, &["restore", "--staged", "--"], paths).is_ok() {
        return Ok(());
    }
    run_paths(dir, &["reset", "HEAD", "--"], paths)
}

fn file_porcelain_xy(
    current_path: &Path,
    file_path: &Path,
    cancel: Option<&AtomicBool>,
) -> Option<(u8, u8)> {
    let mut cmd = Command::new("git");
    cmd.args([
        "--literal-pathspecs",
        "status",
        "--porcelain",
        "-z",
        "-uall",
        "--",
    ])
    .arg(file_path)
    .current_dir(current_path);
    if let Ok(out) = run_command_capped(&mut cmd, MAX_GIT_STATUS_BYTES, cancel)
        && !out.cancelled
        && out.status.success()
        && let Some(entry) = out
            .stdout
            .split(|&b| b == 0)
            .find(|e| e.len() >= 4 && e[2] == b' ')
    {
        return Some((entry[0], entry[1]));
    }
    None
}

fn parse_ls_files_debug_has_ita(output: &str) -> bool {
    const CE_INTENT_TO_ADD: u32 = 0x2000_0000;
    output.lines().any(|line| {
        line.strip_prefix("  size:")
            .and_then(|rest| rest.split("\tflags: ").nth(1))
            .and_then(|hex| u32::from_str_radix(hex.trim(), 16).ok())
            .is_some_and(|flags| flags & CE_INTENT_TO_ADD != 0)
    })
}

/// Returns true if `path` has Git's `CE_INTENT_TO_ADD` (`0x20000000`) index flag set,
/// covering both live (` A`) and deleted (` D`) `git add -N` entries.
pub(crate) fn is_intent_to_add(dir: &Path, path: &Path) -> bool {
    let mut cmd = Command::new("git");
    cmd.args(["--literal-pathspecs", "ls-files", "--debug", "--"])
        .arg(path)
        .current_dir(dir);
    let Ok(out) = run_command_capped(&mut cmd, MAX_GIT_STATUS_BYTES, None) else {
        return false;
    };
    if out.cancelled || !out.status.success() {
        return false;
    }
    parse_ls_files_debug_has_ita(&String::from_utf8_lossy(&out.stdout))
}

pub(crate) fn discard_unstaged(dir: &Path, path: &Path) -> Result<(), String> {
    if matches!(file_porcelain_xy(dir, path, None), Some((b' ', b'A')))
        || is_intent_to_add(dir, path)
    {
        return Err("Cannot discard an intent-to-add file".to_string());
    }
    let target = [path.to_path_buf()];
    // Prefer `git restore`; fall back to `git checkout` for older git versions.
    if run_paths(dir, &["restore", "--"], &target).is_ok() {
        return Ok(());
    }
    run_paths(dir, &["checkout", "--"], &target)
}

pub(crate) fn get_file_git_status(
    current_path: &Path,
    file_path: &Path,
    cancel: Option<&AtomicBool>,
) -> (bool, bool, bool) {
    if let Some((x, y)) = file_porcelain_xy(current_path, file_path, cancel) {
        if x == b'?' && y == b'?' {
            return (false, false, true);
        }
        let has_staged = !matches!(x, b' ' | b'?' | b'!');
        let has_unstaged = !matches!(y, b' ' | b'?' | b'!');
        return (has_staged, has_unstaged, false);
    }
    (false, false, false)
}

fn run_diff_command(cmd: &mut Command, cancel: Option<&AtomicBool>) -> (String, bool) {
    match run_command_capped(cmd, viewer::MAX_VIEW_SIZE, cancel) {
        Ok(out) => {
            if !out.truncated && out.status.code().is_some_and(|c| c > 1) {
                let stderr = String::from_utf8_lossy(&out.stderr);
                return (format!("git diff failed: {}", stderr.trim()), false);
            }
            (
                bytes_to_utf8_capped(&out.stdout, out.truncated),
                out.truncated,
            )
        }
        Err(e) => (format!("Failed to run git diff: {}", e), false),
    }
}

pub(crate) fn diff_unstaged(
    current_path: &Path,
    file_path: &Path,
    cancel: Option<&AtomicBool>,
) -> (String, bool) {
    let mut cmd = Command::new("git");
    cmd.args(["--literal-pathspecs", "diff", "--color=never", "--"])
        .arg(file_path)
        .current_dir(current_path);
    let (diff, truncated) = run_diff_command(&mut cmd, cancel);
    if diff.is_empty() {
        (
            "No unstaged changes in Git for this file".to_string(),
            false,
        )
    } else {
        (diff, truncated)
    }
}

pub(crate) fn diff_staged(
    current_path: &Path,
    file_path: &Path,
    cancel: Option<&AtomicBool>,
) -> (String, bool) {
    let mut cmd = Command::new("git");
    cmd.args([
        "--literal-pathspecs",
        "diff",
        "--cached",
        "--color=never",
        "--",
    ])
    .arg(file_path)
    .current_dir(current_path);
    let (diff, truncated) = run_diff_command(&mut cmd, cancel);
    if diff.is_empty() {
        ("No staged changes in Git for this file".to_string(), false)
    } else {
        (diff, truncated)
    }
}

pub(crate) fn diff_untracked(
    current_path: &Path,
    file_path: &Path,
    cancel: Option<&AtomicBool>,
) -> (String, bool) {
    if file_path.is_dir() {
        return (
            "Cannot diff an untracked directory directly".to_string(),
            false,
        );
    }
    let mut cmd = Command::new("git");
    cmd.args(["diff", "--no-index", "--color=never", "--", NULL_DEVICE])
        .arg(file_path)
        .current_dir(current_path);
    let (diff, truncated) = run_diff_command(&mut cmd, cancel);
    if diff.is_empty() {
        ("No changes in Git for this file".to_string(), false)
    } else {
        (diff, truncated)
    }
}

pub(crate) fn diff_all(
    current_path: &Path,
    section: &str,
    cancel: Option<&AtomicBool>,
) -> Result<(String, bool), String> {
    let mut cmd = Command::new("git");
    match section {
        "Staged Changes" => {
            cmd.args(["diff", "--cached", "--color=never"]);
        }
        "Unstaged Changes" => {
            cmd.args(["diff", "--color=never"]);
        }
        _ => return Ok((String::new(), false)),
    }
    cmd.current_dir(current_path);
    let out = run_command_capped(&mut cmd, viewer::MAX_VIEW_SIZE, cancel)
        .map_err(|e| format!("Failed to run git diff: {}", e))?;
    if out.cancelled {
        return Err("cancelled".to_string());
    }
    if !out.truncated && out.status.code().is_some_and(|c| c > 1) {
        return Err(format!(
            "git diff failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let raw_diff = bytes_to_utf8_capped(&out.stdout, out.truncated);
    let content = if raw_diff.is_empty() {
        match section {
            "Staged Changes" => "No staged changes in Git for this repository".to_string(),
            "Unstaged Changes" => "No unstaged changes in Git for this repository".to_string(),
            _ => "No changes in Git".to_string(),
        }
    } else {
        raw_diff
    };
    Ok((content, out.truncated))
}

pub(crate) fn collect_combined_untracked_diff(
    current_path: &Path,
    paths: &[PathBuf],
    cancel: Option<&AtomicBool>,
) -> (String, bool) {
    let mut diff_bytes = Vec::new();
    let mut truncated = false;
    for path in paths {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            return (String::new(), false);
        }
        if path.is_dir() {
            continue;
        }
        let remaining = viewer::MAX_VIEW_SIZE.saturating_sub(diff_bytes.len());
        if remaining == 0 {
            truncated = true;
            break;
        }
        let mut cmd = Command::new("git");
        cmd.args(["diff", "--no-index", "--color=never", "--", NULL_DEVICE])
            .arg(path)
            .current_dir(current_path);
        if let Ok(out) = run_command_capped(&mut cmd, remaining, cancel)
            && (out.truncated || out.status.code().is_none_or(|c| c <= 1))
            && !out.stdout.is_empty()
        {
            diff_bytes.extend_from_slice(&out.stdout);
            if out.truncated {
                truncated = true;
                break;
            }
            if diff_bytes.len() < viewer::MAX_VIEW_SIZE {
                diff_bytes.push(b'\n');
            }
        }
    }
    (bytes_to_utf8_capped(&diff_bytes, truncated), truncated)
}

pub(crate) fn log(
    current_path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<(String, bool), String> {
    let mut cmd = Command::new("git");
    cmd.args([
        "log",
        "-n",
        "100",
        "--date=short",
        "--decorate=full",
        "--pretty=format:%h%x09%ad%x09%an%x09%D%x09%s",
    ])
    .current_dir(current_path);
    let out = run_command_capped(&mut cmd, viewer::MAX_VIEW_SIZE, cancel)
        .map_err(|e| format!("Failed to run git log: {}", e))?;
    if out.cancelled {
        return Err("cancelled".to_string());
    }
    if out.truncated || out.status.success() {
        let log = bytes_to_utf8_capped(&out.stdout, out.truncated);
        let content = if log.trim().is_empty() {
            "No commits yet".to_string()
        } else {
            log
        };
        return Ok((content, out.truncated));
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if stderr.contains("does not have any commits") {
        return Ok(("No commits yet".to_string(), false));
    }
    Err(if stderr.is_empty() {
        "git log failed".to_string()
    } else {
        stderr
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogRefKind {
    Head,
    Tag,
    Remote,
    Local,
    Other,
}

/// Classify a `--decorate=full` ref and return its short display label.
pub(crate) fn parse_log_ref(raw: &str) -> (String, LogRefKind) {
    if raw == "HEAD" {
        ("HEAD".to_string(), LogRefKind::Head)
    } else if let Some(branch) = raw.strip_prefix("HEAD -> refs/heads/") {
        (format!("HEAD -> {}", branch), LogRefKind::Head)
    } else if let Some(branch) = raw.strip_prefix("HEAD -> ") {
        (format!("HEAD -> {}", branch), LogRefKind::Head)
    } else if let Some(tag) = raw.strip_prefix("tag: refs/tags/") {
        (format!("tag: {}", tag), LogRefKind::Tag)
    } else if let Some(remote) = raw.strip_prefix("refs/remotes/") {
        (remote.to_string(), LogRefKind::Remote)
    } else if let Some(branch) = raw.strip_prefix("refs/heads/") {
        (branch.to_string(), LogRefKind::Local)
    } else if let Some(other) = raw.strip_prefix("refs/") {
        (other.to_string(), LogRefKind::Other)
    } else {
        (raw.to_string(), LogRefKind::Local)
    }
}

/// Compute the aligned author column width (`8..=20`) shared by Log rendering and search.
pub(crate) fn log_author_col_width(content: &str) -> usize {
    content
        .lines()
        .filter_map(|line| line.split('\t').nth(2))
        .map(|a| a.width())
        .max()
        .unwrap_or(8)
        .clamp(8, 20)
}

/// Format a raw `git::log()` line to match the rendered text (shortened refs and truncated author).
pub(crate) fn log_line_for_search(line: &str, author_col_w: usize) -> String {
    let mut parts = line.splitn(5, '\t');
    match (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) {
        (Some(hash), Some(date), Some(author), Some(refs), Some(subject)) => {
            let author_trunc = theme::truncate_right(author, author_col_w);
            let author_pad = author_col_w.saturating_sub(author_trunc.width());
            let author_col = format!("{}{}", author_trunc, " ".repeat(author_pad));
            if refs.is_empty() {
                format!("{}  {}  {}  {}", hash, date, author_col, subject)
            } else {
                let short_refs: Vec<String> =
                    refs.split(", ").map(|r| parse_log_ref(r).0).collect();
                format!(
                    "{}  {}  {}  ({}) {}",
                    hash,
                    date,
                    author_col,
                    short_refs.join(", "),
                    subject
                )
            }
        }
        _ => line.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        collect_combined_untracked_diff, get_file_git_status, parse_git_status_z, section_paths,
    };
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_repo(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("peek_{}_test_{}", name, nanos))
    }

    #[test]
    fn parse_git_status_z_handles_renames_copies_and_special_paths() {
        let root = Path::new("/repo");
        let raw = b"R  new name.txt\0old name.txt\0\
C  copied \"file\".txt\0src file.txt\0\
RM both -> arrow.txt\0orig.txt\0\
\x20M plain.txt\0\
?? sub/new file.txt\0\
?? caf\xc3\xa9.txt\0";

        let (staged, unstaged, untracked) = parse_git_status_z(raw, root);

        assert_eq!(staged.len(), 3);
        assert_eq!(staged[0].display_path, "new name.txt");
        assert_eq!(staged[0].status, "R");
        assert_eq!(staged[0].path, root.join("new name.txt"));
        assert_eq!(staged[1].display_path, "copied \"file\".txt");
        assert_eq!(staged[1].status, "C");
        assert_eq!(staged[2].display_path, "both -> arrow.txt");
        assert_eq!(staged[2].status, "R");

        assert_eq!(unstaged.len(), 2);
        assert_eq!(unstaged[0].display_path, "both -> arrow.txt");
        assert_eq!(unstaged[0].status, "M");
        assert_eq!(unstaged[1].display_path, "plain.txt");
        assert_eq!(unstaged[1].status, "M");

        assert_eq!(untracked.len(), 2);
        assert_eq!(untracked[0].display_path, "sub/new file.txt");
        assert_eq!(untracked[1].display_path, "café.txt");
    }

    #[test]
    fn parse_git_status_z_matches_real_git_repo() {
        let dir = temp_repo("git_status");
        std::fs::create_dir_all(&dir).unwrap();

        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .expect("git must be installed");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            out
        };

        run_git(&["init"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "user.name", "Test User"]);

        std::fs::write(dir.join("old name.txt"), "hello\n").unwrap();
        run_git(&["add", "old name.txt"]);
        run_git(&["commit", "-m", "init"]);

        run_git(&["mv", "old name.txt", "new name.txt"]);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("inside.txt"), "new\n").unwrap();

        let out = run_git(&["status", "--porcelain", "-z", "-uall"]);
        let (staged, unstaged, untracked) = parse_git_status_z(&out.stdout, &dir);

        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].display_path, "new name.txt");
        assert_eq!(staged[0].status, "R");
        assert!(unstaged.is_empty());
        assert_eq!(untracked.len(), 1);
        assert_eq!(untracked[0].display_path, "sub/inside.txt");

        let canonical = |paths: Vec<PathBuf>| -> Vec<PathBuf> {
            paths
                .into_iter()
                .map(|p| std::fs::canonicalize(p).unwrap())
                .collect()
        };
        assert_eq!(
            canonical(section_paths(&dir, "Staged Changes", None).unwrap()),
            vec![std::fs::canonicalize(dir.join("new name.txt")).unwrap()]
        );
        assert_eq!(
            canonical(section_paths(&dir, "Untracked Files", None).unwrap()),
            vec![std::fs::canonicalize(dir.join("sub/inside.txt")).unwrap()]
        );
        // Running from a subdirectory must still resolve paths relative to repo root.
        assert_eq!(
            canonical(section_paths(&dir.join("sub"), "Untracked Files", None).unwrap()),
            vec![std::fs::canonicalize(dir.join("sub/inside.txt")).unwrap()]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn metadata_paths_handles_nested_dirs_and_worktrees() {
        let main_repo = temp_repo("meta_main");
        let worktree_dir = temp_repo("meta_wt");
        let nested = main_repo.join("a").join("b");
        std::fs::create_dir_all(&nested).unwrap();

        let run_git = |cwd: &Path, args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("git must be installed");
            assert!(
                out.status.success(),
                "git {:?} failed in {:?}: {}",
                args,
                cwd,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        run_git(&main_repo, &["init"]);
        run_git(&main_repo, &["config", "user.email", "test@example.com"]);
        run_git(&main_repo, &["config", "user.name", "Test User"]);
        std::fs::write(main_repo.join("file.txt"), "hello\n").unwrap();
        run_git(&main_repo, &["add", "file.txt"]);
        run_git(&main_repo, &["commit", "-m", "init"]);

        // Nested subdirectory inside normal repo resolves to the repo's .git/index, HEAD, and branch ref.
        let nested_meta = super::metadata_paths(&nested).unwrap();
        assert_eq!(
            std::fs::canonicalize(&nested_meta.index).unwrap(),
            std::fs::canonicalize(main_repo.join(".git").join("index")).unwrap()
        );
        assert_eq!(
            std::fs::canonicalize(&nested_meta.head).unwrap(),
            std::fs::canonicalize(main_repo.join(".git").join("HEAD")).unwrap()
        );
        let nested_ref = nested_meta
            .branch_ref
            .as_ref()
            .expect("expected branch ref for normal branch");
        assert!(nested_ref.is_file(), "branch ref missing: {:?}", nested_ref);

        // Linked worktree has a `.git` file pointing into `.git/worktrees/<name>`.
        run_git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "wt-branch",
                worktree_dir.to_str().unwrap(),
            ],
        );
        assert!(worktree_dir.join(".git").is_file());
        let wt_meta = super::metadata_paths(&worktree_dir).unwrap();
        assert!(
            wt_meta.index.is_file(),
            "worktree index missing: {:?}",
            wt_meta.index
        );
        assert!(
            wt_meta.head.is_file(),
            "worktree HEAD missing: {:?}",
            wt_meta.head
        );
        assert!(
            wt_meta.branch_ref.as_ref().is_some_and(|p| p.is_file()),
            "worktree branch ref missing: {:?}",
            wt_meta.branch_ref
        );
        assert_ne!(
            std::fs::canonicalize(&wt_meta.index).unwrap(),
            std::fs::canonicalize(&nested_meta.index).unwrap()
        );

        let _ = std::fs::remove_dir_all(&worktree_dir);
        let _ = std::fs::remove_dir_all(&main_repo);
    }

    #[test]
    fn combined_untracked_diff_includes_nested_files_and_skips_dirs() {
        let dir = temp_repo("untracked_diff");
        std::fs::create_dir_all(dir.join("sub")).unwrap();

        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .expect("git must be installed");
            assert!(out.status.success(), "git {:?} failed", args);
        };
        run_git(&["init"]);

        let nested = dir.join("sub").join("new.txt");
        std::fs::write(&nested, "hello untracked\n").unwrap();

        // Passing the directory directly should be skipped instead of failing.
        let (dir_diff, _) = collect_combined_untracked_diff(&dir, &[dir.join("sub")], None);
        assert!(dir_diff.is_empty());

        // Passing the nested file should produce a valid unified diff.
        let (file_diff, truncated) =
            collect_combined_untracked_diff(&dir, std::slice::from_ref(&nested), None);
        assert!(!truncated);
        assert!(file_diff.contains("+hello untracked"));

        assert_eq!(
            get_file_git_status(&dir, &nested, None),
            (false, false, true)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ignored_paths_detects_ignored_files_and_dirs_only_when_untracked() {
        let dir = temp_repo("ignored_paths");
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();

        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .expect("git must be installed");
            assert!(out.status.success(), "git {:?} failed", args);
        };
        run_git(&["init"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "user.name", "Test User"]);

        std::fs::write(dir.join(".gitignore"), "target/\n*.log\n").unwrap();
        let src_file = dir.join("src").join("main.rs");
        std::fs::write(&src_file, "fn main() {}\n").unwrap();
        let log_file = dir.join("debug.log");
        std::fs::write(&log_file, "log\n").unwrap();
        let target_dir = dir.join("target");
        let target_child = target_dir.join("out.bin");
        std::fs::write(&target_child, "bin\n").unwrap();

        let entries = vec![
            (src_file.clone(), false),
            (log_file.clone(), false),
            (target_dir.clone(), true),
            (target_child.clone(), false),
            (dir.join("tracked.log"), false),
        ];
        std::fs::write(dir.join("tracked.log"), "keep\n").unwrap();
        run_git(&["add", "-f", "tracked.log"]);

        let ignored = super::ignored_paths(&dir, &entries);
        assert!(ignored.contains(&log_file));
        assert!(ignored.contains(&target_dir));
        assert!(ignored.contains(&target_child));
        assert!(!ignored.contains(&src_file));
        assert!(!ignored.contains(&dir.join("tracked.log")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn browse_status_marks_handles_subdirs_and_priority() {
        let dir = temp_repo("browse_marks");
        std::fs::create_dir_all(dir.join("src")).unwrap();

        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .expect("git must be installed");
            assert!(out.status.success(), "git {:?} failed", args);
        };
        run_git(&["init"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "user.name", "Test User"]);

        std::fs::write(dir.join("src").join("staged.rs"), "v1\n").unwrap();
        std::fs::write(dir.join("src").join("both.rs"), "v1\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "init"]);

        // Staged only
        std::fs::write(dir.join("src").join("staged.rs"), "v2\n").unwrap();
        run_git(&["add", "src/staged.rs"]);
        // Both staged and unstaged -> Unstaged priority wins
        std::fs::write(dir.join("src").join("both.rs"), "v2\n").unwrap();
        run_git(&["add", "src/both.rs"]);
        std::fs::write(dir.join("src").join("both.rs"), "v3\n").unwrap();
        // Untracked inside subdir
        std::fs::write(dir.join("src").join("new.rs"), "new\n").unwrap();

        let root_marks = super::browse_status_marks(&dir, None).unwrap();
        assert_eq!(
            root_marks.get("src/staged.rs").copied(),
            Some(crate::state::BrowseGitMark::Staged)
        );
        assert_eq!(
            root_marks.get("src/both.rs").copied(),
            Some(crate::state::BrowseGitMark::Unstaged)
        );
        assert_eq!(
            root_marks.get("src/new.rs").copied(),
            Some(crate::state::BrowseGitMark::Untracked)
        );
        assert_eq!(
            root_marks.get("src").copied(),
            Some(crate::state::BrowseGitMark::Unstaged)
        );

        let sub_marks = super::browse_status_marks(&dir.join("src"), None).unwrap();
        assert_eq!(
            sub_marks.get("staged.rs").copied(),
            Some(crate::state::BrowseGitMark::Staged)
        );
        assert_eq!(
            sub_marks.get("new.rs").copied(),
            Some(crate::state::BrowseGitMark::Untracked)
        );
        assert!(!sub_marks.contains_key("src"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn stage_paths_treats_glob_filenames_literally() {
        let dir = temp_repo("literal_pathspec");
        std::fs::create_dir_all(&dir).unwrap();

        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .expect("git must be installed");
            assert!(out.status.success(), "git {:?} failed", args);
        };
        run_git(&["init"]);
        let star = dir.join("*.txt");
        std::fs::write(&star, "star\n").unwrap();
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        std::fs::write(dir.join("b.txt"), "b\n").unwrap();

        super::stage_paths(&dir, std::slice::from_ref(&star)).unwrap();
        let status = super::read_status(&dir, None).unwrap();
        let (staged, _, untracked) = status.groups;
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].display_path, "*.txt");
        assert_eq!(untracked.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discard_unstaged_restores_file_without_touching_staged_or_other_files() {
        let dir = temp_repo("discard_unstaged");
        std::fs::create_dir_all(&dir).unwrap();
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .expect("git must be installed");
            assert!(out.status.success(), "git {:?} failed", args);
        };
        run_git(&["init"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "user.name", "Test"]);

        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        std::fs::write(&a, "base-a\n").unwrap();
        std::fs::write(&b, "base-b\n").unwrap();
        run_git(&["add", "a.txt", "b.txt"]);
        run_git(&["commit", "-m", "init"]);

        // Stage a change in a.txt, then add an unstaged change on top; also modify b.txt.
        std::fs::write(&a, "staged-a\n").unwrap();
        run_git(&["add", "a.txt"]);
        std::fs::write(&a, "unstaged-a\n").unwrap();
        std::fs::write(&b, "unstaged-b\n").unwrap();

        super::discard_unstaged(&dir, &a).unwrap();
        assert_eq!(
            std::fs::read_to_string(&a).unwrap().replace("\r\n", "\n"),
            "staged-a\n"
        );
        assert_eq!(
            std::fs::read_to_string(&b).unwrap().replace("\r\n", "\n"),
            "unstaged-b\n"
        );

        // Intent-to-add (`git add -N`) must be refused so its contents aren't wiped.
        let ita = dir.join("ita.txt");
        std::fs::write(&ita, "keep-me\n").unwrap();
        run_git(&["add", "-N", "ita.txt"]);
        assert!(super::is_intent_to_add(&dir, &ita));
        assert!(super::discard_unstaged(&dir, &ita).is_err());
        assert_eq!(
            std::fs::read_to_string(&ita).unwrap().replace("\r\n", "\n"),
            "keep-me\n"
        );

        // Deleted intent-to-add (` D`) must also be refused so an empty file isn't recreated.
        let gone = dir.join("gone.txt");
        std::fs::write(&gone, "temp\n").unwrap();
        run_git(&["add", "-N", "gone.txt"]);
        std::fs::remove_file(&gone).unwrap();
        assert!(super::is_intent_to_add(&dir, &gone));
        assert!(super::discard_unstaged(&dir, &gone).is_err());
        assert!(!gone.exists());

        // A genuinely committed empty file that was deleted is NOT intent-to-add and restores cleanly.
        let real_empty = dir.join("real_empty.txt");
        std::fs::write(&real_empty, "").unwrap();
        run_git(&["add", "real_empty.txt"]);
        run_git(&["commit", "-m", "add empty"]);
        std::fs::remove_file(&real_empty).unwrap();
        assert!(!super::is_intent_to_add(&dir, &real_empty));

        let status = super::read_status(&dir, None).unwrap();
        let unstaged = &status.groups.1;
        assert!(
            unstaged
                .iter()
                .find(|e| e.display_path == "ita.txt")
                .unwrap()
                .is_intent_to_add
        );
        assert!(
            unstaged
                .iter()
                .find(|e| e.display_path == "gone.txt")
                .unwrap()
                .is_intent_to_add
        );
        assert!(
            !unstaged
                .iter()
                .find(|e| e.display_path == "real_empty.txt")
                .unwrap()
                .is_intent_to_add
        );

        super::discard_unstaged(&dir, &real_empty).unwrap();
        assert!(real_empty.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_includes_full_ref_decorations() {
        let dir = temp_repo("log_refs");
        std::fs::create_dir_all(&dir).unwrap();
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .expect("git must be installed");
            assert!(out.status.success(), "git {:?} failed", args);
        };
        run_git(&["init", "-b", "main"]);
        run_git(&["config", "user.email", "test@example.com"]);
        run_git(&["config", "user.name", "Test"]);
        std::fs::write(dir.join("file.txt"), "hello\n").unwrap();
        run_git(&["add", "file.txt"]);
        run_git(&["commit", "-m", "initial commit"]);
        run_git(&["tag", "v1.0"]);
        run_git(&["branch", "feature/foo"]);

        let (out, truncated) = super::log(&dir, None).unwrap();
        assert!(!truncated);
        let first_line = out.lines().next().unwrap();
        let cols: Vec<&str> = first_line.splitn(5, '\t').collect();
        assert_eq!(cols.len(), 5);
        assert!(
            cols[3].contains("HEAD -> refs/heads/main"),
            "refs: {:?}",
            cols[3]
        );
        assert!(
            cols[3].contains("refs/heads/feature/foo"),
            "refs: {:?}",
            cols[3]
        );
        assert!(
            cols[3].contains("tag: refs/tags/v1.0"),
            "refs: {:?}",
            cols[3]
        );
        assert_eq!(cols[4], "initial commit");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
