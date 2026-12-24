use std::fs;
use std::path::Path;

use crate::state::FileEntry;

pub fn read_directory(path: &Path) -> std::io::Result<Vec<FileEntry>> {
    let mut entries = Vec::new();

    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();

        let sym_meta = fs::symlink_metadata(entry.path())?;
        let is_symlink = sym_meta.file_type().is_symlink();

        let is_dir = if is_symlink {
            entry.path().is_dir()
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
            is_dir,
            is_symlink,
            is_executable,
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
