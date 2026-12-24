// 사용 한도(5시간·주간) 기능의 판단 부분 — 값 합치기, 설정 검증, 경고·일시정지·이어하기 상태 기계.
// 여기에는 시계도 파일도 프로세스도 없다. 시각과 세션 목록은 인자로 받고, 할 일은 [`Action`]으로 돌려주며, 실제 실행은 usage_guard.rs가 맡는다.
//
// 값의 성질: 같은 창(초기화 시각이 같은 구간) 안에서 사용률은 늘기만 한다. 그래서 여러 세션의 값 중 가장 큰 것이 가장 최신이다.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 여러 세션이 알려 주는 초기화 시각은 몇 초씩 다를 수 있다 — 이만큼까지는 같은 창으로 본다.
pub const SAME_WINDOW_SEC: i64 = 60;
/// 이보다 오래된 값은 "몇 분 전 값"으로만 보여 주고 새로 경고하거나 정지하지 않는다.
/// 근거: 일하는 세션은 응답마다 값을 보내는데, 응답 없이 가장 오래 이어질 수 있는 구간이 도구 호출 하나(Bash 최대 10분)다.
pub const STALE_MS: i64 = 10 * 60_000;
const ASK_TRIES: u32 = 3;
const ASK_RETRY_MS: i64 = 5_000;
const STOP_TRIES: u32 = 3;
const STOP_RETRY_MS: i64 = 10_000;
const RESUME_TRIES: u32 = 2;
/// 한꺼번에 깨우면 한도를 다시 빠르게 쓰고 데몬에도 부담이라 하나씩 띄운다.
pub const RESUME_GAP_MS: i64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LimitKind {
    FiveHour,
    SevenDay,
}

impl LimitKind {
    pub const ALL: [LimitKind; 2] = [LimitKind::FiveHour, LimitKind::SevenDay];

    pub fn label(self) -> &'static str {
        match self {
            LimitKind::FiveHour => "5시간 한도",
            LimitKind::SevenDay => "주간 한도",
        }
    }

    /// 창의 길이보다 먼 초기화 시각은 잘못된 값이다(그대로 받으면 "더 뒤인 창 우선" 규칙 때문에 계속 이긴다).
    fn max_ahead_sec(self) -> i64 {
        match self {
            LimitKind::FiveHour => 6 * 3600,
            LimitKind::SevenDay => 8 * 24 * 3600,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 값
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reading {
    pub used: f64,
    /// 초기화 시각(Unix 초)
    pub resets_at: i64,
    /// 이 값을 마지막으로 확인한 시각(ms)
    pub received_at: i64,
}

impl Reading {
    pub fn is_past(&self, now_ms: i64) -> bool {
        now_ms >= self.resets_at * 1000
    }
    pub fn is_stale(&self, now_ms: i64) -> bool {
        (now_ms - self.received_at).abs() > STALE_MS
    }
}

/// 로그아웃한 계정의 창 — 아직 떠 있는 옛 세션이 그 값을 새 계정 것처럼 보내면 걸러 낸다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetiredWindow {
    pub account: String,
    pub kind: LimitKind,
    pub resets_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageData {
    /// 계정을 구분하는 값(되돌릴 수 없는 해시). 모르면 None.
    pub account: Option<String>,
    pub five_hour: Option<Reading>,
    pub seven_day: Option<Reading>,
    pub retired: Vec<RetiredWindow>,
}

fn same_window(a: i64, b: i64) -> bool {
    (a - b).abs() <= SAME_WINDOW_SEC
}

impl UsageData {
    pub fn get(&self, kind: LimitKind) -> Option<Reading> {
        match kind {
            LimitKind::FiveHour => self.five_hour,
            LimitKind::SevenDay => self.seven_day,
        }
    }

    fn slot(&mut self, kind: LimitKind) -> &mut Option<Reading> {
        match kind {
            LimitKind::FiveHour => &mut self.five_hour,
            LimitKind::SevenDay => &mut self.seven_day,
        }
    }

    /// 세션 하나가 보낸 값을 합친다.
    pub fn merge(&mut self, account: Option<&str>, incoming: &[(LimitKind, f64, i64)], now_ms: i64) {
        let now_sec = now_ms / 1000;
        self.retired.retain(|r| r.resets_at > now_sec);
        if let Some(account) = account {
            let from_old_account = incoming.iter().any(|(kind, _, at)| self.retired.iter().any(|r| r.account != account && r.kind == *kind && same_window(r.resets_at, *at)));
            if from_old_account {
                return;
            }
            if let Some(previous) = self.account.clone().filter(|p| p != account) {
                for kind in LimitKind::ALL {
                    let Some(old) = self.slot(kind).take() else { continue };
                    self.retired.push(RetiredWindow { account: previous.clone(), kind, resets_at: old.resets_at });
                }
                // 계정이 막 바뀐 순간 옛 세션이 먼저 보냈을 수 있다 — 방금 물러난 창과 같으면 받지 않는다.
                self.account = Some(account.to_string());
                return self.merge(Some(account), incoming, now_ms);
            }
            self.account = Some(account.to_string());
        }
        for (kind, used, resets_at) in incoming.iter().copied() {
            if !used.is_finite() || used < 0.0 || resets_at <= now_sec || resets_at > now_sec + kind.max_ahead_sec() {
                continue;
            }
            let slot = self.slot(kind);
            let next = Reading { used, resets_at, received_at: now_ms };
            match slot {
                Some(cur) if same_window(cur.resets_at, resets_at) => {
                    // 더 작은 값은 한동안 응답이 없던 세션의 옛 값이다. 초기화 시각은 조금씩 밀리지 않게 처음 것을 쓴다.
                    if used >= cur.used {
                        *slot = Some(Reading { resets_at: cur.resets_at, ..next });
                    }
                }
                Some(cur) if cur.resets_at > resets_at => {}
                _ => *slot = Some(next),
            }
        }
    }
}

/// statusLine 입력(JSON)에서 한도 값만 꺼낸다.
pub fn parse_rate_limits(input: &Value) -> Vec<(LimitKind, f64, i64)> {
    let Some(limits) = input.get("rate_limits") else { return Vec::new() };
    [(LimitKind::FiveHour, "five_hour"), (LimitKind::SevenDay, "seven_day")]
        .into_iter()
        .filter_map(|(kind, key)| {
            let w = limits.get(key)?;
            Some((kind, w.get("used_percentage")?.as_f64()?, w.get("resets_at")?.as_f64()? as i64))
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// 설정
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LimitRule {
    pub warn_on: bool,
    pub warn_at: i64,
    pub pause_on: bool,
    pub pause_at: i64,
}

impl Default for LimitRule {
    fn default() -> Self {
        Self { warn_on: false, warn_at: 80, pause_on: false, pause_at: 90 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GuardSettings {
    pub five_hour: LimitRule,
    pub seven_day: LimitRule,
    /// 정리 시간(분)
    pub grace_min: i64,
    pub auto_resume: bool,
}

impl Default for GuardSettings {
    fn default() -> Self {
        Self { five_hour: LimitRule::default(), seven_day: LimitRule::default(), grace_min: 5, auto_resume: false }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FieldError {
    /// 화면의 입력 칸을 가리키는 이름(예: fiveHour.warnAt)
    pub field: String,
    pub message: String,
}

impl GuardSettings {
    pub fn rule(&self, kind: LimitKind) -> LimitRule {
        match kind {
            LimitKind::FiveHour => self.five_hour,
            LimitKind::SevenDay => self.seven_day,
        }
    }

    /// 저장된 값 읽기 — 없거나 형식이 다르거나 규칙에 안 맞으면 모두 꺼진 처음 값으로 동작한다.
    pub fn from_saved(raw: Option<&Value>) -> Self {
        raw.and_then(|v| serde_json::from_value::<Self>(v.clone()).ok()).filter(|s| s.validate().is_empty()).unwrap_or_default()
    }

    /// 화면(renderer/lib/usageLimits.js)과 같은 규칙이다 — tests/fixtures/usageLimitRules.json을 양쪽 시험이 함께 쓴다.
    pub fn validate(&self) -> Vec<FieldError> {
        let mut errors = Vec::new();
        let mut add = |field: String, message: String| errors.push(FieldError { field, message });
        for (kind, name) in [(LimitKind::FiveHour, "fiveHour"), (LimitKind::SevenDay, "sevenDay")] {
            let r = self.rule(kind);
            let (warn_ok, pause_ok) = ((1..=100).contains(&r.warn_at), (1..=100).contains(&r.pause_at));
            if !warn_ok {
                add(format!("{name}.warnAt"), "1~100 사이의 정수를 입력하세요.".to_string());
            }
            if !pause_ok {
                add(format!("{name}.pauseAt"), "1~100 사이의 정수를 입력하세요.".to_string());
            }
            if warn_ok && pause_ok && r.warn_on && r.pause_on && r.warn_at >= r.pause_at {
                add(format!("{name}.warnAt"), format!("경고 기준은 정지 기준({}%)보다 낮아야 합니다", r.pause_at));
            }
        }
        if !(1..=60).contains(&self.grace_min) {
            add("graceMin".to_string(), "1~60 사이의 정수를 입력하세요.".to_string());
        }
        errors
    }
}

// ---------------------------------------------------------------------------------------------
// 상태
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowMark {
    pub kind: LimitKind,
    pub resets_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HitLimit {
    pub kind: LimitKind,
    pub threshold: i64,
    pub used: f64,
    pub resets_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pause {
    pub started_at: i64,
    pub limits: Vec<HitLimit>,
    /// 새로 일하기 시작한 세션도 정리 대상으로 받는 마지막 시각. 세션 목록을 처음 확인한 때부터 잰다(확인 전이면 None).
    pub drain_until: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionKind {
    Lead,
    Member,
}

/// 앱에 등록된 세션 하나의 지금 모습.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRef {
    pub id: String,
    pub session_id: String,
    pub kind: SessionKind,
    /// 팀장의 internalId(재시작해도 안 바뀐다)
    #[serde(default)]
    pub internal_id: Option<String>,
    pub cwd: String,
    pub label: String,
    /// 팀원이면 소속 팀장의 internalId
    #[serde(default)]
    pub lead_internal_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionView {
    pub session: SessionRef,
    /// 턴이 진행 중이다. 쉬는 중이거나 사용자의 답을 기다리는 중이면 false.
    pub working: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "state", content = "reason")]
pub enum ResumeResult {
    #[default]
    None,
    Done,
    Failed(String),
    /// 깨우면 안 되는 세션(사용자가 종료·삭제함 등). 다시 시도해도 달라지지 않는다.
    Skipped(String),
    /// 지금은 깨우면 안 되지만(사용자의 답을 기다림 등) 나중에 다시 시도할 수 있다
    Waiting(String),
}

impl ResumeResult {
    pub fn can_retry(&self) -> bool {
        matches!(self, ResumeResult::Failed(_) | ResumeResult::Waiting(_))
    }
    /// 이어하기를 시도했지만 이어하지 못한 이유.
    pub fn problem(&self) -> Option<&str> {
        match self {
            ResumeResult::Failed(why) | ResumeResult::Skipped(why) | ResumeResult::Waiting(why) => Some(why),
            ResumeResult::None | ResumeResult::Done => None,
        }
    }
}

/// 이 기능이 정리시키거나 멈춘 세션.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tracked {
    pub session: SessionRef,
    /// 이번 일시정지에서 정리 요청이 전달됐다
    #[serde(default)]
    pub asked: bool,
    #[serde(default)]
    pub ask_tries: u32,
    #[serde(default)]
    pub retry_at: i64,
    #[serde(default)]
    pub deadline: i64,
    /// 정리가 끝났다(스스로 끝냈거나, 멈췄거나, 더 시도하지 않는다)
    #[serde(default)]
    pub settled: bool,
    #[serde(default)]
    pub stopped: bool,
    #[serde(default)]
    pub stop_tries: u32,
    /// 끝내 멈추지 못했다
    #[serde(default)]
    pub stop_failed: bool,
    /// 풀리면 이어서 하라고 알려야 한다(정리 요청을 받았거나 멈춘 적이 있다)
    #[serde(default)]
    pub owed: bool,
    #[serde(default)]
    pub resume: ResumeResult,
    #[serde(default)]
    pub resume_tries: u32,
    /// 이 팀원이 멈춰 있다고 팀장에게 알렸다
    #[serde(default)]
    pub told: bool,
    /// 지금 실행 중인 일이 있다. 앱이 꺼지면 사라져야 하므로 저장하지 않는다.
    #[serde(skip)]
    pub in_flight: bool,
}

impl Tracked {
    fn new(session: SessionRef, deadline: i64) -> Self {
        Self { session, asked: false, ask_tries: 0, retry_at: 0, deadline, settled: false, stopped: false, stop_tries: 0, stop_failed: false, owed: false, resume: ResumeResult::None, resume_tries: 0, told: false, in_flight: false }
    }
    pub fn waits_for_resume(&self) -> bool {
        self.owed && self.resume == ResumeResult::None
    }
    /// 정리시키거나 멈춘 뒤 아직 이어하지 않았다.
    fn is_held(&self) -> bool {
        self.owed && matches!(self.resume, ResumeResult::None | ResumeResult::Failed(_))
    }
    /// 다음 '모두 이어하기'·'다시 시도'에서 이어할 수 있다.
    fn is_resumable(&self) -> bool {
        self.owed && (self.resume == ResumeResult::None || self.resume.can_retry())
    }
    /// 정리시키거나 멈춘 팀원인데 이어하지도, 팀장에게 알리지도 않았다.
    fn is_untold(&self) -> bool {
        self.session.kind == SessionKind::Member && self.owed && !self.told && self.resume != ResumeResult::Done
    }
}

/// 팀원의 턴이 끝난 것을 보았을 때 팀장에게 "작업을 마친 것 같다"고 알릴지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishNotice {
    Send,
    /// 정리하고 멈춘 것이다. 이어하지 않게 되면 [`Action::TellLead`]로 따로 알린다.
    Skip,
    /// 정리 요청·정지·이어하기를 실행하는 중이라 아직 모른다 — 다음에 다시 판단한다
    Later,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Recovery {
    /// 하나씩 이어하는 중(false면 사용자가 '모두 이어하기'를 누르기를 기다린다)
    pub running: bool,
    pub next_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GuardState {
    /// 이미 경고한 창
    pub warned: Vec<WindowMark>,
    /// '지금 해제'한 창 — 초기화될 때까지 다시 멈추지 않는다
    pub dismissed: Vec<WindowMark>,
    pub pause: Option<Pause>,
    pub recovery: Option<Recovery>,
    pub sessions: Vec<Tracked>,
    /// 이어하지 않기로 했지만 멈춰 있다고 팀장에게 아직 알리지 못한 팀원
    pub tells: Vec<Tracked>,
    /// 화면에 떠 있는 경고. 창마다 한 번만 알리므로 저장하지 않는다(앱을 다시 켜도 되살리지 않는다).
    #[serde(skip)]
    pub notices: Vec<HitLimit>,
    /// 이번 실행에서 첫 판단을 했는지
    #[serde(skip)]
    started: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// 정리 요청을 보낸다 → [`GuardState::on_asked`]
    AskWrapUp(SessionRef),
    /// 멈춘다 → [`GuardState::on_stop`]
    Stop(SessionRef),
    /// 이어하게 한다 → [`GuardState::on_resume`]. was_stopped면 이 기능이 멈춘 세션이고, told면 멈춰 있다고 팀장에게 이미 알린 팀원이다.
    Resume { session: SessionRef, was_stopped: bool, told: bool },
    /// 정리하고 멈춘 팀원을 이어하지 않고 있다고 소속 팀장에게 알린다. why는 이어하지 못한 이유.
    TellLead { session: SessionRef, was_stopped: bool, why: Option<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    Stopped,
    /// 멈추기 직전에 보니 이미 일이 끝났거나, 목록에 없거나, 일시정지가 풀렸다 — 건드리지 않았다
    NotNeeded,
    Failed,
    /// 세션 목록을 확인하지 못했다 — 멈추지 않고 다시 확인한다
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ResumeOutcome {
    Resumed,
    /// 멈춰 있다는 알림을 받은 팀장이 이미 이어서 시켰다 — 앱은 아무것도 보내지 않았다
    AlreadyWorking,
    /// 다시 시도해도 달라지지 않는다
    Skip(String),
    /// 지금은 안 되지만 나중에 다시 시도할 수 있다
    Wait(String),
    Failed(String),
}

pub struct Input<'a> {
    pub now_ms: i64,
    pub settings: &'a GuardSettings,
    pub usage: &'a UsageData,
    /// 등록된 세션들. 목록을 확인하지 못했거나 확인할 필요가 없었으면 None.
    pub sessions: Option<&'a [SessionView]>,
}

fn marked(marks: &[WindowMark], kind: LimitKind, resets_at: i64) -> bool {
    marks.iter().any(|m| m.kind == kind && same_window(m.resets_at, resets_at))
}

impl GuardState {
    pub fn is_paused(&self) -> bool {
        self.pause.is_some()
    }

    /// 다음 판단에 세션 목록이 필요한가(필요할 때만 `claude agents`를 부른다).
    pub fn needs_sessions(&self, now_ms: i64) -> bool {
        match &self.pause {
            Some(p) => p.drain_until.map_or(true, |t| now_ms < t) || self.sessions.iter().any(|s| !s.settled),
            None => self.to_tell().next().is_some(),
        }
    }

    /// 팀장에게 알려야 할 멈춘 팀원: 사용자가 안내를 닫았거나(tells), 이어하기를 시도했지만 하지 못했다. 사용자가 아직 고르지 않은 팀원은 알리지 않는다 —
    /// 팀장과 '모두 이어하기'가 같은 팀원에게 따로 일을 시키게 된다. 팀장도 멈춰 있으면 기다린다(알림이 팀장을 깨우면 안 된다).
    fn to_tell(&self) -> impl Iterator<Item = &Tracked> {
        let lead_held = |s: &Tracked| self.sessions.iter().any(|l| l.session.kind == SessionKind::Lead && l.session.internal_id == s.session.lead_internal_id && (l.in_flight || l.is_held()));
        let tried = self.sessions.iter().filter(|s| s.resume.problem().is_some());
        tried.chain(&self.tells).filter(move |s| s.is_untold() && !s.in_flight && !lead_held(s))
    }

    /// 턴이 끝난 팀원을 팀장에게 알릴지. 이 기능이 정리시키거나 멈춘 세션만 건너뛰고, 이미 이어했거나 팀장에게 알린 세션은 보통 팀원과 같다.
    pub fn finish_notice(&self, id: &str) -> FinishNotice {
        match self.sessions.iter().chain(&self.tells).find(|s| s.session.id == id) {
            Some(s) if s.in_flight => FinishNotice::Later,
            Some(s) if s.is_untold() => FinishNotice::Skip,
            _ => FinishNotice::Send,
        }
    }

    fn tell_leads(&mut self, input: &Input, actions: &mut Vec<Action>) {
        let Some(live) = input.sessions else { return };
        let ready: Vec<String> = self
            .to_tell()
            .filter(|s| !live.iter().any(|v| v.working && v.session.id == s.session.id)) // 아직 정리 중이면 끝난 뒤에
            .map(|s| s.session.id.clone())
            .collect();
        for s in self.sessions.iter_mut().chain(&mut self.tells).filter(|s| ready.contains(&s.session.id)) {
            s.told = true;
            let why = s.resume.problem().map(str::to_string);
            actions.push(Action::TellLead { session: s.session.clone(), was_stopped: s.stopped, why });
        }
        self.tells.retain(|s| !s.told);
    }

    /// 정리가 아직 진행 중인가(화면 표시용).
    pub fn is_draining(&self) -> bool {
        self.is_paused() && self.sessions.iter().any(|s| !s.settled)
    }

    pub fn step(&mut self, input: &Input) -> Vec<Action> {
        let now = input.now_ms;
        for marks in [&mut self.warned, &mut self.dismissed] {
            marks.retain(|m| now < m.resets_at * 1000);
        }
        if !self.started {
            self.started = true;
            self.after_restart(input);
        }
        self.update_pause(input);
        self.update_warnings(input);
        let mut actions = Vec::new();
        if self.is_paused() {
            self.drain(input, &mut actions);
        } else {
            self.recover(now, &mut actions);
            self.tell_leads(input, &mut actions);
        }
        actions
    }

    /// 정리 시간 도중에 앱이 꺼졌다 켜졌다 — 요청을 아직 못 받은 세션에게는 정리 시간을 새로 준다(받은 세션의 기한은 그대로).
    fn after_restart(&mut self, input: &Input) {
        if self.is_paused() {
            for s in self.sessions.iter_mut().filter(|s| !s.settled && !s.asked) {
                s.deadline = input.now_ms + input.settings.grace_min * 60_000;
                s.ask_tries = 0;
                s.retry_at = 0;
            }
        }
    }

    /// 지금 일시정지 기준을 넘은 한도. `known_ok`면 오래된 값도 인정한다(이미 정지한 상태를 이어 갈지 볼 때만).
    fn over_limit(&self, kind: LimitKind, input: &Input, known_ok: bool) -> Option<HitLimit> {
        let rule = input.settings.rule(kind);
        let r = input.usage.get(kind)?;
        let hit = rule.pause_on && !r.is_past(input.now_ms) && (known_ok || !r.is_stale(input.now_ms)) && r.used >= rule.pause_at as f64 && !marked(&self.dismissed, kind, r.resets_at);
        hit.then_some(HitLimit { kind, threshold: rule.pause_at, used: r.used, resets_at: r.resets_at })
    }

    fn update_pause(&mut self, input: &Input) {
        let now = input.now_ms;
        let paused = self.is_paused();
        // 정지 중에는 오래된 값도 본다: 같은 창의 사용률은 줄지 않으므로, 넘었던 한도를 "모른다"며 풀어 주면 안 된다.
        let over: Vec<HitLimit> = LimitKind::ALL.into_iter().filter_map(|k| self.over_limit(k, input, paused)).collect();
        let Some(pause) = &mut self.pause else {
            if !over.is_empty() {
                self.start_pause(now, over);
            }
            return;
        };
        let mut by_reset = true;
        let mut kept: Vec<HitLimit> = Vec::new();
        for old in std::mem::take(&mut pause.limits) {
            if over.iter().any(|o| o.kind == old.kind) {
                continue; // 아래에서 최신 값으로 넣는다
            }
            let rule = input.settings.rule(old.kind);
            let current = input.usage.get(old.kind);
            if now >= old.resets_at * 1000 {
                continue; // 초기화됨
            }
            match current {
                _ if !rule.pause_on => by_reset = false,
                Some(r) if same_window(r.resets_at, old.resets_at) => by_reset = false, // 사용자가 기준을 올렸다
                Some(_) => {}                                                           // 창이 바뀌었고 기준 아래다
                None => kept.push(old),                                                 // 값이 없어졌다 — 알고 있던 초기화 시각까지 기다린다
            }
        }
        let hit: Vec<WindowMark> = over.iter().map(|l| WindowMark { kind: l.kind, resets_at: l.resets_at }).collect();
        kept.extend(over);
        kept.sort_by_key(|l| l.kind as u8);
        let cleared = kept.is_empty();
        pause.limits = kept;
        for m in hit {
            self.mark_warned(m.kind, m.resets_at); // 정지 중인 한도를 따로 경고하지 않는다
        }
        if cleared {
            self.release(now, by_reset && input.settings.auto_resume);
        }
    }

    fn start_pause(&mut self, now: i64, limits: Vec<HitLimit>) {
        for l in &limits {
            self.mark_warned(l.kind, l.resets_at);
            self.notices.retain(|n| n.kind != l.kind);
        }
        // 아직 이어하지 못한 세션은 새 일시정지로 넘긴다. 이미 이어한 세션은 다시 일하고 있으면 새로 잡힌다.
        self.recovery = None;
        self.tells.extend(self.sessions.iter().filter(|s| s.is_untold() && !s.is_resumable()).cloned());
        self.sessions.retain(Tracked::is_resumable);
        for s in &mut self.sessions {
            s.settled = true;
            s.resume = ResumeResult::None;
            s.resume_tries = 0;
        }
        self.pause = Some(Pause { started_at: now, limits, drain_until: None });
    }

    fn release(&mut self, now: i64, run: bool) {
        self.pause = None;
        self.sessions.retain(|s| s.owed || s.in_flight);
        self.recovery = (!self.sessions.is_empty()).then_some(Recovery { running: run, next_at: now });
    }

    fn mark_warned(&mut self, kind: LimitKind, resets_at: i64) {
        if !marked(&self.warned, kind, resets_at) {
            self.warned.push(WindowMark { kind, resets_at });
        }
    }

    fn update_warnings(&mut self, input: &Input) {
        let now = input.now_ms;
        self.notices.retain(|n| now < n.resets_at * 1000 && input.settings.rule(n.kind).warn_on);
        for kind in LimitKind::ALL {
            let rule = input.settings.rule(kind);
            let Some(r) = input.usage.get(kind) else { continue };
            if !rule.warn_on || r.is_past(now) || r.is_stale(now) || r.used < rule.warn_at as f64 || marked(&self.warned, kind, r.resets_at) {
                continue;
            }
            self.mark_warned(kind, r.resets_at);
            self.notices.retain(|n| n.kind != kind);
            self.notices.push(HitLimit { kind, threshold: rule.warn_at, used: r.used, resets_at: r.resets_at });
        }
    }

    fn drain(&mut self, input: &Input, actions: &mut Vec<Action>) {
        let now = input.now_ms;
        let Some(live) = input.sessions else { return }; // 확인하지 못하면 아무것도 멈추지 않는다
        let grace = input.settings.grace_min * 60_000;
        let Some(pause) = &mut self.pause else { return };
        let accepts_new = now < *pause.drain_until.get_or_insert(now + grace);

        for view in live.iter().filter(|v| v.working) {
            let known = self.sessions.iter_mut().find(|s| s.session.session_id == view.session.session_id || s.session.id == view.session.id);
            match known {
                Some(s) => {
                    if s.in_flight {
                        continue; // 결과를 id로 돌려받는다 — 끝날 때까지 바꾸지 않는다
                    }
                    s.session = view.session.clone();
                    // 이전 일시정지에서 정리했거나 스스로 끝냈던 세션이 정리 시간 안에 다시 일한다
                    if s.settled && accepts_new && !s.stop_failed {
                        let owed = s.owed;
                        *s = Tracked { owed, ..Tracked::new(view.session.clone(), now + grace) };
                    }
                }
                None if accepts_new => {
                    self.tells.retain(|t| t.session.id != view.session.id); // 다시 일하고 있다 — 여기부터는 새로 맡은 세션이다
                    self.sessions.push(Tracked::new(view.session.clone(), now + grace));
                }
                None => {}
            }
        }

        for s in self.sessions.iter_mut().filter(|s| !s.settled && !s.in_flight) {
            let working = live.iter().any(|v| v.working && v.session.id == s.session.id);
            if !working {
                // 정리를 마쳤다. 요청이 전달된 직후 턴이 바뀌는 순간일 수 있지만, 다시 일하면 위에서 되돌린다.
                s.settled = true;
            } else if now >= s.deadline {
                if now >= s.retry_at {
                    s.in_flight = true;
                    actions.push(Action::Stop(s.session.clone()));
                }
            } else if !s.asked && s.ask_tries < ASK_TRIES && now >= s.retry_at {
                s.in_flight = true;
                actions.push(Action::AskWrapUp(s.session.clone()));
            }
        }
    }

    fn recover(&mut self, now: i64, actions: &mut Vec<Action>) {
        // 풀리는 순간 실행 중이던 일이 "아무것도 안 함"으로 끝난 세션은 이어할 것이 없다.
        self.sessions.retain(|s| s.owed || s.in_flight);
        let Some(recovery) = &mut self.recovery else {
            self.sessions.clear();
            return;
        };
        if self.sessions.is_empty() {
            self.recovery = None;
            return;
        }
        if !recovery.running || now < recovery.next_at || self.sessions.iter().any(|s| s.in_flight) {
            return;
        }
        let next = [SessionKind::Lead, SessionKind::Member].into_iter().find_map(|kind| self.sessions.iter().position(|s| s.session.kind == kind && s.waits_for_resume()));
        match next {
            Some(i) => {
                let s = &mut self.sessions[i];
                s.in_flight = true;
                actions.push(Action::Resume { session: s.session.clone(), was_stopped: s.stopped, told: s.told });
            }
            None if self.sessions.iter().all(|s| s.resume == ResumeResult::Done) => {
                self.recovery = None;
                self.sessions.clear();
            }
            None => recovery.running = false, // 못 이어한 세션을 화면에 남긴다
        }
    }

    fn finish_flight(&mut self, id: &str) -> Option<&mut Tracked> {
        let s = self.sessions.iter_mut().find(|s| s.session.id == id && s.in_flight)?;
        s.in_flight = false;
        Some(s)
    }

    pub fn on_asked(&mut self, id: &str, delivered: bool, now_ms: i64) {
        let Some(s) = self.finish_flight(id) else { return };
        s.ask_tries += 1;
        if delivered {
            s.asked = true;
            s.owed = true;
        } else {
            s.retry_at = now_ms + ASK_RETRY_MS;
        }
    }

    pub fn on_stop(&mut self, id: &str, outcome: StopOutcome, now_ms: i64) {
        let Some(s) = self.finish_flight(id) else { return };
        match outcome {
            StopOutcome::Stopped => {
                s.stopped = true;
                s.owed = true;
                s.settled = true;
            }
            StopOutcome::NotNeeded => s.settled = true,
            StopOutcome::Unknown => s.retry_at = now_ms + STOP_RETRY_MS,
            StopOutcome::Failed => {
                s.stop_tries += 1;
                s.retry_at = now_ms + STOP_RETRY_MS;
                if s.stop_tries >= STOP_TRIES {
                    s.stop_failed = true;
                    s.settled = true;
                }
            }
        }
    }

    pub fn on_resume(&mut self, id: &str, outcome: ResumeOutcome, now_ms: i64) {
        if let Some(r) = &mut self.recovery {
            r.next_at = now_ms + RESUME_GAP_MS;
        }
        let Some(s) = self.finish_flight(id) else { return };
        s.resume_tries += 1;
        s.resume = match outcome {
            ResumeOutcome::Resumed | ResumeOutcome::AlreadyWorking => ResumeResult::Done,
            ResumeOutcome::Skip(why) => ResumeResult::Skipped(why),
            ResumeOutcome::Wait(why) => ResumeResult::Waiting(why),
            ResumeOutcome::Failed(_) if s.resume_tries < RESUME_TRIES => ResumeResult::None,
            ResumeOutcome::Failed(why) => ResumeResult::Failed(why),
        };
    }

    /// '지금 해제' — 지금 막고 있는 한도는 초기화될 때까지 다시 멈추지 않는다. 다른 한도는 계속 본다.
    pub fn release_now(&mut self, now_ms: i64) {
        if let Some(pause) = &self.pause {
            for l in &pause.limits {
                if !marked(&self.dismissed, l.kind, l.resets_at) {
                    self.dismissed.push(WindowMark { kind: l.kind, resets_at: l.resets_at });
                }
            }
            self.release(now_ms, false);
        }
    }

    /// '모두 이어하기' — 아직 정지 중이면 '지금 해제'를 겸한다. 이어하지 못했던 세션도 상황이 바뀌었을 수 있으면 다시 시도한다.
    pub fn resume_all(&mut self, now_ms: i64) {
        self.release_now(now_ms);
        for s in &mut self.sessions {
            if s.resume.can_retry() {
                s.resume = ResumeResult::None;
                s.resume_tries = 0;
            }
        }
        if let Some(r) = &mut self.recovery {
            r.running = self.sessions.iter().any(|s| s.in_flight || s.waits_for_resume());
        }
    }

    /// 멈춘 세션 안내를 닫는다(이어하지 않는다). 멈춘 팀원은 소속 팀장에게 알린다.
    pub fn dismiss_recovery(&mut self) {
        if !self.is_paused() {
            self.recovery = None;
            let untold = std::mem::take(&mut self.sessions).into_iter().filter(Tracked::is_untold);
            self.tells.extend(untold.map(|s| Tracked { in_flight: false, ..s }));
        }
    }

    pub fn dismiss_notice(&mut self, kind: LimitKind) {
        self.notices.retain(|n| n.kind != kind);
    }

    /// 사용자가 직접 종료·삭제·재시작했거나 직접 말을 건 세션은 더 관여하지 않는다. `key`는 짧은 id 또는 팀장의 internalId.
    pub fn forget(&mut self, key: &str) -> bool {
        let before = self.sessions.len() + self.tells.len();
        for list in [&mut self.sessions, &mut self.tells] {
            list.retain(|s| s.session.id != key && s.session.internal_id.as_deref() != Some(key));
        }
        before != self.sessions.len() + self.tells.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_800_000_000_000;
    const MIN: i64 = 60_000;
    /// 5시간 창은 1시간 뒤, 주간 창은 2일 뒤 초기화
    const R5: i64 = T0 / 1000 + 3600;
    const R7: i64 = T0 / 1000 + 2 * 86_400;

    fn rule(warn: Option<i64>, pause: Option<i64>) -> LimitRule {
        LimitRule { warn_on: warn.is_some(), warn_at: warn.unwrap_or(80), pause_on: pause.is_some(), pause_at: pause.unwrap_or(90) }
    }

    fn reading(used: f64, resets_at: i64, received_at: i64) -> Option<Reading> {
        Some(Reading { used, resets_at, received_at })
    }

    fn sref(id: &str, kind: SessionKind) -> SessionRef {
        SessionRef { id: id.to_string(), session_id: format!("{id}-s"), kind, internal_id: (kind == SessionKind::Lead).then(|| format!("{id}-i")), cwd: "C:/w".to_string(), label: id.to_string(), lead_internal_id: (kind == SessionKind::Member).then(|| "l-i".to_string()) }
    }

    /// 시계·값·세션을 손으로 움직이는 작은 세계.
    struct World {
        now: i64,
        settings: GuardSettings,
        usage: UsageData,
        sessions: Option<Vec<SessionView>>,
        state: GuardState,
    }

    impl World {
        fn new(five: LimitRule, seven: LimitRule) -> Self {
            World { now: T0, settings: GuardSettings { five_hour: five, seven_day: seven, ..Default::default() }, usage: UsageData::default(), sessions: Some(vec![]), state: GuardState::default() }
        }
        fn five(&mut self, used: f64) -> &mut Self {
            self.usage.five_hour = reading(used, R5, self.now);
            self
        }
        fn seven(&mut self, used: f64) -> &mut Self {
            self.usage.seven_day = reading(used, R7, self.now);
            self
        }
        fn put(&mut self, id: &str, kind: SessionKind, working: bool) -> &mut Self {
            let list = self.sessions.get_or_insert_with(Vec::new);
            list.retain(|v| v.session.id != id);
            list.push(SessionView { session: sref(id, kind), working });
            self
        }
        fn step(&mut self) -> Vec<Action> {
            let input = Input { now_ms: self.now, settings: &self.settings, usage: &self.usage, sessions: self.sessions.as_deref() };
            self.state.step(&input)
        }
        /// 한 번 판단하고 할 일을 "ask a1"처럼 줄여 돌려준다.
        fn acts(&mut self) -> Vec<String> {
            self.step()
                .into_iter()
                .map(|a| match a {
                    Action::AskWrapUp(s) => format!("ask {}", s.id),
                    Action::Stop(s) => format!("stop {}", s.id),
                    Action::Resume { session, .. } => format!("resume {}", session.id),
                    Action::TellLead { session, .. } => format!("tell {}", session.id),
                })
                .collect()
        }
        fn at(&mut self, ms: i64) -> &mut Self {
            self.now = ms;
            self
        }
        /// 앱을 껐다 켠다(저장되는 것만 남는다).
        fn restart(&mut self) {
            self.state = serde_json::from_str(&serde_json::to_string(&self.state).unwrap()).unwrap();
        }
        /// 5시간 한도로 정지하고 a1에 정리 요청까지 전달된 상태.
        fn paused_with(five: LimitRule, seven: LimitRule, ids: &[&str]) -> Self {
            let mut w = World::new(five, seven);
            for id in ids {
                w.put(id, SessionKind::Lead, true);
            }
            assert_eq!(w.five(90.0).acts().len(), ids.len());
            for id in ids {
                w.state.on_asked(id, true, T0);
            }
            w
        }
        fn tracked(&self, id: &str) -> &Tracked {
            self.state.sessions.iter().find(|s| s.session.id == id).unwrap()
        }
    }

    // --- 값 합치기 ---

    #[test]
    fn readings_merge_by_window_and_only_grow_within_one() {
        let five = |u: &UsageData| u.five_hour.unwrap();
        let mut u = UsageData::default();
        u.merge(Some("a"), &[(LimitKind::FiveHour, 50.0, R5)], T0);
        u.merge(Some("a"), &[(LimitKind::FiveHour, 40.0, R5 + 3)], T0 + MIN);
        assert_eq!(five(&u), Reading { used: 50.0, resets_at: R5, received_at: T0 }, "낮은 옛 값은 시각도 갱신하지 않는다");
        u.merge(Some("a"), &[(LimitKind::FiveHour, 55.0, R5 - 4)], T0 + MIN);
        assert_eq!(five(&u), Reading { used: 55.0, resets_at: R5, received_at: T0 + MIN });
        u.merge(Some("a"), &[(LimitKind::FiveHour, 1.0, R5 + 5 * 3600)], T0 + 2 * MIN);
        assert_eq!(five(&u).used, 1.0, "새 창이 이긴다");
        u.merge(Some("a"), &[(LimitKind::FiveHour, 99.0, R5)], T0 + 2 * MIN);
        assert_eq!(five(&u).used, 1.0, "지난 창의 큰 값은 버린다");
        let before = u.clone();
        for bad in [(f64::NAN, R5 + 5 * 3600), (-1.0, R5 + 5 * 3600), (99.0, T0 / 1000 - 5), (99.0, R5 + 90 * 86_400)] {
            u.merge(Some("a"), &[(LimitKind::FiveHour, bad.0, bad.1)], T0);
        }
        assert_eq!(u, before, "이상한 값은 받지 않는다");
        u.merge(Some("a"), &[(LimitKind::SevenDay, 0.0, R7)], T0);
        assert_eq!(u.seven_day.unwrap().used, 0.0, "0%는 값 없음과 다르다");
    }

    #[test]
    fn switching_accounts_drops_the_old_values_even_if_old_sessions_keep_sending_them() {
        let mut u = UsageData::default();
        u.merge(Some("a"), &[(LimitKind::FiveHour, 95.0, R5), (LimitKind::SevenDay, 90.0, R7)], T0);
        u.merge(Some("b"), &[(LimitKind::FiveHour, 95.0, R5), (LimitKind::SevenDay, 90.0, R7)], T0);
        assert_eq!((u.five_hour, u.seven_day), (None, None), "새 계정으로 바뀐 직후 옛 세션이 보낸 값");
        u.merge(Some("b"), &[(LimitKind::FiveHour, 3.0, R5 - 1800)], T0);
        u.merge(Some("b"), &[(LimitKind::FiveHour, 95.0, R5 + 2)], T0);
        assert_eq!(u.five_hour.unwrap().used, 3.0);
        u.merge(Some("a"), &[(LimitKind::FiveHour, 96.0, R5)], T0);
        assert_eq!(u.five_hour.unwrap().used, 96.0, "되돌아오면 다시 받는다");
        u.merge(None, &[(LimitKind::FiveHour, 97.0, R5)], T0);
        assert_eq!((u.account.as_deref(), u.five_hour.unwrap().used), (Some("a"), 97.0), "계정을 모르면 같은 계정으로 본다");
    }

    #[test]
    fn status_line_input_without_limits_gives_nothing() {
        let v = |s: &str| parse_rate_limits(&serde_json::from_str(s).unwrap());
        assert!(v("{}").is_empty() && v(r#"{"rate_limits":null}"#).is_empty() && v(r#"{"rate_limits":{"five_hour":null}}"#).is_empty());
        assert_eq!(v(r#"{"rate_limits":{"seven_day":{"used_percentage":4.5,"resets_at":10}}}"#), [(LimitKind::SevenDay, 4.5, 10)]);
    }

    // --- 설정 ---

    #[test]
    fn settings_follow_the_rules_shared_with_the_screen() {
        let cases: Value = serde_json::from_str(include_str!("../../tests/fixtures/usageLimitRules.json")).unwrap();
        for c in cases.as_array().unwrap() {
            let s: GuardSettings = serde_json::from_value(c["settings"].clone()).unwrap();
            assert_eq!(serde_json::to_value(s.validate()).unwrap(), c["errors"], "{}", c["name"]);
        }
        let d = GuardSettings::default();
        assert_eq!((d.five_hour, d.seven_day, d.grace_min, d.auto_resume), (rule(None, None), rule(None, None), 5, false));
    }

    #[test]
    fn missing_old_or_odd_saved_settings_mean_everything_is_off() {
        assert_eq!(GuardSettings::from_saved(None), GuardSettings::default());
        for odd in [r#""x""#, "null", "[]", r#"{"fiveHour":{"pauseOn":"yes"}}"#, r#"{"fiveHour":{"pauseOn":true,"pauseAt":0}}"#, r#"{"fiveHour":{"pauseOn":true,"warnOn":true,"warnAt":95}}"#, r#"{"fiveHour":{"pauseOn":true},"graceMin":0}"#] {
            assert_eq!(GuardSettings::from_saved(serde_json::from_str(odd).ok().as_ref()), GuardSettings::default(), "{odd}");
        }
        assert!(GuardSettings::from_saved(serde_json::from_str(r#"{"fiveHour":{"pauseOn":true}}"#).ok().as_ref()).five_hour.pause_on);
    }

    // --- 경고 ---

    #[test]
    fn a_warning_is_shown_once_per_window_even_after_a_restart() {
        let mut w = World::new(rule(Some(80), None), rule(None, None));
        w.five(79.9).step();
        assert!(w.state.notices.is_empty());
        w.five(80.0).step();
        assert_eq!(w.state.notices.len(), 1);
        assert!(!w.state.is_paused(), "경고만 켜면 멈추지 않는다");
        w.state.dismiss_notice(LimitKind::FiveHour);
        w.five(85.0).step();
        w.restart();
        w.five(99.0).step();
        assert!(w.state.notices.is_empty());
        w.at(R5 * 1000 + MIN);
        w.usage.five_hour = reading(81.0, R5 + 5 * 3600, w.now);
        w.step();
        assert_eq!(w.state.notices.len(), 1, "새 창에서는 다시 알린다");
    }

    #[test]
    fn with_both_on_the_warning_comes_first_and_is_replaced_by_the_pause() {
        let mut w = World::new(rule(Some(80), Some(90)), rule(None, None));
        w.five(82.0).step();
        assert_eq!((w.state.notices.len(), w.state.is_paused()), (1, false));
        w.five(90.0).step();
        assert_eq!((w.state.notices.len(), w.state.is_paused()), (0, true));
        let mut jump = World::new(rule(Some(80), Some(90)), rule(None, None));
        jump.five(95.0).step();
        assert_eq!((jump.state.notices.len(), jump.state.is_paused()), (0, true), "한 번에 둘 다 넘으면 정지만 알린다");
    }

    #[test]
    fn missing_stale_or_past_values_never_warn_or_pause() {
        let both = rule(Some(80), Some(90));
        let mut w = World::new(both, both);
        w.step();
        w.usage.five_hour = reading(99.0, R5, T0 - STALE_MS - 1);
        w.step();
        w.usage.five_hour = reading(99.0, T0 / 1000, T0);
        w.step();
        assert_eq!((w.state.is_paused(), w.state.notices.len()), (false, 0));
        let mut off = World::new(rule(None, None), rule(None, None));
        off.five(100.0).seven(100.0).step();
        assert_eq!((off.state.is_paused(), off.state.notices.len()), (false, 0), "모두 끔");
    }

    // --- 일시정지 ---

    #[test]
    fn only_working_sessions_are_asked_and_those_still_working_are_stopped_after_the_grace_time() {
        let mut w = World::new(rule(None, Some(90)), rule(None, None));
        w.put("busy", SessionKind::Lead, true).put("resting", SessionKind::Member, false).put("quick", SessionKind::Member, true);
        assert_eq!(w.five(90.0).acts(), ["ask busy", "ask quick"]);
        assert!(w.acts().is_empty(), "결과를 기다리는 동안 다시 보내지 않는다");
        w.state.on_asked("busy", true, T0);
        w.state.on_asked("quick", true, T0);
        w.put("quick", SessionKind::Member, false).at(T0 + 4 * MIN);
        assert!(w.acts().is_empty());
        assert!(w.tracked("quick").settled && !w.tracked("quick").stopped, "정리 시간 전에 끝난 세션은 멈추지 않는다");
        assert_eq!(w.at(T0 + 5 * MIN).acts(), ["stop busy"]);
        w.state.on_stop("busy", StopOutcome::Stopped, w.now);
        assert!(w.acts().is_empty() && !w.state.is_draining());
        assert!(!w.state.sessions.iter().any(|s| s.session.id == "resting"));
        assert!(w.state.is_paused() && !w.state.needs_sessions(w.now), "정리가 끝나면 세션 목록을 더 보지 않는다");
    }

    #[test]
    fn a_session_that_starts_working_during_the_grace_time_gets_its_own_time() {
        let mut w = World::paused_with(rule(None, Some(90)), rule(None, None), &["a"]);
        w.put("a", SessionKind::Lead, false).put("late", SessionKind::Member, true);
        assert_eq!(w.at(T0 + 4 * MIN).acts(), ["ask late"]);
        w.state.on_asked("late", true, w.now);
        // 스스로 멈췄던 세션이 정리 시간 안에 다시 일하면 다시 요청한다
        assert_eq!(w.put("a", SessionKind::Lead, true).acts(), ["ask a"]);
        w.state.on_asked("a", true, w.now);
        assert!(w.at(T0 + 6 * MIN).acts().is_empty());
        assert_eq!(w.at(T0 + 9 * MIN).acts(), ["stop a", "stop late"]);
        // 정리 시간이 끝난 뒤 새로 일하는 세션(사용자가 터미널에서 시킨 일 등)은 건드리지 않는다
        w.put("after", SessionKind::Lead, true);
        assert!(w.acts().is_empty());
    }

    #[test]
    fn an_undeliverable_request_is_retried_but_the_session_is_not_interrupted_early() {
        let mut w = World::new(rule(None, Some(90)), rule(None, None));
        w.put("a", SessionKind::Lead, true).five(95.0);
        for i in 0..3 {
            assert_eq!(w.at(T0 + i * ASK_RETRY_MS).acts(), ["ask a"]);
            w.state.on_asked("a", false, w.now);
        }
        assert!(w.at(T0 + MIN).acts().is_empty());
        assert_eq!(w.at(T0 + 5 * MIN).acts(), ["stop a"]);
    }

    #[test]
    fn a_failed_stop_is_retried_then_reported_and_never_counted_as_stopped() {
        let mut w = World::paused_with(rule(None, Some(90)), rule(None, None), &["a"]);
        w.at(T0 + 5 * MIN);
        assert_eq!(w.acts(), ["stop a"]);
        w.state.on_stop("a", StopOutcome::Unknown, w.now);
        assert!(w.acts().is_empty(), "목록을 확인하지 못하면 잠시 뒤 다시 본다");
        for _ in 0..STOP_TRIES {
            w.now += STOP_RETRY_MS;
            assert_eq!(w.acts(), ["stop a"]);
            w.state.on_stop("a", StopOutcome::Failed, w.now);
        }
        w.now += STOP_RETRY_MS;
        assert!(w.acts().is_empty());
        assert!(w.tracked("a").stop_failed && !w.tracked("a").stopped);
    }

    #[test]
    fn nothing_is_stopped_when_the_session_list_is_unavailable() {
        let mut w = World::paused_with(rule(None, Some(90)), rule(None, None), &["a"]);
        w.sessions = None;
        assert!(w.at(T0 + 30 * MIN).acts().is_empty());
        w.sessions = Some(vec![]);
        w.step();
        assert!(w.tracked("a").settled && !w.tracked("a").stopped);
    }

    // --- 풀림 ---

    #[test]
    fn a_reset_lifts_the_pause_and_waits_for_the_user_unless_auto_resume_is_on() {
        for auto in [false, true] {
            let mut w = World::paused_with(rule(None, Some(90)), rule(None, None), &["a", "b"]);
            w.settings.auto_resume = auto;
            w.at(T0 + 5 * MIN).acts();
            w.state.on_stop("a", StopOutcome::Stopped, w.now);
            w.state.on_stop("b", StopOutcome::NotNeeded, w.now);
            assert!(w.at(R5 * 1000 - 1).acts().is_empty() && w.state.is_paused(), "값이 오래돼도 초기화 전에는 풀지 않는다");
            w.at(R5 * 1000);
            let first = w.acts();
            assert!(!w.state.is_paused());
            assert_eq!(first, if auto { vec!["resume a"] } else { vec![] });
            if !auto {
                w.state.resume_all(w.now);
                assert_eq!(w.acts(), ["resume a"]);
            }
            w.state.on_resume("a", ResumeOutcome::Resumed, w.now);
            assert!(w.acts().is_empty(), "간격을 둔다");
            w.now += RESUME_GAP_MS;
            assert_eq!(w.acts(), ["resume b"]);
            w.state.on_resume("b", ResumeOutcome::Resumed, w.now);
            w.now += RESUME_GAP_MS;
            w.step();
            assert_eq!((w.state.recovery.clone(), w.state.sessions.len()), (None, 0));
        }
    }

    #[test]
    fn both_limits_must_clear_before_anything_resumes() {
        let mut w = World::paused_with(rule(None, Some(90)), rule(None, Some(95)), &["a"]);
        w.settings.auto_resume = true;
        w.seven(96.0).step();
        assert_eq!(w.state.pause.as_ref().unwrap().limits.len(), 2);
        w.put("a", SessionKind::Lead, false).step();
        w.at(R5 * 1000 + MIN);
        assert!(w.acts().is_empty(), "주간 값이 오래됐어도 넘은 사실은 그대로다");
        assert_eq!(w.state.pause.as_ref().unwrap().limits.iter().map(|l| l.kind).collect::<Vec<_>>(), [LimitKind::SevenDay]);
        assert_eq!(w.at(R7 * 1000).acts(), ["resume a"]);

        // 앱이 꺼진 동안 주간 한도도 넘었다: 새로 정지할 근거는 못 되지만, 이어하지 않을 근거는 된다
        let mut w = World::paused_with(rule(None, Some(90)), rule(None, Some(95)), &["a"]);
        w.settings.auto_resume = true;
        w.usage.seven_day = reading(96.0, R7, T0);
        w.restart();
        assert_eq!(w.at(R5 * 1000 + MIN).acts(), ["stop a"]);
        assert!(w.state.is_paused());
    }

    #[test]
    fn releasing_now_holds_until_that_limit_resets_while_the_other_is_still_watched() {
        let mut w = World::paused_with(rule(None, Some(90)), rule(None, Some(95)), &["a"]);
        w.state.release_now(w.now);
        assert!(!w.state.is_paused() && w.state.recovery == Some(Recovery { running: false, next_at: w.now }));
        w.restart();
        w.now += MIN;
        w.five(100.0).step();
        assert!(!w.state.is_paused(), "해제한 한도로 다시 멈추지 않는다");
        w.seven(95.0).step();
        assert_eq!(w.state.pause.as_ref().unwrap().limits[0].kind, LimitKind::SevenDay);
        w.state.release_now(w.now);
        w.at(R5 * 1000 + MIN);
        w.usage.five_hour = reading(91.0, R5 + 5 * 3600, w.now);
        w.step();
        assert!(w.state.is_paused(), "초기화된 뒤에는 다시 본다");
    }

    #[test]
    fn resuming_before_the_reset_also_releases() {
        let mut w = World::paused_with(rule(None, Some(90)), rule(None, None), &["a"]);
        w.state.resume_all(w.now);
        assert!(!w.state.is_paused());
        assert_eq!(w.acts(), ["resume a"]);
        w.five(97.0).step();
        assert!(!w.state.is_paused());
    }

    #[test]
    fn changing_the_settings_can_lift_the_pause_but_does_not_auto_resume() {
        for change in [rule(None, None), rule(None, Some(97))] {
            let mut w = World::paused_with(rule(None, Some(90)), rule(None, None), &["a"]);
            w.settings.auto_resume = true;
            w.settings.five_hour = change;
            assert!(w.acts().is_empty() && !w.state.is_paused());
            assert!(w.state.recovery.is_some_and(|r| !r.running));
        }
        let mut w = World::paused_with(rule(None, Some(90)), rule(None, None), &[]);
        w.usage.five_hour = None; // 값이 사라져도 알고 있던 초기화 시각까지는 유지한다
        w.step();
        assert!(w.state.is_paused());
        w.usage.five_hour = reading(2.0, R5 + 2 * 3600, w.now); // 창이 바뀌었다(계정 전환 등)
        w.step();
        assert!(!w.state.is_paused() && w.state.recovery.is_none(), "이어할 세션이 없으면 아무것도 남기지 않는다");
    }

    #[test]
    fn sessions_that_were_never_reached_have_nothing_to_resume() {
        let mut w = World::new(rule(None, Some(90)), rule(None, None));
        w.put("a", SessionKind::Lead, true).five(90.0).step();
        w.state.release_now(w.now); // 요청을 보내는 중에 풀렸다
        w.state.on_asked("a", false, w.now);
        w.step();
        assert!(w.state.recovery.is_none() && w.state.sessions.is_empty());
        // 전달된 뒤에 풀렸으면 이어하라고 알려야 한다
        let mut w = World::new(rule(None, Some(90)), rule(None, None));
        w.put("a", SessionKind::Lead, true).five(90.0).step();
        w.state.resume_all(w.now);
        assert!(w.acts().is_empty());
        w.state.on_asked("a", true, w.now);
        assert_eq!(w.acts(), ["resume a"]);
    }

    // --- 앱 재시작 ---

    #[test]
    fn an_app_restart_in_the_middle_of_the_grace_time_continues_where_it_was() {
        let mut w = World::new(rule(None, Some(90)), rule(None, None));
        w.put("asked", SessionKind::Lead, true).put("unasked", SessionKind::Member, true).five(90.0).step();
        w.state.on_asked("asked", true, T0);
        w.restart();
        assert!(w.state.is_paused(), "다시 켜도 막혀 있다");
        w.at(T0 + 20 * MIN);
        assert_eq!(w.acts(), ["stop asked", "ask unasked"], "요청을 받은 세션은 기한이 지났고, 못 받은 세션은 새로 시간을 받는다");
        w.state.on_stop("asked", StopOutcome::Stopped, w.now);
        w.state.on_asked("unasked", true, w.now);
        w.restart();
        assert!(w.at(T0 + 24 * MIN).acts().is_empty());
        assert_eq!(w.at(T0 + 25 * MIN).acts(), ["stop unasked"]);
        // 꺼져 있는 동안 초기화 시각이 지났다
        w.restart();
        assert!(w.at(R5 * 1000 + MIN).acts().is_empty() && !w.state.is_paused());
        assert!(w.tracked("asked").stopped && w.state.recovery.is_some());
    }

    // --- 이어하기 ---

    #[test]
    fn leads_come_first_and_sessions_the_user_handled_are_left_out() {
        let mut w = World::new(rule(None, Some(90)), rule(None, None));
        w.put("m", SessionKind::Member, true).put("l", SessionKind::Lead, true).put("gone", SessionKind::Lead, true).five(90.0).step();
        for id in ["m", "l", "gone"] {
            w.state.on_asked(id, true, T0);
        }
        assert!(w.state.forget("gone-i") && !w.state.forget("nobody"), "internalId로도 뺄 수 있다");
        w.state.resume_all(w.now);
        assert_eq!(w.acts(), ["resume l"]);
        w.state.on_resume("l", ResumeOutcome::Skip("직접 종료함".to_string()), w.now);
        for _ in 0..RESUME_TRIES {
            w.now += RESUME_GAP_MS;
            assert_eq!(w.acts(), ["resume m"]);
            w.state.on_resume("m", ResumeOutcome::Failed("안 됨".to_string()), w.now);
        }
        w.now += RESUME_GAP_MS;
        assert!(w.acts().is_empty());
        assert_eq!(w.state.recovery.as_ref().map(|r| r.running), Some(false), "못 이어한 세션을 화면에 남긴다");
        w.state.resume_all(w.now);
        assert_eq!(w.acts(), ["resume m"], "실패한 것만 다시 시도한다");
        w.state.dismiss_recovery();
        assert!(w.state.sessions.is_empty());
    }

    /// 팀장 l과 팀원들이 정리 요청을 받고 스스로 멈춘 상태.
    fn wrapped_up(lead: bool, members: &[&str]) -> World {
        let mut w = World::new(rule(None, Some(90)), rule(None, None));
        let ids: Vec<(&str, SessionKind)> = lead.then_some(("l", SessionKind::Lead)).into_iter().chain(members.iter().map(|m| (*m, SessionKind::Member))).collect();
        for (id, kind) in &ids {
            w.put(id, *kind, true);
        }
        w.five(90.0).step();
        for (id, kind) in &ids {
            w.state.on_asked(id, true, T0);
            w.put(id, *kind, false);
        }
        w.step();
        w
    }

    #[test]
    fn a_resumed_member_reports_its_finish_while_others_are_still_waiting_or_failed() {
        let mut w = wrapped_up(false, &["m1", "m2"]);
        assert_eq!(w.state.finish_notice("m1"), FinishNotice::Skip, "정리만 하고 멈췄다");
        w.state.resume_all(w.now);
        assert_eq!(w.acts(), ["resume m1"]);
        assert_eq!(w.state.finish_notice("m1"), FinishNotice::Later, "이어하기 결과가 기록되기 전에 끝나도 버리지 않는다");
        w.state.on_resume("m1", ResumeOutcome::Resumed, w.now);
        assert_eq!((w.state.finish_notice("m1"), w.state.finish_notice("m2")), (FinishNotice::Send, FinishNotice::Skip));
        w.now += RESUME_GAP_MS;
        w.step();
        w.state.on_resume("m2", ResumeOutcome::Skip("직접 종료함".to_string()), w.now);
        w.step();
        assert!(w.state.recovery.is_some(), "안내가 남아 있어도");
        assert_eq!(w.state.finish_notice("m1"), FinishNotice::Send);
    }

    #[test]
    fn a_member_that_never_got_the_request_reports_its_finish_normally() {
        let mut w = World::new(rule(None, Some(90)), rule(None, None));
        w.put("m", SessionKind::Member, true).five(90.0).step();
        assert_eq!(w.state.finish_notice("m"), FinishNotice::Later);
        w.state.on_asked("m", false, w.now);
        assert_eq!(w.state.finish_notice("m"), FinishNotice::Send, "정리 요청을 못 받았으니 제 일을 마친 것이다");
        // 멈추려는 순간 스스로 끝났다
        assert_eq!(w.at(T0 + 5 * MIN).acts(), ["stop m"]);
        assert_eq!(w.state.finish_notice("m"), FinishNotice::Later);
        w.state.on_stop("m", StopOutcome::NotNeeded, w.now);
        assert_eq!(w.state.finish_notice("m"), FinishNotice::Send);
    }

    #[test]
    fn a_lead_hears_nothing_until_the_user_chooses() {
        for reset in [false, true] {
            let mut w = wrapped_up(false, &["m1", "m2"]);
            if reset {
                w.at(R5 * 1000);
            } else {
                w.state.release_now(w.now);
            }
            for _ in 0..2 {
                assert!(w.acts().is_empty() && !w.state.is_paused() && !w.state.needs_sessions(w.now));
                w.restart();
                w.now += MIN;
            }
            assert_eq!(w.state.finish_notice("m1"), FinishNotice::Skip);
            // 이어하기를 골랐으면 끝내 못 이어한 팀원만, 결과가 정해진 뒤에 알린다
            w.state.resume_all(w.now);
            assert_eq!(w.acts(), ["resume m1"]);
            w.state.on_resume("m1", ResumeOutcome::Failed("안 됨".to_string()), w.now);
            w.now += RESUME_GAP_MS;
            assert_eq!(w.acts(), ["resume m1"], "아직 다시 시도하는 중에는 알리지 않는다");
            w.state.on_resume("m1", ResumeOutcome::Failed("안 됨".to_string()), w.now);
            assert_eq!(w.acts(), ["tell m1"]);
            w.now += RESUME_GAP_MS;
            assert_eq!(w.acts(), ["resume m2"]);
        }
    }

    #[test]
    fn only_problems_that_can_change_are_tried_again() {
        let mut w = wrapped_up(false, &["wait", "gone"]);
        w.state.resume_all(w.now);
        w.step();
        w.state.on_resume("wait", ResumeOutcome::Wait("답을 기다림".to_string()), w.now);
        assert_eq!(w.acts(), ["tell wait"]);
        w.now += RESUME_GAP_MS;
        w.step();
        w.state.on_resume("gone", ResumeOutcome::Skip("직접 종료함".to_string()), w.now);
        w.now += RESUME_GAP_MS;
        assert_eq!(w.acts(), ["tell gone"]);
        w.restart();
        // 팀장에게 알린 뒤 '다시 시도'로 이어하면, 이미 알렸다는 사실을 함께 넘겨 팀장에게 바로잡게 한다
        w.state.resume_all(w.now);
        assert!(matches!(&w.step()[..], [Action::Resume { session, told: true, .. }] if session.id == "wait"));
        w.state.on_resume("wait", ResumeOutcome::Resumed, w.now);
        w.now += RESUME_GAP_MS;
        assert!(w.acts().is_empty(), "다시 알리지 않는다");
        assert_eq!(w.state.finish_notice("wait"), FinishNotice::Send);
        // 달라지지 않는 것만 남았으면 눌러도 이어하는 중으로 바뀌지 않는다
        w.state.resume_all(w.now);
        assert_eq!(w.state.recovery.as_ref().map(|r| r.running), Some(false));
        assert!(w.acts().is_empty());
    }

    #[test]
    fn a_waiting_session_can_still_be_resumed_after_another_pause() {
        let mut w = wrapped_up(false, &["m"]);
        w.settings.seven_day = rule(None, Some(95));
        w.state.resume_all(w.now);
        w.step();
        w.state.on_resume("m", ResumeOutcome::Wait("답을 기다림".to_string()), w.now);
        w.seven(96.0).step();
        w.state.resume_all(w.now);
        assert_eq!(w.acts(), ["resume m"]);
    }

    #[test]
    fn a_state_file_saved_before_the_waiting_kind_existed_is_still_read() {
        let session = r#"{"id":"m","sessionId":"m-s","kind":"member","cwd":"C:/w","label":"m"}"#;
        let file = |resume: &str| format!(r#"{{"recovery":{{"running":false,"nextAt":0}},"sessions":[{{"session":{session},"settled":true,"owed":true,"resume":{resume}}}]}}"#);
        let read = |resume: &str| serde_json::from_str::<GuardState>(&file(resume)).unwrap().sessions.remove(0);
        assert_eq!(read(r#"{"state":"skipped","reason":"이유"}"#).resume, ResumeResult::Skipped("이유".to_string()));
        assert_eq!(read(r#"{"state":"failed","reason":"이유"}"#).resume, ResumeResult::Failed("이유".to_string()));
        assert!(read(r#"{"state":"none"}"#).waits_for_resume());
    }

    #[test]
    fn a_lead_is_told_once_about_members_left_stopped() {
        // 안내를 닫았다. 아직 정리 중인 팀원은 멈춘 뒤에 알린다.
        let mut w = wrapped_up(false, &["m1", "m2"]);
        w.put("m2", SessionKind::Member, true);
        w.state.release_now(w.now);
        w.state.dismiss_recovery();
        assert!(w.state.needs_sessions(w.now));
        assert_eq!(w.acts(), ["tell m1"]);
        assert_eq!(w.state.finish_notice("m1"), FinishNotice::Send, "알린 뒤 팀장이 다시 시킨 일은 보통처럼 알린다");
        w.sessions = None;
        assert!(w.acts().is_empty(), "목록을 확인하지 못하면 기다린다");
        w.restart();
        w.sessions = Some(vec![]);
        assert_eq!(w.acts(), ["tell m2"]);
        assert!(w.acts().is_empty() && !w.state.needs_sessions(w.now));
    }

    #[test]
    fn a_stopped_lead_is_not_woken_by_news_about_its_members() {
        let mut w = wrapped_up(true, &["m"]);
        w.state.resume_all(w.now);
        for (id, tries) in [("l", RESUME_TRIES), ("m", RESUME_TRIES)] {
            for _ in 0..tries {
                assert_eq!(w.acts(), [format!("resume {id}")]);
                w.state.on_resume(id, ResumeOutcome::Failed("안 됨".to_string()), w.now);
                w.now += RESUME_GAP_MS;
            }
        }
        assert!(w.acts().is_empty() && !w.state.needs_sessions(w.now), "팀장도 이어하지 못했다");
        let mut messaged = World { state: w.state.clone(), sessions: w.sessions.clone(), usage: w.usage.clone(), settings: w.settings, now: w.now };
        assert!(messaged.state.forget("l-i"));
        assert_eq!(messaged.acts(), ["tell m"], "사용자가 팀장에게 말을 걸었다");
        w.state.dismiss_recovery();
        w.restart();
        assert_eq!(w.state.finish_notice("m"), FinishNotice::Skip);
        assert_eq!(w.acts(), ["tell m"], "안내를 닫았다");
        assert!(w.state.tells.is_empty() && w.acts().is_empty());
    }

    #[test]
    fn a_lead_hears_nothing_when_its_members_are_resumed_or_ended_by_the_user() {
        let mut w = wrapped_up(false, &["m1", "m2", "m3"]);
        w.state.resume_all(w.now);
        w.state.forget("m3");
        for (id, outcome) in [("m1", ResumeOutcome::Resumed), ("m2", ResumeOutcome::Skip("이유".to_string()))] {
            assert_eq!(w.acts(), [format!("resume {id}")]);
            w.state.on_resume(id, outcome, w.now);
            w.now += RESUME_GAP_MS;
        }
        let told = w.step();
        assert!(matches!(&told[..], [Action::TellLead { session, why: Some(why), .. }] if session.id == "m2" && why == "이유"), "{told:?}");
    }

    #[test]
    fn a_new_pause_during_recovery_keeps_the_sessions_still_waiting() {
        let mut w = World::paused_with(rule(None, Some(90)), rule(None, Some(95)), &["a", "b"]);
        w.sessions = Some(vec![]);
        w.step();
        w.state.resume_all(w.now);
        assert_eq!(w.acts(), ["resume a"]);
        w.state.on_resume("a", ResumeOutcome::Resumed, w.now);
        w.put("a", SessionKind::Lead, true);
        assert_eq!(w.seven(96.0).acts(), ["ask a"], "막 이어한 세션은 새로 정리시킨다");
        assert!(w.tracked("b").owed && w.tracked("b").settled);
        w.state.on_asked("a", true, w.now);
        w.put("a", SessionKind::Lead, false).step();
        w.state.resume_all(w.now);
        let mut order = Vec::new();
        for _ in 0..2 {
            order.extend(w.acts());
            let id = order.last().unwrap().trim_start_matches("resume ").to_string();
            w.state.on_resume(&id, ResumeOutcome::Resumed, w.now);
            w.now += RESUME_GAP_MS;
        }
        order.sort();
        assert_eq!(order, ["resume a", "resume b"]);
    }
}
