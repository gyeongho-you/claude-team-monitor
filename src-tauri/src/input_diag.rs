// 키보드 입력 진단 기록(renderer/lib/inputDiag.js)을 app_data_dir()/input-diag.log에 덧붙인다.
use std::io::Write;
use std::path::Path;

const MAX_BYTES: u64 = 1024 * 1024; // 넘으면 .old 한 벌만 남기고 새로 시작한다
const MAX_LINES: usize = 500;
const MAX_LINE_CHARS: usize = 200;

fn append_to(path: &Path, lines: &[String]) -> std::io::Result<()> {
    if std::fs::metadata(path).map_or(false, |m| m.len() > MAX_BYTES) {
        std::fs::rename(path, path.with_extension("log.old"))?;
    }
    let mut text = String::new();
    for line in lines.iter().take(MAX_LINES) {
        text.extend(line.chars().take(MAX_LINE_CHARS).filter(|c| !c.is_control()));
        text.push('\n');
    }
    std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(text.as_bytes())
}

#[tauri::command]
pub fn append_input_diag(lines: Vec<String>) -> Result<(), String> {
    let dir = crate::paths::app_data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    append_to(&dir.join("input-diag.log"), &lines).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_and_rotates() {
        let dir = std::env::temp_dir().join(format!("ctm-input-diag-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("input-diag.log");
        append_to(&path, &["a\nb".into()]).unwrap();
        append_to(&path, &["c".into()]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "ab\nc\n");
        std::fs::write(&path, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        append_to(&path, &["d".into()]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "d\n");
        assert!(dir.join("input-diag.log.old").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
