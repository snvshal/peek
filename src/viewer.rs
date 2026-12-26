use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

pub(crate) const MAX_VIEW_SIZE: usize = 100 * 1024;

pub struct ViewContent {
    pub content: String,
    pub is_binary: bool,
    pub truncated: bool,
    pub line_count: usize,
}

pub fn load_file(path: &Path) -> io::Result<ViewContent> {
    let file = File::open(path)?;
    let mut data = Vec::new();
    // Read at most MAX_VIEW_SIZE + 1 bytes so huge files never blow up memory.
    file.take(MAX_VIEW_SIZE as u64 + 1).read_to_end(&mut data)?;

    let is_binary = data.contains(&0);
    if is_binary {
        return Ok(ViewContent {
            content: String::new(),
            is_binary: true,
            truncated: false,
            line_count: 0,
        });
    }

    let truncated = data.len() > MAX_VIEW_SIZE;
    let end = data.len().min(MAX_VIEW_SIZE);
    let content = String::from_utf8_lossy(&data[..end]).to_string();
    let line_count = content.lines().count();

    Ok(ViewContent {
        content,
        is_binary: false,
        truncated,
        line_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn truncates_large_files_without_reading_all() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("peek_viewer_test_{}.txt", nanos));
        let big = "a".repeat(MAX_VIEW_SIZE + 4096);
        fs::write(&path, &big).unwrap();

        let view = load_file(&path).unwrap();
        assert!(!view.is_binary);
        assert!(view.truncated);
        assert_eq!(view.content.len(), MAX_VIEW_SIZE);

        let _ = fs::remove_file(&path);
    }
}
