// 서브청크 β(TAURI_NOTICE_QUEUE_DESIGN.md §2) — 실제 stop→resume spawn + 크래시 감지/재시도.
// 포팅 대상: stopSession/runClaudeBg/resumeOnce/resumeRetryFrom/scheduleBackgroundResumeHealing/
// resumeSpawnWithRetry/resumeLead/findSessionIdByShortId(Retrying)/checkClaudeBinaryOnce/
// issueMcpToken(main.ts). 포함 사고: A-1~A-3, B-1~B-2, E-1(패턴만), I-1~I-3.
//
// α 리뷰에서 나온 두 가지 추가 지침을 이 파일 전체에 반영한다:
// 1) blocking I/O(claude 프로세스 spawn/wait, 최대 RESUME_SPAWN_WORST_CASE_MS=184초)는 전부
//    tokio::task::spawn_blocking으로 감싼다 — 그대로 async 태스크 안에서 blocking하면 여러 팀장이
//    동시에 떠있을 때 tokio 워커 스레드 풀이 고갈돼 다른 팀장의 폴링/IPC까지 지연될 수 있다.
// 2) resume_lead(및 이 파일의 모든 async fn)는 내부에서 panic하지 않고 항상 Option/Result로
//    실패를 표현한다(.unwrap()/.expect()를 프로덕션 경로에 쓰지 않는다) — queue_lead_operation을
//    호출하는 지점(resume_lead_command)에서도 tokio::spawn + JoinError로 한 번 더 방어해서, 혹시
//    이 불변식이 깨지더라도(버그) 후속 로직이 조용히 사라지는 대신 app.log에 흔적을 남긴다.
//
// β 리뷰에서 나온 치명적 버그 수정: queue_lead_operation은 같은 internalId끼리만 직렬화하므로,
// 서로 다른 팀장을 향한 resume이 거의 동시에 leads.json의 "쓰기 직전 재조회"(E-1 패턴) 지점에
// 도달하면 한쪽의 저장이 다른 쪽에 덮어써지는 lost update가 실측 재현됐다(5회 중 4회,
// TAURI_NOTICE_QUEUE_DESIGN.md §3-1이 예견한 문제). resume_lead/background_resume_healing_job
// 전부 leads.json 쓰기를 session_registry::with_leads_lock(전역
// tokio::sync::Mutex 하나로 load+mutate+save를 원자화)으로 옮겨서 고쳤다 — leads.json에 쓰는
// 지점을 새로 추가할 때는 반드시 이 헬퍼를 거쳐야 하고, load_leads()/save_leads()를 직접 짝지어
// 쓰면 안 된다.

use crate::agents_json::{fetch_agents_typed_async, fetch_agents_typed_strict, AgentEntry};
use crate::board_state::{migrate_last_known_live_lead_row, state, ResumeRetryStatus};
use crate::claude_bg_output::{extract_backgrounded_id, extract_started_copy_id};
use crate::claude_readiness::{check_directory_claude_ready, claude_not_ready_message};
use crate::concurrency::queue_lead_operation;
use crate::logging::log_critical;
use crate::long_prompt_guard::resolve_long_prompt;
use crate::session_registry::{load_leads, update_leads_required, with_leads_lock, LeadRecord};
use crate::timing::{
    MAX_RESUME_ATTEMPTS, RESUME_RETRY_GAP_MS, RESUME_SETTLE_CHECK_MS, RUN_CLAUDE_TIMEOUT_MS, STOP_SESSION_TIMEOUT_MS,
};
use std::future::Future;
use std::io::Read;
use std::pin::Pin;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::OnceCell;
use wait_timeout::ChildExt;

#[cfg(windows)]
fn hide_console_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}
#[cfg(not(windows))]
fn hide_console_window(_cmd: &mut Command) {}

// ---------------------------------------------------------------------------------------------
// checkClaudeBinaryOnce(main.ts) — I-3: claude가 .exe가 아니면(.cmd/.bat) Windows에서는 spawn 시
// 내부적으로 셸을 거쳐 인자/셸 인젝션 위험이 생긴다. 앱이 CLI 설치 형태를 강제로 바꿀 수 없으므로
// 경고 로그만 남긴다 — 이건 "아직 해결 안 된 알려진 위험"이지 이번 청크가 새로 막는 취약점이 아니다.
// ---------------------------------------------------------------------------------------------

static CLAUDE_BINARY_CHECK: OnceCell<()> = OnceCell::const_new();

fn check_claude_binary_blocking() {
    let mut cmd = Command::new(if cfg!(windows) { "where" } else { "which" });
    cmd.arg("claude");
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    hide_console_window(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!(
                "[check_claude_binary_once] claude 실행 파일 경로를 확인하지 못했습니다(where claude 실행 실패, {e}) — .exe 여부 검증을 생략합니다."
            );
            return;
        }
    };
    let stdout_reader = child.stdout.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_reader = child.stderr.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
        })
    });

    // 타임아웃 없이 이 조회가 멈추면(예: PATH에 응답 없는 네트워크 드라이브가 섞여있는 경우), 이
    // 결과가 앱 수명 내내 캐시된 채로 절대 채워지지 않아 이후 팀장/팀원 스폰이 전부 영구히 막힌다
    // (팀원 버그헌팅에서 지적) — 5초 타임아웃을 준다(main.ts와 동일).
    match child.wait_timeout(Duration::from_millis(5000)) {
        Ok(Some(status)) => {
            let stdout_bytes = stdout_reader.map(|r| r.join().unwrap_or_default()).unwrap_or_default();
            if let Some(r) = stderr_reader {
                let _ = r.join();
            }
            if !status.success() {
                eprintln!(
                    "[check_claude_binary_once] claude 실행 파일 경로를 확인하지 못했습니다(where claude 종료 코드 {:?}) — .exe 여부 검증을 생략합니다.",
                    status.code()
                );
                return;
            }
            let stdout_text = String::from_utf8_lossy(&stdout_bytes);
            let Some(first_path) = stdout_text.lines().map(str::trim).find(|s| !s.is_empty()) else { return };
            if cfg!(windows) && !first_path.to_lowercase().ends_with(".exe") {
                eprintln!(
                    "[check_claude_binary_once] 경고: claude 실행 파일이 .exe가 아닙니다({first_path}). \
Windows에서 .cmd/.bat 스크립트는 spawn 시 셸을 거쳐 실행되어 인자 이스케이프 방식이 달라질 수 있습니다 \
(인자/셸 인젝션 위험). claude CLI를 네이티브 실행 파일로 설치하는 것을 권장합니다."
                );
            }
        }
        Ok(None) => {
            let _ = child.kill();
            let _ = child.wait();
            eprintln!("[check_claude_binary_once] where claude가 5초 안에 끝나지 않아 포기합니다(.exe 여부 검증 생략).");
        }
        Err(e) => {
            eprintln!("[check_claude_binary_once] where claude 대기 실패: {e}");
        }
    }
}

/// checkClaudeBinaryOnce(main.ts)와 동일 — 최초 1회만 검사해서 캐싱한다. blocking 조회이므로
/// spawn_blocking으로 감싼다(위 파일 상단 지침 1).
pub async fn check_claude_binary_once() {
    CLAUDE_BINARY_CHECK
        .get_or_init(|| async {
            let _ = tokio::task::spawn_blocking(check_claude_binary_blocking).await;
        })
        .await;
}

// ---------------------------------------------------------------------------------------------
// runClaudeBg(main.ts) — I-1(가변인자 플래그 뒤 `--` 명시)/I-2(shell:false는 Rust 기본값이라
// 공짜)를 반영한다. prompt는 반드시 flags와 분리된 별도 인자로 받아서, `--`를 배열의 한 원소로
// 명시적으로 끼워 넣고서야 argv에 싣는다 — 문자열 join은 절대 하지 않는다.
// ---------------------------------------------------------------------------------------------

/// `claude --bg`를 부르는 목적 — "복사본을 시작했다"는 응답과 응답 없음을 어떻게 다룰지가 목적마다 다르다.
#[derive(Debug, Clone, PartialEq)]
pub enum BgPurpose {
    /// 새 세션.
    Fresh,
    /// 다른 대화를 복사해 오기(원본이 살아 있으면 복사본이 생기는 것이 정상이다).
    Fork,
    /// 멈춘 세션을 같은 짧은 id로 이어하기. 복사본은 원치 않는 결과다.
    Resume { expected_id: String },
}

/// 실행 한 번의 결과(뒷정리 전).
#[derive(Debug, Clone, PartialEq)]
enum BgExit {
    Started(String),
    Copied(String),
    /// 세션이 떴는지 알 수 없다(응답 없음, 또는 정상 종료했는데 id를 못 읽음).
    Unconfirmed(BgFailure),
    Failed(BgFailure),
}

/// 세션을 띄우지 못한 이유 — 바로 실패한 것과 시간 초과를 구분해 안내한다.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BgFailure {
    TimedOut,
    /// 정상 종료했지만 세션 id를 확인하지 못했다.
    NoId,
    /// 오류로 끝났다(종료 코드).
    Exited(Option<i32>),
    /// claude를 실행조차 못 했다.
    NotStarted,
}

impl BgFailure {
    /// 사용자에게 보여 줄 한두 문장. 세션이 떠 있을 가능성이 있을 때만 확인을 부탁한다 — 확신할 수 없는 세션은 앱이 끄지 않는다.
    pub fn describe(&self) -> String {
        const MAY_BE_RUNNING: &str = "세션이 늦게 떴을 수도 있으니, 세션 정리 탭에 모르는 세션이 있으면 확인해 주세요.";
        match self {
            BgFailure::TimedOut => format!("claude --bg가 {}초 안에 응답하지 않았습니다. {MAY_BE_RUNNING}", RUN_CLAUDE_TIMEOUT_MS / 1000),
            BgFailure::NoId => format!("claude --bg가 끝났지만 새 세션의 id를 확인하지 못했습니다. {MAY_BE_RUNNING}"),
            BgFailure::Exited(Some(code)) => format!("claude --bg가 세션을 만들지 못하고 오류로 끝났습니다(종료 코드 {code})."),
            BgFailure::Exited(None) => "claude --bg가 세션을 만들지 못하고 중단됐습니다.".to_string(),
            BgFailure::NotStarted => "claude를 실행하지 못했습니다.".to_string(),
        }
    }
}

/// 응답을 못 받은 실행이 만든 세션을 알아보는 표식. 실행마다 무작위 값이 들어 있는 것만 쓴다.
/// (`--session-id`는 --bg에서 무시되고, 팀장의 --name은 사용자가 붙인 이름표라 고유하지 않다.)
#[derive(Debug, Clone, PartialEq)]
enum LaunchMarker {
    /// 앱이 붙인 `tm-<무작위>` 이름
    Name(String),
    /// 토큰이나 실행 번호가 들어 있는 --mcp-config 값
    McpConfig(serde_json::Value),
}

fn flag_value<'a>(flags: &'a [String], name: &str) -> Option<&'a str> {
    let pos = flags.iter().position(|f| f == name)?;
    flags.get(pos + 1).map(String::as_str)
}

fn launch_marker(flags: &[String]) -> Option<LaunchMarker> {
    if let Some(name) = flag_value(flags, "--name").filter(|n| n.starts_with(crate::session_name::MEMBER_NAME_PREFIX)) {
        return Some(LaunchMarker::Name(name.to_string()));
    }
    let config = flag_value(flags, "--mcp-config")?;
    let unique = config.contains("Bearer ") || config.contains(crate::lead_lifecycle::LAUNCH_ID_ENV);
    if !unique {
        return None;
    }
    serde_json::from_str(config).ok().map(LaunchMarker::McpConfig)
}

/// 표식이 정확히 일치하는, 지금 목록에 있는 백그라운드 세션들.
fn sessions_with_marker(jobs_dir: &std::path::Path, agents: &[AgentEntry], marker: &LaunchMarker) -> Vec<String> {
    agents
        .iter()
        .filter(|a| a.kind == "background")
        .filter_map(|a| a.id.as_deref().map(|id| (id, a)))
        .filter(|(id, a)| match marker {
            LaunchMarker::Name(name) => a.name.as_deref() == Some(name.as_str()),
            LaunchMarker::McpConfig(config) => crate::session_model::respawn_flag_in(jobs_dir, id, "--mcp-config")
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                .is_some_and(|saved| saved == *config),
        })
        .map(|(id, _)| id.to_string())
        .collect()
}

/// 실행 결과를 정리할 때 바깥에 하는 일(시험에서 바꿔 끼운다).
struct SettlePorts<'a> {
    agents: &'a dyn Fn() -> Result<Vec<AgentEntry>, String>,
    /// 멈추고 목록에서 사라진 것까지 확인했으면 true
    stop: &'a dyn Fn(&str) -> bool,
    sleep: &'a dyn Fn(Duration),
    jobs_dir: std::path::PathBuf,
}

/// 응답을 못 받았을 때 세션 목록을 다시 보는 간격.
const UNCONFIRMED_LOOK_DELAYS_MS: [u64; 3] = [0, 1000, 2000];

fn settle_bg(ports: &SettlePorts, purpose: &BgPurpose, marker: Option<&LaunchMarker>, exit: BgExit) -> Option<String> {
    let exit = match (exit, purpose) {
        // 문구가 달라 복사본임을 못 알아봤어도 id가 다르면 복사본이다.
        (BgExit::Started(id), BgPurpose::Resume { expected_id }) if id != *expected_id => BgExit::Copied(id),
        (other, _) => other,
    };
    match exit {
        BgExit::Started(id) => Some(id),
        BgExit::Copied(id) if *purpose == BgPurpose::Fork => Some(id),
        BgExit::Copied(id) => {
            // stop 후 곧바로 resume하면 daemon이 원본 정리를 아직 못 끝냈을 수 있고, 그러면 원본을 잇는 대신 복사본을 만든다(A-1/A-2).
            log_critical(&format!("[run_claude_bg] 원본을 잇지 못하고 복사본({id})이 새로 생겼습니다 — 원치 않는 복사본이라 정리하고 실패로 처리합니다."));
            discard_copy(ports.stop, &id);
            None
        }
        BgExit::Failed(_) => None,
        BgExit::Unconfirmed(_) => {
            for delay in UNCONFIRMED_LOOK_DELAYS_MS {
                (ports.sleep)(Duration::from_millis(delay));
                let Ok(agents) = (ports.agents)() else { continue };
                let found = match purpose {
                    // 부르기 전에 멈춘 것을 확인한 세션이다 — 지금 프로세스가 있으면 방금 실행이 깨운 것이다.
                    BgPurpose::Resume { expected_id } => {
                        agents.iter().filter(|a| a.id.as_deref() == Some(expected_id.as_str()) && !is_ghost_agent(a)).filter_map(|a| a.id.clone()).collect()
                    }
                    _ => marker.map(|m| sessions_with_marker(&ports.jobs_dir, &agents, m)).unwrap_or_default(),
                };
                if let [id] = found.as_slice() {
                    log_critical(&format!("[run_claude_bg] 응답은 못 받았지만 이번 실행으로 뜬 세션({id})을 목록에서 확인해 이어받습니다."));
                    return Some(id.clone());
                }
            }
            log_critical("[run_claude_bg] 이번 실행으로 세션이 떴는지 확인하지 못했습니다. 다른 세션을 끌 위험이 있어 아무것도 정지하지 않았으니, 세션 정리 탭에 모르는 세션이 남아 있으면 확인해 주세요.");
            None
        }
    }
}

/// CLI가 방금 만들었다고 알려 준 복사본을 정지한다. 정지가 확인되지 않으면 사용자가 정리할 수 있게 id를 남긴다.
fn discard_copy(stop: &dyn Fn(&str) -> bool, id: &str) -> bool {
    let stopped = stop(id) || stop(id);
    if !stopped {
        log_critical(&format!("[run_claude_bg] 복사본({id})을 정지하지 못했습니다 — 세션 정리 탭에서 종료해 주세요."));
    }
    stopped
}

/// 멈추고, 목록에서 사라졌는지까지 확인한다(blocking).
fn stop_and_confirm_blocking(id: &str) -> bool {
    let exited_cleanly = stop_session_blocking(id);
    match crate::agents_json::fetch_agents_result() {
        Ok(agents) => {
            let still_alive = agents.iter().any(|a| a.id.as_deref() == Some(id));
            if still_alive {
                eprintln!("[stop_session] claude stop {id} 이후에도 agents 목록에 여전히 남아있습니다 — 정지 실패로 간주합니다.");
            }
            exited_cleanly && !still_alive
        }
        Err(e) => {
            eprintln!("[stop_session] claude stop {id} 이후 생존 여부 확인 자체가 실패했습니다 — 안전을 위해 정지 실패로 간주합니다: {e}");
            false
        }
    }
}

/// 결과를 기다리지 않고 복사본을 정리한다.
fn discard_copy_in_background(id: &str) {
    let id = id.to_string();
    std::thread::spawn(move || discard_copy(&stop_and_confirm_blocking, &id));
}

const STDOUT_KEEP_BYTES: usize = 64 * 1024;
const STDERR_KEEP_BYTES: usize = 4 * 1024;
const LOG_EXCERPT_CHARS: usize = 600;
/// 프로세스가 끝난 뒤 남은 출력을 기다리는 상한 — 데몬이 파이프를 물려받아 닫지 않아도 멈추지 않게 한다.
const DRAIN_WAIT: Duration = Duration::from_secs(3);

/// 파이프를 끝까지 비우면서(안 비우면 자식이 멈춘다) 마지막 `keep`바이트만 보관한다.
struct Drain {
    tail: Arc<std::sync::Mutex<Vec<u8>>>,
    done: std::sync::mpsc::Receiver<()>,
}

impl Drain {
    fn start(mut source: impl Read + Send + 'static, keep: usize) -> Self {
        let tail = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (tx, done) = std::sync::mpsc::channel();
        let shared = tail.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = source.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let mut tail = shared.lock().unwrap_or_else(|e| e.into_inner());
                tail.extend_from_slice(&chunk[..n]);
                let extra = tail.len().saturating_sub(keep);
                tail.drain(..extra);
            }
            let _ = tx.send(());
        });
        Drain { tail, done }
    }

    fn finish(self) -> String {
        let _ = self.done.recv_timeout(DRAIN_WAIT);
        String::from_utf8_lossy(&self.tail.lock().unwrap_or_else(|e| e.into_inner())).into_owned()
    }
}

const SECRET_WINDOW: usize = 12;

/// CLI 출력을 로그에 남길 수 있게 다듬는다 — 우리가 넘긴 지시문·MCP 설정과 겹치는 부분, 토큰처럼 생긴 값을 가리고 끝부분만 남긴다.
fn loggable_output(raw: &str, private: &[&str]) -> String {
    use std::collections::HashSet;
    static TOKEN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let token = TOKEN.get_or_init(|| regex::Regex::new(r"(?i)bearer\s+\S+|sk-ant-\S+|[0-9a-f]{32,}").expect("고정 패턴"));
    let clean = crate::claude_bg_output::strip_ansi(raw);
    let text: Vec<char> = token.replace_all(&clean, "[가림]").split_whitespace().collect::<Vec<_>>().join(" ").chars().collect();
    let mut hidden = vec![false; text.len()];
    for secret in private {
        let secret: Vec<char> = secret.split_whitespace().collect::<Vec<_>>().join(" ").chars().collect();
        let width = SECRET_WINDOW.min(secret.len());
        if width < 2 {
            continue;
        }
        let windows: HashSet<&[char]> = secret.windows(width).collect();
        for (i, w) in text.windows(width).enumerate() {
            if windows.contains(w) {
                hidden[i..i + width].fill(true);
            }
        }
    }
    let mut out = String::new();
    for (i, c) in text.iter().enumerate() {
        if !hidden[i] {
            out.push(*c);
        } else if i == 0 || !hidden[i - 1] {
            out.push_str("[가림]");
        }
    }
    let skip = out.chars().count().saturating_sub(LOG_EXCERPT_CHARS);
    out.chars().skip(skip).collect()
}

fn run_bg_process(program: &str, flags: &[String], prompt: &str, cwd: &str, timeout: Duration) -> BgExit {
    // I-1: `--`를 배열의 한 원소로 명시적으로 끼워 넣는다 — --allowedTools/--mcp-config 같은
    // 가변인자 플래그 바로 뒤에 구분자 없이 prompt를 붙이면 CLI가 prompt 전체를 "허용할 도구 이름
    // 하나 더"로 먹어버린다(실측 확인, 2026-09-18).
    let mut args: Vec<&str> = flags.iter().map(String::as_str).collect();
    args.push("--");
    args.push(prompt);

    let mut cmd = Command::new(program);
    cmd.args(&args);
    cmd.current_dir(cwd);
    // 표준 입력은 비워 둔다 — 팀원 생성 MCP 서버(mcp_server.rs) 안에서는 이 프로세스의 표준 입력이 MCP 프로토콜 파이프라서, 물려받으면 자식이 그 입력을 읽거나 기다린다.
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    hide_console_window(&mut cmd);
    // shell:false(Rust std::process::Command의 기본값)를 그대로 쓴다 — I-2 방어는 Rust에서
    // 공짜로 얻어진다(단, claude가 .cmd/.bat이면 OS 레벨에서 여전히 셸을 거친다 — I-3 참고).

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            log_critical(&format!("[run_claude_bg] claude 프로세스를 실행하지 못했습니다: {e}"));
            return BgExit::Failed(BgFailure::NotStarted);
        }
    };
    let stdout = Drain::start(child.stdout.take().expect("stdout piped"), STDOUT_KEEP_BYTES);
    let stderr = Drain::start(child.stderr.take().expect("stderr piped"), STDERR_KEEP_BYTES);
    let private = [prompt, flag_value(flags, "--mcp-config").unwrap_or(""), flag_value(flags, "--settings").unwrap_or("")];

    match child.wait_timeout(timeout) {
        Ok(Some(status)) => {
            let out = stdout.finish();
            if let Some(copy_id) = extract_started_copy_id(&out) {
                return BgExit::Copied(copy_id);
            }
            if let Some(id) = extract_backgrounded_id(&out) {
                return BgExit::Started(id);
            }
            log_critical(&format!(
                "[run_claude_bg] claude가 세션 id를 알려 주지 않고 끝났습니다(종료 코드 {:?}). 오류 출력: {} / 출력: {}",
                status.code(),
                loggable_output(&stderr.finish(), &private),
                loggable_output(&out, &private)
            ));
            if status.success() { BgExit::Unconfirmed(BgFailure::NoId) } else { BgExit::Failed(BgFailure::Exited(status.code())) }
        }
        Ok(None) => {
            let _ = child.kill();
            let _ = child.wait();
            log_critical(&format!(
                "[run_claude_bg] claude 프로세스가 응답 없이 대기 중이라 강제 종료합니다. cwd={cwd} 인자 수={} 오류 출력: {}",
                args.len(),
                loggable_output(&stderr.finish(), &private)
            ));
            BgExit::Unconfirmed(BgFailure::TimedOut)
        }
        Err(e) => {
            log_critical(&format!("[run_claude_bg] claude 대기 실패: {e}"));
            BgExit::Unconfirmed(BgFailure::NoId)
        }
    }
}

/// 새로 띄우는 세션에만 사용 한도 수집기를 붙인다. 이어하기는 저장된 옵션으로 깨어나므로 손대지 않는다(옵션을 더하면 복사본이 생긴다).
fn launch_flags(purpose: &BgPurpose, flags: &[String], cwd: &str) -> Vec<String> {
    match purpose {
        BgPurpose::Fresh | BgPurpose::Fork => crate::usage_collector::with_collector(flags.to_vec(), cwd),
        BgPurpose::Resume { .. } => flags.to_vec(),
    }
}

pub(crate) fn run_claude_bg_blocking(purpose: &BgPurpose, flags: &[String], prompt: &str, cwd: &str) -> Result<String, BgFailure> {
    let flags = &launch_flags(purpose, flags, cwd);
    let exit = run_bg_process("claude", flags, prompt, cwd, Duration::from_millis(RUN_CLAUDE_TIMEOUT_MS as u64));
    let ports = SettlePorts {
        agents: &crate::agents_json::fetch_agents_result,
        stop: &stop_and_confirm_blocking,
        sleep: &std::thread::sleep,
        jobs_dir: crate::paths::jobs_dir(),
    };
    let failure = match &exit {
        BgExit::Unconfirmed(f) | BgExit::Failed(f) => *f,
        BgExit::Started(_) | BgExit::Copied(_) => BgFailure::NoId,
    };
    settle_bg(&ports, purpose, launch_marker(flags).as_ref(), exit).ok_or(failure)
}

/// runClaudeBg(main.ts)와 동일. blocking 프로세스 spawn/wait(최대 RUN_CLAUDE_TIMEOUT_MS=45초)을
/// spawn_blocking으로 감싼다(위 파일 상단 지침 1).
pub async fn run_claude_bg(purpose: BgPurpose, flags: Vec<String>, prompt: String, cwd: String) -> Result<String, BgFailure> {
    check_claude_binary_once().await;
    tokio::task::spawn_blocking(move || run_claude_bg_blocking(&purpose, &flags, &prompt, &cwd))
        .await
        .unwrap_or_else(|e| {
            eprintln!("[run_claude_bg] claude spawn 태스크가 panic했습니다(있어서는 안 되는 상황): {e}");
            Err(BgFailure::NoId)
        })
}

// ---------------------------------------------------------------------------------------------
// stopSession(main.ts) — exit code만으로는 부족해서(타임아웃으로 kill한 경우 등) claude agents
// --json으로 실제로 목록에서 사라졌는지까지 확인한다. 생존 확인 자체가 실패하면 fail-open(안
// 살아있다고 단정)하지 않고 fail-closed(정지 실패로 간주)한다.
// ---------------------------------------------------------------------------------------------

fn stop_session_blocking(id: &str) -> bool {
    if id.starts_with('-') || id.is_empty() {
        eprintln!("[stop_session] 옵션처럼 보이는 id는 거부합니다: {id:?}");
        return false;
    }
    let mut cmd = Command::new("claude");
    cmd.args(["stop", id]);
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    hide_console_window(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[stop_session] claude stop 프로세스를 실행하지 못했습니다: {e}");
            return false;
        }
    };
    // 내용은 안 쓰지만, 대기 중에 파이프 버퍼가 가득 차서 자식 프로세스가 멈추는 걸 막기 위해
    // 비워둬야 한다(agents_json.rs와 같은 이유).
    let stdout_reader = child.stdout.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
        })
    });
    let stderr_reader = child.stderr.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
        })
    });

    match child.wait_timeout(Duration::from_millis(STOP_SESSION_TIMEOUT_MS as u64)) {
        Ok(Some(status)) => {
            if let Some(r) = stdout_reader {
                let _ = r.join();
            }
            if let Some(r) = stderr_reader {
                let _ = r.join();
            }
            if !status.success() {
                eprintln!("[stop_session] claude stop {id} 이 실패했습니다(exit code {:?}).", status.code());
            }
            status.success()
        }
        Ok(None) => {
            eprintln!("[stop_session] claude stop {id} 이 응답 없이 대기 중이라 강제 종료합니다.");
            let _ = child.kill();
            let _ = child.wait();
            false
        }
        Err(e) => {
            eprintln!("[stop_session] claude 대기 실패: {e}");
            false
        }
    }
}

/// stopSession(main.ts)과 동일. blocking 프로세스 spawn/wait을 spawn_blocking으로 감싼다.
pub async fn stop_session(id: String) -> bool {
    tokio::task::spawn_blocking(move || stop_and_confirm_blocking(&id)).await.unwrap_or_else(|e| {
        eprintln!("[stop_session] claude stop 태스크가 panic했습니다(있어서는 안 되는 상황): {e}");
        false
    })
}

/// 세션이 확실히 돌고 있지 않게 만든다 — 정지하거나, 정지할 프로세스가 원래 없는 유령 항목임을 확인하면 true.
/// 재시작·작업 종료·긴급 중지·이어하기·팀원 정리가 모두 이 판정을 쓴다.
pub async fn ensure_stopped(id: String) -> bool {
    ensure_stopped_with(&id, |id| Box::pin(stop_session(id)), |id| Box::pin(async move { has_no_live_process(&id).await })).await
}

async fn ensure_stopped_with(id: &str, stop: impl Fn(String) -> BoxFuture<bool>, no_process: impl Fn(String) -> BoxFuture<bool>) -> bool {
    for _ in 0..2 {
        if stop(id.to_string()).await {
            return true;
        }
        if no_process(id.to_string()).await {
            crate::board_state::mark_ghost_ended(id);
            log_critical(&format!("[ensure_stopped] {id} 정지 명령은 실패했지만 실행 중인 프로세스가 없는 항목이라 멈춘 것으로 봅니다."));
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------------------------
// resumeOnce/resumeRetryFrom/scheduleBackgroundResumeHealing/resumeSpawnWithRetry(main.ts) —
// A-1~A-3의 크래시 감지+재시도 상태 기계. 실제 프로세스 spawn(run_claude_bg)과 생존 확인
// (fetch_agents_typed_strict 기반)을 ResumePorts로 추상화해서, TAURI_NOTICE_QUEUE_DESIGN.md
// §4가 요구하는 "정상/1차 실패 후 재시도 성공/전부 실패/포크 감지" 네 시나리오를 실제 claude
// 프로세스 없이 결정론적으로 재현할 수 있게 한다(§2-β "독립적 검증 가능성" 요구사항).
// ---------------------------------------------------------------------------------------------

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[derive(Clone)]
struct ResumePorts {
    // run_claude_bg(이어할 짧은 id, flags, prompt, cwd) 상당 — "started a copy" 감지/정리까지 포함된 결과를
    // 그대로 흉내 낸다.
    run_claude_bg: Arc<dyn Fn(String, Vec<String>, String, String) -> BoxFuture<Option<String>> + Send + Sync>,
    // candidate 짧은 id가 지금 agents 목록에 살아있는지 — fetchAgentsStrict 상당(Err면 조회 자체 실패).
    agents_alive: Arc<dyn Fn(String) -> BoxFuture<Result<bool, String>> + Send + Sync>,
    // resumeOnce가 id 불일치(포크)를 감지했을 때의 best-effort 정리(`claude stop <copyId>`).
    cleanup_fork: Arc<dyn Fn(String) + Send + Sync>,
    // resumeSpawnWithRetry의 첫 시도 성공 시 백그라운드 치유를 예약하는 부분.
    schedule_healing: Arc<dyn Fn(String, LeadRecord, String, String) + Send + Sync>,
    /// 사용 한도로 일시정지 중인가 — 그동안은 죽은 세션을 다시 띄우지 않는다.
    is_paused: fn() -> bool,
}

fn real_ports() -> ResumePorts {
    ResumePorts {
        run_claude_bg: Arc::new(|expected_id, flags, prompt, cwd| Box::pin(async move { run_claude_bg(BgPurpose::Resume { expected_id }, flags, prompt, cwd).await.ok() })),
        agents_alive: Arc::new(|id| {
            Box::pin(async move {
                fetch_agents_typed_strict()
                    .await
                    .map(|agents| agents.iter().any(|a| a.id.as_deref() == Some(id.as_str())))
            })
        }),
        cleanup_fork: Arc::new(|id| discard_copy_in_background(&id)),
        schedule_healing: Arc::new(|internal_id, current, message, candidate_id| {
            schedule_background_resume_healing(internal_id, current, message, candidate_id);
        }),
        is_paused: crate::usage_guard::is_paused,
    }
}

async fn resume_once_with_ports(
    ports: &ResumePorts,
    internal_id: &str,
    current: &LeadRecord,
    message: &str,
    attempt: i64,
) -> Option<String> {
    // A-1: --resume에 mcp-config/allowedTools를 절대 다시 싣지 않는다 — 최초 실행 때 이미 저장된
    // 옵션을 CLI가 그대로 물려받으므로 다시 넘길 필요가 없다(restartLead류의 완전히 새 세션
    // 경로와 정반대 요구사항이니 혼동하면 안 된다 — 그건 γ 범위).
    let flags = vec!["--bg".to_string(), "--resume".to_string(), current.session_id.clone()];
    let prompt = resolve_long_prompt(message);
    let candidate_id = (ports.run_claude_bg)(current.id.clone(), flags, prompt, current.target_dir.clone()).await?;
    if candidate_id != current.id {
        log_critical(&format!(
            "[resumeLead] 팀장 {internal_id}의 resume 시도 {attempt}/{MAX_RESUME_ATTEMPTS}가 다른 짧은 id로 떴습니다\
({}→{candidate_id}) — \"started a copy\" 문구를 놓쳤더라도 id 불일치로 복사본임을 감지해 정리합니다.",
            current.id
        ));
        (ports.cleanup_fork)(candidate_id);
        return None;
    }
    Some(candidate_id)
}

async fn resume_retry_from_with_ports(
    ports: &ResumePorts,
    internal_id: &str,
    current: &LeadRecord,
    message: &str,
    start_attempt: i64,
) -> Option<String> {
    let result = resume_retry_from_inner_with_ports(ports, internal_id, current, message, start_attempt).await;
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    guard.resume_retry_status.remove(internal_id);
    result
}

async fn resume_retry_from_inner_with_ports(
    ports: &ResumePorts,
    internal_id: &str,
    current: &LeadRecord,
    message: &str,
    start_attempt: i64,
) -> Option<String> {
    for attempt in start_attempt..=MAX_RESUME_ATTEMPTS {
        if (ports.is_paused)() {
            log_critical(&format!("[resumeLead] 사용 한도로 일시정지 중이라 팀장 {internal_id}을(를) 다시 띄우지 않습니다."));
            return None;
        }
        {
            let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
            guard
                .resume_retry_status
                .insert(internal_id.to_string(), ResumeRetryStatus { attempt: attempt as i32, max: MAX_RESUME_ATTEMPTS as i32 });
        }
        tokio::time::sleep(Duration::from_millis(RESUME_RETRY_GAP_MS as u64)).await;
        match resume_once_with_ports(ports, internal_id, current, message, attempt).await {
            Some(candidate_id) => {
                tokio::time::sleep(Duration::from_millis(RESUME_SETTLE_CHECK_MS as u64)).await;
                // 확인 자체가 실패하면 fail-closed(성공으로 간주) — 불필요한 재시도를 피한다.
                let survived = (ports.agents_alive)(candidate_id.clone()).await.unwrap_or(true);
                if survived {
                    return Some(candidate_id);
                }
                // 사용자가 그 사이에 긴급 중지로 일부러 멈춘 것이면 크래시가 아니다 — 같은 메시지로 다시 띄우면 중지가 무효가 된다.
                if crate::board_state::recently_emergency_stopped(&candidate_id, crate::board_state::EMERGENCY_STOP_SUPPRESS_RETRY_MS)
                    || crate::board_state::recently_emergency_stopped(&current.id, crate::board_state::EMERGENCY_STOP_SUPPRESS_RETRY_MS)
                {
                    log_critical(&format!("[resumeLead] 팀장 {internal_id}({candidate_id})가 사라졌지만 방금 긴급 중지된 것이라 크래시로 보지 않고 재시도하지 않습니다."));
                    return Some(candidate_id);
                }
                log_critical(&format!(
                    "[resumeLead] 팀장 {internal_id}의 resume 시도 {attempt}/{MAX_RESUME_ATTEMPTS}가 크래시한 것으로 보입니다({candidate_id}, 원인 미확정)."
                ));
            }
            None => {
                log_critical(&format!(
                    "[resumeLead] 팀장 {internal_id}의 resume 시도 {attempt}/{MAX_RESUME_ATTEMPTS}가 실패했습니다(\"backgrounded\" 마커 없음/타임아웃 또는 복사본으로 감지되어 정리됨)."
                ));
            }
        }
    }
    None
}

async fn resume_spawn_with_retry_with_ports(
    ports: &ResumePorts,
    internal_id: &str,
    current: &LeadRecord,
    message: &str,
) -> Option<String> {
    match resume_once_with_ports(ports, internal_id, current, message, 1).await {
        Some(candidate_id) => {
            (ports.schedule_healing)(internal_id.to_string(), current.clone(), message.to_string(), candidate_id.clone());
            Some(candidate_id)
        }
        None => resume_retry_from_with_ports(ports, internal_id, current, message, 2).await,
    }
}

// resumeOnce(main.ts)는 원본에서도 resumeRetryFrom/resumeSpawnWithRetry 내부에서만 쓰이는 헬퍼라
// (다른 모듈이나 IPC가 직접 부르지 않음), 여기서도 별도의 pub 논-ports 래퍼를 두지 않는다 —
// resume_once_with_ports(위)가 실제 구현이고, 테스트도 이 ports 버전을 직접 부른다.

/// resumeRetryFrom(main.ts)과 동일.
pub async fn resume_retry_from(internal_id: &str, current: &LeadRecord, message: &str, start_attempt: i64) -> Option<String> {
    resume_retry_from_with_ports(&real_ports(), internal_id, current, message, start_attempt).await
}

/// resumeSpawnWithRetry(main.ts)와 동일 — 첫 시도는 기다리지 않고 바로 반환하고, 실패했을
/// 때만(동기적으로) 재시도한다는 비대칭 구조를 그대로 유지한다.
pub async fn resume_spawn_with_retry(internal_id: &str, current: &LeadRecord, message: &str) -> Option<String> {
    resume_spawn_with_retry_with_ports(&real_ports(), internal_id, current, message).await
}

/// scheduleBackgroundResumeHealing(main.ts)과 동일 — 첫 시도가 성공한 것처럼 보여도
/// RESUME_SETTLE_CHECK_MS 뒤 백그라운드로 한 번 더 생존을 확인한다. 응답은 이미 즉시 반환한
/// 뒤라 호출자를 기다리게 하지 않는다.
///
/// 이 함수가 queue_lead_operation을 호출하는 지점이다 — job(background_resume_healing_job)이
/// panic해도(있어서는 안 되지만) 이 태스크 자체가 조용히 죽어 사라지지 않도록, 실제 job을 한 번
/// 더 안쪽 tokio::spawn으로 감싸 JoinError를 관찰한다(파일 상단 지침 2 — queue_lead_operation
/// 호출부의 추가 방어선).
pub fn schedule_background_resume_healing(internal_id: String, current: LeadRecord, message: String, expected_id: String) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(RESUME_SETTLE_CHECK_MS as u64)).await;

        let queue_key = internal_id.clone();
        let job_internal_id = internal_id.clone();
        let job_handle = tokio::spawn(async move {
            queue_lead_operation(&queue_key, move || {
                background_resume_healing_job(job_internal_id, current, message, expected_id)
            })
            .await
        });
        if let Err(join_err) = job_handle.await {
            log_critical(&format!(
                "[resumeLead] 팀장 {internal_id} 백그라운드 복구 큐 처리 중 panic이 발생했습니다(있어서는 안 되는 상황, D-6과 같은 클래스의 유실 위험) — {join_err}"
            ));
        }
    });
}

async fn background_resume_healing_job(internal_id: String, current: LeadRecord, message: String, expected_id: String) {
    let leads = load_leads();
    let Some(rec) = leads.iter().find(|l| l.internal_id.as_deref() == Some(internal_id.as_str())) else { return };
    if rec.id != expected_id {
        return; // 이미 다른 작업으로 대체됨 — 간섭하지 않는다.
    }

    let survived = match fetch_agents_typed_strict().await {
        Ok(agents) => agents.iter().any(|a| a.id.as_deref() == Some(expected_id.as_str())),
        // 생존 확인 자체가 실패하면, 정말 죽었는지도 모르는 채로 또 stop/resume을 거는 게 더
        // 위험하다 — 다음 폴링이나 사용자 조작 때 다시 기회가 있으니 여기서는 그냥 넘어간다.
        Err(_) => return,
    };
    if survived {
        return;
    }
    // 긴급 중지로 일부러 멈춘 것이면 복구하지 않는다(같은 메시지로 다시 띄우면 중지가 무효가 된다).
    if crate::board_state::recently_emergency_stopped(&expected_id, crate::board_state::EMERGENCY_STOP_SUPPRESS_RETRY_MS) {
        log_critical(&format!("[resumeLead] 팀장 {internal_id}({expected_id})가 사라졌지만 방금 긴급 중지된 것이라 복구하지 않습니다."));
        return;
    }
    log_critical(&format!(
        "[resumeLead] 팀장 {internal_id}({expected_id})가 백그라운드 확인(spawn 후 {RESUME_SETTLE_CHECK_MS}ms) 중 사라진 것을 발견했습니다 — 재시도로 복구를 시도합니다."
    ));
    let Some(healed_id) = resume_retry_from(&internal_id, &current, &message, 2).await else {
        if crate::usage_guard::is_paused() {
            // 보낸 것으로 알려진 메시지다. 잃지 않게 대기열에 두고, 풀리면 세션을 깨워 전달한다.
            crate::notice_queue::queue_waking_notice(&internal_id, &message, crate::notice_queue::NoticeOrigin::User).await;
            return;
        }
        log_critical(&format!(
            "[resumeLead] 팀장 {internal_id} 백그라운드 복구가 남은 재시도를 모두 실패했습니다 — 이 팀장이 실제로 오프라인 상태일 수 있어 수동 확인이 필요합니다."
        ));
        return;
    };

    let new_session_id = find_session_id_by_short_id_retrying(&healed_id).await;
    // 치명적 버그 수정(β 리뷰): 여기서 "재조회→판정"과 "저장"을 분리하면 그 사이(락 밖)에 다른
    // 팀장의 resume이 leads.json을 저장해 lost update가 재현된다(TAURI_NOTICE_QUEUE_DESIGN.md
    // §3-1) — still_current 판정 자체도 with_leads_lock 안에서 최신 상태로 다시 해야 한다(락 밖에서
    // 미리 판정해두면 그 판정과 실제 쓰기 사이에도 같은 lost update 창이 남는다).
    let updated = with_leads_lock(|latest_leads| {
        let still_current = latest_leads
            .iter()
            .any(|l| l.internal_id.as_deref() == Some(internal_id.as_str()) && l.id == expected_id);
        if !still_current {
            return (false, false);
        }
        let updated = apply_resume_session_update(
            latest_leads,
            &internal_id,
            &expected_id,
            &current.session_id,
            &healed_id,
            new_session_id.as_deref(),
        );
        (updated, updated)
    })
    .await
    .unwrap_or_else(|e| {
        // 세션 자체는 살아 있고 sessionId도 그대로라, 다음 폴링의 reconcile_lead_ids가 sessionId로 다시 찾아 바로잡는다.
        log_critical(&format!("[resumeLead] 팀장 {internal_id} 복구 결과({healed_id})를 저장하지 못했습니다: {e}"));
        false
    });
    // leads.json에 실제로 새 id가 반영됐을 때만 캐시도 옮긴다 — still_current가 false였던
    // 경우(이미 다른 작업이 이 레코드를 대체함)까지 옮기면 실제로 안 바뀐 id로 캐시를 잘못 옮기게
    // 된다.
    if updated {
        migrate_last_known_live_lead_row(&expected_id, &healed_id);
        crate::member_requests::migrate_pending_requests_lead_id(&expected_id, &healed_id);
    }
}

// ---------------------------------------------------------------------------------------------
// findSessionIdByShortId/findSessionIdByShortIdRetrying(main.ts) — B-2: 방금 spawn된 짧은 id가
// claude agents --json에 아직 안 잡히는 반영 지연을 봐주기 위해 재시도한다.
// ---------------------------------------------------------------------------------------------

/// findSessionIdByShortId(main.ts)와 동일 — fail-open(fetch_agents_typed_async)을 쓴다(main.ts도
/// fetchAgents를 씀, strict가 아님).
pub async fn find_session_id_by_short_id(short_id: &str) -> Option<String> {
    let agents = fetch_agents_typed_async().await;
    session_id_in(&agents, short_id)
}

/// 목록에서 짧은 id의 sessionId. 아직 비어 있으면 없는 것으로 본다.
pub(crate) fn session_id_in(agents: &[AgentEntry], short_id: &str) -> Option<String> {
    agents.iter().find(|a| a.id.as_deref() == Some(short_id)).map(|a| a.session_id.clone()).filter(|s| !s.is_empty() && s != short_id)
}

/// findSessionIdByShortIdRetrying(main.ts)과 동일 — 800ms→1500ms, 총 3회(즉시 1회 포함). 목록에 끝내 없으면 데몬의 작업 기록에서 찾는다.
pub async fn find_session_id_by_short_id_retrying(short_id: &str) -> Option<String> {
    if let Some(found) = find_session_id_by_short_id(short_id).await {
        return Some(found);
    }
    for delay in [800u64, 1500u64] {
        tokio::time::sleep(Duration::from_millis(delay)).await;
        if let Some(found) = find_session_id_by_short_id(short_id).await {
            return Some(found);
        }
    }
    crate::session_model::job_session_id(short_id)
}

// ---------------------------------------------------------------------------------------------
// resumeLead(main.ts) — 호출부는 반드시 queue_lead_operation(internalId, ...)으로 감싸서
// 호출해야 한다(이 함수 자체는 그 전제 위에서만 안전하다). 큐에서 대기하는 동안 다른 작업이 이미
// 짧은 id/sessionId를 바꿔놨을 수 있으므로, 실행 시점에 internalId로 최신 레코드를 다시 찾는다.
// ---------------------------------------------------------------------------------------------

/// resumeLead(main.ts:2067-2093)의 leads.json 쓰기 판정부만 뽑은 순수 함수 — B-1 fail-closed
/// 가드(짧은 id는 그대로인데 sessionId만 달라 보이면 조회 결과를 신뢰하지 않고 기존 값 유지)를
/// 디스크 I/O 없이 단위 테스트로 검증하기 위함이다. internalId가 일치하는 레코드를 제자리에서
/// 갱신하고, 그런 레코드가 없으면 아무 것도 안 하고 false를 반환한다(호출부는 true일 때만 저장).
fn apply_resume_session_update(
    leads: &mut [LeadRecord],
    internal_id: &str,
    current_id: &str,
    current_session_id: &str,
    new_id: &str,
    new_session_id: Option<&str>,
) -> bool {
    let Some(rec) = leads.iter_mut().find(|l| l.internal_id.as_deref() == Some(internal_id)) else {
        return false;
    };
    if rec.lacks_session_id() {
        // 짧은 id가 들어 있던 자리 — 호출부가 찾아낸 진짜 값으로 채운다.
        rec.session_id = current_session_id.to_string();
    }
    rec.id = new_id.to_string();
    match new_session_id {
        // 짧은 id가 stop 이전과 동일한데 sessionId만 달라진 조합은 정상 resume이라면 있을 수
        // 없다(B-1) — 조회 자체를 못 믿는 게 낫다. 기존 값을 그대로 유지한다.
        Some(sid) if new_id == current_id && sid != current_session_id => {
            log_critical(&format!(
                "[resumeLead] 팀장 {internal_id}({new_id}) — 짧은 id는 그대로인데 sessionId만 달라진 걸로 조회됐습니다\
({current_session_id}→{sid}). 정상 resume이라면 있을 수 없는 조합이라 신뢰하지 않고 기존 sessionId를 유지합니다."
            ));
        }
        Some(sid) => {
            rec.session_id = sid.to_string();
        }
        None => {
            log_critical(&format!(
                "[resumeLead] 팀장 {internal_id}({new_id})의 새 sessionId를 확인하지 못했습니다 — leads.json이 낡은 sessionId({})를 계속 가리킬 수 있습니다.",
                rec.session_id
            ));
        }
    }
    true
}

// resume 직전 `claude stop`이 실패했을 때, 정지할 대상(실행 중인 프로세스)이 없는 "유령" 항목인지
// 판정한다(src/lib/ghostAgent.js와 같은 규칙).
//
// 배경(실측 2026-10-20, g1cl-mgt-leader): 세션이 유휴 60분으로 데몬에 의해 종료 처리돼도 그 job의
// state.json이 비종료 상태(blocked 등)로 남아 있으면, 데몬이 없을 때 `claude agents`는 프로세스 없이
// 그 파일만 보고 항목을 계속 목록에 올린다(pid/status가 없다). 한편 마지막 세션이 정리되면 데몬도 5초
// 뒤 스스로 내려가는데, 데몬이 없으면 `claude stop`은 "couldn't confirm ... the background service may
// be restarting"(exit 1)로 영구 실패하고(재시도·대기로도 안 풀린다, 데몬을 되살리는 건 --bg spawn뿐),
// 앱은 포크 위험 때문에 resume을 중단해서 서로 물려 영영 resume이 안 됐다.
// 프로세스가 없는 항목은 정지할 것도 포크될 것도 없다 — 정지 없이 --resume을 걸면 같은 짧은 id로
// 깨어나는 것을 실측 확인했다. 반대로 살아있는(blocked 포함) 세션은 항상 pid와 status를 가진다 —
// 과거 포크 사고(blocked 팀장에 stop이 실패한 채 resume)는 이쪽이라 반드시 계속 막아야 한다.
pub(crate) fn is_ghost_agent(agent: &AgentEntry) -> bool {
    agent.pid.is_none() && agent.status.is_none()
}

/// 막 뜨는 세션은 프로세스 정보가 아직 없을 수 있어, 시작한 지 이만큼 안 된 항목은 유령으로 보지 않는다.
const GHOST_MIN_AGE_MS: i64 = 30_000;
/// 데몬이 재시작하는 순간의 빈 정보를 "프로세스 없음"으로 읽지 않게, 이 간격으로 두 번 확인한다.
const GHOST_RECHECK_MS: u64 = 1500;

fn lacks_process(agents: &[AgentEntry], id: &str, now: i64) -> bool {
    agents.iter().find(|a| a.id.as_deref() == Some(id)).map_or(true, |a| is_ghost_agent(a) && a.started_at.map_or(true, |t| now - t >= GHOST_MIN_AGE_MS))
}

/// 목록에서 사라졌거나 유령 항목이면 true(두 번 확인). 목록 조회 자체가 실패하면(확인 불가) fail-closed로 false.
pub(crate) async fn has_no_live_process(id: &str) -> bool {
    has_no_live_process_with(id, || Box::pin(fetch_agents_typed_strict())).await
}

async fn has_no_live_process_with(id: &str, fetch: impl Fn() -> BoxFuture<Result<Vec<AgentEntry>, String>>) -> bool {
    for i in 0..2 {
        if i > 0 {
            tokio::time::sleep(Duration::from_millis(GHOST_RECHECK_MS)).await;
        }
        match fetch().await {
            Ok(agents) if lacks_process(&agents, id, crate::timing::now_ms()) => {}
            _ => return false,
        }
    }
    true
}

/// resumeLead(main.ts)와 동일. 호출부(resume_lead_command)가 queue_lead_operation으로 감싸야
/// 한다 — 이 함수 스스로는 직렬화를 강제하지 않는다(main.ts 원본과 같은 책임 분리).
pub async fn resume_lead(internal_id: String, message: String) -> Option<String> {
    if crate::usage_guard::is_paused() {
        log_critical(&format!("[resumeLead] 사용 한도로 일시정지 중이라 팀장 {internal_id}을(를) 이어하지 않습니다."));
        return None;
    }
    let leads = load_leads();
    let mut current = leads.into_iter().find(|l| l.internal_id.as_deref() == Some(internal_id.as_str()))?;

    let readiness = check_directory_claude_ready(&current.target_dir);
    if !readiness.ready {
        log_critical(&claude_not_ready_message(&current.target_dir, readiness.reason.as_deref().unwrap_or("")));
        return None;
    }

    // fail-closed: 확인이 안 되면 "혹시 몰라 살아있다고 가정"하고 stop을 한 번 거친다(그렇지
    // 않으면 실제로 살아있는 세션에 곧장 --resume을 걸어 복사본이 생기는 사고로 이어진다).
    let agents = fetch_agents_typed_strict().await;
    let is_currently_live = agents.as_ref().map_or(true, |list| list.iter().any(|a| a.id.as_deref() == Some(current.id.as_str())));

    if current.lacks_session_id() {
        // 시작할 때 sessionId를 못 찾아 짧은 id가 대신 들어간 기록 — 짧은 id로는 이어할 수 없으므로 멈추기 전에 진짜 값을 찾는다.
        let found = agents.as_ref().ok().and_then(|list| session_id_in(list, &current.id)).or_else(|| crate::session_model::job_session_id(&current.id));
        let Some(sid) = found else {
            log_critical(&format!("[resumeLead] 팀장 {internal_id}({})의 sessionId를 아직 알 수 없어 재개하지 않습니다(세션은 그대로 둡니다).", current.id));
            return None;
        };
        crate::mcp_http::rebind_session(&current.id, &sid);
        current.session_id = sid;
    }

    if is_currently_live {
        if !ensure_stopped(current.id.clone()).await {
            log_critical(&format!(
                "[resumeLead] 팀장 {internal_id}({}) 정지에 실패해 세션 포크 위험이 있어 resume을 중단합니다.",
                current.id
            ));
            return None;
        }
        // A-2: 정확한 방지 효과는 불확실하지만 해될 게 없는 짧은 유예(main.ts 주석과 동일한
        // 판단) — 진짜 안전장치는 아래 resume_spawn_with_retry의 크래시 감지+재시도다.
        tokio::time::sleep(Duration::from_millis(3000)).await;
    }

    // 모델 변경 요청이면 정지가 끝난 지금 respawnFlags에 새 모델을 저장한다(session_model.rs 설명 참고).
    if let Err(e) = crate::session_model::apply_pending(&current.id) {
        log_critical(&format!("[resumeLead] 팀장 {internal_id}({}) 모델 설정을 저장하지 못해 재개를 중단합니다 — {e}", current.id));
        return None;
    }
    let new_id = resume_spawn_with_retry(&internal_id, &current, &message).await?;

    let new_session_id = find_session_id_by_short_id_retrying(&new_id).await;
    // 치명적 버그 수정(β 리뷰, TAURI_NOTICE_QUEUE_DESIGN.md §3-1): queue_lead_operation은 같은
    // internalId끼리만 직렬화하므로, 서로 다른 팀장을 향한 resume이 거의 동시에 이 지점에 도달하면
    // 둘 다 load_leads()로 최신 배열을 각자 읽어와 자기 레코드만 고친 뒤 저장한다 — 그 사이 다른
    // 쪽의 저장이 통째로 덮어써질 수 있다(실측 재현, 5회 중 4회). with_leads_lock으로 이
    // read-modify-write 전체를 원자적으로 만든다.
    let updated = match update_leads_required(|leads| {
        apply_resume_session_update(leads, &internal_id, &current.id, &current.session_id, &new_id, new_session_id.as_deref()).then_some(())
    })
    .await
    {
        Ok(()) => true,
        Err(e) => {
            // 메시지는 이미 세션에 들어갔으므로 실패로 돌려주지 않는다(호출부가 같은 메시지를 다시 보낸다). 기록은 다음 폴링이 sessionId로 바로잡는다.
            log_critical(&format!("[resumeLead] 팀장 {internal_id}({new_id})는 재개됐지만 기록을 저장하지 못했습니다: {e}"));
            false
        }
    };
    // resume.rs 위쪽 background_resume_healing_job의 동일 이유 주석 참고 — leads.json에 실제로
    // 반영됐을 때만 last_known_live_lead_row 캐시도 새 id로 옮긴다.
    if updated {
        migrate_last_known_live_lead_row(&current.id, &new_id);
        crate::member_requests::migrate_pending_requests_lead_id(&current.id, &new_id);
        // sessionId가 실제로 새 값으로 바뀌었으면(apply_resume_session_update가 받아들인 경우만 — 짧은 id가 같은데 sessionId만 다른 조합은 거부된다)
        // 예전 세션의 대화 기록을 자동 수집이 계속 볼 수 있게 이전 id를 기억해 둔다.
        if let Some(sid) = new_session_id.as_deref() {
            if sid != current.session_id && new_id != current.id {
                crate::session_history::remember_replaced_session(&internal_id, &current.session_id, sid);
            }
        }
    }
    Some(new_id)
}

/// 팀원 세션의 모델을 바꾼다 — 정지 → 모델 저장 → 같은 세션으로 재개(session_model.rs 설명 참고). 팀장은 resume_lead가 같은 일을 한다.
pub async fn resume_member_with_model(id: &str, model: &str, message: &str) -> Result<(), String> {
    let agents = fetch_agents_typed_strict().await.map_err(|_| "세션 목록을 확인하지 못했습니다. 잠시 후 다시 시도하세요.".to_string())?;
    let Some(agent) = agents.iter().find(|a| a.id.as_deref() == Some(id)) else {
        return Err("이 팀원이 지금 세션 목록에 없습니다(이미 종료됐을 수 있습니다).".to_string());
    };
    let (session_id, cwd, ghost) = (agent.session_id.clone(), agent.cwd.clone(), is_ghost_agent(agent));
    if session_id.is_empty() || cwd.is_empty() {
        return Err("이 팀원의 세션 정보를 찾지 못했습니다.".to_string());
    }
    if !ghost {
        if !ensure_stopped(id.to_string()).await {
            return Err("팀원 세션을 정지하지 못해(세션 포크 위험) 모델 변경을 중단했습니다.".to_string());
        }
        tokio::time::sleep(Duration::from_millis(3000)).await;
    }
    crate::session_model::write_model_in(&crate::paths::jobs_dir(), id, model)?;
    let flags = vec!["--bg".to_string(), "--resume".to_string(), session_id];
    // 다른 id(복사본)로 뜨면 run_claude_bg가 정리하고 실패를 돌려준다.
    let resumed = run_claude_bg(BgPurpose::Resume { expected_id: id.to_string() }, flags, resolve_long_prompt(message), cwd).await;
    resumed.map(|_| ()).map_err(|_| "팀원 세션을 재개하지 못했습니다 — 세션이 멈춘 채일 수 있으니 팀장에게 확인하세요.".to_string())
}

/// 멈춘 팀원 세션을 같은 대화로 잇는다. 세션이 떠 있으면 먼저 멈춘다(그대로 이으면 복사본이 생긴다).
pub async fn resume_member(id: &str, session_id: &str, cwd: &str, message: &str) -> Result<(), String> {
    if session_id.is_empty() || cwd.is_empty() {
        return Err("이 팀원의 세션 정보를 찾지 못했습니다.".to_string());
    }
    let agents = fetch_agents_typed_strict().await.map_err(|_| "세션 목록을 확인하지 못했습니다.".to_string())?;
    if agents.iter().any(|a| a.id.as_deref() == Some(id) && !is_ghost_agent(a)) {
        if !ensure_stopped(id.to_string()).await {
            return Err("팀원 세션을 정지하지 못해(세션 포크 위험) 이어하지 않았습니다.".to_string());
        }
        tokio::time::sleep(Duration::from_millis(3000)).await;
    }
    let flags = vec!["--bg".to_string(), "--resume".to_string(), session_id.to_string()];
    run_claude_bg(BgPurpose::Resume { expected_id: id.to_string() }, flags, resolve_long_prompt(message), cwd.to_string()).await.map(|_| ()).map_err(|f| f.describe())
}

/// send-to-lead 등 IPC 커맨드(서브청크 δ)가 resumeLead를 호출할 때 반드시 거쳐야 하는 진입점 —
/// queue_lead_operation(internalId, ...)으로 감싸는 것 자체가 A~E군 방어의 전제다(concurrency.rs
/// 참고). δ(send-to-lead 등 실제 알림 큐 IPC)는 아직 이관되지 않아 프런트엔드가 지금 이 커맨드를
/// 호출하는 곳은 없지만, queue_lead_operation의 첫 실제 호출부는 이 β가 추가한다(α가 남겨둔
/// #[allow(dead_code)]를 이 청크에서 뗀다).
#[tauri::command]
pub async fn resume_lead_command(internal_id: String, message: String) -> Option<String> {
    let queue_key = internal_id.clone();
    let job_internal_id = internal_id.clone();
    let handle = tokio::spawn(async move { queue_lead_operation(&queue_key, move || resume_lead(job_internal_id, message)).await });
    match handle.await {
        Ok(result) => result,
        Err(join_err) => {
            log_critical(&format!(
                "[resumeLead] 팀장 {internal_id} resume 큐 작업이 panic했습니다(있어서는 안 되는 상황 — 알림 재큐 등 후속 로직이 실행되지 못했을 수 있습니다) — {join_err}"
            ));
            None
        }
    }
}

// ---------------------------------------------------------------------------------------------
// stop-background-session(main.ts:2507-2510) IPC — 서브청크 δ가 소비하는 IPC 목록에 포함돼
// 있지만, 알림 큐와는 무관하고 이 파일의 stop_session/session_registry.rs의
// get_all_background_sessions를 그대로 호출만 하는 얇은 IPC 껍데기다.
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub async fn stop_background_session_command(short_id: String) -> Vec<crate::session_registry::BackgroundSessionRow> {
    crate::usage_guard::forget(&short_id);
    stop_session(short_id).await;
    crate::session_registry::get_all_background_sessions()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Mutex as StdMutex;

    fn agent(pid: Option<i64>, status: Option<&str>, state: Option<&str>) -> crate::agents_json::AgentEntry {
        crate::agents_json::AgentEntry {
            id: Some("c728206b".to_string()),
            pid,
            cwd: String::new(),
            kind: "background".to_string(),
            started_at: None,
            session_id: String::new(),
            name: None,
            status: status.map(str::to_string),
            state: state.map(str::to_string),
            waiting_for: None,
        }
    }

    #[test]
    fn ghost_agent_is_listed_entry_with_neither_pid_nor_status() {
        // 실측: 종료 처리된 뒤 state.json만 blocked로 남은 유령 항목(g1cl-mgt-leader)
        assert!(is_ghost_agent(&agent(None, None, Some("blocked"))));
    }

    #[test]
    fn live_sessions_are_never_ghosts_even_when_blocked() {
        assert!(!is_ghost_agent(&agent(Some(1234), Some("busy"), Some("working"))));
        // 권한 대기로 멈춘 살아있는 세션 — 과거 포크 사고가 난 쪽이라 반드시 막아야 한다
        assert!(!is_ghost_agent(&agent(Some(1234), Some("waiting"), Some("blocked"))));
        assert!(!is_ghost_agent(&agent(Some(1234), None, None)));
        assert!(!is_ghost_agent(&agent(None, Some("idle"), None)));
    }

    fn listed(id: &str, name: Option<&str>, pid: Option<i64>) -> AgentEntry {
        AgentEntry { id: Some(id.to_string()), name: name.map(str::to_string), pid, ..agent(None, None, None) }
    }

    /// settle_bg를 가짜 목록·정지로 돌리고 (결과, 정지를 시도한 id들)을 돌려준다.
    fn settle(purpose: BgPurpose, marker: Option<LaunchMarker>, exit: BgExit, agents: Result<Vec<AgentEntry>, String>, stop_ok: bool, jobs: &std::path::Path) -> (Option<String>, Vec<String>) {
        let stops = StdMutex::new(Vec::new());
        let stop = |id: &str| {
            stops.lock().unwrap().push(id.to_string());
            stop_ok
        };
        let ports = SettlePorts { agents: &|| agents.clone(), stop: &stop, sleep: &|_| {}, jobs_dir: jobs.to_path_buf() };
        let out = settle_bg(&ports, &purpose, marker.as_ref(), exit);
        (out, stops.into_inner().unwrap())
    }

    #[test]
    fn a_copy_is_the_goal_of_a_fork_but_unwanted_when_resuming() {
        let none = std::path::Path::new("");
        let copied = || BgExit::Copied("c0b1".to_string());
        assert_eq!(settle(BgPurpose::Fork, None, copied(), Ok(vec![]), true, none), (Some("c0b1".to_string()), vec![]));
        let resume = || BgPurpose::Resume { expected_id: "aaaa".to_string() };
        assert_eq!(settle(resume(), None, copied(), Ok(vec![]), true, none), (None, vec!["c0b1".to_string()]));
        // 복사본 문구를 못 알아봐도 id가 다르면 복사본이다
        assert_eq!(settle(resume(), None, BgExit::Started("bbbb".to_string()), Ok(vec![]), true, none), (None, vec!["bbbb".to_string()]));
        assert_eq!(settle(resume(), None, BgExit::Started("aaaa".to_string()), Ok(vec![]), true, none), (Some("aaaa".to_string()), vec![]));
        // 정지가 확인되지 않으면 한 번 더 시도한다
        assert_eq!(settle(resume(), None, copied(), Ok(vec![]), false, none).1.len(), 2);
    }

    #[test]
    fn a_launch_without_an_answer_adopts_only_the_session_it_can_identify() {
        let none = std::path::Path::new("");
        let flags = |name: &str| vec!["--bg".to_string(), "--name".to_string(), name.to_string()];
        let agents = Ok(vec![listed("a1", Some("tm-12345678"), Some(1)), listed("a2", Some("tm-1234567"), Some(2)), listed("a3", Some("결제"), Some(3))]);
        let run = |marker, agents| settle(BgPurpose::Fresh, marker, BgExit::Unconfirmed(BgFailure::TimedOut), agents, true, none);
        assert_eq!(run(launch_marker(&flags("tm-12345678")), agents.clone()), (Some("a1".to_string()), vec![]));
        assert_eq!(launch_marker(&flags("결제")), None, "이름표는 고유하지 않다");
        assert_eq!(run(None, agents), (None, vec![]), "알아볼 수 없으면 아무것도 끄지 않는다");
        let twins = Ok(vec![listed("a1", Some("tm-x"), Some(1)), listed("a2", Some("tm-x"), Some(2))]);
        assert_eq!(run(launch_marker(&flags("tm-x")), twins), (None, vec![]), "둘 이상이면 고르지 않는다");
        assert_eq!(run(launch_marker(&flags("tm-x")), Err("조회 실패".to_string())), (None, vec![]));
        assert_eq!(settle(BgPurpose::Fresh, launch_marker(&flags("tm-x")), BgExit::Failed(BgFailure::NotStarted), Ok(vec![listed("a1", Some("tm-x"), Some(1))]), true, none), (None, vec![]));
    }

    #[test]
    fn a_lead_launch_is_identified_by_its_own_mcp_config() {
        let jobs = std::env::temp_dir().join(format!("ctm-marker-{}", uuid::Uuid::new_v4()));
        let config = |t: &str| format!(r#"{{"mcpServers":{{"team-monitor":{{"headers":{{"Authorization":"Bearer {t}"}}}}}}}}"#);
        for (id, token) in [("a1", "one"), ("a2", "two")] {
            std::fs::create_dir_all(jobs.join(id)).unwrap();
            std::fs::write(jobs.join(id).join("state.json"), serde_json::json!({ "respawnFlags": ["--mcp-config", config(token)] }).to_string()).unwrap();
        }
        let marker = |t: &str| launch_marker(&["--name".to_string(), "결제".to_string(), "--mcp-config".to_string(), config(t)]);
        let agents = || Ok(vec![listed("a1", Some("결제"), Some(1)), listed("a2", Some("결제"), Some(2))]);
        assert_eq!(settle(BgPurpose::Fresh, marker("two"), BgExit::Unconfirmed(BgFailure::TimedOut), agents(), true, &jobs), (Some("a2".to_string()), vec![]));
        assert_eq!(settle(BgPurpose::Fresh, marker("three"), BgExit::Unconfirmed(BgFailure::TimedOut), agents(), true, &jobs), (None, vec![]));
        assert_eq!(launch_marker(&["--mcp-config".to_string(), r#"{"mcpServers":{}}"#.to_string()]), None, "모든 실행이 같은 설정은 표식이 아니다");
        let _ = std::fs::remove_dir_all(&jobs);
    }

    #[test]
    fn the_usage_collector_is_added_to_new_sessions_but_never_to_a_resume() {
        let flags = vec!["--bg".to_string(), "--resume".to_string(), "uuid".to_string()];
        let resume = BgPurpose::Resume { expected_id: "a".to_string() };
        assert_eq!(launch_flags(&resume, &flags, "."), flags, "옵션을 더하면 복사본이 생긴다");
        for purpose in [BgPurpose::Fresh, BgPurpose::Fork] {
            assert!(flag_value(&launch_flags(&purpose, &flags, "."), "--settings").is_some());
        }
    }

    #[test]
    fn every_real_lead_launch_carries_a_marker() {
        let stdio = crate::lead_lifecycle::build_member_spawn_cli_args();
        assert!(launch_marker(&stdio).is_some());
        assert_ne!(launch_marker(&stdio), launch_marker(&crate::lead_lifecycle::build_member_spawn_cli_args()));
    }

    #[test]
    fn a_slow_resume_is_adopted_when_the_same_session_is_running_again() {
        let none = std::path::Path::new("");
        let resume = BgPurpose::Resume { expected_id: "aaaa".to_string() };
        let run = |agents| settle(resume.clone(), None, BgExit::Unconfirmed(BgFailure::TimedOut), Ok(agents), true, none);
        assert_eq!(run(vec![listed("aaaa", None, Some(1))]), (Some("aaaa".to_string()), vec![]));
        assert_eq!(run(vec![listed("aaaa", None, None)]), (None, vec![]), "프로세스 없는 유령은 깨어난 것이 아니다");
        assert_eq!(run(vec![listed("bbbb", None, Some(1))]), (None, vec![]));
    }

    /// 진짜 claude 대신 돌릴 짧은 스크립트.
    fn script(tag: &str, windows: &str, unix: &str) -> (std::path::PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("ctm-bg-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(if cfg!(windows) { "fake.cmd" } else { "fake.sh" });
        std::fs::write(&path, if cfg!(windows) { format!("@echo off\r\n{}\r\n", windows.replace('\n', "\r\n")) } else { format!("#!/bin/sh\n{unix}\n") }).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let program = path.to_string_lossy().to_string();
        (dir, program)
    }

    #[test]
    fn a_flood_of_error_output_does_not_block_the_launch() {
        let line = "x".repeat(200);
        let (dir, program) = script(
            "flood",
            &format!("for /L %%i in (1,1,1500) do echo {line} 1>&2\necho backgrounded : abc123"),
            &format!("i=0; while [ $i -lt 1500 ]; do echo {line} >&2; i=$((i+1)); done\necho 'backgrounded : abc123'"),
        );
        assert_eq!(run_bg_process(&program, &[], "p", &dir.to_string_lossy(), Duration::from_secs(30)), BgExit::Started("abc123".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_silent_launch_times_out_without_hanging_on_inherited_pipes() {
        let (dir, program) = script("slow", "ping -n 12 127.0.0.1", "sleep 12");
        let started = std::time::Instant::now();
        assert_eq!(run_bg_process(&program, &[], "p", &dir.to_string_lossy(), Duration::from_millis(500)), BgExit::Unconfirmed(BgFailure::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(9), "{:?}", started.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exit_status_separates_failed_from_unknown() {
        let (dir, program) = script("fail", "echo boom 1>&2\nexit /b 3", "echo boom >&2; exit 3");
        assert_eq!(run_bg_process(&program, &[], "p", &dir.to_string_lossy(), Duration::from_secs(20)), BgExit::Failed(BgFailure::Exited(Some(3))));
        let (dir2, program) = script("odd", "echo hello", "echo hello");
        assert_eq!(run_bg_process(&program, &[], "p", &dir2.to_string_lossy(), Duration::from_secs(20)), BgExit::Unconfirmed(BgFailure::NoId));
        assert_eq!(run_bg_process("ctm-no-such-program", &[], "p", &dir2.to_string_lossy(), Duration::from_secs(20)), BgExit::Failed(BgFailure::NotStarted));
        assert!(BgFailure::TimedOut.describe().contains("45초") && BgFailure::TimedOut.describe().contains("세션 정리"));
        let failed = BgFailure::Exited(Some(3)).describe();
        assert!(failed.contains("종료 코드 3") && !failed.contains("초 안에") && !failed.contains("세션 정리"), "{failed}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn logged_output_keeps_the_reason_but_not_our_secrets() {
        let prompt = "결제 서버 비밀번호는 hunter2 이니 조용히 확인해라";
        let config = r#"{"mcpServers":{"team-monitor":{"url":"http://127.0.0.1:47821/mcp"}}}"#;
        let raw = format!("\x1b[31merror:\x1b[0m unknown option\nargs: {config} -- {prompt}\nAuthorization: Bearer abc.def token {}\nPlease run /login", "a1".repeat(32));
        let out = loggable_output(&raw, &[prompt, config]);
        assert!(out.contains("unknown option") && out.contains("Please run /login"), "{out}");
        for hidden in ["hunter2", "비밀번호", "47821", "abc.def", "a1a1a1"] {
            assert!(!out.contains(hidden), "{hidden}: {out}");
        }
        assert!(!loggable_output("잘린 비밀번호는 hunter2 이니 조", &[prompt]).contains("hunter2"), "일부만 찍혀도 가린다");
        assert!(loggable_output(&"가 나 ".repeat(5000), &[]).chars().count() <= LOG_EXCERPT_CHARS);
    }

    #[test]
    fn only_a_settled_ghost_or_a_missing_session_lacks_a_process() {
        let ghost = |started: Option<i64>| AgentEntry { started_at: started, ..listed("g", None, None) };
        assert!(lacks_process(&[], "g", 100_000));
        assert!(lacks_process(&[ghost(Some(0))], "g", 100_000));
        assert!(!lacks_process(&[ghost(Some(99_000))], "g", 100_000), "막 뜨는 세션일 수 있다");
        assert!(!lacks_process(&[listed("g", None, Some(7))], "g", 100_000));
    }

    #[tokio::test(start_paused = true)]
    async fn a_moment_without_process_info_is_not_proof_of_death() {
        let check = |answers: Vec<Result<Vec<AgentEntry>, String>>| async move {
            let left = StdMutex::new(answers);
            has_no_live_process_with("g", || {
                let next = left.lock().unwrap().remove(0);
                Box::pin(async move { next })
            })
            .await
        };
        let ghost = || Ok(vec![listed("g", None, None)]);
        assert!(check(vec![ghost(), ghost()]).await);
        assert!(!check(vec![ghost(), Ok(vec![listed("g", None, Some(7))])]).await);
        assert!(!check(vec![ghost(), Err("조회 실패".to_string())]).await);
        assert!(!check(vec![Err("조회 실패".to_string())]).await);
    }

    #[tokio::test]
    async fn stopping_succeeds_for_a_ghost_and_fails_for_a_session_that_stays_alive() {
        let run = |stop: bool, dead: bool| async move { ensure_stopped_with("ghost-x", |_| Box::pin(async move { stop }), |_| Box::pin(async move { dead })).await };
        assert!(run(true, false).await);
        assert!(!state().lock().unwrap().ended_ghosts.contains_key("ghost-x"));
        assert!(!run(false, false).await, "살아 있는 세션을 멈춘 것으로 보면 안 된다");
        assert!(run(false, true).await);
        assert!(state().lock().unwrap().ended_ghosts.remove("ghost-x").is_some());
    }

    fn fake_lead(internal_id: &str, id: &str, session_id: &str, target_dir: &str) -> LeadRecord {
        LeadRecord {
            id: id.to_string(),
            session_id: session_id.to_string(),
            target_dir: target_dir.to_string(),
            launched_at: 1_000,
            approved_members: Vec::new(),
            label: None,
            ai_title: None,
            internal_id: Some(internal_id.to_string()),
            auto_stall_nudge: None,
            secret: None,
            startup_warning: None,
        }
    }

    // schedule_healing을 no-op으로 둔 포트 — resume_spawn_with_retry_with_ports를 직접 테스트할
    // 때, 실제 schedule_background_resume_healing(real_ports() 기반 13초 백그라운드 치유)이
    // 테스트 프로세스 안에서 방치된 채로 실제 claude 프로세스를 spawn 시도하지 않게 막는다.
    fn noop_healing() -> Arc<dyn Fn(String, LeadRecord, String, String) + Send + Sync> {
        Arc::new(|_, _, _, _| {})
    }

    // ---- 시나리오 1: 정상 케이스(1회 성공) ----
    #[tokio::test(start_paused = true)]
    async fn resume_spawn_with_retry_succeeds_on_first_attempt_without_any_retry_gap() {
        let _g = crate::board_state::test_global_lock();
        let call_count = Arc::new(AtomicI64::new(0));
        let call_count_clone = call_count.clone();
        let ports = ResumePorts {
            run_claude_bg: Arc::new(move |_id, _flags, _prompt, _cwd| {
                call_count_clone.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Some("lead1".to_string()) })
            }),
            agents_alive: Arc::new(|_id| Box::pin(async { Ok(true) })),
            cleanup_fork: Arc::new(|_id| panic!("정상 케이스에서는 cleanup_fork가 호출되면 안 된다")),
            schedule_healing: noop_healing(),
            is_paused: || false,
        };
        let current = fake_lead("internal-1", "lead1", "session-1", "C:\\fake");
        let result = resume_spawn_with_retry_with_ports(&ports, "internal-1", &current, "hi").await;
        assert_eq!(result, Some("lead1".to_string()));
        // 정상 경로는 resumeOnce를 딱 한 번만 호출하고(재시도 없음) 곧바로 반환해야 한다 —
        // resumeSpawnWithRetry의 "첫 시도는 기다리지 않고 바로 반환" 비대칭 구조 검증.
        assert_eq!(call_count.load(Ordering::SeqCst), 1);
    }

    // ---- 시나리오 2: 1차 실패 후 재시도 성공 ----
    #[tokio::test(start_paused = true)]
    async fn resume_retries_after_first_attempt_fails_and_second_succeeds() {
        let _g = crate::board_state::test_global_lock();
        let call_count = Arc::new(AtomicI64::new(0));
        let call_count_clone = call_count.clone();
        let ports = ResumePorts {
            run_claude_bg: Arc::new(move |_id, _flags, _prompt, _cwd| {
                let n = call_count_clone.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if n == 0 {
                        None // 1차 시도: "backgrounded" 마커 없음/타임아웃
                    } else {
                        Some("lead1".to_string())
                    }
                })
            }),
            agents_alive: Arc::new(|_id| Box::pin(async { Ok(true) })),
            cleanup_fork: Arc::new(|_id| panic!("이 시나리오에서는 포크가 감지되면 안 된다")),
            schedule_healing: noop_healing(),
            is_paused: || false,
        };
        let current = fake_lead("internal-2", "lead1", "session-2", "C:\\fake");
        let result = resume_spawn_with_retry_with_ports(&ports, "internal-2", &current, "hi").await;
        assert_eq!(result, Some("lead1".to_string()));
        assert_eq!(call_count.load(Ordering::SeqCst), 2, "1차 실패 + 2차 성공으로 정확히 두 번 호출돼야 한다");

        // 성공 후에는 resumeRetryStatus가 지워져 있어야 한다(재시도 완료 후 정리).
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        assert!(!guard.resume_retry_status.contains_key("internal-2"));
    }

    // ---- 시나리오 3: 전부 실패 ----
    #[tokio::test(start_paused = true)]
    async fn resume_gives_up_after_max_attempts_all_fail() {
        let _g = crate::board_state::test_global_lock();
        let call_count = Arc::new(AtomicI64::new(0));
        let call_count_clone = call_count.clone();
        let ports = ResumePorts {
            run_claude_bg: Arc::new(move |_id, _flags, _prompt, _cwd| {
                call_count_clone.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { None })
            }),
            agents_alive: Arc::new(|_id| Box::pin(async { Ok(true) })),
            cleanup_fork: Arc::new(|_id| panic!("이 시나리오에서는 포크가 감지되면 안 된다")),
            schedule_healing: noop_healing(),
            is_paused: || false,
        };
        let current = fake_lead("internal-3", "lead1", "session-3", "C:\\fake");
        let result = resume_spawn_with_retry_with_ports(&ports, "internal-3", &current, "hi").await;
        assert_eq!(result, None);
        assert_eq!(call_count.load(Ordering::SeqCst), MAX_RESUME_ATTEMPTS, "MAX_RESUME_ATTEMPTS(3)번 전부 시도하고 포기해야 한다");

        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        assert!(!guard.resume_retry_status.contains_key("internal-3"), "실패로 끝나도 재시도 상태는 정리돼야 한다");
    }

    // ---- 시나리오 4: 짧은 id 불일치로 감지되는 포크 ----
    #[tokio::test(start_paused = true)]
    async fn resume_once_detects_fork_by_id_mismatch_and_cleans_up() {
        let _g = crate::board_state::test_global_lock();
        let cleanup_called_with: Arc<StdMutex<Option<String>>> = Arc::new(StdMutex::new(None));
        let cleanup_called_with_clone = cleanup_called_with.clone();
        let ports = ResumePorts {
            // "started a copy" 문구를 놓쳤다고 가정 — run_claude_bg가 그냥 다른 짧은 id를 돌려준다.
            run_claude_bg: Arc::new(|_id, _flags, _prompt, _cwd| Box::pin(async { Some("forked-copy-id".to_string()) })),
            agents_alive: Arc::new(|_id| Box::pin(async { Ok(true) })),
            cleanup_fork: Arc::new(move |id| {
                *cleanup_called_with_clone.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
            }),
            schedule_healing: Arc::new(|_, _, _, _| panic!("포크로 감지되면 resumeOnce가 None을 반환하므로 healing이 예약되면 안 된다")),
            is_paused: || false,
        };
        let current = fake_lead("internal-4", "original-id", "session-4", "C:\\fake");
        let result = resume_once_with_ports(&ports, "internal-4", &current, "hi", 1).await;
        assert_eq!(result, None, "id가 다르면 성공으로 취급하면 안 된다");
        assert_eq!(cleanup_called_with.lock().unwrap_or_else(|e| e.into_inner()).as_deref(), Some("forked-copy-id"), "복사본 정리가 정확한 id로 호출돼야 한다");
    }

    // resumeRetryFrom의 크래시 감지(A-3) — resumeOnce는 성공하지만(같은 id로 돌아옴)
    // RESUME_SETTLE_CHECK_MS 뒤 생존 확인에서 죽어있는 것으로 나오면 실패로 취급하고 재시도해야
    // 한다.
    #[tokio::test(start_paused = true)]
    async fn resume_retry_treats_post_settle_crash_as_failure_and_retries() {
        let _g = crate::board_state::test_global_lock();
        let attempt_count = Arc::new(AtomicI64::new(0));
        let attempt_count_clone = attempt_count.clone();
        let ports = ResumePorts {
            run_claude_bg: Arc::new(move |_id, _flags, _prompt, _cwd| {
                attempt_count_clone.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Some("lead1".to_string()) })
            }),
            // 첫 생존 확인만 실패(크래시)로 응답하고, 이후엔 살아있다고 응답한다.
            agents_alive: {
                let checked = Arc::new(AtomicI64::new(0));
                Arc::new(move |_id| {
                    let n = checked.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async move { Ok(n > 0) })
                })
            },
            cleanup_fork: Arc::new(|_id| {}),
            schedule_healing: noop_healing(),
            is_paused: || false,
        };
        let current = fake_lead("internal-5", "lead1", "session-5", "C:\\fake");
        let result = resume_retry_from_with_ports(&ports, "internal-5", &current, "hi", 1).await;
        assert_eq!(result, Some("lead1".to_string()));
        assert_eq!(attempt_count.load(Ordering::SeqCst), 2, "첫 settle 확인이 크래시로 나오면 한 번 더 시도해야 한다");
    }

    // 긴급 중지(실측 2026-10-22): resume 직후 13초 안에 사용자가 일부러 멈추면 생존 확인이 "사라짐"으로 나오지만 크래시가 아니다 — 같은
    // 메시지로 다시 띄우면 중지가 무효가 되므로(실제로 같은 메시지가 두 번 실행됐다) 재시도하지 말아야 한다.
    #[tokio::test(start_paused = true)]
    async fn resume_retry_does_not_relaunch_when_the_lead_was_just_emergency_stopped() {
        let _g = crate::board_state::test_global_lock();
        let attempt_count = Arc::new(AtomicI64::new(0));
        let attempt_count_clone = attempt_count.clone();
        let ports = ResumePorts {
            run_claude_bg: Arc::new(move |_id, _flags, _prompt, _cwd| {
                attempt_count_clone.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Some("estop-lead".to_string()) })
            }),
            agents_alive: Arc::new(|_id| Box::pin(async { Ok(false) })), // 13초 뒤 확인하니 사라져 있음
            cleanup_fork: Arc::new(|_id| {}),
            schedule_healing: noop_healing(),
            is_paused: || false,
        };
        crate::board_state::mark_emergency_stopped("estop-lead"); // 사용자가 그 사이에 긴급 중지를 눌렀다
        let current = fake_lead("internal-estop", "estop-lead", "session-estop", "C:\\fake");
        let result = resume_retry_from_with_ports(&ports, "internal-estop", &current, "hi", 1).await;
        assert_eq!(result, Some("estop-lead".to_string()));
        assert_eq!(attempt_count.load(Ordering::SeqCst), 1, "긴급 중지된 것은 크래시가 아니므로 같은 메시지로 다시 띄우면 안 된다");
    }

    // agents_alive 조회 자체가 실패하면 fail-closed(성공으로 간주)해서 불필요한 재시도를 피해야
    // 한다(A-3 주석 그대로).
    #[tokio::test(start_paused = true)]
    async fn resume_retry_fails_closed_when_survival_check_itself_errors() {
        let _g = crate::board_state::test_global_lock();
        let ports = ResumePorts {
            run_claude_bg: Arc::new(|_id, _flags, _prompt, _cwd| Box::pin(async { Some("lead1".to_string()) })),
            agents_alive: Arc::new(|_id| Box::pin(async { Err("agents --json 조회 실패".to_string()) })),
            cleanup_fork: Arc::new(|_id| {}),
            schedule_healing: noop_healing(),
            is_paused: || false,
        };
        let current = fake_lead("internal-6", "lead1", "session-6", "C:\\fake");
        let result = resume_retry_from_with_ports(&ports, "internal-6", &current, "hi", 1).await;
        assert_eq!(result, Some("lead1".to_string()), "생존 확인 자체가 실패하면 fail-closed로 성공 취급해야 한다");
    }

    // ---- apply_resume_session_update: B-1 fail-closed 가드 순수 함수 테스트 ----
    #[test]
    fn apply_resume_session_update_keeps_old_session_id_when_short_id_unchanged_but_session_id_differs() {
        let mut leads = vec![fake_lead("internal-b1", "lead1", "old-session", "C:\\fake")];
        let updated = apply_resume_session_update(&mut leads, "internal-b1", "lead1", "old-session", "lead1", Some("suspicious-new-session"));
        assert!(updated);
        assert_eq!(leads[0].session_id, "old-session", "짧은 id가 안 바뀌었는데 sessionId만 달라 보이면 기존 값을 유지해야 한다(B-1)");
        assert_eq!(leads[0].id, "lead1");
    }

    #[test]
    fn apply_resume_session_update_accepts_new_session_id_when_short_id_actually_changed() {
        // 짧은 id 자체가 바뀐 경우(진짜 포크로부터 복구된 경우 등)는 B-1 가드에 안 걸리므로
        // 정상적으로 갱신돼야 한다.
        let mut leads = vec![fake_lead("internal-b1b", "old-lead-id", "old-session", "C:\\fake")];
        let updated = apply_resume_session_update(&mut leads, "internal-b1b", "old-lead-id", "old-session", "new-lead-id", Some("new-session"));
        assert!(updated);
        assert_eq!(leads[0].id, "new-lead-id");
        assert_eq!(leads[0].session_id, "new-session");
    }

    #[test]
    fn apply_resume_session_update_fills_a_short_id_placeholder() {
        let mut leads = vec![fake_lead("internal-s", "lead1", "lead1", "C:\\fake")];
        assert!(apply_resume_session_update(&mut leads, "internal-s", "lead1", "real-session", "lead1", None));
        assert_eq!(leads[0].session_id, "real-session");
    }

    #[test]
    fn apply_resume_session_update_keeps_old_session_id_when_lookup_failed() {
        let mut leads = vec![fake_lead("internal-b2", "lead1", "old-session", "C:\\fake")];
        let updated = apply_resume_session_update(&mut leads, "internal-b2", "lead1", "old-session", "lead1", None);
        assert!(updated);
        assert_eq!(leads[0].session_id, "old-session", "새 sessionId 조회가 실패하면 낡은 값이라도 유지해야 한다");
    }

    #[test]
    fn apply_resume_session_update_returns_false_when_internal_id_not_found() {
        let mut leads = vec![fake_lead("internal-other", "lead1", "session", "C:\\fake")];
        let updated = apply_resume_session_update(&mut leads, "internal-missing", "lead1", "session", "lead1", Some("session2"));
        assert!(!updated);
    }

    // "먼저 들어온 resume_lead_command 호출이 큐 직렬화를 실제로 타는지"까지 확인하는 통합
    // 테스트는 leads.json 실제 파일 I/O + queue_lead_operation을 함께 검증해야 해서 무겁다 —
    // concurrency.rs의 queued_operations_on_same_key_run_strictly_in_order가 큐 자체의 직렬화를
    // 이미 검증하고, 위 apply_resume_session_update 테스트가 leads.json 쓰기
    // 판정 로직을 디스크 I/O 없이 검증하므로 이 둘을 합치는 실제 파일 기반 통합 테스트는 중복이라
    // 생략한다(설계 문서 §2-β "독립적 검증 가능성" — 계층별로 이미 커버됨). 다만 "서로 다른
    // internalId끼리(=서로 다른 큐 액터끼리) leads.json에 동시에 쓰면 어떻게 되는지"는 큐 직렬화
    // 테스트가 전혀 커버하지 못하는 별개의 축이다 — 이건 session_registry.rs의
    // leads_json_lost_update_is_reproducible_without_the_lock/
    // with_leads_lock_prevents_lost_update_under_concurrent_writes_to_different_leads가
    // 실제 파일 I/O로 검증한다(β 리뷰가 지적한 치명적 버그의 재현/수정 확인).
    //
    // 실제 claude 프로세스를 spawn하는 통합 테스트에 대한 판단: check_claude_binary_once(아래)는
    // `where claude`만 실행하는 읽기 전용 조회라 안전하지만, run_claude_bg/stop_session/
    // resume_once를 실제 claude 프로세스로 끝까지 돌리는 테스트는 `claude --bg`가 실제 백그라운드
    // 세션을 만들고 `claude stop`이 실제 세션을 종료시킨다 — 이 저장소 자체가 지금 팀장/팀원
    // 세션으로 운영되고 있는 실제 개발 머신에서 자동 테스트로 실행하기엔 위험이 너무 크다(잘못된
    // 세션을 stop하거나 고아 세션을 남길 위험). 그래서 실제 claude --bg/--resume/stop 통합 테스트는
    // 의도적으로 추가하지 않았다 — 이 판단 자체를 문서화해서(요청받은 "포기한 이유 문서화" 원칙,
    // J-1 처리 방식과 동일) 리뷰어가 빠뜨린 게 아니라 의식적인 선택임을 알 수 있게 한다.
    #[test]
    fn checks_real_claude_binary_location_readonly() {
        // 부작용 없는 유일한 실제 프로세스 테스트 — where claude 실행 결과 자체는 검증하지 않고
        // (설치 환경마다 다름) panic 없이 끝나는지만 확인한다.
        check_claude_binary_blocking();
    }
}
