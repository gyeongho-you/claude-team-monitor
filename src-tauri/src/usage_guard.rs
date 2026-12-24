// 사용 한도 기능의 실행 부분 — 3초마다 값·설정·세션 목록을 읽어 usage_limits.rs의 상태 기계에 넘기고, 돌려받은 일(정리 요청·정지·이어하기)을 실행한다.
//
// 상태는 앱 프로세스가 들고 있고 바뀔 때마다 usage-guard.json에 저장한다. 팀장이 stdio 방식으로 붙인 MCP 서버(다른 프로세스)는 그 파일을 읽어 막는다.
//
// 앱이 막을 수 없는 것: 세션끼리 SendMessage로 깨우기, 사용자가 터미널에서 직접 시킨 일, 앱에 등록되지 않은 세션.

use crate::agents_json::{fetch_agents_typed_strict, get_status, AgentEntry};
use crate::concurrency::queue_lead_operation;
use crate::logging::log_critical;
use crate::resume::{ensure_stopped, is_ghost_agent};
use crate::session_registry::{load_leads, load_members, LeadRecord, MemberRecord};
use crate::timing::now_ms;
use crate::usage_limits::{Action, FieldError, FinishNotice, GuardSettings, GuardState, HitLimit, Input, LimitKind, ResumeOutcome, ResumeResult, SessionKind, SessionRef, SessionView, StopOutcome, UsageData};
use serde::Serialize;
use serde_json::Value;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

const TICK: Duration = Duration::from_secs(3);

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[derive(Default)]
struct Guard {
    state: GuardState,
    usage: UsageData,
    /// 마지막으로 저장한 내용(같으면 다시 쓰지 않는다)
    saved: Option<String>,
}

/// 앱 본체인가. MCP 서버 프로세스와 시험에서는 false라 상태를 바꾸거나 저장하지 않는다.
static IS_APP: AtomicBool = AtomicBool::new(false);

fn guard() -> MutexGuard<'static, Guard> {
    static GUARD: OnceLock<Mutex<Guard>> = OnceLock::new();
    GUARD.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

fn state_file() -> PathBuf {
    crate::paths::app_data_dir().join("usage-guard.json")
}

fn load_state(path: &std::path::Path) -> GuardState {
    let Some(raw) = crate::json_file::read_json_text_guarded(path) else { return GuardState::default() };
    serde_json::from_str(&raw).unwrap_or_else(|_| {
        crate::json_file::backup_corrupt_json(path, &raw);
        GuardState::default()
    })
}

fn save_state(path: &std::path::Path, g: &mut Guard) {
    let Ok(text) = serde_json::to_string(&g.state) else { return };
    if g.saved.as_deref() == Some(text.as_str()) {
        return;
    }
    match crate::json_file::write_json_file_atomic(path, &g.state) {
        Ok(()) => g.saved = Some(text),
        // 다음 갱신 때 다시 시도한다. 지금 실행 중인 앱의 동작에는 영향이 없다.
        Err(e) => eprintln!("[usage_guard] 상태를 저장하지 못했습니다: {e}"),
    }
}

/// 상태를 바꾸고 바로 저장한다.
fn change<R>(f: impl FnOnce(&mut GuardState) -> R) -> Option<R> {
    if !IS_APP.load(Ordering::SeqCst) {
        return None;
    }
    let mut g = guard();
    let out = f(&mut g.state);
    save_state(&state_file(), &mut g);
    Some(out)
}

/// 앱 시작 때 한 번 부른다. 화면이 뜨기 전에 저장된 일시정지를 되살린다.
pub fn start() {
    {
        let mut g = guard();
        g.state = load_state(&state_file());
    }
    IS_APP.store(true, Ordering::SeqCst);
    tauri::async_runtime::spawn(async {
        loop {
            // 한 번의 실패(패닉)로 감시가 조용히 멈추지 않게 따로 돌린다.
            if let Err(e) = tokio::spawn(tick()).await {
                log_critical(&format!("[usage_guard] 사용 한도 확인 중 오류가 났습니다: {e}"));
            }
            tokio::time::sleep(TICK).await;
        }
    });
}

async fn tick() {
    let settings = crate::settings::load_usage_settings();
    let now = now_ms();
    let needs_sessions = {
        let mut g = guard();
        // 쓰는 순간과 겹쳐 못 읽었으면 직전 값을 쓴다.
        if let Some(usage) = std::fs::read(crate::usage_collector::usage_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
            g.usage = usage;
        }
        g.state.needs_sessions(now)
    };
    let sessions = if needs_sessions { registered_sessions().await.ok() } else { None };
    let usage = guard().usage.clone();
    let before = guard().state.is_paused();
    let input = Input { now_ms: now_ms(), settings: &settings, usage: &usage, sessions: sessions.as_deref() };
    let Some(actions) = change(|s| s.step(&input)) else { return };
    let limits = guard().state.pause.as_ref().map(|p| p.limits.clone());
    if before != limits.is_some() {
        log_critical(&match &limits {
            Some(l) => format!("[usage_guard] {}에 도달해 일시정지합니다.", describe(l)),
            None => "[usage_guard] 사용 한도 일시정지가 풀렸습니다.".to_string(),
        });
    }
    for action in actions {
        tokio::spawn(execute(action, settings.grace_min));
    }
}

async fn execute(action: Action, grace_min: i64) {
    match action {
        Action::AskWrapUp(s) => {
            let limits = guard().state.pause.as_ref().map(|p| p.limits.clone());
            let delivered = match limits {
                None => false, // 그 사이 풀렸다
                Some(limits) => match crate::daemon_reply::reply_to_session(&s.id, &wrap_up_message(&limits, grace_min)).await {
                    Ok(()) => true,
                    Err(e) => {
                        log_critical(&format!("[usage_guard] {}({})에 정리 요청을 전달하지 못했습니다 — {e}", s.label, s.id));
                        false
                    }
                },
            };
            change(|st| st.on_asked(&s.id, delivered, now_ms()));
        }
        Action::Stop(s) => {
            let id = s.id.clone();
            let outcome = match s.internal_id.clone() {
                // 같은 팀장의 재시작·이어하기와 겹치지 않게 같은 줄에 세운다.
                Some(internal) => tokio::spawn(async move { queue_lead_operation(&internal, move || stop_if_still_working(real_stop_ports(), s)).await }).await,
                None => tokio::spawn(stop_if_still_working(real_stop_ports(), s)).await,
            }
            .unwrap_or(StopOutcome::Failed);
            change(|st| st.on_stop(&id, outcome, now_ms()));
        }
        Action::Resume { session, was_stopped, told } => {
            let (id, label) = (session.id.clone(), session.label.clone());
            let correction = session.lead_internal_id.clone().filter(|_| told).map(|lead| (lead, stopped_marker(&session), resumed_after_all_message(&session)));
            let outcome = tokio::spawn(resume_session(session, was_stopped, told)).await.unwrap_or_else(|e| ResumeOutcome::Failed(e.to_string()));
            if !matches!(outcome, ResumeOutcome::Resumed | ResumeOutcome::AlreadyWorking) {
                log_critical(&format!("[usage_guard] {label}({id})을(를) 이어하지 않았습니다 — {outcome:?}"));
            } else if let Some((lead, marker, message)) = correction.filter(|_| outcome == ResumeOutcome::Resumed) {
                // 팀장이 같은 팀원에게 따로 일을 시키지 않게 바로잡는다. 앞의 알림이 아직 대기열에 있으면 대신한다.
                crate::notice_queue::queue_replacing_notice(&lead, &marker, &message, crate::notice_queue::NoticeOrigin::System).await;
            }
            change(|st| st.on_resume(&id, outcome, now_ms()));
        }
        Action::TellLead { session, was_stopped, why } => {
            let Some(lead) = session.lead_internal_id.clone().filter(|i| load_leads().iter().any(|l| l.internal_id.as_ref() == Some(i))) else { return };
            // 보통 알림으로 쌓는다: 꺼져 있는 팀장을 이것 때문에 깨우지 않고, 다시 켜지면 전달된다.
            crate::notice_queue::queue_replacing_notice(&lead, &stopped_marker(&session), &left_stopped_message(&session, was_stopped, why.as_deref()), crate::notice_queue::NoticeOrigin::System).await;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 등록된 세션
// ---------------------------------------------------------------------------------------------

async fn registered_sessions() -> Result<Vec<SessionView>, String> {
    let agents = fetch_agents_typed_strict().await?;
    tokio::task::spawn_blocking(move || registered_in(&agents, &load_leads(), &load_members())).await.map_err(|e| e.to_string())
}

fn is_working(agent: &AgentEntry) -> bool {
    // 사용자의 답을 기다리는 세션은 한도를 쓰지 않고, 건드리면 선택지가 사라진다.
    get_status(agent.status.as_deref(), agent.state.as_deref()) == "busy" && agent.waiting_for.is_none()
}

/// 지금 떠 있는 세션 중 앱에 등록된 팀장·팀원만 고른다.
fn registered_in(agents: &[AgentEntry], leads: &[LeadRecord], members: &[MemberRecord]) -> Vec<SessionView> {
    let folder = |cwd: &str| cwd.rsplit(['/', '\\']).find(|p| !p.is_empty()).unwrap_or(cwd).to_string();
    agents
        .iter()
        .filter(|a| a.kind == "background" && !is_ghost_agent(a))
        .filter_map(|a| {
            let id = a.id.clone()?;
            let same_session = |sid: &str| !sid.is_empty() && sid == a.session_id;
            let (kind, internal_id, label, lead_internal_id) = if let Some(l) = leads.iter().find(|l| l.id == id || same_session(&l.session_id)) {
                (SessionKind::Lead, l.internal_id.clone(), l.label.clone(), None)
            } else {
                let m = members.iter().find(|m| m.member_id == id || m.session_id.as_deref().is_some_and(same_session))?;
                (SessionKind::Member, None, m.label.clone(), leads.iter().find(|l| l.id == m.lead_id).and_then(|l| l.internal_id.clone()))
            };
            let session = SessionRef { id, session_id: a.session_id.clone(), kind, internal_id, cwd: a.cwd.clone(), label: label.filter(|l| !l.is_empty()).unwrap_or_else(|| folder(&a.cwd)), lead_internal_id };
            Some(SessionView { session, working: is_working(a) })
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// 정지
// ---------------------------------------------------------------------------------------------

struct StopPorts {
    paused: fn() -> bool,
    sessions: Box<dyn Fn() -> BoxFuture<Result<Vec<SessionView>, String>> + Send + Sync>,
    stop: Box<dyn Fn(String) -> BoxFuture<bool> + Send + Sync>,
}

fn real_stop_ports() -> StopPorts {
    StopPorts { paused: || guard().state.is_paused(), sessions: Box::new(|| Box::pin(registered_sessions())), stop: Box::new(|id| Box::pin(ensure_stopped(id))) }
}

/// 멈추기 직전에 다시 확인한다: 아직 정지 중인가, 아직 등록돼 있는가, 아직 일하는가.
async fn stop_if_still_working(ports: StopPorts, s: SessionRef) -> StopOutcome {
    if !(ports.paused)() {
        return StopOutcome::NotNeeded;
    }
    let Ok(sessions) = (ports.sessions)().await else { return StopOutcome::Unknown };
    if !sessions.iter().any(|v| v.session.id == s.id && v.working) {
        return StopOutcome::NotNeeded;
    }
    if !(ports.stop)(s.id.clone()).await {
        log_critical(&format!("[usage_guard] {}({})을(를) 멈추지 못했습니다.", s.label, s.id));
        return StopOutcome::Failed;
    }
    // 긴급 중지와 같다: 크래시로 오해해 되살리지 않게 표시하고, 팀장은 바로 오프라인으로 보여 준다.
    crate::board_state::mark_emergency_stopped(&s.id);
    if s.kind == SessionKind::Lead {
        crate::board_state::state().lock().unwrap_or_else(|e| e.into_inner()).lead_first_miss_at.insert(s.id.clone(), 0);
    }
    log_critical(&format!("[usage_guard] 정리 시간이 지나 {}({})을(를) 멈췄습니다.", s.label, s.id));
    StopOutcome::Stopped
}

// ---------------------------------------------------------------------------------------------
// 이어하기
// ---------------------------------------------------------------------------------------------

const RESUME_MESSAGE: &str = "[알림] 사용 한도 때문에 멈췄던 작업을 다시 시작합니다. 앞에서 정리해 둔 진행 상황(한 일, 남은 일, 다음 단계)을 확인하고 이어서 진행하세요. 멈추라거나 새 팀원을 띄우지 말라던 요청은 이제 끝났습니다. 팀원이 있다면 팀원에게도 앱이 이어서 하라고 따로 알립니다. 남은 일이 없으면 결과만 짧게 정리하세요.";

/// 이 세션을 아직 이어해도 되는가. 되면 지금의 짧은 id, 아니면 이유.
fn still_registered(s: &SessionRef, leads: &[LeadRecord], member: Option<&MemberRecord>) -> Result<String, String> {
    match s.kind {
        SessionKind::Lead => {
            let rec = leads.iter().find(|l| l.internal_id.is_some() && l.internal_id == s.internal_id).ok_or("팀장 기록이 삭제됐습니다")?;
            if rec.id != s.id && rec.session_id != s.session_id {
                return Err("그 사이 새로 시작한 팀장입니다".to_string());
            }
            Ok(rec.id.clone())
        }
        SessionKind::Member => {
            let rec = member.ok_or("팀원 등록이 삭제됐습니다")?;
            if !leads.iter().any(|l| l.id == rec.lead_id) {
                return Err("소속 팀장이 없습니다".to_string());
            }
            Ok(s.id.clone())
        }
    }
}

/// 데몬 기록으로 이 세션이 어떻게 끝났는지 본다. 스스로 끝났으면(쉬다가 정리됨 등) true, 누가 멈췄으면 false, 모르면 None.
fn ended_by_itself(log: &str, id: &str) -> Option<bool> {
    let (retired, settled) = (format!(" retire {id}:"), format!(" settled {id} ("));
    let last = log.lines().rev().find(|l| l.contains(&retired) || l.contains(&settled))?;
    Some(!last.contains("(killed)"))
}

fn read_log_tail(path: &std::path::Path, max: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let mut out = Vec::new();
    if let Ok(mut f) = std::fs::File::open(path) {
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(max)));
        let _ = f.take(max).read_to_end(&mut out);
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 꺼져 있는 세션을 깨워도 되는가. 사용자가 그 사이 끝낸 세션이면 이유를 돌려준다.
fn may_wake(was_stopped: bool, job_exists: bool, ended_by_itself: Option<bool>) -> Result<(), String> {
    if !job_exists {
        return Err("세션 기록이 지워졌습니다".to_string());
    }
    match (was_stopped, ended_by_itself) {
        (true, _) | (false, Some(true)) => Ok(()),
        (false, Some(false)) => Err("그 사이 직접 종료한 세션입니다".to_string()),
        (false, None) => Err("왜 종료됐는지 확인하지 못했습니다. 필요하면 직접 메시지를 보내 이어 주세요".to_string()),
    }
}

async fn resume_session(s: SessionRef, was_stopped: bool, told: bool) -> ResumeOutcome {
    if guard().state.is_paused() {
        return ResumeOutcome::Failed("다시 일시정지됐습니다".to_string());
    }
    // 멈춘 팀원의 등록은 보관 폴더로 옮겨져 있을 수 있다(다시 뜨면 앱이 되돌린다).
    let member = load_members().into_iter().find(|m| m.member_id == s.id).or_else(|| crate::retired_members::find_retired(&crate::paths::members_dir(), &s.id));
    let id = match still_registered(&s, &load_leads(), member.as_ref()) {
        Ok(id) => id,
        Err(why) => return ResumeOutcome::Skip(why),
    };
    let agents = match fetch_agents_typed_strict().await {
        Ok(a) => a,
        Err(e) => return ResumeOutcome::Failed(format!("세션 목록을 확인하지 못했습니다({e})")),
    };
    if let Some(live) = agents.iter().find(|a| a.id.as_deref() == Some(id.as_str()) && !is_ghost_agent(a)) {
        if !crate::notice_queue::can_reply_directly(live) {
            return ResumeOutcome::Wait("사용자의 답이나 승인을 기다리고 있습니다".to_string());
        }
        if told && is_working(live) {
            return ResumeOutcome::AlreadyWorking;
        }
        match crate::daemon_reply::reply_to_session(&id, RESUME_MESSAGE).await {
            Ok(()) => return ResumeOutcome::Resumed,
            Err(e) if is_working(live) => return ResumeOutcome::Failed(format!("메시지를 전달하지 못했습니다({e})")),
            Err(_) => {} // 쉬는 중이면 아래에서 멈췄다 이어한다
        }
    } else {
        let log = read_log_tail(&crate::paths::claude_home().join("daemon.log"), 1024 * 1024);
        let job_exists = crate::paths::is_safe_id(&id) && crate::paths::jobs_dir().join(&id).join("state.json").is_file();
        if let Err(why) = may_wake(was_stopped, job_exists, ended_by_itself(&log, &id)) {
            return ResumeOutcome::Skip(why);
        }
    }
    if crate::board_state::is_attach_terminal_open_for(&id) {
        return ResumeOutcome::Failed("이 세션에 연결된 터미널 창이 열려 있습니다. 창을 닫고 다시 누르세요".to_string());
    }
    let resumed = match s.internal_id.filter(|_| s.kind == SessionKind::Lead) {
        Some(internal) => crate::resume::resume_lead_command(internal, RESUME_MESSAGE.to_string()).await.map(|_| ()).ok_or_else(|| "세션을 이어하지 못했습니다. 자세한 원인은 앱 로그에 있습니다".to_string()),
        None => crate::resume::resume_member(&id, &s.session_id, &s.cwd, RESUME_MESSAGE).await,
    };
    match resumed {
        Ok(()) => ResumeOutcome::Resumed,
        Err(e) => ResumeOutcome::Failed(e),
    }
}

// ---------------------------------------------------------------------------------------------
// 다른 모듈이 묻는 것
// ---------------------------------------------------------------------------------------------

/// 지금 막고 있는 한도들. 앱이 아닌 프로세스는 저장된 상태를 읽는다(앱이 꺼져 있어도 초기화 시각이 지나면 막지 않는다).
fn active_limits() -> Option<Vec<HitLimit>> {
    if cfg!(test) {
        return None;
    }
    if IS_APP.load(Ordering::SeqCst) {
        return guard().state.pause.as_ref().map(|p| p.limits.clone());
    }
    saved_limits(&load_state(&state_file()), now_ms())
}

fn saved_limits(state: &GuardState, now_ms: i64) -> Option<Vec<HitLimit>> {
    let limits: Vec<HitLimit> = state.pause.as_ref()?.limits.iter().filter(|l| now_ms < l.resets_at * 1000).cloned().collect();
    (!limits.is_empty()).then_some(limits)
}

pub fn is_paused() -> bool {
    active_limits().is_some()
}

/// 일시정지 중이면 사용자에게 보여 줄 이유.
pub fn block_reason() -> Option<String> {
    active_limits().map(|l| format!("{} 화면 위쪽의 '지금 해제'를 누르면 바로 풀 수 있습니다.", pause_text(&l)))
}

/// 일시정지 중이면 팀장(모델)에게 돌려줄 이유.
pub fn block_reason_for_lead() -> Option<String> {
    active_limits().map(|l| format!("{} 새 팀원을 띄울 수 없습니다. 다시 시도하거나 다른 방법으로 띄우지 말고, 하던 일을 정리하고 한 일, 남은 일, 다음 단계를 적은 뒤 멈추세요.", pause_text(&l)))
}

/// 턴이 끝난 팀원을 팀장에게 "작업을 마친 것 같다"고 알릴지(정리만 하고 멈춘 팀원이면 알리지 않는다).
pub fn finish_notice(id: &str) -> FinishNotice {
    guard().state.finish_notice(id)
}

/// 사용자가 직접 종료·삭제·재시작했거나 말을 건 세션 — '모두 이어하기'가 건드리지 않게 뺀다. 짧은 id 또는 팀장의 internalId를 받는다.
pub fn forget(key: &str) {
    if guard().state.sessions.is_empty() {
        return;
    }
    change(|s| s.forget(key));
}

// ---------------------------------------------------------------------------------------------
// 문구
// ---------------------------------------------------------------------------------------------

fn describe(limits: &[HitLimit]) -> String {
    limits.iter().map(|l| format!("{} {}%", l.kind.label(), l.threshold)).collect::<Vec<_>>().join(", ")
}

fn reset_time(resets_at: i64, now_ms: i64) -> String {
    use chrono::{Local, TimeZone};
    match (Local.timestamp_opt(resets_at, 0).single(), Local.timestamp_millis_opt(now_ms).single()) {
        (Some(t), Some(now)) if t.date_naive() == now.date_naive() => t.format("%H:%M").to_string(),
        (Some(t), _) => t.format("%-m월 %-d일 %H:%M").to_string(),
        _ => "알 수 없는 시각".to_string(),
    }
}

fn pause_text(limits: &[HitLimit]) -> String {
    let latest = limits.iter().map(|l| l.resets_at).max().unwrap_or(0);
    format!("Claude {}에 도달해 일시정지했습니다. {}에 초기화됩니다.", describe(limits), reset_time(latest, now_ms()))
}

fn wrap_up_message(limits: &[HitLimit], grace_min: i64) -> String {
    format!(
        "[알림] Claude {}에 도달해 앱이 작업을 일시정지합니다. 새 일을 시작하지 말고, 하던 일을 안전한 지점에서 정리하세요. 그런 다음 한 일, 남은 일, 다음 단계를 적고 멈추세요. 새 팀원을 띄우거나 다른 세션에 일을 시키지 마세요. {grace_min}분이 지나도 작업 중이면 앱이 이 세션을 멈춥니다. 대화는 그대로 남고, 다시 시작할 때 앱이 알려 줍니다.",
        describe(limits)
    )
}

/// 같은 팀원에 대한 앞의 알림을 대기열에서 찾아 바꾸는 데 쓰는 머리말.
fn stopped_marker(s: &SessionRef) -> String {
    format!("[알림] 사용 한도로 멈춘 팀원 {}(", s.id)
}

fn resumed_after_all_message(s: &SessionRef) -> String {
    format!("{}{}, 이름표: {})에게 앱이 이어서 하라고 알렸고, 지금 다시 일하고 있습니다. 앞서 멈춰 있다는 알림을 받았더라도 따로 이어서 시키지 말고 결과를 기다리세요.", stopped_marker(s), s.cwd, s.label)
}

/// 일을 끝냈는지는 앱이 모르므로 "끝냈다"고 쓰지 않는다.
fn left_stopped_message(s: &SessionRef, was_stopped: bool, why: Option<&str>) -> String {
    let how = if was_stopped { "정리 시간이 지나 앱이 멈췄습니다" } else { "하던 일을 정리하고 멈추라는 요청을 받고 멈췄습니다" };
    let why = why.map(|w| format!("(이유: {w})")).unwrap_or_default();
    format!(
        "{}{}, 이름표: {})의 상태입니다. 일시정지됐을 때 {how}. 지금은 멈춰 있고, 앱은 이어서 하라고 알리지 않았습니다{why}. 맡은 일을 다 끝냈는지는 앱이 알 수 없습니다. 마지막 답변에서 한 일과 남은 일을 확인하고, 남은 일이 필요하면 이어서 시키세요.",
        stopped_marker(s), s.cwd, s.label
    )
}

// ---------------------------------------------------------------------------------------------
// 화면
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionProblem {
    label: String,
    reason: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PauseView {
    limits: Vec<HitLimit>,
    draining: bool,
    /// 아직 정리 중인 세션 수 / 이 기능이 멈춘 세션 수 / 스스로 정리를 마친 세션 수
    working: usize,
    stopped: usize,
    finished: usize,
    /// 가장 늦은 정리 기한(ms)
    deadline: Option<i64>,
    /// 끝내 멈추지 못한 세션
    stop_failed: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RecoveryView {
    running: bool,
    total: usize,
    waiting: usize,
    done: usize,
    /// 이어하지 못했지만 다시 시도할 수 있는 세션 수
    retryable: usize,
    problems: Vec<SessionProblem>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageStatus {
    now: i64,
    stale_ms: i64,
    settings: GuardSettings,
    five_hour: Option<crate::usage_limits::Reading>,
    seven_day: Option<crate::usage_limits::Reading>,
    warnings: Vec<HitLimit>,
    pause: Option<PauseView>,
    recovery: Option<RecoveryView>,
}

fn status_of(state: &GuardState, usage: &UsageData, settings: GuardSettings, now: i64) -> UsageStatus {
    let count = |f: &dyn Fn(&crate::usage_limits::Tracked) -> bool| state.sessions.iter().filter(|s| f(s)).count();
    let pause = state.pause.as_ref().map(|p| PauseView {
        limits: p.limits.clone(),
        draining: state.is_draining(),
        working: count(&|s| !s.settled),
        stopped: count(&|s| s.stopped),
        finished: count(&|s| s.settled && s.owed && !s.stopped && !s.stop_failed),
        deadline: state.sessions.iter().filter(|s| !s.settled).map(|s| s.deadline).max(),
        stop_failed: state.sessions.iter().filter(|s| s.stop_failed).map(|s| s.session.label.clone()).collect(),
    });
    let recovery = state.recovery.as_ref().filter(|_| pause.is_none()).map(|r| RecoveryView {
        running: r.running,
        total: state.sessions.len(),
        waiting: count(&|s| s.waits_for_resume()),
        done: count(&|s| s.resume == ResumeResult::Done),
        retryable: count(&|s| s.resume.can_retry()),
        problems: state.sessions.iter().filter_map(|s| Some(SessionProblem { label: s.session.label.clone(), reason: s.resume.problem()?.to_string() })).collect(),
    });
    UsageStatus { now, stale_ms: crate::usage_limits::STALE_MS, settings, five_hour: usage.get(LimitKind::FiveHour), seven_day: usage.get(LimitKind::SevenDay), warnings: state.notices.clone(), pause, recovery }
}

#[tauri::command]
pub fn get_usage_status_command() -> UsageStatus {
    let settings = crate::settings::load_usage_settings();
    let g = guard();
    status_of(&g.state, &g.usage, settings, now_ms())
}

#[derive(Debug, Serialize)]
pub struct SaveUsageSettingsResult {
    ok: bool,
    errors: Vec<FieldError>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// 규칙에 어긋나면 저장하지 않고 어느 칸이 왜 틀렸는지 돌려준다. 값을 임의로 고치지 않는다.
#[tauri::command]
pub fn save_usage_settings_command(settings: Value) -> SaveUsageSettingsResult {
    let fail = |errors, error| SaveUsageSettingsResult { ok: false, errors, error };
    let parsed: GuardSettings = match serde_json::from_value(settings) {
        Ok(s) => s,
        Err(_) => return fail(Vec::new(), Some("기준과 정리 시간은 정수로 입력하세요.".to_string())),
    };
    let errors = parsed.validate();
    if !errors.is_empty() {
        return fail(errors, None);
    }
    match crate::settings::save_usage_settings(&parsed) {
        Ok(()) => SaveUsageSettingsResult { ok: true, errors, error: None },
        Err(e) => fail(errors, Some(format!("설정을 저장하지 못했습니다: {e}"))),
    }
}

#[tauri::command]
pub fn release_usage_pause_command() {
    change(|s| s.release_now(now_ms()));
}

#[tauri::command]
pub fn resume_usage_sessions_command() {
    change(|s| s.resume_all(now_ms()));
}

#[tauri::command]
pub fn dismiss_usage_recovery_command() {
    change(GuardState::dismiss_recovery);
}

#[tauri::command]
pub fn dismiss_usage_warning_command(kind: LimitKind) {
    change(|s| s.dismiss_notice(kind));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn agent(id: &str, status: &str, waiting: Option<&str>) -> AgentEntry {
        AgentEntry { id: Some(id.to_string()), pid: Some(1), cwd: "C:\\work\\결제".to_string(), kind: "background".to_string(), started_at: None, session_id: format!("{id}-s"), name: None, status: Some(status.to_string()), state: None, waiting_for: waiting.map(str::to_string) }
    }

    fn lead(internal: &str, id: &str, label: Option<&str>) -> LeadRecord {
        serde_json::from_value(serde_json::json!({ "id": id, "sessionId": format!("{id}-s"), "targetDir": "C:/work", "launchedAt": 1, "approvedMembers": [], "internalId": internal, "label": label })).unwrap()
    }

    fn member(id: &str, lead_id: &str) -> MemberRecord {
        serde_json::from_value(serde_json::json!({ "memberId": id, "leadId": lead_id, "createdAt": 1, "label": "검토" })).unwrap()
    }

    fn session(id: &str) -> SessionRef {
        SessionRef { id: id.to_string(), session_id: format!("{id}-s"), kind: SessionKind::Member, internal_id: None, cwd: "C:/w".to_string(), label: id.to_string(), lead_internal_id: None }
    }

    #[test]
    fn only_registered_sessions_are_seen_and_waiting_ones_are_not_working() {
        let mut terminal = agent("t1", "busy", None);
        terminal.kind = "interactive".to_string();
        let agents = [agent("a1", "busy", None), agent("b1", "busy", None), agent("x1", "busy", None), agent("a2", "idle", None), agent("a3", "busy", Some("input needed")), terminal];
        let leads = [lead("i1", "a1", None), lead("i2", "a2", Some("주문")), lead("i3", "a3", None), lead("i4", "t1", None)];
        let seen = registered_in(&agents, &leads, &[member("b1", "a1")]);
        let brief: Vec<_> = seen.iter().map(|v| (v.session.id.as_str(), v.session.label.as_str(), v.working)).collect();
        assert_eq!(brief, [("a1", "결제", true), ("b1", "검토", true), ("a2", "주문", false), ("a3", "결제", false)], "등록되지 않은 x1과 사람이 쓰는 터미널은 없다");
    }

    fn ports(paused: fn() -> bool, sessions: Result<Vec<SessionView>, String>, stop_ok: bool) -> (StopPorts, Arc<Mutex<Vec<String>>>) {
        let stops = Arc::new(Mutex::new(Vec::new()));
        let log = stops.clone();
        let ports = StopPorts {
            paused,
            sessions: Box::new(move || {
                let s = sessions.clone();
                Box::pin(async move { s })
            }),
            stop: Box::new(move |id| {
                log.lock().unwrap().push(id);
                Box::pin(async move { stop_ok })
            }),
        };
        (ports, stops)
    }

    #[tokio::test]
    async fn the_state_is_checked_again_right_before_stopping() {
        let view = |id: &str, working| SessionView { session: session(id), working };
        type Case = (fn() -> bool, Result<Vec<SessionView>, String>, bool, StopOutcome, usize);
        let cases: Vec<Case> = vec![
            (|| true, Ok(vec![view("guard-a", true)]), true, StopOutcome::Stopped, 1),
            (|| true, Ok(vec![view("guard-a", true)]), false, StopOutcome::Failed, 1),
            (|| true, Ok(vec![view("guard-a", false)]), true, StopOutcome::NotNeeded, 0),
            (|| true, Ok(vec![view("guard-b", true)]), true, StopOutcome::NotNeeded, 0), // 등록이 풀렸다
            (|| true, Err("조회 실패".to_string()), true, StopOutcome::Unknown, 0),
            (|| false, Ok(vec![view("guard-a", true)]), true, StopOutcome::NotNeeded, 0), // 그 사이 풀렸다
        ];
        for (i, (paused, sessions, ok, expected, stops)) in cases.into_iter().enumerate() {
            let (p, log) = ports(paused, sessions, ok);
            assert_eq!(stop_if_still_working(p, session("guard-a")).await, expected, "{i}");
            assert_eq!(log.lock().unwrap().len(), stops, "{i}");
        }
    }

    #[test]
    fn a_session_the_user_ended_or_deleted_is_not_woken() {
        let log = "[t] [bg] bg claimed a1\n[t] [bg] bg retire a1: settled, idle 60m\n[t] [bg] bg settled b1 (killed)\n[t] [bg] bg settled c1 (done)\n";
        assert_eq!([ended_by_itself(log, "a1"), ended_by_itself(log, "b1"), ended_by_itself(log, "c1"), ended_by_itself(log, "d1")], [Some(true), Some(false), Some(true), None]);
        assert!(may_wake(true, true, Some(false)).is_ok(), "우리가 멈춘 세션");
        assert!(may_wake(false, true, Some(true)).is_ok(), "쉬다가 정리된 세션");
        assert!(may_wake(false, true, Some(false)).is_err());
        assert!(may_wake(false, true, None).is_err(), "근거가 없으면 깨우지 않는다");
        assert!(may_wake(true, false, None).is_err());

        let mut l = SessionRef { kind: SessionKind::Lead, internal_id: Some("i1".to_string()), ..session("a1") };
        assert_eq!(still_registered(&l, &[lead("i1", "a1", None)], None), Ok("a1".to_string()));
        assert!(still_registered(&l, &[], None).is_err());
        assert!(still_registered(&l, &[lead("i1", "new", None)], None).is_err(), "재시작한 팀장");
        l.session_id = "new-s".to_string();
        assert_eq!(still_registered(&l, &[lead("i1", "new", None)], None), Ok("new".to_string()), "같은 대화가 id만 바뀌었다");
        let m = session("b1");
        assert!(still_registered(&m, &[lead("i1", "a1", None)], Some(&member("b1", "a1"))).is_ok());
        assert!(still_registered(&m, &[lead("i1", "a1", None)], None).is_err());
        assert!(still_registered(&m, &[], Some(&member("b1", "a1"))).is_err());
    }

    #[test]
    fn a_broken_or_missing_state_file_starts_clean_and_a_pause_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("ctm-guard-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("usage-guard.json");
        assert_eq!(load_state(&file), GuardState::default());
        let now = now_ms();
        let limit = HitLimit { kind: LimitKind::FiveHour, threshold: 90, used: 91.0, resets_at: now / 1000 + 600 };
        let mut g = Guard::default();
        g.state.pause = Some(crate::usage_limits::Pause { started_at: now, limits: vec![limit.clone()], drain_until: None });
        save_state(&file, &mut g);
        let loaded = load_state(&file);
        assert_eq!(loaded, g.state);
        assert_eq!(saved_limits(&loaded, now), Some(vec![limit]), "다른 프로세스도 막힌 것을 안다");
        assert_eq!(saved_limits(&loaded, now + 601_000), None, "앱이 꺼져 있어도 초기화되면 막지 않는다");
        std::fs::write(&file, "{깨짐").unwrap();
        assert_eq!(load_state(&file), GuardState::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_correction_replaces_the_earlier_news_about_the_same_member() {
        let s = session("abc");
        let marker = stopped_marker(&s);
        assert!(left_stopped_message(&s, true, Some("답을 기다림")).starts_with(&marker) && resumed_after_all_message(&s).starts_with(&marker));
        assert!(!left_stopped_message(&session("abcd"), true, None).starts_with(&marker), "다른 팀원의 알림은 지우지 않는다");
    }

    #[test]
    fn the_screen_is_told_how_many_sessions_can_be_tried_again() {
        let tracked = |id: &str, resume: &str| format!(r#"{{"session":{{"id":"{id}","sessionId":"{id}-s","kind":"member","cwd":"C:/w","label":"{id}"}},"settled":true,"owed":true,"resume":{{"state":"{resume}","reason":"이유"}}}}"#);
        let retryable = |resumes: &[&str]| {
            let sessions: Vec<String> = resumes.iter().enumerate().map(|(i, r)| tracked(&i.to_string(), r)).collect();
            let state: GuardState = serde_json::from_str(&format!(r#"{{"recovery":{{"running":false,"nextAt":0}},"sessions":[{}]}}"#, sessions.join(","))).unwrap();
            let v = serde_json::to_value(status_of(&state, &UsageData::default(), GuardSettings::default(), 0)).unwrap();
            assert_eq!(v["recovery"]["problems"].as_array().unwrap().len(), resumes.len());
            v["recovery"]["retryable"].as_u64().unwrap()
        };
        assert_eq!((retryable(&["skipped"]), retryable(&["skipped", "waiting", "failed"])), (0, 2));
    }

    #[test]
    fn messages_say_what_to_do() {
        let now = now_ms();
        let l = [HitLimit { kind: LimitKind::FiveHour, threshold: 90, used: 91.0, resets_at: now / 1000 }, HitLimit { kind: LimitKind::SevenDay, threshold: 95, used: 96.0, resets_at: now / 1000 + 3 * 86_400 }];
        let m = wrap_up_message(&l, 7);
        for part in ["[알림]", "5시간 한도 90%, 주간 한도 95%", "안전한 지점", "한 일, 남은 일, 다음 단계", "새 팀원을 띄우", "7분"] {
            assert!(m.contains(part), "{part}: {m}");
        }
        assert!(pause_text(&l).contains("월 "), "오늘이 아니면 날짜까지 적는다: {}", pause_text(&l));
        assert!(!pause_text(&l[..1]).contains("월 "));
    }
}
