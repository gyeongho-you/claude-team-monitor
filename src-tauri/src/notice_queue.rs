// 서브청크 δ(TAURI_NOTICE_QUEUE_DESIGN.md §2, 이 설계 문서가 다루는 마지막 서브청크) — 알림 큐
// (queueLeadNotice/deliverPendingNotices/combinePendingNoticeMessages/migratePendingNotices/
// cancelQueuedNotice/notifyLeadsOfFinishedMembers/isLeadTooBusyToInterrupt)와 그걸 소비하는
// IPC(send-to-lead/launch-member/stop-background-session/approve-request/deny-request/
// restart-lead/end-lead-work/cancel-queued-message/get-pending-notice-ids)의 포팅.
//
// 포함 사고: C-1~C-2(단, C-2의 buildSessionRowsChain은 α에서 이미 포팅됨 — live_rows.rs의
// session_rows_lock을 그대로 쓴다), D-1~D-10.
//
// 필수 재사용: α의 queue_lead_operation(concurrency.rs), β의 resume_lead/with_leads_lock/
// stop_session(resume.rs/session_registry.rs), γ의 launch_member/restart_lead/end_lead_work
// (lead_lifecycle.rs). 이 파일은 이들을 그대로 호출만 하고 새로운 동시성 primitive를 발명하지
// 않는다 — 단 하나 예외가 아래 with_pending_notices_lock인데, 이건 leads.json 전용
// with_leads_lock(session_registry.rs)을 pendingNotices.json에 맞게 복제한 것이지(β 리뷰가
// 지적한 leads.json lost update와 같은 클래스의 문제가 재발하면 안 된다는 지시), 새로운 설계가
// 아니다.

use crate::agents_json::{fetch_agents_typed_async, get_status, AgentEntry};
use crate::board_state::{is_attach_terminal_open_for, state};
use crate::concurrency::queue_lead_operation;
use crate::json_file::write_json_file_atomic;
use crate::live_rows::SessionRow;
use crate::logging::log_critical;
use crate::long_prompt_guard::resolve_long_prompt;
use crate::member_requests::{read_request_in, write_request_decision_in, MemberRequest};
use crate::paths::pending_notices_path;
use crate::resume::resume_lead;
use crate::session_registry::{load_leads, load_leads_from, update_leads_required_at, LeadRecord};
use crate::timing::{now_ms, MAX_NOTICE_DELIVERY_ATTEMPTS};
use crate::usage_limits::FinishNotice;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use tokio::sync::Mutex as AsyncMutex;

// ---------------------------------------------------------------------------------------------
// PendingNotice(main.ts:347) — origin은 이 알림이 사용자가 직접 보낸 채팅 메시지인지('user',
// send-to-lead 경로)인지, 시스템이 자동으로 만든 알림인지('system', 팀원 완료 알림 등)를 구분한다
// (D-1). attempts는 deliverPendingNotices가 배달(resumeLead)을 시도했다가 실패해서 큐에 되돌린
// 횟수(D-9 회로차단기의 근거값).
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NoticeOrigin {
    User,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingNotice {
    pub id: String,
    #[serde(rename = "leadInternalId")]
    pub lead_internal_id: String,
    pub message: String,
    #[serde(rename = "createdAt")]
    pub created_at: i64,
    pub origin: NoticeOrigin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<i64>,
    /// 팀장이 꺼져 있어도 깨워서 전달한다. 바로 깨워 전달했을 메시지(승인 결과 등)를 일시정지 때문에 대신 쌓아 둔 경우에만 켠다.
    #[serde(rename = "wakeOffline", default, skip_serializing_if = "std::ops::Not::not")]
    pub wake_offline: bool,
}

// ---------------------------------------------------------------------------------------------
// migratePendingNotices(main.ts:746-781) — D-10. origin 분리 리팩터 이전에 만들어진 구버전 항목은
// leadInternalId 대신 leadId(짧은 id)만 있고 origin 필드가 아예 없다. 매 로드마다 이 마이그레이션을
// 거친다(loadLeads의 internalId 백필과 같은 패턴).
//
// main.ts 대비 고친 점(버그 수정): main.ts의 migratePendingNotices는 재구성한 객체 리터럴에
// item.attempts를 옮기지 않는다 — 그 결과 로드할 때마다(다음 폴링마다) attempts가 무조건 0으로
// 리셋되어, D-9 회로차단기(MAX_NOTICE_DELIVERY_ATTEMPTS)가 attemptsSoFar를 항상 0으로만 보고
// 실질적으로 절대 작동하지 않는다(설계 문서가 D-9를 명시적으로 "반드시 재현" 대상으로 지정하고
// "상한 도달 후 정확히 멈추는지" 검증까지 요구한 것과 정면으로 모순된다 — 단순히 필드 하나를
// 객체 리터럴에서 빠뜨린 누락으로 보고, 포팅 시 attempts를 그대로 보존하도록 고쳤다). 아래
// migrate_pending_notices_preserves_attempts... 테스트가 이 보존을 검증한다.
// ---------------------------------------------------------------------------------------------

pub(crate) fn migrate_pending_notices(raw: Vec<serde_json::Value>, leads: &[LeadRecord]) -> (Vec<PendingNotice>, bool) {
    let mut notices = Vec::new();
    let mut dirty = false;
    for item in raw {
        let Some(obj) = item.as_object() else {
            dirty = true;
            continue;
        };
        let mut lead_internal_id = obj.get("leadInternalId").and_then(|v| v.as_str()).map(str::to_string);
        if lead_internal_id.is_none() {
            if let Some(lead_id) = obj.get("leadId").and_then(|v| v.as_str()) {
                match leads.iter().find(|l| l.id == lead_id) {
                    Some(lead) => {
                        lead_internal_id = lead.internal_id.clone();
                        dirty = true;
                    }
                    None => {
                        // 이미 사라진(재시작 등으로 짧은 id가 바뀌었거나 완전히 없어진) 팀장이면
                        // 더 전달할 대상이 없다 — 계속 들고 있어봐야 영원히 배달 못 된다.
                        dirty = true;
                        continue;
                    }
                }
            }
        }
        let Some(lead_internal_id) = lead_internal_id else {
            dirty = true; // 둘 다 없으면(알 수 없는 포맷) 버린다
            continue;
        };
        let message = obj.get("message").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let origin = match obj.get("origin").and_then(|v| v.as_str()) {
            Some("user") => NoticeOrigin::User,
            Some("system") => NoticeOrigin::System,
            _ => {
                dirty = true;
                // origin이 없던 구버전 항목은 문구로 추론한다(isAutoInjectedPrompt와 같은 판별).
                if message.starts_with("[알림]") || message.contains("<task-notification>") {
                    NoticeOrigin::System
                } else {
                    NoticeOrigin::User
                }
            }
        };
        let id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| format!("notice-{}-{}", now_ms(), uuid::Uuid::new_v4().simple()));
        let created_at = obj.get("createdAt").and_then(|v| v.as_i64()).unwrap_or_else(now_ms);
        let attempts = obj.get("attempts").and_then(|v| v.as_i64());
        let wake_offline = obj.get("wakeOffline").and_then(|v| v.as_bool()).unwrap_or(false);
        notices.push(PendingNotice { id, lead_internal_id, message, created_at, origin, attempts, wake_offline });
    }
    (notices, dirty)
}

fn read_raw_notices_from(path: &Path) -> Vec<serde_json::Value> {
    // 읽기 실패 시 이 파일은 덮어쓰지 않게 표시되고(json_file), 해석 못 하는 내용은 지우기 전에 백업한다 — 대기 중인 알림이 통째로 사라지지 않게.
    let Some(raw) = crate::json_file::read_json_text_guarded(path) else { return Vec::new() };
    match serde_json::from_str::<serde_json::Value>(&raw) {
        Ok(serde_json::Value::Array(items)) => items,
        _ => {
            crate::json_file::backup_corrupt_json(path, &raw);
            Vec::new()
        }
    }
}

// loadPendingNotices(main.ts:783-790)와 동일한 관례 — load_leads_from(session_registry.rs)이
// internalId 백필을 락 없이 즉시 저장하는 것과 같은 이유로, 마이그레이션 저장도 락을 거치지 않는다
// (이 함수 자체가 이미 with_pending_notices_lock_at의 "읽기" 단계로 재사용되므로, 여기서 락을 다시
// 잡으면 데드락이 된다).
pub(crate) fn load_pending_notices_from(path: &Path) -> Vec<PendingNotice> {
    let raw = read_raw_notices_from(path);
    let leads = load_leads();
    let (notices, dirty) = migrate_pending_notices(raw, &leads);
    if dirty {
        save_pending_notices_to(path, &notices);
    }
    notices
}

/// loadPendingNotices(main.ts)와 동일 — 읽기 전용 호출부(get-pending-notice-ids 등)는 락 없이
/// 이 함수를 직접 쓴다(load_leads()가 읽기 전용 호출부에서 락 없이 쓰이는 것과 같은 판단).
pub fn load_pending_notices() -> Vec<PendingNotice> {
    load_pending_notices_from(&pending_notices_path())
}

fn save_pending_notices_to(path: &Path, notices: &[PendingNotice]) {
    if let Err(e) = write_json_file_atomic(path, &notices) {
        eprintln!("[save_pending_notices] pendingNotices.json 저장 실패: {e}");
    }
}

// ---------------------------------------------------------------------------------------------
// pendingNotices.json 전용 전역 락 — with_leads_lock(session_registry.rs)과 정확히 같은 이유·
// 같은 구조. β 리뷰에서 leads.json에 대해 실측 재현된 lost update(서로 다른 internalId를 향한
// 쓰기가 각자 "쓰기 직전 재조회" 사이클을 밟다가 겹치면 한쪽이 사라짐)와 같은 클래스의 문제가
// pendingNotices.json에도 그대로 재발할 수 있다 — send-to-lead(사용자 메시지 큐잉)와
// deliverPendingNotices(배달 실패 시 requeue)가 서로 다른 internalId를 향해 동시에 이 파일을
// 읽고-고치고-쓸 수 있기 때문이다(queue_lead_operation은 internalId별로만 직렬화하므로 서로 다른
// 팀장을 향한 큐 조작끼리는 이 락 없이는 전혀 직렬화되지 않는다).
// ---------------------------------------------------------------------------------------------

fn pending_notices_lock() -> &'static AsyncMutex<()> {
    static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| AsyncMutex::new(()))
}

// deliver_pending_notices(및 이걸 부르는 live_rows.rs의 폴링 배선)는 cargo test 중에는
// #[cfg(not(test))]로 아예 컴파일되지 않는다(이 저장소가 지금 실제 팀장/팀원 세션으로 운영 중이라,
// 테스트가 실제 leads.json/pendingNotices.json에 resume_lead까지 걸면 위험하다 — live_rows.rs의
// 해당 cfg 게이트 주석 참고). 그래서 test 빌드에서는 이 함수와, 오직 이 함수만 부르는
// with_pending_notices_lock/real_delivery_ports가 도달 불가능(dead_code)해진다 — 프로덕션
// 빌드에서는 셋 다 실제로 쓰이므로 test cfg에서만 경고를 죽인다.
#[cfg_attr(test, allow(dead_code))]
pub async fn with_pending_notices_lock<F, R>(mutate: F) -> R
where
    F: FnOnce(&mut Vec<PendingNotice>) -> (bool, R),
{
    with_pending_notices_lock_at(&pending_notices_path(), pending_notices_lock(), mutate).await
}

pub(crate) async fn with_pending_notices_lock_at<F, R>(path: &Path, lock: &AsyncMutex<()>, mutate: F) -> R
where
    F: FnOnce(&mut Vec<PendingNotice>) -> (bool, R),
{
    let _guard = lock.lock().await;
    let mut notices = load_pending_notices_from(path);
    let (dirty, result) = mutate(&mut notices);
    if dirty {
        save_pending_notices_to(path, &notices);
    }
    result
}

// ---------------------------------------------------------------------------------------------
// queueLeadNotice/cancelQueuedNotice(main.ts:822-847)
// ---------------------------------------------------------------------------------------------

pub(crate) async fn queue_lead_notice_at(
    path: &Path,
    lock: &AsyncMutex<()>,
    lead_internal_id: &str,
    message: &str,
    origin: NoticeOrigin,
) -> String {
    let id = format!("notice-{}-{}", now_ms(), uuid::Uuid::new_v4().simple());
    let notice = PendingNotice {
        id: id.clone(),
        lead_internal_id: lead_internal_id.to_string(),
        message: message.to_string(),
        created_at: now_ms(),
        origin,
        attempts: None,
        wake_offline: false,
    };
    with_pending_notices_lock_at(path, lock, move |notices| {
        notices.push(notice);
        (true, ())
    })
    .await;
    id
}

/// 같은 팀장에게 대기 중인 알림 중 message가 marker로 시작하는 것을 지우고 새 알림을 넣는다 — "최신 상태 전체를 알려 주는" 종류의 알림(팀원 템플릿
/// 안내 등)이 여러 번 쌓여 낡은 안내가 함께 배달되는 걸 막는다.
pub(crate) async fn queue_replacing_notice_at(
    path: &Path,
    lock: &AsyncMutex<()>,
    lead_internal_id: &str,
    marker: &str,
    message: &str,
    origin: NoticeOrigin,
) -> String {
    let id = format!("notice-{}-{}", now_ms(), uuid::Uuid::new_v4().simple());
    let notice = PendingNotice {
        id: id.clone(),
        lead_internal_id: lead_internal_id.to_string(),
        message: message.to_string(),
        created_at: now_ms(),
        origin,
        attempts: None,
        wake_offline: false,
    };
    let (lead, marker) = (lead_internal_id.to_string(), marker.to_string());
    with_pending_notices_lock_at(path, lock, move |notices| {
        notices.retain(|n| !(n.lead_internal_id == lead && n.message.starts_with(&marker)));
        notices.push(notice);
        (true, ())
    })
    .await;
    id
}

pub async fn queue_replacing_notice(lead_internal_id: &str, marker: &str, message: &str, origin: NoticeOrigin) -> String {
    queue_replacing_notice_at(&pending_notices_path(), pending_notices_lock(), lead_internal_id, marker, message, origin).await
}

/// queueLeadNotice(main.ts)와 동일 — 생성한 알림의 id를 반환한다.
pub async fn queue_lead_notice(lead_internal_id: &str, message: &str, origin: NoticeOrigin) -> String {
    queue_lead_notice_at(&pending_notices_path(), pending_notices_lock(), lead_internal_id, message, origin).await
}

/// 일시정지가 풀리면 팀장이 꺼져 있어도 깨워서 전달할 알림을 쌓는다.
pub async fn queue_waking_notice(lead_internal_id: &str, message: &str, origin: NoticeOrigin) -> String {
    queue_waking_notice_at(&pending_notices_path(), pending_notices_lock(), lead_internal_id, message, origin).await
}

async fn queue_waking_notice_at(path: &Path, lock: &AsyncMutex<()>, lead_internal_id: &str, message: &str, origin: NoticeOrigin) -> String {
    let id = queue_lead_notice_at(path, lock, lead_internal_id, message, origin).await;
    with_pending_notices_lock_at(path, lock, |notices| {
        let found = notices.iter_mut().find(|n| n.id == id);
        (found.map(|n| n.wake_offline = true).is_some(), ())
    })
    .await;
    id
}

/// 사용자가 팀장을 직접 끝냈다 — 쌓인 알림은 남기되 그 때문에 다시 깨우지는 않는다.
pub async fn keep_asleep(lead_internal_id: &str) {
    keep_asleep_at(&pending_notices_path(), pending_notices_lock(), lead_internal_id).await;
}

async fn keep_asleep_at(path: &Path, lock: &AsyncMutex<()>, lead_internal_id: &str) {
    with_pending_notices_lock_at(path, lock, |notices| {
        let mut dirty = false;
        for n in notices.iter_mut().filter(|n| n.lead_internal_id == lead_internal_id && n.wake_offline) {
            n.wake_offline = false;
            dirty = true;
        }
        (dirty, ())
    })
    .await;
}

pub(crate) async fn cancel_queued_notice_at(
    path: &Path,
    lock: &AsyncMutex<()>,
    lead_internal_id: Option<String>,
    notice_id: &str,
) -> bool {
    with_pending_notices_lock_at(path, lock, move |notices| {
        let before = notices.len();
        notices.retain(|n| {
            if n.id != notice_id {
                return true;
            }
            match &lead_internal_id {
                // 짧은 id로 못 찾았더라도(재시작 등으로 드리프트) noticeId 자체가 전역적으로
                // 고유하므로 사용자가 화면에서 보고 누른 항목은 항상 취소돼야 한다(main.ts 주석과
                // 동일) — 그래서 lead_internal_id가 None이면 id 일치만으로 제거한다.
                Some(iid) if &n.lead_internal_id != iid => true,
                _ => false,
            }
        });
        let changed = notices.len() != before;
        (changed, changed)
    })
    .await
}

/// cancelQueuedNotice(main.ts)와 동일 — 렌더러는 짧은 id만 알고 있으므로 internalId로 변환해서
/// 대조한다. 이미 전달됐거나 이미 취소돼서 못 찾으면 false.
pub async fn cancel_queued_notice(lead_short_id: &str, notice_id: &str) -> bool {
    let lead_internal_id = load_leads().into_iter().find(|l| l.id == lead_short_id).and_then(|l| l.internal_id);
    cancel_queued_notice_at(&pending_notices_path(), pending_notices_lock(), lead_internal_id, notice_id).await
}

// ---------------------------------------------------------------------------------------------
// combinePendingNoticeMessages(main.ts:1164-1168)
// ---------------------------------------------------------------------------------------------

pub(crate) fn combine_pending_notice_messages(notices: &[PendingNotice]) -> String {
    if notices.len() == 1 {
        return notices[0].message.clone();
    }
    let lines: Vec<String> = notices.iter().enumerate().map(|(i, n)| format!("{}) {}", i + 1, n.message)).collect();
    format!("[대기 중이던 메시지 {}건을 순서대로 전달합니다]\n\n{}", notices.len(), lines.join("\n\n"))
}

// ---------------------------------------------------------------------------------------------
// isLeadTooBusyToInterrupt(main.ts:209-211) — D-3/D-4/D-5. getStatus()만 본다(state 필드는
// 절대 보지 않는다 — 한번 고쳤다가 되돌린 이력이 있는 코드다, main.ts 주석 참고: state==='working'을
// 바쁨 신호로 쓰면 끝났는데도 계속 working으로 고정된 세션(d53632df 실사용 확인)의 큐 메시지가
// 영원히 배달 안 되는, 원래 막으려던 포크 사고보다 더 나쁜 결과로 이어진다). waitingFor==='input
// needed'(AskUserQuestion으로 멈춘 상태, D-5)도 같이 막는다 — 자동 배달이 stop→resume을 걸면
// 선택지가 declined 처리된다.
// ---------------------------------------------------------------------------------------------

pub fn is_lead_too_busy_to_interrupt(agent: &AgentEntry) -> bool {
    get_status(agent.status.as_deref(), agent.state.as_deref()) == "busy" || agent.waiting_for.as_deref() == Some("input needed")
}

// ---------------------------------------------------------------------------------------------
// notifyLeadsOfFinishedMembers(main.ts:923-941) — 팀원이 busy → idle/done으로 바뀌는 순간을
// 감지해서 팀장 큐에 확인 알림을 쌓는다. board_state의 last_member_status 맵으로 "마지막으로 본
// 상태"를 기억한다(main.ts의 lastMemberStatus 모듈 스코프 Map과 동일 — 키는 세션이 아니라 짧은
// id다, main.ts 원본 그대로).
//
// compute_finished_member_notifications는 판정+맵 갱신을 하나의 짧은 락 안에서 원자적으로 끝내는
// 순수(디스크 I/O 없는) 부분이다 — 두 폴링(또는 즉시 새로고침과 겹친 폴링)의 notify 호출이 거의
// 동시에 같은 팀원 행을 보게 되더라도, "상태 비교"와 "맵 갱신"이 한 번의 락 안에서 함께 일어나므로
// 어느 한쪽만 전이를 감지하고 맵을 갱신하며, 다른 한쪽은 이미 갱신된 값을 보고 전이가 아니라고
// 판단한다(중복 알림 방지). 실제 큐잉(queue_lead_notice, 파일 I/O + 락)은 이 맵 락을 놓은 뒤에
// 한다 — 파일 I/O를 board_state의 std::sync::Mutex 밑에서 하지 않기 위함.
// ---------------------------------------------------------------------------------------------

pub(crate) fn compute_finished_member_notifications(live_rows: &[SessionRow], leads: &[LeadRecord]) -> Vec<(String, String)> {
    compute_finished_with(live_rows, leads, &crate::usage_guard::finish_notice)
}

fn compute_finished_with(live_rows: &[SessionRow], leads: &[LeadRecord], finish_notice: &dyn Fn(&str) -> FinishNotice) -> Vec<(String, String)> {
    let mut to_notify: Vec<(String, String)> = Vec::new();
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    for row in live_rows.iter().filter(|r| !r.is_lead) {
        let Some(id) = row.agent.id.clone() else { continue };
        let status = get_status(row.agent.status.as_deref(), row.agent.state.as_deref());
        let prev = guard.last_member_status.get(&id).cloned();
        let finished = prev.as_deref() == Some("busy") && !status.is_empty() && status != "busy";
        // 사용 한도 때문에 정리하고 멈춘 팀원은 일을 끝낸 것이 아니다.
        let notice = if finished { finish_notice(&id) } else { FinishNotice::Skip };
        if notice == FinishNotice::Later {
            continue; // 마지막 상태를 그대로 두어 다음 폴링에서 다시 판단한다
        }
        if notice == FinishNotice::Send {
            if let Some(lead_short_id) = &row.lead_id {
                if let Some(lead_rec) = leads.iter().find(|l| &l.id == lead_short_id) {
                    if let Some(internal_id) = lead_rec.internal_id.clone() {
                        let role_part = row.role.as_deref().map(|r| format!(", 역할: {r}")).unwrap_or_default();
                        let message = format!(
                            "[알림] 팀원 {id}({}{role_part})가 작업을 마친 것 같습니다(상태: {status}). stop→resume으로 \"방금 한 작업을 한국어로 짧게 요약해줘\"처럼 확인하고, 결과를 파악해서 필요하면 최종 보고에 반영하세요.",
                            row.agent.cwd
                        );
                        to_notify.push((internal_id, message));
                    }
                }
            }
        }
        if !status.is_empty() {
            guard.last_member_status.insert(id, status);
        }
    }
    to_notify
}

async fn notify_leads_of_finished_members_with_queue<F, Fut>(live_rows: &[SessionRow], leads: &[LeadRecord], queue: F)
where
    F: Fn(String, String) -> Fut,
    Fut: Future<Output = String>,
{
    let to_notify = compute_finished_member_notifications(live_rows, leads);
    for (internal_id, message) in to_notify {
        queue(internal_id, message).await;
    }
}

/// notifyLeadsOfFinishedMembers(main.ts)와 동일. live_rows.rs의 #[cfg(not(test))] 폴링 배선에서만
/// 실제로 호출된다(위 with_pending_notices_lock 주석과 같은 이유로 test cfg에선 dead_code 경고를
/// 죽인다 — 이 함수 자체의 로직은 notify_leads_of_finished_members_with_queue/
/// compute_finished_member_notifications 테스트가 이미 커버한다).
#[cfg_attr(test, allow(dead_code))]
pub async fn notify_leads_of_finished_members(live_rows: &[SessionRow], leads: &[LeadRecord]) {
    notify_leads_of_finished_members_with_queue(live_rows, leads, |internal_id, message| async move {
        queue_lead_notice(&internal_id, &message, NoticeOrigin::System).await
    })
    .await;
}

// ---------------------------------------------------------------------------------------------
// deliverPendingNotices(main.ts:1181-1249) — 대기 중인 알림 중, 그 팀장이 지금 busy가 아니면
// stop→resume으로 실제 전달한다. leadInternalId + origin이 같은 것끼리만 하나로 합친다(D-1).
// blocked는 busy와 다르게 취급해 배달을 시도한다(D-3). attach 터미널이 열려있으면 시도 횟수를
// 소모하지 않고 이번 폴링만 건너뛴다(H-2). 상한(D-9)에 도달하면 자동 재시도를 멈추되 큐에서
// 제거하지 않는다.
//
// "실제 배달 시도"(resume, 최대 ~199초 걸릴 수 있음)를 테스트에서 실제 claude 프로세스 없이
// 결정론적으로 재현하려고(§2-δ "독립적 검증 가능성", D-6/D-9 요구사항) resume/attach 판정을
// DeliveryPorts로 추상화한다 — β의 ResumePorts와 같은 정신.
// ---------------------------------------------------------------------------------------------

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[derive(Clone)]
struct DeliveryPorts {
    // (leadInternalId, message) -> resumeLead 결과(짧은 id 또는 실패 시 None).
    resume: Arc<dyn Fn(String, String) -> BoxFuture<Option<String>> + Send + Sync>,
    // 세션 짧은 id -> attach 터미널이 열려있는지.
    is_attach_terminal_open: Arc<dyn Fn(String) -> bool + Send + Sync>,
    /// 사용 한도로 일시정지 중인가 — 그동안은 시도 횟수를 쓰지 않고 대기열에 둔다.
    is_paused: fn() -> bool,
}

/// resumeLead를 queue_lead_operation으로 감싸 호출하는 공통 진입점 — β의 resume_lead_command와
/// 정확히 같은 이중 방어(내부 job이 panic해도 이 함수 자체는 패닉하지 않고 None을 반환하고
/// app.log에 흔적을 남긴다)를 send-to-lead/approve-request/deny-request/deliverPendingNotices가
/// 각자 따로 구현하지 않고 공유한다.
async fn resume_via_queue(internal_id: String, message: String) -> Option<String> {
    let queue_key = internal_id.clone();
    let job_internal_id = internal_id.clone();
    let handle = tokio::spawn(async move { queue_lead_operation(&queue_key, move || resume_lead(job_internal_id, message)).await });
    match handle.await {
        Ok(result) => result,
        Err(join_err) => {
            log_critical(&format!(
                "[resume_via_queue] 팀장 {internal_id} resume 큐 작업이 panic했습니다(있어서는 안 되는 상황) — {join_err}"
            ));
            None
        }
    }
}

#[cfg_attr(test, allow(dead_code))]
fn real_delivery_ports() -> DeliveryPorts {
    DeliveryPorts {
        resume: Arc::new(|internal_id, message| Box::pin(resume_via_queue(internal_id, message))),
        is_attach_terminal_open: Arc::new(|id| is_attach_terminal_open_for(&id)),
        is_paused: crate::usage_guard::is_paused,
    }
}

fn group_key(n: &PendingNotice) -> String {
    let origin = match n.origin {
        NoticeOrigin::User => "user",
        NoticeOrigin::System => "system",
    };
    format!("{}|{origin}", n.lead_internal_id)
}

/// byLeadAndOrigin(main.ts) 재현 — Map 삽입 순서를 그대로 보존한다(순서가 결과에 영향을 주진
/// 않지만, main.ts의 "원래 쌓인 순서 그대로" 의도를 그대로 옮긴다).
pub(crate) fn group_by_lead_and_origin(notices: Vec<PendingNotice>) -> Vec<(String, Vec<PendingNotice>)> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<PendingNotice>> = HashMap::new();
    for n in notices {
        let key = group_key(&n);
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(n);
    }
    order.into_iter().map(|k| { let v = groups.remove(&k).unwrap_or_default(); (k, v) }).collect()
}

#[derive(Debug, PartialEq, Eq)]
enum GroupDecision {
    Deliver { internal_id: String },
    Keep, // attach 열림 / 상한 도달 / 팀장 못 찾음 또는 오프라인 / busy 중 하나
}

fn decide_group(notices: &[PendingNotice], lead_rec: Option<&LeadRecord>, live_agent: Option<&AgentEntry>, attach_open: bool) -> GroupDecision {
    if attach_open {
        return GroupDecision::Keep;
    }
    let attempts_so_far = notices.iter().map(|n| n.attempts.unwrap_or(0)).max().unwrap_or(0);
    if attempts_so_far >= MAX_NOTICE_DELIVERY_ATTEMPTS {
        return GroupDecision::Keep;
    }
    match (lead_rec, live_agent) {
        (Some(lead), Some(agent)) if !is_lead_too_busy_to_interrupt(agent) => match lead.internal_id.clone() {
            Some(internal_id) => GroupDecision::Deliver { internal_id },
            None => GroupDecision::Keep, // internalId 없는 낡은 레코드는 큐/재개 모두 못 탄다
        },
        (Some(lead), None) if notices.iter().any(|n| n.wake_offline) => lead.internal_id.clone().map_or(GroupDecision::Keep, |internal_id| GroupDecision::Deliver { internal_id }),
        _ => GroupDecision::Keep,
    }
}

type DeliveryJob = (String, String, Vec<PendingNotice>); // (leadInternalId, combinedMessage, attemptedNotices)

/// deliverPendingNotices의 "큐에서 뺄지 결정" 단계 — with_pending_notices_lock(_at) 안에서
/// 원자적으로 실행돼야 한다(디스크에서 읽은 뒤 배달 대상을 큐에서 제거하는 전체가 하나의
/// read-modify-write 사이클). attach 판정(ports.is_attach_terminal_open)까지 이 동기 함수 안에서
/// 끝낸다 — is_attach_terminal_open_for 자체는 블로킹이지만 이 락 스코프 안에서 io를 하는 건
/// with_leads_lock의 다른 호출부(예: restart_lead)도 이미 하는 것과 같은 수준이다.
fn deliver_dequeue_step(current: &mut Vec<PendingNotice>, agents: &[AgentEntry], leads: &[LeadRecord], ports: &DeliveryPorts) -> (bool, Vec<DeliveryJob>) {
    if current.is_empty() {
        return (false, Vec::new());
    }
    let original_len = current.len();
    let pending = std::mem::take(current);
    let groups = group_by_lead_and_origin(pending);

    let mut still_pending: Vec<PendingNotice> = Vec::new();
    let mut to_deliver: Vec<DeliveryJob> = Vec::new();

    for (_key, notices) in groups {
        let lead_rec = leads.iter().find(|l| l.internal_id.as_deref() == Some(notices[0].lead_internal_id.as_str()));
        let live_agent = lead_rec.and_then(|l| agents.iter().find(|a| a.id.as_deref() == Some(l.id.as_str())));
        let attach_open = live_agent.and_then(|a| a.id.clone()).map(|id| (ports.is_attach_terminal_open)(id)).unwrap_or(false);

        match decide_group(&notices, lead_rec, live_agent, attach_open) {
            GroupDecision::Deliver { internal_id } => {
                let message = combine_pending_notice_messages(&notices);
                let attempted: Vec<PendingNotice> =
                    notices.into_iter().map(|n| PendingNotice { attempts: Some(n.attempts.unwrap_or(0) + 1), ..n }).collect();
                to_deliver.push((internal_id, message, attempted));
            }
            GroupDecision::Keep => still_pending.extend(notices),
        }
    }

    *current = still_pending;
    let dirty = current.len() != original_len;
    (dirty, to_deliver)
}

/// 일시정지 때문에 보내지 않은 알림을 되돌린다. 실패가 아니므로 시도 횟수에서 뺀다.
async fn put_back_uncounted(path: &Path, lock: &AsyncMutex<()>, attempted: Vec<PendingNotice>) {
    with_pending_notices_lock_at(path, lock, |current| {
        current.extend(attempted.into_iter().map(|n| PendingNotice { attempts: n.attempts.map(|a| a - 1).filter(|a| *a > 0), ..n }));
        (true, ())
    })
    .await;
}

/// resumeLead(D-6)가 None을 반환하거나(정상 실패) 큐 작업 자체가 panic해도(resume_via_queue가
/// 흡수) 이미 큐에서 빠진 이 알림들을 다시 큐로 되돌린다. requeuePendingNotices(main.ts)와 동일한
/// "그 사이 다른 경로가 새로 쌓아뒀을 수 있는 항목을 안 덮어쓴다"는 성질을 with_pending_notices_lock
/// (extend, 덮어쓰기 아님)으로 그대로 얻는다.
async fn dispatch_delivery(path: std::path::PathBuf, lock: &'static AsyncMutex<()>, internal_id: String, message: String, attempted_notices: Vec<PendingNotice>, ports: DeliveryPorts) {
    if (ports.is_paused)() {
        return put_back_uncounted(&path, lock, attempted_notices).await;
    }
    let result = (ports.resume)(internal_id.clone(), message).await;
    if result.is_some() {
        return;
    }
    if (ports.is_paused)() {
        return put_back_uncounted(&path, lock, attempted_notices).await; // 보내는 사이 일시정지됐다
    }
    let attempts = attempted_notices.first().and_then(|n| n.attempts).unwrap_or(0);
    log_critical(&format!(
        "[deliverPendingNotices] 팀장 {internal_id} 알림 배달(resume)이 실패해 큐에 되돌립니다(시도 {attempts}/{MAX_NOTICE_DELIVERY_ATTEMPTS})."
    ));
    if attempts >= MAX_NOTICE_DELIVERY_ATTEMPTS {
        log_critical(&format!(
            "[deliverPendingNotices] 팀장 {internal_id} 알림이 {MAX_NOTICE_DELIVERY_ATTEMPTS}회 연속 실패해 자동 재시도를 멈춥니다 — 채팅창에서 직접 취소하거나 다시 보내야 합니다."
        ));
    }
    with_pending_notices_lock_at(&path, lock, |current| {
        current.extend(attempted_notices);
        (true, ())
    })
    .await;
}

// ---------------------------------------------------------------------------------------------
// 일하는 중(busy)인 팀장에게는 대기열에 쌓지 않고, 터미널에서 일하는 도중에 입력하는 것처럼 정지 없이 바로 끼워 넣는다.
// 실측(2026-10-22, 시험 세션): 데몬 제어 소켓의 reply 명령으로 보내면 진행 중인 도구 호출이 끝난 다음 단계에서 세션이 메시지를
// 받고, 하던 작업을 끝까지 이어가면서 반영한다(추가 요청은 마지막 답에 반영, "남은 호출은 다른 주소로" 같은 방식 변경도 남은
// 단계에 반영). 배경(디자인 팀장): 개발 서버 같은 백그라운드 명령이 남아 busy가 안 풀리면 대기열 메시지가 36분째 안 갔고,
// 대안인 stop→resume은 프로세스를 죽이진 않지만(실측) 깨어난 세션이 그 작업을 추적하지 못한다. 전달에 실패하면(내부
// 프로토콜이라 버전이 바뀌면 거절될 수 있다) 기존 동작(대기열 → 한가해지면 stop→resume 전달, 횟수 상한까지 재시도)으로 되돌아간다.
// ---------------------------------------------------------------------------------------------

/// 정지 없이 reply로 바로 전달할 수 있는 팀장인가 — 살아있는 세션이 일하는 중(busy)이거나 쉬는 중이다. get_status는 state가 done이면 status가
/// idle이어도 "done"을 돌려주므로(일을 마치고 쉬는 팀장이 바로 이 경우) idle과 done 모두 쉬는 중이다 — 처음엔 done을 빠뜨려서 쉬는 팀장은
/// reply를 시도조차 못 하고 예전의 정지→재개로 가는 버그가 있었다. 권한 확인 등으로 멈춘 상태(blocked)와 AskUserQuestion으로 멈춘 상태
/// (input needed)는 제외한다 — 기존 처리(깨워서 풀기)를 그대로 둔다. 쉬는 중에도 reply가 되는 것은 시험으로 확인했다(터미널이 붙은 채로도
/// 정상 전달, 세션 복사본도 안 생김).
pub(crate) fn can_reply_directly(agent: &AgentEntry) -> bool {
    matches!(get_status(agent.status.as_deref(), agent.state.as_deref()).as_str(), "busy" | "idle" | "done") && agent.waiting_for.as_deref() != Some("input needed")
}

type ReplyJob = (String, String, Vec<PendingNotice>); // (leadShortId, combinedMessage, attemptedNotices)

/// 대기열에서 "백그라운드 전용 팀장 앞으로 쌓인 알림"을 빼서 reply로 보낼 작업으로 만든다. with_pending_notices_lock 안에서
/// 실행돼야 한다. 순수 판정 부분(팀장/attach/횟수 조건)은 클로저로 받아 디스크·프로세스 없이 테스트한다.
pub(crate) fn reply_dequeue_step(
    current: &mut Vec<PendingNotice>,
    agents: &[AgentEntry],
    leads: &[LeadRecord],
    is_background_only: &dyn Fn(&AgentEntry) -> bool,
    attach_open: &dyn Fn(&str) -> bool,
) -> (bool, Vec<ReplyJob>) {
    if current.is_empty() {
        return (false, Vec::new());
    }
    let original_len = current.len();
    let mut still_pending: Vec<PendingNotice> = Vec::new();
    let mut jobs: Vec<ReplyJob> = Vec::new();
    for (_key, notices) in group_by_lead_and_origin(std::mem::take(current)) {
        let lead_rec = leads.iter().find(|l| l.internal_id.as_deref() == Some(notices[0].lead_internal_id.as_str()));
        let live_agent = lead_rec.and_then(|l| agents.iter().find(|a| a.id.as_deref() == Some(l.id.as_str())));
        let attempts_so_far = notices.iter().map(|n| n.attempts.unwrap_or(0)).max().unwrap_or(0);
        match (lead_rec, live_agent) {
            (Some(lead), Some(agent))
                if attempts_so_far < MAX_NOTICE_DELIVERY_ATTEMPTS && is_background_only(agent) && !attach_open(lead.id.as_str()) =>
            {
                let message = combine_pending_notice_messages(&notices);
                let attempted: Vec<PendingNotice> =
                    notices.into_iter().map(|n| PendingNotice { attempts: Some(n.attempts.unwrap_or(0) + 1), ..n }).collect();
                jobs.push((lead.id.clone(), message, attempted));
            }
            _ => still_pending.extend(notices),
        }
    }
    *current = still_pending;
    (current.len() != original_len, jobs)
}

async fn dispatch_reply(path: std::path::PathBuf, lock: &'static AsyncMutex<()>, short_id: String, message: String, attempted: Vec<PendingNotice>) {
    if crate::usage_guard::is_paused() {
        return put_back_uncounted(&path, lock, attempted).await;
    }
    // argv 한도와는 무관하지만, 앱 전체가 긴 지시문을 같은 방식(파일 안내문)으로 다루므로 화면의 전달 판정도 그대로 맞는다.
    match crate::daemon_reply::reply_to_session(&short_id, &resolve_long_prompt(&message)).await {
        Ok(()) => log_critical(&format!("[deliverPendingNotices] 팀장 {short_id}이(가) 일하는 중이라 정지 없이 대기 중이던 알림을 도중에 바로 전달했습니다.")),
        Err(e) => {
            let attempts = attempted.first().and_then(|n| n.attempts).unwrap_or(0);
            log_critical(&format!("[deliverPendingNotices] 팀장 {short_id}에 정지 없는 전달(reply)이 실패해 큐에 되돌립니다(시도 {attempts}/{MAX_NOTICE_DELIVERY_ATTEMPTS}) — {e}"));
            with_pending_notices_lock_at(&path, lock, |current| {
                current.extend(attempted);
                (true, ())
            })
            .await;
        }
    }
}

/// deliverPendingNotices(main.ts)와 동일 — 호출부(live_rows.rs의 폴링)는 이 함수를
/// fire-and-forget(tokio::spawn)으로 건다. resume 시도 자체는 최악의 경우 STOP_AND_RELAUNCH_
/// WORST_CASE_MS(~199초)까지 걸릴 수 있으므로, 이 함수를 await하는 호출부가 그만큼 막혀서는
/// 안 된다(main.ts도 이 함수를 await하지 않는다).
#[cfg_attr(test, allow(dead_code))]
pub async fn deliver_pending_notices(agents: &[AgentEntry], leads: &[LeadRecord]) {
    if crate::usage_guard::is_paused() {
        return; // 풀릴 때까지 대기열에 그대로 둔다
    }
    // 일하는 팀장 앞으로 쌓인 알림은 정지 없이 바로 끼워 넣는다(위 설명 참고) — 나머지는 아래 기존 경로.
    let reply_jobs = with_pending_notices_lock(|current| {
        // 정지·재개가 아니라 reply라서 터미널이 열려 있어도 전달한다(attach 때문에 건너뛰지 않는다) — 그래서 attach 조건은 항상 거짓.
        reply_dequeue_step(current, agents, leads, &can_reply_directly, &|_: &str| false)
    })
    .await;
    for (short_id, message, attempted) in reply_jobs {
        tokio::spawn(dispatch_reply(pending_notices_path(), pending_notices_lock(), short_id, message, attempted));
    }
    let ports = real_delivery_ports();
    let to_deliver = with_pending_notices_lock(|current| deliver_dequeue_step(current, agents, leads, &ports)).await;
    for (internal_id, message, attempted) in to_deliver {
        let ports_clone = ports.clone();
        tokio::spawn(dispatch_delivery(pending_notices_path(), pending_notices_lock(), internal_id, message, attempted, ports_clone));
    }
}

// ---------------------------------------------------------------------------------------------
// send-to-lead(main.ts:2709-2742) IPC
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum SendToLeadResult {
    NotFound,
    AttachOpen,
    Queued { id: String },
    Sent { id: String },
    Failed,
    /// 사용 한도로 일시정지 중이라 보내지 않았다
    Paused { message: String },
}

#[tauri::command]
pub async fn send_to_lead_command(lead_id: String, message: String) -> SendToLeadResult {
    let Some(lead) = load_leads().into_iter().find(|l| l.id == lead_id) else {
        return SendToLeadResult::NotFound;
    };
    if let Some(message) = crate::usage_guard::block_reason() {
        return SendToLeadResult::Paused { message };
    }
    let result = send_to_lead(lead, message).await;
    if let SendToLeadResult::Sent { id } = &result {
        // 사용자가 직접 말을 걸어 이미 깨웠다 — '모두 이어하기'가 또 깨우지 않게 한다.
        crate::usage_guard::forget(id);
    }
    result
}

async fn send_to_lead(lead: LeadRecord, message: String) -> SendToLeadResult {
    let lead_id = lead.id.clone();
    let agents = fetch_agents_typed_async().await;
    let agent = agents.iter().find(|a| a.id.as_deref() == Some(lead_id.as_str()));
    // 살아있는 팀장(일하는 중이든 쉬는 중이든)에게는 정지·대기열 없이 터미널처럼 바로 reply로 전달한다 — 일하는 중이면 하던 작업을
    // 이어가면서 반영한다(실측). 정지·재개가 아니라서 터미널(attach)이 열려 있어도 상관없다(시험: attach 상태에서도 정상 전달, 복사본
    // 없음). 그래서 예전의 "우선 전달(정지 후 전달)"과 "터미널이 열려 있으면 못 보냄"은 이 경로에선 필요 없다. 작업을 멈추고 싶으면
    // 화면의 긴급 중지를 쓴다. 실패하면 아래 기존 동작으로 이어진다.
    if agent.map(can_reply_directly).unwrap_or(false) {
        match crate::daemon_reply::reply_to_session(&lead_id, &resolve_long_prompt(&message)).await {
            Ok(()) => return SendToLeadResult::Sent { id: lead_id },
            Err(e) => log_critical(&format!("[send_to_lead] 팀장 {lead_id}에 정지 없는 전달(reply)이 실패해 기존 방식으로 처리합니다 — {e}")),
        }
    }
    if let Some(a) = agent {
        if !can_reply_directly(a) {
            log_critical(&format!(
                "[send_to_lead] 팀장 {lead_id}은(는) 상태(status={:?}, state={:?}, waitingFor={:?})가 reply 대상이 아니라 기존 방식(대기열/정지→재개)으로 처리합니다.",
                a.status, a.state, a.waiting_for
            ));
        }
    }
    // H-2: 여기부터는 stop→resume 경로다. attach 터미널이 아직 붙어있으면 stop→resume이 attach 쪽의 독립적인 재연결 시도와 경합해
    // daemon이 복사본을 만들 수 있다. 큐로 돌리지 않고(그러면 영원히 안 풀릴 수 있다) 바로 실패로 알려서 사용자가 터미널을 닫고
    // 다시 보내게 한다.
    if is_attach_terminal_open_for(&lead_id) {
        return SendToLeadResult::AttachOpen;
    }
    let Some(internal_id) = lead.internal_id.clone() else {
        return SendToLeadResult::Failed; // internalId 없는 낡은 레코드는 큐/재개 모두 못 탄다
    };
    let is_busy = agent.map(is_lead_too_busy_to_interrupt).unwrap_or(false);
    if is_busy {
        let id = queue_lead_notice(&internal_id, &message, NoticeOrigin::User).await;
        return SendToLeadResult::Queued { id };
    }
    match resume_via_queue(internal_id, message).await {
        Some(id) => SendToLeadResult::Sent { id },
        None => SendToLeadResult::Failed,
    }
}

// ---------------------------------------------------------------------------------------------
// cancel-queued-message / get-pending-notice-ids(main.ts:2745, 2784-2790) IPC
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub async fn cancel_queued_message_command(lead_id: String, notice_id: String) -> bool {
    cancel_queued_notice(&lead_id, &notice_id).await
}

#[derive(Debug, Clone, Serialize)]
pub struct PendingNoticeIdInfo {
    pub id: String,
    pub exhausted: bool,
}

#[tauri::command]
pub fn get_pending_notice_ids_command(lead_id: String) -> Vec<PendingNoticeIdInfo> {
    let Some(lead) = load_leads().into_iter().find(|l| l.id == lead_id) else { return Vec::new() };
    let Some(internal_id) = lead.internal_id else { return Vec::new() };
    load_pending_notices()
        .into_iter()
        .filter(|n| n.lead_internal_id == internal_id)
        .map(|n| PendingNoticeIdInfo { exhausted: n.attempts.unwrap_or(0) >= MAX_NOTICE_DELIVERY_ATTEMPTS, id: n.id })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// approve-request / deny-request(main.ts:2587-2632) IPC
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct RequestDecisionOutcome {
    pub decided: bool,
    pub delivered: bool,
    /// 사용 한도로 일시정지 중이라 대기열에 두었다 — 풀리면 전달된다.
    pub held: bool,
    /// 승인한 폴더가 Claude 작업폴더 신뢰 확인(최초 1회)을 아직 못 거쳤다 — 앱 승인과는 별개라, 이 상태로는 팀원 시작이 실패한다.
    #[serde(rename = "needsTrust")]
    pub needs_trust: bool,
    /// decided=false일 때의 이유 — 화면이 "승인 자체가 안 됨"과 "승인됐지만 전달만 실패"를 구분해 보여 준다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 팀장에게 보내는 승인 안내 문구. 폴더가 Claude 신뢰 확인 전이면 그 사실과 "기다리라"는 지시를 덧붙인다.
pub(crate) fn approval_message(dir: &str, needs_trust: bool) -> String {
    let base = format!("팀원 요청이 승인됐습니다 — \"{dir}\"에 팀원을 띄워도 됩니다. 이어서 진행하세요.");
    if needs_trust {
        format!(
            "{base} 단, 이 폴더는 Claude의 작업폴더 신뢰 확인(최초 1회)이 아직 안 돼 있어 지금 팀원을 띄우면 실패할 수 있습니다. 사용자가 앱의 '터미널에서 승인하기'로 확인을 마치면 앱이 알려 주니, 그때까지 다른 작업을 하거나 기다리고 같은 요청을 다시 올리지 마세요."
        )
    } else {
        base
    }
}

/// 지금 처리 중인 요청 — 승인/거부를 연달아 누르거나 두 창에서 동시에 눌러도 한 번만 처리되게 한다(결정이 파일에 기록된 뒤에는 상태 검사가 막는다).
static DECIDING_REQUESTS: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());

struct DecisionClaim(String);

impl DecisionClaim {
    fn take(request_id: &str) -> Option<Self> {
        let inserted = DECIDING_REQUESTS.lock().unwrap_or_else(|e| e.into_inner()).insert(request_id.to_string());
        inserted.then(|| Self(request_id.to_string()))
    }
}

impl Drop for DecisionClaim {
    fn drop(&mut self) {
        DECIDING_REQUESTS.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

/// 승인/거부가 바깥에 하는 일 — 시험에서 실제 claude와 실제 파일 없이 순서와 실패를 확인할 수 있게 떼어 냈다.
struct DecisionPorts {
    requests_dir: std::path::PathBuf,
    leads_path: std::path::PathBuf,
    /// 팀원 세션을 멈춘다. 이미 떠 있지 않으면 true.
    stop_member: Box<dyn Fn(String) -> BoxFuture<bool> + Send + Sync>,
    needs_trust: Box<dyn Fn(&str) -> bool + Send + Sync>,
    /// 팀장에게 결정을 전달한다(internalId, 메시지). 전달됐으면 true.
    deliver: Box<dyn Fn(String, String) -> BoxFuture<bool> + Send + Sync>,
    /// 일시정지 중이면 대기열에 두고 true, 아니면 아무것도 하지 않고 false.
    hold: Box<dyn Fn(String, String) -> BoxFuture<bool> + Send + Sync>,
}

/// 결정을 팀장에게 전달하거나, 일시정지 중이면 보류한다. (전달됨, 보류됨)
async fn tell_decision(ports: &DecisionPorts, internal_id: String, message: String) -> (bool, bool) {
    if (ports.hold)(internal_id.clone(), message.clone()).await {
        return (false, true);
    }
    let delivered = (ports.deliver)(internal_id.clone(), message.clone()).await;
    // 전달하는 사이 일시정지됐을 수 있다.
    let held = !delivered && (ports.hold)(internal_id, message).await;
    (delivered, held)
}

fn real_decision_ports() -> DecisionPorts {
    DecisionPorts {
        requests_dir: crate::paths::requests_dir(),
        leads_path: crate::paths::leads_path(),
        stop_member: Box::new(|id| {
            crate::usage_guard::forget(&id);
            Box::pin(crate::resume::ensure_stopped(id))
        }),
        needs_trust: Box::new(|dir| !crate::claude_readiness::check_directory_claude_ready(dir).ready),
        deliver: Box::new(|internal_id, message| Box::pin(async move { resume_via_queue(internal_id, message).await.is_some() })),
        hold: Box::new(|internal_id, message| {
            Box::pin(async move {
                let paused = crate::usage_guard::is_paused();
                if paused {
                    queue_waking_notice(&internal_id, &message, NoticeOrigin::System).await;
                }
                paused
            })
        }),
    }
}

/// 결정하지 못했다 — 요청은 그대로 pending이라 다시 누를 수 있다.
fn not_decided(error: impl Into<String>) -> RequestDecisionOutcome {
    RequestDecisionOutcome { decided: false, delivered: false, held: false, needs_trust: false, error: Some(error.into()) }
}

fn read_pending_request(dir: &std::path::Path, request_id: &str) -> Result<MemberRequest, RequestDecisionOutcome> {
    match read_request_in(dir, request_id) {
        None => Err(not_decided("요청 파일을 찾지 못했거나 읽지 못했습니다.")),
        Some(req) if req.status != "pending" => Err(not_decided("이미 처리된 요청입니다.")),
        Some(req) => Ok(req),
    }
}

fn find_internal_id(leads_path: &std::path::Path, short_id: &str) -> Option<String> {
    load_leads_from(leads_path).into_iter().find(|l| l.id == short_id).and_then(|l| l.internal_id)
}

#[tauri::command]
pub async fn approve_request_command(request_id: String) -> RequestDecisionOutcome {
    approve_request_with(&real_decision_ports(), &request_id).await
}

/// 순서가 중요하다: 팀장을 찾고 → 승인을 실제로 반영하고(폴더 저장 또는 팀원 종료) → 그 다음에 "승인됨"을 기록한다.
/// 예전에는 기록부터 해서, 팀장을 못 찾으면 폴더는 추가되지 않았는데 요청만 사라져 다시 승인할 수도 없었다.
async fn approve_request_with(ports: &DecisionPorts, request_id: &str) -> RequestDecisionOutcome {
    let Some(claim) = DecisionClaim::take(request_id) else {
        return not_decided("이 요청은 지금 처리하는 중입니다.");
    };
    let req = match read_pending_request(&ports.requests_dir, request_id) {
        Ok(r) => r,
        Err(outcome) => return outcome,
    };
    let Some(internal_id) = find_internal_id(&ports.leads_path, &req.team_lead_id) else {
        return not_decided(format!("요청한 팀장({})을 목록에서 찾지 못해 승인하지 않았습니다. 잠시 후 다시 누르거나, 필요 없는 요청이면 거부하세요.", req.team_lead_id));
    };

    let mut needs_trust = false;
    let message = if req.is_stop_member() {
        let member_id = req.member_id.clone().unwrap_or_default();
        if !member_id.is_empty() && !(ports.stop_member)(member_id.clone()).await {
            return not_decided("팀원 세션을 종료하지 못해 승인하지 않았습니다. 잠시 후 다시 누르세요.");
        }
        format!("팀원 종료 요청이 승인됐습니다 — \"{member_id}\" 세션을 종료했습니다. 계속 진행하세요.")
    } else {
        let dir = req.requested_dir.clone().unwrap_or_default();
        if !dir.is_empty() {
            // E-1 패턴 — leads.json 쓰기는 "쓰기 직전 재조회"를 보장하는 잠금 안에서만 한다.
            let saved = update_leads_required_at(&ports.leads_path, |leads| {
                let rec = leads.iter_mut().find(|l| l.internal_id.as_deref() == Some(internal_id.as_str()))?;
                if !rec.approved_members.contains(&dir) {
                    rec.approved_members.push(dir.clone());
                }
                Some(())
            })
            .await;
            if let Err(e) = saved {
                log_critical(&format!("[approve_request] 요청 {request_id}의 승인을 저장하지 못했습니다: {e}"));
                return not_decided(format!("승인을 저장하지 못했습니다 — {e} 잠시 후 다시 누르세요."));
            }
        }
        // 앱 승인과 Claude의 작업폴더 신뢰 확인은 별개 — 신뢰가 안 된 폴더면 팀장에게 미리 알려 같은 요청을 되풀이하지 않게 한다.
        needs_trust = !dir.is_empty() && (ports.needs_trust)(&dir);
        approval_message(&dir, needs_trust)
    };

    if write_request_decision_in(&ports.requests_dir, request_id, "approved").is_none() {
        // 반영은 됐지만 요청이 pending으로 남는다 — 다시 눌러도 같은 폴더를 두 번 넣지 않으므로 안전하다.
        return not_decided("승인 내용은 반영했지만 요청 상태를 기록하지 못했습니다. 다시 누르면 마무리됩니다.");
    }
    drop(claim); // 전달은 오래 걸릴 수 있다. 여기부터는 파일에 기록된 상태가 중복을 막는다.
    let (delivered, held) = tell_decision(ports, internal_id, message).await;
    RequestDecisionOutcome { decided: true, delivered, held, needs_trust, error: None }
}

#[tauri::command]
pub async fn deny_request_command(request_id: String) -> RequestDecisionOutcome {
    deny_request_with(&real_decision_ports(), &request_id).await
}

/// 거부는 반영할 것이 없어서 팀장을 못 찾아도 기록한다 — 안 그러면 팀장이 사라진 요청 카드를 치울 방법이 없다. 이때는 전달되지 않았다고 알린다.
async fn deny_request_with(ports: &DecisionPorts, request_id: &str) -> RequestDecisionOutcome {
    let Some(claim) = DecisionClaim::take(request_id) else {
        return not_decided("이 요청은 지금 처리하는 중입니다.");
    };
    let req = match read_pending_request(&ports.requests_dir, request_id) {
        Ok(r) => r,
        Err(outcome) => return outcome,
    };
    let internal_id = find_internal_id(&ports.leads_path, &req.team_lead_id);
    if write_request_decision_in(&ports.requests_dir, request_id, "denied").is_none() {
        return not_decided("거부를 기록하지 못했습니다. 잠시 후 다시 누르세요.");
    }
    drop(claim);
    let Some(internal_id) = internal_id else {
        return RequestDecisionOutcome { decided: true, delivered: false, held: false, needs_trust: false, error: None };
    };
    let message = if req.is_stop_member() {
        format!(
            "팀원 종료 요청이 거부됐습니다 — \"{}\"는 종료하지 말고 계속 두세요.",
            req.member_id.clone().unwrap_or_default()
        )
    } else {
        format!(
            "팀원 요청이 거부됐습니다 — \"{}\"에는 팀원을 띄우지 마세요. 다른 방법을 찾거나 사용자에게 다시 확인하세요.",
            req.requested_dir.clone().unwrap_or_default()
        )
    };
    let (delivered, held) = tell_decision(ports, internal_id, message).await;
    RequestDecisionOutcome { decided: true, delivered, held, needs_trust: false, error: None }
}

#[cfg(test)]
mod tests {
    #[test]
    fn approval_message_warns_about_untrusted_dir_only_when_needed() {
        let plain = approval_message("C:/x", false);
        assert!(plain.contains("팀원을 띄워도 됩니다"));
        assert!(!plain.contains("신뢰 확인"));
        let warned = approval_message("C:/x", true);
        assert!(warned.contains("신뢰 확인"));
        assert!(warned.contains("터미널에서 승인하기"));
        assert!(warned.starts_with(&plain));
    }

    use super::*;
    use std::time::Duration;

    fn temp_pending_notices_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("claude_team_monitor_test_pending_notices_{tag}_{}.json", uuid::Uuid::new_v4()))
    }

    #[tokio::test]
    async fn replacing_notice_keeps_only_the_latest_of_the_same_kind_per_lead() {
        let path = temp_pending_notices_path("replacing");
        let lock = AsyncMutex::new(());
        let marker = "[알림:팀원 템플릿]";
        queue_lead_notice_at(&path, &lock, "lead-a", "사용자가 보낸 일반 메시지", NoticeOrigin::User).await;
        queue_replacing_notice_at(&path, &lock, "lead-a", marker, &format!("{marker} 옛 안내"), NoticeOrigin::System).await;
        queue_replacing_notice_at(&path, &lock, "lead-b", marker, &format!("{marker} 다른 팀장 안내"), NoticeOrigin::System).await;
        queue_replacing_notice_at(&path, &lock, "lead-a", marker, &format!("{marker} 새 안내"), NoticeOrigin::System).await;
        let left = load_pending_notices_from(&path);
        let a: Vec<&str> = left.iter().filter(|n| n.lead_internal_id == "lead-a").map(|n| n.message.as_str()).collect();
        assert_eq!(a, vec!["사용자가 보낸 일반 메시지", "[알림:팀원 템플릿] 새 안내"], "같은 종류의 옛 알림만 교체되고 일반 메시지는 그대로");
        assert_eq!(left.iter().filter(|n| n.lead_internal_id == "lead-b").count(), 1, "다른 팀장의 알림은 건드리지 않는다");
        let _ = std::fs::remove_file(&path);
    }

    fn fake_lead(internal_id: &str, id: &str) -> LeadRecord {
        LeadRecord {
            id: id.to_string(),
            session_id: format!("{id}-session"),
            target_dir: "C:\\fake".to_string(),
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

    fn fake_agent(id: &str, status: &str) -> AgentEntry {
        AgentEntry {
            id: Some(id.to_string()),
            pid: None,
            cwd: "C:\\fake".to_string(),
            kind: "background".to_string(),
            started_at: None,
            session_id: format!("{id}-session"),
            name: None,
            status: Some(status.to_string()),
            state: None,
            waiting_for: None,
        }
    }

    fn fake_notice(id: &str, lead_internal_id: &str, origin: NoticeOrigin) -> PendingNotice {
        PendingNotice { id: id.to_string(), lead_internal_id: lead_internal_id.to_string(), message: format!("msg-{id}"), created_at: 1_000, origin, attempts: None, wake_offline: false }
    }

    // ------------------------------------------------------------------------------------
    // D-1: origin 분리 — 같은 팀장이어도 origin이 다르면 절대 같은 그룹으로 안 묶인다.
    // ------------------------------------------------------------------------------------

    #[test]
    fn group_by_lead_and_origin_never_merges_different_origins() {
        let notices = vec![fake_notice("1", "lead-a", NoticeOrigin::User), fake_notice("2", "lead-a", NoticeOrigin::System)];
        let groups = group_by_lead_and_origin(notices);
        assert_eq!(groups.len(), 2, "같은 팀장이어도 origin이 다르면 절대 같은 그룹으로 묶이면 안 된다(D-1)");
    }

    #[test]
    fn group_by_lead_and_origin_merges_same_lead_and_origin_preserving_order() {
        let notices = vec![fake_notice("1", "lead-a", NoticeOrigin::System), fake_notice("2", "lead-a", NoticeOrigin::System), fake_notice("3", "lead-b", NoticeOrigin::System)];
        let groups = group_by_lead_and_origin(notices);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].1.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), vec!["1", "2"]);
    }

    // ------------------------------------------------------------------------------------
    // D-3/D-4/D-5: isLeadTooBusyToInterrupt
    // ------------------------------------------------------------------------------------

    #[test]
    fn is_lead_too_busy_only_blocks_status_busy_not_state_working() {
        // D-4: state==='working'은 절대 바쁨으로 보면 안 된다(한번 고쳤다가 되돌린 이력).
        let mut agent = fake_agent("lead1", "idle");
        agent.state = Some("working".to_string());
        assert!(!is_lead_too_busy_to_interrupt(&agent), "status가 idle이면 state가 working이어도 바쁨이 아니어야 한다(D-4)");

        assert!(is_lead_too_busy_to_interrupt(&fake_agent("lead1", "busy")), "status==='busy'는 바쁨이어야 한다");
    }

    #[test]
    fn is_lead_too_busy_blocks_input_needed_regardless_of_status() {
        // D-5: waitingFor==='input needed'는 status와 무관하게 막아야 한다.
        let mut agent = fake_agent("lead1", "idle");
        agent.waiting_for = Some("input needed".to_string());
        assert!(is_lead_too_busy_to_interrupt(&agent), "waitingFor==='input needed'는 status와 무관하게 바쁨 취급해야 한다(D-5)");
    }

    #[test]
    fn is_lead_too_busy_allows_blocked_status_through() {
        // D-3: blocked는 busy와 다르게 취급 — isLeadTooBusyToInterrupt 자체는 blocked를 안 막는다
        // (blocked도 배달을 "시도"해야 하므로, resumeLead 안의 안전장치가 포크 방지를 맡는다).
        assert!(!is_lead_too_busy_to_interrupt(&fake_agent("lead1", "blocked")), "blocked는 busy와 다르게 취급해 배달을 시도해야 한다(D-3)");
    }

    // ------------------------------------------------------------------------------------
    // migrate_pending_notices — D-10 + attempts 보존(버그 수정) 검증.
    // ------------------------------------------------------------------------------------

    #[test]
    fn migrate_pending_notices_converts_legacy_lead_id_to_internal_id_and_infers_system_origin() {
        let leads = vec![fake_lead("internal-x", "short-x")];
        let raw = vec![serde_json::json!({"id":"n1","leadId":"short-x","message":"[알림] 팀원 완료","createdAt":123})];
        let (notices, dirty) = migrate_pending_notices(raw, &leads);
        assert!(dirty);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].lead_internal_id, "internal-x");
        assert_eq!(notices[0].origin, NoticeOrigin::System, "[알림] 접두어는 system으로 추론돼야 한다");
    }

    #[test]
    fn migrate_pending_notices_infers_user_origin_for_plain_messages() {
        let leads = vec![fake_lead("internal-x", "short-x")];
        let raw = vec![serde_json::json!({"id":"n1","leadId":"short-x","message":"그냥 채팅 메시지","createdAt":123})];
        let (notices, _dirty) = migrate_pending_notices(raw, &leads);
        assert_eq!(notices[0].origin, NoticeOrigin::User);
    }

    #[test]
    fn migrate_pending_notices_drops_items_whose_legacy_lead_id_no_longer_exists() {
        let leads: Vec<LeadRecord> = Vec::new();
        let raw = vec![serde_json::json!({"id":"n1","leadId":"gone","message":"hi","createdAt":123})];
        let (notices, dirty) = migrate_pending_notices(raw, &leads);
        assert!(dirty);
        assert!(notices.is_empty(), "찾을 수 없는 팀장을 가리키는 구버전 항목은 버려야 한다");
    }

    #[test]
    fn migrate_pending_notices_preserves_attempts_field_so_the_circuit_breaker_actually_works() {
        // main.ts의 migratePendingNotices는 매 로드마다 item.attempts를 새 객체에 옮기지 않는
        // 잠재 버그가 있어(§ 파일 상단 주석 참고) D-9 회로차단기가 실질적으로 절대 작동하지
        // 않는다 — 이 포팅에서는 attempts를 그대로 보존해서 실제로 동작하게 고쳤다.
        let leads: Vec<LeadRecord> = Vec::new();
        let raw = vec![serde_json::json!({
            "id":"n1","leadInternalId":"internal-x","message":"hi","createdAt":123,"origin":"user","attempts":4
        })];
        let (notices, dirty) = migrate_pending_notices(raw, &leads);
        assert!(!dirty, "이미 최신 포맷이면 dirty가 아니어야 한다");
        assert_eq!(notices[0].attempts, Some(4));
    }

    #[test]
    fn migrate_pending_notices_drops_malformed_non_object_items() {
        let raw = vec![serde_json::json!("이건 객체가 아님"), serde_json::json!(42)];
        let (notices, dirty) = migrate_pending_notices(raw, &[]);
        assert!(dirty);
        assert!(notices.is_empty());
    }

    // ------------------------------------------------------------------------------------
    // pendingNotices.json 동시 쓰기 — β의 leads.json 테스트와 같은 패턴(가상 시계, 결정적 재현).
    // "이번 청크에서 제일 꼼꼼히 봐야 하는" 부분(가장 최근 발견된 치명적 버그와 같은 클래스).
    // ------------------------------------------------------------------------------------

    #[tokio::test(start_paused = true)]
    async fn pending_notices_lost_update_is_reproducible_without_the_lock() {
        let path = temp_pending_notices_path("unlocked");
        save_pending_notices_to(&path, &[]);

        let path_a = path.clone();
        let task_a = tokio::spawn(async move {
            let mut notices = load_pending_notices_from(&path_a);
            tokio::time::sleep(Duration::from_millis(30)).await;
            notices.push(fake_notice("notice-a", "lead-a", NoticeOrigin::User));
            save_pending_notices_to(&path_a, &notices);
        });
        let path_b = path.clone();
        let task_b = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let mut notices = load_pending_notices_from(&path_b);
            notices.push(fake_notice("notice-b", "lead-b", NoticeOrigin::User));
            save_pending_notices_to(&path_b, &notices);
        });
        let _ = tokio::join!(task_a, task_b);

        let final_notices = load_pending_notices_from(&path);
        let _ = std::fs::remove_file(&path);

        let has_a = final_notices.iter().any(|n| n.id == "notice-a");
        let has_b = final_notices.iter().any(|n| n.id == "notice-b");
        assert!(!(has_a && has_b), "락 없이 두 쓰기가 겹치면 lost update가 재현돼야 하는데 둘 다 반영됐다: {final_notices:?}");
        assert!(has_a, "나중에 쓰는 쪽(A, 가상 30ms)의 추가는 남아있어야 한다");
        assert!(!has_b, "먼저 읽고 나중에 덮어써지는 쪽(B)의 추가가 사라져야 한다(lost update)");
    }

    #[tokio::test(start_paused = true)]
    async fn with_pending_notices_lock_prevents_lost_update_under_concurrent_writes() {
        for (slow_a_ms, slow_b_ms) in [(30u64, 5u64), (5u64, 30u64)] {
            let path = temp_pending_notices_path("locked");
            let lock = AsyncMutex::new(());
            save_pending_notices_to(&path, &[]);

            let task_a = async {
                tokio::time::sleep(Duration::from_millis(slow_a_ms)).await;
                with_pending_notices_lock_at(&path, &lock, |notices| {
                    notices.push(fake_notice("notice-a", "lead-a", NoticeOrigin::User));
                    (true, ())
                })
                .await;
            };
            let task_b = async {
                tokio::time::sleep(Duration::from_millis(slow_b_ms)).await;
                with_pending_notices_lock_at(&path, &lock, |notices| {
                    notices.push(fake_notice("notice-b", "lead-b", NoticeOrigin::User));
                    (true, ())
                })
                .await;
            };
            tokio::join!(task_a, task_b);

            let final_notices = load_pending_notices_from(&path);
            let _ = std::fs::remove_file(&path);
            assert!(
                final_notices.iter().any(|n| n.id == "notice-a"),
                "slow_a={slow_a_ms}ms/slow_b={slow_b_ms}ms 조합에서 notice-a가 사라지면 안 된다: {final_notices:?}"
            );
            assert!(
                final_notices.iter().any(|n| n.id == "notice-b"),
                "slow_a={slow_a_ms}ms/slow_b={slow_b_ms}ms 조합에서 notice-b가 사라지면 안 된다: {final_notices:?}"
            );
        }
    }

    #[tokio::test]
    async fn queue_lead_notice_and_cancel_queued_notice_round_trip_on_isolated_file() {
        let path = temp_pending_notices_path("queue-cancel");
        let lock = AsyncMutex::new(());
        save_pending_notices_to(&path, &[]);

        let id = queue_lead_notice_at(&path, &lock, "internal-q", "안녕", NoticeOrigin::User).await;
        let after_queue = load_pending_notices_from(&path);
        assert_eq!(after_queue.len(), 1);
        assert_eq!(after_queue[0].id, id);

        let cancelled = cancel_queued_notice_at(&path, &lock, Some("internal-q".to_string()), &id).await;
        assert!(cancelled);
        assert!(load_pending_notices_from(&path).is_empty());

        // 이미 취소된 걸 다시 취소하면 false.
        assert!(!cancel_queued_notice_at(&path, &lock, Some("internal-q".to_string()), &id).await);

        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn cancel_queued_notice_does_not_touch_a_different_leads_notice_with_colliding_id_assumption() {
        // 렌더러가 넘긴 leadShortId가 이 alert이 실제로 속한 팀장과 다르면(예: 짧은 id 드리프트로
        // 엉뚱한 팀장을 가리키게 된 경우) 취소하면 안 된다 — noticeId 자체는 그대로 두고 실패로
        // 취급해서 다음 폴링에 정상 배달되게 한다.
        let path = temp_pending_notices_path("cancel-mismatch");
        let lock = AsyncMutex::new(());
        save_pending_notices_to(&path, &[fake_notice("n1", "internal-real-owner", NoticeOrigin::User)]);

        let cancelled = cancel_queued_notice_at(&path, &lock, Some("internal-different-lead".to_string()), "n1").await;
        assert!(!cancelled, "internalId가 다르면 취소되면 안 된다");
        assert_eq!(load_pending_notices_from(&path).len(), 1);

        let _ = std::fs::remove_file(&path);
    }

    // ------------------------------------------------------------------------------------
    // notify_leads_of_finished_members — 전이 감지가 정확히 한 번만 일어나는지.
    // ------------------------------------------------------------------------------------

    fn fake_session_row(id: &str, status: &str, lead_short_id: &str, role: Option<&str>) -> SessionRow {
        SessionRow {
            agent: fake_agent(id, status),
            project_name: "proj".to_string(),
            preview: None,
            is_lead: false,
            lead_id: Some(lead_short_id.to_string()),
            role: role.map(str::to_string),
            label: None,
            offline: false,
            internal_id: None,
            auto_stall_nudge: None,
            secret: None,
            startup_warning: None,
            last_active_at: None,
            subagents: None,
            background_only: None,
            background_tasks: None,
            model: None,
            previous_session_count: 0,
        }
    }

    #[test]
    fn compute_finished_member_notifications_fires_exactly_once_on_busy_to_idle_transition() {
        let _g = crate::board_state::test_global_lock();
        let key = "test-notify-member-compute-xyz";
        struct Cleanup(&'static str);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                state().lock().unwrap_or_else(|e| e.into_inner()).last_member_status.remove(self.0);
            }
        }
        let _cleanup = Cleanup(key);
        state().lock().unwrap_or_else(|e| e.into_inner()).last_member_status.remove(key);

        let leads = vec![fake_lead("internal-notify", "lead-notify")];

        // 1) 처음엔 busy로 기록만 하고, 아직 전환이 아니므로 알림 없음.
        let notifs1 = compute_finished_member_notifications(&[fake_session_row(key, "busy", "lead-notify", Some("reviewer"))], &leads);
        assert!(notifs1.is_empty());

        // 2) busy -> idle 전환 — 정확히 한 번 알림.
        let idle_row = fake_session_row(key, "idle", "lead-notify", Some("reviewer"));
        let notifs2 = compute_finished_member_notifications(&[idle_row.clone()], &leads);
        assert_eq!(notifs2.len(), 1);
        assert_eq!(notifs2[0].0, "internal-notify");
        assert!(notifs2[0].1.contains("역할: reviewer"));

        // 3) 같은 idle 상태가 다음 폴링에도 이어지면(전이가 아님) 다시 알리면 안 된다.
        let notifs3 = compute_finished_member_notifications(&[idle_row], &leads);
        assert!(notifs3.is_empty(), "전이가 아니면(이미 idle) 중복 알림을 만들면 안 된다");
    }

    #[tokio::test]
    async fn notify_leads_of_finished_members_with_queue_forwards_computed_notifications() {
        let _g = crate::board_state::test_global_lock();
        let key = "test-notify-member-wiring-xyz";
        state().lock().unwrap_or_else(|e| e.into_inner()).last_member_status.insert(key.to_string(), "busy".to_string());
        struct Cleanup(&'static str);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                state().lock().unwrap_or_else(|e| e.into_inner()).last_member_status.remove(self.0);
            }
        }
        let _cleanup = Cleanup(key);

        let leads = vec![fake_lead("internal-wire", "lead-wire")];
        let rows = vec![fake_session_row(key, "idle", "lead-wire", None)];

        let captured: Arc<std::sync::Mutex<Vec<(String, String)>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured_clone = captured.clone();
        notify_leads_of_finished_members_with_queue(&rows, &leads, move |internal_id, message| {
            let captured_inner = captured_clone.clone();
            async move {
                captured_inner.lock().unwrap_or_else(|e| e.into_inner()).push((internal_id.clone(), message));
                "fake-notice-id".to_string()
            }
        })
        .await;

        let calls = captured.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "internal-wire");
    }

    // ------------------------------------------------------------------------------------
    // deliver_dequeue_step — D-9 회로차단기: 상한 도달 후 정확히 멈추는지, D-6: resume 실패 시
    // 실제로 큐에 복귀하는지(가상 시계 기반 결정적 동시성 재현).
    // ------------------------------------------------------------------------------------

    fn notice(id: &str, internal: &str, attempts: Option<i64>) -> PendingNotice {
        serde_json::from_value(serde_json::json!({ "id": id, "leadInternalId": internal, "message": format!("메시지 {id}"), "createdAt": 1, "origin": "user", "attempts": attempts })).unwrap()
    }

    fn lead(id: &str, internal: &str) -> LeadRecord {
        serde_json::from_value(serde_json::json!({ "id": id, "sessionId": "s", "targetDir": "C:/x", "launchedAt": 1, "internalId": internal })).unwrap()
    }

    fn busy_agent(id: &str) -> AgentEntry {
        AgentEntry { id: Some(id.to_string()), pid: Some(1), cwd: String::new(), kind: "background".into(), started_at: None, session_id: String::new(), name: None, status: Some("busy".into()), state: Some("working".into()), waiting_for: None }
    }

    #[test]
    fn reply_dequeue_takes_only_background_only_leads_and_counts_the_attempt() {
        let leads = [lead("77e4c4d5", "int-design"), lead("c728206b", "int-mgt")];
        let agents = [busy_agent("77e4c4d5"), busy_agent("c728206b")];
        let mut current = vec![notice("n1", "int-design", None), notice("n2", "int-mgt", None)];
        // 디자인 팀장만 백그라운드 전용(쉬는 중)이다
        let (dirty, jobs) = reply_dequeue_step(&mut current, &agents, &leads, &|a: &AgentEntry| a.id.as_deref() == Some("77e4c4d5"), &|_: &str| false);
        assert!(dirty);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].0, "77e4c4d5");
        assert_eq!(jobs[0].2[0].attempts, Some(1), "시도 횟수가 올라간다");
        assert_eq!(current.len(), 1, "다른 팀장 알림은 그대로 대기열에 남는다");
        assert_eq!(current[0].lead_internal_id, "int-mgt");
    }

    #[test]
    fn reply_dequeue_keeps_notices_when_attach_is_open_or_attempts_are_exhausted_or_not_background_only() {
        let leads = [lead("77e4c4d5", "int-design")];
        let agents = [busy_agent("77e4c4d5")];
        let bg = |_: &AgentEntry| true;
        let mut a = vec![notice("n1", "int-design", None)];
        assert!(reply_dequeue_step(&mut a, &agents, &leads, &bg, &|_: &str| true).1.is_empty(), "attach 터미널이 열려 있으면 건드리지 않는다");
        let mut b = vec![notice("n1", "int-design", Some(MAX_NOTICE_DELIVERY_ATTEMPTS))];
        assert!(reply_dequeue_step(&mut b, &agents, &leads, &bg, &|_: &str| false).1.is_empty(), "시도 상한이면 자동 재시도를 멈춘다");
        let mut c = vec![notice("n1", "int-design", None)];
        assert!(reply_dequeue_step(&mut c, &agents, &leads, &|_: &AgentEntry| false, &|_: &str| false).1.is_empty(), "진짜 작업 중이면 기존대로 기다린다");
        assert_eq!(c.len(), 1);
    }

    fn agent_with(status: Option<&str>, state: Option<&str>, waiting_for: Option<&str>) -> AgentEntry {
        AgentEntry { id: Some("a".into()), pid: Some(1), cwd: String::new(), kind: "background".into(), started_at: None, session_id: String::new(), name: None, status: status.map(String::from), state: state.map(String::from), waiting_for: waiting_for.map(String::from) }
    }

    #[test]
    fn can_reply_directly_covers_working_and_finished_resting_leads_but_not_blocked_ones() {
        assert!(can_reply_directly(&agent_with(Some("busy"), Some("working"), None)), "일하는 중");
        assert!(can_reply_directly(&agent_with(Some("idle"), Some("done"), None)), "일을 마치고 쉬는 중 — get_status가 done을 돌려준다(처음엔 빠뜨렸던 경우)");
        assert!(can_reply_directly(&agent_with(Some("idle"), None, None)));
        assert!(!can_reply_directly(&agent_with(Some("waiting"), Some("blocked"), None)), "권한 대기는 기존 처리");
        assert!(!can_reply_directly(&agent_with(Some("busy"), Some("blocked"), None)));
        assert!(!can_reply_directly(&agent_with(Some("busy"), Some("working"), Some("input needed"))), "선택지 응답 대기는 기존 처리");
    }

    fn always_fail_ports() -> DeliveryPorts {
        DeliveryPorts { resume: Arc::new(|_, _| Box::pin(async { None })), is_attach_terminal_open: Arc::new(|_| false), is_paused: || false }
    }

    fn always_succeed_ports() -> DeliveryPorts {
        DeliveryPorts { resume: Arc::new(|_, _| Box::pin(async { Some("resumed-id".to_string()) })), is_attach_terminal_open: Arc::new(|_| false), is_paused: || false }
    }

    #[tokio::test(start_paused = true)]
    async fn d6_resume_failure_requeues_the_notice_instead_of_losing_it() {
        let path = temp_pending_notices_path("d6");
        let lock = pending_notices_lock();
        let leads = vec![fake_lead("internal-d6", "lead-d6")];
        let agents = vec![fake_agent("lead-d6", "idle")]; // 살아있고 busy 아님 -> 배달 대상

        save_pending_notices_to(&path, &[fake_notice("n1", "internal-d6", NoticeOrigin::User)]);
        let ports = always_fail_ports();

        let to_deliver = with_pending_notices_lock_at(&path, lock, |current| deliver_dequeue_step(current, &agents, &leads, &ports)).await;
        assert_eq!(to_deliver.len(), 1, "배달 가능한 그룹 하나가 큐에서 빠져나와야 한다");
        assert!(load_pending_notices_from(&path).is_empty(), "배달 시도 중엔 큐에서 빠진 상태여야 한다");

        let (internal_id, message, attempted) = to_deliver.into_iter().next().unwrap();
        dispatch_delivery(path.clone(), lock, internal_id, message, attempted, ports).await;

        let after = load_pending_notices_from(&path);
        assert_eq!(after.len(), 1, "resume이 실패(None)해도 알림이 사라지면 안 되고 큐로 되돌아와야 한다(D-6)");
        assert_eq!(after[0].attempts, Some(1));

        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test(start_paused = true)]
    async fn d9_circuit_breaker_stops_retrying_exactly_at_the_cap_but_keeps_the_notice_queued() {
        let path = temp_pending_notices_path("d9");
        let lock = pending_notices_lock();
        let leads = vec![fake_lead("internal-d9", "lead-d9")];
        let agents = vec![fake_agent("lead-d9", "idle")];

        save_pending_notices_to(&path, &[fake_notice("n1", "internal-d9", NoticeOrigin::User)]);
        let ports = always_fail_ports();

        for attempt in 1..=MAX_NOTICE_DELIVERY_ATTEMPTS {
            let to_deliver = with_pending_notices_lock_at(&path, lock, |current| deliver_dequeue_step(current, &agents, &leads, &ports)).await;
            assert_eq!(to_deliver.len(), 1, "상한({attempt}/{MAX_NOTICE_DELIVERY_ATTEMPTS}) 도달 전에는 계속 배달을 시도해야 한다");
            let (internal_id, message, attempted) = to_deliver.into_iter().next().unwrap();
            dispatch_delivery(path.clone(), lock, internal_id, message, attempted, ports.clone()).await;
        }

        let after_max = load_pending_notices_from(&path);
        assert_eq!(after_max.len(), 1, "상한에 도달해도 큐에서 제거하면 안 된다(D-9)");
        assert_eq!(after_max[0].attempts, Some(MAX_NOTICE_DELIVERY_ATTEMPTS));

        // 상한을 넘은 뒤엔 더 이상 배달을 "시도"하면 안 된다(exhausted) — to_deliver가 비어있어야
        // 하고, attempts도 더 이상 늘면 안 된다.
        let to_deliver_after_exhausted = with_pending_notices_lock_at(&path, lock, |current| deliver_dequeue_step(current, &agents, &leads, &ports)).await;
        assert!(to_deliver_after_exhausted.is_empty(), "상한 도달 후엔 자동 재시도를 멈춰야 한다(D-9)");
        let still_there = load_pending_notices_from(&path);
        assert_eq!(still_there.len(), 1, "상한 도달 후에도 큐에서 제거되면 안 된다");
        assert_eq!(still_there[0].attempts, Some(MAX_NOTICE_DELIVERY_ATTEMPTS), "더 이상 시도 횟수가 늘면 안 된다");

        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test(start_paused = true)]
    async fn deliver_dequeue_step_keeps_group_pending_when_lead_is_busy() {
        let leads = vec![fake_lead("internal-busy", "lead-busy")];
        let agents = vec![fake_agent("lead-busy", "busy")];
        let mut current = vec![fake_notice("n1", "internal-busy", NoticeOrigin::System)];
        let ports = always_succeed_ports();

        let (dirty, to_deliver) = deliver_dequeue_step(&mut current, &agents, &leads, &ports);
        assert!(!dirty);
        assert!(to_deliver.is_empty(), "busy인 팀장 앞으로 쌓인 알림은 배달을 시도하면 안 된다");
        assert_eq!(current.len(), 1, "busy면 큐에 그대로 남아야 한다");
    }

    #[tokio::test(start_paused = true)]
    async fn deliver_dequeue_step_attempts_delivery_for_blocked_lead_unlike_busy() {
        // D-3: blocked는 busy와 다르게 취급 — 배달을 시도해야 한다.
        let leads = vec![fake_lead("internal-blocked", "lead-blocked")];
        let agents = vec![fake_agent("lead-blocked", "blocked")];
        let mut current = vec![fake_notice("n1", "internal-blocked", NoticeOrigin::System)];
        let ports = always_succeed_ports();

        let (_dirty, to_deliver) = deliver_dequeue_step(&mut current, &agents, &leads, &ports);
        assert_eq!(to_deliver.len(), 1, "blocked는 busy와 달리 배달을 시도해야 한다(D-3)");
        assert!(current.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn deliver_dequeue_step_skips_without_consuming_attempts_when_attach_terminal_open() {
        let leads = vec![fake_lead("internal-attach", "lead-attach")];
        let agents = vec![fake_agent("lead-attach", "idle")];
        let mut current = vec![fake_notice("n1", "internal-attach", NoticeOrigin::User)];
        let ports = DeliveryPorts { resume: Arc::new(|_, _| Box::pin(async { None })), is_attach_terminal_open: Arc::new(|_| true), is_paused: || false };

        let (dirty, to_deliver) = deliver_dequeue_step(&mut current, &agents, &leads, &ports);
        assert!(!dirty);
        assert!(to_deliver.is_empty(), "attach 터미널이 열려있으면 이번 폴링엔 배달을 시도하면 안 된다(H-2)");
        assert_eq!(current[0].attempts, None, "attach로 건너뛴 건 시도 횟수를 소모하면 안 된다");
    }

    #[tokio::test(start_paused = true)]
    async fn deliver_dequeue_step_combines_multiple_notices_in_the_same_group_into_one_message() {
        let leads = vec![fake_lead("internal-combine", "lead-combine")];
        let agents = vec![fake_agent("lead-combine", "idle")];
        let mut current = vec![fake_notice("n1", "internal-combine", NoticeOrigin::System), fake_notice("n2", "internal-combine", NoticeOrigin::System)];
        let ports = always_succeed_ports();

        let (_dirty, to_deliver) = deliver_dequeue_step(&mut current, &agents, &leads, &ports);
        assert_eq!(to_deliver.len(), 1, "같은 팀장·같은 origin이면 하나의 배달 작업으로 합쳐져야 한다");
        assert!(to_deliver[0].1.contains("2건을 순서대로 전달합니다"));
        assert_eq!(to_deliver[0].2.len(), 2);
    }

    // ------------------------------------------------------------------------------------
    // 승인/거부 — 팀장을 찾고 승인을 저장한 뒤에만 결정을 기록한다(예전에는 기록부터 해서 승인이 사라졌다).
    // ------------------------------------------------------------------------------------

    struct DecisionFixture {
        root: std::path::PathBuf,
        ports: DecisionPorts,
        delivered: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    fn decision_fixture(tag: &str, stop_ok: bool, deliver_ok: bool) -> DecisionFixture {
        let root = std::env::temp_dir().join(format!("ctm_test_decision_{tag}_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("requests")).unwrap();
        let delivered = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = delivered.clone();
        let ports = DecisionPorts {
            requests_dir: root.join("requests"),
            leads_path: root.join("leads.json"),
            stop_member: Box::new(move |_| Box::pin(async move { stop_ok })),
            needs_trust: Box::new(|_| false),
            deliver: Box::new(move |internal_id, _| {
                log.lock().unwrap().push(internal_id);
                Box::pin(async move { deliver_ok })
            }),
            hold: Box::new(|_, _| Box::pin(async { false })),
        };
        DecisionFixture { root, ports, delivered }
    }

    impl DecisionFixture {
        fn save_lead(&self, short_id: &str) {
            crate::session_registry::save_leads_to(&self.ports.leads_path, &[fake_lead("internal-a", short_id)]).unwrap();
        }
        fn write_request(&self, id: &str, lead: &str, kind: &str) {
            let v = serde_json::json!({ "id": id, "teamLeadId": lead, "type": kind, "requestedDir": "C:/team/api", "memberId": "mem1", "reason": "r", "status": "pending", "createdAt": 1 });
            std::fs::write(self.ports.requests_dir.join(format!("{id}.json")), v.to_string()).unwrap();
        }
        fn status(&self, id: &str) -> String {
            read_request_in(&self.ports.requests_dir, id).unwrap().status
        }
        fn approved(&self) -> Vec<String> {
            load_leads_from(&self.ports.leads_path)[0].approved_members.clone()
        }
    }

    impl Drop for DecisionFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[tokio::test]
    async fn approving_when_the_lead_is_missing_leaves_the_request_pending_and_can_be_retried() {
        let f = decision_fixture("missing", true, true);
        f.save_lead("new-id");
        f.write_request("miss-1", "old-id", "dir-approval");
        let first = approve_request_with(&f.ports, "miss-1").await;
        assert!(!first.decided && first.error.is_some());
        assert_eq!(f.status("miss-1"), "pending", "승인이 반영되지 않았으면 기록하지 않는다");
        // 재시작이 pending 요청을 새 id로 옮기고 나면 같은 버튼으로 승인된다
        crate::member_requests::migrate_pending_requests_lead_id_in(&f.ports.requests_dir, "old-id", "new-id");
        let second = approve_request_with(&f.ports, "miss-1").await;
        assert!(second.decided && second.delivered && second.error.is_none());
        assert_eq!(f.approved(), vec!["C:/team/api".to_string()]);
        assert_eq!(f.status("miss-1"), "approved");
    }

    #[tokio::test]
    async fn a_failed_approval_save_does_not_record_the_decision() {
        let f = decision_fixture("savefail", true, true);
        f.save_lead("lead-1");
        f.write_request("save-1", "lead-1", "dir-approval");
        // 승인 사본 자리에 디렉토리를 둬서 저장이 실패하게 만든다
        let shadow = crate::session_registry::approvals_shadow_path_for(&f.ports.leads_path);
        std::fs::remove_file(&shadow).unwrap();
        std::fs::create_dir_all(shadow.join("x")).unwrap();
        let out = approve_request_with(&f.ports, "save-1").await;
        assert!(!out.decided && out.error.is_some());
        assert_eq!(f.status("save-1"), "pending");
        assert!(f.delivered.lock().unwrap().is_empty(), "저장 안 된 승인을 팀장에게 알리면 안 된다");
    }

    #[tokio::test]
    async fn a_delivery_failure_is_reported_separately_from_a_failed_approval() {
        let f = decision_fixture("deliver", true, false);
        f.save_lead("lead-1");
        f.write_request("del-1", "lead-1", "dir-approval");
        let out = approve_request_with(&f.ports, "del-1").await;
        assert!(out.decided && !out.delivered && out.error.is_none());
        assert_eq!(f.approved(), vec!["C:/team/api".to_string()]);
        assert_eq!(f.status("del-1"), "approved");
    }

    #[tokio::test]
    async fn pressing_twice_decides_and_delivers_only_once() {
        let f = decision_fixture("twice", true, true);
        f.save_lead("lead-1");
        f.write_request("twice-1", "lead-1", "dir-approval");
        let (a, b) = tokio::join!(approve_request_with(&f.ports, "twice-1"), approve_request_with(&f.ports, "twice-1"));
        assert_eq!([&a, &b].iter().filter(|o| o.decided).count(), 1);
        assert_eq!(f.delivered.lock().unwrap().len(), 1);
        assert!(!deny_request_with(&f.ports, "twice-1").await.decided, "이미 승인된 요청은 거부로 바꿀 수 없다");
        // 처리 중 표시가 남아 있지 않아야 한다
        assert!(DecisionClaim::take("twice-1").is_some());
    }

    #[test]
    fn a_finish_seen_during_a_resume_is_reported_once_the_result_is_known() {
        let key = "test-notify-usage-resume";
        let leads = vec![fake_lead("internal-usage", "lead-usage")];
        let poll = |status: &str, notice: FinishNotice| compute_finished_with(&[fake_session_row(key, status, "lead-usage", None)], &leads, &|_| notice).len();
        assert_eq!([poll("busy", FinishNotice::Send), poll("idle", FinishNotice::Later), poll("idle", FinishNotice::Later), poll("idle", FinishNotice::Send), poll("idle", FinishNotice::Send)], [0, 0, 0, 1, 0]);
        assert_eq!([poll("busy", FinishNotice::Send), poll("idle", FinishNotice::Skip), poll("idle", FinishNotice::Send)], [0, 0, 0], "정리만 하고 멈춘 것은 끝냈다고 알리지 않는다");
        state().lock().unwrap_or_else(|e| e.into_inner()).last_member_status.remove(key);
    }

    #[tokio::test]
    async fn a_decision_made_while_paused_is_kept_for_later_instead_of_lost() {
        let mut f = decision_fixture("held", true, true);
        let queue = temp_pending_notices_path("held");
        let path = queue.clone();
        f.ports.hold = Box::new(move |internal, message| {
            let path = path.clone();
            Box::pin(async move {
                queue_waking_notice_at(&path, &AsyncMutex::new(()), &internal, &message, NoticeOrigin::System).await;
                true
            })
        });
        f.save_lead("lead-1");
        f.write_request("held-1", "lead-1", "dir-approval");
        let out = approve_request_with(&f.ports, "held-1").await;
        assert!(out.decided && out.held && !out.delivered);
        assert_eq!((f.status("held-1").as_str(), f.approved().len()), ("approved", 1), "승인 자체는 바로 반영된다");
        assert!(f.delivered.lock().unwrap().is_empty(), "팀장을 깨우지 않는다");

        // 풀린 뒤에는 그 사이 꺼진 팀장도 깨워 전달한다. 평범한 알림만 있으면 깨우지 않는다.
        let mut waiting = load_pending_notices_from(&queue);
        assert!(waiting[0].wake_offline);
        waiting.push(fake_notice("plain", "internal-b", NoticeOrigin::System));
        let leads = [fake_lead("internal-a", "lead-1"), fake_lead("internal-b", "lead-2")];
        let (_, jobs) = deliver_dequeue_step(&mut waiting, &[], &leads, &always_succeed_ports());
        assert_eq!(jobs.iter().map(|j| j.0.as_str()).collect::<Vec<_>>(), ["internal-a"]);
        assert_eq!(waiting.len(), 1);

        // 사용자가 그 팀장을 직접 끝냈으면 깨우지 않지만 알림은 남는다
        keep_asleep_at(&queue, &AsyncMutex::new(()), "internal-a").await;
        let mut left = load_pending_notices_from(&queue);
        assert!(deliver_dequeue_step(&mut left, &[], &leads, &always_succeed_ports()).1.is_empty() && left.len() == 1);
        let _ = std::fs::remove_file(&queue);
    }

    #[tokio::test]
    async fn notices_wait_untouched_while_paused_and_go_out_after() {
        static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
        let lock = LOCK.get_or_init(|| AsyncMutex::new(()));
        let path = temp_pending_notices_path("paused");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ports = |paused: fn() -> bool| {
            let calls = calls.clone();
            DeliveryPorts {
                resume: Arc::new(move |_, _| {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Box::pin(async { Some("id".to_string()) })
                }),
                is_attach_terminal_open: Arc::new(|_| false),
                is_paused: paused,
            }
        };
        let (leads, agents) = ([fake_lead("internal-p", "lead-p")], [fake_agent("lead-p", "idle")]);
        for _ in 0..MAX_NOTICE_DELIVERY_ATTEMPTS + 2 {
            let mut current = load_pending_notices_from(&path);
            if current.is_empty() {
                current.push(fake_notice("n1", "internal-p", NoticeOrigin::User));
            }
            let (_, jobs) = deliver_dequeue_step(&mut current, &agents, &leads, &ports(|| true));
            save_pending_notices_to(&path, &current);
            for (internal, message, attempted) in jobs {
                dispatch_delivery(path.clone(), lock, internal, message, attempted, ports(|| true)).await;
            }
        }
        let mut kept = load_pending_notices_from(&path);
        assert_eq!((kept.len(), kept[0].attempts, calls.load(std::sync::atomic::Ordering::SeqCst)), (1, None, 0), "횟수도 쓰지 않고 그대로 남는다");
        let (_, jobs) = deliver_dequeue_step(&mut kept, &agents, &leads, &ports(|| false));
        for (internal, message, attempted) in jobs {
            dispatch_delivery(path.clone(), lock, internal, message, attempted, ports(|| false)).await;
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let _ = std::fs::remove_file(&path);
    }

    /// 팀원 종료처럼 오래 걸리는 처리 도중에 또 눌러도 한 번만 처리된다.
    #[tokio::test]
    async fn pressing_again_while_the_first_press_is_still_working_does_nothing() {
        let mut f = decision_fixture("overlap", true, true);
        let stops = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = stops.clone();
        f.ports.stop_member = Box::new(move |_| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async {
                tokio::task::yield_now().await;
                true
            })
        });
        f.save_lead("lead-1");
        f.write_request("overlap-1", "lead-1", "stop-member");
        let (a, b) = tokio::join!(approve_request_with(&f.ports, "overlap-1"), deny_request_with(&f.ports, "overlap-1"));
        assert!(a.decided && !b.decided, "처리 중에 거부를 눌러도 결정이 뒤집히지 않는다");
        assert_eq!(stops.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(f.status("overlap-1"), "approved");
        assert_eq!(f.delivered.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_stop_request_is_not_approved_when_the_member_could_not_be_stopped() {
        let f = decision_fixture("stop", false, true);
        f.save_lead("lead-1");
        f.write_request("stop-1", "lead-1", "stop-member");
        let out = approve_request_with(&f.ports, "stop-1").await;
        assert!(!out.decided && out.error.is_some());
        assert_eq!(f.status("stop-1"), "pending");
    }

    #[tokio::test]
    async fn denying_an_orphaned_request_clears_it_but_reports_it_was_not_delivered() {
        let f = decision_fixture("deny", true, true);
        f.save_lead("lead-1");
        f.write_request("deny-1", "gone", "dir-approval");
        let out = deny_request_with(&f.ports, "deny-1").await;
        assert!(out.decided && !out.delivered);
        assert_eq!(f.status("deny-1"), "denied");
    }
}
