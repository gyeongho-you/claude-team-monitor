use crate::agents_json::{fetch_agents_typed, fetch_agents_typed_async, AgentEntry};
use crate::json_file::write_json_file_atomic;
use crate::paths::{is_safe_id, leads_path, legacy_leads_path, members_dir};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;
use tokio::sync::Mutex as AsyncMutex;

// main.ts의 LeadRecord — 이번 청크(서브청크 β, resume 경로)부터 leads.json 쓰기(save_leads)가
// 생겨서 Serialize도 함께 derive한다. pub(crate)로 열어 다른 조회 모듈(live_rows.rs 등)이 파일을
// 다시 읽지 않고 재사용할 수 있게 한다.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LeadRecord {
    pub id: String,
    #[serde(rename = "sessionId", default)]
    pub session_id: String,
    #[serde(rename = "targetDir", default)]
    pub target_dir: String,
    #[serde(rename = "launchedAt", default)]
    pub launched_at: i64,
    #[serde(rename = "approvedMembers", default)]
    pub approved_members: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    // claude가 자동 생성한 세션 주제 — main.ts는 한 번 찾으면 leads.json에 캐싱해서 다음부터는
    // 세션 파일을 다시 안 읽는다. 이번 포팅은 읽기 전용이라(leads.json 쓰기 경로 없음) 그 캐싱
    // 백필은 아직 안 하고, 폴링마다 transcript::session_topic으로 찾는다(파일에 늘어난 부분만
    // 읽는다) — leads.json에 이미 캐싱돼 있으면(Electron 시절 등) 그 값을 우선 쓴다.
    #[serde(rename = "aiTitle", default, skip_serializing_if = "Option::is_none")]
    pub ai_title: Option<String>,
    #[serde(rename = "internalId", default)]
    pub internal_id: Option<String>,
    #[serde(rename = "autoStallNudge", default, skip_serializing_if = "Option::is_none")]
    pub auto_stall_nudge: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<bool>,
    // claude 세션이 워크스페이스 신뢰(trust) 승인이 안 된 디렉토리에서 시작 단계 다이얼로그에
    // 멈춰버려서(daemon_state::is_stuck_on_startup_dialog) 이 앱이 감지 즉시 stop_session으로
    // 정리한 경우, 왜 이 팀장이 온라인으로 안 넘어가고 바로 히스토리로 갔는지 설명하는 문구
    // (main.ts의 LeadRecord.startupWarning과 동일).
    #[serde(rename = "startupWarning", default, skip_serializing_if = "Option::is_none")]
    pub startup_warning: Option<String>,
}

impl LeadRecord {
    /// 시작할 때 sessionId를 찾지 못해 비어 있거나 짧은 id가 대신 들어 있는 상태.
    pub(crate) fn lacks_session_id(&self) -> bool {
        self.session_id.is_empty() || self.session_id == self.id
    }
}

// 서브청크 γ(TAURI_NOTICE_QUEUE_DESIGN.md §2)부터 이 앱이 직접 팀원 등록 파일을 쓰기 시작해서
// (launchMember/restartLead의 F-1 전파) Serialize도 함께 derive한다 — β가 LeadRecord에 Serialize를
// 추가했던 것과 같은 이유. createdAt/sessionId를 main.ts의 MemberRecord 타입 그대로 추가했다
// (지금까지는 읽기 전용이라 이 두 필드가 필요 없었다).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberRecord {
    #[serde(rename = "memberId")]
    pub member_id: String,
    #[serde(rename = "leadId")]
    pub lead_id: String,
    #[serde(rename = "createdAt", default)]
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    // reconcileMemberIds(main.ts)가 짧은 id 드리프트를 되찾는 데 쓰는 안정적인 식별자 — 이 필드를
    // 추가하기 전에 등록된 레코드에는 없을 수 있어 optional이다(main.ts 주석과 동일).
    #[serde(rename = "sessionId", default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<bool>,
}

// readJsonArraySafe(main.ts)와 동일 — 파일이 없거나 배열이 아니거나 파싱에 실패하면 빈 배열로
// fail-open한다(보드/목록 표시는 "일시적으로 못 읽으면 빈 걸로 보이는" 쪽이 낫다).
//
// loadLeads(main.ts)와 마찬가지로 internalId가 없는(이 필드를 추가하기 전에 만들어진) 레코드는
// 여기서 한 번 발급해서 즉시 저장해둔다 — queueLeadOperation/resumeLead(spawn_resume.rs)가 internalId를
// 큐 키·조회 키로 쓰므로, 이게 없으면 그 레코드를 향한 resume 자체가 불가능하다(서브청크 α 시점엔
// leads.json 쓰기 경로가 아예 없어서 이 백필을 못 했다 — 이번 β가 save_leads를 처음 추가하면서
// 함께 챙긴다).
pub fn load_leads() -> Vec<LeadRecord> {
    migrate_legacy_leads_path_if_needed();
    load_leads_from(&leads_path())
}

// leads.json이 app_data_dir() 밑(Electron 시절 경로)에 있던 사용자를 위한 1회성 이전 — 새 경로
// (paths::leads_path(), ~/.claude/claude-team-monitor/leads.json)에 파일이 아직 없고 구 경로에만
// 있으면 그대로 복사한다. 새 경로에 이미 파일이 있으면(이미 이전했거나 브랜드 뉴 설치) 절대
// 덮어쓰지 않는다. 프로세스당 한 번만 시도하면 충분해서 OnceLock으로 막는다.
fn migrate_legacy_leads_path_if_needed() {
    static MIGRATED: OnceLock<()> = OnceLock::new();
    MIGRATED.get_or_init(|| {
        migrate_legacy_leads_path_at(&leads_path(), &legacy_leads_path());
    });
}

// 테스트 가능한 경로 파라미터 버전 — load_leads_from/with_leads_lock_at과 같은 이유로 테스트가
// production 경로를 건드리지 않고 임시 디렉토리에 대해 그대로 검증할 수 있게 한다.
fn migrate_legacy_leads_path_at(new_path: &Path, legacy_path: &Path) {
    if new_path.exists() || !legacy_path.exists() {
        return;
    }
    if let Some(parent) = new_path.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            eprintln!("[migrate_legacy_leads_path] 디렉토리 생성 실패: {e}");
            return;
        }
    }
    if let Err(e) = fs::copy(legacy_path, new_path) {
        eprintln!("[migrate_legacy_leads_path] leads.json 이전 실패: {e}");
    }
}

// pub(crate) — γ의 E-2 재검증 테스트(lead_lifecycle.rs)가 production leads.json을 건드리지 않고
// 같은 read-modify-write 코드 경로를 임시 파일에 대해 그대로 재현하는 데 쓴다(session_registry.rs
// 자신의 β 시절 테스트와 동일한 이유).
pub(crate) fn load_leads_from(path: &Path) -> Vec<LeadRecord> {
    // 읽기에 실패하면(OneDrive·백신 잠금 등) 빈 목록으로 처리하되 이 파일은 덮어쓰지 않게 표시된다(json_file::read_json_text_guarded).
    let Some(raw) = crate::json_file::read_json_text_guarded(path) else {
        return Vec::new();
    };
    // 레코드 하나가 스키마에 안 맞아도 나머지 팀장은 살린다(전체를 빈 목록으로 만들면 다음 저장이 모든 히스토리를 지운다).
    let mut leads: Vec<LeadRecord> = match serde_json::from_str::<Vec<serde_json::Value>>(&raw) {
        Ok(items) => {
            let total = items.len();
            let parsed: Vec<LeadRecord> = items.into_iter().filter_map(|v| serde_json::from_value::<LeadRecord>(v).ok()).collect();
            if parsed.len() != total {
                crate::json_file::backup_corrupt_json(path, &raw);
            }
            parsed
        }
        Err(_) => {
            crate::json_file::backup_corrupt_json(path, &raw);
            Vec::new()
        }
    };
    let mut dirty = false;
    for lead in leads.iter_mut() {
        if lead.internal_id.is_none() {
            lead.internal_id = Some(uuid::Uuid::new_v4().to_string());
            dirty = true;
        }
    }
    if dirty {
        if let Err(e) = save_leads_to(path, &leads) {
            crate::logging::log_critical(&format!("[load_leads] internalId를 채운 leads.json을 저장하지 못했습니다(다음에 읽을 때 다시 시도합니다): {e}"));
        }
    }
    apply_approvals_shadow(path, &mut leads);
    leads
}

// ---------------------------------------------------------------------------------------------
// 승인 목록의 "앱 밖 변조" 감지 — approvedMembers는 모델이 쓸 수 있는 ~/.claude 아래 leads.json에 있어서, 파일을 직접 고칠 수 있는 팀장이 스스로 디렉토리를 승인할 수 있다.
// 그래서 앱이 마지막으로 저장한 승인 목록의 사본(shadow)을 앱 데이터 폴더에 따로 두고, 파일에만 있는 승인 항목은 무시한다(읽을 때 제거 + 팀원 생성 도구도 사본과 대조).
// 같은 사용자 권한의 프로세스를 완전히 막는 장치는 아니다(사본 파일도 쓸 수는 있다) — 모델이 "승인 요청" 절차를 건너뛰고 파일만 고치는 흔한 우회를 막는 용도다. SECURITY.md 참고.
// ---------------------------------------------------------------------------------------------

fn lead_shadow_key(internal_id: Option<&str>, id: &str) -> String {
    internal_id.filter(|s| !s.is_empty()).unwrap_or(id).to_string()
}

/// 승인 사본 파일 위치 — 실제 leads.json이면 앱 데이터 폴더, 시험용 임시 파일이면 그 옆.
pub(crate) fn approvals_shadow_path_for(leads: &Path) -> std::path::PathBuf {
    if leads == leads_path() {
        crate::paths::app_data_dir().join("approvalShadow.json")
    } else {
        let mut n = leads.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        n.push(".approvals-shadow");
        leads.with_file_name(n)
    }
}

/// 사본을 읽는다 — 파일이 없거나 해석하지 못하면 None(없는 것으로 본다). 해석하지 못한 사본을 "빈 사본"으로 보면 사용자의 모든 승인이 무시되고
/// 그 상태가 다음 저장 때 leads.json에 영구히 기록되므로, 원본을 `.corrupt-…`로 보관하고 없는 것처럼 다룬다(지금 파일 내용으로 다시 만든다).
pub(crate) fn read_approvals_shadow(leads: &Path) -> Option<HashMap<String, Vec<String>>> {
    let p = approvals_shadow_path_for(leads);
    let raw = crate::json_file::read_json_text_guarded(&p)?;
    match serde_json::from_str(&raw) {
        Ok(map) => Some(map),
        Err(_) => {
            crate::json_file::backup_corrupt_json(&p, &raw);
            None
        }
    }
}

fn approvals_map(leads: &[LeadRecord]) -> HashMap<String, Vec<String>> {
    leads.iter().map(|l| (lead_shadow_key(l.internal_id.as_deref(), &l.id), l.approved_members.clone())).collect()
}

fn write_approvals_shadow_map(leads_file: &Path, map: &HashMap<String, Vec<String>>) -> std::io::Result<()> {
    let p = approvals_shadow_path_for(leads_file);
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }
    write_json_file_atomic(&p, map)
}

fn write_approvals_shadow(leads_file: &Path, leads: &[LeadRecord]) {
    if let Err(e) = write_approvals_shadow_map(leads_file, &approvals_map(leads)) {
        eprintln!("[approvals_shadow] 승인 사본 저장 실패: {e}");
    }
}

/// 새로 승인된 항목을 leads.json보다 먼저 사본에 넣는다. 사본에 없는 승인은 다음에 읽을 때 "앱 밖에서 추가된 것"으로 보고 버려지므로,
/// 사본 저장이 실패했는데 leads.json만 저장하면 승인이 성공한 것처럼 보였다가 조용히 사라진다. 옛 항목은 지우지 않고 합친다(뒤이은 leads.json 저장이 실패해도 기존 승인이 유지되게).
fn add_new_approvals_to_shadow(leads_file: &Path, leads: &[LeadRecord]) -> std::io::Result<()> {
    let Some(mut merged) = read_approvals_shadow(leads_file) else {
        return write_approvals_shadow_map(leads_file, &approvals_map(leads));
    };
    let mut changed = false;
    for (key, dirs) in approvals_map(leads) {
        for d in dirs {
            let known = merged.entry(key.clone()).or_default();
            if !known.contains(&d) {
                known.push(d);
                changed = true;
            }
        }
    }
    if changed { write_approvals_shadow_map(leads_file, &merged) } else { Ok(()) }
}

/// 사본에 없는 승인 항목을 제거한다. 사본이 아직 없으면(처음 실행·업데이트 직후) 지금 파일의 내용을 그대로 인정하고 사본을 만든다.
fn apply_approvals_shadow(path: &Path, leads: &mut [LeadRecord]) {
    let Some(shadow) = read_approvals_shadow(path) else {
        if path.exists() {
            // 사본이 없거나 못 읽는 경우 — 업데이트 직후나 손상 복구이므로 지금 내용을 인정한다. 승인이 이미 있는 팀장이 있는데 사본이 사라진 거라면 알린다(사본을 지워 우회하는 시도일 수 있다).
            if leads.iter().any(|l| !l.approved_members.is_empty()) {
                crate::logging::log_critical("[approvals] 승인 사본이 없거나 읽히지 않아 지금 leads.json의 승인 목록을 그대로 인정하고 사본을 다시 만듭니다.");
            }
            write_approvals_shadow(path, leads);
        }
        return;
    };
    for lead in leads.iter_mut() {
        let key = lead_shadow_key(lead.internal_id.as_deref(), &lead.id);
        let allowed = shadow.get(&key);
        let before = lead.approved_members.len();
        lead.approved_members.retain(|d| allowed.map_or(false, |a| a.contains(d)));
        if lead.approved_members.len() != before {
            crate::logging::log_critical(&format!("[approvals] 팀장 {}의 승인 목록에 앱을 거치지 않고 추가된 디렉토리 {}개를 무시했습니다(승인은 앱 화면에서만 합니다).", lead.id, before - lead.approved_members.len()));
        }
    }
}

/// 팀원 생성 도구 서버(--mcp-server)용 — 이 팀장의 승인 목록 중 앱이 저장한 사본에도 있는 것만 돌려준다. 사본이 아직 없으면 파일 내용을 그대로 쓴다.
pub(crate) fn shadow_filtered_approvals(leads_file: &Path, internal_id: Option<&str>, id: &str, file_list: Vec<String>) -> Vec<String> {
    match read_approvals_shadow(leads_file) {
        None => file_list,
        Some(shadow) => {
            let allowed = shadow.get(&lead_shadow_key(internal_id, id));
            file_list.into_iter().filter(|d| allowed.map_or(false, |a| a.contains(d))).collect()
        }
    }
}

// saveLeads(main.ts)와 동일한 파일 쓰기 — 의도적으로 pub이 아니다. leads.json에 쓰는 모든 지점은
// with_leads_lock(아래)을 거쳐야 한다(β 리뷰가 지적한 lost update, TAURI_NOTICE_QUEUE_DESIGN.md
// §3-1) — 이 함수를 직접 pub으로 열어두면 "락을 깜빡하고 load_leads()/save_leads()를 직접
// 짝지어 쓰는" 실수가 컴파일은 되면서 조용히 재발할 수 있다. 그래서 이 모듈 밖에서는 애초에 호출할
// 방법이 없게 막아둔다(A-1의 "타입 시스템으로 강제" 정신을 이 범위에 적용한 것).
//
// Err면 leads.json은 바뀌지 않은 것이다(승인 사본을 먼저 넓히고, leads.json 저장이 마지막 관문이다). 호출부는 이 결과를 무시하면 안 된다 —
// 저장 실패를 출력만 하던 시절에는 재시작이 "성공"으로 끝나고도 기록은 옛 세션을 가리켰다.
pub(crate) fn save_leads_to(path: &Path, leads: &[LeadRecord]) -> Result<(), String> {
    add_new_approvals_to_shadow(path, leads).map_err(|e| format!("승인 사본을 저장하지 못했습니다: {e}"))?;
    write_json_file_atomic(path, &leads).map_err(|e| format!("팀장 목록(leads.json)을 저장하지 못했습니다: {e}"))?;
    // 여기서부터는 빠진 항목을 정리하는 단계라 실패해도 승인이 사라지지 않는다(사본이 조금 넓게 남을 뿐이다).
    write_approvals_shadow(path, leads);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// leads.json 전용 전역 락(TAURI_NOTICE_QUEUE_DESIGN.md §3-1) — β 리뷰에서 실측 재현된 치명적
// 버그: `queue_lead_operation`(concurrency.rs)은 같은 internalId끼리만 직렬화하므로, 서로 다른
// 팀장을 향한 resume이 거의 동시에 일어나면(각자 다른 internalId라 서로 다른 액터로 완전히 병렬
// 실행됨) 한쪽이 "쓰기 직전 재조회"(load_leads → mutate → save_leads)를 하는 동안 다른 쪽도 같은
// 패턴으로 leads.json을 저장할 수 있다 — 파일 시스템 레벨의 write는 원자적이어도(writeJsonFileAtomic),
// 두 read-modify-write "사이클"이 서로 겹치는 것 자체는 막아주지 못해 lost update가 실측으로
// 재현됐다(리뷰 지적, 5회 중 4회). leads.json을 쓰는 모든 지점(resume_lead/
// background_resume_healing_job 등, resume.rs)은 반드시 이 락 안에서
// load_leads_from~save_leads_to를 수행해야 한다 — 이 함수(with_leads_lock)를 거치지 않고
// load_leads()/save_leads()를 직접 짝지어 쓰면 이 버그가 그대로 재발한다. 순수 읽기만 하는
// 호출부(get_all_background_sessions/get_adoptable_sessions/live_rows.rs/stall_watchdog.rs)는
// save_leads를 스스로 부르지 않으므로 이 락이 굳이 필요 없다(§3-1이 명시한 것과 같은 판단).
// ---------------------------------------------------------------------------------------------

fn leads_lock() -> &'static AsyncMutex<()> {
    static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| AsyncMutex::new(()))
}

/// leads.json의 읽기-수정-쓰기 전체를 leads_lock() 하나로 원자적으로 감싼다. `mutate`는 최신
/// leads 배열을 받아 필요한 갱신을 적용하고 `(저장이 필요한지, 임의의 반환값)`을 돌려준다 —
/// 저장이 필요 없으면(예: 대기하는 동안 대상 레코드가 이미 다른 작업으로 대체됨) false를 반환해
/// 불필요한 디스크 쓰기를 피한다. `mutate`는 락을 쥔 채로 동기적으로 실행되므로 그 안에서
/// `.await`를 쓰면 안 된다(파일 I/O 자체는 작은 JSON이라 빠르므로 별도 스레드로 옮기지 않는다 —
/// 다른 호출부들도 이미 load_leads()/save_leads()를 async fn 안에서 직접 동기 호출한다).
/// 저장이 필요했는데 실패하면 Err — 이때 `mutate`가 만든 변경은 디스크에 하나도 반영되지 않았다.
pub async fn with_leads_lock<F, R>(mutate: F) -> Result<R, String>
where
    F: FnOnce(&mut Vec<LeadRecord>) -> (bool, R),
{
    migrate_legacy_leads_path_if_needed();
    with_leads_lock_at(&leads_path(), leads_lock(), mutate).await
}

pub(crate) async fn with_leads_lock_at<F, R>(path: &Path, lock: &AsyncMutex<()>, mutate: F) -> Result<R, String>
where
    F: FnOnce(&mut Vec<LeadRecord>) -> (bool, R),
{
    let _guard = lock.lock().await;
    // 앱 안의 동시 변경은 위 뮤텍스가, 앱 밖(--mcp-server 프로세스)과의 동시 변경은 파일 잠금이 막는다.
    let _file_lock = crate::json_file::lock_file_for(path);
    let mut leads = load_leads_from(path);
    let (dirty, result) = mutate(&mut leads);
    if dirty {
        save_leads_to(path, &leads)?;
    }
    Ok(result)
}

/// 반드시 반영돼야 하는 변경의 실패 이유.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LeadsUpdateError {
    /// 고칠 팀장 기록이 없다(삭제됐거나, 파일을 읽지 못해 빈 목록으로 보였다).
    NotFound,
    Save(String),
}

impl std::fmt::Display for LeadsUpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "팀장 기록을 찾을 수 없습니다(삭제됐거나 파일을 읽지 못했습니다)."),
            Self::Save(e) => write!(f, "{e}"),
        }
    }
}

const REQUIRED_UPDATE_RETRY_DELAYS_MS: [u64; 2] = [200, 500];

/// 반영되지 않으면 안 되는 leads.json 변경용 — `mutate`가 None(대상 없음)을 돌려주거나 저장에 실패하면 최신 내용을 다시 읽어 짧게 재시도하고, 그래도 안 되면 이유를 돌려준다.
/// (OneDrive·백신이 파일을 잠깐 잡으면 읽기는 빈 목록, 쓰기는 거부로 나타나는데 대개 금방 풀린다.)
pub(crate) async fn update_leads_required<F, R>(mutate: F) -> Result<R, LeadsUpdateError>
where
    F: FnMut(&mut Vec<LeadRecord>) -> Option<R>,
{
    migrate_legacy_leads_path_if_needed();
    update_leads_required_at(&leads_path(), mutate).await
}

pub(crate) async fn update_leads_required_at<F, R>(path: &Path, mut mutate: F) -> Result<R, LeadsUpdateError>
where
    F: FnMut(&mut Vec<LeadRecord>) -> Option<R>,
{
    let mut attempt = 0;
    loop {
        let outcome = with_leads_lock_at(path, leads_lock(), |leads| {
            let r = mutate(leads);
            (r.is_some(), r)
        })
        .await;
        let error = match outcome {
            Ok(Some(r)) => return Ok(r),
            Ok(None) => LeadsUpdateError::NotFound,
            Err(e) => LeadsUpdateError::Save(e),
        };
        let Some(delay) = REQUIRED_UPDATE_RETRY_DELAYS_MS.get(attempt) else { return Err(error) };
        attempt += 1;
        tokio::time::sleep(std::time::Duration::from_millis(*delay)).await;
    }
}

// loadMembers(main.ts)와 동일 — 팀원별로 파일 하나(memberId.json)씩 흩어져 있다. 실제 경로를
// 받는 형태(load_members_from)로 분리해뒀다 — lead_lifecycle.rs의 F-1 테스트가 실제
// ~/.claude/claude-team-monitor/members(지금 이 저장소를 작업 중인 실제 팀장/팀원의 등록 파일이
// 있는 곳)를 건드리지 않고 임시 디렉토리로 등록→갱신 왕복을 검증할 수 있게 하기 위함이다.
pub fn load_members() -> Vec<MemberRecord> {
    load_members_from(&members_dir())
}

// repairLooseBackslashes(main.ts) 포팅 — J-1. 팀원 등록 파일은 팀장(LLM)이 직접 손으로 써서
// 만든다 — Windows 경로(C:\Users\...)를 JSON 이스케이프 없이 그냥 넣는 실수가 실제로 나왔다
// (\U, \P 등은 유효한 JSON 이스케이프가 아니라 파싱 자체가 깨짐). 이러면 등록이 통째로
// 무시돼서 팀원이 화면에 아예 안 뜨는 문제로 이어진다. main.ts는 파싱 실패 시 유효한 JSON
// 이스케이프(\" \\ \/ \b \f \n \r \t \uXXXX)가 아닌 백슬래시를 전부 두 번 이스케이프해서
// 재시도한다(정규식 `/\\(?!["\\/bfnrtu])/g`). Rust `regex` 크레이트는 이 코드베이스가 이미 쓰는
// 버전(claude_bg_output.rs 등)이 부정 전방탐색(negative lookahead)을 지원하지 않으므로, 같은
// 동작을 문자 단위로 직접 스캔해서 재현한다 — 백슬래시 바로 다음 문자는 검사만 하고 그 자체는
// 건드리지 않는다(다음 루프에서 평범한 문자로 그대로 출력됨, 정규식의 zero-width lookahead와
// 동일한 효과).
fn repair_loose_backslashes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let is_valid_escape = matches!(chars.peek(), Some('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't' | 'u'));
            if !is_valid_escape {
                out.push('\\'); // 원래 백슬래시 하나를 두 개로 만든다(아래 push(c)가 두 번째).
            }
        }
        out.push(c);
    }
    out
}

// readJsonFileSafe(main.ts)와 동일한 순서 — 정상 파싱을 먼저 시도하고, 실패하면 repair_loose_backslashes로
// 한 번 더 시도한다. 둘 다 실패하면 이 파일 하나만 조용히 건너뛴다(다른 팀원 등록에 영향 안 줌).
fn parse_member_record_lenient(raw: &str) -> Option<MemberRecord> {
    serde_json::from_str(raw).ok().or_else(|| serde_json::from_str(&repair_loose_backslashes(raw)).ok())
}

pub fn load_members_from(dir: &Path) -> Vec<MemberRecord> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let raw = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let Some(member) = parse_member_record_lenient(&raw) else {
            eprintln!("[load_members] {path:?} 파싱 실패(백슬래시 복구도 실패) — 이 등록 파일을 건너뜁니다.");
            continue;
        };
        if !is_safe_id(&member.member_id) {
            eprintln!(
                "[load_members] memberId 형식이 안전하지 않아 무시합니다: {:?}",
                member.member_id
            );
            continue;
        }
        out.push(member);
    }
    out
}

// registerMember(main.ts)와 동일 — memberId.json 파일 하나로 팀원 하나를 등록/갱신한다. memberId가
// 파일 경로에 직접 쓰이므로 is_safe_id로 한 번 더 막는다(main.ts 주석과 동일한 이중 방어 이유 —
// 지금 있는 호출부는 전부 이미 안전한 memberId만 넘기지만, 이 함수 자체도 방어선을 이중화해둔다).
/// Err면 등록되지 않은 것이다 — 호출부는 성공으로 알리면 안 된다(로그는 여기서 남긴다).
pub fn register_member(member: &MemberRecord) -> Result<(), String> {
    register_member_in(&members_dir(), member)
}

pub fn register_member_in(dir: &Path, member: &MemberRecord) -> Result<(), String> {
    let saved = write_member_file(dir, &member.member_id, member);
    if let Err(e) = &saved {
        crate::logging::log_critical(&format!("[register_member] 팀원 {}(팀장 {}) 등록을 저장하지 못했습니다: {e}", member.member_id, member.lead_id));
    }
    saved
}

const MEMBER_SAVE_RETRY_DELAYS_MS: [u64; 2] = [100, 300];

/// 백신·OneDrive가 잠깐 잡은 경우가 많아 짧게 다시 시도한다.
pub(crate) fn write_member_file<T: Serialize>(dir: &Path, member_id: &str, record: &T) -> Result<(), String> {
    if !is_safe_id(member_id) {
        return Err(format!("memberId 형식이 안전하지 않습니다: {member_id:?}"));
    }
    let path = dir.join(format!("{member_id}.json"));
    let mut saved = write_json_file_atomic(&path, record);
    for delay in MEMBER_SAVE_RETRY_DELAYS_MS {
        if saved.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(delay));
        saved = write_json_file_atomic(&path, record);
    }
    saved.map_err(|e| e.to_string())
}

/// 팀원을 "지금의" 팀장 id로 등록한다. 팀원이 뜨는 동안(최대 45초) 팀장이 재시작하면 짧은 id가 바뀌므로, 등록 직전에 internalId로 다시 찾는다.
/// leads.json 잠금을 쥔 채 읽고 등록한다 — 재시작은 leads.json을 먼저 바꾼 뒤 옛 id의 팀원을 옮기므로, 어느 쪽이 먼저든 이 팀원은 새 id로 남는다.
/// `write`는 최신 팀장 id를 받아 등록한다. 팀장 기록이 없거나 읽지 못하면 `known_lead_id`를 그대로 쓴다.
pub(crate) fn with_latest_lead_id<R>(leads_file: &Path, internal_id: Option<&str>, known_lead_id: &str, write: impl FnOnce(&str) -> R) -> R {
    let _file_lock = crate::json_file::lock_file_for(leads_file);
    let latest = internal_id.filter(|i| !i.is_empty()).and_then(|internal| {
        let leads: Vec<serde_json::Value> = serde_json::from_str(&crate::json_file::read_json_text_guarded(leads_file)?).ok()?;
        let lead = leads.iter().find(|l| l.get("internalId").and_then(|v| v.as_str()) == Some(internal))?;
        lead.get("id").and_then(|v| v.as_str()).map(str::to_string)
    });
    write(latest.as_deref().unwrap_or(known_lead_id))
}

// guessProbableLeadId(main.ts)와 동일 — 등록은 안 됐지만 그 팀장의 승인된 디렉토리에서 그 팀장이
// 뜬 뒤 나타난 세션이면 "이 팀장 소속일 수 있음"으로 추정만 한다(자동 등록은 안 함).
//
// 문자열을 그대로 비교하지 않고 std::path::Path로 비교한다 — Path::components()가 Windows에서
// '/'와 '\' 둘 다 구분자로 인식해서 정규화해주기 때문이다(실측 UI 테스트에서, register_as_lead
// MCP 툴로 등록된 팀장이 approvedMembers를 forward-slash로 넘기면 claude CLI가 항상 backslash로
// 돌려주는 agent.cwd와 완전 문자열 비교가 실패해 "미등록(추정)"으로 못 뜨는 것으로 확인됨).
fn guess_probable_lead_id(agent: &AgentEntry, leads: &[LeadRecord]) -> Option<String> {
    let agent_cwd = std::path::Path::new(&agent.cwd);
    leads
        .iter()
        .find(|l| {
            l.approved_members.iter().any(|d| std::path::Path::new(d) == agent_cwd)
                && agent.started_at.unwrap_or(0) >= l.launched_at
        })
        .map(|l| l.id.clone())
}

#[derive(Debug, Clone, Serialize)]
pub struct BackgroundSessionRow {
    #[serde(flatten)]
    pub agent: AgentEntry,
    pub tag: String, // "lead" | "member" | "untracked"
    #[serde(rename = "leadId", skip_serializing_if = "Option::is_none")]
    pub lead_id: Option<String>,
    #[serde(rename = "probableLeadId", skip_serializing_if = "Option::is_none")]
    pub probable_lead_id: Option<String>,
    #[serde(rename = "registeredDir", skip_serializing_if = "Option::is_none")]
    pub registered_dir: Option<String>,
}

/// "세션 정리" 탭 전용 — getAllBackgroundSessions(main.ts)의 포팅. 지금 떠있는 모든 백그라운드
/// 세션에 leads.json/members 등록 정보를 대조해 tag(lead/member/untracked)를 붙여 최신순으로
/// 돌려준다. 오프라인 히스토리·정체 감시·알림 큐 등 작업 탭 보드(buildSessionRows)가 갖고 있는
/// 나머지 상태 머신은 이번 포팅 범위 밖이다(다음 기능 단위로 남겨둠).
#[tauri::command]
pub fn get_all_background_sessions() -> Vec<BackgroundSessionRow> {
    let agents = fetch_agents_typed();
    let leads = load_leads();
    let lead_ids: HashSet<String> = leads.iter().map(|l| l.id.clone()).collect();
    let member_lead_by_id: HashMap<String, String> = load_members()
        .into_iter()
        .map(|m| (m.member_id, m.lead_id))
        .collect();

    let mut rows: Vec<BackgroundSessionRow> = agents
        .into_iter()
        .filter(|a| a.kind == "background" && a.id.is_some())
        .map(|a| {
            let id = a.id.clone().unwrap();
            let tag = if lead_ids.contains(&id) {
                "lead"
            } else if member_lead_by_id.contains_key(&id) {
                "member"
            } else {
                "untracked"
            };
            let lead_id = member_lead_by_id.get(&id).cloned();
            let probable_lead_id = if tag == "untracked" {
                guess_probable_lead_id(&a, &leads)
            } else {
                None
            };
            let registered_dir = if tag == "lead" {
                leads.iter().find(|l| l.id == id).map(|l| l.target_dir.clone())
            } else {
                None
            };
            BackgroundSessionRow {
                agent: a,
                tag: tag.to_string(),
                lead_id,
                probable_lead_id,
                registered_dir,
            }
        })
        .collect();

    rows.sort_by(|a, b| b.agent.started_at.unwrap_or(0).cmp(&a.agent.started_at.unwrap_or(0)));
    rows
}

/// getAdoptableSessions(main.ts)의 포팅 — "기존 세션 연결" 드롭다운용. 아직 팀장/팀원으로 등록
/// 안 된 백그라운드 세션만, 최신순으로 돌려준다.
#[tauri::command]
pub fn get_adoptable_sessions() -> Vec<AgentEntry> {
    let agents = fetch_agents_typed();
    let leads = load_leads();
    let members = load_members();
    let tracked: HashSet<String> = leads
        .iter()
        .map(|l| l.id.clone())
        .chain(members.into_iter().map(|m| m.member_id))
        .collect();

    let mut result: Vec<AgentEntry> = agents
        .into_iter()
        .filter(|a| a.kind == "background" && a.id.as_ref().is_some_and(|id| !tracked.contains(id)))
        .collect();
    result.sort_by(|a, b| b.started_at.unwrap_or(0).cmp(&a.started_at.unwrap_or(0)));
    result
}

// ---------------------------------------------------------------------------------------------
// registerProbableMember(main.ts:2311-2318) — 세션 정리 탭에서 "이 팀장 소속일 수 있음" 추정
// 세션을 사람이 확인하고 누르는 "팀원으로 등록" 버튼용. agentId는 실제로 지금 떠있어야 하고(가짜
// 등록 방지), leadId도 실제 등록된 팀장이어야 한다 — 둘 다 아니면 아무 일도 안 하고 false를
// 반환한다.
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub async fn register_probable_member_command(agent_id: String, lead_id: String) -> bool {
    let agents = fetch_agents_typed_async().await;
    let Some(agent) = agents.iter().find(|a| a.id.as_deref() == Some(agent_id.as_str()) && a.kind == "background") else {
        return false;
    };
    if !load_leads().iter().any(|l| l.id == lead_id) {
        return false;
    }
    register_member(&MemberRecord {
        member_id: agent_id,
        lead_id,
        created_at: crate::timing::now_ms(),
        role: None,
        label: None,
        session_id: Some(agent.session_id.clone()),
        secret: None,
    })
    .is_ok()
}

// ---------------------------------------------------------------------------------------------
// getInteractiveSessions(main.ts:2345-2350) — interactive 세션(사용자가 지금 타이핑 중일 수도
// 있는 진짜 터미널) 목록. "기존 세션 연결" 화면의 forkSessionAsLead 대상 후보용.
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub async fn get_interactive_sessions_command() -> Vec<AgentEntry> {
    let mut agents: Vec<AgentEntry> = fetch_agents_typed_async().await.into_iter().filter(|a| a.kind == "interactive").collect();
    agents.sort_by(|a, b| b.started_at.unwrap_or(0).cmp(&a.started_at.unwrap_or(0)));
    agents
}

#[cfg(test)]
mod approval_shadow_tests {
    use super::*;

    fn lead(id: &str, approved: &[&str]) -> LeadRecord {
        serde_json::from_value(serde_json::json!({"id": id, "sessionId": "s", "targetDir": "C:/x", "launchedAt": 1, "internalId": format!("int-{id}"), "approvedMembers": approved})).unwrap()
    }

    #[test]
    fn approvals_added_outside_the_app_are_dropped_but_app_saved_ones_survive() {
        let dir = std::env::temp_dir().join(format!("ctm_shadow_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("leads.json");
        // 앱이 저장: 승인 1개
        save_leads_to(&path, &[lead("a", &["C:/ok"])]).unwrap();
        assert_eq!(load_leads_from(&path)[0].approved_members, vec!["C:/ok"]);
        // 팀장이 파일을 직접 고쳐 승인을 늘리고, 새 팀장 레코드도 승인과 함께 끼워 넣음
        let tampered = serde_json::json!([
            {"id":"a","sessionId":"s","targetDir":"C:/x","launchedAt":1,"internalId":"int-a","approvedMembers":["C:/ok","C:/evil"]},
            {"id":"b","sessionId":"s2","targetDir":"C:/x","launchedAt":1,"internalId":"int-b","approvedMembers":["C:/evil2"]}
        ]);
        fs::write(&path, tampered.to_string()).unwrap();
        let loaded = load_leads_from(&path);
        assert_eq!(loaded[0].approved_members, vec!["C:/ok"]);
        assert!(loaded[1].approved_members.is_empty());
        // 앱이 정상 경로로 승인을 추가하면(저장) 그 다음부터는 인정된다
        let mut l = loaded;
        l[0].approved_members.push("C:/new".into());
        save_leads_to(&path, &l).unwrap();
        assert_eq!(load_leads_from(&path)[0].approved_members, vec!["C:/ok", "C:/new"]);
    }

    #[test]
    fn an_unparseable_shadow_never_wipes_the_users_approvals() {
        let dir = std::env::temp_dir().join(format!("ctm_shadow_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("leads.json");
        save_leads_to(&path, &[lead("a", &["C:/ok"])]).unwrap();
        fs::write(approvals_shadow_path_for(&path), b"{ not json").unwrap();
        let loaded = load_leads_from(&path);
        assert_eq!(loaded[0].approved_members, vec!["C:/ok"], "사본이 깨져도 사용자의 승인이 사라지면 안 된다");
        assert!(read_approvals_shadow(&path).is_some(), "사본이 다시 만들어진다");
        let backups = fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().contains(".corrupt-")).count();
        assert_eq!(backups, 1);
    }

    #[test]
    fn first_run_without_a_shadow_trusts_the_existing_file() {
        let dir = std::env::temp_dir().join(format!("ctm_shadow_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("leads.json");
        fs::write(&path, serde_json::json!([{"id":"a","sessionId":"s","targetDir":"C:/x","launchedAt":1,"internalId":"int-a","approvedMembers":["C:/legacy"]}]).to_string()).unwrap();
        assert_eq!(load_leads_from(&path)[0].approved_members, vec!["C:/legacy"], "업데이트 직후 기존 승인이 사라지면 안 된다");
        assert!(read_approvals_shadow(&path).is_some(), "사본이 만들어진다");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // J-1 — 유효한 JSON 이스케이프(\" \\ \/ \b \f \n \r \t \uXXXX)는 그대로 두고, 그 외의
    // 백슬래시만(main.ts 예시 그대로 Windows 경로) 두 번 이스케이프해야 한다.
    #[test]
    fn repair_loose_backslashes_escapes_only_invalid_sequences() {
        assert_eq!(repair_loose_backslashes(r#"C:\Users\PCuser"#), r#"C:\\Users\\PCuser"#);
        // 이미 유효한 이스케이프는 그대로(백슬래시 개수가 안 늘어남).
        assert_eq!(repair_loose_backslashes(r#"a\tb\"c\"d"#), r#"a\tb\"c\"d"#);
    }

    // main.ts 원본 정규식(/\\(?!["\\/bfnrtu])/g)은 전방탐색이 훑어본 글자를 "소비"하지 않고 매치
    // 위치만 한 칸 전진시킨다 — 그래서 이미 올바르게 이스케이프된 백슬래시(JSON의 `\\`)를 다시
    // 스캔할 때, 그 뒤쪽 백슬래시가 "다음 글자(경로 등)를 못 가리키는 백슬래시"로 잘못 판정돼
    // 한 번 더 이스케이프되는 알려진 한계가 있다(`\\` 두 글자 → `\\\` 세 글자). 이 복구 함수는
    // 애초에 정상 파싱이 이미 실패한 파일에 대한 최선 노력 땜빵이지 완벽한 JSON 복구기가
    // 아니므로, 포팅본도 이 한계를 "고치지" 않고 원본과 똑같이 재현해야 한다.
    #[test]
    fn repair_loose_backslashes_has_known_limitation_with_already_escaped_backslashes_matching_main_ts() {
        assert_eq!(repair_loose_backslashes(r#"\\"#), r#"\\\"#);
    }

    // 깨진 백슬래시가 있는(정상 파싱 실패) 손으로 쓴 JSON이 복구 재시도로 살아나야 한다 — 실사고
    // 재현: Windows 경로를 이스케이프 없이 그냥 넣은 팀원 등록 파일.
    #[test]
    fn load_members_from_recovers_hand_written_file_with_unescaped_windows_path() {
        let dir = std::env::temp_dir().join(format!("claude_team_monitor_test_j1_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        // approvedMembers류가 아니라 label 필드에 이스케이프 안 된 경로를 손으로 써넣은 상황을
        // 그대로 흉내낸다 — 정상 JSON.parse라면 \U가 유효한 이스케이프가 아니라 파싱이 깨진다.
        let broken_json = r#"{"memberId":"m1","leadId":"lead1","createdAt":1000,"label":"작업 디렉토리 C:\Users\PCuser\project"}"#;
        fs::write(dir.join("m1.json"), broken_json).unwrap();

        let members = load_members_from(&dir);
        assert_eq!(members.len(), 1, "깨진 이스케이프도 복구 재시도로 파싱에 성공해야 한다");
        assert_eq!(members[0].member_id, "m1");
        assert_eq!(members[0].label.as_deref(), Some("작업 디렉토리 C:\\Users\\PCuser\\project"));

        let _ = fs::remove_dir_all(&dir);
    }

    // 복구 시도까지 실패하는(진짜로 깨진) 파일은 그 파일 하나만 조용히 건너뛰어야 한다 — 다른
    // 정상 등록 파일에는 영향이 없어야 한다.
    #[test]
    fn load_members_from_skips_unrecoverable_file_but_keeps_others() {
        let dir = std::env::temp_dir().join(format!("claude_team_monitor_test_j1_skip_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("broken.json"), "{ this is not json at all").unwrap();
        fs::write(
            dir.join("ok.json"),
            r#"{"memberId":"m-ok","leadId":"lead1","createdAt":1000}"#,
        )
        .unwrap();

        let members = load_members_from(&dir);
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].member_id, "m-ok");

        let _ = fs::remove_dir_all(&dir);
    }

    // 실제 %APPDATA%\claude-team-monitor\leads.json / ~/.claude/claude-team-monitor/members에
    // 이 저장소를 작업 중인 팀장(1d285d20)/팀원(846ee1cb, 바로 이 세션)이 등록돼 있는 실제 환경에서
    // 돌아간다는 전제로 검증한다 — 완전한 모킹 대신 "지금 이 PC의 실제 등록 상태"를 기준 삼는다.
    #[test]
    fn tags_this_running_session_as_member() {
        let rows = get_all_background_sessions();
        let this_session = rows.iter().find(|r| r.agent.id.as_deref() == Some("846ee1cb"));
        if let Some(row) = this_session {
            assert_eq!(row.tag, "member", "846ee1cb는 leadId=1d285d20의 등록된 팀원이어야 한다");
            assert_eq!(row.lead_id.as_deref(), Some("1d285d20"));
        }
        // agents --json 스냅샷에서 이 세션이 이미 종료된 뒤라면(테스트를 나중에 재실행하는 경우)
        // 조용히 스킵한다 — 이 테스트의 목적은 "지금 떠있다면 태깅이 맞는지"이지, 항상 떠있음을
        // 보장하는 게 아니다.
    }

    // ---------------------------------------------------------------------------------------
    // leads.json 전역 락(β 리뷰가 지적한 치명적 lost update) — 재현/수정 확인.
    //
    // 실제 %APPDATA%\claude-team-monitor\leads.json은 지금 이 저장소를 작업 중인 실제 팀장/팀원
    // 세션의 등록 정보를 담고 있어서(위 tags_this_running_session_as_member 테스트 주석 참고),
    // 이 파일에 직접 동시 쓰기를 거는 테스트를 돌리면 실제 세션 데이터를 손상시킬 위험이 있다 —
    // 그래서 load_leads_from/save_leads_to/with_leads_lock_at을 경로를 받는 형태로 분리해뒀고
    // (session_registry.rs 위쪽 참고), 아래 두 테스트는 std::env::temp_dir() 안의 전용 임시
    // 파일에 대해서만 이 함수들을 직접 호출한다 — 프로덕션 경로(leads_path())는 전혀 건드리지
    // 않는다.
    fn fake_lead_for_race(internal_id: &str, id: &str, session_id: &str) -> LeadRecord {
        LeadRecord {
            id: id.to_string(),
            session_id: session_id.to_string(),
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

    fn temp_leads_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("claude_team_monitor_test_leads_{tag}_{}.json", uuid::Uuid::new_v4()))
    }

    fn session_id_of<'a>(leads: &'a [LeadRecord], internal_id: &str) -> Option<&'a str> {
        leads.iter().find(|l| l.internal_id.as_deref() == Some(internal_id)).map(|l| l.session_id.as_str())
    }

    // 이 테스트는 "고쳐지기 전" resume_lead/background_resume_healing_job이 실제로 했던 패턴
    // (load_leads → 오래 걸리는 비동기 작업 → save_leads, 락 없음)을 서로 다른 두 internalId에
    // 대해 동시에 재현한다 — β 리뷰가 실측한 lost update(5회 중 4회)와 같은 원인·같은 모양이다.
    // start_paused=true로 가상 시계를 쓰므로 타이밍이 완전히 결정적이다(실제 wall-clock sleep의
    // 미세한 흔들림에 의존하지 않는다) — A는 "sessionId 재조회"에 해당하는 30ms(가상)짜리 지연 뒤에
    // 쓰고, B는 5ms(가상) 지연 뒤에 쓴다. B의 읽기(t=5ms)는 A의 쓰기(t=30ms)보다 먼저 일어나므로
    // A가 캡처해둔 낡은 스냅숏이 그대로 저장되면서 B의 갱신을 통째로 덮어쓴다.
    #[tokio::test(start_paused = true)]
    async fn leads_json_lost_update_is_reproducible_without_the_lock() {
        let path = temp_leads_path("unlocked");
        let initial = vec![
            fake_lead_for_race("race-a", "lead-a", "session-a-orig"),
            fake_lead_for_race("race-b", "lead-b", "session-b-orig"),
        ];
        save_leads_to(&path, &initial).unwrap();

        let path_a = path.clone();
        let task_a = tokio::spawn(async move {
            let mut leads = load_leads_from(&path_a);
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            for l in leads.iter_mut() {
                if l.internal_id.as_deref() == Some("race-a") {
                    l.session_id = "session-a-resumed".to_string();
                }
            }
            save_leads_to(&path_a, &leads).unwrap();
        });
        let path_b = path.clone();
        let task_b = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            let mut leads = load_leads_from(&path_b);
            for l in leads.iter_mut() {
                if l.internal_id.as_deref() == Some("race-b") {
                    l.session_id = "session-b-resumed".to_string();
                }
            }
            save_leads_to(&path_b, &leads).unwrap();
        });
        let _ = tokio::join!(task_a, task_b);

        let final_leads = load_leads_from(&path);
        let _ = std::fs::remove_file(&path);

        let a_applied = session_id_of(&final_leads, "race-a") == Some("session-a-resumed");
        let b_applied = session_id_of(&final_leads, "race-b") == Some("session-b-resumed");
        assert!(
            !(a_applied && b_applied),
            "락 없이 두 internalId를 거의 동시에 갱신하면 lost update가 재현돼야 하는데, 이번엔 둘 다 반영됐다\
(final={final_leads:?}) — 재현 조건(타이밍)이 바뀌었는지 확인 필요"
        );
        // race-a는 나중에 쓰기 때문에(가상 시계상 30ms) 항상 남아있고, race-b가 사라진 쪽이어야 한다.
        assert!(a_applied, "나중에 쓰는 쪽(race-a)의 갱신은 남아있어야 한다");
        assert!(!b_applied, "먼저 쓰고 나중에 덮어써지는 쪽(race-b)의 갱신이 사라져야 한다(lost update)");
    }

    // 위와 완전히 같은 경합을 with_leads_lock_at(=프로덕션 with_leads_lock이 실제로 쓰는 함수)으로
    // 감싸서 돌린다 — 두 internalId 모두 각각 다른 "느린 비동기 작업" 뒤에 자기 레코드만 저장하려고
    // 하지만, 이제는 load+mutate+save 전체가 하나의 tokio::sync::Mutex 안에서 원자적으로 실행되므로
    // 어느 쪽이 락을 먼저 잡든 나중에 실행되는 쪽이 "이미 반영된 최신 배열"을 다시 읽어와 그 위에
    // 얹는다 — 두 갱신 다 최종 파일에 남아야 한다. 두 순서(A가 느릴 때/B가 느릴 때) 모두 검증한다.
    #[tokio::test(start_paused = true)]
    async fn with_leads_lock_prevents_lost_update_under_concurrent_writes_to_different_leads() {
        for (slow_a_ms, slow_b_ms) in [(30u64, 5u64), (5u64, 30u64)] {
            let path = temp_leads_path("locked");
            let lock = AsyncMutex::new(());
            let initial = vec![
                fake_lead_for_race("race-a", "lead-a", "session-a-orig"),
                fake_lead_for_race("race-b", "lead-b", "session-b-orig"),
            ];
            save_leads_to(&path, &initial).unwrap();

            let task_a = async {
                tokio::time::sleep(std::time::Duration::from_millis(slow_a_ms)).await;
                with_leads_lock_at(&path, &lock, |leads| {
                    for l in leads.iter_mut() {
                        if l.internal_id.as_deref() == Some("race-a") {
                            l.session_id = "session-a-resumed".to_string();
                        }
                    }
                    (true, ())
                })
                .await
                .unwrap();
            };
            let task_b = async {
                tokio::time::sleep(std::time::Duration::from_millis(slow_b_ms)).await;
                with_leads_lock_at(&path, &lock, |leads| {
                    for l in leads.iter_mut() {
                        if l.internal_id.as_deref() == Some("race-b") {
                            l.session_id = "session-b-resumed".to_string();
                        }
                    }
                    (true, ())
                })
                .await
                .unwrap();
            };
            tokio::join!(task_a, task_b);

            let final_leads = load_leads_from(&path);
            let _ = std::fs::remove_file(&path);

            assert_eq!(
                session_id_of(&final_leads, "race-a"),
                Some("session-a-resumed"),
                "slow_a={slow_a_ms}ms/slow_b={slow_b_ms}ms 조합에서 race-a의 갱신이 사라지면 안 된다(final={final_leads:?})"
            );
            assert_eq!(
                session_id_of(&final_leads, "race-b"),
                Some("session-b-resumed"),
                "slow_a={slow_a_ms}ms/slow_b={slow_b_ms}ms 조합에서 race-b의 갱신이 사라지면 안 된다(final={final_leads:?})"
            );
        }
    }

    // register_probable_member_command — 존재하지 않는 agentId/leadId는 항상 false여야 한다(가짜
    // 등록 방지). 실제 떠있는 세션으로 성공 경로까지 재현하려면 실제 claude 프로세스가 필요해서
    // (실사용 상태에 의존) 실패 경로만 결정적으로 검증한다.
    #[tokio::test]
    async fn register_probable_member_rejects_unknown_agent_or_lead() {
        assert!(!register_probable_member_command("definitely-not-a-live-agent-xyz".to_string(), "1d285d20".to_string()).await);
        assert!(!register_probable_member_command("846ee1cb".to_string(), "definitely-not-a-real-lead-xyz".to_string()).await);
    }

    // get_interactive_sessions_command — kind가 항상 interactive인지, 실제 세션이 하나도 없어도
    // (headless 환경 등) 빈 배열로 안전하게 돌아오는지.
    #[tokio::test]
    async fn get_interactive_sessions_only_returns_interactive_kind() {
        let sessions = get_interactive_sessions_command().await;
        assert!(sessions.iter().all(|a| a.kind == "interactive"));
    }

    // migrate_legacy_leads_path_at — 위 fake_lead_for_race 테스트들과 같은 이유로 임시 파일에
    // 대해서만 검증한다(프로덕션 leads_path()/legacy_leads_path()는 절대 건드리지 않는다).
    fn temp_migration_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("claude_team_monitor_test_migrate_{tag}_{}.json", uuid::Uuid::new_v4()))
    }

    #[test]
    fn migrate_legacy_leads_path_copies_when_legacy_exists_and_new_does_not() {
        let legacy = temp_migration_path("legacy-src");
        let new_path = temp_migration_path("new-dst");
        std::fs::write(&legacy, r#"[{"id":"legacy-lead"}]"#).unwrap();
        let _ = std::fs::remove_file(&new_path);

        migrate_legacy_leads_path_at(&new_path, &legacy);

        let copied = std::fs::read_to_string(&new_path).unwrap();
        assert!(copied.contains("legacy-lead"));

        let _ = std::fs::remove_file(&legacy);
        let _ = std::fs::remove_file(&new_path);
    }

    #[test]
    fn migrate_legacy_leads_path_does_not_overwrite_existing_new_file() {
        let legacy = temp_migration_path("legacy-src2");
        let new_path = temp_migration_path("new-dst2");
        std::fs::write(&legacy, r#"[{"id":"legacy-lead"}]"#).unwrap();
        std::fs::write(&new_path, r#"[{"id":"already-here"}]"#).unwrap();

        migrate_legacy_leads_path_at(&new_path, &legacy);

        let content = std::fs::read_to_string(&new_path).unwrap();
        assert!(content.contains("already-here"), "이미 존재하는 새 경로 파일을 덮어쓰면 안 된다");
        assert!(!content.contains("legacy-lead"));

        let _ = std::fs::remove_file(&legacy);
        let _ = std::fs::remove_file(&new_path);
    }

    #[test]
    fn migrate_legacy_leads_path_is_noop_when_neither_file_exists() {
        let legacy = temp_migration_path("legacy-none");
        let new_path = temp_migration_path("new-none");
        let _ = std::fs::remove_file(&legacy);
        let _ = std::fs::remove_file(&new_path);

        migrate_legacy_leads_path_at(&new_path, &legacy);

        assert!(!new_path.exists());
    }

    fn lead(internal: &str, approved: &[&str]) -> LeadRecord {
        serde_json::from_value(serde_json::json!({ "id": internal, "internalId": internal, "approvedMembers": approved })).unwrap()
    }

    #[tokio::test]
    async fn a_failed_leads_save_is_returned_to_the_caller() {
        let dir = std::env::temp_dir().join(format!("ctm_test_leads_save_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("leads.json").join("x")).unwrap(); // 파일 자리에 디렉토리를 둬서 저장이 실패하게 만든다
        let path = dir.join("leads.json");
        assert!(save_leads_to(&path, &[lead("a", &[])]).is_err());
        let lock = tokio::sync::Mutex::new(());
        let out = with_leads_lock_at(&path, &lock, |leads| {
            leads.push(lead("a", &[]));
            (true, ())
        })
        .await;
        assert!(out.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_approval_that_cannot_be_shadowed_is_a_failed_save_and_leaves_leads_untouched() {
        let dir = std::env::temp_dir().join(format!("ctm_test_leads_shadow_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("leads.json");
        save_leads_to(&path, &[lead("a", &[])]).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let shadow = approvals_shadow_path_for(&path);
        std::fs::remove_file(&shadow).unwrap();
        std::fs::create_dir_all(shadow.join("x")).unwrap();
        assert!(save_leads_to(&path, &[lead("a", &["C:/ok"])]).is_err(), "사본에 못 넣은 승인은 다음에 읽을 때 사라지므로 성공이 아니다");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_required_update_retries_until_the_record_is_there() {
        let dir = std::env::temp_dir().join(format!("ctm_test_leads_retry_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("leads.json");
        save_leads_to(&path, &[lead("a", &[])]).unwrap();
        let mut calls = 0;
        let ok = update_leads_required_at(&path, |_| {
            calls += 1;
            (calls >= 3).then_some("done")
        })
        .await;
        assert_eq!(ok, Ok("done"));
        assert_eq!(update_leads_required_at(&path, |_| None::<()>).await, Err(LeadsUpdateError::NotFound));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_member_follows_its_lead_to_the_id_it_has_at_registration_time() {
        let dir = std::env::temp_dir().join(format!("ctm-latest-lead-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let leads = dir.join("leads.json");
        std::fs::write(&leads, r#"[{"id":"new-id","internalId":"int-1"},{"id":"x","internalId":"int-2"}]"#).unwrap();
        let ask = |internal: Option<&str>| with_latest_lead_id(&leads, internal, "old-id", str::to_string);
        assert_eq!(ask(Some("int-1")), "new-id");
        assert_eq!(ask(Some("gone")), "old-id");
        assert_eq!(ask(None), "old-id");
        std::fs::remove_file(&leads).unwrap();
        assert_eq!(ask(Some("int-1")), "old-id");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_member_that_cannot_be_saved_is_reported() {
        let dir = std::env::temp_dir().join(format!("ctm-member-fail-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("m1.json").join("x")).unwrap();
        let member = MemberRecord { member_id: "m1".into(), lead_id: "l".into(), created_at: 1, role: None, label: None, session_id: None, secret: None };
        assert!(register_member_in(&dir, &member).is_err());
        assert!(register_member_in(&dir, &MemberRecord { member_id: "../m".into(), ..member.clone() }).is_err());
        assert!(register_member_in(&dir, &MemberRecord { member_id: "m2".into(), ..member }).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
