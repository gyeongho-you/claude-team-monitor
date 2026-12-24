// 사용 한도 값 모으기 — claude의 상태 표시줄(statusLine)에 얹는 작은 수집기.
//
// 원리: claude는 응답을 받을 때마다 statusLine 명령에 JSON을 넘기고, 그 안에 rate_limits(5시간·주간 사용률과 초기화 시각)가 있다. 앱이 띄우는
// 세션에 `--settings '{"statusLine":…}'`로 "수집 + 사용자의 원래 명령"을 주면 추가 조회도 비용도 없이 값을 얻는다.
//
// 실측(2026-12-24, claude 2.1.357):
//  - `--settings`는 세션의 respawnFlags에 저장돼, 정지한 뒤 옵션 없이 `--bg --resume <UUID>`로 이어도 그대로 살아 있다(이어하기에 옵션을 더하면 복사본이 생긴다).
//  - 경로로 줘도 저장되지만 그 파일이 사라지면 세션이 아예 뜨지 않는다("Settings file not found"). 그래서 JSON 문자열로 준다(공백·괄호·한글 경로 확인).
//
// 저장하는 것은 rate_limits와 받은 시각, 계정 구분용 해시뿐이다. 프롬프트·경로·비용 등 나머지 입력은 저장하지 않는다.

use crate::usage_limits::{parse_rate_limits, UsageData};
use base64::Engine;
use serde_json::{Map, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 앱 실행 파일을 수집기로 부르는 인자: `<exe> --usage-collector <저장할 파일>`
pub const COLLECTOR_FLAG: &str = "--usage-collector";
/// 원래 명령을 부를 때 켜 두는 표시 — 그 안에서 이 명령이 다시 불리면 바로 끝낸다.
const NESTED_ENV: &str = "CTM_USAGE_COLLECTOR";
const MAX_INPUT_BYTES: u64 = 4 * 1024 * 1024;
/// 값이 그대로면 이보다 자주 쓰지 않는다(상태 표시줄은 1초에 몇 번도 불릴 수 있다).
const REWRITE_MS: i64 = 20_000;

pub fn usage_file() -> PathBuf {
    crate::paths::app_data_dir().join("usage-limits.json")
}

// ---------------------------------------------------------------------------------------------
// 수집기(별도 프로세스로 실행된다)
// ---------------------------------------------------------------------------------------------

/// main.rs가 부른다. 어떤 실패도 화면에 내지 않는다(상태 표시줄을 망치지 않는다).
pub fn run() {
    let Some(file) = std::env::args_os().nth(2) else { return };
    let mut input = Vec::new();
    if std::io::stdin().lock().take(MAX_INPUT_BYTES).read_to_end(&mut input).is_err() {
        return;
    }
    collect(Path::new(&file), &input, current_account().as_deref(), crate::timing::now_ms());
}

/// 입력 하나를 파일에 합친다. 파일을 바꿨으면 true.
fn collect(file: &Path, input: &[u8], account: Option<&str>, now_ms: i64) -> bool {
    let text = String::from_utf8_lossy(input);
    let Ok(input) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}').trim()) else { return false };
    let limits = parse_rate_limits(&input);
    if limits.is_empty() {
        return false; // 첫 응답 전이거나 구독 계정이 아니다
    }
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 여러 세션이 동시에 쓴다. 잠금을 못 얻으면 이번 값은 버린다 — 다음 응답 때 또 온다.
    let lock = crate::json_file::lock_file_for_with(file, Duration::from_secs(2), Duration::from_secs(5));
    if !lock.is_held() {
        return false;
    }
    let before = read_usage(file);
    let mut after = before.clone();
    after.merge(account, &limits, now_ms);
    if !worth_writing(&before, &after) {
        return false;
    }
    crate::json_file::write_json_file_atomic(file, &after).is_ok()
}

fn worth_writing(before: &UsageData, after: &UsageData) -> bool {
    let same_values = |a: &UsageData, b: &UsageData| {
        a.account == b.account
            && a.retired == b.retired
            && crate::usage_limits::LimitKind::ALL.iter().all(|k| match (a.get(*k), b.get(*k)) {
                (Some(x), Some(y)) => x.used == y.used && x.resets_at == y.resets_at && (y.received_at - x.received_at).abs() < REWRITE_MS,
                (None, None) => true,
                _ => false,
            })
    };
    !same_values(before, after)
}

/// 저장된 값. 없거나 망가졌으면 "값 없음"이다(다음 수집이 새로 쓴다).
pub fn read_usage(file: &Path) -> UsageData {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// 지금 로그인한 계정을 구분하는 값. 로그인 토큰은 읽지 않는다 — ~/.claude.json의 계정·조직 번호를 되돌릴 수 없게 줄인 것이다.
fn current_account() -> Option<String> {
    let path = crate::paths::claude_home().parent()?.join(".claude.json");
    account_in(&serde_json::from_slice(&std::fs::read(path).ok()?).ok()?)
}

fn account_in(claude_json: &Value) -> Option<String> {
    let oauth = claude_json.get("oauthAccount")?;
    let account = oauth.get("accountUuid")?.as_str().filter(|s| !s.is_empty())?;
    let org = oauth.get("organizationUuid").and_then(Value::as_str).unwrap_or("");
    let hash = format!("ctm-usage|{account}|{org}").bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    Some(format!("{hash:016x}"))
}

// ---------------------------------------------------------------------------------------------
// 세션에 붙일 설정 만들기
// ---------------------------------------------------------------------------------------------

/// claude가 상태 표시줄 명령을 넘기는 셸. Windows에서는 Git Bash가 있으면 Git Bash, 없으면 PowerShell이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shell {
    Posix,
    PowerShell,
}

fn detect_shell() -> Shell {
    if !cfg!(windows) || git_bash_exists() {
        Shell::Posix
    } else {
        Shell::PowerShell
    }
}

fn git_bash_exists() -> bool {
    if let Some(p) = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH") {
        return Path::new(&p).is_file();
    }
    let installed = ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(std::env::var_os).map(|d| Path::new(&d).join("Git").join("bin").join("bash.exe"));
    let beside_git = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default().into_iter().filter(|d| d.join("git.exe").is_file());
    // git.exe는 <Git>\cmd, <Git>\bin, <Git>\mingw64\bin 중 하나에 있다.
    let beside_git = beside_git.flat_map(|d| d.ancestors().skip(1).take(2).map(|root| root.join("bin").join("bash.exe")).collect::<Vec<_>>());
    installed.chain(beside_git).any(|p| p.is_file())
}

/// 새 세션을 띄우는 옵션에 수집기를 붙인다. 이어하기(--bg --resume)에는 절대 쓰면 안 된다 — 부르는 쪽(resume.rs)이 목적을 보고 거른다.
pub fn with_collector(mut flags: Vec<String>, cwd: &str) -> Vec<String> {
    if flags.iter().any(|f| f == "--settings") {
        return flags;
    }
    let Ok(exe) = std::env::current_exe() else { return flags };
    let secret = flags.windows(2).any(|w| w[0] == "--setting-sources" && !w[1].split(',').any(|s| s.trim() == "user"));
    let original = original_status_line(Path::new(cwd), &crate::paths::claude_home(), secret);
    let settings = serde_json::json!({ "statusLine": status_line(original, &exe.to_string_lossy(), &usage_file().to_string_lossy(), detect_shell()) });
    flags.splice(1..1, ["--settings".to_string(), settings.to_string()]);
    flags
}

/// 이 세션에서 원래 쓰였을 statusLine 설정. claude의 우선순위(폴더의 local > 폴더의 공유 설정 > 사용자 설정)를 따르고, 시크릿 모드면 사용자 설정은 보지 않는다.
fn original_status_line(cwd: &Path, claude_home: &Path, secret: bool) -> Option<Map<String, Value>> {
    let project = cwd.join(".claude");
    let mut files = vec![project.join("settings.local.json"), project.join("settings.json")];
    if !secret {
        files.push(claude_home.join("settings.json"));
    }
    files.iter().find_map(|f| {
        let text = std::fs::read_to_string(f).ok()?;
        let settings: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
        settings.get("statusLine")?.as_object().cloned()
    })
}

/// 원래 설정에서 명령만 바꾼다(padding, refreshInterval 등은 그대로).
fn status_line(original: Option<Map<String, Value>>, exe: &str, file: &str, shell: Shell) -> Value {
    let mut out = original.unwrap_or_default();
    // 원래 명령이 이미 이 수집기면(설정을 복사해 둔 경우) 자기 자신을 다시 부르지 않게 원래 명령이 없는 것으로 본다.
    let command = out.get("command").and_then(Value::as_str).filter(|c| !c.trim().is_empty() && !c.contains(COLLECTOR_FLAG)).map(str::to_string);
    let wrapped = match shell {
        Shell::Posix => posix_command(command.as_deref(), exe, file),
        Shell::PowerShell => powershell_command(command.as_deref(), exe, file),
    };
    out.insert("type".to_string(), Value::from("command"));
    out.insert("command".to_string(), Value::from(wrapped));
    Value::Object(out)
}

fn posix_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// 입력을 한 번 읽어 수집기와 원래 명령에 똑같이 넘긴다. 수집은 뒤에서 돌아 원래 명령을 늦추지 않고, 서로의 실패가 상대에게 번지지 않는다.
fn posix_command(original: Option<&str>, exe: &str, file: &str) -> String {
    let path = |p: &str| posix_quote(&if cfg!(windows) { p.replace('\\', "/") } else { p.to_string() });
    let (exe, file) = (path(exe), path(file));
    let mut lines = vec![
        format!("[ -n \"${{{NESTED_ENV}:-}}\" ] && exit 0"),
        // 명령 치환은 끝의 줄바꿈을 지우므로 x를 붙였다 뗀다
        "_ctm_in=$(cat; printf x); _ctm_in=${_ctm_in%x}".to_string(),
        format!("( printf '%s' \"$_ctm_in\" | {exe} {COLLECTOR_FLAG} {file} ) >/dev/null 2>&1 &"),
    ];
    if let Some(original) = original {
        lines.push(format!("export {NESTED_ENV}=1"));
        lines.push("printf '%s' \"$_ctm_in\" | {".to_string());
        lines.push(original.to_string());
        lines.push("}".to_string());
    } else {
        lines.push("exit 0".to_string());
    }
    lines.join("\n")
}

/// Git Bash가 없는 Windows용. 원래 명령은 같은 PowerShell을 하나 더 띄워 그대로 실행한다(표준 입력을 직접 읽는 명령도 똑같이 동작한다).
fn powershell_command(original: Option<&str>, exe: &str, file: &str) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "''"));
    let (exe, file) = (quote(exe), quote(file));
    let mut lines = vec![
        format!("if ($env:{NESTED_ENV}) {{ exit 0 }}"),
        "$ctm_enc = New-Object Text.UTF8Encoding $false; $OutputEncoding = $ctm_enc; try { [Console]::InputEncoding = $ctm_enc } catch {}".to_string(),
        "$ctm_in = [Console]::In.ReadToEnd()".to_string(),
        format!("if (Test-Path -LiteralPath {exe}) {{ try {{ $ctm_in | & {exe} {COLLECTOR_FLAG} {file} 2>$null | Out-Null }} catch {{}} }}"),
    ];
    if let Some(original) = original {
        let utf16: Vec<u8> = original.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
        lines.push(format!("$env:{NESTED_ENV} = '1'"));
        lines.push(format!("$ctm_in | & (Get-Process -Id $PID).Path -NoProfile -NonInteractive -EncodedCommand {encoded}"));
        lines.push("exit $LASTEXITCODE".to_string());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage_limits::LimitKind;
    use std::io::Write;
    use std::process::{Command, Stdio};

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ctm 수집 (시험) {tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn input(five: f64, resets_at: i64) -> String {
        serde_json::json!({ "cwd": "C:/비밀", "prompt": "비밀 지시", "cost": { "total_cost_usd": 1 }, "rate_limits": { "five_hour": { "used_percentage": five, "resets_at": resets_at } } }).to_string()
    }

    #[test]
    fn only_the_limits_are_saved_and_unchanged_values_are_not_rewritten() {
        let dir = tmp("save");
        let file = dir.join("새 폴더").join("usage-limits.json");
        let now = 1_800_000_000_000;
        let reset = now / 1000 + 3600;
        assert!(collect(&file, input(26.0, reset).as_bytes(), Some("a"), now));
        let raw = std::fs::read_to_string(&file).unwrap();
        for private in ["비밀", "cwd", "prompt", "cost"] {
            assert!(!raw.contains(private), "{private}: {raw}");
        }
        assert_eq!(read_usage(&file).get(LimitKind::FiveHour).unwrap().used, 26.0);
        assert!(!collect(&file, input(26.0, reset).as_bytes(), Some("a"), now + 1_000), "같은 값을 계속 쓰지 않는다");
        assert!(collect(&file, input(26.0, reset).as_bytes(), Some("a"), now + 30_000), "확인한 시각은 갱신한다");
        for bad in ["", "not json", "{}", r#"{"rate_limits":null}"#, r#"{"rate_limits":{"five_hour":{"used_percentage":null}}}"#] {
            assert!(!collect(&file, bad.as_bytes(), Some("a"), now + 60_000), "{bad}");
        }
        std::fs::write(&file, "{깨진").unwrap();
        assert!(collect(&file, input(3.0, reset).as_bytes(), None, now), "망가진 파일은 새로 쓴다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn many_sessions_writing_at_once_keep_the_highest_value() {
        let dir = tmp("race");
        let file = dir.join("u.json");
        let now = 1_800_000_000_000;
        let reset = now / 1000 + 3600;
        std::thread::scope(|s| {
            for i in 0..12 {
                let file = &file;
                s.spawn(move || collect(file, input(f64::from(i), reset + i64::from(i % 3)).as_bytes(), Some("a"), now));
            }
        });
        assert_eq!(read_usage(&file).get(LimitKind::FiveHour).unwrap().used, 11.0);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "잠금·임시 파일이 남지 않는다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_account_mark_does_not_reveal_the_account() {
        let v = |a: &str| serde_json::json!({ "oauthAccount": { "accountUuid": a, "organizationUuid": "org-1", "emailAddress": "x@example.com" } });
        let a = account_in(&v("11111111-aaaa")).unwrap();
        assert!(a.len() == 16 && !a.contains("1111") && a != account_in(&v("22222222-bbbb")).unwrap());
        assert_eq!(account_in(&serde_json::json!({})), None);
    }

    #[test]
    fn the_original_status_line_follows_claude_precedence_and_secret_mode_ignores_the_user_file() {
        let dir = tmp("origin");
        let (cwd, home) = (dir.join("일 (1)"), dir.join("home"));
        std::fs::create_dir_all(cwd.join(".claude")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let line = |c: &str| serde_json::json!({ "statusLine": { "type": "command", "command": c, "padding": 2 } }).to_string();
        let command = |secret| original_status_line(&cwd, &home, secret).and_then(|m| m["command"].as_str().map(str::to_string));
        assert_eq!(command(false), None);
        std::fs::write(home.join("settings.json"), line("user")).unwrap();
        assert_eq!((command(false).as_deref(), command(true)), (Some("user"), None));
        std::fs::write(cwd.join(".claude/settings.json"), line("shared")).unwrap();
        assert_eq!(command(true).as_deref(), Some("shared"));
        std::fs::write(cwd.join(".claude/settings.local.json"), line("local")).unwrap();
        assert_eq!(command(false).as_deref(), Some("local"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn other_options_are_kept_and_our_own_command_is_never_wrapped_again() {
        let original = serde_json::json!({ "type": "command", "command": "node a.js", "padding": 2, "refreshInterval": 5 }).as_object().cloned();
        for shell in [Shell::Posix, Shell::PowerShell] {
            let once = status_line(original.clone(), "C:/앱 (Tauri)/a.exe", "C:/d/u.json", shell);
            assert_eq!((&once["padding"], &once["refreshInterval"], &once["type"]), (&Value::from(2), &Value::from(5), &Value::from("command")));
            let twice = status_line(once.as_object().cloned(), "C:/앱 (Tauri)/a.exe", "C:/d/u.json", shell);
            assert_eq!(twice["command"].as_str().unwrap().matches(COLLECTOR_FLAG).count(), 1);
            assert_eq!(twice["padding"], 2);
        }
    }

    #[test]
    fn the_collector_is_added_once_right_after_bg() {
        let flags = with_collector(vec!["--bg".to_string(), "--name".to_string(), "tm-1".to_string()], ".");
        assert_eq!(flags[..2], ["--bg".to_string(), "--settings".to_string()]);
        assert!(serde_json::from_str::<Value>(&flags[2]).unwrap()["statusLine"]["command"].as_str().unwrap().contains(COLLECTOR_FLAG));
        assert_eq!(with_collector(flags.clone(), "."), flags);
    }

    // --- 실제 셸로 실행: 수집기 자리에는 받은 입력을 파일에 적는 스크립트를 둔다 ---

    fn run_shell(program: &str, args: &[&str], script: &str, stdin: &str) -> (String, bool) {
        let mut child = Command::new(program).args(args).arg(script).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (String::from_utf8_lossy(&out.stdout).into_owned(), out.status.success())
    }

    fn wait_for(file: &Path) -> String {
        for _ in 0..100 {
            if let Some(s) = std::fs::read_to_string(file).ok().filter(|s| !s.is_empty()) {
                return s;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        String::new()
    }

    fn bash() -> Option<String> {
        if !cfg!(windows) {
            return Some("sh".to_string());
        }
        ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(std::env::var_os).map(|d| Path::new(&d).join("Git/bin/bash.exe")).find(|p| p.is_file()).map(|p| p.to_string_lossy().into_owned())
    }

    #[test]
    fn in_a_posix_shell_both_get_the_same_input_and_neither_failure_reaches_the_other() {
        let Some(bash) = bash() else { return eprintln!("Git Bash가 없어 건너뜀") };
        let dir = tmp("posix 'q'");
        let exe = dir.join("수집기 (1).sh");
        std::fs::write(&exe, "#!/bin/sh\ncat > \"$2\"\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let stdin = "{\"a\":\"한글 $HOME `x` \\\\ '\"}\n\n";
        let run = |original: Option<&str>, exe: &Path, name: &str| {
            let file = dir.join(name);
            let started = std::time::Instant::now();
            let (out, ok) = run_shell(&bash, &["-c"], &posix_command(original, &exe.to_string_lossy(), &file.to_string_lossy()), stdin);
            (out, ok, file, started.elapsed())
        };
        let (out, ok, file, _) = run(Some("cat; printf 끝 # 주석"), &exe, "정상.json");
        assert_eq!((out, ok), (format!("{stdin}끝"), true));
        assert_eq!(wait_for(&file), stdin);
        // 원래 명령이 실패해도, 문법이 틀려도 수집된다
        for (i, bad) in ["printf 앞; exit 3", "없는명령어xyz", "if then"].iter().enumerate() {
            let (_, ok, file, _) = run(Some(bad), &exe, &format!("실패{i}.json"));
            assert!(!ok, "{bad}: 실패도 그대로 전한다");
            assert_eq!(wait_for(&file), stdin, "{bad}");
        }
        // 수집기가 없어도 원래 표시는 그대로다
        assert_eq!(run(Some("cat"), &dir.join("없음.exe"), "x.json").0, stdin);
        // 원래 명령이 없으면 빈 출력
        let (out, ok, file, _) = run(None, &exe, "없음.json");
        assert_eq!((out.as_str(), ok), ("", true));
        assert_eq!(wait_for(&file), stdin);
        // 원래 명령이 이 명령을 다시 부르면 안쪽은 바로 끝난다
        let inner = dir.join("inner.sh");
        std::fs::write(&inner, posix_command(Some("printf 반복"), &exe.to_string_lossy(), "/dev/null")).unwrap();
        let nested = format!("{} {}; printf 바깥", posix_quote(&bash.replace('\\', "/")), posix_quote(&inner.to_string_lossy().replace('\\', "/")));
        assert_eq!(run(Some(&nested), &exe, "n.json").0, "바깥");
        // 느린 수집기를 기다리지 않는다
        std::fs::write(&exe, "#!/bin/sh\nsleep 5\n").unwrap();
        let (out, _, _, took) = run(Some("cat"), &exe, "느림.json");
        assert!(out == stdin && took < Duration::from_secs(4), "{took:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn in_powershell_both_get_the_input_and_the_original_reads_stdin_itself() {
        let dir = tmp("ps 'q'");
        let exe = dir.join("수집기 (1).ps1");
        std::fs::write(&exe, "$input | Out-File -Encoding utf8 -LiteralPath $args[1]").unwrap();
        let stdin = "{\"a\":\"한글 $HOME\"}";
        let run = |original: Option<&str>, exe: &Path, name: &str| {
            let file = dir.join(name);
            let args = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command"];
            let (out, ok) = run_shell("powershell", &args, &powershell_command(original, &exe.to_string_lossy(), &file.to_string_lossy()), stdin);
            (out, ok, std::fs::read_to_string(&file).unwrap_or_default())
        };
        let original = "$j = [Console]::In.ReadToEnd() | ConvertFrom-Json; [Console]::Out.Write(\"n=\" + $j.a.Length)";
        let (out, ok, saved) = run(Some(original), &exe, "가.json");
        assert_eq!((out.trim(), ok), (format!("n={}", "한글 $HOME".encode_utf16().count()).as_str(), true));
        assert!(saved.contains("한글 $HOME"), "{saved}");
        let (_, ok, saved) = run(Some("exit 3"), &exe, "나.json");
        assert!(!ok && saved.contains("한글"));
        assert_eq!(run(Some("[Console]::Out.Write('그대로'.Length)"), &dir.join("없음.exe"), "다.json").0.trim(), "3");
        assert_eq!(run(None, &exe, "라.json").0, "");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
