use crate::agents_json::{fetch_agents_typed, AgentEntry};
use crate::board_state::{prune_missing_keys, state, track_first_miss, FirstMissResult};
use crate::claude_readiness::check_directory_claude_ready;
use crate::logging::log_critical;
use crate::member_requests::{load_pending_requests, MemberRequest};
use crate::paths::{daily_journal_dir, session_edits_dir};
use crate::session_registry::{load_leads, load_members, register_member, register_member_in, with_leads_lock, LeadRecord, MemberRecord};
use crate::stall_watchdog::{list_stall_alerts_for_ui, StallAlertForUi};
use crate::timing::{now_ms, LEAD_OFFLINE_GRACE_MS, MEMBER_CLEANUP_GRACE_MS, MEMBER_MISS_GRACE_MS};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

// main.ts의 resolveJournalDataDir과 동일 — daily-journal은 별도 설치 플러그인이라 없을 수도 있고,
// 있어도 사용자가 user-config.json의 journal.output_dir로 저장 위치를 바꿔뒀을 수 있다. 그 설정을
// 못 읽으면(미설치 등) fail-open으로 기본 경로를 쓴다.
fn resolve_journal_data_dir() -> PathBuf {
    let config_path = daily_journal_dir().join("user-config.json");
    if let Ok(raw) = fs::read_to_string(&config_path) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(dir) = v.get("journal").and_then(|j| j.get("output_dir")).and_then(|d| d.as_str()) {
                if !dir.trim().is_empty() {
                    return PathBuf::from(dir);
                }
            }
        }
    }
    daily_journal_dir().join("data")
}

fn is_date_dir_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && name[0..4].bytes().all(|b| b.is_ascii_digit())
        && name[5..7].bytes().all(|b| b.is_ascii_digit())
        && name[8..10].bytes().all(|b| b.is_ascii_digit())
}

// pub(crate)로 열어 stall_watchdog.rs의 getTranscript 포팅(daily-journal 기반, 원본 세션 파일
// 병합은 이번 포팅 범위 밖)이 이 파싱 로직을 그대로 재사용하게 한다.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct JournalEntry {
    #[serde(rename = "sessionId", default)]
    pub(crate) session_id: String,
    #[serde(default)]
    pub(crate) time: String,
    #[serde(default)]
    pub(crate) prompt: String,
    #[serde(default)]
    pub(crate) answer: String,
}

// readJournalEntries(main.ts)와 동일 — 팀장을 하루 넘겨 이어가는 경우가 있어서 daily-journal에
// 쌓인 모든 날짜(오래된 순)를 훑어서 합친다.
pub(crate) fn read_journal_entries(project_name: &str) -> Vec<JournalEntry> {
    let journal_dir = resolve_journal_data_dir();
    let mut dates: Vec<String> = match fs::read_dir(&journal_dir) {
        Ok(entries) => entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| is_date_dir_name(name))
            .collect(),
        Err(_) => return Vec::new(),
    };
    dates.sort();

    let mut out = Vec::new();
    for date in dates {
        let file = journal_dir.join(&date).join("history").join(format!("{project_name}.jsonl"));
        let content = match fs::read_to_string(&file) {
            Ok(c) => c,
            Err(_) => continue,
        };
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<JournalEntry>(line) {
                out.push(entry);
            }
            // 손상된 줄은 원본(main.ts)과 동일하게 건너뛴다.
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct Preview {
    pub time: String,
    pub prompt: String,
    pub answer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

// getLatestPreview(main.ts)와 동일 — sessionId로 걸러야 같은 디렉토리의 예전 세션 기록이 새
// 세션 카드로 새어나오지 않는다.
fn get_latest_preview(project_name: &str, session_id: &str, cwd: &str) -> Option<Preview> {
    let last = crate::transcript::recent_turns(project_name, session_id, cwd).into_iter().next_back()?;
    Some(Preview { time: last.time, prompt: last.prompt, answer: last.answer, summary: None })
}

// resolveProjectName(main.ts)와 동일 — daily-journal이 세션당 캐시해둔 프로젝트명을 재사용하고,
// 캐시가 없으면(그 세션에서 Edit/Write가 한 번도 없었으면) cwd의 basename으로 근사한다.
// pub(crate): stall_watchdog.rs가 팀장의 projectName을 알아내는 데도 그대로 재사용한다.
pub(crate) fn resolve_project_name(session_id: &str, cwd: &str) -> String {
    let cache_file = session_edits_dir().join(format!("{session_id}.project.json"));
    if let Ok(raw) = fs::read_to_string(&cache_file) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(name) = v.get("projectName").and_then(|n| n.as_str()) {
                if !name.is_empty() {
                    return name.to_string();
                }
            }
        }
    }
    PathBuf::from(cwd)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

// main.ts의 SessionRow 중 이번 청크(라이브 rows)가 채우는 필드만 가져온다 — offline은 이번
// 범위에서 항상 false(오프라인 히스토리/그레이스 판정은 다음 청크), resumeRetrying 등 정체
// 감시·재시도 관련 필드는 아예 없다.
#[derive(Debug, Clone, Serialize)]
pub struct SessionRow {
    #[serde(flatten)]
    pub agent: AgentEntry,
    #[serde(rename = "projectName")]
    pub project_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
    #[serde(rename = "isLead")]
    pub is_lead: bool,
    #[serde(rename = "leadId", skip_serializing_if = "Option::is_none")]
    pub lead_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub offline: bool,
    #[serde(rename = "internalId", skip_serializing_if = "Option::is_none")]
    pub internal_id: Option<String>,
    #[serde(rename = "autoStallNudge", skip_serializing_if = "Option::is_none")]
    pub auto_stall_nudge: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret: Option<bool>,
    // 팀장 카드일 때만: LeadRecord.startup_warning 그대로 반영 — 히스토리 카드에 경고로 표시.
    #[serde(rename = "startupWarning", skip_serializing_if = "Option::is_none")]
    pub startup_warning: Option<String>,
    // 팀장 히스토리 행일 때만: 세션 원본 파일의 마지막 수정 시각(ms). daily-journal 기록이 없는 세션(시크릿
    // 모드 등)도 "가장 최근에 대화한 순" 정렬에 쓸 수 있게 한다.
    #[serde(rename = "lastActiveAt", skip_serializing_if = "Option::is_none")]
    pub last_active_at: Option<i64>,
    // 살아있는 팀장 카드일 때만: 팀장이 띄운 서브에이전트가 지금 돌고 있으면 개수와 이름(읽기 전용 표시용).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subagents: Option<crate::subagents::SubagentInfo>,
    // 살아있는 팀장 카드일 때만: 팀장은 쉬는 중인데 백그라운드 명령(개발 서버 등)만 남아 데몬이 busy로 보고하는 경우.
    #[serde(rename = "backgroundOnly", skip_serializing_if = "Option::is_none")]
    pub background_only: Option<crate::subagents::BackgroundOnly>,
    // 살아있는 팀장 카드일 때만: 데몬이 센 백그라운드 셸 명령(local_bash) 개수 — 화면이 "백그라운드 작업" 칸을 채울지 정하는 기준.
    #[serde(rename = "backgroundTasks", skip_serializing_if = "Option::is_none")]
    pub background_tasks: Option<u32>,
    // 이 세션의 모델(데몬이 저장한 --model, 예: "opus"). 없으면 claude 기본값.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    // 팀장 행일 때만: 볼 수 있는 이전 대화 개수(0이면 화면이 이전 대화 버튼을 숨긴다).
    #[serde(rename = "previousSessionCount")]
    pub previous_session_count: usize,
}

/// 세션 이름이 이름표에서 온 것이면 카드의 주제 자리에 같은 말이 두 번 나온다 — 대신 대화 주제를 넣는다.
fn with_topic_as_name(agent: AgentEntry, lead: Option<&LeadRecord>, jobs_dir: &std::path::Path, topic_of: &dyn Fn(&str, &str) -> Option<String>) -> AgentEntry {
    let (Some(lead), Some(name)) = (lead, agent.name.as_deref()) else { return agent };
    let from_label = lead.label.as_deref().and_then(crate::session_name::name_for_label).as_deref() == Some(name);
    // 띄운 뒤 이름표를 바꿨으면 띄울 때 준 이름과 비교해야 한다.
    let given_at_launch = || agent.id.as_deref().and_then(|id| crate::session_model::respawn_flag_in(jobs_dir, id, "--name")).as_deref() == Some(name);
    if !from_label && !given_at_launch() {
        return agent;
    }
    let topic = topic_of(&agent.cwd, &agent.session_id);
    AgentEntry { name: topic, ..agent }
}

fn build_row(agent: AgentEntry, lead: Option<&LeadRecord>, member: Option<&MemberRecord>) -> SessionRow {
    let is_lead = lead.is_some();
    // 대화 기록(daily-journal)은 세션이 실제로 있는 폴더 이름으로 저장되므로 조회에는 cwd를 쓴다.
    let journal_name = resolve_project_name(&agent.session_id, &agent.cwd);
    let preview = get_latest_preview(&journal_name, &agent.session_id, &agent.cwd);
    // 화면에 보이는 이름은 팀장이 워크트리에 들어가 있어도 오프라인일 때와 같게 한다.
    let project_name = lead.map_or(journal_name, |l| resolve_project_name(&agent.session_id, &l.target_dir));
    let agent = with_topic_as_name(agent, lead, &crate::paths::jobs_dir(), &crate::transcript::session_topic);
    SessionRow {
        lead_id: member.map(|m| m.lead_id.clone()),
        role: member.and_then(|m| m.role.clone()),
        label: if is_lead {
            lead.and_then(|l| l.label.clone())
        } else {
            member.and_then(|m| m.label.clone())
        },
        offline: false,
        internal_id: lead.and_then(|l| l.internal_id.clone()),
        auto_stall_nudge: lead.and_then(|l| l.auto_stall_nudge),
        secret: if is_lead {
            lead.and_then(|l| l.secret)
        } else {
            member.and_then(|m| m.secret)
        },
        startup_warning: if is_lead { lead.and_then(|l| l.startup_warning.clone()) } else { None },
        subagents: if is_lead { agent.id.as_deref().and_then(|id| crate::subagents::live_subagents(id, &agent.cwd, &agent.session_id)) } else { None },
        background_tasks: if is_lead { agent.id.as_deref().and_then(|id| crate::subagents::live_local_bash_count(id, &agent.cwd, &agent.session_id)) } else { None },
        model: agent.id.as_deref().and_then(crate::session_model::read_model),
        background_only: if is_lead && agent.status.as_deref() == Some("busy") { agent.id.as_deref().and_then(crate::subagents::live_background_only) } else { None },
        last_active_at: None,
        previous_session_count: lead.map_or(0, crate::previous_sessions::previous_session_count),
        project_name,
        preview,
        is_lead,
        agent,
    }
}

fn compute_live_rows(agents: &[AgentEntry], lead_by_id: &HashMap<String, &LeadRecord>, member_by_id: &HashMap<String, &MemberRecord>) -> Vec<SessionRow> {
    agents
        .iter()
        .filter_map(|agent| {
            let id = agent.id.clone()?;
            let lead = lead_by_id.get(&id).copied();
            let member = if lead.is_some() { None } else { member_by_id.get(&id).copied() };
            if lead.is_none() && member.is_none() {
                return None;
            }
            Some(build_row(agent.clone(), lead, member))
        })
        .collect()
}

// encodeProjectDirName(main.ts)와 동일 — 영문/숫자가 아닌 문자를 전부 '-'로 바꿔 cwd를 디렉토리
// 이름으로 쓸 수 있게 한다(claude CLI 자신이 ~/.claude/projects 밑에 쓰는 것과 같은 인코딩).
// pub(crate): transcript.rs의 readRawSessionTranscript 포팅이 원본 세션 파일 경로를 찾는 데 그대로
// 재사용한다.
pub(crate) fn encode_project_dir_name(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

// hasLiveMember(lib/leadPresence.js)와 동일 — 팀장 자신은 안 떠있어도 그 팀장이 등록한 팀원 중
// 하나라도 살아있으면 "이 팀장의 일이 아직 끝나지 않았다"고 본다. pub(crate): lead_admin.rs의
// deleteLeadHistory 포팅이 "살아있는 팀장(또는 그 소속 팀원)"을 판정하는 데 그대로 재사용한다.
pub(crate) fn has_live_member(lead_id: &str, members: &[MemberRecord], agent_ids: &HashSet<String>) -> bool {
    members.iter().any(|m| m.lead_id == lead_id && agent_ids.contains(&m.member_id))
}

// buildLeadRecordRow(main.ts)의 포팅 — buildOfflineRows/buildGraceRows(캐시 없는 경우)가 공유하는
// 팀장 카드 생성 로직. agents --json에는 이제 안 잡히는 팀장이라 AgentEntry를 leads.json 값으로
// 직접 구성한다(pid/status/state/waitingFor은 알 길이 없어 전부 없음).
fn build_lead_record_row(lead: &LeadRecord, offline: bool) -> SessionRow {
    let project_name = resolve_project_name(&lead.session_id, &lead.target_dir);
    let name = lead.ai_title.clone().or_else(|| crate::transcript::session_topic(&lead.target_dir, &lead.session_id));
    let preview = get_latest_preview(&project_name, &lead.session_id, &lead.target_dir);
    SessionRow {
        agent: AgentEntry {
            id: Some(lead.id.clone()),
            pid: None,
            cwd: lead.target_dir.clone(),
            kind: "background".to_string(),
            started_at: Some(lead.launched_at),
            session_id: lead.session_id.clone(),
            name,
            status: None,
            state: None,
            waiting_for: None,
        },
        project_name,
        preview,
        is_lead: true,
        lead_id: None,
        role: None,
        label: lead.label.clone(),
        offline,
        internal_id: lead.internal_id.clone(),
        auto_stall_nudge: lead.auto_stall_nudge,
        secret: lead.secret,
        startup_warning: lead.startup_warning.clone(),
        last_active_at: if offline { crate::transcript::session_last_modified_ms(&lead.target_dir, &lead.session_id) } else { None },
        subagents: None,
        background_only: None,
        background_tasks: None,
        model: None,
        previous_session_count: crate::previous_sessions::previous_session_count(lead),
    }
}

// computeOfflineLeads(main.ts)의 포팅 — agents 스냅샷에서 사라진(팀원도 안 살아있는) 팀장을
// leadFirstMissAt 기준으로 유예시킨다. 유예가 끝나야만(expired) "오프라인 확정" 목록에 들어간다.
fn compute_offline_leads(leads: &[LeadRecord], agent_ids: &HashSet<String>, now: i64, grace_ms: i64, members: &[MemberRecord]) -> Vec<LeadRecord> {
    let mut offline = Vec::new();
    {
        let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
        for lead in leads {
            let is_present = agent_ids.contains(&lead.id) || has_live_member(&lead.id, members, agent_ids);
            let result = track_first_miss(&mut guard.lead_first_miss_at, is_present, &lead.id, now, grace_ms);
            if result == FirstMissResult::Expired {
                offline.push(lead.clone());
            }
        }
        let current_ids: HashSet<String> = leads.iter().map(|l| l.id.clone()).collect();
        prune_missing_keys(&mut guard.lead_first_miss_at, &current_ids);
    }
    offline
}

// buildGraceRows(main.ts)의 포팅 — 이번엔 agents 스냅샷에 안 잡혔지만(그레이스 구간, 아직
// 오프라인 확정도 아닌) 팀장들을 lastKnownLiveLeadRow 캐시로(없으면 팀원이라도 살아있는지 확인해
// leads.json 데이터로 새로) 카드를 만들어 "그대로 있는 것처럼" 보여준다.
fn build_grace_rows(leads: &[LeadRecord], agent_ids: &HashSet<String>, offline_leads: &[LeadRecord], members: &[MemberRecord]) -> Vec<SessionRow> {
    let offline_ids: HashSet<String> = offline_leads.iter().map(|l| l.id.clone()).collect();
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let mut rows = Vec::new();
    for lead in leads {
        if agent_ids.contains(&lead.id) || offline_ids.contains(&lead.id) {
            continue;
        }
        if let Some(cached) = guard.last_known_live_lead_row.get(&lead.id) {
            rows.push(cached.clone());
            continue;
        }
        if !has_live_member(&lead.id, members, agent_ids) {
            continue;
        }
        rows.push(build_lead_record_row(lead, false));
    }
    rows
}

// buildOfflineRows(main.ts)의 포팅 — 오프라인 확정된 팀장을 offline:true 카드로 만든다(히스토리
// 탭용). aiTitle 캐싱 백필(leadsDirty→saveLeads)은 이번 포팅 범위 밖이라 하지 않는다.
fn build_offline_rows(offline_leads: &[LeadRecord]) -> Vec<SessionRow> {
    offline_leads.iter().map(|l| build_lead_record_row(l, true)).collect()
}

// reconcileLeadIds(main.ts) 포팅 — B-3(TAURI_NOTICE_QUEUE_DESIGN.md §1). 팀장이 이 앱 밖에서
// (팀장 자신의 자율 재시작, 다른 오케스트레이터 등) 재시작되면 짧은 id가 이 앱 모르게 바뀐다.
// leads.json엔 옛 id가 그대로 남아서, 실제로는 살아있는데도 "세션 정리" 탭엔 미등록으로, 작업
// 탭엔 오프라인으로 잘못 보인다(실사고 확인: g1cl-mgt의 팀장). sessionId는 이 앱이 관여하지
// 않아도 절대 안 바뀌므로, 짧은 id로 못 찾은 살아있는 세션을 sessionId로 다시 찾아서 leads의
// id를 바로잡는다. 반환값은 "oldId -> newId" 목록 — 호출부가 이걸로 MemberRecord.leadId도 같이
// 옮겨써야 한다(안 하면 팀장 id는 바로잡히는데 그 소속 팀원들은 계속 "소속 팀장 없음"으로 잘못
// 보인다). leads.json 쓰기가 필요하므로 호출부는 반드시 with_leads_lock 안에서 이 함수를 불러야
// 한다(E-1/E-2 lost-update 방지 규칙).
pub fn reconcile_lead_ids(agents: &[AgentEntry], leads: &mut [LeadRecord]) -> Vec<(String, String)> {
    let mut renames = Vec::new();
    let mut lead_id_set: HashSet<String> = leads.iter().map(|l| l.id.clone()).collect();
    for agent in agents {
        let Some(agent_id) = agent.id.as_ref() else { continue };
        if agent.session_id.is_empty() || lead_id_set.contains(agent_id) {
            continue;
        }
        if let Some(rec) = leads.iter_mut().find(|l| l.session_id == agent.session_id) {
            if &rec.id != agent_id {
                eprintln!(
                    "[reconcile_lead_ids] 팀장 {:?}의 짧은 id가 이 앱 밖에서 바뀐 것을 발견해 {} -> {}로 갱신합니다.",
                    rec.internal_id, rec.id, agent_id
                );
                renames.push((rec.id.clone(), agent_id.clone()));
                rec.id = agent_id.clone();
                lead_id_set.insert(agent_id.clone());
            }
        }
    }
    renames
}

/// 시작할 때 sessionId를 못 찾아 짧은 id가 대신 들어간 팀장을 찾아 진짜 값으로 채운다. 반환값은 (짧은 id, sessionId) — 호출부가 MCP 토큰도 옮긴다.
/// 짧은 id가 맞는 세션이라 위 reconcile_lead_ids는 이 상태를 정상으로 보고 지나친다.
fn fill_missing_session_ids(agents: &[AgentEntry], leads: &mut [LeadRecord]) -> Vec<(String, String)> {
    let mut filled = Vec::new();
    for lead in leads.iter_mut().filter(|l| l.lacks_session_id()) {
        if let Some(sid) = crate::resume::session_id_in(agents, &lead.id) {
            lead.session_id = sid.clone();
            filled.push((lead.id.clone(), sid));
        }
    }
    filled
}

/// 이미 끝낸 유령 항목을 목록에서 뺀다. 그 뒤에 프로세스가 생겼으면(이어하기) 다시 보통 세션으로 본다.
/// `fetched_at`은 이 목록을 조회하기 시작한 시각 — 끝내기 전에 조회한 옛 목록으로 표시를 지우지 않는다.
fn drop_ended_ghosts(mut agents: Vec<AgentEntry>, ended: &mut HashMap<String, i64>, fetched_at: i64) -> Vec<AgentEntry> {
    agents.retain(|a| {
        let Some((id, ended_at)) = a.id.as_ref().and_then(|id| ended.get(id).map(|t| (id.clone(), *t))) else { return true };
        if crate::resume::is_ghost_agent(a) {
            return false;
        }
        if fetched_at > ended_at {
            ended.remove(&id);
        }
        true
    });
    agents
}

// reconcileMemberIds(main.ts) 포팅 — B-4. 팀원도 B-3과 같은 문제를 겪는데 훨씬 심각하다 — 팀장은
// 낡은 id로 잘못 표시만 되지만, 팀원은 cleanup_stale_members가 결국 "죽은 것"으로 보고 등록
// 파일을 영구히 지워버린다(실사고 확인: g1cl-mgt의 팀원). 짧은 id로 못 찾은 살아있는 세션을
// sessionId로 재매칭해 등록 파일을 새 id로 "옮긴다"(지우고 새로 쓰기 — 등록 파일이 팀원별로
// memberId.json 하나뿐이라 옮긴다는 게 곧 이런 뜻이다). 살아있는데 sessionId가 아직 없는
// 레코드(sessionId 필드 추가 이전 옛 등록, 또는 방금 등록됨)는 이 기회에 채워 넣는다 — 나중에
// 드리프트가 나도 되찾을 수 있게. memberFirstMissAt/lastMemberStatus도 옛 키에서 새 키로 함께
// 옮긴다 — 안 하면 이번 폴링 사이클에서 "새 id의 busy→idle 전이"를 한 번 놓칠 수 있다(다음
// 폴링부턴 새 키로 자연 회복되지만, 굳이 한 번이라도 완료 알림을 놓칠 이유가 없다).
pub fn reconcile_member_ids(agents: &[AgentEntry], members: Vec<MemberRecord>) -> Vec<MemberRecord> {
    reconcile_member_ids_in(&crate::paths::members_dir(), agents, members)
}

pub(crate) fn reconcile_member_ids_in(dir: &std::path::Path, agents: &[AgentEntry], members: Vec<MemberRecord>) -> Vec<MemberRecord> {
    let agent_by_id: HashMap<&str, &AgentEntry> = agents.iter().filter_map(|a| a.id.as_deref().map(|id| (id, a))).collect();
    let agent_by_session_id: HashMap<&str, &AgentEntry> = agents
        .iter()
        .filter(|a| !a.session_id.is_empty())
        .map(|a| (a.session_id.as_str(), a))
        .collect();

    members
        .into_iter()
        .map(|m| {
            if let Some(live_agent) = agent_by_id.get(m.member_id.as_str()).copied() {
                if m.session_id.is_some() || live_agent.session_id.is_empty() {
                    return m;
                }
                let updated = MemberRecord { session_id: Some(live_agent.session_id.clone()), ..m };
                let _ = register_member_in(dir, &updated); // 실패하면 다음 갱신 때 다시 채운다
                return updated;
            }
            let Some(session_id) = m.session_id.as_deref() else { return m };
            let Some(matched) = agent_by_session_id.get(session_id).copied() else { return m };
            let Some(matched_id) = matched.id.as_deref() else { return m };
            if matched_id == m.member_id {
                return m;
            }
            eprintln!(
                "[reconcile_member_ids] 팀원 {}(팀장 {})의 짧은 id가 이 앱 밖에서 바뀐 것을 발견해 {}로 등록 파일을 옮깁니다.",
                m.member_id, m.lead_id, matched_id
            );
            let renamed = MemberRecord { member_id: matched_id.to_string(), ..m.clone() };
            // 새 파일이 저장된 뒤에만 옛 파일을 지운다 — 실패하면 옛 등록이 남아 다음 갱신 때 다시 옮긴다.
            if register_member_in(dir, &renamed).is_err() {
                return m;
            }
            let _ = fs::remove_file(dir.join(format!("{}.json", m.member_id)));
            {
                let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(v) = guard.member_first_miss_at.remove(&m.member_id) {
                    guard.member_first_miss_at.insert(matched_id.to_string(), v);
                }
                if let Some(v) = guard.last_member_status.remove(&m.member_id) {
                    guard.last_member_status.insert(matched_id.to_string(), v);
                }
            }
            renamed
        })
        .collect()
}

// cleanupStaleMembers(main.ts) 포팅 — B-5. 팀원은 팀장과 달리 일회성 하위 작업 단위라 종료되면
// 정리한다 — 단, 방금(MEMBER_CLEANUP_GRACE_MS 이내) 등록된 팀원은 TOCTOU로 봐주고, 처음 못 잡힌
// 시각으로부터 MEMBER_MISS_GRACE_MS가 지나기 전이면(=stop→resume 재기동 구간일 수 있음) 아직 안
// 지운다. 팀장과 달리 만료되면 등록 파일 자체를 지우므로, firstMiss 기록도 즉시 같이 지운다.
// 실사용 리포트로 "팀원 프로세스는 안 죽었는데 등록 파일만 사라졌다"는 사고가 재현됐는데 원인을
// 확정 못 했다 — 다음에 재현되면 최소한 "얼마나 오래 못 잡혔었는지"와 "그 시점에 이 앱이 실제로
// 살아있다고 본 세션이 몇 개였는지"(시스템 부하 정황)는 바로 알 수 있게 지우기 직전에 로그를
// 남긴다(막는 방어가 아니라 다음 사고를 진단 가능하게 하는, 사후 추적용 로깅이라는 점이 특이).
fn restore_and_log(agents: &[AgentEntry], leads: &[LeadRecord], members: Vec<MemberRecord>) -> Vec<MemberRecord> {
    let before = members.len();
    let restored = crate::retired_members::restore_retired_members(&crate::paths::members_dir(), agents, leads, members);
    for m in &restored[before..] {
        log_critical(&format!("[restore_retired_members] 보관돼 있던 팀원 {}(팀장 {})가 다시 살아나 등록을 복원했습니다.", m.member_id, m.lead_id));
    }
    restored
}

pub fn cleanup_stale_members(members: &[MemberRecord], agent_id_set: &HashSet<String>, now: i64) {
    cleanup_stale_members_in(&crate::paths::members_dir(), members, agent_id_set, now);
}

pub(crate) fn cleanup_stale_members_in(dir: &std::path::Path, members: &[MemberRecord], agent_id_set: &HashSet<String>, now: i64) {
    let current_member_ids: HashSet<String> = members.iter().map(|m| m.member_id.clone()).collect();
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    for m in members {
        if now - m.created_at < MEMBER_CLEANUP_GRACE_MS {
            continue;
        }
        let first_miss_at = guard.member_first_miss_at.get(&m.member_id).copied();
        let is_present = agent_id_set.contains(&m.member_id);
        let result = track_first_miss(&mut guard.member_first_miss_at, is_present, &m.member_id, now, MEMBER_MISS_GRACE_MS);
        if result != FirstMissResult::Expired {
            continue;
        }
        guard.member_first_miss_at.remove(&m.member_id);
        // 영구 삭제 대신 보관 폴더로 옮긴다 — 데몬이 유휴 60분 팀원을 종료 처리해 목록에서 사라져도, 팀장이 나중에
        // SendMessage로 다시 깨우면 같은 id로 살아나기 때문이다(retired_members.rs 참고). 진단 로그는 eprintln이면 GUI 앱에선
        // 어디에도 안 남아서(실제로 이번 사고 때 흔적이 없었다) app.log에 남긴다.
        let archived = crate::retired_members::archive_member_file(dir, &m.member_id);
        log_critical(&format!(
            "[cleanup_stale_members] 팀원 {}(팀장 {}) 등록 파일을 {} — {} 동안 agents 스냅샷에서 못 잡힘(유예 {MEMBER_MISS_GRACE_MS}ms), 현재 살아있는 세션 수={}",
            m.member_id,
            m.lead_id,
            if archived { "보관 폴더(members-retired)로 옮겼습니다" } else { "보관하지 못해 그대로 둡니다" },
            first_miss_at.map(|t| format!("{}ms", now - t)).unwrap_or_else(|| "알 수 없음".to_string()),
            agent_id_set.len(),
        ));
    }
    prune_missing_keys(&mut guard.member_first_miss_at, &current_member_ids);
}

/// computeLiveRows + computeOfflineLeads/buildGraceRows/buildOfflineRows(main.ts)의 포팅 —
/// "작업" 탭 보드가 그리는 SessionRow 전체 목록. leads.json/members에 등록된(=팀장이거나
/// 팀원인) 세션만 대상으로 하고, 그 외(미등록 세션, interactive 세션)는 보드에 아예 안
/// 보여준다(main.ts와 동일한 정책).
///
/// - 지금 살아있는 팀장/팀원 → 라이브 rows(offline:false)
/// - agents 스냅샷에서 막 사라진(그레이스 구간) 팀장 → 캐시나 팀원 생존 여부로 그대로 온라인처럼
///   보여줌(offline:false)
/// - 유예(LEAD_OFFLINE_GRACE_MS)가 끝난 팀장 → 오프라인 확정(offline:true, 히스토리 탭용)
///
/// 정체 감시(runStallWatchdog), 알림 큐(notifyLeadsOfFinishedMembers/deliverPendingNotices),
/// 팀원 쪽 그레이스 만료 시 등록 파일 삭제(cleanup_stale_members), 팀원/팀장 짧은 id 드리프트
/// 보정(reconcile_lead_ids/reconcile_member_ids)까지 전부 이 함수 안에서 순서대로 실행한다.
///
/// buildSessionRowsChain(main.ts:1535-1540)의 포팅 — 이 커맨드는 진입 시 전역
/// `concurrency::session_rows_lock()`을 잡아, 3초 정기 폴링과 refresh-board류 즉시 호출이 겹쳐도
/// "완료 순서가 항상 시작 순서와 같다"는 Node 원본의 성질을 그대로 재현한다(§3-3 트레이드오프 결정은
/// concurrency.rs의 session_rows_lock 문서 참고 — 지연 특성까지 그대로 유지하기로 함). 실제 로직은
/// get_live_session_rows_inner에 그대로 두고, 이 async 래퍼만 새로 추가했다(순수 로직 함수는 동기
/// 유닛 테스트에서 계속 락 없이 직접 호출한다).
#[tauri::command]
pub async fn get_live_session_rows() -> Vec<SessionRow> {
    let _guard = crate::concurrency::session_rows_lock().lock().await;
    get_live_session_rows_inner().await
}

static STAGE_AGENTS_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 직전에 `claude agents --json` 조회가 성공했을 때 만든 보드 행 — 조회가 실패하는 동안(타임아웃·claude를 못 찾음 등) 이 값을 그대로 보여 준다.
static LAST_GOOD_ROWS: std::sync::Mutex<Option<Vec<SessionRow>>> = std::sync::Mutex::new(None);
/// 조회 실패가 이어지는 동안 앱 로그에 같은 줄이 쌓이지 않게, 실패로 "바뀌는 순간"에만 한 번 남긴다.
static AGENTS_FETCH_FAILING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static STAGE_LIVE_ROWS_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn other_stage_ms(total: u64, agents: u64, live_rows: u64) -> u64 {
    total.saturating_sub(agents).saturating_sub(live_rows)
}

// 보드 갱신이 느려지면(전송 버튼이 "전송 중..."에 오래 멈추는 등) 어느 단계가 오래 걸렸는지 앱 로그에 남긴다.
async fn get_live_session_rows_inner() -> Vec<SessionRow> {
    use std::sync::atomic::Ordering::Relaxed;
    STAGE_LIVE_ROWS_MS.store(0, Relaxed); // 조회에 실패하면 이 단계까지 가지 않는다 — 지난번 값이 남아 있으면 안 된다
    let t0 = std::time::Instant::now();
    let rows = get_live_session_rows_inner_impl().await;
    let total = t0.elapsed().as_millis();
    if total > 1500 {
        log_critical(&format!(
            "[live_rows] 보드 갱신이 {total}ms 걸렸습니다(agents 조회 {}ms, 라이브 행 구성 {}ms, 그 외 {}ms)",
            STAGE_AGENTS_MS.load(Relaxed),
            STAGE_LIVE_ROWS_MS.load(Relaxed),
            other_stage_ms(total as u64, STAGE_AGENTS_MS.load(Relaxed), STAGE_LIVE_ROWS_MS.load(Relaxed))
        ));
    }
    rows
}

async fn get_live_session_rows_inner_impl() -> Vec<SessionRow> {
    use std::sync::atomic::Ordering::Relaxed;
    let now = now_ms();
    let t_agents = std::time::Instant::now();
    // 이 조회는 claude를 실행하고 최대 10초까지 기다리므로 비동기 런타임 스레드를 막지 않게 별도 스레드에서 한다.
    let fetched = tokio::task::spawn_blocking(crate::agents_json::fetch_agents_result).await.unwrap_or_else(|e| Err(format!("조회 스레드 오류: {e}")));
    STAGE_AGENTS_MS.store(t_agents.elapsed().as_millis() as u64, Relaxed);
    let agents_ok = fetched.is_ok();
    let agents = match fetched {
        Ok(list) => {
            if AGENTS_FETCH_FAILING.swap(false, Relaxed) {
                log_critical("[live_rows] claude agents --json 조회가 다시 정상으로 돌아왔습니다.");
            }
            list
        }
        Err(e) => {
            if !AGENTS_FETCH_FAILING.swap(true, Relaxed) {
                log_critical(&format!("[live_rows] claude agents --json 조회에 실패했습니다 — 조회가 돌아올 때까지 직전 화면을 유지하고 팀원 등록 정리를 건너뜁니다: {e}"));
            }
            // 실패를 "세션이 하나도 없다"로 오해하면 살아 있는 팀원의 등록이 보관함으로 옮겨지고 팀장이 오프라인으로 보인다 — 직전 정상 결과가 있으면 그대로 돌려준다.
            if let Some(rows) = LAST_GOOD_ROWS.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                return rows;
            }
            Vec::new()
        }
    };
    let agents = drop_ended_ghosts(agents, &mut state().lock().unwrap_or_else(|e| e.into_inner()).ended_ghosts, now);
    let mut agent_id_set: HashSet<String> = agents.iter().filter_map(|a| a.id.clone()).collect();

    // reconcileLeadIds(main.ts:1585-1592)와 동일한 순서 — leads.json 쓰기가 필요해서
    // with_leads_lock으로 감싼다(E-1/E-2 lost-update 방지 규칙). 순수 읽기만 하던 이 함수가
    // 이번에 처음으로 leads.json에 쓰기 시작하므로 반드시 이 락을 거쳐야 한다.
    let reconciled = with_leads_lock(|leads_mut| {
        let renames = reconcile_lead_ids(&agents, leads_mut);
        let filled = fill_missing_session_ids(&agents, leads_mut);
        // 토큰은 짧은 id에 묶여 있다 — 기록과 함께 옮기지 않으면 이 팀장의 도구 호출이 계속 "세션을 찾지 못함"이 된다.
        for (short_id, session_id) in &filled {
            crate::mcp_http::rebind_session(short_id, session_id);
            log_critical(&format!("[live_rows] 팀장 {short_id}의 sessionId를 뒤늦게 확인해 채웠습니다."));
        }
        let dirty = !renames.is_empty() || !filled.is_empty();
        (dirty, (leads_mut.clone(), renames))
    })
    .await;
    let (mut leads, lead_renames) = reconciled.unwrap_or_else(|e| {
        // 바로잡은 id를 저장하지 못했으면 소속 팀원·요청도 옮기지 않는다(기록과 어긋난다). 이번 화면만 바로잡은 값으로 그리고 다음 폴링이 다시 시도한다.
        log_critical(&format!("[live_rows] 바뀐 팀장 id를 저장하지 못했습니다(다음 갱신 때 다시 시도합니다): {e}"));
        let mut leads = load_leads();
        reconcile_lead_ids(&agents, &mut leads);
        fill_missing_session_ids(&agents, &mut leads);
        (leads, Vec::new())
    });

    // 팀장 id가 바로잡혔으면, 그 팀장 소속 팀원들의 leadId도 같이 옮겨써야 한다 — 안 하면 팀장
    // id는 바로잡히는데 그 팀원들은 계속 "소속 팀장 없음"으로 잘못 보인다(F-1과 같은 원리).
    if !lead_renames.is_empty() {
        let rename_map: HashMap<&str, &str> = lead_renames.iter().map(|(old, new)| (old.as_str(), new.as_str())).collect();
        for m in load_members() {
            if let Some(&new_lead_id) = rename_map.get(m.lead_id.as_str()) {
                let _ = register_member(&MemberRecord { lead_id: new_lead_id.to_string(), ..m });
            }
        }
        for (old_id, new_id) in &lead_renames {
            crate::member_requests::migrate_pending_requests_lead_id(old_id, new_id);
        }
    }

    let lead_by_id: HashMap<String, &LeadRecord> = leads.iter().map(|l| (l.id.clone(), l)).collect();
    // 위에서 팀원 소속 팀장 id를 옮겨썼을 수 있으므로 다시 읽는다 — reconcile_member_ids 자체의
    // 매칭 로직(memberId/sessionId 기준)은 leadId와 무관하지만, 이후 rows/알림에 쓰일 members
    // 목록은 최신 leadId를 반영해야 한다.
    // 종료 처리돼 보관된 팀원이 같은 id로 다시 살아났으면(팀장의 SendMessage 등) 등록을 되살린 뒤 정합을 맞춘다.
    let members = restore_and_log(&agents, &leads, load_members());
    let members = reconcile_member_ids(&agents, members);
    let member_by_id: HashMap<String, &MemberRecord> = members.iter().map(|m| (m.member_id.clone(), m)).collect();

    let t_live = std::time::Instant::now();
    let live_rows_raw = compute_live_rows(&agents, &lead_by_id, &member_by_id);
    STAGE_LIVE_ROWS_MS.store(t_live.elapsed().as_millis() as u64, Relaxed);
    // 워크스페이스 신뢰 다이얼로그에 멈춘 팀장은 정리하고, 이번 폴링 결과에서도 빼서(그대로 두면
    // 다음 폴링에 히스토리로 넘어가기 전까지 한 틱 더 "작업 중"으로 잘못 보인다) 곧바로 히스토리로
    // 넘어가는 것처럼 보이게 한다(main.ts의 buildSessionRowsInternal과 동일한 위치/순서).
    let stuck_on_startup_dialog_ids = crate::lead_lifecycle::cleanup_leads_stuck_on_startup_dialog(&live_rows_raw, &mut leads).await;
    let live_rows: Vec<SessionRow> = if stuck_on_startup_dialog_ids.is_empty() {
        live_rows_raw
    } else {
        live_rows_raw
            .into_iter()
            .filter(|r| r.agent.id.as_deref().map(|id| !stuck_on_startup_dialog_ids.contains(id)).unwrap_or(true))
            .collect()
    };
    // agent_id_set은 이 함수 맨 위(stop_session 호출보다 훨씬 전)에 뜬 스냅샷이라 방금 정리한
    // 프로세스가 아직 "살아있는 것"으로 남아있다 — 이대로 두면 바로 아래 compute_offline_leads가
    // is_present=true로 오판해서, 방금 lead_first_miss_at에 심어둔 0(즉시 만료용)을 present 분기에서
    // 그냥 지워버리고 다음 폴링부터 원래 유예(LEAD_OFFLINE_GRACE_MS)를 처음부터 다시 물게 된다.
    // 실제로 방금 stop_session으로 죽였으니 이 스냅샷에서도 지워서 현실과 맞춘다.
    for id in &stuck_on_startup_dialog_ids {
        agent_id_set.remove(id);
    }

    // liveRows.filter(isLead).forEach(...)와 동일 — 다음 폴링에서 이 팀장이 그레이스 구간에
    // 들어가면 이 스냅숏을 그대로 재사용한다.
    {
        let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
        for row in live_rows.iter().filter(|r| r.is_lead) {
            if let Some(id) = &row.agent.id {
                guard.last_known_live_lead_row.insert(id.clone(), row.clone());
            }
        }
    }

    // notifyLeadsOfFinishedMembers/deliverPendingNotices(main.ts:1498-1499, 서브청크 δ) — 팀원
    // 완료 알림 큐잉과 대기열 배달 시도. deliverPendingNotices의 실제 배달(resumeLead)은 최악의
    // 경우 STOP_AND_RELAUNCH_WORST_CASE_MS(~199초)까지 걸릴 수 있어 이 함수(3초 폴링마다 불림)의
    // 반환을 막으면 안 된다(main.ts도 이 두 호출을 await하지 않는다) — 둘 다 I/O 바운드 async
    // 작업(tokio::sync::Mutex 큐 락, claude 프로세스 spawn)이라 tokio::spawn으로 fire-and-forget
    // 한다(아래 stall watchdog은 CPU/blocking 성격이 강한 Haiku 서브프로세스 호출이라 반대로
    // std::thread를 쓴다).
    //
    // #[cfg(not(test))]: 바로 아래 테스트(builds_rows_for_this_running_lead_and_member)가 이
    // 함수를 실제 프로덕션 leads.json/board_state로 호출한다 — 이 저장소 자신이 지금 실제 팀장
    // (1d285d20)/팀원(846ee1cb, 이 세션) 세션으로 운영 중이라, cargo test 중에 이 경로가 실제로
    // queue_lead_notice/resume_lead까지 타면 살아있는 실제 세션에 알림을 찔러 넣거나 stop→resume을
    // 걸어버릴 위험이 있다(resume.rs 테스트 주석이 같은 이유로 실제 claude 프로세스 통합 테스트를
    // 의도적으로 뺀 것과 동일한 판단). 그래서 테스트 빌드에서는 이 두 fire-and-forget 호출 자체를
    // 아예 컴파일하지 않는다 — notice_queue.rs 자신의 단위/통합 테스트는 전부 임시 파일 경로
    // (temp_pending_notices_path)로 격리돼 있어 이 가드와 무관하게 안전하게 실행된다.
    #[cfg(not(test))]
    {
        let live_rows_for_notify = live_rows.clone();
        let leads_for_notify = leads.clone();
        tokio::spawn(async move {
            crate::notice_queue::notify_leads_of_finished_members(&live_rows_for_notify, &leads_for_notify).await;
        });
    }
    // 조회에 실패했으면 배달하지 않는다 — 꺼진 팀장을 깨우는 알림(wake_offline)이 살아 있는 팀장을 꺼진 것으로 오해하면 안 된다.
    #[cfg(not(test))]
    if agents_ok {
        let agents_for_deliver = agents.clone();
        let leads_for_deliver = leads.clone();
        tokio::spawn(async move {
            crate::notice_queue::deliver_pending_notices(&agents_for_deliver, &leads_for_deliver).await;
        });
    }

    // 오른쪽 패널의 AI 슬롯: 일을 마친 팀장의 기록이 바뀌었으면 가볍게 갱신한다(조건이 안 맞으면 바로 끝난다). 테스트 빌드에서는 실제 모델을 부르지 않게 뺀다.
    #[cfg(not(test))]
    if !crate::usage_guard::is_paused() {
        crate::side_panel::on_rows_tick(&live_rows);
    }

    // runStallWatchdog(main.ts)와 동일하게 fire-and-forget으로 건다 — Haiku 호출이 몇 초~몇십 초
    // 걸릴 수 있어서 이 함수(3초 폴링마다 불림)의 반환을 막으면 안 된다. 내부적으로 원자적
    // in-flight 플래그로 중복 실행만 막는다(stall_watchdog.rs 참고).
    // 사용 한도로 일시정지 중이면 멈춘 것이 정상이다. 확인(Haiku)도 재촉도 하지 않는다.
    if !crate::usage_guard::is_paused() {
        crate::stall_watchdog::spawn_stall_watchdog_if_idle(live_rows.clone(), leads.clone(), members.clone());
    }

    // hasCompletedFirstPoll 게이트 — 앱을 막 시작한 첫 폴링에는 "재기동 중일 수도 있다"고 봐줄
    // 근거가 없으므로 grace_ms=0을 줘서 이미 죽어있던 팀장이 바로 다음 폴링에 오프라인으로
    // 확정되게 한다(main.ts 주석 참고 — 안 그러면 앱을 껐다 켰을 때 이미 죽어있던 팀장이 유예가
    // 끝날 때까지 작업 탭에도 히스토리 탭에도 안 보이는 공백이 생긴다).
    let grace_ms = {
        let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
        let ms = if guard.has_completed_first_poll { LEAD_OFFLINE_GRACE_MS } else { 0 };
        guard.has_completed_first_poll = true;
        ms
    };

    let offline_leads = compute_offline_leads(&leads, &agent_id_set, now, grace_ms, &members);
    let offline_rows = build_offline_rows(&offline_leads);
    let grace_rows = build_grace_rows(&leads, &agent_id_set, &offline_leads, &members);

    {
        let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
        let lead_current_ids: HashSet<String> = leads.iter().map(|l| l.id.clone()).collect();
        prune_missing_keys(&mut guard.last_known_live_lead_row, &lead_current_ids);
    }

    let mut rows = live_rows;
    rows.extend(grace_rows);
    rows.extend(offline_rows);

    // cleanupStaleMembers(main.ts:1621)와 같은 위치 — rows를 다 만든 뒤, 이번 폴링에서 쓴 members
    // 스냅샷 기준으로 정리한다. 목록 조회에 실패한 틱(직전 정상 결과가 없어서 여기까지 온 경우)에는 건너뛴다.
    if agents_ok {
        cleanup_stale_members(&members, &agent_id_set, now);
        *LAST_GOOD_ROWS.lock().unwrap_or_else(|e| e.into_inner()) = Some(rows.clone());
    }

    rows
}

#[derive(Debug, Clone, Serialize)]
pub struct UnapprovedDir {
    pub dir: String,
    pub reason: String,
    /// 이 폴더에서 팀장/팀원 시작이 승인 미완료로 마지막으로 실패한 시각(ms) — 화면에서 ✕로 숨긴 경고라도 그 뒤에 또 실패하면 다시 띄우는 기준.
    #[serde(rename = "failedAt", skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<i64>,
}

// computeUnapprovedDirs(main.ts:1463-1475) — 이 앱이 실제로 claude --bg를 새로 스폰할 수 있는
// 디렉토리(팀장 자신의 targetDir + 사전승인된 팀원 디렉토리)만 모아서, claude 최초 실행 승인
// (checkDirectoryClaudeReady)이 안 된 곳을 화면에 알림으로 띄우는 데 쓴다. main.ts의 Set과 동일하게
// 삽입 순서를 보존한 채 중복을 제거한다(순서가 결과에 영향을 주진 않지만 원본 동작을 그대로 옮긴다).
// 팀장 시작이 승인 미완료로 실패하면 leads.json에 레코드가 만들어지기 전에 끝나서 위 집합에 아예
// 안 들어간다 — 그 디렉토리를 여기에 기억해뒀다가 배너 후보에 합친다(렌더러에서만 임시로 띄우면 3초
// 폴링에 사라지고, open-terminal-for-approval도 서버가 이 목록에 있는 디렉토리만 허용한다).
// 승인이 확인되면(check_directory_claude_ready) compute_unapproved_dirs가 알아서 지운다.
fn failed_launch_dirs() -> &'static std::sync::Mutex<Vec<String>> {
    static DIRS: std::sync::OnceLock<std::sync::Mutex<Vec<String>>> = std::sync::OnceLock::new();
    DIRS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

fn failed_launch_at() -> &'static std::sync::Mutex<HashMap<String, i64>> {
    static AT: std::sync::OnceLock<std::sync::Mutex<HashMap<String, i64>>> = std::sync::OnceLock::new();
    AT.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

pub(crate) fn record_failed_launch_dir(dir: &str) {
    failed_launch_at().lock().unwrap_or_else(|e| e.into_inner()).insert(dir.to_string(), now_ms());
    let mut dirs = failed_launch_dirs().lock().unwrap_or_else(|e| e.into_inner());
    if !dirs.iter().any(|d| d == dir) {
        dirs.push(dir.to_string());
    }
}

pub(crate) fn compute_unapproved_dirs(leads: &[LeadRecord]) -> Vec<UnapprovedDir> {
    // 이 PC에 실제로 없는 폴더(예: 백슬래시가 빠진 "C:UsersPCuser…" 같이 깨진 경로)는 거기서 터미널을
    // 열 수도 승인할 수도 없어 배너에 띄워 봐야 "눌러도 아무 일 없는" 버튼만 된다 — 목록에서 뺀다.
    compute_unapproved_dirs_with(leads, &check_directory_claude_ready)
        .into_iter()
        .filter(|u| std::path::Path::new(&u.dir).is_dir())
        .collect()
}

/// 승인 여부를 판단하는 함수를 바꿔 끼울 수 있는 버전 — 시험이 이 PC의 ~/.claude.json 내용에 기대지 않게 하려는 것이다
/// (그 파일이 없으면 check_directory_claude_ready는 "준비됨"으로 판단한다 — 실패해도 막지 않는 설계).
pub(crate) fn compute_unapproved_dirs_with(leads: &[LeadRecord], check: &dyn Fn(&str) -> crate::claude_readiness::Readiness) -> Vec<UnapprovedDir> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut dirs: Vec<String> = Vec::new();
    let remembered: Vec<String> = failed_launch_dirs().lock().unwrap_or_else(|e| e.into_inner()).clone();
    for dir in &remembered {
        if seen.insert(dir.clone()) {
            dirs.push(dir.clone());
        }
    }
    for lead in leads {
        if seen.insert(lead.target_dir.clone()) {
            dirs.push(lead.target_dir.clone());
        }
        for d in &lead.approved_members {
            if seen.insert(d.clone()) {
                dirs.push(d.clone());
            }
        }
    }
    dirs.into_iter()
        .filter_map(|dir| {
            let readiness = check(&dir);
            if readiness.ready {
                failed_launch_dirs().lock().unwrap_or_else(|e| e.into_inner()).retain(|d| d != &dir);
                failed_launch_at().lock().unwrap_or_else(|e| e.into_inner()).remove(&dir);
                None
            } else {
                let failed_at = failed_launch_at().lock().unwrap_or_else(|e| e.into_inner()).get(&dir).copied();
                Some(UnapprovedDir { reason: readiness.reason.unwrap_or_default(), dir, failed_at })
            }
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct RefreshBoardResult {
    pub rows: Vec<SessionRow>,
    pub requests: Vec<MemberRequest>,
    #[serde(rename = "unapprovedDirs")]
    pub unapproved_dirs: Vec<UnapprovedDir>,
    #[serde(rename = "stallAlerts")]
    pub stall_alerts: Vec<StallAlertForUi>,
}

/// refresh-board(main.ts:2513, `{...(await buildSessionRows()), stallAlerts: listStallAlertsForUi()}`)
/// 상당 — 작업 탭 카드에서 "새로고침"/"삭제"를 눌렀을 때 3초 폴링을 기다리지 않고 바로 최신 보드를
/// 준다. rows는 get_live_session_rows_inner를 그대로 재사용하고 session_rows_lock으로 감싸(3초
/// 폴링·다른 refresh-board 호출과 겹쳐도 완료 순서가 시작 순서와 같게 유지, get_live_session_rows
/// 커맨드와 동일한 이유) requests/unapprovedDirs/stallAlerts까지 채워서 main.ts와 동일한 필드
/// 전체를 반환한다.
#[tauri::command]
pub async fn refresh_board_command() -> RefreshBoardResult {
    let _guard = crate::concurrency::session_rows_lock().lock().await;
    let rows = get_live_session_rows_inner().await;
    let leads = load_leads();
    RefreshBoardResult {
        rows,
        requests: load_pending_requests(),
        unapproved_dirs: compute_unapproved_dirs(&leads),
        stall_alerts: list_stall_alerts_for_ui(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // get_live_session_rows(비동기 tauri 커맨드)가 session_rows_lock을 실제로 잡고
    // get_live_session_rows_inner에 위임하는지 — 두 번 연달아(직렬로) 호출해도 정상적으로 매번
    // 반환되는지 확인한다(락을 잡은 채로 반환을 깜빡해 다음 호출이 영구히 멈추는 회귀를 잡는다).
    #[tokio::test]
    async fn async_command_wrapper_delegates_through_the_global_lock() {
        let _g = crate::board_state::test_global_lock();
        let first = get_live_session_rows().await;
        let second = get_live_session_rows().await;
        assert_eq!(first.len(), second.len(), "연속 호출 모두 정상적으로 반환돼야 한다(락이 안 풀리는 회귀 방지)");
    }

    // session_registry.rs의 tags_this_running_session_as_member와 같은 전제 — 실제 등록 상태
    // 기준으로 검증한다(1d285d20=팀장, 846ee1cb=바로 이 세션인 팀원).
    #[tokio::test]
    async fn builds_rows_for_this_running_lead_and_member() {
        let _g = crate::board_state::test_global_lock();
        let rows = get_live_session_rows_inner().await;
        let member_row = rows.iter().find(|r| r.agent.id.as_deref() == Some("846ee1cb"));
        if let Some(row) = member_row {
            assert!(!row.is_lead);
            assert_eq!(row.lead_id.as_deref(), Some("1d285d20"));
            assert_eq!(row.role.as_deref(), Some("implementer"));
            assert!(!row.project_name.is_empty());
        }
        let lead_row = rows.iter().find(|r| r.agent.id.as_deref() == Some("1d285d20"));
        if let Some(row) = lead_row {
            assert!(row.is_lead);
            assert!(row.internal_id.is_some());
        }
    }

    fn fake_agent(id: &str, session_id: &str) -> AgentEntry {
        AgentEntry {
            id: Some(id.to_string()),
            pid: None,
            cwd: String::new(),
            kind: "background".to_string(),
            started_at: None,
            session_id: session_id.to_string(),
            name: None,
            status: Some("idle".to_string()),
            state: None,
            waiting_for: None,
        }
    }

    fn fake_member(member_id: &str, lead_id: &str, session_id: Option<&str>, created_at: i64) -> MemberRecord {
        MemberRecord {
            member_id: member_id.to_string(),
            lead_id: lead_id.to_string(),
            created_at,
            role: None,
            label: None,
            session_id: session_id.map(|s| s.to_string()),
            secret: None,
        }
    }

    fn temp_members_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("claude_team_monitor_test_members_{tag}_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    // reconcileLeadIds(B-3) — 짧은 id는 못 찾았지만 sessionId가 기존 레코드와 일치하면 그 id로
    // 바로잡고 (oldId, newId)를 반환해야 한다.
    #[test]
    fn reconcile_lead_ids_updates_id_on_session_id_match() {
        let mut leads = vec![fake_lead("old-short-id")]; // fake_lead의 sessionId는 "{id}-session"
        let agents = vec![fake_agent("new-short-id", "old-short-id-session")];
        let renames = reconcile_lead_ids(&agents, &mut leads);
        assert_eq!(renames, vec![("old-short-id".to_string(), "new-short-id".to_string())]);
        assert_eq!(leads[0].id, "new-short-id");
    }

    // 짧은 id가 이미 알려진 값이면(드리프트 없음) 아무 것도 바뀌면 안 된다.
    #[test]
    fn reconcile_lead_ids_no_op_when_id_already_known() {
        let mut leads = vec![fake_lead("known-id")];
        let agents = vec![fake_agent("known-id", "known-id-session")];
        let renames = reconcile_lead_ids(&agents, &mut leads);
        assert!(renames.is_empty());
        assert_eq!(leads[0].id, "known-id");
    }

    // sessionId가 아예 안 맞으면(무관한 세션) 건드리면 안 된다 — 엉뚱한 세션을 팀장으로 오인하는
    // 사고를 막는 핵심 조건.
    #[test]
    fn reconcile_lead_ids_ignores_agent_with_unmatched_session_id() {
        let mut leads = vec![fake_lead("known-id")];
        let agents = vec![fake_agent("unrelated-id", "totally-different-session")];
        let renames = reconcile_lead_ids(&agents, &mut leads);
        assert!(renames.is_empty());
        assert_eq!(leads[0].id, "known-id");
    }

    // reconcileMemberIds(B-4) — 살아있는데 sessionId가 아직 없는 레코드는 이 기회에 채워 넣어야
    // 한다(나중에 드리프트가 나도 되찾을 수 있게).
    #[test]
    fn reconcile_member_ids_backfills_missing_session_id_when_live_under_same_id() {
        let dir = temp_members_dir("backfill");
        let agents = vec![fake_agent("member-a", "member-a-session")];
        let members = vec![fake_member("member-a", "lead-1", None, 1_000)];
        let updated = reconcile_member_ids_in(&dir, &agents, members);
        assert_eq!(updated[0].session_id.as_deref(), Some("member-a-session"));
        let raw = fs::read_to_string(dir.join("member-a.json")).unwrap();
        assert!(raw.contains("member-a-session"), "백필된 sessionId가 파일에도 저장돼야 한다");
        let _ = fs::remove_dir_all(&dir);
    }

    // 짧은 id로 못 찾았지만 저장해둔 sessionId로 살아있는 세션을 다시 찾으면, 등록 파일을
    // 새 id로 옮기고(옛 파일 삭제 + 새 파일 생성) memberId를 갱신한 레코드를 반환해야 한다.
    // memberFirstMissAt/lastMemberStatus도 옛 키에서 새 키로 같이 옮겨져야 한다.
    #[test]
    fn reconcile_member_ids_renames_when_found_under_new_id_via_session_id() {
        let _g = crate::board_state::test_global_lock();
        let dir = temp_members_dir("rename");
        let old = fake_member("old-member-id", "lead-1", Some("shared-session"), 1_000);
        register_member_in(&dir, &old).unwrap();

        struct Cleanup;
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
                guard.member_first_miss_at.remove("old-member-id");
                guard.member_first_miss_at.remove("new-member-id");
                guard.last_member_status.remove("old-member-id");
                guard.last_member_status.remove("new-member-id");
            }
        }
        let _cleanup = Cleanup;
        {
            let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
            guard.member_first_miss_at.insert("old-member-id".to_string(), 500);
            guard.last_member_status.insert("old-member-id".to_string(), "busy".to_string());
        }

        let agents = vec![fake_agent("new-member-id", "shared-session")];
        let updated = reconcile_member_ids_in(&dir, &agents, vec![old]);

        assert_eq!(updated[0].member_id, "new-member-id");
        assert!(!dir.join("old-member-id.json").exists(), "옛 파일은 지워져야 한다");
        assert!(dir.join("new-member-id.json").exists(), "새 파일로 옮겨 써야 한다");
        {
            let guard = state().lock().unwrap_or_else(|e| e.into_inner());
            assert!(guard.member_first_miss_at.get("old-member-id").is_none());
            assert_eq!(guard.member_first_miss_at.get("new-member-id"), Some(&500));
            assert_eq!(guard.last_member_status.get("new-member-id").map(String::as_str), Some("busy"));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    // 매칭되는 살아있는 세션이 전혀 없으면(진짜로 죽었을 수 있음) 아무 것도 건드리지 않고 그대로
    // 돌려줘야 한다 — 이후 cleanup_stale_members가 유예 판정을 이어서 처리한다.
    #[test]
    fn reconcile_member_ids_leaves_unmatched_record_untouched() {
        let dir = temp_members_dir("untouched");
        let member = fake_member("gone-member", "lead-1", Some("gone-session"), 1_000);
        let agents: Vec<AgentEntry> = Vec::new();
        let updated = reconcile_member_ids_in(&dir, &agents, vec![member.clone()]);
        assert_eq!(updated[0].member_id, "gone-member");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_member_whose_new_file_cannot_be_saved_keeps_the_old_one() {
        let dir = temp_members_dir("rename_fail");
        let old = fake_member("old-m", "lead-1", Some("shared"), 1_000);
        register_member_in(&dir, &old).unwrap();
        fs::create_dir_all(dir.join("new-m.json").join("x")).unwrap(); // 새 파일 자리를 막는다
        let updated = reconcile_member_ids_in(&dir, &[fake_agent("new-m", "shared")], vec![old]);
        assert_eq!(updated[0].member_id, "old-m");
        assert!(dir.join("old-m.json").is_file(), "저장 실패가 등록을 없애면 안 된다");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_slow_refresh_log_never_underflows() {
        assert_eq!(other_stage_ms(2000, 1500, 300), 200);
        assert_eq!(other_stage_ms(2000, 1999, 2), 0);
    }

    #[test]
    fn a_lead_recorded_with_its_short_id_gets_the_real_session_id_later() {
        let mut short = fake_lead("abcd1234");
        short.session_id = "abcd1234".to_string();
        let mut leads = vec![short, fake_lead("other")];
        let agents = vec![fake_agent("abcd1234", "abcd1234-real"), fake_agent("other", "changed")];
        assert!(reconcile_lead_ids(&agents, &mut leads).is_empty());
        assert_eq!(leads[0].session_id, "abcd1234", "기존 보정은 이 상태를 지나친다");
        assert_eq!(fill_missing_session_ids(&agents, &mut leads), vec![("abcd1234".to_string(), "abcd1234-real".to_string())]);
        assert_eq!(leads[0].session_id, "abcd1234-real");
        assert_eq!(leads[1].session_id, "other-session", "정상 기록은 건드리지 않는다");
        assert!(fill_missing_session_ids(&agents, &mut leads).is_empty());
    }

    #[test]
    fn an_ended_ghost_leaves_the_board_until_it_has_a_process_again() {
        let ghost = AgentEntry { status: None, state: Some("blocked".to_string()), ..fake_agent("g1", "s1") };
        let live = AgentEntry { pid: Some(5), status: Some("idle".to_string()), ..ghost.clone() };
        let mut ended = HashMap::from([("g1".to_string(), 100)]);
        assert_eq!(drop_ended_ghosts(vec![ghost.clone(), fake_agent("g2", "s2")], &mut ended, 200).len(), 1, "끝내지 않은 유령은 그대로 보인다");
        assert_eq!(drop_ended_ghosts(vec![live.clone()], &mut ended, 50).len(), 1);
        assert!(ended.contains_key("g1"), "끝내기 전에 조회한 목록으로 표시를 지우지 않는다");
        assert_eq!(drop_ended_ghosts(vec![live], &mut ended, 200).len(), 1);
        assert!(ended.is_empty());
    }

    #[test]
    fn a_leads_project_name_does_not_change_when_it_enters_a_worktree() {
        let mut lead = fake_lead("wt-lead");
        lead.target_dir = std::env::temp_dir().join("my-repo").to_string_lossy().to_string();
        let mut agent = fake_agent("wt-lead", "wt-lead-session");
        agent.cwd = std::env::temp_dir().join("my-repo").join(".claude").join("worktrees").join("feature-x").to_string_lossy().to_string();
        assert_eq!(build_row(agent.clone(), Some(&lead), None).project_name, "my-repo");
        assert_eq!(build_lead_record_row(&lead, true).project_name, "my-repo");
        assert_eq!(build_row(agent, None, Some(&fake_member("wt-lead", "l", None, 1))).project_name, "feature-x", "팀원은 지금처럼 작업 폴더 이름");
    }

    #[test]
    fn the_topic_line_never_repeats_the_label() {
        let jobs = temp_members_dir("topic");
        fs::create_dir_all(jobs.join("j1")).unwrap();
        fs::write(jobs.join("j1").join("state.json"), r#"{"respawnFlags":["--name","옛 이름표"]}"#).unwrap();
        let mut lead = fake_lead("j1");
        let named = |n: &str| AgentEntry { name: Some(n.to_string()), ..fake_agent("j1", "s") };
        let show = |a: AgentEntry, l: Option<&LeadRecord>| with_topic_as_name(a, l, &jobs, &|_, _| Some("결제 오류 수정".to_string())).name;
        assert_eq!(show(named("가짜 팀장"), Some(&lead)).as_deref(), Some("결제 오류 수정"));
        assert_eq!(show(named("옛 이름표"), Some(&lead)).as_deref(), Some("결제 오류 수정"), "띄운 뒤 이름표를 바꿔도 옛 이름표를 주제로 보이지 않는다");
        assert_eq!(show(named("자동 제목"), Some(&lead)).as_deref(), Some("자동 제목"));
        lead.label = None;
        assert_eq!(show(named("자동 제목"), Some(&lead)).as_deref(), Some("자동 제목"));
        assert_eq!(show(named("tm-1"), None).as_deref(), Some("tm-1"));
        let _ = fs::remove_dir_all(&jobs);
    }

    // cleanupStaleMembers(B-5) — 살아있으면 절대 안 지우고, 방금 등록된 건 부재해도 유예 안이라
    // 안 지우고, 오래전에 등록됐고 처음 못 잡힌 시각 이후 MEMBER_MISS_GRACE_MS가 지난 것만 지운다.
    #[test]
    fn cleanup_stale_members_removes_only_expired_absentees() {
        let _g = crate::board_state::test_global_lock();
        let dir = temp_members_dir("cleanup");
        let now = 10_000_000i64;

        let present = fake_member("present-member", "lead-1", None, 0);
        register_member_in(&dir, &present).unwrap();
        let fresh = fake_member("fresh-member", "lead-1", None, now); // 방금 생성됨
        register_member_in(&dir, &fresh).unwrap();
        let expired = fake_member("expired-member", "lead-1", None, 0); // 오래전 생성
        register_member_in(&dir, &expired).unwrap();

        let members = vec![present.clone(), fresh.clone(), expired.clone()];
        let mut agent_id_set: HashSet<String> = HashSet::new();
        agent_id_set.insert("present-member".to_string());

        struct Cleanup;
        impl Drop for Cleanup {
            fn drop(&mut self) {
                state().lock().unwrap_or_else(|e| e.into_inner()).member_first_miss_at.remove("expired-member");
            }
        }
        let _cleanup = Cleanup;
        // 이 팀원의 first-miss가 이미 유예 시간보다 훨씬 전에 기록돼있었다고 미리 세팅 — 실제로는
        // 이전 폴링에서 track_first_miss가 채워뒀을 값이다.
        state().lock().unwrap_or_else(|e| e.into_inner()).member_first_miss_at.insert("expired-member".to_string(), now - MEMBER_MISS_GRACE_MS - 1);

        cleanup_stale_members_in(&dir, &members, &agent_id_set, now);

        assert!(dir.join("present-member.json").exists(), "살아있는 팀원은 절대 안 지워져야 한다");
        assert!(dir.join("fresh-member.json").exists(), "방금 생성된 팀원은 부재해도 유예 안이라 안 지워져야 한다");
        assert!(!dir.join("expired-member.json").exists(), "유예가 지난 오래된 팀원은 지워져야 한다");
        assert!(
            state().lock().unwrap_or_else(|e| e.into_inner()).member_first_miss_at.get("expired-member").is_none(),
            "지워진 팀원의 first-miss 기록도 즉시 같이 지워져야 한다"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn fake_lead(id: &str) -> LeadRecord {
        LeadRecord {
            id: id.to_string(),
            session_id: format!("{id}-session"),
            target_dir: "C:\\fake\\does-not-exist".to_string(),
            launched_at: 1_000,
            approved_members: Vec::new(),
            label: Some("가짜 팀장".to_string()),
            ai_title: None,
            internal_id: Some("fake-internal-id".to_string()),
            auto_stall_nudge: None,
            secret: None,
            startup_warning: None,
        }
    }

    // 실제 세션/파일을 전혀 건드리지 않는 순수 값으로 오프라인/그레이스 전이를 검증한다 — 진짜
    // 팀장을 죽여서 테스트할 수는 없으므로(그 팀장이 지금 이 작업을 시키고 있는 세션 자신이다),
    // agents 스냅샷에 절대 나타나지 않을 가짜 id를 써서 "죽은 세션"을 흉내낸다. 전역 상태(state())를
    // 건드리므로 이 테스트만 쓰는 고유 id를 써서 다른 테스트와 안 겹치게 한다.
    #[test]
    fn offline_grace_transition_with_synthetic_lead() {
        let _g = crate::board_state::test_global_lock();
        let lead_id = "test-fake-lead-offline-grace-xyz";
        let lead = fake_lead(lead_id);
        let leads = vec![lead.clone()];
        let agent_ids: HashSet<String> = HashSet::new(); // 이 팀장은 agents 스냅샷에 아예 없음
        let members: Vec<MemberRecord> = Vec::new(); // 대신 살아있는 팀원도 없음

        // 정리: 이 테스트가 남긴 상태를 항상 지운다(다른 테스트에 영향 안 주게).
        struct Cleanup(&'static str);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
                guard.lead_first_miss_at.remove(self.0);
                guard.last_known_live_lead_row.remove(self.0);
            }
        }
        let _cleanup = Cleanup(lead_id);
        {
            let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
            guard.lead_first_miss_at.remove(lead_id);
            guard.last_known_live_lead_row.remove(lead_id);
        }

        // 1) 처음 못 잡힘 — 아직 오프라인 확정 전(유예 구간), 그레이스 캐시도 없고 팀원도 없으니
        //    graceRows에도 안 잡혀야 한다(= "다음 폴링까지 조용히 건너뛴다").
        let offline1 = compute_offline_leads(&leads, &agent_ids, 1_000, 5_000, &members);
        assert!(offline1.is_empty(), "첫 미스는 아직 오프라인 확정이면 안 된다");
        let grace1 = build_grace_rows(&leads, &agent_ids, &offline1, &members);
        assert!(grace1.is_empty(), "캐시도 팀원도 없으면 그레이스 카드도 없어야 한다");

        // 2) 유예 시간이 지나면 오프라인 확정.
        let offline2 = compute_offline_leads(&leads, &agent_ids, 10_000, 5_000, &members);
        assert_eq!(offline2.len(), 1);
        assert_eq!(offline2[0].id, lead_id);
        let offline_rows = build_offline_rows(&offline2);
        assert_eq!(offline_rows.len(), 1);
        assert!(offline_rows[0].offline, "오프라인 확정 카드는 offline:true여야 한다");
        assert_eq!(offline_rows[0].label.as_deref(), Some("가짜 팀장"));
        assert_eq!(offline_rows[0].agent.id.as_deref(), Some(lead_id));

        // 3) 다시 살아있는 것으로 잡히면(agent_ids에 포함) 기록이 지워지고 더 이상 오프라인이
        //    아니어야 한다.
        let agent_ids_alive: HashSet<String> = HashSet::from([lead_id.to_string()]);
        let offline3 = compute_offline_leads(&leads, &agent_ids_alive, 20_000, 5_000, &members);
        assert!(offline3.is_empty(), "다시 살아있으면 오프라인 목록에서 빠져야 한다");
    }

    // buildGraceRows가 lastKnownLiveLeadRow 캐시를 우선 재사용하는지 — 팀장이 stop→resume
    // 재기동 중이라 agents 스냅샷에 잠깐 안 잡혀도, 직전에 살아있었을 때의 카드를 그대로
    // 돌려줘야 대화창이 순간적으로 사라지지 않는다(main.ts 주석 참고).
    #[test]
    fn grace_rows_reuse_last_known_live_snapshot() {
        let _g = crate::board_state::test_global_lock();
        let lead_id = "test-fake-lead-grace-cache-xyz";
        let lead = fake_lead(lead_id);
        let leads = vec![lead.clone()];
        let agent_ids: HashSet<String> = HashSet::new();
        let members: Vec<MemberRecord> = Vec::new();

        struct Cleanup(&'static str);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
                guard.lead_first_miss_at.remove(self.0);
                guard.last_known_live_lead_row.remove(self.0);
            }
        }
        let _cleanup = Cleanup(lead_id);

        let cached_row = build_lead_record_row(&lead, false);
        {
            let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
            guard.last_known_live_lead_row.insert(lead_id.to_string(), cached_row.clone());
        }

        let offline_leads = compute_offline_leads(&leads, &agent_ids, 1_000, 999_999_999, &members);
        assert!(offline_leads.is_empty(), "유예 시간이 크므로 아직 오프라인이 아니어야 한다");
        let grace_rows = build_grace_rows(&leads, &agent_ids, &offline_leads, &members);
        assert_eq!(grace_rows.len(), 1);
        assert!(!grace_rows[0].offline, "그레이스 카드는 offline:false로 보여야 한다");
        assert_eq!(grace_rows[0].agent.id, cached_row.agent.id);
    }

    // compute_unapproved_dirs와 failed_launch_dirs()는 프로세스 전체가 같이 쓰는 전역 상태다. 시험들이 병렬로 돌면서 서로의 전역 항목을 보고
    // 결과가 달라지던 간헐 실패(시험 격리 결함 — 실제 앱 동작의 결함은 아니다)를 막으려고, 이 전역을 건드리거나 전체 결과를 단정하는 시험은 이 잠금으로 한 번에 하나씩 돈다.
    fn global_state_lock() -> std::sync::MutexGuard<'static, ()> {
        crate::board_state::test_global_lock()
    }

    /// 시험용 판단 함수: "xyz"가 들어간 가짜 경로는 승인이 안 된 것으로, 나머지는 승인된 것으로 본다(실제 ~/.claude.json과 무관).
    fn fake_not_ready(dir: &str) -> crate::claude_readiness::Readiness {
        if dir.contains("xyz") {
            crate::claude_readiness::Readiness { ready: false, reason: Some("시험: 승인 안 됨".to_string()) }
        } else {
            crate::claude_readiness::Readiness { ready: true, reason: None }
        }
    }

    // compute_unapproved_dirs — claude 최초 실행 승인이 안 된(실제로 ~/.claude.json에 등록됐을 리
    // 없는 가짜 경로) targetDir/approvedMembers를 걸러내는지, 같은 경로가 여러 번 나와도 중복
    // 없이 한 번만 잡히는지.
    #[test]
    fn compute_unapproved_dirs_flags_never_trusted_dirs_without_duplicates() {
        let _g = global_state_lock();
        let mut lead = fake_lead("test-fake-lead-unapproved-dirs-xyz");
        lead.target_dir = "C:\\definitely-not-trusted-dir-xyz".to_string();
        lead.approved_members = vec!["C:\\definitely-not-trusted-dir-xyz".to_string(), "C:\\another-untrusted-dir-xyz".to_string()];
        let leads = vec![lead];

        let result = compute_unapproved_dirs_with(&leads, &fake_not_ready);
        // 전역에 다른 곳이 기억해 둔 폴더가 섞여 있어도 이 시험이 보는 두 폴더만 센다: 각각 정확히 한 번(중복 없음)이어야 한다
        for d in ["C:\\definitely-not-trusted-dir-xyz", "C:\\another-untrusted-dir-xyz"] {
            assert_eq!(result.iter().filter(|r| r.dir == d).count(), 1, "{d}는 중복 없이 한 번만 잡혀야 한다: {result:?}");
        }
        assert!(result.iter().any(|r| r.dir == "C:\\definitely-not-trusted-dir-xyz"));
        assert!(result.iter().any(|r| r.dir == "C:\\another-untrusted-dir-xyz"));
        assert!(result.iter().all(|r| !r.reason.is_empty()));
    }

    // 팀장 시작이 승인 미완료로 실패하면 leads.json에 레코드가 없어도 그 디렉토리가 배너 후보에
    // 들어가야 한다(open-terminal-for-approval도 이 목록에 있는 디렉토리만 허용).
    #[test]
    fn compute_unapproved_dirs_includes_dir_of_failed_lead_launch_without_any_lead_record() {
        let _g = global_state_lock();
        let dir = "C:\\failed-launch-untrusted-dir-xyz";
        record_failed_launch_dir(dir);
        let result = compute_unapproved_dirs_with(&[], &fake_not_ready);
        failed_launch_dirs().lock().unwrap_or_else(|e| e.into_inner()).retain(|d| d != dir);
        assert!(result.iter().any(|r| r.dir == dir), "{result:?}");
    }

    #[test]
    fn compute_unapproved_dirs_empty_for_no_leads() {
        let _g = global_state_lock();
        // 팀장이 없으면 결과는 "실패한 시작으로 전역에 기억된 폴더"에서만 나올 수 있다 — 그 밖의 폴더가 나오면 안 된다
        let remembered: Vec<String> = failed_launch_dirs().lock().unwrap_or_else(|e| e.into_inner()).clone();
        let result = compute_unapproved_dirs_with(&[], &fake_not_ready);
        assert!(result.iter().all(|r| remembered.contains(&r.dir)), "{result:?} / 기억된 폴더 {remembered:?}");
    }

    // refresh_board_command — 죽지 않고 main.ts와 같은 네 필드(rows/requests/unapprovedDirs/
    // stallAlerts)를 채워 돌려주는지만 스모크 테스트한다(실제 값 내용은 이미 각 필드를 만드는
    // 함수들의 개별 테스트가 검증한다).
    #[tokio::test]
    async fn refresh_board_command_returns_without_hanging() {
        let _g = crate::board_state::test_global_lock();
        let result = refresh_board_command().await;
        let _ = (result.rows.len(), result.requests.len(), result.unapproved_dirs.len(), result.stall_alerts.len());
    }
}
