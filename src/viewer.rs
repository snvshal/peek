use std::fs;
use std::io;
use std::path::Path;

const MAX_VIEW_SIZE: usize = 100 * 1024;

pub struct ViewContent {
    pub content: String,
    pub is_binary: bool,
    pub truncated: bool,
    pub line_count: usize,
}

pub fn load_file(path: &Path) -> io::Result<ViewContent> {
    let data = fs::read(path)?;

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
