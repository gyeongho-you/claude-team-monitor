// 이번 청크 — get-lead-transcript(main.ts:2638-2643)의 포팅. daily-journal 기록(read_journal_entries,
// live_rows.rs가 이미 포팅해뒀다)을 우선 신뢰하고, 거기 없는(원본 세션 파일에는 있는) 뒷부분만
// 원본 세션 파일(~/.claude/projects/<cwd 인코딩>/<sessionId>.jsonl)에서 보완해서 이어붙인다
// (fillMissingTranscriptFromRawSession, main.ts:557-579) — 완전히 원본으로 교체하지 않는다.

use crate::live_rows::{encode_project_dir_name, read_journal_entries, resolve_project_name};
use crate::paths::projects_dir;
use crate::session_lines::{find_line_backwards, next_line_start, LineCursor, ReadOutcome, ReaderCache};
use crate::session_registry::load_leads;
use chrono::Local;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TranscriptEntry {
    pub time: String,
    pub prompt: String,
    pub answer: String,
}

// formatRawSessionTimestamp(main.ts)와 동일 — ISO8601 타임스탬프를 daily-journal과 같은
// "YYYY-MM-DD HH:MM"(로컬 시각, 분 단위) 포맷으로 바꾼다. 파싱 실패하면 빈 문자열.
fn format_raw_session_timestamp(iso: Option<&str>) -> String {
    let Some(iso) = iso else { return String::new() };
    let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso) else { return String::new() };
    dt.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string()
}

// 팀장이 team-lead 스킬로 git worktree에 들어가서 작업하면(EnterWorktree, 흔한 패턴), claude
// CLI 자신의 원본 세션 파일은 실제로 작업 중인 worktree 하위 디렉토리까지 포함해 인코딩된 폴더에
// 남는다(실측 확인: "<원래 cwd 인코딩>--claude-worktrees-<이름>" 폴더). 그런데 leads.json의
// targetDir은 팀장을 처음 띄울 때 등록한 원래 디렉토리 그대로라 이 worktree 접미사를 모른다 —
// 그 결과 원본 파일을 못 찾아서(fill_missing_transcript_from_raw_session_at이 fail-open으로
// daily-journal 기록만 신뢰) 지금 턴이 아직 안 끝나(Stop 훅 전) daily-journal에 아무것도 안 남은
// 동안은 채팅창이 그 사이 진행 상황을 전혀 못 보여준다(실사용 재현: 업무가 들어가도 그걸 인지 못
// 하고 "먹통일 수 있습니다"로 오판). 원래 경로가 없으면 이 worktree 접미사가 붙은 폴더들 중 이
// 세션 파일을 가진 걸 찾아서 대신 쓴다 — 접두사를 "--claude-worktrees-"까지 정확히 요구해서, 이름
// 뒤쪽이 우연히 겹치는 무관한 다른 프로젝트 폴더를 잘못 집는 일이 없게 한다.
pub(crate) fn session_file_path(cwd: &str, session_id: &str) -> PathBuf {
    session_file_path_in(&projects_dir(), cwd, session_id)
}

/// 팀장 세션 원본 파일의 마지막 수정 시각(ms) — daily-journal 기록이 없는 세션(시크릿 모드 등)도
/// "마지막으로 대화한 시각"을 알 수 있게 하는 보조 기준이다(히스토리 정렬용). 파일이 없으면 None.
pub(crate) fn session_last_modified_ms(cwd: &str, session_id: &str) -> Option<i64> {
    let modified = std::fs::metadata(session_file_path(cwd, session_id)).ok()?.modified().ok()?;
    modified.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as i64)
}

/// 세션 파일 위치를 찾은(또는 못 찾은) 결과 — 화면 갱신마다 projects 폴더 전체를 훑지 않게 기억한다.
type LocateKey = (PathBuf, String, String);
enum Located {
    Found(PathBuf),
    /// 못 찾은 시각. 세션 파일은 뒤늦게 생기므로 잠깐만 믿는다.
    Missing(std::time::Instant),
}
const LOCATE_MISS_TTL: std::time::Duration = std::time::Duration::from_secs(10);
const LOCATE_CACHE_MAX: usize = 2000;

/// 세션 원본 파일 경로. 순서: ① 등록된 폴더 ② 그 폴더의 worktree ③ 다른 모든 프로젝트 폴더(세션이 도중에 다른 폴더로 옮겨 간 경우 — sessionId는 고유하므로 이름이 같으면 같은 세션이다).
/// 어디에도 없으면 ①의 경로를 돌려준다. sessionId가 파일 이름으로 쓸 수 없는 값이면(경로 조작 시도 포함) 존재할 수 없는 경로를 돌려준다.
fn session_file_path_in(projects_dir: &Path, cwd: &str, session_id: &str) -> PathBuf {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<LocateKey, Located>>> = OnceLock::new();

    let prefix = encode_project_dir_name(cwd);
    if !crate::paths::is_safe_id(session_id) {
        return projects_dir.join(&prefix).join("invalid session id.jsonl");
    }
    let filename = format!("{session_id}.jsonl");
    let expected = projects_dir.join(&prefix).join(&filename);
    if expected.exists() {
        return expected;
    }
    let key = (projects_dir.to_path_buf(), prefix.clone(), session_id.to_string());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    match cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        Some(Located::Found(p)) if p.exists() => return p.clone(),
        Some(Located::Missing(at)) if at.elapsed() < LOCATE_MISS_TTL => return expected,
        _ => {}
    }
    let found = search_session_file(projects_dir, &format!("{prefix}--claude-worktrees-"), &filename);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= LOCATE_CACHE_MAX {
        guard.clear();
    }
    guard.insert(key, found.clone().map_or_else(|| Located::Missing(std::time::Instant::now()), Located::Found));
    found.unwrap_or(expected)
}

/// 이 팀장의 worktree 폴더에 있는 것을 먼저, 없으면 다른 폴더에 있는 것 중 가장 최근에 바뀐 것을 고른다.
fn search_session_file(projects_dir: &Path, worktree_prefix: &str, filename: &str) -> Option<PathBuf> {
    let mut elsewhere: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(projects_dir).ok()?.flatten() {
        let candidate = entry.path().join(filename);
        let Ok(meta) = std::fs::metadata(&candidate) else { continue };
        if entry.file_name().to_string_lossy().starts_with(worktree_prefix) {
            return Some(candidate);
        }
        elsewhere.push((meta.modified().unwrap_or(std::time::UNIX_EPOCH), candidate));
    }
    elsewhere.into_iter().max_by_key(|(at, _)| *at).map(|(_, p)| p)
}

fn text_blocks(content: &serde_json::Value) -> Vec<String> {
    let Some(arr) = content.as_array() else { return Vec::new() };
    arr.iter()
        .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
        .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

// readRawSessionTranscript(main.ts:508-556)와 동일 — type:"user"/"assistant" 메시지가 순서대로
// 나열된 원본 세션 파일을 파싱한다. message.content가 문자열이거나(구버전) text/tool_result 블록이
// 섞인 배열일 수 있다. tool_result만 있는 user 메시지는 도구 실행 결과일 뿐 사람이 보낸 프롬프트가
// 아니므로 건너뛴다 — 그 외(문자열이거나 text 블록이 있는 경우)는 새 턴의 시작으로 보고, 그 다음에
// 오는 assistant 메시지들의 text 블록을 모아 답변으로 짝짓는다.
// 원본 세션 파일은 수백 MB까지 커지므로 파일마다 읽던 상태를 기억해 두고 추가된 줄만 이어서 해석한다(session_lines.rs).

/// 한 파일을 이어 읽으며 턴을 모으는 상태.
#[derive(Default)]
struct TurnReader {
    cursor: Option<LineCursor>,
    turns: TurnCollector,
}

impl TurnReader {
    fn starting_at(offset: u64, keep_last: Option<usize>) -> Self {
        Self { cursor: Some(LineCursor::starting_at(offset)), turns: TurnCollector { keep_last, ..Default::default() } }
    }

    /// 추가된 줄을 반영한다. 파일이 바뀌어 처음부터 다시 읽어야 하면 false.
    fn advance(&mut self, file: &Path) -> std::io::Result<bool> {
        let Self { cursor, turns } = self;
        let cursor = cursor.get_or_insert_with(|| LineCursor::starting_at(0));
        Ok(cursor.read_new(file, &mut |line| turns.feed(line))? != ReadOutcome::Replaced)
    }

    fn snapshot(&self) -> Vec<(TranscriptEntry, bool)> {
        let partial = self.cursor.as_ref().map(LineCursor::partial).unwrap_or("");
        // 줄바꿈 없이 끝난 마지막 줄이 이미 온전한 기록이면 이번 화면에만 반영한다(쓰는 중이면 JSON으로 해석되지 않아 무시된다).
        if !partial.trim().is_empty() && serde_json::from_str::<serde_json::Value>(partial).is_ok() {
            let mut turns = self.turns.clone();
            turns.feed(partial);
            return turns.finished();
        }
        self.turns.finished()
    }
}

/// 세션 전체를 읽는다. 처음 한 번만 전체를 해석하고 그 뒤로는 추가분만 해석한다.
fn read_all_turns(file: &Path) -> Vec<TranscriptEntry> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<ReaderCache<TurnReader>> = OnceLock::new();
    let reader = CACHE.get_or_init(|| ReaderCache::new(8)).get(file);
    let mut reader = reader.lock().unwrap_or_else(|e| e.into_inner());
    let ok = match reader.advance(file) {
        Ok(true) => true,
        Ok(false) => {
            *reader = TurnReader::default();
            reader.advance(file).unwrap_or(false)
        }
        Err(_) => false,
    };
    if !ok {
        *reader = TurnReader::default(); // 도중에 실패한 상태를 이어 쓰면 줄이 빠지거나 겹친다
        return Vec::new();
    }
    reader.snapshot().into_iter().map(|(e, _)| e).collect()
}

// 팀장이 일하는 도중에 데몬 reply(또는 팀원의 SendMessage)로 들어온 메시지는 일반 user 기록이 아니라
// attachment(type=queued_command, prompt=원문)로 남는다(실측 2026-10-22) — 일지(daily-journal)에도 안 남는다. 터미널에서 일하는
// 중간에 입력한 것과 같은 메시지라 새 턴의 시작으로 취급한다(그 뒤 이어지는 assistant 텍스트가 이 메시지의 답변이 된다).
// 완료 알림(<task-notification>)도 같은 형태로 들어오지만 지금까지 대화창에 안 보이던 것이라 계속 제외한다.
fn queued_command_prompt(rec: &serde_json::Value) -> Option<String> {
    let att = rec.get("attachment")?;
    if att.get("type")?.as_str()? != "queued_command" {
        return None;
    }
    let prompt = att.get("prompt")?.as_str()?;
    if prompt.trim().is_empty() || prompt.contains("<task-notification>") {
        return None;
    }
    Some(prompt.to_string())
}

/// 줄을 하나씩 받아 턴으로 묶는다. 각 턴에 "끼어든 메시지에서 온 것인가"를 함께 기억한다.
#[derive(Clone, Default)]
struct TurnCollector {
    done: Vec<(TranscriptEntry, bool)>,
    current: Option<(String, String, bool)>, // (time, prompt, injected)
    answer: Vec<String>,
    /// 있으면 끝난 턴을 이만큼만 남긴다.
    keep_last: Option<usize>,
}

impl TurnCollector {
    fn current_turn(&self) -> Option<(TranscriptEntry, bool)> {
        let (time, prompt, injected) = self.current.as_ref()?;
        Some((TranscriptEntry { time: time.clone(), prompt: prompt.clone(), answer: self.answer.join("\n").trim().to_string() }, *injected))
    }

    fn start_turn(&mut self, rec: &serde_json::Value, prompt: String, injected: bool) {
        self.done.extend(self.current_turn());
        if let Some(keep) = self.keep_last {
            let extra = self.done.len().saturating_sub(keep);
            self.done.drain(..extra);
        }
        self.answer.clear();
        let time = format_raw_session_timestamp(rec.get("timestamp").and_then(|t| t.as_str()));
        self.current = Some((time, prompt, injected));
    }

    fn feed(&mut self, line: &str) {
        if line.trim().is_empty() {
            return;
        }
        let Ok(rec) = serde_json::from_str::<serde_json::Value>(line) else { return };
        match rec.get("type").and_then(|t| t.as_str()).unwrap_or("") {
            "user" => {
                if let Some(text) = user_prompt(&rec) {
                    self.start_turn(&rec, text, false);
                }
            }
            "attachment" => {
                if let Some(text) = queued_command_prompt(&rec) {
                    self.start_turn(&rec, text, true);
                }
            }
            "assistant" if self.current.is_some() => {
                if let Some(content) = rec.get("message").and_then(|m| m.get("content")) {
                    self.answer.extend(text_blocks(content));
                }
            }
            _ => {}
        }
    }

    fn finished(&self) -> Vec<(TranscriptEntry, bool)> {
        let mut out = self.done.clone();
        out.extend(self.current_turn());
        out
    }
}

/// user 기록이 사람이 보낸 메시지면 그 글. 도구 실행 결과만 있는 기록은 새 턴이 아니다.
fn user_prompt(rec: &serde_json::Value) -> Option<String> {
    let content = rec.get("message")?.get("content")?;
    let text = match content.as_str() {
        Some(s) => s.to_string(),
        None => text_blocks(content).join("\n"),
    };
    (!text.trim().is_empty()).then_some(text)
}

// 대화의 기본 출처는 claude가 직접 쓰는 원본 세션 파일이다(턴이 끝나야 기록되는 daily-journal 플러그인은 기록이 빠지거나 늦어지는 일이 잦았다).
// 끼어든 메시지(queued_command)도 원본 파서가 이미 새 턴으로 읽는다. daily-journal은 원본에서 대화를 하나도 못 읽을 때만 쓰는 읽기 전용 보조다.

/// 원본 파일은 있는데 대화를 하나도 못 읽는 세션을 앱 로그에 한 번만 남긴다 — claude의 기록 형식이 바뀌었을 때 알아챌 수 있게 한다.
fn warn_if_unreadable_once(file: &Path) {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static WARNED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    let big_enough = std::fs::metadata(file).map(|m| m.len() > 2048).unwrap_or(false);
    if !big_enough {
        return;
    }
    let first = WARNED.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap_or_else(|e| e.into_inner()).insert(file.to_path_buf());
    if first {
        crate::logging::log_critical(&format!("[transcript] 세션 파일은 있는데 대화를 하나도 읽지 못했습니다(기록 형식이 바뀌었을 수 있음): {}", file.display()));
    }
}

fn journal_turns(project_name: &str, session_id: &str) -> Vec<TranscriptEntry> {
    read_journal_entries(project_name)
        .into_iter()
        .filter(|e| e.session_id == session_id)
        .map(|e| TranscriptEntry { time: e.time, prompt: e.prompt, answer: e.answer })
        .collect()
}

/// 세션의 전체 대화 — 원본 세션 파일 기준, 거기서 못 읽으면 daily-journal 기록(있다면).
pub(crate) fn get_transcript(project_name: &str, session_id: &str, cwd: &str) -> Vec<TranscriptEntry> {
    let file = session_file_path(cwd, session_id);
    let raw = read_all_turns(&file);
    if !raw.is_empty() {
        return raw;
    }
    warn_if_unreadable_once(&file);
    journal_turns(project_name, session_id)
}

const TAIL_WINDOWS: [u64; 3] = [256 * 1024, 2 * 1024 * 1024, 16 * 1024 * 1024];
/// 위 범위에 사용자 메시지가 하나도 없을 때 더 거슬러 올라가는 상한(긴 자율 작업 한 턴이 16MB를 넘는 경우가 있다).
const TAIL_BACKWARD_LIMIT: u64 = 256 * 1024 * 1024;
const TAIL_KEEP_TURNS: usize = 8;

/// 최근 턴이 들어 있는 곳부터 읽기 시작하는 상태를 만든다. 끝에서부터 범위를 넓히고, 그래도 없으면 마지막 사용자 메시지를 거슬러 찾는다.
fn open_tail(file: &Path) -> std::io::Result<TurnReader> {
    let len = std::fs::metadata(file)?.len();
    let mut earliest = 0;
    let mut reader = TurnReader::default();
    for window in TAIL_WINDOWS {
        earliest = next_line_start(file, len.saturating_sub(window), len)?;
        reader = TurnReader::starting_at(earliest, Some(TAIL_KEEP_TURNS));
        reader.advance(file)?;
        if earliest == 0 || !reader.snapshot().is_empty() {
            return Ok(reader);
        }
    }
    let starts_turn = |line: &str| {
        // 대부분의 줄은 해석하지 않고 넘긴다.
        (line.contains("\"user\"") || line.contains("queued_command")) && {
            let mut probe = TurnCollector::default();
            probe.feed(line);
            probe.current.is_some()
        }
    };
    if let Some(at) = find_line_backwards(file, earliest, TAIL_BACKWARD_LIMIT, &starts_turn)? {
        reader = TurnReader::starting_at(at, Some(TAIL_KEEP_TURNS));
        reader.advance(file)?;
    }
    Ok(reader)
}

/// 파일 끝부분의 최근 턴(최대 TAIL_KEEP_TURNS개). 시작 위치를 한 번 찾으면 그 뒤로는 추가된 줄만 읽는다 — 팀장이 여러 명이고 세션 파일이 수십~백 MB라(실측)
/// 매 폴링마다 끝부분을 다시 읽고 넓히면 보드 새로고침이 수 초씩 걸린다(전송 버튼이 "전송 중..."에 오래 멈춘 원인).
fn read_tail_turns(file: &Path) -> Vec<TranscriptEntry> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<ReaderCache<Option<TurnReader>>> = OnceLock::new();
    let slot = CACHE.get_or_init(|| ReaderCache::new(256)).get(file);
    let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
    let still_valid = slot.as_mut().is_some_and(|r| r.advance(file).unwrap_or(false));
    if !still_valid {
        *slot = open_tail(file).ok();
    }
    let turns: Vec<TranscriptEntry> = slot.as_ref().map(|r| r.snapshot().into_iter().map(|(e, _)| e).collect()).unwrap_or_default();
    let extra = turns.len().saturating_sub(TAIL_KEEP_TURNS);
    turns.into_iter().skip(extra).collect()
}

/// claude가 세션 기록에 자동으로 남기는 주제("ai-title")의 마지막 값. 처음 한 번만 전체를 훑고 그 뒤로는 추가된 줄만 본다.
#[derive(Default)]
struct TitleReader {
    cursor: Option<LineCursor>,
    title: Option<String>,
}

fn ai_title_of(line: &str) -> Option<String> {
    if !line.contains("\"ai-title\"") {
        return None;
    }
    let rec = serde_json::from_str::<serde_json::Value>(line).ok()?;
    if rec.get("type")?.as_str()? != "ai-title" {
        return None;
    }
    Some(rec.get("aiTitle")?.as_str()?.to_string()).filter(|t| !t.is_empty())
}

/// 대화 주제 — claude가 붙인 제목, 없으면(--name으로 띄운 세션에는 제목이 안 붙는다) 사용자의 최근 요청 한 줄.
pub(crate) fn session_topic(cwd: &str, session_id: &str) -> Option<String> {
    let file = session_file_path(cwd, session_id);
    ai_title_in_file(&file).or_else(|| file.exists().then(|| topic_from_turns(&read_tail_turns(&file))).flatten())
}

const TOPIC_MAX_CHARS: usize = 60;

fn topic_from_turns(turns: &[TranscriptEntry]) -> Option<String> {
    turns.iter().rev().find_map(|t| request_line(&t.prompt))
}

/// 사용자가 쓴 첫 줄만 뽑는다. 앱이 넣은 알림과 다른 세션의 메시지는 주제가 아니므로 None.
fn request_line(prompt: &str) -> Option<String> {
    if prompt.contains("[알림]") || prompt.contains("<task-notification>") || prompt.contains("<cross-session-message") {
        return None;
    }
    let text = match prompt.split_once("<command-args>") {
        Some((_, args)) => args.split("</command-args>").next().unwrap_or(args),
        None => prompt.trim_start().strip_prefix("/team-lead").unwrap_or(prompt),
    };
    // 시작 지시문 뒤에 앱이 붙인 안내는 뺀다.
    let text = text.split("사전 승인된 팀원").next().unwrap_or(text);
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('<'))?;
    let short: String = line.chars().take(TOPIC_MAX_CHARS).collect();
    Some(if short.len() < line.len() { format!("{}…", short.trim_end()) } else { short })
}

fn ai_title_in_file(file: &Path) -> Option<String> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<ReaderCache<TitleReader>> = OnceLock::new();
    if !file.exists() {
        return None;
    }
    let reader = CACHE.get_or_init(|| ReaderCache::new(512)).get(file);
    let mut reader = reader.lock().unwrap_or_else(|e| e.into_inner());
    for _ in 0..2 {
        let TitleReader { cursor, title } = &mut *reader;
        let cursor = cursor.get_or_insert_with(|| LineCursor::starting_at(0));
        match cursor.read_new(file, &mut |line| *title = ai_title_of(line).or(title.take())) {
            Ok(ReadOutcome::Replaced) | Err(_) => *reader = TitleReader::default(),
            Ok(_) => return ai_title_of(cursor.partial()).or_else(|| title.clone()),
        }
    }
    None
}

/// 세션의 최근 대화 몇 턴 — 파일 끝부분만 읽어서(수십 MB 파일을 폴링마다 통째로 파싱하지 않기 위해) 카드 미리보기·정체 감시에 쓴다.
/// 끝부분에 사용자 메시지가 하나도 없으면(긴 도구 실행 구간) 읽는 범위를 넓혀 다시 본다. 원본에서 못 읽으면 daily-journal(있다면).
pub(crate) fn recent_turns(project_name: &str, session_id: &str, cwd: &str) -> Vec<TranscriptEntry> {
    let file = session_file_path(cwd, session_id);
    let tail = read_tail_turns(&file);
    if !tail.is_empty() {
        return tail;
    }
    if file.exists() {
        warn_if_unreadable_once(&file);
    }
    journal_turns(project_name, session_id)
}

/// 세션 파일 하나의 전체 턴(이전 대화 보기용 — daily-journal은 쓰지 않는다).
pub(crate) fn session_turns(cwd: &str, session_id: &str) -> Vec<TranscriptEntry> {
    read_all_turns(&session_file_path(cwd, session_id))
}

/// getLeadTranscript(main.ts:2638-2643) IPC — 팀장과의 "대화" 패널용 전체 왕복 기록.
/// 큰 파일을 처음 읽는 데 시간이 걸리므로 화면을 그리는 스레드가 아니라 별도 스레드에서 읽는다(동기 커맨드는 메인 스레드에서 돌아 창이 멈춘다).
#[tauri::command]
pub async fn get_lead_transcript_command(lead_id: String) -> Result<Vec<TranscriptEntry>, String> {
    tokio::task::spawn_blocking(move || {
        let Some(lead) = load_leads().into_iter().find(|l| l.id == lead_id) else { return Vec::new() };
        let project_name = resolve_project_name(&lead.session_id, &lead.target_dir);
        get_transcript(&project_name, &lead.session_id, &lead.target_dir)
    })
    .await
    .map_err(|e| format!("대화 기록을 읽는 작업이 중단됐습니다: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_raw_session_timestamp_returns_empty_for_missing_or_invalid() {
        assert_eq!(format_raw_session_timestamp(None), "");
        assert_eq!(format_raw_session_timestamp(Some("not-a-date")), "");
    }

    fn parse_raw_session_file(file: &Path) -> Vec<(TranscriptEntry, bool)> {
        let mut reader = TurnReader::default();
        assert!(reader.advance(file).unwrap());
        reader.snapshot()
    }

    fn append(file: &Path, text: &str) {
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).open(file).unwrap().write_all(text.as_bytes()).unwrap();
    }

    fn read_raw_session_transcript_from_file(file: &Path) -> Vec<TranscriptEntry> {
        parse_raw_session_file(file).into_iter().map(|(e, _)| e).collect()
    }

    fn temp_jsonl_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("claude_team_monitor_test_transcript_{tag}_{}.jsonl", uuid::Uuid::new_v4()))
    }

    fn write_lines(path: &Path, lines: &[&str]) {
        std::fs::write(path, lines.join("\n")).unwrap();
    }

    fn queued_command_line(ts: &str, prompt: &str) -> String {
        serde_json::json!({ "type": "attachment", "timestamp": ts, "attachment": { "type": "queued_command", "prompt": prompt } }).to_string()
    }

    fn user_line(ts: &str, text: &str) -> String {
        serde_json::json!({ "type": "user", "timestamp": ts, "message": { "role": "user", "content": text } }).to_string()
    }

    fn assistant_line(ts: &str, text: &str) -> String {
        serde_json::json!({ "type": "assistant", "timestamp": ts, "message": { "content": [{ "type": "text", "text": text }] } }).to_string()
    }

    #[test]
    fn queued_command_attachment_becomes_a_new_turn_whose_answer_is_what_follows() {
        let path = temp_jsonl_path("queued");
        let lines = [
            user_line("2026-10-22T06:25:12Z", "원래 작업을 해줘"),
            assistant_line("2026-10-22T06:25:15Z", "시작합니다"),
            queued_command_line("2026-10-22T06:25:20Z", "추가 요청: 끝에 메모접수를 붙여줘"),
            assistant_line("2026-10-22T06:25:40Z", "끝 +메모접수"),
        ];
        write_lines(&path, &lines.iter().map(String::as_str).collect::<Vec<_>>());
        let flagged = parse_raw_session_file(&path);
        assert_eq!(flagged.len(), 2);
        assert!(!flagged[0].1 && flagged[1].1, "두 번째만 끼어든 메시지");
        assert_eq!(flagged[0].0.prompt, "원래 작업을 해줘");
        assert_eq!(flagged[0].0.answer, "시작합니다");
        assert_eq!(flagged[1].0.prompt, "추가 요청: 끝에 메모접수를 붙여줘");
        assert_eq!(flagged[1].0.answer, "끝 +메모접수");
    }

    #[test]
    fn task_notifications_and_empty_prompts_arriving_as_queued_commands_are_ignored() {
        let path = temp_jsonl_path("queued_skip");
        let lines = [
            user_line("2026-10-22T06:25:12Z", "작업"),
            queued_command_line("2026-10-22T06:25:20Z", "<task-notification><task-id>abc</task-id></task-notification>"),
            queued_command_line("2026-10-22T06:25:21Z", "   "),
            assistant_line("2026-10-22T06:25:30Z", "답"),
        ];
        write_lines(&path, &lines.iter().map(String::as_str).collect::<Vec<_>>());
        let flagged = parse_raw_session_file(&path);
        assert_eq!(flagged.len(), 1, "알림은 지금까지처럼 대화창에 안 넣는다");
        assert_eq!(flagged[0].0.answer, "답");
    }

    #[test]
    fn read_raw_session_transcript_pairs_prompts_with_following_assistant_text() {
        let path = temp_jsonl_path("pairing");
        write_lines(
            &path,
            &[
                r#"{"type":"user","timestamp":"2026-09-17T03:00:00Z","message":{"content":"첫 질문"}}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"첫 답변 파트1"},{"type":"text","text":"파트2"}]}}"#,
                r#"{"type":"user","timestamp":"2026-09-17T03:05:00Z","message":{"content":[{"type":"tool_result","content":"무시돼야 함"}]}}"#,
                r#"{"type":"user","timestamp":"2026-09-17T03:06:00Z","message":{"content":[{"type":"text","text":"두번째 질문"}]}}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"두번째 답변"}]}}"#,
            ],
        );

        let entries = read_raw_session_transcript_from_file(&path);
        assert_eq!(entries.len(), 2, "tool_result만 있는 user 메시지는 새 턴으로 안 잡혀야 한다: {entries:?}");
        assert_eq!(entries[0].prompt, "첫 질문");
        assert_eq!(entries[0].answer, "첫 답변 파트1\n파트2");
        assert_eq!(entries[1].prompt, "두번째 질문");
        assert_eq!(entries[1].answer, "두번째 답변");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn read_raw_session_transcript_skips_malformed_lines() {
        let path = temp_jsonl_path("malformed");
        write_lines(&path, &["이건 JSON이 아님", r#"{"type":"user","timestamp":"2026-09-17T03:00:00Z","message":{"content":"질문"}}"#]);
        let entries = read_raw_session_transcript_from_file(&path);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].prompt, "질문");
        let _ = std::fs::remove_file(&path);
    }

    fn temp_projects_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("claude_team_monitor_test_projects_{tag}_{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn session_file_path_in_uses_direct_folder_when_it_exists() {
        let dir = temp_projects_dir("direct");
        let direct = dir.join("C--Users-x-g1cl-mgt");
        std::fs::create_dir_all(&direct).unwrap();
        std::fs::write(direct.join("sess1.jsonl"), "").unwrap();

        let result = session_file_path_in(&dir, "C:\\Users\\x\\g1cl-mgt", "sess1");
        assert_eq!(result, direct.join("sess1.jsonl"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_file_path_in_falls_back_to_worktree_suffixed_folder() {
        // 팀장이 git worktree로 들어가서 작업하면(EnterWorktree), 원본 세션 파일은 원래 cwd
        // 폴더가 아니라 "<원래 cwd 인코딩>--claude-worktrees-<이름>" 폴더에 남는다 — leads.json의
        // targetDir은 원래 디렉토리 그대로라 직접 조합한 경로엔 파일이 없다.
        let dir = temp_projects_dir("worktree");
        let worktree_dir = dir.join("C--Users-x-g1cl-mgt--claude-worktrees-keen-painting-walrus");
        std::fs::create_dir_all(&worktree_dir).unwrap();
        std::fs::write(worktree_dir.join("sess1.jsonl"), "").unwrap();

        let result = session_file_path_in(&dir, "C:\\Users\\x\\g1cl-mgt", "sess1");
        assert_eq!(result, worktree_dir.join("sess1.jsonl"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_file_path_in_finally_looks_in_every_project_folder_but_prefers_the_worktree() {
        // 세션이 도중에 전혀 다른 폴더로 옮겨 가면 등록된 폴더에도 worktree에도 파일이 없다 — 같은 sessionId의 파일을 다른 폴더에서 찾는다.
        let dir = temp_projects_dir("elsewhere");
        let other = dir.join("D--work-other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("sess1.jsonl"), "").unwrap();
        std::fs::write(other.join("sess2.jsonl"), "").unwrap();
        assert_eq!(session_file_path_in(&dir, "C:\\Users\\x\\g1cl-mgt", "sess1"), other.join("sess1.jsonl"));

        let worktree = dir.join("C--Users-x-g1cl-mgt--claude-worktrees-w");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(worktree.join("sess2.jsonl"), "").unwrap();
        assert_eq!(session_file_path_in(&dir, "C:\\Users\\x\\g1cl-mgt", "sess2"), worktree.join("sess2.jsonl"));
        // 다른 세션의 파일을 대신 집지 않는다
        let expected = dir.join("C--Users-x-g1cl-mgt").join("sess3.jsonl");
        assert_eq!(session_file_path_in(&dir, "C:\\Users\\x\\g1cl-mgt", "sess3"), expected);

        // 찾은 위치를 기억하더라도 파일이 사라지면 다시 찾고, 등록된 폴더에 생기면 그쪽을 쓴다
        std::fs::remove_file(other.join("sess1.jsonl")).unwrap();
        let direct = dir.join("C--Users-x-g1cl-mgt");
        assert_eq!(session_file_path_in(&dir, "C:\\Users\\x\\g1cl-mgt", "sess1"), direct.join("sess1.jsonl"));
        std::fs::create_dir_all(&direct).unwrap();
        std::fs::write(direct.join("sess3.jsonl"), "").unwrap();
        assert!(session_file_path_in(&dir, "C:\\Users\\x\\g1cl-mgt", "sess3").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_ids_that_are_not_plain_names_never_reach_another_file() {
        let dir = temp_projects_dir("traversal");
        std::fs::create_dir_all(dir.join("C--proj")).unwrap();
        std::fs::write(dir.join("secret.jsonl"), "x").unwrap();
        for bad in ["../secret", "..\\secret", "", "a/b", "C:\\x"] {
            let p = session_file_path_in(&dir, "C:\\proj", bad);
            assert!(!p.exists() && p.starts_with(dir.join("C--proj")), "{bad} -> {p:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn appended_turns_are_added_without_losing_or_repeating_earlier_ones() {
        let path = temp_jsonl_path("incremental");
        std::fs::write(&path, format!("{}\n{}\n", user_line("2026-09-17T03:00:00Z", "질문1"), assistant_line("2026-09-17T03:00:01Z", "답1"))).unwrap();
        assert_eq!(read_all_turns(&path).len(), 1);
        // 다음 줄을 쓰는 중 — 반쪽 줄은 무시하고, 완성되면 한 번만 나온다
        let next = user_line("2026-09-17T03:01:00Z", "질문2");
        let (a, b) = next.split_at(next.len() / 2);
        append(&path, a);
        assert_eq!(read_all_turns(&path).len(), 1);
        append(&path, &format!("{b}\n{}\n", assistant_line("2026-09-17T03:01:01Z", "답2")));
        let turns = read_all_turns(&path);
        assert_eq!(turns.iter().map(|t| (t.prompt.as_str(), t.answer.as_str())).collect::<Vec<_>>(), vec![("질문1", "답1"), ("질문2", "답2")]);
        // 이어지는 답변은 마지막 턴에 붙는다
        append(&path, &format!("{}\n", assistant_line("2026-09-17T03:01:02Z", "답2-계속")));
        assert_eq!(read_all_turns(&path)[1].answer, "답2\n답2-계속");
        // 파일이 통째로 바뀌면 옛 내용이 남지 않는다
        std::fs::write(&path, format!("{}\n", user_line("2026-09-18T03:00:00Z", "새 파일"))).unwrap();
        assert_eq!(read_all_turns(&path).iter().map(|t| t.prompt.as_str()).collect::<Vec<_>>(), vec!["새 파일"]);
        let _ = std::fs::remove_file(&path);
        assert!(read_all_turns(&path).is_empty());
    }

    #[test]
    fn a_turn_longer_than_the_largest_window_still_has_a_preview() {
        let path = temp_jsonl_path("tail-huge");
        let filler = assistant_line("2026-09-17T03:00:02Z", &"긴 자율 작업 ".repeat(4000));
        let mut text = format!("{}\n", user_line("2026-09-17T03:00:00Z", "아주 오래된 질문"));
        while (text.len() as u64) < TAIL_WINDOWS[2] + 1024 * 1024 {
            text.push_str(&filler);
            text.push('\n');
        }
        std::fs::write(&path, &text).unwrap();
        assert_eq!(read_tail_turns(&path).last().map(|t| t.prompt.clone()).as_deref(), Some("아주 오래된 질문"));
        append(&path, &format!("{}\n", user_line("2026-09-17T04:00:00Z", "새 질문")));
        assert_eq!(read_tail_turns(&path).last().map(|t| t.prompt.clone()).as_deref(), Some("새 질문"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_topic_is_the_latest_thing_the_user_asked_for() {
        let turn = |p: &str| TranscriptEntry { time: String::new(), prompt: p.to_string(), answer: String::new() };
        let first = "<command-message>team-lead</command-message>\n<command-name>/team-lead</command-name>\n<command-args>결제 오류를 고쳐줘\n\n사전 승인된 팀원 디렉토리가 없음\n\n사용자가 앱에서 너에게 붙인 이름표: \"결제\"</command-args>";
        assert_eq!(topic_from_turns(&[turn(first)]).as_deref(), Some("결제 오류를 고쳐줘"));
        assert_eq!(topic_from_turns(&[turn("/team-lead 화면 정리\n둘째 줄")]).as_deref(), Some("화면 정리"));
        assert_eq!(topic_from_turns(&[turn(first), turn("환불도 봐줘"), turn("[알림] 팀원이 끝났습니다"), turn("<cross-session-message from=\"a\">x</cross-session-message>")]).as_deref(), Some("환불도 봐줘"));
        assert_eq!(topic_from_turns(&[turn(&"긴".repeat(200))]).unwrap().chars().count(), TOPIC_MAX_CHARS + 1);
        assert_eq!(topic_from_turns(&[turn("[알림] 하나뿐")]), None);
    }

    #[test]
    fn the_latest_ai_title_is_followed_as_the_file_grows() {
        let path = temp_jsonl_path("title");
        let title = |t: &str| serde_json::json!({ "type": "ai-title", "aiTitle": t }).to_string();
        std::fs::write(&path, format!("{}\n{}\n", title("첫 제목"), user_line("2026-09-17T03:00:00Z", "본문에 \"ai-title\"이 있어도"))).unwrap();
        assert_eq!(ai_title_in_file(&path).as_deref(), Some("첫 제목"));
        append(&path, &format!("{}\n", title("바뀐 제목")));
        assert_eq!(ai_title_in_file(&path).as_deref(), Some("바뀐 제목"));
        let _ = std::fs::remove_file(&path);
        assert_eq!(ai_title_in_file(&path), None);
    }

    #[test]
    fn read_tail_turns_reads_the_last_turns_even_when_the_window_starts_mid_line() {
        let path = temp_jsonl_path("tail");
        let mut lines: Vec<String> = Vec::new();
        for i in 0..4000 {
            lines.push(user_line("2026-09-17T03:00:00Z", &format!("질문 {i} {}", "가".repeat(120))));
            lines.push(assistant_line("2026-09-17T03:00:01Z", &format!("답변 {i}")));
        }
        let refs: Vec<&str> = lines.iter().map(|s| s.as_str()).collect();
        write_lines(&path, &refs);
        let turns = read_tail_turns(&path);
        assert!(!turns.is_empty());
        assert!(turns.len() < 4000, "파일 끝부분만 읽는다");
        assert!(turns.last().unwrap().prompt.starts_with("질문 3999"));
        assert_eq!(turns.last().unwrap().answer, "답변 3999");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn read_tail_turns_widens_the_window_when_the_tail_has_no_user_message() {
        let path = temp_jsonl_path("tail-wide");
        let mut lines: Vec<String> = vec![user_line("2026-09-17T03:00:00Z", "오래된 질문"), assistant_line("2026-09-17T03:00:01Z", "오래된 답")];
        for _ in 0..3000 {
            lines.push(assistant_line("2026-09-17T03:00:02Z", &"도구 사이 설명 ".repeat(30)));
        }
        let refs: Vec<&str> = lines.iter().map(|s| s.as_str()).collect();
        write_lines(&path, &refs);
        let turns = read_tail_turns(&path);
        assert_eq!(turns.last().map(|t| t.prompt.as_str()), Some("오래된 질문"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn read_tail_turns_returns_nothing_for_an_unknown_format() {
        let path = temp_jsonl_path("tail-unknown");
        write_lines(&path, &[r#"{"kind":"새 형식","body":"..."}"#]);
        assert!(read_tail_turns(&path).is_empty(), "알 수 없는 형식은 비어서 daily-journal 보조/경고 경로로 넘어간다");
        let _ = std::fs::remove_file(&path);
    }
}
