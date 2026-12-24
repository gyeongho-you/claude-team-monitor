// 팀원 생성 MCP 서버의 HTTP 판 — 앱 프로세스 안에서 127.0.0.1의 고정 포트로 듣는다.
//
// 왜: stdio 방식은 팀장 세션이 이어질 때마다 앱 exe를 새 프로세스로 띄우는데, 서명 없는 exe의 새 실행마다 백신(V3)의
// 클라우드 평판 탐지가 걸려 팝업이 뜬다. HTTP로 붙으면 새 exe 실행이 없다.
//
// 보안(이 포트는 "팀원을 만드는" 기능이므로 전부 지킨다):
//  1. 127.0.0.1에만 바인딩한다(0.0.0.0 금지) — 다른 PC에서는 닿지 않는다.
//  2. 팀장마다 발급한 무작위 토큰(Bearer)이 없거나 틀리면 401 — 상수 시간으로 비교한다.
//  3. Host 헤더가 127.0.0.1/localhost:<포트>가 아니면 거부(DNS 리바인딩 방어), Origin 헤더가 있으면 거부(브라우저 요청 차단), CORS 없음.
//  4. 헤더·본문 크기와 읽기 시간을 제한한다.
// 토큰은 "어느 팀장이 호출했나"의 식별도 겸한다(stdio에서는 부모 pid로 식별했다). 토큰→sessionId 표는 앱 데이터 폴더의 mcp-tokens.json.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const DEFAULT_PORT: u16 = 47821;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 1024 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(10);

static ACTIVE: AtomicBool = AtomicBool::new(false);
static PORT: AtomicU16 = AtomicU16::new(DEFAULT_PORT);
static STORE_LOCK: Mutex<()> = Mutex::new(());

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}

pub fn port() -> u16 {
    PORT.load(Ordering::SeqCst)
}

fn configured_port() -> u16 {
    std::env::var("CTM_MCP_PORT").ok().and_then(|v| v.parse::<u16>().ok()).filter(|p| *p != 0).unwrap_or(DEFAULT_PORT)
}

fn store_path() -> std::path::PathBuf {
    crate::paths::app_data_dir().join("mcp-tokens.json")
}

fn load_store() -> HashMap<String, String> {
    crate::json_file::read_json_text_guarded(&store_path()).and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default()
}

fn save_store(map: &HashMap<String, String>) {
    if let Err(e) = crate::json_file::write_json_file_atomic(&store_path(), map) {
        crate::logging::log_critical(&format!("[mcp-http] 토큰 표를 저장하지 못했습니다: {e}"));
    }
}

/// 새 팀장 세션에 줄 토큰을 발급한다(아직 어느 세션인지 모르는 "대기" 상태로 기록).
pub fn issue_token() -> String {
    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let _g = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut map = load_store();
    map.insert(token.clone(), String::new());
    save_store(&map);
    token
}

/// 토큰을 팀장 세션 id에 묶는다(세션이 뜨고 id를 안 뒤에 호출).
pub fn bind_token(token: &str, session_id: &str) {
    let _g = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut map = load_store();
    if let Some(slot) = map.get_mut(token) {
        *slot = session_id.to_string();
        save_store(&map);
    }
}

/// 짧은 id에 임시로 묶여 있던 토큰을 진짜 sessionId로 옮긴다(없으면 아무 일도 안 한다).
pub fn rebind_session(short_id: &str, session_id: &str) {
    let _g = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut map = load_store();
    if rebind_in(&mut map, short_id, session_id) {
        save_store(&map);
    }
}

fn rebind_in(map: &mut HashMap<String, String>, short_id: &str, session_id: &str) -> bool {
    if short_id.is_empty() || session_id.is_empty() || short_id == session_id {
        return false;
    }
    let mut changed = false;
    for bound in map.values_mut().filter(|s| *s == short_id) {
        *bound = session_id.to_string();
        changed = true;
    }
    changed
}

#[derive(Debug, PartialEq)]
enum TokenLookup {
    Unknown,
    Pending,
    Session(String),
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn lookup_token(presented: &str) -> TokenLookup {
    let _g = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let map = load_store();
    let mut found: Option<&String> = None;
    for (tok, sid) in &map {
        if ct_eq(tok.as_bytes(), presented.as_bytes()) {
            found = Some(sid);
        }
    }
    match found {
        None => TokenLookup::Unknown,
        Some(s) if s.is_empty() => TokenLookup::Pending,
        Some(s) => TokenLookup::Session(s.clone()),
    }
}

// ---------------------------------------------------------------------------------------------
// 요청 검증(순수 함수 — 시험 대상)
// ---------------------------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub enum Reject {
    BadRequest,
    Forbidden,
    NotFound,
    MethodNotAllowed,
    Unauthorized,
}

pub struct Parsed {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
}

fn header<'a>(p: &'a Parsed, name: &str) -> Option<&'a str> {
    p.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

pub fn parse_head(head: &str) -> Option<Parsed> {
    let mut lines = head.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split(' ');
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    if !parts.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let mut headers = Vec::new();
    for l in lines {
        if l.is_empty() {
            continue;
        }
        let (k, v) = l.split_once(':')?;
        headers.push((k.trim().to_string(), v.trim().to_string()));
    }
    Some(Parsed { method, path, headers })
}

/// Host/Origin/경로/메서드 검사 — 토큰 검사 전에 한다. 통과하면 Bearer 토큰 문자열을 돌려준다.
pub fn check_request(p: &Parsed, port: u16) -> Result<String, Reject> {
    let host = header(p, "host").ok_or(Reject::Forbidden)?.to_ascii_lowercase();
    if host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}") {
        return Err(Reject::Forbidden);
    }
    if header(p, "origin").is_some() {
        return Err(Reject::Forbidden);
    }
    if p.path != "/mcp" {
        return Err(Reject::NotFound);
    }
    if p.method != "POST" {
        return Err(Reject::MethodNotAllowed);
    }
    let auth = header(p, "authorization").ok_or(Reject::Unauthorized)?;
    let token = auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer ")).ok_or(Reject::Unauthorized)?.trim();
    if token.is_empty() {
        return Err(Reject::Unauthorized);
    }
    Ok(token.to_string())
}

fn status_line(r: &Reject) -> &'static str {
    match r {
        Reject::BadRequest => "400 Bad Request",
        Reject::Forbidden => "403 Forbidden",
        Reject::NotFound => "404 Not Found",
        Reject::MethodNotAllowed => "405 Method Not Allowed",
        Reject::Unauthorized => "401 Unauthorized",
    }
}

async fn write_response(stream: &mut tokio::net::TcpStream, status: &str, body: &str) {
    let resp = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}", body.len());
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn read_request(stream: &mut tokio::net::TcpStream) -> Result<(Parsed, Vec<u8>), Reject> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(Reject::BadRequest);
        }
        let n = tokio::time::timeout(READ_TIMEOUT, stream.read(&mut chunk)).await.map_err(|_| Reject::BadRequest)?.map_err(|_| Reject::BadRequest)?;
        if n == 0 {
            return Err(Reject::BadRequest);
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| Reject::BadRequest)?.to_string();
    let parsed = parse_head(&head).ok_or(Reject::BadRequest)?;
    let len: usize = header(&parsed, "content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if len > MAX_BODY_BYTES {
        return Err(Reject::BadRequest);
    }
    let mut body: Vec<u8> = buf[head_end + 4..].to_vec();
    // 검증(Host/Origin/토큰)은 본문을 읽기 전에 하는 게 맞지만, 본문이 남아 있으면 연결을 닫을 때 응답이 잘릴 수 있어 먼저 읽는다(크기는 위에서 제한).
    while body.len() < len {
        let n = tokio::time::timeout(READ_TIMEOUT, stream.read(&mut chunk)).await.map_err(|_| Reject::BadRequest)?.map_err(|_| Reject::BadRequest)?;
        if n == 0 {
            return Err(Reject::BadRequest);
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(len);
    Ok((parsed, body))
}

async fn handle_connection(mut stream: tokio::net::TcpStream, port: u16) {
    let (parsed, body) = match read_request(&mut stream).await {
        Ok(v) => v,
        Err(r) => {
            write_response(&mut stream, status_line(&r), "{}").await;
            return;
        }
    };
    let token = match check_request(&parsed, port) {
        Ok(t) => t,
        Err(r) => {
            write_response(&mut stream, status_line(&r), "{}").await;
            return;
        }
    };
    let mut lookup = tokio::task::spawn_blocking({
        let token = token.clone();
        move || lookup_token(&token)
    })
    .await;
    // 막 뜬 세션은 앱이 sessionId를 묶기 전에 첫 호출을 할 수 있다 — 도구 호출이면 최대 20초 기다려 본다.
    let is_tool_call = serde_json::from_slice::<Value>(&body).ok().and_then(|m| m.get("method").and_then(Value::as_str).map(|s| s == "tools/call")).unwrap_or(false);
    if is_tool_call {
        for _ in 0..66 {
            if !matches!(lookup, Ok(TokenLookup::Pending)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            let token = token.clone();
            lookup = tokio::task::spawn_blocking(move || lookup_token(&token)).await;
        }
    }
    let session_id = match lookup {
        Ok(TokenLookup::Session(s)) => s,
        Ok(TokenLookup::Pending) => {
            // 막 뜬 세션이라 앱이 아직 세션 id를 묶는 중 — 잠시 후 다시 시도하라고 알린다(토큰 자체는 유효).
            let msg: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let id = msg.get("id").cloned().unwrap_or(Value::Null);
            let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
            if method == "tools/call" {
                let r = json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": "앱이 이 팀장 세션을 아직 등록하는 중입니다 — 몇 초 후 다시 시도하세요."}], "isError": true}});
                write_response(&mut stream, "200 OK", &r.to_string()).await;
            } else {
                // initialize/tools/list 등은 세션 식별이 필요 없다.
                let resp = tokio::task::spawn_blocking(move || crate::mcp_server::handle_message_for_session("", &msg)).await.ok().flatten();
                respond_rpc(&mut stream, resp).await;
            }
            return;
        }
        _ => {
            write_response(&mut stream, status_line(&Reject::Unauthorized), "{}").await;
            return;
        }
    };
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            write_response(&mut stream, status_line(&Reject::BadRequest), "{}").await;
            return;
        }
    };
    let resp = tokio::task::spawn_blocking(move || crate::mcp_server::handle_message_for_session(&session_id, &msg)).await.ok().flatten();
    respond_rpc(&mut stream, resp).await;
}

async fn respond_rpc(stream: &mut tokio::net::TcpStream, resp: Option<Value>) {
    match resp {
        Some(v) => write_response(stream, "200 OK", &v.to_string()).await,
        None => write_response(stream, "202 Accepted", "").await,
    }
}

/// 앱 시작 때 호출 — 포트를 잡지 못하면(다른 프로그램이 쓰는 중 등) 조용히 stdio 방식으로 남는다.
pub fn start() {
    let port = configured_port();
    let listener = match std::net::TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            crate::logging::log_critical(&format!("[mcp-http] 127.0.0.1:{port}를 열지 못해 HTTP 방식을 쓰지 않습니다(stdio 유지): {e}"));
            return;
        }
    };
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    PORT.store(port, Ordering::SeqCst);
    ACTIVE.store(true, Ordering::SeqCst);
    tauri::async_runtime::spawn(async move {
        let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
            ACTIVE.store(false, Ordering::SeqCst);
            return;
        };
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    tokio::spawn(handle_connection(stream, port));
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(host: &str, extra: &[(&str, &str)], method: &str, path: &str) -> Parsed {
        let mut headers = vec![("Host".to_string(), host.to_string())];
        for (k, v) in extra {
            headers.push((k.to_string(), v.to_string()));
        }
        Parsed { method: method.into(), path: path.into(), headers }
    }

    #[test]
    fn accepts_valid_request_and_returns_token() {
        let p = req("127.0.0.1:47821", &[("Authorization", "Bearer abc")], "POST", "/mcp");
        assert_eq!(check_request(&p, 47821), Ok("abc".to_string()));
        let p = req("localhost:47821", &[("authorization", "Bearer abc")], "POST", "/mcp");
        assert_eq!(check_request(&p, 47821), Ok("abc".to_string()));
    }

    #[test]
    fn rejects_missing_or_malformed_token() {
        let p = req("127.0.0.1:47821", &[], "POST", "/mcp");
        assert_eq!(check_request(&p, 47821), Err(Reject::Unauthorized));
        let p = req("127.0.0.1:47821", &[("Authorization", "Basic abc")], "POST", "/mcp");
        assert_eq!(check_request(&p, 47821), Err(Reject::Unauthorized));
        let p = req("127.0.0.1:47821", &[("Authorization", "Bearer ")], "POST", "/mcp");
        assert_eq!(check_request(&p, 47821), Err(Reject::Unauthorized));
    }

    #[test]
    fn rejects_foreign_host_for_dns_rebinding() {
        let p = req("evil.example:47821", &[("Authorization", "Bearer abc")], "POST", "/mcp");
        assert_eq!(check_request(&p, 47821), Err(Reject::Forbidden));
        let p = req("127.0.0.1:9999", &[("Authorization", "Bearer abc")], "POST", "/mcp");
        assert_eq!(check_request(&p, 47821), Err(Reject::Forbidden));
        let p = Parsed { method: "POST".into(), path: "/mcp".into(), headers: vec![("Authorization".into(), "Bearer abc".into())] };
        assert_eq!(check_request(&p, 47821), Err(Reject::Forbidden));
    }

    #[test]
    fn rejects_browser_origin() {
        let p = req("127.0.0.1:47821", &[("Authorization", "Bearer abc"), ("Origin", "http://evil.example")], "POST", "/mcp");
        assert_eq!(check_request(&p, 47821), Err(Reject::Forbidden));
    }

    #[test]
    fn rejects_wrong_path_and_method() {
        let p = req("127.0.0.1:47821", &[("Authorization", "Bearer abc")], "POST", "/other");
        assert_eq!(check_request(&p, 47821), Err(Reject::NotFound));
        let p = req("127.0.0.1:47821", &[("Authorization", "Bearer abc")], "GET", "/mcp");
        assert_eq!(check_request(&p, 47821), Err(Reject::MethodNotAllowed));
    }

    #[test]
    fn parses_head() {
        let p = parse_head("POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:1\r\nContent-Length: 2").unwrap();
        assert_eq!(p.method, "POST");
        assert_eq!(p.path, "/mcp");
        assert!(parse_head("garbage").is_none());
    }

    #[test]
    fn a_token_bound_to_a_short_id_moves_to_the_real_session() {
        let mut map = HashMap::from([("t1".to_string(), "abcd1234".to_string()), ("t2".to_string(), "other".to_string()), ("t3".to_string(), String::new())]);
        assert!(rebind_in(&mut map, "abcd1234", "sess-real"));
        assert_eq!((map["t1"].as_str(), map["t2"].as_str(), map["t3"].as_str()), ("sess-real", "other", ""));
        assert!(!rebind_in(&mut map, "", "sess-x"), "아직 안 묶인 토큰을 아무 세션에나 주면 안 된다");
    }

    #[test]
    fn constant_time_compare() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"abcd"));
    }
}
