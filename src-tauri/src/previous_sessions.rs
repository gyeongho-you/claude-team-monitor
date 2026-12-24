// "이전 대화 보기" — 팀장이 "새 작업 시작(맥락 초기화)" 등으로 세션을 바꾸기 전에 쓰던 대화를 읽기 전용으로 보여 준다.
// session_history.rs가 기억하는 세션 번호로 claude의 대화 파일만 읽는다(복사해 두지 않으므로 claude가 오래된 파일을 지우면 볼 수 없다).
// 요청받은 sessionId가 그 팀장의 이전 목록에 있을 때만 읽는다 — 화면이 임의의 세션 파일을 열 수 있게 하지 않는다.

use crate::session_registry::{load_leads, LeadRecord};
use crate::transcript::{session_ai_title, session_file_path, session_turns, TranscriptEntry};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 한 번에 보내는 턴 수.
const PAGE_TURNS: usize = 50;
/// 시작·마지막 시각을 찾을 때 파일 앞뒤에서 읽는 크기.
const EDGE_BYTES: u64 = 256 * 1024;
const COUNT_TTL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PreviousSession {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    #[serde(rename = "startedAt", skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(rename = "lastAt", skip_serializing_if = "Option::is_none")]
    pub last_at: Option<i64>,
    /// 시크릿 팀장이면 제목이 있어도 보내지 않는다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TranscriptPage {
    pub entries: Vec<TranscriptEntry>,
    /// entries[0]이 전체에서 몇 번째 턴인지. 0보다 크면 앞에 더 있다.
    pub start: usize,
    pub total: usize,
}

/// 대화 파일을 어디서 어떻게 읽는지 — 시험에서 임시 폴더로 바꾼다.
struct Source<'a> {
    file_of: &'a dyn Fn(&str, &str) -> PathBuf,
    title_of: &'a dyn Fn(&str, &str) -> Option<String>,
    turns_of: &'a dyn Fn(&str, &str) -> Vec<TranscriptEntry>,
}

const REAL: Source<'static> = Source { file_of: &session_file_path, title_of: &session_ai_title, turns_of: &session_turns };

/// 현재 세션을 뺀 이전 세션 번호(최신 것부터).
fn previous_ids(lead: &LeadRecord, remembered_oldest_first: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in remembered_oldest_first.into_iter().rev() {
        if id != lead.session_id && crate::paths::is_safe_id(&id) && !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

fn timestamp_ms(line: &str) -> Option<i64> {
    let rec = serde_json::from_str::<serde_json::Value>(line).ok()?;
    let at = chrono::DateTime::parse_from_rfc3339(rec.get("timestamp")?.as_str()?).ok()?;
    Some(at.timestamp_millis())
}

/// 파일에서 처음과 마지막 기록 시각. 마지막 시각을 못 찾으면 파일 수정 시각을 쓴다.
fn session_times(file: &Path) -> std::io::Result<(Option<i64>, Option<i64>)> {
    let mut f = std::fs::File::open(file)?;
    let meta = f.metadata()?;
    let mut read = |at: u64| -> std::io::Result<String> {
        f.seek(SeekFrom::Start(at))?;
        let mut buf = Vec::new();
        (&mut f).take(EDGE_BYTES).read_to_end(&mut buf)?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    };
    let first = read(0)?.lines().find_map(timestamp_ms);
    let last = read(meta.len().saturating_sub(EDGE_BYTES))?.lines().rev().find_map(timestamp_ms);
    let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64);
    Ok((first, last.or(modified)))
}

fn list_sessions(lead: &LeadRecord, remembered: Vec<String>, src: &Source) -> Vec<PreviousSession> {
    let secret = lead.secret.unwrap_or(false);
    previous_ids(lead, remembered)
        .into_iter()
        .filter_map(|id| {
            // 파일이 없는(claude가 정리한) 세션은 보여 줄 것이 없으므로 뺀다.
            let (started_at, last_at) = session_times(&(src.file_of)(&lead.target_dir, &id)).ok()?;
            let title = if secret { None } else { (src.title_of)(&lead.target_dir, &id) };
            Some(PreviousSession { session_id: id, started_at, last_at, title, secret })
        })
        .collect()
}

fn page_of(lead: &LeadRecord, remembered: Vec<String>, session_id: &str, before: Option<usize>, src: &Source) -> Result<TranscriptPage, String> {
    if !previous_ids(lead, remembered).iter().any(|id| id == session_id) {
        return Err("이 팀장의 이전 대화가 아닙니다.".to_string());
    }
    if !(src.file_of)(&lead.target_dir, session_id).is_file() {
        return Err("대화 파일이 없습니다(claude가 오래된 기록을 정리했을 수 있습니다).".to_string());
    }
    let mut turns = (src.turns_of)(&lead.target_dir, session_id);
    let total = turns.len();
    let end = before.unwrap_or(total).min(total);
    let start = end.saturating_sub(PAGE_TURNS);
    turns.truncate(end);
    Ok(TranscriptPage { entries: turns.split_off(start), start, total })
}

fn find_lead(internal_id: &str) -> Result<LeadRecord, String> {
    load_leads().into_iter().find(|l| !internal_id.is_empty() && l.internal_id.as_deref() == Some(internal_id)).ok_or_else(|| "팀장 기록을 찾을 수 없습니다.".to_string())
}

/// 볼 수 있는 이전 대화 개수(카드 버튼·선택 UI 표시용). 3초마다 불리므로 파일이 있는지 확인한 결과를 잠깐 기억한다.
pub(crate) fn previous_session_count(lead: &LeadRecord) -> usize {
    type Counts = HashMap<String, (Vec<String>, usize, Instant)>;
    static COUNTS: OnceLock<Mutex<Counts>> = OnceLock::new();
    let Some(internal_id) = lead.internal_id.clone() else { return 0 };
    let ids = previous_ids(lead, crate::session_history::previous_session_ids(&internal_id));
    if ids.is_empty() {
        return 0;
    }
    let counts = COUNTS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((known, count, at)) = counts.lock().unwrap_or_else(|e| e.into_inner()).get(&internal_id) {
        if *known == ids && at.elapsed() < COUNT_TTL {
            return *count;
        }
    }
    let count = ids.iter().filter(|id| session_file_path(&lead.target_dir, id).is_file()).count();
    counts.lock().unwrap_or_else(|e| e.into_inner()).insert(internal_id, (ids, count, Instant::now()));
    count
}

#[tauri::command]
pub async fn get_previous_sessions_command(internal_id: String) -> Result<Vec<PreviousSession>, String> {
    tokio::task::spawn_blocking(move || {
        let lead = find_lead(&internal_id)?;
        Ok(list_sessions(&lead, crate::session_history::previous_session_ids(&internal_id), &REAL))
    })
    .await
    .map_err(|e| format!("이전 대화 목록을 읽는 작업이 중단됐습니다: {e}"))?
}

/// `before`번째 턴 앞의 한 쪽을 돌려준다(없으면 맨 끝 쪽).
#[tauri::command]
pub async fn get_previous_transcript_command(internal_id: String, session_id: String, before: Option<usize>) -> Result<TranscriptPage, String> {
    tokio::task::spawn_blocking(move || {
        let lead = find_lead(&internal_id)?;
        page_of(&lead, crate::session_history::previous_session_ids(&internal_id), &session_id, before, &REAL)
    })
    .await
    .map_err(|e| format!("이전 대화를 읽는 작업이 중단됐습니다: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lead(secret: bool) -> LeadRecord {
        serde_json::from_value(serde_json::json!({ "id": "a", "internalId": "ia", "sessionId": "current", "targetDir": "C:/proj", "secret": secret })).unwrap()
    }

    fn turns(n: usize) -> Vec<TranscriptEntry> {
        (0..n).map(|i| TranscriptEntry { time: String::new(), prompt: format!("q{i}"), answer: String::new() }).collect()
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn dir_with(sessions: &[(&str, &str)]) -> Dir {
        let dir = std::env::temp_dir().join(format!("ctm_test_previous_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for (id, text) in sessions {
            std::fs::write(dir.join(format!("{id}.jsonl")), text).unwrap();
        }
        Dir(dir)
    }

    const TWO_LINES: &str = "{\"type\":\"summary\"}\n{\"type\":\"user\",\"timestamp\":\"2026-01-01T00:00:00Z\"}\n{\"type\":\"assistant\",\"timestamp\":\"2026-01-01T00:00:05Z\"}\n";

    #[test]
    fn lists_newest_first_and_skips_missing_files_and_the_current_session() {
        let dir = dir_with(&[("s1", TWO_LINES), ("s3", TWO_LINES), ("current", TWO_LINES)]);
        let file_of = |_: &str, id: &str| dir.0.join(format!("{id}.jsonl"));
        let title_of = |_: &str, id: &str| Some(format!("제목 {id}"));
        let src = Source { file_of: &file_of, title_of: &title_of, turns_of: &|_, _| turns(1) };
        let remembered = ids(&["s1", "s2-deleted", "../x", "current", "s3"]);
        let list = list_sessions(&lead(false), remembered.clone(), &src);
        assert_eq!(list.iter().map(|s| s.session_id.as_str()).collect::<Vec<_>>(), vec!["s3", "s1"]);
        assert_eq!(list[0].title.as_deref(), Some("제목 s3"));
        assert_eq!(list[0].last_at.unwrap() - list[0].started_at.unwrap(), 5000);
        let hidden = list_sessions(&lead(true), remembered, &src);
        assert!(hidden.iter().all(|s| s.secret && s.title.is_none()), "시크릿 팀장의 제목은 화면으로 보내지 않는다");
    }

    #[test]
    fn only_sessions_remembered_for_this_lead_can_be_opened() {
        let dir = dir_with(&[("s1", TWO_LINES), ("current", TWO_LINES), ("other", TWO_LINES)]);
        let file_of = |_: &str, id: &str| dir.0.join(format!("{id}.jsonl"));
        let src = Source { file_of: &file_of, title_of: &|_, _| None, turns_of: &|_, _| turns(3) };
        for refused in ["other", "current", "../s1", ""] {
            assert!(page_of(&lead(false), ids(&["s1", "current"]), refused, None, &src).is_err(), "{refused}");
        }
        assert_eq!(page_of(&lead(false), ids(&["s1"]), "s1", None, &src).unwrap().total, 3);
        assert!(page_of(&lead(false), ids(&["gone"]), "gone", None, &src).is_err(), "파일이 없으면 빈 대화가 아니라 이유를 알린다");
    }

    #[test]
    fn a_long_conversation_is_split_into_pages_from_the_end_without_gaps() {
        let dir = dir_with(&[("s1", TWO_LINES)]);
        let file_of = |_: &str, id: &str| dir.0.join(format!("{id}.jsonl"));
        let src = Source { file_of: &file_of, title_of: &|_, _| None, turns_of: &|_, _| turns(120) };
        let mut seen: Vec<String> = Vec::new();
        let mut before = None;
        loop {
            let page = page_of(&lead(false), ids(&["s1"]), "s1", before, &src).unwrap();
            assert!(page.entries.len() <= PAGE_TURNS);
            seen.splice(0..0, page.entries.iter().map(|t| t.prompt.clone()));
            if page.start == 0 {
                break;
            }
            before = Some(page.start);
        }
        assert_eq!(seen, turns(120).into_iter().map(|t| t.prompt).collect::<Vec<_>>());
        assert!(page_of(&lead(false), ids(&["s1"]), "s1", Some(9999), &src).unwrap().entries.len() == PAGE_TURNS, "범위를 벗어난 위치도 안전하다");
    }
}
