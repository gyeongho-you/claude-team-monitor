// 팀장 이름표(label)를 claude 세션 이름(--name)으로 쓰는 규칙. 세션 이름은 SendMessage의 주소이므로, 이름표를 그대로 불러도 닿게 하려는 것이다.
//
// - 이름은 새로 시작·재시작할 때만 줄 수 있다. `--resume`에 --name을 같이 주면 이어지지 않고 복사본이 생기고(session_model.rs의 실측 기록),
//   떠 있는 세션의 이름을 밖에서 바꾸는 공식 명령은 없다. 그 사이에 바뀐 이름표는 list_leads가 지금 통하는 주소로 이어 준다.
// - 화면과 leads.json의 이름표 원문은 바꾸지 않는다.

use crate::agents_json::AgentEntry;
use crate::session_registry::LeadRecord;

/// 앱이 팀원 세션에 붙이는 이름의 앞부분(`tm-<무작위 8자리>`).
pub(crate) const MEMBER_NAME_PREFIX: &str = "tm-";
const MAX_NAME_CHARS: usize = 60;

/// 앱이 직접 띄우는 팀원의 고유한 이름.
pub(crate) fn new_member_name() -> String {
    format!("{MEMBER_NAME_PREFIX}{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

/// 이름표를 세션 이름으로 쓸 수 있는 모양으로 바꾼다. 쓸 수 없으면 None(자동 제목을 쓴다).
/// 줄바꿈은 공백으로, 대괄호는 `이름 [ref]` 주소 표기와 헷갈리지 않게 소괄호로 바꾸고, 옵션으로 읽히지 않게 맨 앞의 하이픈을 뺀다.
pub(crate) fn name_for_label(label: &str) -> Option<String> {
    let cleaned: String = label
        .chars()
        .filter(|c| !is_invisible(*c))
        .map(|c| match c {
            '[' => '(',
            ']' => ')',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = joined.trim_start_matches(|c: char| c == '-' || c.is_whitespace()).chars().take(MAX_NAME_CHARS).collect();
    let name = name.trim_end().to_string();
    let lower = name.to_lowercase();
    // SendMessage가 다른 뜻으로 쓰는 주소와 팀원 이름 모양은 쓰지 않는다.
    let reserved = lower == "main" || lower == "*" || lower.starts_with(MEMBER_NAME_PREFIX) || ["uds:", "bridge:", "session_", "cse_"].iter().any(|p| lower.starts_with(p));
    (!name.is_empty() && !reserved).then_some(name)
}

/// 이름표를 비교하는 기준 — 공백과 대소문자 차이를 무시한다.
pub(crate) fn label_key(label: &str) -> String {
    label.chars().filter(|c| !c.is_whitespace() && !is_invisible(*c)).flat_map(char::to_lowercase).collect()
}

/// 새로 띄울 팀장에게 줄 세션 이름. `agents`에서 곧 없어질 자기 옛 세션은 빼고 넘긴다.
pub(crate) fn launch_name(label: Option<&str>, secret: bool, internal_id: Option<&str>, agents: &[AgentEntry], leads: &[LeadRecord]) -> Option<String> {
    // 시크릿 팀장의 이름표는 지금 list_leads(팀장끼리)에만 보인다. 세션 이름은 모든 세션의 목록과 대화 파일에 남으므로 쓰지 않는다.
    if secret {
        return None;
    }
    let label = label?;
    let name = name_for_label(label)?;
    // 같은 이름의 세션이 이미 있으면 일부러 같은 이름을 쓴다 — 둘 이상이면 CLI가 이름만으로는 보내지 않고 구분하라고 한다.
    if agents.iter().any(|a| a.name.as_deref() == Some(name.as_str())) {
        return Some(name);
    }
    // 이름표는 같은데 세션 이름은 다른 팀장이 떠 있으면, 이 이름을 혼자 차지했을 때 그쪽에 보낼 메시지까지 받게 된다.
    let twin_is_live = leads.iter().any(|l| {
        let other = internal_id.is_none() || l.internal_id.as_deref() != internal_id;
        other && l.label.as_deref().is_some_and(|x| label_key(x) == label_key(label)) && agents.iter().any(|a| a.id.as_deref() == Some(l.id.as_str()))
    });
    (!twin_is_live).then_some(name)
}

/// 시작 지시문에 넣는 자기 이름표 안내(이름표가 없으면 빈 문자열). 화면은 "사전 승인된 팀원"부터 뒤를 숨기므로(renderer의 cleanPrompt) 그 뒤에 붙인다.
pub(crate) fn intro_line(label: Option<&str>) -> String {
    let label = label.map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    if label.is_empty() {
        return String::new();
    }
    format!("\n\n사용자가 앱에서 너에게 붙인 이름표: \"{label}\" — 다른 팀장에게 메시지를 보낼 때 이 이름으로 자신을 소개해라(나중에 바뀔 수 있으니 list_leads로 확인해라).")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lead(id: &str, label: Option<&str>) -> LeadRecord {
        serde_json::from_value(serde_json::json!({ "id": id, "internalId": format!("int-{id}"), "label": label })).unwrap()
    }
    fn agent(id: &str, name: &str) -> AgentEntry {
        serde_json::from_value(serde_json::json!({ "id": id, "kind": "background", "sessionId": format!("s-{id}"), "name": name, "pid": 1, "status": "idle" })).unwrap()
    }

    #[test]
    fn labels_become_safe_session_names() {
        assert_eq!(name_for_label("한글 이름표").as_deref(), Some("한글 이름표"));
        assert_eq!(name_for_label("  여러   칸\n줄바꿈\t").as_deref(), Some("여러 칸 줄바꿈"));
        assert_eq!(name_for_label("결제 [v2]").as_deref(), Some("결제 (v2)"));
        assert_eq!(name_for_label("\"따옴표\" '둘'").as_deref(), Some("\"따옴표\" '둘'"));
        assert_eq!(name_for_label("--bg").as_deref(), Some("bg"));
        assert_eq!(name_for_label("- - 목록").as_deref(), Some("목록"));
        assert_eq!(name_for_label("앱\u{200B}팀장").as_deref(), Some("앱팀장"));
        assert_eq!(name_for_label(&"가".repeat(500)).unwrap().chars().count(), MAX_NAME_CHARS);
        for bad in ["", "   ", "---", "\n", "main", "Main", "tm-1234abcd", "TM-x", "uds:abc", "*"] {
            assert_eq!(name_for_label(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn secret_and_unlabeled_leads_get_no_session_name() {
        assert_eq!(launch_name(Some("비밀"), true, None, &[], &[]), None);
        assert_eq!(launch_name(None, false, None, &[], &[]), None);
        assert_eq!(launch_name(Some("앱"), false, None, &[], &[]).as_deref(), Some("앱"));
    }

    #[test]
    fn a_duplicate_label_never_takes_the_name_alone() {
        let leads = [lead("a", Some("결제")), lead("me", Some("결 제"))];
        // 다른 팀장이 같은 이름표로 떠 있지만 세션 이름은 자동 제목이다 → 혼자 차지하지 않는다
        assert_eq!(launch_name(Some("결 제"), false, Some("int-me"), &[agent("a", "자동 제목")], &leads), None);
        // 그쪽이 이미 그 이름으로 떠 있다 → 같은 이름을 써서 이름만으로는 못 보내게 한다
        assert_eq!(launch_name(Some("결제"), false, Some("int-me"), &[agent("a", "결제")], &leads).as_deref(), Some("결제"));
        // 오프라인이면 메시지가 갈 곳이 하나뿐이다
        assert_eq!(launch_name(Some("결제"), false, Some("int-me"), &[], &leads).as_deref(), Some("결제"));
        // 자기 자신의 옛 기록은 중복이 아니다
        assert_eq!(launch_name(Some("결제"), false, Some("int-a"), &[agent("a", "자동 제목")], &leads[..1]).as_deref(), Some("결제"));
    }

    #[test]
    fn the_intro_line_uses_the_original_label() {
        assert!(intro_line(Some("결제 [v2]")).contains("\"결제 [v2]\""));
        assert_eq!(intro_line(Some("  ")), "");
        assert_eq!(intro_line(None), "");
    }
}
