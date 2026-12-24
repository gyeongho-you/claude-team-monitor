// 팀원 생성 전용 MCP 서버(stdio) — 앱 실행 파일 자신이 `<앱 exe> --mcp-server`로 이 서버가 된다.
//
// 예전에는 이 서버가 Node.js 스크립트(src/mcp/teamMemberServer.ts → dist/teamMemberServer.js)라서 앱을 쓰는
// PC에 Node.js가 있어야 했다(일반 사용자에게 큰 진입 장벽). 같은 동작을 Rust로 옮겨 앱 exe 하나로 끝나게 했다 —
// claude CLI가 팀장 세션을 시작할 때 `--mcp-config`의 command로 이 exe를 직접 실행하고, 세션이 끝나면 같이 정리된다.
//
// 동작은 TS 서버와 같다:
//  - spawn_team_member : 사전 승인된 디렉토리에 팀원(claude --bg)을 띄우고 앱에 등록(스폰+등록을 한 번에)
//  - register_as_lead  : 터미널에서 직접 시작한 세션을 팀장으로 등록
//  - list_leads        : 등록된 팀장 목록과 SendMessage 주소 조회
// "이 프로세스가 어느 팀장인지"는 부모 프로세스(이 서버를 띄운 claude 세션 자신)의 pid로 `claude agents --json`에서
// 자기 자신을 찾아 알아낸다(실측 확인된 방식 — MCP stdio 서버는 claude 세션의 직계 자식으로 뜬다).
//
// 프로토콜: MCP stdio는 줄바꿈으로 구분된 JSON-RPC 2.0이다. 이 서버가 처리하는 것은 initialize, ping, tools/list,
// tools/call과 initialized 알림뿐이다(리소스·프롬프트는 제공하지 않는다). stdout에는 프로토콜 메시지만 쓰고, 로그는 stderr로 보낸다.

use crate::agents_json::AgentEntry;
use crate::json_file::write_json_file_atomic;
use crate::lead_lifecycle::{SECRET_MODE_CLI_ARGS, TEAM_MEMBER_BRIEFING};
use crate::member_templates::MemberTemplate;
use crate::paths::is_safe_id;
use crate::session_name::label_key;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// 앱 exe를 MCP 서버로 실행할 때 붙이는 인자.
pub const MCP_SERVER_FLAG: &str = "--mcp-server";

const SERVER_NAME: &str = "claude-team-monitor";
const SUPPORTED_PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const MEMBER_MODELS: [&str; 5] = ["default", "haiku", "sonnet", "opus", "fable"];

// ---------------------------------------------------------------------------------------------
// 바깥 세계(claude CLI, 파일, 프로세스) — 시험에서 가짜로 바꿔 끼울 수 있게 trait으로 분리한다.
// ---------------------------------------------------------------------------------------------

pub trait Backend {
    /// `claude agents --json` 결과(실패하면 에러)
    fn agents(&self) -> Result<Vec<AgentEntry>, String>;
    /// 이 서버를 띄운 부모(claude 세션)의 pid
    fn parent_pid(&self) -> Option<i64>;
    fn leads_path(&self) -> PathBuf;
    fn members_dir(&self) -> PathBuf;
    fn member_templates(&self) -> Vec<MemberTemplate> {
        Vec::new()
    }
    fn default_member_model(&self) -> &'static str {
        "default"
    }
    /// `claude --bg …`를 실행해 백그라운드 세션의 짧은 id를 돌려준다(실패하면 None)
    fn spawn_bg(&self, flags: &[String], prompt: &str, cwd: &str) -> Result<String, crate::resume::BgFailure>;
    /// 그 디렉토리가 claude 최초 실행 승인이 안 돼 있으면 이유를 돌려준다(준비됐으면 None)
    fn dir_not_ready_reason(&self, dir: &str) -> Option<String>;
    fn now_ms(&self) -> i64;
    fn random_hex8(&self) -> String;
    fn new_uuid(&self) -> String;
    fn cwd(&self) -> String;
    /// 사용 한도로 일시정지 중이면 팀장에게 돌려줄 이유
    fn block_reason(&self) -> Option<String> {
        None
    }
    /// HTTP 방식에서 토큰으로 알아낸 호출 팀장의 sessionId(stdio는 부모 pid로 찾으므로 None)
    fn caller_session_id(&self) -> Option<String> {
        None
    }
}

// ---------------------------------------------------------------------------------------------
// 도구 정의
// ---------------------------------------------------------------------------------------------

fn tool_definitions() -> Value {
    json!([
        {
            "name": "spawn_team_member",
            "title": "팀원 생성",
            "description": "새 팀원(claude --bg 백그라운드 세션)을 사전 승인된 디렉토리에 띄우고, Claude Team Monitor 앱에 자동으로 등록한다. 팀원을 만들 때는 Bash로 claude --bg를 직접 실행하지 말고 항상 이 툴을 써라 — 이 툴은 스폰과 등록을 한 번에 처리해서, 등록을 깜빡해 모니터링 화면에 팀원이 안 잡히는 사고를 원천적으로 막는다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "targetDir": {"type": "string", "description": "이 팀원이 작업할 저장소의 절대 경로. 사전 승인된 디렉토리여야 한다."},
                    "instruction": {"type": "string", "description": "이 팀원에게 줄 구체적인 작업 지시."},
                    "label": {"type": "string", "description": "이 팀원을 구분할, 사람이 읽을 수 있는 이름."},
                    "role": {"type": "string", "description": "선택: 이 팀원의 역할(예: reviewer, implementer). 화면 표시 및 팀원 자신에게도 전달된다."},
                    "model": {"type": "string", "enum": MEMBER_MODELS, "description": "선택: 이 팀원에 쓸 모델. 보통은 생략한다 — 사용자가 앱에 설정한 역할별·팀원 기본 모델이 적용된다."}
                },
                "required": ["targetDir", "instruction", "label"],
                "additionalProperties": false,
                "$schema": "http://json-schema.org/draft-07/schema#"
            }
        },
        {
            "name": "register_as_lead",
            "title": "이 세션을 팀장으로 등록",
            "description": "지금 이 claude 세션 자신을 Claude Team Monitor의 팀장으로 등록한다. 이 앱을 거치지 않고 터미널에서 곧바로 /team-lead 스킬로 시작한 세션은 처음엔 등록이 안 되어 있어서 spawn_team_member가 \"아직 등록되지 않았다\"는 에러를 돌려준다 — 그때 이 툴을 먼저 한 번 호출해 스스로를 등록해라. 이미 등록되어 있으면(이 앱을 통해 시작됐거나, 이전에 이미 이 툴을 호출한 경우) 아무것도 바꾸지 않고 그대로 성공을 반환한다.",
            "inputSchema": {
                "type": "object",
                "properties": {
                },
                "additionalProperties": false,
                "$schema": "http://json-schema.org/draft-07/schema#"
            }
        },
        {
            "name": "list_leads",
            "title": "다른 팀장 목록 조회",
            "description": "Claude Team Monitor에 등록된 팀장들의 목록을 돌려준다 — 사용자가 앱에서 붙인 이름표(label), 디렉토리, 지금 실행 중인지, 그리고 SendMessage로 그 팀장에게 메시지를 보낼 때 쓸 \"주소\"를 담는다. 사용자가 부르는 이름(\"OO 팀장한테 전해줘\")은 이름표일 수 있고, 이름표는 ListAgents의 이름과 다를 수 있다 — ListAgents에 없다고 \"없다\"고 답하지 말고 query에 그 이름을 넣어 이 툴로 확인해라. 정확히 한 명일 때만 주소를 준다. 여러 명이거나 없으면 비슷한 이름을 추측해 보내지 말고 사용자에게 물어라. 주소는 호출한 그 순간의 값이다(팀장이 재시작되거나 제목이 바뀌면 달라진다) — 보내기 직전에 다시 조회해라.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "찾을 팀장의 이름표. 공백과 대소문자 차이만 무시하고 전체가 같은 것을 찾는다(일부만 같은 것은 찾지 않는다). 오프라인 팀장도 함께 찾는다. 생략하면 전체 목록."},
                    "includeOffline": {"type": "boolean", "description": "오프라인(지금 안 떠있는) 팀장도 목록에 포함할지. 기본 false."}
                },
                "additionalProperties": false,
                "$schema": "http://json-schema.org/draft-07/schema#"
            }
        }
    ])
}

fn text_result(text: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": text.into()}]})
}

fn error_result(text: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": text.into()}], "isError": true})
}

// ---------------------------------------------------------------------------------------------
// 공용 보조
// ---------------------------------------------------------------------------------------------

/// path.resolve와 같은 효과 — 상대 경로면 cwd 기준으로 절대화하고, `.`/`..`를 글자 수준에서 정리한다(디스크를 보지 않는다).
fn resolve_path(raw: &str, cwd: &str) -> PathBuf {
    let p = Path::new(raw);
    let joined = if p.is_absolute() { p.to_path_buf() } else { Path::new(cwd).join(p) };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn same_dir(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// leads.json을 Value 그대로 다룬다 — 이 서버가 모르는 필드가 있어도 다시 쓸 때 잃어버리지 않게(앱이 쓰는 필드 집합과 어긋나도 안전).
/// 파일이 없으면 빈 목록이지만, 있는데 읽지 못했거나 해석하지 못하면 빈 목록으로 보지 않고 Err로 돌려준다 — 그 위에 새로 쓰면 등록된 팀장 전부가 사라진다.
/// 해석 못 한 내용은 덮어쓰기 전에 `.corrupt-…`로 백업한다.
fn read_leads(be: &dyn Backend) -> Result<Vec<Value>, String> {
    let path = be.leads_path();
    match crate::json_file::read_json_text_guarded(&path) {
        None if !path.exists() => Ok(Vec::new()),
        None => Err("leads.json을 지금 읽지 못했습니다 — 잠시 후 다시 시도하세요(등록 정보를 보호하려고 쓰지 않았습니다).".to_string()),
        Some(raw) if raw.trim().is_empty() => Ok(Vec::new()),
        Some(raw) => serde_json::from_str::<Vec<Value>>(&raw).map_err(|e| {
            crate::json_file::backup_corrupt_json(&path, &raw);
            format!("leads.json을 해석하지 못했습니다({e}) — 원본은 .corrupt-… 파일로 보관했습니다. 앱을 열어 상태를 확인하세요.")
        }),
    }
}

fn write_leads(be: &dyn Backend, leads: &[Value]) -> Result<(), String> {
    write_json_file_atomic(&be.leads_path(), &leads).map_err(|e| e.to_string())
}

fn lead_session_id(lead: &Value) -> &str {
    lead.get("sessionId").and_then(Value::as_str).unwrap_or("")
}

/// 이 서버를 띄운 claude 세션을 `claude agents --json`에서 찾는다.
fn find_calling_agent(be: &dyn Backend) -> Option<AgentEntry> {
    if let Some(sid) = be.caller_session_id() {
        return be.agents().ok()?.into_iter().find(|a| a.session_id == sid);
    }
    let ppid = be.parent_pid()?;
    be.agents().ok()?.into_iter().find(|a| a.pid == Some(ppid))
}

const AGENT_NOT_FOUND_FOR_SPAWN: &str = "이 MCP 서버를 실행 중인 claude 세션을 claude agents --json 목록에서 찾지 못했습니다 — --bg로 뜬 세션이 아니거나, 방금 시작돼서 아직 목록에 반영되지 않았을 수 있습니다(몇 초 후 다시 시도해보세요).";

// ---------------------------------------------------------------------------------------------
// 도구 구현
// ---------------------------------------------------------------------------------------------

/// 이 팀원에 해당하는 역할 템플릿의 모델. 이름(label)이 같은 것 → 같은 역할이면서 그 디렉토리 전용 → 같은 역할의 공용 순.
fn template_model(templates: &[MemberTemplate], lead_dir: &str, target: &Path, role: Option<&str>, label: &str, cwd: &str) -> Option<&'static str> {
    let in_dir = |d: &str| same_dir(&resolve_path(d, cwd), target);
    let usable: Vec<(&MemberTemplate, &'static str)> = templates
        .iter()
        .filter(|t| t.scope.is_empty() || t.scope == "shared" || same_dir(&resolve_path(&t.scope, cwd), &resolve_path(lead_dir, cwd)))
        .filter(|t| t.path.as_deref().map_or(true, |p| in_dir(p)))
        .filter_map(|t| MEMBER_MODELS.iter().copied().find(|m| Some(*m) == t.model.as_deref() && *m != "default").map(|m| (t, m)))
        .collect();
    let same_role = |t: &MemberTemplate| role == Some(t.role.as_str());
    usable
        .iter()
        .find(|(t, _)| t.name == label)
        .or_else(|| usable.iter().find(|(t, _)| same_role(t) && t.path.is_some()))
        .or_else(|| usable.iter().find(|(t, _)| same_role(t)))
        .map(|(_, m)| *m)
}

fn spawn_team_member(be: &dyn Backend, args: &Value) -> Value {
    let get = |k: &str| args.get(k).and_then(Value::as_str);
    let (Some(target_dir), Some(instruction), Some(label)) = (get("targetDir"), get("instruction"), get("label")) else {
        return error_result("targetDir, instruction, label은 모두 문자열로 필요합니다.");
    };
    if let Some(reason) = be.block_reason() {
        return error_result(reason);
    }
    let role = get("role").filter(|r| !r.is_empty());
    let model = get("model");

    let Some(agent) = find_calling_agent(be).filter(|a| !a.session_id.is_empty()) else {
        return error_result(AGENT_NOT_FOUND_FOR_SPAWN);
    };
    let leads = match read_leads(be) {
        Ok(l) => l,
        Err(e) => return error_result(e),
    };
    let Some(lead) = leads.iter().find(|l| lead_session_id(l) == agent.session_id) else {
        return error_result("이 세션은 아직 팀장으로 등록되지 않았습니다 — 먼저 mcp__team-monitor__register_as_lead 툴을 호출해 스스로를 등록한 뒤 다시 시도하세요.");
    };

    if instruction.trim().is_empty() {
        return error_result("instruction이 비어있습니다.");
    }
    if label.trim().is_empty() {
        return error_result("이 팀원을 구분할 label을 입력하세요.");
    }

    let cwd = be.cwd();
    let resolved = resolve_path(target_dir, &cwd);
    // 파일에 적힌 승인 중 앱이 저장한 사본에도 있는 것만 인정한다 — 팀장이 leads.json을 직접 고쳐 스스로 승인하는 우회를 막는다(session_registry.rs의 승인 사본 설명 참고).
    let file_list: Vec<String> = lead.get("approvedMembers").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let lead_internal = lead.get("internalId").and_then(Value::as_str);
    let lead_id_str = lead.get("id").and_then(Value::as_str).unwrap_or("");
    let approved_list = crate::session_registry::shadow_filtered_approvals(&be.leads_path(), lead_internal, lead_id_str, file_list);
    let approved = approved_list.iter().any(|d| same_dir(&resolve_path(d, &cwd), &resolved));
    if !approved {
        return error_result(format!(
            "\"{target_dir}\"는 사전 승인된 디렉토리 목록에 없습니다. 바로 띄우지 말고, SKILL.md의 \"새 팀원 승인 요청\" 절차(~/.claude/claude-team-monitor/requests/에 dir-approval 요청 작성 후 턴 종료)를 먼저 거치세요."
        ));
    }

    // 이 툴은 팀장이 지금 당장 실행할 실제 지시를 그대로 넘기는 구조라 "대기하지 말고 바로 시작하라"가 맞다 —
    // 앱 UI의 2단계 흐름(launch_member)에서만 쓰는 TEAM_MEMBER_STANDBY_NOTE는 붙이지 않는다.
    let role_line = role.map(|r| format!("역할: {r}\n\n")).unwrap_or_default();
    let prompt = format!("{TEAM_MEMBER_BRIEFING}\n\n{role_line}\"\"\"\n{instruction}\n\"\"\"");
    // 모델: 팀장이 직접 지정한 값 → 역할 템플릿의 모델 → 앱의 팀원 기본 → (default면 --model 없이 Claude 설정)
    let explicit = MEMBER_MODELS.iter().copied().find(|m| Some(*m) == model && *m != "default");
    let lead_dir = lead.get("targetDir").and_then(Value::as_str).unwrap_or("");
    let normalized_model = explicit
        .or_else(|| template_model(&be.member_templates(), lead_dir, &resolved, role, label, &cwd))
        .unwrap_or_else(|| MEMBER_MODELS.iter().copied().find(|m| *m == be.default_member_model()).unwrap_or("default"));

    let resolved_str = resolved.to_string_lossy().to_string();
    let not_ready = be.dir_not_ready_reason(&resolved_str);
    if let Some(reason) = &not_ready {
        eprintln!("[mcp-server] \"{resolved_str}\"는 {reason} (경고만 하고 spawn은 계속 시도합니다)");
    }

    // --name으로 고유한 이름을 주면 스폰 몇 초 뒤부터 그 이름으로 바로 SendMessage가 된다.
    let send_name = format!("tm-{}", be.random_hex8());
    let mut flags = vec!["--bg".to_string(), "--name".to_string(), send_name.clone()];
    if normalized_model != "default" {
        flags.push("--model".to_string());
        flags.push(normalized_model.to_string());
    }
    let secret = lead.get("secret").and_then(Value::as_bool).unwrap_or(false);
    if secret {
        flags.extend(SECRET_MODE_CLI_ARGS.iter().map(|s| s.to_string()));
    }
    let spawned = be.spawn_bg(&flags, &prompt, &resolved_str);
    let member_id = match spawned {
        Ok(id) => id,
        Err(failure) => return error_result(match not_ready {
            Some(reason) => format!(
                "팀원 세션 시작에 실패했습니다 — \"{resolved_str}\"에서 {reason} 이게 원인일 수 있습니다. 그 디렉토리에서 터미널로 claude를 한 번 실행해 승인창을 눌러준 뒤 다시 시도해보세요."
            ),
            None => format!("claude --bg 실행에 실패했습니다 — {} claude CLI 설치/로그인 상태 또는 대상 디렉토리를 확인하세요.", failure.describe()),
        }),
    };

    // 목록에 반영되기 전이면 sessionId는 비어 있을 수 있다(등록은 sessionId 없이도 된다).
    let session_id = be.agents().ok().and_then(|list| list.into_iter().find(|a| a.id.as_deref() == Some(member_id.as_str()))).map(|a| a.session_id).filter(|s| !s.is_empty());

    if !is_safe_id(&member_id) {
        return error_result(format!("팀원({member_id})은 떴지만 memberId 형식이 안전하지 않아 등록하지 않았습니다. 직접 ~/.claude/claude-team-monitor/members/ 에 등록을 완료하세요."));
    }
    let mut record = serde_json::Map::new();
    record.insert("memberId".into(), json!(member_id));
    record.insert("createdAt".into(), json!(be.now_ms()));
    if let Some(r) = role {
        record.insert("role".into(), json!(r));
    }
    record.insert("label".into(), json!(label.trim()));
    if let Some(s) = &session_id {
        record.insert("sessionId".into(), json!(s));
    }
    if secret {
        record.insert("secret".into(), json!(true));
    }
    let registered = crate::session_registry::with_latest_lead_id(&be.leads_path(), lead_internal, lead_id_str, |latest| {
        record.insert("leadId".into(), json!(latest));
        crate::session_registry::write_member_file(&be.members_dir(), &member_id, &record)
    });
    if let Err(e) = registered {
        crate::logging::log_critical(&format!("[mcp-server] 팀원 {member_id} 등록을 저장하지 못했습니다: {e}"));
        return error_result(format!(
            "팀원({member_id})은 떴지만 등록에 실패했습니다: {e}. 직접 ~/.claude/claude-team-monitor/members/{member_id}.json을 만들어 등록을 완료하세요."
        ));
    }

    text_result(format!(
        "팀원을 생성하고 등록했습니다. memberId: {member_id}, 이름: {label}, 역할: {}, 디렉토리: {resolved_str}, SendMessage 이름: {send_name} (스폰 직후 몇 초는 ListAgents에 아직 안 보일 수 있다)",
        role.unwrap_or("(없음)")
    ))
}

fn register_as_lead(be: &dyn Backend, args: &Value) -> Value {
    let Some(agent) = find_calling_agent(be).filter(|a| !a.session_id.is_empty() && a.id.is_some()) else {
        return error_result("이 세션을 claude agents --json 목록에서 찾지 못했습니다 — --bg로 뜬 세션이 아니거나, 방금 시작돼서 아직 목록에 반영되지 않았을 수 있습니다(몇 초 후 다시 시도해보세요).");
    };
    if agent.kind != "background" {
        return error_result("interactive(사람이 직접 타이핑하는) 세션은 팀장으로 등록할 수 없습니다 — claude --bg로 띄운 세션만 지원합니다.");
    }
    let agent_id = agent.id.clone().unwrap_or_default();
    let first = match read_leads(be) {
        Ok(l) => l,
        Err(e) => return error_result(e),
    };
    if let Some(existing) = first.iter().find(|l| lead_session_id(l) == agent.session_id) {
        let id = existing.get("id").and_then(Value::as_str).unwrap_or("");
        return text_result(format!("이미 팀장으로 등록되어 있습니다(id: {id})."));
    }
    // 승인된 디렉토리 목록은 사용자만 정한다 — 모델이 인자로 넘긴 approvedMembers는 무시한다(스스로 승인하면 승인 절차가 무의미해진다).
    // 팀원 디렉토리는 앱 화면의 승인 요청 흐름으로만 채워진다.
    let ignored_approved = args.get("approvedMembers").is_some();
    let approved: Vec<Value> = Vec::new();
    let target_dir = if agent.cwd.is_empty() { be.cwd() } else { agent.cwd.clone() };
    let new_lead = json!({
        "id": agent_id,
        "sessionId": agent.session_id,
        "targetDir": target_dir,
        "launchedAt": agent.started_at.unwrap_or_else(|| be.now_ms()),
        "approvedMembers": approved,
        "internalId": be.new_uuid(),
    });
    // 위에서 읽은 뒤 다른 팀장의 등록/변경이 먼저 반영됐을 수 있다 — 쓰기 직전에 다시 읽어 최신 상태 위에 얹는다.
    let _file_lock = crate::json_file::lock_file_for(&be.leads_path());
    let mut latest = match read_leads(be) {
        Ok(l) => l,
        Err(e) => return error_result(e),
    };
    if latest.iter().any(|l| lead_session_id(l) == agent.session_id) {
        return text_result(format!("이미 팀장으로 등록되어 있습니다(id: {agent_id})."));
    }
    latest.push(new_lead);
    if let Err(e) = write_leads(be, &latest) {
        return error_result(format!("등록에 실패했습니다: {e}"));
    }
    let note = if ignored_approved { " approvedMembers 인자는 무시했습니다 — 팀원 디렉토리는 SKILL.md의 \"새 팀원 승인 요청\" 절차로 사용자 승인을 받아야 합니다." } else { "" };
    text_result(format!("팀장으로 등록했습니다(id: {agent_id}, 디렉토리: {target_dir}).{note}"))
}

fn list_leads(be: &dyn Backend, args: &Value) -> Value {
    let include_offline = args.get("includeOffline").and_then(Value::as_bool).unwrap_or(false);
    let me = find_calling_agent(be);
    let agents = match be.agents() {
        Ok(a) => a,
        Err(_) => return error_result("claude agents --json을 읽지 못했습니다 — 잠시 후 다시 시도하세요."),
    };
    let mut name_counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for a in &agents {
        if let Some(n) = a.name.as_deref().filter(|n| !n.is_empty()) {
            *name_counts.entry(n).or_insert(0) += 1;
        }
    }
    let all_leads = match read_leads(be) {
        Ok(l) => l,
        Err(e) => return error_result(e),
    };
    let label_of = |lead: &Value| lead.get("label").and_then(Value::as_str).map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty());
    let live_of = |lead: &Value| {
        let sid = lead_session_id(lead);
        agents.iter().find(|a| !sid.is_empty() && a.session_id == sid)
    };
    // 이름표가 같은 팀장이 여럿인데 하나의 주소만 보고 보내는 일이 없게, 오프라인까지 센다.
    let twins_of = |label: &str| all_leads.iter().filter(|l| label_of(l).is_some_and(|x| label_key(&x) == label_key(label))).count();
    let describe = |lead: &Value, with_address: bool| {
        let live = live_of(lead);
        let is_me = matches!((&me, live), (Some(m), Some(l)) if m.session_id == l.session_id);
        let target_dir = lead.get("targetDir").and_then(Value::as_str).unwrap_or("");
        let dir_name = Path::new(target_dir).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let label = label_of(lead);
        let ai_title = lead.get("aiTitle").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        let twins = label.as_deref().map_or(0, twins_of);
        let title = match label {
            Some(l) if twins > 1 => format!("이름표: {l} (같은 이름표 {twins}명 — 디렉토리로 구분)"),
            Some(l) => format!("이름표: {l}"),
            None => format!("(이름표 없음){}", ai_title.map(|t| format!(" 제목: {t}")).unwrap_or_default()),
        };
        let address = match live {
            None => "오프라인 — SendMessage 불가".to_string(),
            Some(_) if is_me => "바로 너 자신 — 자기 자신에게 보내지 마라".to_string(),
            Some(_) if !with_address => "하나로 정해지지 않아 알려 주지 않음".to_string(),
            Some(l) => match l.name.as_deref().filter(|n| !n.is_empty()) {
                None => "이름 없음 — 지금은 주소를 못 잡는다".to_string(),
                Some(n) if name_counts.get(n).copied().unwrap_or(0) > 1 => format!("\"{n}\" (이름이 중복돼서 정확히 지목 불가 — 사용자에게 확인해라)"),
                Some(n) => format!("to: {}", json!(n)),
            },
        };
        let status = match live {
            Some(l) => l.status.clone().filter(|s| !s.is_empty()).or_else(|| l.state.clone().filter(|s| !s.is_empty())).unwrap_or_else(|| "?".to_string()),
            None => "-".to_string(),
        };
        let secret = if lead.get("secret").and_then(Value::as_bool).unwrap_or(false) { " | 시크릿 모드" } else { "" };
        format!("- {title} | 디렉토리: {dir_name} ({target_dir}) | 상태: {status}{secret} | 주소: {address}")
    };

    if let Some(query) = args.get("query").and_then(Value::as_str).map(str::trim).filter(|q| !label_key(q).is_empty()) {
        let found: Vec<&Value> = all_leads.iter().filter(|l| label_of(l).is_some_and(|x| label_key(&x) == label_key(query))).collect();
        return text_result(match found.as_slice() {
            [one] => format!("이름표가 \"{query}\"인 팀장 1명:\n{}", describe(one, true)),
            [] => {
                let mut labels: Vec<String> = all_leads.iter().filter_map(&label_of).collect();
                labels.sort();
                labels.dedup();
                let known = if labels.is_empty() { "이름표가 붙은 팀장이 없습니다.".to_string() } else { format!("있는 이름표: {}", labels.iter().map(|l| format!("\"{l}\"")).collect::<Vec<_>>().join(", ")) };
                format!("이름표가 \"{query}\"인 팀장이 없습니다. {known} 비슷한 이름을 추측해서 보내지 말고 사용자에게 확인해라.")
            }
            many => format!(
                "이름표가 \"{query}\"인 팀장이 {}명이라 하나로 정할 수 없습니다. 보내지 말고, 디렉토리를 보여 주며 사용자에게 어느 쪽인지 물어라. 정해지면 query 없이 list_leads를 불러 그 디렉토리의 주소를 써라:\n{}",
                many.len(),
                many.iter().map(|l| describe(l, false)).collect::<Vec<_>>().join("\n")
            ),
        });
    }

    let lines: Vec<String> = all_leads.iter().filter(|l| include_offline || live_of(l).is_some()).map(|l| describe(l, true)).collect();
    if lines.is_empty() {
        return text_result("조회된 팀장이 없습니다.");
    }
    text_result(format!("등록된 팀장 {}명:\n{}", lines.len(), lines.join("\n")))
}

pub fn call_tool(be: &dyn Backend, name: &str, args: &Value) -> Value {
    let empty = json!({});
    let args = if args.is_object() { args } else { &empty };
    match name {
        "spawn_team_member" => spawn_team_member(be, args),
        "register_as_lead" => register_as_lead(be, args),
        "list_leads" => list_leads(be, args),
        other => error_result(format!("알 수 없는 도구입니다: {other}")),
    }
}

// ---------------------------------------------------------------------------------------------
// JSON-RPC 처리
// ---------------------------------------------------------------------------------------------

/// 요청 하나를 처리한다. 알림(id 없음)이면 None, 요청이면 응답 메시지를 돌려준다.
pub fn handle_message(be: &dyn Backend, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str)?;
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let id = match id {
        Some(i) if !i.is_null() => i,
        _ => return None, // 알림(notifications/initialized 등)에는 응답하지 않는다
    };
    let result: Result<Value, (i64, String)> = match method {
        "initialize" => {
            let requested = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
            let version = SUPPORTED_PROTOCOLS.iter().copied().find(|v| *v == requested).unwrap_or(SUPPORTED_PROTOCOLS[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")}
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tool_definitions()})),
        "tools/call" => match params.get("name").and_then(Value::as_str) {
            Some(name) => Ok(call_tool(be, name, params.get("arguments").unwrap_or(&Value::Null))),
            None => Err((-32602, "도구 이름(name)이 필요합니다.".to_string())),
        },
        other => Err((-32601, format!("지원하지 않는 메서드입니다: {other}"))),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, message)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
    })
}

// ---------------------------------------------------------------------------------------------
// 실제 환경 + stdio 루프
// ---------------------------------------------------------------------------------------------

struct RealBackend;

impl Backend for RealBackend {
    fn block_reason(&self) -> Option<String> {
        crate::usage_guard::block_reason_for_lead()
    }
    fn member_templates(&self) -> Vec<MemberTemplate> {
        crate::member_templates::load_member_templates()
    }
    fn default_member_model(&self) -> &'static str {
        crate::settings::load_settings().member_model
    }
    fn agents(&self) -> Result<Vec<AgentEntry>, String> {
        let v = crate::agents_json::get_agents_json()?;
        serde_json::from_value::<Vec<AgentEntry>>(v).map_err(|e| format!("JSON 파싱 실패: {e}"))
    }
    fn parent_pid(&self) -> Option<i64> {
        parent_pid()
    }
    fn leads_path(&self) -> PathBuf {
        crate::paths::leads_path()
    }
    fn members_dir(&self) -> PathBuf {
        crate::paths::members_dir()
    }
    fn spawn_bg(&self, flags: &[String], prompt: &str, cwd: &str) -> Result<String, crate::resume::BgFailure> {
        crate::resume::run_claude_bg_blocking(&crate::resume::BgPurpose::Fresh, flags, &crate::long_prompt_guard::resolve_long_prompt(prompt), cwd)
    }
    fn dir_not_ready_reason(&self, dir: &str) -> Option<String> {
        let r = crate::claude_readiness::check_directory_claude_ready(dir);
        if r.ready { None } else { Some(r.reason.unwrap_or_default()) }
    }
    fn now_ms(&self) -> i64 {
        crate::timing::now_ms()
    }
    fn random_hex8(&self) -> String {
        uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
    }
    fn new_uuid(&self) -> String {
        uuid::Uuid::new_v4().to_string()
    }
    fn cwd(&self) -> String {
        std::env::current_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()
    }
}

/// HTTP 방식: 토큰으로 식별한 팀장 세션(session_id)의 요청을 처리한다. 빈 문자열이면 호출자 식별 없이 처리(initialize/tools/list용).
pub fn handle_message_for_session(session_id: &str, msg: &Value) -> Option<Value> {
    struct SessionBackend(String);
    impl Backend for SessionBackend {
        fn block_reason(&self) -> Option<String> {
            RealBackend.block_reason()
        }
        fn agents(&self) -> Result<Vec<AgentEntry>, String> {
            RealBackend.agents()
        }
        fn parent_pid(&self) -> Option<i64> {
            None
        }
        fn leads_path(&self) -> PathBuf {
            RealBackend.leads_path()
        }
        fn member_templates(&self) -> Vec<MemberTemplate> {
            RealBackend.member_templates()
        }
        fn default_member_model(&self) -> &'static str {
            RealBackend.default_member_model()
        }
        fn members_dir(&self) -> PathBuf {
            RealBackend.members_dir()
        }
        fn spawn_bg(&self, flags: &[String], prompt: &str, cwd: &str) -> Result<String, crate::resume::BgFailure> {
            RealBackend.spawn_bg(flags, prompt, cwd)
        }
        fn dir_not_ready_reason(&self, dir: &str) -> Option<String> {
            RealBackend.dir_not_ready_reason(dir)
        }
        fn now_ms(&self) -> i64 {
            RealBackend.now_ms()
        }
        fn random_hex8(&self) -> String {
            RealBackend.random_hex8()
        }
        fn new_uuid(&self) -> String {
            RealBackend.new_uuid()
        }
        fn cwd(&self) -> String {
            RealBackend.cwd()
        }
        fn caller_session_id(&self) -> Option<String> {
            Some(self.0.clone()).filter(|s| !s.is_empty())
        }
    }
    handle_message(&SessionBackend(session_id.to_string()), msg)
}

/// 이 프로세스를 띄운 부모(claude 세션)의 pid.
#[cfg(windows)]
fn parent_pid() -> Option<i64> {
    use std::ffi::c_void;
    #[repr(C)]
    struct ProcessBasicInformation {
        exit_status: i32,
        peb_base_address: *mut c_void,
        affinity_mask: usize,
        base_priority: i32,
        unique_process_id: usize,
        inherited_from_unique_process_id: usize,
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(process: *mut c_void, class: u32, info: *mut c_void, len: u32, ret_len: *mut u32) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
    }
    // SAFETY: 현재 프로세스 핸들(가짜 핸들)로 자기 정보를 조회할 뿐이며, 버퍼 크기와 레이아웃은 PROCESS_BASIC_INFORMATION과 같다.
    unsafe {
        let mut info: ProcessBasicInformation = std::mem::zeroed();
        let status = NtQueryInformationProcess(GetCurrentProcess(), 0, &mut info as *mut _ as *mut c_void, std::mem::size_of::<ProcessBasicInformation>() as u32, std::ptr::null_mut());
        if status == 0 { Some(info.inherited_from_unique_process_id as i64) } else { None }
    }
}

#[cfg(unix)]
fn parent_pid() -> Option<i64> {
    Some(std::os::unix::process::parent_id() as i64)
}

/// `<앱 exe> --mcp-server`의 본체 — stdin에서 줄 단위 JSON-RPC를 읽어 처리하고, stdin이 닫히면(claude 세션 종료) 끝난다.
pub fn run_stdio() {
    crate::logging::install_panic_hook();
    static OUT: Mutex<()> = Mutex::new(());
    let stdin = std::io::stdin();
    let mut handles = Vec::new();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[mcp-server] JSON을 읽지 못했습니다: {e}");
                continue;
            }
        };
        // 도구 호출은 claude 실행을 기다리느라 오래 걸릴 수 있어(최대 45초) 스레드로 처리한다 — 그동안 ping 등 다른 요청이 막히지 않게.
        handles.push(std::thread::spawn(move || {
            if let Some(resp) = handle_message(&RealBackend, &msg) {
                let _guard = OUT.lock().unwrap_or_else(|e| e.into_inner());
                let mut out = std::io::stdout().lock();
                let _ = writeln!(out, "{resp}");
                let _ = out.flush();
            }
        }));
        handles.retain(|h| !h.is_finished());
    }
    // stdin이 닫혀도 진행 중이던 응답은 마저 쓰고 끝낸다.
    for h in handles {
        let _ = h.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        dir: PathBuf,
        agents: Result<Vec<AgentEntry>, String>,
        ppid: Option<i64>,
        spawn_result: Option<String>,
        not_ready: Option<String>,
        paused: Option<String>,
        spawned: RefCell<Vec<(Vec<String>, String, String)>>,
        leads_after_spawn: Option<Value>,
        counter: RefCell<u32>,
    }

    fn agent(id: &str, session: &str, pid: i64, kind: &str, name: Option<&str>) -> AgentEntry {
        AgentEntry {
            id: Some(id.to_string()),
            pid: Some(pid),
            cwd: "C:\\work".to_string(),
            kind: kind.to_string(),
            started_at: Some(1_700_000_000_000),
            session_id: session.to_string(),
            name: name.map(str::to_string),
            status: Some("idle".to_string()),
            state: None,
            waiting_for: None,
        }
    }

    impl Fake {
        fn new(agents: Vec<AgentEntry>) -> Fake {
            let dir = std::env::temp_dir().join(format!("ctm-mcp-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Fake { dir, agents: Ok(agents), ppid: Some(100), spawn_result: Some("abcd1234".to_string()), not_ready: None, paused: None, spawned: RefCell::new(vec![]), leads_after_spawn: None, counter: RefCell::new(0) }
        }
        fn put_leads(&self, leads: Value) {
            std::fs::write(self.leads_path(), serde_json::to_string(&leads).unwrap()).unwrap();
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Backend for Fake {
        fn block_reason(&self) -> Option<String> {
            self.paused.clone()
        }
        fn agents(&self) -> Result<Vec<AgentEntry>, String> {
            self.agents.clone()
        }
        fn parent_pid(&self) -> Option<i64> {
            self.ppid
        }
        fn leads_path(&self) -> PathBuf {
            self.dir.join("leads.json")
        }
        fn members_dir(&self) -> PathBuf {
            self.dir.join("members")
        }
        fn spawn_bg(&self, flags: &[String], prompt: &str, cwd: &str) -> Result<String, crate::resume::BgFailure> {
            self.spawned.borrow_mut().push((flags.to_vec(), prompt.to_string(), cwd.to_string()));
            if let Some(leads) = &self.leads_after_spawn {
                self.put_leads(leads.clone());
            }
            self.spawn_result.clone().ok_or(crate::resume::BgFailure::Exited(Some(1)))
        }
        fn dir_not_ready_reason(&self, _dir: &str) -> Option<String> {
            self.not_ready.clone()
        }
        fn now_ms(&self) -> i64 {
            1_800_000_000_000
        }
        fn random_hex8(&self) -> String {
            "deadbeef".to_string()
        }
        fn new_uuid(&self) -> String {
            *self.counter.borrow_mut() += 1;
            format!("uuid-{}", self.counter.borrow())
        }
        fn cwd(&self) -> String {
            if cfg!(windows) { "C:\\work".to_string() } else { "/work".to_string() }
        }
    }

    fn text_of(v: &Value) -> String {
        v["content"][0]["text"].as_str().unwrap_or("").to_string()
    }
    fn is_error(v: &Value) -> bool {
        v.get("isError").and_then(Value::as_bool).unwrap_or(false)
    }
    fn abs(p: &str) -> String {
        if cfg!(windows) { format!("C:\\{}", p.replace('/', "\\")) } else { format!("/{p}") }
    }

    #[test]
    fn initialize_echoes_a_supported_protocol_version_and_falls_back_to_the_latest() {
        let be = Fake::new(vec![]);
        let r = handle_message(&be, &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}})).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(r["result"]["serverInfo"]["name"], SERVER_NAME);
        assert!(r["result"]["capabilities"]["tools"].is_object());
        let r = handle_message(&be, &json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}})).unwrap();
        assert_eq!(r["result"]["protocolVersion"], SUPPORTED_PROTOCOLS[0]);
    }

    #[test]
    fn notifications_get_no_response_and_unknown_methods_get_a_jsonrpc_error() {
        let be = Fake::new(vec![]);
        assert!(handle_message(&be, &json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
        let r = handle_message(&be, &json!({"jsonrpc":"2.0","id":7,"method":"resources/list"})).unwrap();
        assert_eq!(r["error"]["code"], -32601);
        assert_eq!(r["id"], 7);
        let r = handle_message(&be, &json!({"jsonrpc":"2.0","id":8,"method":"ping"})).unwrap();
        assert_eq!(r["result"], json!({}));
    }

    #[test]
    fn tools_list_exposes_the_three_tools_with_the_same_names_and_required_fields_as_before() {
        let be = Fake::new(vec![]);
        let r = handle_message(&be, &json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})).unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["spawn_team_member", "register_as_lead", "list_leads"]);
        let spawn = &tools[0]["inputSchema"];
        assert_eq!(spawn["required"], json!(["targetDir", "instruction", "label"]));
        assert_eq!(spawn["properties"]["model"]["enum"], json!(["default", "haiku", "sonnet", "opus", "fable"]));
        // lead_lifecycle.rs가 --allowedTools로 허용하는 이름과 서버 이름이 어긋나면 팀장이 도구를 못 쓴다
        assert!(tools.iter().all(|t| t["inputSchema"]["type"] == "object"));
    }

    #[test]
    fn spawn_ignores_approvals_that_were_added_to_the_file_without_the_app() {
        let be = Fake::new(vec![agent("lead1", "sess-lead", 100, "background", None)]);
        be.put_leads(json!([{"id":"lead1","sessionId":"sess-lead","targetDir":abs("main"),"approvedMembers":[abs("repo")]}]));
        // 앱이 저장한 사본에는 이 팀장의 승인이 없다 — 팀장이 파일만 고쳐 스스로 승인한 상황
        std::fs::write(crate::session_registry::approvals_shadow_path_for(&be.leads_path()), r#"{"lead1": []}"#).unwrap();
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("repo"), "instruction": "x", "label": "a"}));
        assert!(is_error(&r) && text_of(&r).contains("사전 승인"), "{}", text_of(&r));
        // 사본에도 있으면(앱이 승인한 것) 통과해 다음 단계로 간다
        std::fs::write(crate::session_registry::approvals_shadow_path_for(&be.leads_path()), json!({"lead1": [abs("repo")]}).to_string()).unwrap();
        let ok = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("repo"), "instruction": "x", "label": "a"}));
        assert!(!text_of(&ok).contains("사전 승인"), "{}", text_of(&ok));
    }

    #[test]
    fn spawn_requires_the_calling_session_to_be_found_and_registered() {
        let be = Fake::new(vec![agent("lead1", "sess-lead", 999, "background", None)]); // ppid(100)와 안 맞음
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("repo"), "instruction": "x", "label": "a"}));
        assert!(is_error(&r) && text_of(&r).contains("찾지 못했습니다"));
        let be = Fake::new(vec![agent("lead1", "sess-lead", 100, "background", None)]); // 찾았지만 leads.json에 없음
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("repo"), "instruction": "x", "label": "a"}));
        assert!(is_error(&r) && text_of(&r).contains("register_as_lead"));
    }

    #[test]
    fn spawn_is_refused_with_a_reason_while_paused_for_usage_limits() {
        let mut be = Fake::new(vec![agent("lead1", "sess-lead", 100, "background", None)]);
        be.put_leads(json!([{"id":"lead1","sessionId":"sess-lead","targetDir":abs("main"),"approvedMembers":[abs("ok")]}]));
        be.paused = Some("5시간 한도로 일시정지".to_string());
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("ok"), "instruction": "x", "label": "a"}));
        assert!(is_error(&r) && text_of(&r).contains("일시정지"));
        assert!(be.spawned.borrow().is_empty());
    }

    #[test]
    fn spawn_refuses_unapproved_directories_and_empty_fields() {
        let be = Fake::new(vec![agent("lead1", "sess-lead", 100, "background", None)]);
        be.put_leads(json!([{"id":"lead1","sessionId":"sess-lead","targetDir":abs("main"),"approvedMembers":[abs("ok")]}]));
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("other"), "instruction": "x", "label": "a"}));
        assert!(is_error(&r) && text_of(&r).contains("사전 승인된 디렉토리"));
        assert!(be.spawned.borrow().is_empty(), "승인 안 된 곳에는 절대 띄우지 않는다");
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("ok"), "instruction": "   ", "label": "a"}));
        assert!(text_of(&r).contains("instruction이 비어"));
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("ok"), "instruction": "x", "label": " "}));
        assert!(text_of(&r).contains("label"));
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("ok")}));
        assert!(is_error(&r), "필수 필드가 빠지면 에러");
        assert!(be.spawned.borrow().is_empty());
    }

    #[test]
    fn approved_directory_matching_normalizes_dot_segments_and_trailing_separators() {
        let be = Fake::new(vec![agent("lead1", "sess-lead", 100, "background", None)]);
        be.put_leads(json!([{"id":"lead1","sessionId":"sess-lead","targetDir":abs("main"),"approvedMembers":[abs("ok/")]}]));
        let sneaky = format!("{}{}", abs("ok/sub"), if cfg!(windows) { "\\.." } else { "/.." });
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": sneaky, "instruction": "x", "label": "a"}));
        assert!(!is_error(&r), "정리하면 승인된 디렉토리와 같은 곳: {}", text_of(&r));
        let escape = format!("{}{}", abs("ok"), if cfg!(windows) { "\\..\\other" } else { "/../other" });
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": escape, "instruction": "x", "label": "a"}));
        assert!(is_error(&r), "..로 빠져나가 승인 밖으로 가는 경로는 막힌다");
    }

    #[test]
    fn spawn_launches_with_briefing_role_model_and_registers_the_member() {
        let mut be = Fake::new(vec![agent("lead1", "sess-lead", 100, "background", None), agent("abcd1234", "sess-member", 555, "background", Some("tm-deadbeef"))]);
        be.ppid = Some(100);
        be.put_leads(json!([{"id":"lead1","sessionId":"sess-lead","targetDir":abs("main"),"approvedMembers":[abs("repo")],"secret":true,"extraField":"keep"}]));
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("repo"), "instruction": "리뷰해줘", "label": " 리뷰어 ", "role": "reviewer", "model": "opus"}));
        assert!(!is_error(&r), "{}", text_of(&r));
        assert!(text_of(&r).contains("abcd1234") && text_of(&r).contains("tm-deadbeef"));
        let spawned = be.spawned.borrow();
        let (flags, prompt, cwd) = &spawned[0];
        assert_eq!(&flags[..3], ["--bg", "--name", "tm-deadbeef"]);
        assert!(flags.windows(2).any(|w| w == ["--model", "opus"]));
        assert!(flags.windows(2).any(|w| w == ["--setting-sources", "project,local"]), "시크릿 팀장의 팀원은 시크릿 설정을 이어받는다");
        assert!(prompt.starts_with(TEAM_MEMBER_BRIEFING) && prompt.contains("역할: reviewer") && prompt.contains("\"\"\"\n리뷰해줘\n\"\"\""));
        assert!(!prompt.contains("준비 완료 응답만"), "대기 지시문은 붙이지 않는다");
        assert_eq!(cwd, &abs("repo"));
        let member: Value = serde_json::from_str(&std::fs::read_to_string(be.members_dir().join("abcd1234.json")).unwrap()).unwrap();
        assert_eq!(member["leadId"], "lead1");
        assert_eq!(member["label"], "리뷰어");
        assert_eq!(member["role"], "reviewer");
        assert_eq!(member["sessionId"], "sess-member");
        assert_eq!(member["secret"], true);
    }

    #[test]
    fn spawn_failure_reports_readiness_when_that_is_the_likely_cause_and_leaves_no_member_file() {
        let mut be = Fake::new(vec![agent("lead1", "sess-lead", 100, "background", None)]);
        be.spawn_result = None;
        be.not_ready = Some("신뢰 승인이 안 됨.".to_string());
        be.put_leads(json!([{"id":"lead1","sessionId":"sess-lead","targetDir":abs("main"),"approvedMembers":[abs("repo")]}]));
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("repo"), "instruction": "x", "label": "a"}));
        assert!(is_error(&r) && text_of(&r).contains("신뢰 승인이 안 됨."));
        assert!(!be.members_dir().exists() || std::fs::read_dir(be.members_dir()).unwrap().next().is_none());
        be.not_ready = None;
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("repo"), "instruction": "x", "label": "a"}));
        assert!(text_of(&r).contains("claude --bg 실행에 실패"));
    }

    #[test]
    fn register_as_lead_writes_a_new_record_once_and_keeps_unknown_fields_of_other_leads() {
        let be = Fake::new(vec![agent("newlead", "sess-new", 100, "background", None)]);
        be.put_leads(json!([{"id":"old","sessionId":"sess-old","targetDir":abs("a"),"approvedMembers":[],"futureField":{"x":1}}]));
        let r = call_tool(&be, "register_as_lead", &json!({"approvedMembers": [abs("repo"), 5]}));
        assert!(!is_error(&r) && text_of(&r).contains("팀장으로 등록했습니다"), "{}", text_of(&r));
        let leads: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(be.leads_path()).unwrap()).unwrap();
        assert_eq!(leads.len(), 2);
        assert_eq!(leads[0]["futureField"], json!({"x": 1}), "다른 팀장 레코드의 모르는 필드를 잃지 않는다");
        assert_eq!(leads[1]["id"], "newlead");
        assert_eq!(leads[1]["approvedMembers"], json!([]), "모델이 넘긴 승인 목록은 무시한다");
        assert!(text_of(&r).contains("무시"));
        assert_eq!(leads[1]["internalId"], "uuid-1");
        let again = call_tool(&be, "register_as_lead", &json!({}));
        assert!(text_of(&again).contains("이미 팀장으로 등록"));
        let leads: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(be.leads_path()).unwrap()).unwrap();
        assert_eq!(leads.len(), 2, "두 번째 호출은 아무것도 바꾸지 않는다");
    }

    #[test]
    fn register_as_lead_never_overwrites_an_unparseable_leads_file() {
        let be = Fake::new(vec![agent("newlead", "sess-new", 100, "background", None)]);
        let broken = r#"[{"id":"keep","sessionId":"s1","approvedMembers":["C:/x"]}, {oops"#;
        std::fs::write(be.leads_path(), broken).unwrap();
        let r = call_tool(&be, "register_as_lead", &json!({}));
        assert!(is_error(&r), "{}", text_of(&r));
        assert_eq!(std::fs::read_to_string(be.leads_path()).unwrap(), broken, "해석 못 한 파일은 그대로 둔다");
        let dir = be.leads_path().parent().unwrap().to_path_buf();
        let backups = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().contains(".corrupt-")).count();
        assert_eq!(backups, 1, "원본 백업이 남는다");
        let spawn = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("repo"), "instruction": "x", "label": "a"}));
        assert!(is_error(&spawn));
    }

    #[test]
    fn register_as_lead_rejects_interactive_sessions_and_unknown_callers() {
        let be = Fake::new(vec![agent("human", "sess-h", 100, "interactive", None)]);
        let r = call_tool(&be, "register_as_lead", &json!({}));
        assert!(is_error(&r) && text_of(&r).contains("interactive"));
        assert!(!be.leads_path().exists());
        let mut be = Fake::new(vec![]);
        be.ppid = None;
        assert!(is_error(&call_tool(&be, "register_as_lead", &json!({}))));
    }

    #[test]
    fn list_leads_hides_offline_by_default_marks_self_and_flags_duplicate_names() {
        let be = Fake::new(vec![
            agent("l1", "s1", 100, "background", Some("alpha")),
            agent("l2", "s2", 200, "background", Some("dup")),
            agent("l3", "s3", 300, "background", Some("dup")),
        ]);
        be.put_leads(json!([
            {"id":"l1","sessionId":"s1","targetDir":abs("one"),"label":"나"},
            {"id":"l2","sessionId":"s2","targetDir":abs("two"),"label":"둘"},
            {"id":"l3","sessionId":"s3","targetDir":abs("three"),"aiTitle":"제목"},
            {"id":"l4","sessionId":"s4","targetDir":abs("four"),"label":"꺼짐","secret":true}
        ]));
        let t = text_of(&call_tool(&be, "list_leads", &json!({})));
        assert!(t.starts_with("등록된 팀장 3명:"), "{t}");
        assert!(t.contains("바로 너 자신") && t.contains("중복돼서") && t.contains("(이름표 없음) 제목: 제목 |"));
        assert!(!t.contains("꺼짐"));
        let t = text_of(&call_tool(&be, "list_leads", &json!({"includeOffline": true})));
        assert!(t.starts_with("등록된 팀장 4명:") && t.contains("오프라인") && t.contains("시크릿 모드"));
        let be = Fake::new(vec![]);
        assert_eq!(text_of(&call_tool(&be, "list_leads", &json!({}))), "조회된 팀장이 없습니다.");
    }

    #[test]
    fn a_member_belongs_to_the_lead_even_if_it_restarted_while_the_member_was_starting() {
        let mut be = Fake::new(vec![agent("lead1", "sess-lead", 100, "background", None)]);
        let lead = |id: &str, sid: &str| json!([{"id":id,"internalId":"int-1","sessionId":sid,"targetDir":abs("main"),"approvedMembers":[abs("repo")]}]);
        be.put_leads(lead("lead1", "sess-lead"));
        be.leads_after_spawn = Some(lead("lead2", "sess-new"));
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("repo"), "instruction": "x", "label": "a"}));
        assert!(!is_error(&r), "{}", text_of(&r));
        let member: Value = serde_json::from_str(&std::fs::read_to_string(be.members_dir().join("abcd1234.json")).unwrap()).unwrap();
        assert_eq!(member["leadId"], "lead2");
    }

    #[test]
    fn a_member_that_cannot_be_registered_is_not_reported_as_created() {
        let be = Fake::new(vec![agent("lead1", "sess-lead", 100, "background", None)]);
        be.put_leads(json!([{"id":"lead1","sessionId":"sess-lead","targetDir":abs("main"),"approvedMembers":[abs("repo")]}]));
        std::fs::create_dir_all(be.members_dir().join("abcd1234.json").join("x")).unwrap();
        let r = call_tool(&be, "spawn_team_member", &json!({"targetDir": abs("repo"), "instruction": "x", "label": "a"}));
        assert!(is_error(&r) && text_of(&r).contains("등록에 실패"), "{}", text_of(&r));
    }

    #[test]
    fn list_leads_query_gives_an_address_only_for_exactly_one_match() {
        let be = Fake::new(vec![
            agent("l1", "s1", 100, "background", Some("자동 제목")),
            agent("l2", "s2", 200, "background", Some("Pay \"팀\"")),
            agent("l3", "s3", 300, "background", Some("셋")),
        ]);
        be.put_leads(json!([
            {"id":"l1","sessionId":"s1","targetDir":abs("one"),"label":"나"},
            {"id":"l2","sessionId":"s2","targetDir":abs("two"),"label":"Pay 팀장"},
            {"id":"l3","sessionId":"s3","targetDir":abs("three"),"label":"중복"},
            {"id":"l4","sessionId":"s4","targetDir":abs("four"),"label":"중 복"},
            {"id":"l5","sessionId":"s5","targetDir":abs("five"),"label":"꺼짐"}
        ]));
        let ask = |q: &str| text_of(&call_tool(&be, "list_leads", &json!({"query": q})));
        let t = ask(" pay팀장 ");
        assert!(t.contains("1명") && t.contains(r#"to: "Pay \"팀\"""#), "이름표가 아니라 지금 통하는 주소를 준다: {t}");
        let t = ask("중복");
        assert!(t.contains("2명") && t.contains("three") && t.contains("four") && !t.contains("to: "), "{t}");
        let t = ask("Pay");
        assert!(t.contains("없습니다") && t.contains("\"Pay 팀장\"") && !t.contains("to: "), "일부만 같으면 추측하지 않는다: {t}");
        assert!(ask("꺼짐").contains("오프라인"));
        assert!(ask("  ").starts_with("등록된 팀장 3명"), "빈 검색어는 전체 목록");
        assert!(text_of(&call_tool(&be, "list_leads", &json!({}))).contains("같은 이름표 2명"), "꺼진 쪽까지 세어 알려 준다");
    }

    #[test]
    fn list_leads_reports_a_failed_agents_call_and_unknown_tools_are_errors() {
        let mut be = Fake::new(vec![]);
        be.agents = Err("boom".to_string());
        assert!(is_error(&call_tool(&be, "list_leads", &json!({}))));
        assert!(is_error(&call_tool(&be, "nope", &json!({}))));
        let r = handle_message(&be, &json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{}})).unwrap();
        assert_eq!(r["error"]["code"], -32602);
    }

    #[test]
    fn the_real_backend_knows_its_parent_process() {
        let pid = parent_pid().expect("부모 pid를 알아야 한다");
        assert!(pid > 0 && pid != std::process::id() as i64, "부모 pid는 자기 자신이 아니다: {pid}");
    }

    #[test]
    fn template_model_prefers_name_then_directory_role_then_shared_role() {
        let t = |name: &str, role: &str, path: Option<&str>, model: &str| MemberTemplate {
            id: name.into(), scope: "shared".into(), path: path.map(Into::into), name: name.into(), role: role.into(),
            instruction: String::new(), approved: false, model: Some(model.into()),
        };
        let list = [t("공용 리뷰어", "reviewer", None, "haiku"), t("fo 리뷰어", "reviewer", Some("C:/w/fo"), "opus"), t("화면", "tester", None, "default")];
        let pick = |dir: &str, role: &str, label: &str| template_model(&list, "C:/w", &resolve_path(dir, "C:/w"), Some(role), label, "C:/w");
        assert_eq!(pick("C:/w/fo", "reviewer", "x"), Some("opus"));
        assert_eq!(pick("C:/w/bo", "reviewer", "x"), Some("haiku"));
        assert_eq!(pick("C:/w/fo", "reviewer", "공용 리뷰어"), Some("haiku"));
        assert_eq!(pick("C:/w/fo", "tester", "화면"), None, "default 템플릿은 앱 기본에 맡긴다");
    }
}
