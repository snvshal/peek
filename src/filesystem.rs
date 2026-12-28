use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::state::FileEntry;

#[cfg(test)]
pub fn read_directory(path: &Path, show_hidden: bool) -> std::io::Result<Vec<FileEntry>> {
    read_directory_depth(path, show_hidden, 0)
}

pub fn read_directory_tree(
    root: &Path,
    show_hidden: bool,
    expanded: &HashSet<PathBuf>,
) -> std::io::Result<Vec<FileEntry>> {
    let mut out = Vec::new();
    collect_tree_entries(root, 0, show_hidden, expanded, &mut out)?;
    Ok(out)
}

fn collect_tree_entries(
    dir: &Path,
    depth: usize,
    show_hidden: bool,
    expanded: &HashSet<PathBuf>,
    out: &mut Vec<FileEntry>,
) -> std::io::Result<()> {
    let entries = read_directory_depth(dir, show_hidden, depth)?;
    for mut entry in entries {
        let should_expand = entry.is_dir && !entry.is_symlink && expanded.contains(&entry.path);
        entry.is_expanded = should_expand;
        let child_path = entry.path.clone();
        out.push(entry);
        if should_expand {
            // Ignore unreadable subdirectories so one permission error doesn't break Browse.
            let _ = collect_tree_entries(&child_path, depth + 1, show_hidden, expanded, out);
        }
    }
    Ok(())
}

fn read_directory_depth(
    path: &Path,
    show_hidden: bool,
    depth: usize,
) -> std::io::Result<Vec<FileEntry>> {
    let mut entries = Vec::new();

    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".git" {
            continue;
        }
        let entry_path = entry.path();

        let sym_meta = fs::symlink_metadata(&entry_path)?;
        let is_hidden = is_hidden_entry(&sym_meta);
        if !show_hidden && is_hidden {
            continue;
        }
        let is_symlink = sym_meta.file_type().is_symlink();

        let is_dir = if is_symlink {
            entry_path.is_dir()
        } else {
            sym_meta.is_dir()
        };

        let is_executable = if !is_symlink && !is_dir {
            is_executable_impl(&sym_meta)
        } else {
            false
        };

        let size = if is_dir { 0 } else { sym_meta.len() };

        entries.push(FileEntry {
            name,
            path: entry_path,
            depth,
            is_expanded: false,
            is_dir,
            is_symlink,
            is_executable,
            is_hidden,
            git_ignored: false,
            size,
        });
    }

    entries.sort_by(|a, b| {
        if a.is_dir != b.is_dir {
            b.is_dir.cmp(&a.is_dir)
        } else {
            let a_lower = a.name.to_lowercase();
            let b_lower = b.name.to_lowercase();
            a_lower.cmp(&b_lower)
        }
    });

    Ok(entries)
}

#[cfg(unix)]
fn is_executable_impl(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable_impl(_metadata: &fs::Metadata) -> bool {
    false
}

pub const SUPPORTS_OS_HIDDEN: bool = cfg!(any(windows, target_os = "macos"));

#[cfg(windows)]
pub fn is_hidden_entry(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
}

#[cfg(target_os = "macos")]
pub fn is_hidden_entry(metadata: &fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    const UF_HIDDEN: u32 = 0x8000;
    metadata.st_flags() & UF_HIDDEN != 0
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn is_hidden_entry(_metadata: &fs::Metadata) -> bool {
    // Linux/other Unix have no OS-level hidden file attribute; don't hide dotfiles like .github/.
    false
}

fn has_invalid_segment_chars(seg: &str) -> bool {
    const ALWAYS_INVALID: &[char] = &['/', '\\'];
    #[cfg(windows)]
    const PLATFORM_INVALID: &[char] = &['<', '>', ':', '"', '|', '?', '*'];
    #[cfg(target_os = "macos")]
    const PLATFORM_INVALID: &[char] = &[':'];
    #[cfg(not(any(windows, target_os = "macos")))]
    const PLATFORM_INVALID: &[char] = &[];

    seg.chars()
        .any(|c| c.is_control() || ALWAYS_INVALID.contains(&c) || PLATFORM_INVALID.contains(&c))
}

fn validate_single_name(name: &str, trim: bool) -> io::Result<&str> {
    let checked = if trim { name.trim() } else { name };
    if checked.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Name cannot be empty",
        ));
    }
    if checked == "." || checked == ".." {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid name"));
    }
    if has_invalid_segment_chars(checked) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Name contains invalid characters",
        ));
    }
    Ok(checked)
}

/// Validate a relative path for new file/dir creation, returning (relative PathBuf, top-level entry name).
fn validate_relative_path(raw: &str) -> io::Result<(PathBuf, String)> {
    let trimmed = raw.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Name cannot be empty",
        ));
    }
    let normalized = trimmed.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Absolute paths are not allowed",
        ));
    }

    let mut rel = PathBuf::new();
    let mut first_segment: Option<String> = None;

    for seg in normalized.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Path traversal (.. or .) is not allowed",
            ));
        }
        if has_invalid_segment_chars(seg) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Name contains invalid characters",
            ));
        }
        if first_segment.is_none() {
            first_segment = Some(seg.to_string());
        }
        rel.push(seg);
    }

    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid path"));
    }

    let top = first_segment
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Name cannot be empty"))?;
    Ok((rel, top))
}

/// Create a new file (or directory if `raw` ends with `/` or `\`).
/// Returns the top-level entry name inside `base_dir` to highlight after refresh.
pub fn create_file_or_dir(base_dir: &Path, raw: &str, force_dir: bool) -> io::Result<String> {
    let is_dir = force_dir || raw.trim_end().ends_with(['/', '\\']);
    let (rel, top_name) = validate_relative_path(raw)?;

    // Refuse traversing any existing symlink component (prevents escaping base_dir).
    let mut cur = base_dir.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        if let Ok(meta) = fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "Refusing to traverse symlink '{}'",
                    comp.as_os_str().to_string_lossy()
                ),
            ));
        }
    }

    let target = cur;

    if target.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("'{}' already exists", rel.display()),
        ));
    }

    if is_dir {
        fs::create_dir_all(&target)?;
    } else {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
    }

    Ok(top_name)
}

/// Rename a direct child entry in `base_dir`. Refuses `.git` and overwriting another entry.
pub fn rename_entry(base_dir: &Path, old_name: &str, new_name: &str) -> io::Result<String> {
    let old = validate_single_name(old_name, false)?;
    let new = validate_single_name(new_name, true)?;

    if old == ".git" || new == ".git" {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Cannot rename .git",
        ));
    }
    if old == new {
        return Ok(new.to_string());
    }

    let src = base_dir.join(old);
    let dst = base_dir.join(new);
    let is_case_only = cfg!(windows) && old.to_lowercase() == new.to_lowercase();

    if !is_case_only && dst.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("'{}' already exists", new),
        ));
    }

    fs::rename(&src, &dst)?;
    Ok(new.to_string())
}

/// Delete a direct child entry in `base_dir`. Refuses `.git` and unlinks symlinks without recursing.
pub fn delete_entry(base_dir: &Path, name: &str) -> io::Result<()> {
    let clean = validate_single_name(name, false)?;
    if clean == ".git" {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Cannot delete .git",
        ));
    }

    let target = base_dir.join(clean);
    let meta = fs::symlink_metadata(&target)?;
    if meta.file_type().is_symlink() {
        // On Windows, a directory symlink requires remove_dir; file symlinks use remove_file.
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileTypeExt;
            if meta.file_type().is_symlink_dir() {
                fs::remove_dir(&target)
            } else {
                fs::remove_file(&target)
            }
        }
        #[cfg(not(windows))]
        {
            fs::remove_file(&target)
        }
    } else if meta.is_dir() {
        fs::remove_dir_all(&target)
    } else {
        fs::remove_file(&target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("peek_fs_test_{}_{}", label, nanos));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn create_file_nested_and_no_overwrite() {
        let dir = make_temp_dir("create_file");
        let top = create_file_or_dir(&dir, "sub/hello.txt", false).unwrap();
        assert_eq!(top, "sub");
        assert!(dir.join("sub").join("hello.txt").is_file());

        // Refuses overwrite
        assert!(create_file_or_dir(&dir, "sub/hello.txt", false).is_err());

        // Trailing slash creates directory
        let dtop = create_file_or_dir(&dir, "folder/", false).unwrap();
        assert_eq!(dtop, "folder");
        assert!(dir.join("folder").is_dir());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_traversal_and_invalid_names() {
        let dir = make_temp_dir("validate");
        assert!(create_file_or_dir(&dir, "../escape.txt", false).is_err());
        assert!(create_file_or_dir(&dir, "/abs.txt", false).is_err());
        assert!(create_file_or_dir(&dir, "   ", false).is_err());
        #[cfg(any(windows, target_os = "macos"))]
        assert!(create_file_or_dir(&dir, "bad:name.txt", false).is_err());
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            // ':' and shell metacharacters are legal in Linux file names.
            let created = create_file_or_dir(&dir, "bad:name?.txt", false).unwrap();
            assert_eq!(created, "bad:name?.txt");
            assert!(dir.join("bad:name?.txt").is_file());
        }
        assert!(rename_entry(&dir, ".git", "other").is_err());
        assert!(rename_entry(&dir, "a.txt", "b/c.txt").is_err());
        assert!(delete_entry(&dir, ".git").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_and_delete_roundtrip() {
        let dir = make_temp_dir("rndel");
        create_file_or_dir(&dir, "a.txt", false).unwrap();
        create_file_or_dir(&dir, "mydir", true).unwrap();

        let renamed = rename_entry(&dir, "a.txt", "b.txt").unwrap();
        assert_eq!(renamed, "b.txt");
        assert!(!dir.join("a.txt").exists());
        assert!(dir.join("b.txt").is_file());

        delete_entry(&dir, "b.txt").unwrap();
        assert!(!dir.join("b.txt").exists());

        delete_entry(&dir, "mydir").unwrap();
        assert!(!dir.join("mydir").exists());

        // Existing name with leading space can still be renamed/deleted without trimming source
        fs::write(dir.join(" spaced.txt"), "x").unwrap();
        rename_entry(&dir, " spaced.txt", "clean.txt").unwrap();
        assert!(dir.join("clean.txt").is_file());
        delete_entry(&dir, "clean.txt").unwrap();
        assert!(!dir.join("clean.txt").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hides_os_hidden_entries_by_default() {
        let dir = make_temp_dir("hidden");
        fs::write(dir.join("visible.txt"), "ok").unwrap();
        let dotfile = dir.join(".github_test");
        fs::write(&dotfile, "ci").unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();

        #[cfg(windows)]
        {
            // On Windows, dotfiles without FILE_ATTRIBUTE_HIDDEN stay visible, while .git is always hidden.
            let entries = read_directory(&dir, false).unwrap();
            assert_eq!(entries.len(), 2);
            assert!(
                entries
                    .iter()
                    .any(|e| e.name == ".github_test" && !e.is_hidden)
            );
            assert!(!entries.iter().any(|e| e.name == ".git"));
            assert!(
                !read_directory(&dir, true)
                    .unwrap()
                    .iter()
                    .any(|e| e.name == ".git")
            );

            // Mark a file with the Windows Hidden attribute and verify it's filtered out.
            let hidden_file = dir.join("win_hidden.txt");
            fs::write(&hidden_file, "shh").unwrap();
            let status = std::process::Command::new("attrib")
                .args(["+h", hidden_file.to_str().unwrap()])
                .status()
                .expect("failed to run attrib");
            assert!(status.success(), "attrib +h failed");

            let hidden_off = read_directory(&dir, false).unwrap();
            assert!(!hidden_off.iter().any(|e| e.name == "win_hidden.txt"));

            let hidden_on = read_directory(&dir, true).unwrap();
            let found = hidden_on
                .iter()
                .find(|e| e.name == "win_hidden.txt")
                .unwrap();
            assert!(found.is_hidden);
        }

        #[cfg(not(windows))]
        {
            // Dotfiles without an OS hidden flag stay visible on non-Windows too, while .git is always hidden.
            let entries = read_directory(&dir, false).unwrap();
            assert_eq!(entries.len(), 2);
            assert!(
                entries
                    .iter()
                    .any(|e| e.name == ".github_test" && !e.is_hidden)
            );
            assert!(!entries.iter().any(|e| e.name == ".git"));
            assert!(
                !read_directory(&dir, true)
                    .unwrap()
                    .iter()
                    .any(|e| e.name == ".git")
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tree_loader_expands_only_requested_dirs() {
        let dir = make_temp_dir("tree");
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("inside.txt"), "hi").unwrap();
        fs::write(dir.join("top.txt"), "yo").unwrap();

        // Collapsed: only direct children
        let collapsed = read_directory_tree(&dir, false, &HashSet::new()).unwrap();
        assert_eq!(collapsed.len(), 2);
        assert_eq!(collapsed[0].name, "sub");
        assert!(!collapsed[0].is_expanded);
        assert_eq!(collapsed[0].depth, 0);

        // Expanded: child appears right under sub with depth 1
        let mut expanded = HashSet::new();
        expanded.insert(sub.clone());
        let open = read_directory_tree(&dir, false, &expanded).unwrap();
        assert_eq!(open.len(), 3);
        assert_eq!(open[0].name, "sub");
        assert!(open[0].is_expanded);
        assert_eq!(open[1].name, "inside.txt");
        assert_eq!(open[1].depth, 1);
        assert_eq!(open[2].name, "top.txt");
        assert_eq!(open[2].depth, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn create_file_refuses_symlink_parent_escape() {
        let base = make_temp_dir("sym_base");
        let outside = make_temp_dir("sym_outside");
        let link = base.join("link");
        std::os::unix::fs::symlink(&outside, &link).unwrap();

        let err = create_file_or_dir(&base, "link/escape.txt", false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(!outside.join("escape.txt").exists());

        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&outside);
    }
}
