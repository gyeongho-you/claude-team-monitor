// --- 다크/라이트 테마 ---
// localStorage는 뷰어(이 창)별로 따로 노는 값이라 여러 사용자 간 공유될 일이 없고, 그냥 "이 PC의
// 이 앱 창은 어떤 테마로 보고 싶은지"라는 순수 UI 취향이라 딱 맞는 용도다.
const THEME_KEY = 'claude-team-monitor-theme';
function applyTheme(theme) {
  document.documentElement.dataset.theme = theme;
  const btn = document.getElementById('theme-toggle-btn');
  // '☀️'(U+2600 BLACK SUN WITH RAYS + VS16)는 실제 배포된 앱(Electron/Windows)에서 빈 네모로
  // 깨져 보임이 실측 확인됨(Playwright 크로미움에선 멀쩡히 렌더링돼서 그걸로는 못 잡았다 —
  // 실제 패키징된 앱 창을 직접 스크린샷해서 확인함) — 이미 멀쩡히 뜨는 '🌙'와 같은 세대(둘 다
  // supplementary plane emoji)인 '🌞'로 바꿔서 같은 폰트 경로를 타게 한다.
  if (btn) btn.textContent = theme === 'light' ? '🌞' : '🌙';
}
(function initTheme() {
  let saved = 'dark';
  try { saved = localStorage.getItem(THEME_KEY) || 'dark'; } catch { /* 접근 안 되면 기본값(dark) */ }
  applyTheme(saved);
})();
document.getElementById('theme-toggle-btn').addEventListener('click', () => {
  const next = document.documentElement.dataset.theme === 'light' ? 'dark' : 'light';
  applyTheme(next);
  try { localStorage.setItem(THEME_KEY, next); } catch { /* 저장 안 돼도 이번 세션 동안은 유지됨 */ }
});

// --- 정체 감시 설정(idle 임계값/쿨다운) ---
(function initAppSettings() {
  const idleInput = document.getElementById('stall-idle-threshold-input');
  const cooldownInput = document.getElementById('stall-cooldown-input');
  const statusEl = document.getElementById('app-settings-status');
  const modelSelects = { leadModel: document.getElementById('lead-model-select'), memberModel: document.getElementById('member-model-select') };
  const modelStatusEl = document.getElementById('model-settings-status');

  async function loadIntoInputs() {
    try {
      const settings = await window.api.getSettings();
      idleInput.value = settings.stallIdleThresholdMin;
      cooldownInput.value = settings.stallCooldownMin;
      for (const [key, el] of Object.entries(modelSelects)) el.value = settings[key] || 'default';
      statusEl.textContent = '';
    } catch (err) {
      statusEl.textContent = `설정을 불러오지 못했습니다: ${err.message || err}`;
    }
  }

  // 앱 설정 탭을 열 때마다 저장된 값을 다시 불러온다.
  document.querySelector('.tab-btn[data-tab="app-settings"]').addEventListener('click', loadIntoInputs);
  loadIntoInputs();

  async function saveField(key, input) {
    const value = Number(input.value);
    if (!Number.isFinite(value) || value < 1) { statusEl.textContent = '1분 이상의 숫자를 입력하세요.'; return; }
    try {
      // 백엔드가 소수점 반올림·범위 클램프를 할 수 있어서(clampMinutes), 저장 후 실제 반영된
      // 값을 다시 받아와 입력창에 채운다 — 안 그러면 예를 들어 9999를 입력했을 때 "저장됨"은
      // 뜨지만 입력창은 여전히 9999를 보여줘서, 실제 값(1440으로 클램프됨)과 화면이 다르게 보인다.
      const saved = await window.api.updateSettings({ [key]: value });
      idleInput.value = saved.stallIdleThresholdMin;
      cooldownInput.value = saved.stallCooldownMin;
      statusEl.textContent = '저장됨';
      setTimeout(() => { statusEl.textContent = ''; }, 1500);
    } catch (err) {
      statusEl.textContent = `저장 실패: ${err.message || err}`;
    }
  }
  for (const [key, el] of Object.entries(modelSelects)) {
    el.addEventListener('change', async () => {
      try {
        const saved = await window.api.updateSettings({ [key]: el.value });
        el.value = saved[key];
        modelStatusEl.textContent = '저장됨';
        setTimeout(() => { modelStatusEl.textContent = ''; }, 1500);
      } catch (err) {
        modelStatusEl.textContent = `저장 실패: ${err.message || err}`;
      }
    });
  }
  idleInput.addEventListener('change', () => saveField('stallIdleThresholdMin', idleInput));
  cooldownInput.addEventListener('change', () => saveField('stallCooldownMin', cooldownInput));
})();

// --- 탭 전환 ---
document.querySelectorAll('.tab-btn').forEach(btn => {
  btn.addEventListener('click', () => {
    document.querySelectorAll('.tab-btn').forEach(b => { b.classList.remove('active'); b.setAttribute('aria-selected', 'false'); });
    document.querySelectorAll('.tab-page').forEach(p => p.classList.remove('active'));
    btn.classList.add('active');
    btn.setAttribute('aria-selected', 'true');
    document.getElementById(`${btn.dataset.tab}-tab`).classList.add('active');
  });
});

const leadRowEl = document.getElementById('lead-row');
const newLeadBtn = document.getElementById('new-lead-btn');
const adoptLeadBtn = document.getElementById('adopt-lead-btn');
const leadChatPanelEl = document.getElementById('lead-chat-panel');
const leadMembersChipsEl = document.getElementById('lead-members-chips');
const chatTranscriptEl = document.getElementById('chat-transcript');
const chatInputEl = document.getElementById('chat-input');
const chatTargetEl = document.getElementById('chat-target');
const chatSendBtn = document.getElementById('chat-send-btn');
// sendMessageToLead가 진행 중 "전송 중..."으로 바꿨다가 끝나면 되돌릴 원래 라벨. 매 호출 시점의
// chatSendBtn.textContent를 그대로 캡처하면, 먹통 상태에서 "재시도"를 눌러 같은 lead에 대해 두
// 번째 sendMessageToLead가 겹쳐 도는 순간 이미 "전송 중..."으로 바뀐 텍스트를 "원래 라벨"로
// 잘못 캡처해서, 나중에 되돌릴 때 "전송 중..."인 채로 영영 굳어버린다 — 페이지 로드 시 한 번만
// 고정해둔 진짜 원본 라벨을 쓴다.
const chatSendBtnDefaultLabel = chatSendBtn.textContent;
const chatFindBarEl = document.getElementById('chat-find-bar');
const chatFindInputEl = document.getElementById('chat-find-input');
const chatFindStatusEl = document.getElementById('chat-find-status');
const chatFindPrevBtn = document.getElementById('chat-find-prev-btn');
const chatFindNextBtn = document.getElementById('chat-find-next-btn');
const chatFindCloseBtn = document.getElementById('chat-find-close-btn');
const restartLeadBtn = document.getElementById('restart-lead-btn');
const restartLeadPanelEl = document.getElementById('restart-lead-panel');
const restartInstructionEl = document.getElementById('restart-instruction');
const restartConfirmBtn = document.getElementById('restart-confirm-btn');
const restartCancelBtn = document.getElementById('restart-cancel-btn');
const restartStatusEl = document.getElementById('restart-status');
const restartPendingWarningEl = document.getElementById('restart-pending-warning');
const endWorkBtn = document.getElementById('end-work-btn');
const autoStallNudgeToggle = document.getElementById('auto-stall-nudge-toggle');
const endWorkPanelEl = document.getElementById('end-work-panel');
const endWorkConfirmBtn = document.getElementById('end-work-confirm-btn');
const endWorkCancelBtn = document.getElementById('end-work-cancel-btn');
const endWorkStatusEl = document.getElementById('end-work-status');
const endWorkPendingWarningEl = document.getElementById('end-work-pending-warning');
const modalBackdropEl = document.getElementById('modal-backdrop');
const fileListPanelEl = document.getElementById('file-list-panel');
const fileListCloseBtn = document.getElementById('file-list-close-btn');
const fileListContentEl = document.getElementById('file-list-content');
const cleanupStopPanelEl = document.getElementById('cleanup-stop-panel');
const cleanupStopInfoEl = document.getElementById('cleanup-stop-info');
const cleanupStopConfirmBtn = document.getElementById('cleanup-stop-confirm-btn');
const cleanupStopCancelBtn = document.getElementById('cleanup-stop-cancel-btn');
const historyDeletePanelEl = document.getElementById('history-delete-panel');
const historyDeleteInfoEl = document.getElementById('history-delete-info');
const historyDeleteConfirmBtn = document.getElementById('history-delete-confirm-btn');
const historyDeleteCancelBtn = document.getElementById('history-delete-cancel-btn');
const helpBtn = document.getElementById('help-btn');
const helpPanelEl = document.getElementById('help-panel');
const helpCloseBtn = document.getElementById('help-close-btn');
const activityPanelEl = document.getElementById('activity-panel');
const modelChangePanelEl = document.getElementById('model-change-panel');
const modelChangeTargetEl = document.getElementById('model-change-target');
const modelChangeSelectEl = document.getElementById('model-change-select');
const modelChangeYesBtn = document.getElementById('model-change-yes-btn');
const modelChangeNoBtn = document.getElementById('model-change-no-btn');
const modelChangeStatusEl = document.getElementById('model-change-status');
const emergencyStopPanelEl = document.getElementById('emergency-stop-panel');
const emergencyStopYesBtn = document.getElementById('emergency-stop-yes-btn');
const emergencyStopNoBtn = document.getElementById('emergency-stop-no-btn');
const emergencyStopStatusEl = document.getElementById('emergency-stop-status');
const ALL_MODAL_PANELS = () => [restartLeadPanelEl, endWorkPanelEl, fileListPanelEl, cleanupStopPanelEl, historyDeletePanelEl, helpPanelEl, emergencyStopPanelEl, activityPanelEl, modelChangePanelEl];
// 긴급 중지 모달이 지금 누구 앞으로 뜬 건지 — 배너 버튼을 누른 시점의 리드 id를 기억해뒀다가
// "예"를 눌렀을 때(그 사이 selectedLeadId가 바뀌었을 수 있으므로) 그 리드를 정확히 멈춘다.
let emergencyStopLeadId = null;
let modelChangeId = null;

// "새 작업 시작"/"작업 종료"/"변경 파일" 같은 확인창·상세창은 대화창 아래쪽에 인라인으로 뜨면
// 스크롤 밖이라 눈에 안 띄어서(사용자 피드백), 화면 가운데 팝업(모달)으로 띄운다 — 배경을
// 어둡게 깔고 그 위에 패널을 얹는다.
let modalReturnFocusEl = null; // 모달을 열기 직전에 포커스가 있던 요소 — 닫으면 거기로 돌려 키보드 사용자가 자리를 잃지 않게 한다
function showModal(panelEl) {
  if (modalBackdropEl.hidden && document.activeElement instanceof HTMLElement) modalReturnFocusEl = document.activeElement;
  panelEl.hidden = false;
  modalBackdropEl.hidden = false;
  // 모달 안 스크롤을 끝까지 내리면 스크롤 체이닝으로 배경(메인 화면)까지 같이 스크롤되던 문제 —
  // 모달이 하나라도 떠있는 동안엔 배경 스크롤 자체를 잠근다(overscroll-behavior는 CSS 쪽 이중 방어).
  document.body.classList.add('modal-open');
}

function hideModal(panelEl) {
  panelEl.hidden = true;
  if (ALL_MODAL_PANELS().every(p => p.hidden)) {
    modalBackdropEl.hidden = true;
    document.body.classList.remove('modal-open');
    if (modalReturnFocusEl && document.contains(modalReturnFocusEl)) { try { modalReturnFocusEl.focus(); } catch { /* 포커스를 못 주면 그냥 둔다 */ } }
    modalReturnFocusEl = null;
  }
}

// Esc로 가장 위에 뜬 모달을 닫고, Tab이 모달 밖으로 빠져나가지 않게 한다.
document.addEventListener('keydown', e => {
  if (e.defaultPrevented || modalBackdropEl.hidden) return;
  const open = ALL_MODAL_PANELS().filter(p => !p.hidden);
  if (!open.length) return;
  const top = open[open.length - 1];
  if (e.key === 'Escape') { e.preventDefault(); hideModal(top); return; }
  if (e.key !== 'Tab') return;
  const focusables = [...top.querySelectorAll('button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])')].filter(el => !el.disabled && el.offsetParent !== null);
  if (!focusables.length) return;
  const first = focusables[0], last = focusables[focusables.length - 1];
  if (!top.contains(document.activeElement)) { e.preventDefault(); first.focus(); }
  else if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
  else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
});

modalBackdropEl.addEventListener('click', () => {
  ALL_MODAL_PANELS().forEach(hideModal);
});

// "지금 커밋+푸시하면 뭐가 들어가는지"를 보여주는 용도 — 그래서 git의 현재 미커밋 상태를 그대로
// 보여준다(git add -A로 커밋할 때 포함될 것과 정확히 같음). "이 세션이 건드린 것만" 걸러보려고
// mtime 필터를 넣었던 적이 있는데, 그건 원하는 질문과 달라서 다시 뺐다.
let fileListCwd = null; // 지금 열려있는 팝업이 어느 디렉토리 기준인지(파일 클릭 시 diff 조회, 뒤로가기용)

function gitStatusLabel(code) {
  const map = { M: '수정', A: '추가', D: '삭제', R: '이름변경', C: '복사', U: '충돌', '??': '새 파일' };
  return map[code] || code;
}

async function showFileList(cwd) {
  fileListCwd = cwd;
  showModal(fileListPanelEl);
  fileListContentEl.innerHTML = '<p style="color:#777">불러오는 중...</p>';
  try {
    const files = await window.api.getChangedFiles(cwd);
    fileListContentEl.innerHTML = files.length
      ? files.map(f => `
          <div class="file-list-item" data-diff-file="${escapeHtml(f.file)}">
            <span class="file-list-tool">${escapeHtml(gitStatusLabel(f.status))}</span>
            <span class="file-list-path">${escapeHtml(f.file)}</span>
          </div>
        `).join('')
      : '<p style="color:#777">지금 커밋 대상인 변경사항이 없습니다.</p>';
  } catch (err) {
    fileListContentEl.innerHTML = `<p style="color:#f14c4c">불러오지 못했습니다: ${escapeHtml(errMsg(err))}</p>`;
  }
}

// diff 텍스트를 한 줄씩 훑어서 +/-/@@ 기준으로 git처럼 색을 입힌다.
function renderDiffLines(diffText) {
  return diffText.split('\n').map(line => {
    let cls = 'diff-ctx';
    if (line.startsWith('+++') || line.startsWith('---')) cls = 'diff-meta';
    else if (line.startsWith('@@')) cls = 'diff-hunk';
    else if (line.startsWith('+')) cls = 'diff-add';
    else if (line.startsWith('-')) cls = 'diff-del';
    return `<div class="diff-line ${cls}">${escapeHtml(line) || '&nbsp;'}</div>`;
  }).join('');
}

async function showFileDiff(file) {
  const cwd = fileListCwd;
  fileListContentEl.innerHTML = `
    <button class="diff-back-btn">← 목록으로</button>
    <div class="diff-path">${escapeHtml(file)}</div>
    <p style="color:#777">불러오는 중...</p>
  `;
  try {
    const { diff, isNew, binary } = await window.api.getFileDiff(cwd, file);
    let body;
    if (binary) {
      body = '<p style="color:#777">바이너리 파일이라 내용을 보여줄 수 없습니다.</p>';
    } else if (!diff) {
      body = '<p style="color:#777">내용이 없거나 삭제된 파일입니다.</p>';
    } else if (isNew) {
      // 아직 git이 추적 안 하는 새 파일 — 비교 대상이 없으니 전체를 추가된 내용으로 보여준다.
      body = `<div class="diff-box">${diff.split('\n').map(l => `<div class="diff-line diff-add">+${escapeHtml(l) || '&nbsp;'}</div>`).join('')}</div>`;
    } else {
      body = `<div class="diff-box">${renderDiffLines(diff)}</div>`;
    }
    fileListContentEl.innerHTML = `
      <button class="diff-back-btn">← 목록으로</button>
      <div class="diff-path">${escapeHtml(file)}</div>
      ${body}
    `;
  } catch (err) {
    fileListContentEl.innerHTML = `
      <button class="diff-back-btn">← 목록으로</button>
      <p style="color:#f14c4c">불러오지 못했습니다: ${escapeHtml(errMsg(err))}</p>
    `;
  }
}

// 목록/diff 둘 다 fileListContentEl을 통째로 다시 그리는 구조라, 개별 리스너 대신 위임 하나로 처리한다.
fileListContentEl.addEventListener('click', e => {
  const backBtn = e.target.closest('.diff-back-btn');
  if (backBtn) { showFileList(fileListCwd); return; }
  const item = e.target.closest('[data-diff-file]');
  if (item) showFileDiff(item.dataset.diffFile);
});

fileListCloseBtn.addEventListener('click', () => hideModal(fileListPanelEl));
helpBtn.addEventListener('click', () => showModal(helpPanelEl));
helpCloseBtn.addEventListener('click', () => hideModal(helpPanelEl));
const launchFormPanelEl = document.getElementById('launch-form-panel');
const cancelFormBtn = document.getElementById('cancel-form-btn');
const adoptFormPanelEl = document.getElementById('adopt-form-panel');
const cancelAdoptBtn = document.getElementById('cancel-adopt-btn');

const memberRowEl = document.getElementById('member-row');
const requestsListEl = document.getElementById('requests-list');
const requestAlertsListEl = document.getElementById('request-alerts-list');
const stallAlertsListEl = document.getElementById('stall-alerts-list');
const unapprovedDirListEl = document.getElementById('unapproved-dir-list');
const lastUpdatedEl = document.getElementById('last-updated');

const historyListEl = document.getElementById('history-list');
const refreshHistoryBtn = document.getElementById('refresh-history-btn');
let lastRows = [];

const addMemberBtn = document.getElementById('add-member-btn');
const addMemberPanelEl = document.getElementById('add-member-panel');
const memberTemplateSelect = document.getElementById('member-template-select');
const memberNameEl = document.getElementById('member-name');
const memberDirSelect = document.getElementById('member-dir-select');
const pickMemberDirBtn = document.getElementById('pick-member-dir-btn');
const memberRoleSelect = document.getElementById('member-role-select');
const memberRoleCustom = document.getElementById('member-role-custom');
const memberInstructionEl = document.getElementById('member-instruction');
const addMemberSubmitBtn = document.getElementById('add-member-submit-btn');
const cancelAddMemberBtn = document.getElementById('cancel-add-member-btn');
const addMemberStatusEl = document.getElementById('add-member-status');

const targetDirSelect = document.getElementById('target-dir-select');
const pickDirBtn = document.getElementById('pick-dir-btn');
const leadNameEl = document.getElementById('lead-name');
const instructionEl = document.getElementById('instruction');
const launchSecretToggle = document.getElementById('launch-secret-toggle');
const launchBtn = document.getElementById('launch-btn');
const launchStatusEl = document.getElementById('launch-status');

const adoptableSelect = document.getElementById('adoptable-select');
const refreshAdoptableBtn = document.getElementById('refresh-adoptable-btn');
const adoptBtn = document.getElementById('adopt-btn');
const adoptStatusEl = document.getElementById('adopt-status');
let adoptableEntriesByValue = new Map(); // 드롭다운 value -> {kind:'background', id} | {kind:'interactive', sessionId, cwd}

// 목록(adoptable-select)은 지금 살아있는 세션만 보여준다 — 데몬 재시작 등으로 죽어서 agents 목록에서
// 빠진 세션은 아예 선택지에 안 뜨니 이 방법으로는 복구할 수 없다. 세션 ID(전체 UUID)를 이미 알고
// 있으면 직접 입력해서 이어할 수 있는 별도 입력칸을 둔다 — forkSessionAsLead(sessionId, cwd)는
// 원래 목록에서 고른 항목용이었지만 sessionId/cwd만 받으면 그만이라 그대로 재사용한다.
const manualSessionIdEl = document.getElementById('manual-session-id');
const manualSessionDirSelect = document.getElementById('manual-session-dir-select');
const pickManualSessionDirBtn = document.getElementById('pick-manual-session-dir-btn');
const manualSessionResumeBtn = document.getElementById('manual-session-resume-btn');
const manualSessionStatusEl = document.getElementById('manual-session-status');
let manualSessionCustomPickedDir = null;

const cleanupListEl = document.getElementById('cleanup-list');
const refreshCleanupBtn = document.getElementById('refresh-cleanup-btn');

const newFavDirInput = document.getElementById('new-fav-dir');
const browseFavBtn = document.getElementById('browse-fav-btn');
const favAddBtn = document.getElementById('fav-add-btn');
const favoritesListEl = document.getElementById('favorites-list');

const newTplScopeSelect = document.getElementById('new-tpl-scope-select');
const newTplDirSelect = document.getElementById('new-tpl-dir-select');
const pickTplDirBtn = document.getElementById('pick-tpl-dir-btn');
const newTplName = document.getElementById('new-tpl-name');
const newTplRoleSelect = document.getElementById('new-tpl-role-select');
const newTplModelSelect = document.getElementById('new-tpl-model-select');
const newTplRoleCustom = document.getElementById('new-tpl-role-custom');
const newTplInstruction = document.getElementById('new-tpl-instruction');
const tplAddBtn = document.getElementById('tpl-add-btn');
const memberTemplatesListEl = document.getElementById('member-templates-list');

let customPickedDir = null;       // 등록 안 된, 방금 고른 1회성 디렉토리(팀장 대상)
let memberCustomPickedDir = null; // 등록 안 된, 방금 고른 1회성 디렉토리(직접 추가 팀원 대상)
let selectedMemberModel = 'default'; // 템플릿을 고르면 그 템플릿의 model을 따라간다 — 별도 입력 UI는 없음
let tplCustomPickedDir = null;    // 등록 안 된, 방금 고른 1회성 디렉토리(팀원 등록 대상)
let selectedLeadId = null;  // 지금 대화창에 띄운 팀장
// selectedLeadId와 짝을 이루는 안정적인 식별자 — reconcileLeadIds가 폴링 중 짧은 id를 조용히
// 바꿔도(이 앱이 관여 안 한 재시작) 같은 팀장을 계속 따라가는 데 쓴다(renderBoard 참고). 7군데나
// 흩어진 "selectedLeadId = ..." 호출부를 전부 손대는 대신, renderBoard 한 곳에서만 매 폴링마다
// 선택된 팀장의 최신 internalId로 맞춰준다.
let selectedLeadInternalId = null;
let formMode = 'none';      // 'none' | 'launch' | 'adopt'
let showAddMember = false;
let lastLeadIds = new Set();
// 지금 메인 프로세스에서 stop/resume류 작업(채팅 전송/요청 승인·거부/재시작)이 진행 중인 leadId 모음 —
// 같은 팀장에 여러 조작이 겹치면 세션이 갈라질 수 있어서(main.ts의 leadId 큐 참고), 진행 중엔 관련
// 버튼을 비활성화해 사용자가 겹쳐서 누르는 걸 막는다.
const busyLeadIds = new Set();
// 승인/거부 처리 중인 요청 id와, 팀장별 처리 중인 건수 — busyLeadIds와 함께 쓴다(updateBusyUI 설명 참고).
const decidingRequestIds = new Set();
const decisionLeadCount = new Map();
let lastRequests = []; // 서버가 준 대기 요청 전체(팀장 구분 없이) — 선택한 팀장 것만 아래 목록에 그린다
// 서버 트랜스크립트에 아직 안 나타난(=응답이 안 끝난) 채팅 턴들 — leadId -> Array<{ id, message, kind }>.
// kind는 'queued'(팀장이 busy라 main.ts가 큐에 쌓아뒀다가 idle/blocked 되면 자동 전달 — id는
// main.ts PendingNotice.id라 취소 IPC에 쓰인다) 또는 'in-flight'(즉시 stop→resume으로 보내서 지금
// 응답을 기다리는 중 — 취소할 서버측 대상이 없다)다. 원래는 즉시 전송 건을 optimisticTurn이라는
// 별도 DOM 노드로 그냥 붙여서 처리했는데, 그 직후 refreshBoardNow()가 renderChat()으로 대화창을
// 서버 트랜스크립트로 통째로 덮어써버려서(아직 이 턴이 없으니) 화면이 순간적으로 예전 상태로
// 되돌아가는 버그가 있었다 — 그래서 대기열과 완전히 같은 메커니즘으로 합쳤다. 팀장 하나에게 여러
// 메시지가 겹쳐도 전부 화면에 남아있어야 해서 배열로 각각 독립적으로 추적하고, renderChat()이
// 폴링마다 이 안내들을 대화창 맨 아래에 다시 붙여줘서 무한정 기다리는 것처럼 보이지 않게 한다.
// 실제로 응답이 와서 트랜스크립트에 같은 프롬프트가 나타나면 그 항목만 renderChat()이 알아서 지운다.
const pendingChatTurns = new Map();

// 역할 선택(정해진 역할 드롭다운 + "직접 입력") 공용 헬퍼 — work 탭 팀원 직접 추가와 설정 탭
// 템플릿 등록 두 군데에서 똑같이 쓴다. 실제 값은 하나(select 값, 단 __custom__이면 custom input 값).
function wireRoleFields(selectEl, customEl) {
  selectEl.addEventListener('change', () => {
    customEl.hidden = selectEl.value !== '__custom__';
    if (selectEl.value === '__custom__') customEl.focus();
  });
}

function getRoleValue(selectEl, customEl) {
  return selectEl.value === '__custom__' ? customEl.value.trim() : selectEl.value;
}

// 템플릿을 불러오거나 폼을 초기화할 때, 저장된 role 문자열을 드롭다운/커스텀 입력 상태로 되돌린다.
function setRoleValue(selectEl, customEl, value) {
  const isPreset = [...selectEl.options].some(o => o.value === value && o.value !== '__custom__' && o.value !== '');
  if (!value) {
    selectEl.value = '';
    customEl.hidden = true;
    customEl.value = '';
  } else if (isPreset) {
    selectEl.value = value;
    customEl.hidden = true;
    customEl.value = '';
  } else {
    selectEl.value = '__custom__';
    customEl.hidden = false;
    customEl.value = value;
  }
}

wireRoleFields(memberRoleSelect, memberRoleCustom);
wireRoleFields(newTplRoleSelect, newTplRoleCustom);

// 인터랙티브 선택 프롬프트(AskUserQuestion)나 권한 확인창에 멈춰서 아무도 응답 못 하는 세션을
// 실제로 재현해서 claude agents --json을 확인해보니(claude stop으로 정리 완료), status는 그 사이
// 'waiting'으로 나오고(실측: 정상적으로 질문을 띄운 경우) state는 'blocked'로 잡혔다 — getStatus가
// state==='blocked'를 최우선 취급하도록 고쳤으니(status.js 참고) 보통은 여기 s==='blocked' 분기로
// 들어온다. 'waiting'은 getStatus가 예외적으로 state 없이 status만 이 값을 줄 때를 대비한
// 방어용 분기다 — 둘 다 같은 "사람이 봐야 한다" 경고로 취급한다.
// 데몬은 백그라운드 명령(개발 서버 등)이 남아 있으면 팀장이 쉬고 있어도 busy로 보고한다. 앱이 그런 경우를 따로 알려준다
// (row.backgroundOnly는 백엔드가 state.json의 tempo=idle 등으로 판정 — subagents.rs 참고). 이런 팀장에게 보내는 메시지는
// 대기열에 쌓지 않고 데몬 reply로 정지 없이 바로 전달한다(daemon_reply.rs) — 실패하면 기존 대기열로 되돌아간다.
const BACKGROUND_KIND_LABEL = { local_bash: '셸 명령(개발 서버 등)', monitor: '모니터', artifact_watch: '아티팩트 감시' };
function backgroundOnlyTitle(row) {
  const kinds = [...new Set(row.backgroundOnly.kinds.map(k => BACKGROUND_KIND_LABEL[k] || k))].join(', ');
  return '팀장은 쉬는 중이고, 백그라운드 작업 ' + row.backgroundOnly.count + '개가 아직 실행 중이라 데몬이 "작업 중"으로 보고합니다 (' + kinds + ')';
}

function statusClass(row) {
  if (row.offline) return 'status-offline';
  if (row.backgroundOnly) return 'status-idle';
  const s = getStatus(row);
  if (['idle', 'busy', 'blocked', 'done'].includes(s)) return `status-${s}`;
  // 'waiting'을 포함해 그 외 처음 보는 값도 완전히 안심되는 무색보다는 경고색으로 — 최소한
  // 눈에 띄어야 사용자가 확인해볼 이유가 생긴다.
  return 'status-blocked';
}

function statusLabelKo(row) {
  if (row.offline) return '오프라인';
  if (row.backgroundOnly) return '💤 대기 중 · 백그라운드 ' + row.backgroundOnly.count + '개';
  const s = getStatus(row);
  if (s === 'busy') return '● 작업 중';
  // waitingFor==='input needed'는 AskUserQuestion처럼 구조화된 선택지로 멈춘 경우에만 claude
  // agents --json이 주는 값이다(실측 확인, readPendingChoiceQuestions 주석 참고) — 채팅창에 질문
  // 내용과 "터미널에서 직접 열기" 안내가 뜰 거라는 걸 라벨에서부터 구분해서 알려준다(그냥 "확인
  // 필요"라고만 하면 자연어 질문과 구분이 안 됐다).
  if (row.waitingFor === 'input needed') return '⚠ 선택지 응답 대기';
  if (s === 'blocked' || s === 'waiting') return '⚠ 확인 필요';
  if (s === 'done') return '완료';
  if (s === 'idle') return '대기 중';
  return '⚠ 확인 필요(원인 불명)';
}

function escapeHtml(str) {
  return (str || '').replace(/[&<>"']/g, c => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  }[c]));
}

// cwd는 claude agents --json(외부 CLI 출력, 스키마 검증 없이 그대로 씀)에서 온다 — 타입상으로는
// 항상 string이라지만 실제로 비어있는 값이 들어오면 이 함수 하나가 던지는 예외가 여러 렌더
// 함수의 .map() 안에서 안 잡혀 그 탭 전체 렌더링이 멈춘다(예: 세션 정리 탭) — 방어적으로 처리한다.
function dirLabel(dir) {
  if (!dir) return '(경로 없음)';
  return dir.split(/[\\/]/).pop();
}

// window.api.* 호출이 실패했을 때(메인 프로세스 예외 등) 화면에 보여줄 메시지를 뽑아낸다.
// Electron의 ipcRenderer.invoke는 main 프로세스 핸들러가 던진 에러를
// "Error invoking remote method 'xxx': Error: <원본 메시지>"로 감싸서 reject한다 — 지금은 main.ts
// 쪽에서 IPC 핸들러가 직접 throw하는 경로가 없어 당장 눈에 보이진 않지만, 나중에 그런 경로가
// 생기면 이 접두사가 그대로 사용자에게 노출돼 영어/한국어가 섞인 어색한 이중 문구가 된다 —
// 미리 벗겨내서 어떤 IPC 에러든 원본 메시지만 보이게 한다.
function errMsg(err) {
  const raw = (err && err.message) ? err.message : String(err);
  const m = raw.match(/^Error invoking remote method '[^']*':\s*(?:Error:\s*)?(.*)$/s);
  return m ? m[1] : raw;
}

// 지금 선택된 팀장 카드 관련 버튼(전송/재시작)과, 요청 목록에서 같은 팀장에 걸린 승인/거부 버튼을
// busyLeadIds 상태에 맞춰 켜고 끈다 — 폴링으로 화면이 다시 그려져도 매번 다시 적용해야 한다.
// index.html에 이미 붙어있는 설명용 title(무슨 동작인지)을 busy로 잠겼을 때 잠깐 덮어썼다가,
// 안 잠겼을 때 원래대로 되돌리기 위해 최초 1회 기억해둔다.
const restartLeadBtnOriginalTitle = restartLeadBtn.title;
const endWorkBtnOriginalTitle = endWorkBtn.title;

function updateBusyUI() {
  const selectedBusy = !!selectedLeadId && busyLeadIds.has(selectedLeadId);
  // launchBtn/adoptBtn/addMemberSubmitBtn과 같은 "왜 비활성화됐는지" title 힌트 패턴을 여기도 적용한다.
  const busyTitle = '다른 작업이 진행 중입니다 — 끝난 뒤 다시 시도하세요';
  chatSendBtn.disabled = selectedBusy || !!previousView;
  restartLeadBtn.disabled = selectedBusy;
  restartLeadBtn.title = selectedBusy ? busyTitle : restartLeadBtnOriginalTitle;
  endWorkBtn.disabled = selectedBusy;
  endWorkBtn.title = selectedBusy ? busyTitle : endWorkBtnOriginalTitle;
  // 승인/거부 버튼: 켜기도 한다(예전엔 잠그기만 해서, 같은 팀장의 다른 카드가 잠긴 채 남았다).
  // - 방금 누른 요청 자신의 버튼은 처리가 끝날 때까지 잠근다(연타 방지).
  // - 같은 팀장의 "다른" 요청 카드는, 잠근 이유가 승인/거부 처리뿐이면 잠그지 않는다 — 결정은 요청마다 따로 기록되고
  //   팀장에게 알리는 재개는 백엔드가 팀장 하나씩 줄 세워 처리하므로, 연달아 눌러도 안전하다.
  //   채팅 전송 같은 다른 작업이 그 팀장을 쓰는 중이면 그대로 잠근다.
  document.querySelectorAll('[data-team-lead]').forEach(btn => {
    const reqId = btn.dataset.approve || btn.dataset.deny;
    const leadId = btn.dataset.teamLead;
    const deciding = !!reqId && decidingRequestIds.has(reqId);
    const lockedByOther = busyLeadIds.has(leadId) && !decisionLeadCount.has(leadId);
    btn.disabled = deciding || lockedByOther;
  });
}

// addMemberBtn에 이미 있던 "왜 비활성화됐는지" title 힌트 패턴을, 디렉토리/세션 미선택으로
// 비활성화되는 다른 버튼(launchBtn/adoptBtn/addMemberSubmitBtn)에도 똑같이 적용한다.
function syncLaunchBtnState() {
  launchBtn.disabled = !targetDirSelect.value;
  launchBtn.title = targetDirSelect.value ? '' : '먼저 디렉토리를 선택하세요';
}

function syncAdoptBtnState() {
  adoptBtn.disabled = !adoptableSelect.value;
  adoptBtn.title = adoptableSelect.value ? '' : '먼저 연결할 세션을 선택하세요';
}

function syncManualSessionResumeBtnState() {
  const hasSessionId = !!manualSessionIdEl.value.trim();
  const hasDir = !!manualSessionDirSelect.value;
  manualSessionResumeBtn.disabled = !hasSessionId || !hasDir;
  manualSessionResumeBtn.title = !hasSessionId ? '세션 ID를 입력하세요' : !hasDir ? '먼저 디렉토리를 선택하세요' : '';
}

function syncAddMemberSubmitBtnState() {
  const hasName = !!memberNameEl.value.trim();
  const hasDir = !!memberDirSelect.value;
  addMemberSubmitBtn.disabled = !hasName || !hasDir;
  addMemberSubmitBtn.title = !hasName ? '이름을 입력하세요' : !hasDir ? '먼저 디렉토리를 선택하세요' : '';
}

function buildDirOptionsHtml(favs, customDir, placeholder) {
  const options = [`<option value="">${placeholder}</option>`];
  favs.forEach(f => options.push(`<option value="${escapeHtml(f.path)}">${escapeHtml(f.name)} (${escapeHtml(f.path)})</option>`));
  if (customDir && !favs.some(f => f.path === customDir)) {
    options.push(`<option value="${escapeHtml(customDir)}">[선택함] ${escapeHtml(dirLabel(customDir))}</option>`);
  }
  return options.join('');
}

function setSelectValuePreserving(selectEl, options, preferredValue) {
  const prevValue = selectEl.value;
  selectEl.innerHTML = options;
  if (preferredValue && [...selectEl.options].some(o => o.value === preferredValue)) {
    selectEl.value = preferredValue;
  } else if ([...selectEl.options].some(o => o.value === prevValue)) {
    selectEl.value = prevValue;
  }
}

// 팀원 칸 바로 위의 "서브에이전트" 칸 — 선택된 팀장이 임의로 띄운 서브에이전트가 돌고 있을 때만 보인다(읽기 전용).
// 이름은 파일에서 추정한 거라 개수보다 적을 수 있다 — 모자란 만큼은 이름 없는 카드로 채워 개수를 맞춘다.
// 권한 확인 대기로 멈춰 있으면(waitingFor==='permission prompt') 그 팀장의 서브에이전트 전부를 빨간 카드로 표시한다.
const subagentSectionEl = document.getElementById('subagent-section');
const subagentRowEl = document.getElementById('subagent-row');
const subagentCountEl = document.getElementById('subagent-count');

function renderSubagentSection() {
  const cards = [];
  // 팀원 칸과 같은 이유로 지금 선택된 팀장 것만 보여준다(새 팀장을 만드는 중엔 선택된 팀장이 없으니 비운다).
  const isCreatingLead = getEffectiveLeadMode() !== 'none';
  lastRows.filter(r => !isCreatingLead && r.isLead && r.id === selectedLeadId && !r.offline && r.subagents && r.subagents.count > 0).forEach(lead => {
    const blocked = lead.waitingFor === 'permission prompt';
    const leadName = lead.label || lead.projectName;
    const names = lead.subagents.names || [];
    for (let i = 0; i < lead.subagents.count; i++) {
      const title = names[i] || '(이름 확인 중)';
      const agentRef = (lead.subagents.items || [])[i];
      cards.push(`
        <div class="session-card subagent-card ${blocked ? 'status-blocked' : 'status-busy'}">
          <div class="top-line">
            <span title="${escapeHtml(title)}">${escapeHtml(title)}</span>
            <span>${blocked ? '⚠ 권한 확인 대기' : '● 작업 중'}</span>
          </div>
          <div class="member-of">소속 팀장: ${escapeHtml(leadName)}</div>
          ${agentRef ? `<div class="actions"><button data-subagent-activity="${escapeHtml(agentRef.id)}" data-activity-lead="${escapeHtml(lead.id)}" data-activity-title="${escapeHtml(title)}" title="이 서브에이전트가 받은 지시와 한 일(도구 호출 포함)을 봅니다">대화 보기</button></div>` : ''}
        </div>`);
    }
  });
  subagentSectionEl.hidden = cards.length === 0;
  subagentCountEl.textContent = cards.length ? String(cards.length) : '';
  subagentRowEl.innerHTML = cards.join('');
}

// ---------------- 대화(활동) 보기 모달 ----------------
// 서브에이전트·팀원·백그라운드 작업을 읽기 전용으로 들여다보는 공용 창. 열려 있는 동안 4초마다 새로고침한다(백엔드가 파일 끝부분만 읽는다).
const activityTitleEl = document.getElementById('activity-title');
const activitySubEl = document.getElementById('activity-sub');
const activityBodyEl = document.getElementById('activity-body');
let activityLoader = null; // () => Promise<items[] | string> — 배열이면 대화, 문자열이면 출력 텍스트
let activityTimer = null;

function renderActivityBody(data) {
  const atBottom = activityBodyEl.scrollHeight - activityBodyEl.scrollTop - activityBodyEl.clientHeight < 40;
  const first = !activityBodyEl.dataset.loaded;
  if (typeof data === 'string') {
    activityBodyEl.innerHTML = data.trim()
      ? `<pre class="activity-output">${escapeHtml(data)}</pre>`
      : '<div class="empty-hint">출력이 아직 없습니다(비어 있거나 파일을 찾지 못했습니다).</div>';
  } else if (!data || !data.length) {
    activityBodyEl.innerHTML = '<div class="empty-hint">기록이 없습니다(아직 시작 전이거나 기록 파일을 찾지 못했습니다).</div>';
  } else {
    const label = { user: '▸ 지시/사용자', assistant: '응답', message: '📨 보고·전달·지시', tool: '🔧 도구' };
    const itemHtml = it => `
      <div class="activity-item activity-${escapeHtml(it.kind)}">
        <div class="activity-meta">${escapeHtml(label[it.kind] || it.kind)}<span>${escapeHtml(it.time || '')}</span></div>
        <div class="activity-text">${escapeHtml(it.text)}</div>
      </div>`;
    // 도구 호출만 줄줄이 이어지면 무슨 말이 오갔는지 안 보인다 — 연속된 도구 호출은 한 줄 요약으로 접고(눌러서 펼침) 대화(지시·응답·보고)를 앞에 둔다.
    const parts = [];
    for (let i = 0; i < data.length;) {
      if (data[i].kind !== 'tool') { parts.push(itemHtml(data[i])); i++; continue; }
      let j = i;
      while (j < data.length && data[j].kind === 'tool') j++;
      const group = data.slice(i, j);
      const counts = new Map();
      group.forEach(t => { const n = t.text.split(':')[0]; counts.set(n, (counts.get(n) || 0) + 1); });
      const summary = [...counts].map(([n, c]) => `${n} ${c}`).join(', ');
      parts.push(`<details class="activity-tools"><summary>🔧 도구 ${group.length}회 (${escapeHtml(summary)})</summary>${group.map(itemHtml).join('')}</details>`);
      i = j;
    }
    activityBodyEl.innerHTML = parts.join('') + (data.length >= 300 ? '<div class="empty-hint">(최근 300개 항목만 표시)</div>' : '');
  }
  activityBodyEl.dataset.loaded = '1';
  if (first || atBottom) activityBodyEl.scrollTop = activityBodyEl.scrollHeight;
}

async function refreshActivity() {
  if (!activityLoader) return;
  const loader = activityLoader;
  try {
    const data = await loader();
    if (loader === activityLoader) renderActivityBody(data);
  } catch (err) {
    activityBodyEl.innerHTML = `<div class="empty-hint">불러오지 못했습니다: ${escapeHtml(errMsg(err))}</div>`;
  }
}

function openActivityViewer(title, sub, loader) {
  activityTitleEl.textContent = title;
  activitySubEl.textContent = sub || '';
  activityBodyEl.innerHTML = '<div class="empty-hint">불러오는 중...</div>';
  delete activityBodyEl.dataset.loaded;
  activityLoader = loader;
  showModal(activityPanelEl);
  refreshActivity();
  clearInterval(activityTimer);
  activityTimer = setInterval(() => { if (activityPanelEl.hidden) closeActivityViewer(); else refreshActivity(); }, 4000);
}

function closeActivityViewer() {
  clearInterval(activityTimer);
  activityTimer = null;
  activityLoader = null;
  hideModal(activityPanelEl);
}

document.getElementById('activity-close-btn').addEventListener('click', closeActivityViewer);
document.getElementById('activity-refresh-btn').addEventListener('click', refreshActivity);
modalBackdropEl.addEventListener('click', () => { if (activityLoader) closeActivityViewer(); });

document.addEventListener('click', e => {
  const sub = e.target.closest('[data-subagent-activity]');
  if (sub) {
    const { subagentActivity: agentId, activityLead: leadId, activityTitle: title } = sub.dataset;
    openActivityViewer(`서브에이전트: ${title}`, '지시·응답·도구 호출', () => window.api.getSubagentActivity(leadId, agentId));
    return;
  }
  const mem = e.target.closest('[data-member-activity]');
  if (mem) {
    const { memberActivity: sessionId, activityCwd: cwd, activityTitle: title } = mem.dataset;
    openActivityViewer(`팀원: ${title}`, '지시·응답·도구 호출', () => window.api.getMemberActivity(cwd, sessionId));
    return;
  }
  const task = e.target.closest('[data-task-output]');
  if (task) {
    const { taskOutput: taskId, activityLead: leadId, activityTitle: title } = task.dataset;
    openActivityViewer(`백그라운드 작업 출력: ${title}`, '최근 출력(끝부분)', () => window.api.getTaskOutput(leadId, taskId));
  }
});

// ---------------- 백그라운드 작업 칸 ----------------
// 데몬은 팀장이 백그라운드로 돌리는 셸 명령(개발 서버 등)을 "백그라운드 N개"로만 알려준다. 어떤 명령인지는 팀장 기록에서 읽는다(백엔드 activity.rs).
// 완료 알림이 없는 것 중 데몬이 센 개수만큼 가장 최근 것을 "실행 중(추정)"으로 표시한다 — 정확한 목록이 아니라 추정이라는 점을 화면에 밝힌다.
const backgroundSectionEl = document.getElementById('background-section');
const backgroundCountEl = document.getElementById('background-count');
const backgroundHintEl = document.getElementById('background-hint');
const backgroundListEl = document.getElementById('background-list');
let backgroundRenderSeq = 0;

function formatAgo(ms) {
  if (typeof ms !== 'number') return '출력 없음';
  const sec = Math.max(0, Math.round((Date.now() - ms) / 1000));
  if (sec < 90) return `${sec}초 전`;
  if (sec < 5400) return `${Math.round(sec / 60)}분 전`;
  return `${Math.round(sec / 3600)}시간 전`;
}

// 프로세스를 확인한 결과(alive)가 있으면 그걸 믿고, 프로세스 목록을 못 얻은 경우에만 예전 추정(runningGuess)을 쓴다.
function isTaskRunning(t) {
  return t.alive === true || (t.alive === undefined && t.runningGuess === true);
}

function backgroundStatusBadge(t) {
  if (t.alive === true) return '<span class="bg-badge bg-running">● 실행 중</span>';
  if (t.runningGuess) return '<span class="bg-badge bg-running">● 실행 중(추정)</span>';
  const map = { unfinished: '○ 끝남(알림 없음)', completed: '✓ 완료', failed: '✗ 실패', stopped: '■ 중지됨', killed: '■ 종료됨' };
  return `<span class="bg-badge">${escapeHtml(map[t.status] || t.status)}</span>`;
}

// 작업 이름: 팀장이 붙인 설명이 있으면 그것, 없으면 명령에서 "폴더 · 실행 프로그램"을 뽑아 사람이 읽을 이름으로 만든다
function backgroundTaskTitle(t) {
  if (t.description) return t.description;
  const cmd = String(t.command || '');
  const cd = cmd.match(/^cd\s+("[^"]+"|'[^']+'|\S+)/);
  const dir = cd ? cd[1].replace(/^["']|["']$/g, '').split(/[\\/]/).filter(Boolean).pop() : '';
  const rest0 = cmd.replace(/^cd\s+("[^"]+"|'[^']+'|\S+)\s*(&&|;)\s*/, '');
  const parts = rest0.split(/\s*(?:&&|;|\|)\s*/).filter(p => p && !/^(env|echo|export|sleep)\b/.test(p) && !/^[A-Za-z_]+=\S*$/.test(p));
  let rest = parts.length ? parts[parts.length - 1] : rest0;
  rest = rest.replace(/^(?:[A-Za-z_]+=("[^"]*"|\S*)\s+)+/, '').replace(/\s*[12]?>.*$/, '').replace(/\S*[\\/](?=[^\\/\s]+(\s|$))/g, '');
  const prog = rest.trim().split(/\s+/).slice(0, 3).join(' ');
  return [dir, prog].filter(Boolean).join(' · ') || '(이름 없는 작업)';
}

async function renderBackgroundSection() {
  const seq = ++backgroundRenderSeq;
  const isCreatingLead = getEffectiveLeadMode() !== 'none';
  const lead = lastRows.find(r => !isCreatingLead && r.isLead && r.id === selectedLeadId && !r.offline && r.backgroundTasks > 0);
  if (!lead) { backgroundSectionEl.hidden = true; return; }
  let tasks = [];
  try { tasks = await window.api.getBackgroundTasks(lead.id); } catch (err) { console.error('백그라운드 작업 조회 실패:', err); }
  if (seq !== backgroundRenderSeq) return; // 더 최신 렌더가 시작됐으면 이 결과는 버린다
  // 지금 실제로 돌고 있는 것만 위에 보이고, 끝난 것(완료·실패·중지·프로세스 없음)은 접어 둔다 — 끝난 것까지 주렁주렁 달려 보이던 문제(사용자 지적)
  const running = tasks.filter(isTaskRunning);
  const ended = tasks.filter(t => !isTaskRunning(t)).slice(0, 8);
  const processChecked = tasks.some(t => t.alive !== undefined);
  // 데몬이 센 local_bash/tasks 개수는 숫자로 믿을 수 없다(실측 2026-10-26: pc 연동 툴 팀장은 기록·프로세스로는 미완료 백그라운드 작업이 0개인데 데몬은
  // tasks 3[artifact_watch·local_agent·local_bash]을 셌다 — 종류가 섞이고, 실행 중인 일반 명령도 local_bash일 가능성이 있다). 그래서 숫자로 쓰지 않고,
  // 기록과 프로세스로 확인된 실행 중 작업이 없으면 빈 칸을 보이지 않고 숨긴다(사용자 지적: 없는데 "2개"로 보임).
  if (running.length === 0) { backgroundSectionEl.hidden = true; return; }
  backgroundSectionEl.hidden = false;
  backgroundCountEl.textContent = String(running.length);
  backgroundHintEl.textContent = processChecked
    ? '프로세스를 확인해 지금 실제로 떠 있는 것만 위에 보입니다. 끝난 작업은 아래에 접어 두었습니다.'
    : '프로세스 목록을 얻지 못해 팀장 기록으로 추정했습니다 — "실행 중(추정)"은 완료 알림이 없는 가장 최근 작업입니다.';
  const taskHtml = t => `
      <div class="bg-task">
        <div class="bg-task-main">
          ${backgroundStatusBadge(t)}
          <strong class="bg-title" title="${escapeHtml(t.command)}">${escapeHtml(backgroundTaskTitle(t))}</strong>
        </div>
        <details class="bg-cmd-detail"><summary>실행한 명령 보기</summary><code class="bg-cmd-full">${escapeHtml(t.command || '(명령을 찾지 못함)')}</code></details>
        <div class="bg-task-meta">
          <span>시작 ${escapeHtml(t.started || '?')}</span>
          <span>출력 ${t.outputBytes ? Math.max(1, Math.round(t.outputBytes / 1024)) + 'KB' : '없음'} · 마지막 출력 ${escapeHtml(formatAgo(t.outputModifiedMs))}</span>
          <button data-task-output="${escapeHtml(t.taskId)}" data-activity-lead="${escapeHtml(lead.id)}" data-activity-title="${escapeHtml(backgroundTaskTitle(t).slice(0, 50))}">출력 보기</button>
        </div>
      </div>`;
  backgroundListEl.innerHTML =
    (running.length ? running.map(taskHtml).join('') : '<div class="empty-hint">지금 실행 중인 백그라운드 작업이 없습니다.</div>') +
    (ended.length ? `<details class="bg-ended"><summary>끝난 작업 ${ended.length}개 보기</summary>${ended.map(taskHtml).join('')}</details>` : '');
}

// ---------------- 작업 탭: 팀장 ----------------

// 팀장이 idle/완료 상태여도, 자기 팀원이 아직 작업 중이면 실제로는 "끝난 게" 아니라 그 결과를
// 기다리는 중이다 — 완료/대기 중이라고 뜨면 사용자가 "아 끝났나보다" 하고 놓치기 쉬우니 구분한다.
function hasBusyMember(leadId) {
  return lastRows.some(r => !r.isLead && r.leadId === leadId && getStatus(r) === 'busy');
}

function renderLeadCard(row) {
  const ownStatus = row.offline ? '' : getStatus(row);
  const waitingOnMember = !row.offline && (ownStatus === 'idle' || ownStatus === 'done') && hasBusyMember(row.id);
  const statusLabel = waitingOnMember ? '⏳ 팀원 작업 대기중' : statusLabelKo(row);
  const cardStatusClass = waitingOnMember ? 'status-busy' : statusClass(row);
  const selected = row.id === selectedLeadId ? 'selected' : '';
  return `
    <div class="session-card lead-card ${cardStatusClass} ${selected}" data-lead="${escapeHtml(row.id)}">
      <div class="top-line">
        <input class="lead-label-input" data-lead-label="${escapeHtml(row.id)}" value="${escapeHtml(row.label || '')}" placeholder="${escapeHtml(row.projectName)}" title="다른 팀장이 이 팀장을 부르는 이름입니다. 실행 중에 바꾸면 세션 이름에는 다음 재시작(새 작업 시작) 때 반영되고, 그때까지는 팀장이 list_leads로 찾습니다. 시크릿 팀장의 이름표는 세션 이름으로 쓰지 않습니다." />
        ${row.secret ? '<span class="secret-badge" title="daily-journal 등 user-level 기록이 안 남는 시크릿 모드입니다">🔒</span>' : ''}
        <span${row.backgroundOnly && !row.offline ? ` title="${escapeHtml(backgroundOnlyTitle(row))}"` : ''}>${escapeHtml(statusLabel)}</span>
      </div>
      ${row.name ? `<div class="lead-topic">${escapeHtml(row.name)}</div>` : ''}
      <div class="meta">${escapeHtml(row.cwd)}</div>
      ${modelRowHtml(row)}
      ${row.offline ? '<div class="offline-hint">메시지를 보내면 다시 이어집니다</div>' : ''}
      <div class="actions">
        ${row.offline ? '' : `<button data-attach="${escapeHtml(row.id)}">터미널 열기</button>`}
        <button data-files="${escapeHtml(row.cwd)}">커밋 대상</button>
      </div>
    </div>
  `;
}
// ---------------- 앱 설정 탭의 분류 보기 ----------------
// 설정 카드가 많아져 한 줄로 쭉 이어지면 알아보기 어렵다 — 위쪽 분류 버튼으로 한 번에 한 분류만 보여 주고, 마지막으로 본 분류를 기억한다.
const SETTINGS_SECTION_KEY = 'ctm.settingsSection';
function showSettingsSection(name) {
  const cards = [...document.querySelectorAll('#app-settings-tab .settings-card[data-section]')];
  if (!cards.some(c => c.dataset.section === name)) name = cards.length ? cards[0].dataset.section : '';
  cards.forEach(c => { c.hidden = c.dataset.section !== name; });
  document.querySelectorAll('#settings-nav [data-settings-section]').forEach(b => b.classList.toggle('active', b.dataset.settingsSection === name));
  try { localStorage.setItem(SETTINGS_SECTION_KEY, name); } catch { /* 저장 안 돼도 이번 화면에서는 적용 */ }
}
document.getElementById('settings-nav').addEventListener('click', e => {
  const b = e.target.closest('[data-settings-section]');
  if (b) showSettingsSection(b.dataset.settingsSection);
});
{
  let last = '';
  try { last = localStorage.getItem(SETTINGS_SECTION_KEY) || ''; } catch { /* 기본 분류로 */ }
  showSettingsSection(last);
}
// ---------------- 오른쪽 사용자 패널 ----------------
// 설정(앱 설정 탭의 "오른쪽 패널")에서 슬롯을 만들면 작업 탭 오른쪽에 정적 마크다운으로 띄운다 — 동작 설명은 src-tauri/src/side_panel.rs 맨 위 참고.
const spEl = document.getElementById('side-panel');
const spPanesEl = document.getElementById('sp-panes');
const spToolbarEl = document.getElementById('sp-toolbar');
const spPaneTemplate = document.getElementById('sp-pane-template');
const spSplitWrapEl = document.getElementById('sp-split-wrap');
const spSplitBtnsEl = document.getElementById('sp-split-btns');
const spDirBtnsEl = document.getElementById('sp-dir-btns');
const spCollapseBtn = document.getElementById('sp-collapse-btn');
const spExpandBtn = document.getElementById('sp-expand-btn');
const PANEL_COLLAPSED_KEY = 'ctm.panelCollapsed';
let panelConfig = { enabled: false, slots: [], scriptsAllowed: false };
const PANEL_MODE_LABELS = { auto: '자동 수집', lead: '팀장이 채움', ai: 'AI가 정리', manual: '직접 쓰기', script: '스크립트' };

// ---- 화면 분할: 패널을 위아래 여러 칸(앱 설정에서 정한 최대 개수까지)으로 나눠 슬롯을 동시에 띄운다. 칸마다 슬롯을 따로 고르고(같은 슬롯도 됨) 경계선을 끌어 높이를 조절한다. ----
// 칸 수·칸별 슬롯·높이 비율은 이 PC에만 저장한다(너비·접힘과 같은 방식). 칸은 처음 필요할 때 만들어 두고 계속 재사용한다(그래야 칸 수를 바꿔도 남아 있는 칸의 그래픽이 다시 뜨지 않는다).
const PANEL_LAYOUT_KEY = 'ctm.panelLayout';
const PANEL_MAXSPLIT_KEY = 'ctm.panelMaxSplit';
const PANEL_MAXSPLIT_DEFAULT = 3, PANEL_MAXSPLIT_LIMIT = 6; // 칸이 너무 많으면 한 칸이 쓸모없이 작아진다
const PANE_MIN_H = 110, PANE_MIN_W = 170, PANE_PREF_W = 260; // 위아래로 나눌 때 칸의 최소 높이 / 좌우로 나눌 때 칸의 최소 너비 / 좌우로 나눌 때 패널이 처음 잡는 칸 너비
function clampInt(v, lo, hi, fallback) { if (v === null || v === undefined || String(v).trim() === '') return fallback; const n = Math.round(Number(v)); return Number.isFinite(n) ? Math.min(hi, Math.max(lo, n)) : fallback; } // 비어 있거나 없는 값(Number(null)은 0)을 1로 잘못 읽지 않게 기본값을 쓴다
function panelMaxSplit() { try { return clampInt(localStorage.getItem(PANEL_MAXSPLIT_KEY), 1, PANEL_MAXSPLIT_LIMIT, PANEL_MAXSPLIT_DEFAULT); } catch { return PANEL_MAXSPLIT_DEFAULT; } }
function setPanelMaxSplit(n) {
  const v = clampInt(n, 1, PANEL_MAXSPLIT_LIMIT, PANEL_MAXSPLIT_DEFAULT);
  try { localStorage.setItem(PANEL_MAXSPLIT_KEY, String(v)); } catch { /* 저장 안 돼도 이번 화면에서는 적용 */ }
  return v;
}
function loadPanelLayout() {
  const L = { count: 1, dir: 'v', slots: [], weights: [], weightsH: [], pins: [] }; // dir: 'v' 위아래로 쌓기 / 'h' 좌우로 나란히(방향마다 칸 크기 비율을 따로 기억)
  let raw = null;
  try { raw = JSON.parse(localStorage.getItem(PANEL_LAYOUT_KEY)); } catch { /* 저장된 것이 없거나 깨졌으면 칸 하나로 */ }
  if (raw && typeof raw === 'object') {
    L.count = clampInt(raw.count, 1, PANEL_MAXSPLIT_LIMIT, 1);
    if (Array.isArray(raw.slots)) L.slots = raw.slots.slice(0, PANEL_MAXSPLIT_LIMIT).map(x => (typeof x === 'string' ? x : null));
    L.dir = raw.dir === 'h' ? 'h' : 'v';
    if (Array.isArray(raw.weights)) L.weights = raw.weights.slice(0, PANEL_MAXSPLIT_LIMIT).map(Number).filter(n => Number.isFinite(n) && n > 0);
    if (Array.isArray(raw.weightsH)) L.weightsH = raw.weightsH.slice(0, PANEL_MAXSPLIT_LIMIT).map(Number).filter(n => Number.isFinite(n) && n > 0);
    // 고정핀: 칸 번호별로 {internalId, label} 또는 null. internalId는 팀장이 재개돼 짧은 id가 바뀌어도 그대로라 그걸로 찾는다.
    if (Array.isArray(raw.pins)) L.pins = raw.pins.slice(0, PANEL_MAXSPLIT_LIMIT).map(x => (x && typeof x.internalId === 'string' && x.internalId ? { internalId: x.internalId, label: String(x.label || '').slice(0, 60) } : null));
  }
  return L;
}
let panelLayout = loadPanelLayout();
function savePanelLayout() { try { localStorage.setItem(PANEL_LAYOUT_KEY, JSON.stringify(panelLayout)); } catch { /* 저장 안 돼도 이번 화면에서는 적용 */ } }
function panelPaneCount() { return Math.min(panelLayout.count, panelMaxSplit()); }
const panes = []; // 만들어 둔 칸들(앞에서부터 panelPaneCount()개가 보인다)
const paneDividers = []; // paneDividers[i]: i번째 칸과 i+1번째 칸 사이 경계선
let paneObserver = null; // 칸 크기가 바뀌면 그래픽에 보이는 높이를 다시 알린다(아래 ResizeObserver 설정에서 채운다)
function visiblePanes() { return panes.slice(0, panelPaneCount()); }
const paneSlot = p => enabledPanelSlots().find(s => s.id === p.activeId) || null;
// 이 칸이 보여 줄 팀장의 짧은 id: 고정핀이 있으면 고정한 팀장(없으면 null), 없으면 지금 선택한 팀장. 고정은 internalId로 찾으므로 팀장이 재개돼 짧은 id가 바뀌어도 따라간다.
function paneLeadId(p) {
  const pin = panelLayout.pins[p.idx];
  if (!pin) return selectedLeadId;
  const row = lastRows.find(r => r.isLead && r.internalId === pin.internalId);
  return row ? row.id : null;
}
const pinLabel = pin => { const row = lastRows.find(r => r.isLead && r.internalId === pin.internalId); return (row && (row.label || row.projectName)) || pin.label || '팀장'; };
function resetPanelCache() { panes.forEach(p => { p.lastKey = ''; }); }

function createPane(idx) {
  const root = spPaneTemplate.content.firstElementChild.cloneNode(true);
  const q = sel => root.querySelector(sel);
  const p = {
    idx, root, tabsEl: q('.sp-tabs'), pinBtn: q('.sp-pin'), refreshBtn: q('.sp-refresh'), editBtn: q('.sp-edit'), metaEl: q('.sp-meta'),
    filterEl: q('.sp-filter'), filterLeadEl: q('.sp-filter-lead'), filterRangeEl: q('.sp-filter-range'), filterCurrentEl: q('.sp-filter-current'),
    bodyEl: q('.sp-body'), editorEl: q('.sp-editor'), editorText: q('.sp-editor-text'),
    activeId: null, content: null, editing: false, busy: false, lastKey: '', fetchSeq: 0, metaText: '', toastTimer: null,
    filter: { lead: '', range: 'all', current: false }, // 자동 수집 슬롯의 화면 필터(리더별·기간별·현재 리더만) — 칸마다 따로
  };
  p.tabsEl.addEventListener('click', e => {
    const tab = e.target.closest('[data-sp-tab]');
    if (!tab) return;
    p.activeId = tab.dataset.spTab; panelLayout.slots[idx] = p.activeId; savePanelLayout();
    p.editing = false; p.editorEl.hidden = true; p.bodyEl.hidden = false; p.lastKey = '';
    renderPanelChrome(); refreshPane(p, true);
  });
  p.pinBtn.addEventListener('click', () => {
    if (panelLayout.pins[idx]) panelLayout.pins[idx] = null; // 풀기: 다시 선택한 팀장을 따라간다
    else {
      const row = lastRows.find(r => r.isLead && r.id === selectedLeadId);
      if (!row || !row.internalId) { p.metaEl.textContent = '⚠ 먼저 작업 탭에서 팀장을 선택하세요'; return; }
      panelLayout.pins[idx] = { internalId: row.internalId, label: String(row.label || row.projectName || row.id || '').slice(0, 60) };
    }
    savePanelLayout(); p.lastKey = ''; renderPanelChrome(); refreshPane(p, true);
  });
  p.bodyEl.addEventListener('click', async e => {
    const a = e.target.closest('a[data-url]');
    if (!a) return;
    e.preventDefault();
    try { await window.api.openExternalUrl(a.dataset.url); } catch (err) { console.error('링크 열기 실패:', err); }
  });
  p.refreshBtn.addEventListener('click', async () => {
    const slot = paneSlot(p);
    if (!slot || p.busy) return;
    if (slot.mode !== 'ai') { await manualRefresh(p); return; }
    p.busy = true; p.refreshBtn.disabled = true; p.metaEl.textContent = 'AI가 정리하는 중입니다(최대 2분)...';
    try { await window.api.refreshPanelSlot(slot.id); resetPanelCache(); } catch (err) { p.metaEl.textContent = errMsg(err); }
    finally { p.busy = false; p.refreshBtn.disabled = false; await refreshPane(p, true, true); }
  });
  p.editBtn.addEventListener('click', () => {
    if (!paneSlot(p)) return;
    p.editing = true; p.editorText.value = p.content ? p.content.markdown : '';
    p.editorEl.hidden = false; p.bodyEl.hidden = true; p.editorText.focus();
  });
  q('.sp-editor-cancel').addEventListener('click', () => { p.editing = false; p.editorEl.hidden = true; p.bodyEl.hidden = false; refreshPane(p, true); });
  q('.sp-editor-save').addEventListener('click', async () => {
    const slot = paneSlot(p);
    if (!slot) return;
    try { await window.api.savePanelContent(slot.id, p.editorText.value); } catch (err) { p.metaEl.textContent = errMsg(err); return; }
    p.editing = false; p.editorEl.hidden = true; p.bodyEl.hidden = false; resetPanelCache(); refreshPanelContent(true, true);
  });
  for (const el of [p.filterLeadEl, p.filterRangeEl, p.filterCurrentEl]) el.addEventListener('change', () => onPaneFilterChange(p));
  if (paneObserver) observePane(p);
  return p;
}
function observePane(p) { paneObserver.observe(p.root); paneObserver.observe(p.bodyEl); }

const paneWeightsKey = () => { const k = panelLayout.dir === 'h' ? 'weightsH' : 'weights'; if (!Array.isArray(panelLayout[k])) panelLayout[k] = []; return k; }; // 값이 없는 옛 저장본이어도 안전하게
function createDivider(i) {
  const d = document.createElement('div');
  d.className = 'sp-divider';
  d.title = '끌어서 칸 크기 조절 (더블클릭: 같은 크기로)';
  d.addEventListener('pointerdown', e => {
    e.preventDefault();
    try { d.setPointerCapture(e.pointerId); } catch { /* 포인터를 잡지 못해도 이 경계선 위의 움직임은 받는다 */ }
    const horiz = panelLayout.dir === 'h'; // 좌우로 나눴으면 너비를, 위아래면 높이를 조절한다
    const cls = horiz ? 'sp-hresizing' : 'sp-vresizing';
    document.body.classList.add(cls); d.classList.add('dragging');
    const vis = visiblePanes();
    const a = vis[i], b = vis[i + 1];
    if (!a || !b) return;
    const size = p => (horiz ? p.root.getBoundingClientRect().width : p.root.getBoundingClientRect().height);
    const start = horiz ? e.clientX : e.clientY;
    const min = horiz ? PANE_MIN_W : PANE_MIN_H;
    const hs = vis.map(size);
    vis.forEach((p, k) => { p.root.style.flex = `${hs[k]} 1 0px`; }); // 모든 칸을 지금 크기(px) 비율로 고정해 두고 이웃한 두 칸만 옮긴다
    const move = ev => {
      const total = hs[i] + hs[i + 1];
      const na = Math.min(total - min, Math.max(min, hs[i] + ((horiz ? ev.clientX : ev.clientY) - start)));
      a.root.style.flex = `${na} 1 0px`; b.root.style.flex = `${total - na} 1 0px`;
    };
    const up = () => {
      d.removeEventListener('pointermove', move); d.removeEventListener('pointerup', up); d.removeEventListener('pointercancel', up);
      document.body.classList.remove(cls); d.classList.remove('dragging');
      savePaneWeights();
    };
    d.addEventListener('pointermove', move); d.addEventListener('pointerup', up); d.addEventListener('pointercancel', up);
  });
  d.addEventListener('dblclick', () => { panelLayout[paneWeightsKey()] = []; savePanelLayout(); applyPaneSizes(panelPaneCount()); });
  return d;
}
// 지금 보이는 칸들의 크기 비율을 (지금 방향 기준으로) 저장한다
function savePaneWeights() {
  const vis = visiblePanes();
  const horiz = panelLayout.dir === 'h';
  const hs = vis.map(p => (horiz ? p.root.getBoundingClientRect().width : p.root.getBoundingClientRect().height));
  const total = hs.reduce((x, y) => x + y, 0);
  if (!(total > 0)) return;
  const w = hs.map(h => Math.max(0.05, h / total));
  const key = paneWeightsKey();
  panelLayout[key] = w.concat(panelLayout[key].slice(w.length)); // 보이지 않는 칸의 예전 비율은 그대로 둔다
  savePanelLayout();
  vis.forEach((p, k) => { p.root.style.flex = `${w[k]} 1 0px`; });
}
function applyPaneSizes(count) {
  const weights = panelLayout[paneWeightsKey()];
  visiblePanes().forEach((p, k) => {
    if (count <= 1) { p.root.style.flex = ''; return; } // 칸이 하나면 내용 높이대로(패널 최대 높이까지)
    const w = weights.length >= count ? weights[k] : 1;
    p.root.style.flex = `${w} 1 0px`;
  });
}
// 보이는 칸 수에 맞춰 칸과 경계선을 붙이거나 뗀다. 이미 맞게 붙어 있으면 건드리지 않는다(칸을 다시 붙이면 그 안의 그래픽 프레임이 다시 뜬다).
function syncPaneDom(count) {
  while (panes.length < count) {
    const p = createPane(panes.length);
    panes.push(p);
    if (panes.length > 1) paneDividers.push(createDivider(panes.length - 2));
  }
  const want = [];
  for (let i = 0; i < count; i++) { want.push(panes[i].root); if (i < count - 1) want.push(paneDividers[i]); }
  const have = [...spPanesEl.children];
  if (want.length === have.length && want.every((n, i) => n === have[i])) return;
  have.forEach(n => { if (!want.includes(n)) n.remove(); });
  want.forEach((n, i) => { if (spPanesEl.children[i] !== n) spPanesEl.insertBefore(n, spPanesEl.children[i] || null); });
}
// 칸마다 보여 줄 슬롯: 저장해 둔 것이 아직 있으면 그대로, 없으면(처음·삭제·꺼짐) 다른 칸이 안 쓰는 슬롯부터 차례로
function assignPaneSlots(slots, count) {
  const ids = new Set(slots.map(s => s.id));
  const used = new Set();
  let changed = false;
  for (let i = 0; i < count; i++) {
    let id = panelLayout.slots[i];
    if (!ids.has(id)) { id = (slots.find(s => !used.has(s.id)) || slots[0] || {}).id || null; if (panelLayout.slots[i] !== id) { panelLayout.slots[i] = id; changed = true; } }
    panes[i].activeId = id; used.add(id);
  }
  if (changed) savePanelLayout();
}
function renderSplitButtons() {
  const max = panelMaxSplit();
  spSplitWrapEl.hidden = max < 2;
  if (max < 2) { spSplitBtnsEl.innerHTML = ''; spDirBtnsEl.innerHTML = ''; return; }
  const count = panelPaneCount();
  spSplitBtnsEl.innerHTML = Array.from({ length: max }, (_, i) => { const n = i + 1; const cls = n === count ? 'sp-split-btn active' : 'sp-split-btn'; return `<button class="${cls}" data-sp-split="${Number(n)}" title="${Number(n)}칸으로 나누기">${Number(n)}</button>`; }).join('');
  spDirBtnsEl.innerHTML = [['v', '위아래', '위아래로 쌓기'], ['h', '좌우', '좌우로 나란히']].map(([d, label, tip]) => { const cls = d === panelLayout.dir ? 'sp-split-btn active' : 'sp-split-btn'; return `<button class="${cls}" data-sp-dir="${escapeHtml(d)}" title="${escapeHtml(tip)}">${escapeHtml(label)}</button>`; }).join('');
}
function setPanelCount(n) {
  panelLayout.count = clampInt(n, 1, panelMaxSplit(), 1); savePanelLayout();
  renderPanelChrome(); refreshPanelContent(true);
}
function setPanelDir(d) {
  panelLayout.dir = d === 'h' ? 'h' : 'v'; savePanelLayout();
  renderPanelChrome(); refreshPanelContent(true);
}
spSplitBtnsEl.addEventListener('click', e => { const b = e.target.closest('[data-sp-split]'); if (b) setPanelCount(Number(b.dataset.spSplit)); });
spDirBtnsEl.addEventListener('click', e => { const b = e.target.closest('[data-sp-dir]'); if (b) setPanelDir(b.dataset.spDir); });

function panelCollapsed() {
  try {
    const v = localStorage.getItem(PANEL_COLLAPSED_KEY);
    return v === null ? window.innerWidth < 1500 : v === '1'; // 좁은 창에서는 처음엔 접어 둔다
  } catch { return false; }
}
function setPanelCollapsed(v) { try { localStorage.setItem(PANEL_COLLAPSED_KEY, v ? '1' : '0'); } catch { /* 저장 안 돼도 이번 화면에서는 적용 */ } renderPanelChrome(); refreshPanelContent(true); }
function enabledPanelSlots() { return (panelConfig.slots || []).filter(s => s.enabled); }
function activePanelSlot() { return panes.length ? paneSlot(panes[0]) : null; } // 첫 칸의 슬롯(예전 단일 패널과 같은 뜻)
function workTabActive() { return document.getElementById('work-tab').classList.contains('active'); }

function renderPaneChrome(p, slots) {
  p.tabsEl.innerHTML = slots.map(s => { const cls = s.id === p.activeId ? 'sp-tab active' : 'sp-tab'; return `<button class="${cls}" data-sp-tab="${escapeHtml(s.id)}">${escapeHtml(s.name)}</button>`; }).join('');
  const pin = panelLayout.pins[p.idx];
  p.pinBtn.classList.toggle('on', !!pin);
  p.pinBtn.title = pin ? `📌 ${pinLabel(pin)}에 고정됨 — 누르면 풀어서 다시 선택한 팀장을 따라갑니다` : '이 칸을 지금 선택한 팀장에 고정합니다(다른 팀장을 골라도 이 칸은 바뀌지 않습니다)';
  const slot = paneSlot(p);
  p.editBtn.hidden = !slot || slot.mode === 'auto';
  p.refreshBtn.title = slot && slot.mode === 'ai' ? 'AI로 지금 갱신' : '새로고침';
}
function renderPanelChrome() {
  const slots = enabledPanelSlots();
  const visible = panelConfig.enabled && slots.length > 0 && workTabActive();
  const collapsed = panelCollapsed();
  spEl.hidden = !(visible && !collapsed);
  spExpandBtn.hidden = !(visible && collapsed);
  document.body.classList.toggle('panel-open', visible && !collapsed);
  const count = panelPaneCount();
  spEl.classList.toggle('split', count > 1);
  spEl.classList.toggle('hsplit', count > 1 && panelLayout.dir === 'h');
  if (!slots.length) { renderSplitButtons(); return; } // 슬롯이 없으면 보일 것이 없다(칸은 만들어 두지 않는다)
  syncPaneDom(count);
  assignPaneSlots(slots, count);
  applyPaneSizes(count);
  visiblePanes().forEach(p => renderPaneChrome(p, slots));
  renderSplitButtons();
  syncPanelWidth(); // 좌우로 나누면 칸이 들어갈 만큼 패널을 넓힌다
}

// force: 화면을 다시 그린다. runScript: (스크립트 슬롯에서) 스크립트도 다시 실행한다 — 새로고침 버튼·슬롯 저장처럼 사용자가 직접 시킨 경우만 true.
// 새로고침 버튼을 눌렀을 때 눌렸다는 것과 결과를 보여 준다: 도는 동안 버튼이 돌고(최소 0.6초), 끝나면 버튼이 ✓로 바뀌고 메타 줄에 "새로고침 완료 — 내용이 바뀌었습니다/바뀐 내용 없음 · 시각"을 5초간 띄운다. 실패하면 그 오류를 그대로 둔다.
async function manualRefresh(p) {
  p.busy = true; p.refreshBtn.disabled = true; p.refreshBtn.classList.add('spinning');
  const before = p.lastKey; const t0 = Date.now();
  let ok;
  try { ok = await refreshPane(p, true, true); } catch (err) { ok = false; }
  const wait = 600 - (Date.now() - t0);
  if (wait > 0) await new Promise(r => setTimeout(r, wait));
  p.busy = false; p.refreshBtn.disabled = false; p.refreshBtn.classList.remove('spinning');
  if (ok !== true) return; // 실패했거나(오류 문구가 이미 떠 있다) 칸이 바뀌어 건너뜀
  const hhmmss = new Date().toLocaleTimeString('ko-KR', { hour12: false });
  p.metaEl.textContent = (p.lastKey !== before ? '✓ 새로고침 완료 — 내용이 바뀌었습니다 · ' : '✓ 새로고침 완료 — 바뀐 내용 없음 · ') + hhmmss;
  clearTimeout(p.toastTimer);
  p.toastTimer = setTimeout(() => { p.metaEl.textContent = p.metaText; }, 5000);
  p.refreshBtn.textContent = '✓'; p.refreshBtn.classList.add('done');
  clearTimeout(p.refreshDoneTimer);
  p.refreshDoneTimer = setTimeout(() => { p.refreshBtn.textContent = '⟳'; p.refreshBtn.classList.remove('done'); }, 1500);
}
async function refreshPane(p, force, runScript) {
  const slot = paneSlot(p);
  if (!slot || spEl.hidden || p.editing) return;
  const paneLead = paneLeadId(p);
  if (panelLayout.pins[p.idx] && !paneLead) { p.metaEl.textContent = '⚠ 고정한 팀장을 찾을 수 없습니다 — 📌을 눌러 풀 수 있습니다'; return; }
  const leadId = (slot.mode === 'auto' && slot.scope === 'selected') || slot.mode === 'script' ? paneLead : null;
  let c;
  const mySeq = ++p.fetchSeq;
  try { c = await window.api.getPanelContent(slot.id, leadId, runScript === true && slot.mode === 'script'); } catch (err) { if (mySeq === p.fetchSeq) p.metaEl.textContent = `불러오지 못했습니다: ${errMsg(err)}`; return false; }
  if (mySeq !== p.fetchSeq) return; // 그 사이에 더 새로 요청한 조회(탭·팀장 전환)가 있다 — 늦게 온 옛 결과로 화면을 덮지 않는다
  const now = paneSlot(p);
  if (!now || now.id !== slot.id) return; // 그 사이 이 칸의 슬롯이 바뀌었다
  const auto = slot.mode === 'auto' && Array.isArray(c.items);
  const key = `${slot.id}|${leadId || ''}|${c.updatedAt || ''}|${c.markdown.length}|${c.markdown.slice(0, 64)}|${hashStr(c.markdown)}|${c.format || ''}|${auto ? `${p.filter.lead}|${p.filter.range}|${p.filter.current ? paneLead : ''}` : ''}`;
  p.content = c;
  if (!force && key === p.lastKey) return;
  p.lastKey = key;
  renderPaneBody(p, slot, c);
  return true;
}
// 보이는 모든 칸을 새로 고친다(기존 호출부 — 슬롯 저장·탭 전환·접기 해제 등 — 가 그대로 쓴다)
function refreshPanelContent(force, runScript) { return Promise.all(visiblePanes().map(p => refreshPane(p, force, runScript))); }

// ---- 자동 수집 슬롯의 화면 필터(리더별·기간별·현재 리더만). 보이는 것만 거르고, AI에 넘기는 재료는 거르지 않는다. ----
// (필터 상태와 선택 칸은 칸마다 따로 갖는다: 각 칸 객체 p.filter와 칸 안의 선택 상자)

function panelRangeStartMs(range) {
  const now = new Date();
  if (range === 'today') return new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  if (range === '7d') return Date.now() - 7 * 86400000;
  if (range === '30d') return Date.now() - 30 * 86400000;
  return 0;
}
function filterPanelItems(items, filter, currentLeadId) {
  const from = panelRangeStartMs(filter.range);
  const leadId = filter.current ? currentLeadId : filter.lead;
  return items.filter(it => {
    if (leadId && it.leadId !== leadId) return false;
    if (from) { const t = Date.parse(it.ts); if (!(t >= from)) return false; }
    return true;
  });
}
function panelItemsMarkdown(items, total, preset) {
  if (!items.length) return total ? '조건에 맞는 항목이 없습니다.' : '';
  const esc = s => String(s).replace(/\[/g, '(').replace(/\]/g, ')');
  const p2 = n => String(n).padStart(2, '0');
  const stamp = ts => { const d = new Date(ts); return isNaN(d) ? '' : `${d.getFullYear()}-${p2(d.getMonth() + 1)}-${p2(d.getDate())} ${p2(d.getHours())}:${p2(d.getMinutes())}`; };
  // 보고서는 생성·수정 시각을 함께 보여 준다(Rust의 report_times와 같은 규칙). PR은 시각 하나.
  const when = it => {
    const updated = stamp(it.ts);
    if (!updated) return '';
    if (preset === 'github-pr') return ` · ${updated}`;
    if (Date.parse(it.created) < Date.parse(it.ts)) return ` · 생성 ${stamp(it.created)} · 수정 ${updated}`;
    return ` · ${it.version > 1 ? '수정' : '생성'} ${updated}`;
  };
  const head = items.length === total ? `총 ${total}개 · 최신순` : `${total}개 중 ${items.length}개 · 최신순`;
  return `${head}\n\n` + items.map(it => `- [${esc(it.title)}](${it.url}) — ${esc(it.leadLabel)}${when(it)}${it.version > 1 ? ` · v${it.version}` : ''}`).join('\n');
}
function renderPaneFilterBar(p, items) {
  const seen = new Map();
  for (const it of items) if (!seen.has(it.leadId)) seen.set(it.leadId, it.leadLabel);
  if (p.filter.lead && !seen.has(p.filter.lead)) p.filter.lead = '';
  p.filterLeadEl.innerHTML = '<option value="">전체 리더</option>' + [...seen].map(([id, label]) => `<option value="${escapeHtml(id)}">${escapeHtml(label)}</option>`).join('');
  p.filterLeadEl.value = p.filter.lead;
  p.filterLeadEl.disabled = p.filter.current;
  p.filterRangeEl.value = p.filter.range;
  p.filterCurrentEl.checked = p.filter.current;
}
// ---- 그래픽(HTML) 출력: 스크립트가 막힌 격리 프레임에 그린다 ----
// 스크립트가 낸 HTML은 (1) 파싱해서 script·iframe·form·meta 등과 on* 속성, 외부 주소(href/src)를 먼저 걷어 내고, (2) sandbox 속성에 allow-scripts를 주지 않아
// 프레임 안에서는 어떤 코드도 실행되지 않으며, (3) 프레임 안 CSP로 data: 이미지·인라인 스타일 외의 불러오기를 막는다. allow-same-origin만 주는 이유는
// 코드가 못 도는 문서라서 안전하고, 그래야 앱이 링크 클릭을 가로채 기본 브라우저로 열고 내용 높이를 잴 수 있기 때문이다.
function hashStr(s) { let h = 5381; for (let i = 0; i < s.length; i++) h = ((h << 5) + h + s.charCodeAt(i)) | 0; return h; }
function panelThemeCss() {
  const cs = getComputedStyle(document.documentElement);
  const get = n => cs.getPropertyValue(n).trim();
  const vars = ['--bg', '--surface', '--surface-2', '--text', '--text-soft', '--text-bright', '--border', '--border-2'].filter(n => get(n)).map(n => `${n}:${get(n)}`);
  vars.push(`--accent:${get('--accent-2') || '#58a6ff'}`);
  return `:root{${vars.join(';')};color-scheme:${document.documentElement.dataset.theme === 'light' ? 'light' : 'dark'}}`;
}
function sanitizeHtmlFragment(html) {
  const doc = new DOMParser().parseFromString(`<body>${html}</body>`, 'text/html');
  doc.querySelectorAll('script,iframe,frame,frameset,object,embed,meta,link,base,form,input,button,textarea,select,noscript,template,applet').forEach(n => n.remove());
  doc.body.querySelectorAll('*').forEach(el => {
    for (const a of [...el.attributes]) {
      const n = a.name.toLowerCase(), v = a.value.trim();
      if (n.startsWith('on') || n === 'srcset' || n === 'formaction' || n === 'ping') el.removeAttribute(a.name);
      else if (n === 'href' || n === 'xlink:href') {
        const ok = el.tagName.toLowerCase() === 'a' ? /^https?:\/\//i.test(v) : v.startsWith('#');
        if (!ok) el.removeAttribute(a.name);
      } else if (n === 'src' && !/^data:image\//i.test(v)) el.removeAttribute(a.name);
    }
  });
  return doc.body.innerHTML;
}
function buildHtmlDoc(fragment) {
  const csp = "default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src data:";
  const base = "html,body{margin:0}body{padding:6px 2px;background:transparent;color:var(--text);font:12px/1.5 system-ui,-apple-system,'Segoe UI','Malgun Gothic',sans-serif;word-break:break-word}a{color:var(--accent)}img,svg{max-width:100%}table{border-collapse:collapse}";
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${csp}"><style>${panelThemeCss()}${base}</style></head><body>${sanitizeHtmlFragment(fragment)}</body></html>`;
}
function renderHtmlFrame(container, fragment) {
  const frame = document.createElement('iframe');
  frame.className = 'sp-html-frame';
  frame.setAttribute('sandbox', 'allow-same-origin'); // allow-scripts를 주지 않는다 — 프레임 안에서 코드가 실행되지 않는다
  frame.srcdoc = buildHtmlDoc(fragment);
  frame.addEventListener('load', () => {
    const doc = frame.contentDocument;
    if (!doc) return;
    const fit = () => { frame.style.height = `${Math.min(4000, doc.documentElement.scrollHeight + 4)}px`; };
    fit(); setTimeout(fit, 300);
    doc.addEventListener('click', e => {
      const a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
      if (!a) return;
      e.preventDefault();
      const u = a.getAttribute('href') || '';
      if (/^https?:\/\//i.test(u)) window.api.openExternalUrl(u).catch(err => console.error('링크 열기 실패:', err));
    });
  });
  container.innerHTML = '';
  container.appendChild(frame);
}
// ---- JavaScript를 허용한 그래픽: 앱 화면과 다른 출처의 문서(ctmframe)로 띄운다 — 이유와 격리 방식은 src-tauri/src/panel_frames.rs 맨 위 설명 참고 ----
// 프레임 안에는 먼저 이 앱이 넣는 연결 코드가 돈다: window.ctm(open/reveal/editor 요청), 링크 클릭 처리, 높이 알림. 요청은 postMessage로 앱 화면에 오고,
// 앱 화면은 그 메시지를 보낸 프레임이 지금 떠 있는 JS 프레임 중 하나인지 확인한 뒤 처리한다(파일 경로 제한은 백엔드가 다시 검사한다).
const JS_FRAME_BRIDGE = String.raw`(function(){
  var post=function(m){try{parent.postMessage(Object.assign({ctm:1},m),'*');}catch(e){}};
  window.ctm={
    open:function(u){post({t:'open-url',url:String(u)});},
    reveal:function(p){post({t:'reveal',path:String(p)});},
    editor:function(p,l){post({t:'editor',path:String(p),line:l==null?null:Number(l)});},
    getState:function(){return window.__ctmInit===undefined?null:window.__ctmInit;},
    setState:function(s){post({t:'state',s:s});},
    call:function(req){return new Promise(function(res,rej){
      var s;try{s=typeof req==='string'?req:JSON.stringify(req);}catch(x){rej(new Error('요청을 글자로 바꿀 수 없습니다'));return;}
      if(typeof s!=='string'){rej(new Error('요청을 글자로 바꿀 수 없습니다'));return;}
      var id=++callSeq;pendingCalls[id]={res:res,rej:rej};
      post({t:'call',id:id,req:s});
      setTimeout(function(){if(pendingCalls[id]){delete pendingCalls[id];rej(new Error('응답 시간 초과'));}},180000);
    });},
    renderMarkdown:function(t){return new Promise(function(res,rej){
      if(typeof t!=='string'){rej(new Error('글자만 변환할 수 있습니다'));return;}
      var id=++callSeq;pendingCalls[id]={res:res,rej:rej};
      post({t:'md',id:id,text:t});
      setTimeout(function(){if(pendingCalls[id]){delete pendingCalls[id];rej(new Error('응답 시간 초과'));}},30000);
    });}
  };
  var callSeq=0,pendingCalls={};
  var vp=(typeof window.__ctmVp0==='number'&&window.__ctmVp0>0)?window.__ctmVp0:null,vpFns=[];
  window.addEventListener('message',function(e){var d=e.data;if(!d||d.ctm!==1)return;
    if(d.t==='viewport'){vp=Number(d.h)||null;if(d.ts)window.__ctmVpLatency=Date.now()-d.ts;if(vp!==null)for(var i=0;i<vpFns.length;i++){try{vpFns[i](vp);}catch(x){}}return;}
    if(d.t!=='result')return;var c=pendingCalls[d.id];if(!c)return;delete pendingCalls[d.id];if(d.ok)c.res(d.text);else c.rej(new Error(d.err||'요청 실패'));});
  window.ctm.getViewport=function(){return vp;};
  window.ctm.onViewport=function(fn){if(typeof fn!=='function')return;vpFns.push(fn);if(vp!==null){try{fn(vp);}catch(x){}}};
  document.addEventListener('click',function(e){var a=e.target&&e.target.closest?e.target.closest('a[href]'):null;if(!a)return;e.preventDefault();var u=a.getAttribute('href')||'';if(/^https?:\/\//i.test(u))post({t:'open-url',url:u});},true);
  var last=0;
  // 내용 높이: scrollHeight는 프레임 자신의 창 높이보다 작아질 수 없어서(내용이 줄어도 그대로) 프레임이 한 번 커지면 줄지 못한다 — 내용이 창 안에 다 들어올 때는 실제 내용 상자의 높이를 잰다.
  function contentH(){var de=document.documentElement,b=document.body;var sh=Math.max(de.scrollHeight,b?b.scrollHeight:0);if(sh>de.clientHeight+1)return sh;var r=Math.ceil(Math.max(de.getBoundingClientRect().height,b?b.getBoundingClientRect().bottom+(window.pageYOffset||0):0));return r>0?r:sh;}
  function size(){var h=contentH();if(h!==last){last=h;post({t:'size',h:h});}}
  if(window.ResizeObserver)new ResizeObserver(size).observe(document.documentElement);
  window.addEventListener('load',size);setTimeout(size,100);setTimeout(size,500);
  post({t:'hb'});setInterval(function(){post({t:'hb'});},1000);
})();`;
let jsFrameSeq = 0;
// 그래픽(JS 프레임)이 맡겨 둔 화면 상태(보던 탭·선택 등) — 패널이 내용을 다시 그려도 돌려준다. 키: 슬롯|팀장. 앱을 닫으면 사라진다.
const jsFrameStates = new Map();
// 프레임이 보낸 요청의 오류를 그 프레임이 있는 칸의 메타 줄에 잠깐 보여 준다(어느 칸인지 모르면 첫 칸)
function showPanelToast(msg, frame) {
  const p = (frame && panes.find(x => x.root.contains(frame))) || panes[0];
  if (!p) return;
  p.metaEl.textContent = `⚠ ${msg}`;
  clearTimeout(p.toastTimer);
  p.toastTimer = setTimeout(() => { p.metaEl.textContent = p.metaText; }, 6000);
}
// ---- 멈춘 JS 프레임 대응: 프레임의 연결 코드가 1초마다 보내는 신호가 끊기면(무한 루프 등) 멈춘 것으로 보고, 같은 내용을 JavaScript 없는 격리 프레임으로 대신 보여 준다 ----
// 멈춘 프레임 프로세스는 앱을 다시 시작해야 정리되고(시험 확인), 그 전까지는 새 JS 프레임도 뜨지 못하므로 이후에는 곧바로 대체 화면을 쓴다.
const JS_FRAME_HUNG_MS = 6000;
let jsFramesBroken = false;
const jsFrameFragments = new WeakMap();
function showJsHungFallback(container, fragment) {
  container.innerHTML = '';
  const banner = document.createElement('div');
  banner.className = 'js-hung-banner';
  banner.textContent = '⚠ JavaScript 그래픽이 응답하지 않아 상호작용 없이 표시합니다(그래픽의 스크립트가 멈췄습니다 — 무한 루프 등). 멈춘 프로세스는 앱을 다시 시작해야 정리됩니다.';
  const btn = document.createElement('button');
  btn.textContent = '앱 다시 시작';
  btn.addEventListener('click', async () => { if (confirm('앱을 다시 시작합니다(팀장 세션은 그대로 유지됩니다). 계속할까요?')) { try { await window.api.restartApp(); } catch (err) { console.error('재시작 실패:', err); } } });
  banner.appendChild(btn);
  const body = document.createElement('div');
  container.append(banner, body);
  renderHtmlFrame(body, fragment);
}
setInterval(() => {
  if (document.visibilityState !== 'visible') return; // 창이 가려져 있으면 타이머가 늦어질 수 있어 판단하지 않는다
  const now = Date.now();
  for (const frame of document.querySelectorAll('iframe.sp-html-frame[data-js]')) {
    if (frame.offsetParent === null) continue; // 안 보이는 곳(접힌 패널 등)은 건너뛴다
    const last = Number(frame.dataset.last || frame.dataset.created || now);
    if (now - last > JS_FRAME_HUNG_MS) {
      jsFramesBroken = true;
      console.warn('[패널] JS 프레임이 응답하지 않아 대체 화면으로 바꿉니다');
      showJsHungFallback(frame.parentElement, jsFrameFragments.get(frame) || '');
    }
  }
}, 1000);
async function renderJsFrame(container, fragment, leadId, stateKey, paneKey) {
  const seq = ++jsFrameSeq;
  container.dataset.jsSeq = String(seq);
  if (jsFramesBroken) { showJsHungFallback(container, fragment); return; }
  const base = "html,body{margin:0}body{padding:6px 2px;background:transparent;color:var(--text);font:12px/1.5 system-ui,-apple-system,'Segoe UI','Malgun Gothic',sans-serif;word-break:break-word}a{color:var(--accent)}img,svg{max-width:100%}table{border-collapse:collapse}button{font:inherit}";
  const fullKey = `${stateKey || ''}|${leadId || ''}${paneKey ? `|${paneKey}` : ''}`; // 같은 슬롯을 여러 칸에 띄워도 칸마다 보던 화면 상태가 따로 남는다
  const saved = jsFrameStates.get(fullKey);
  const initJson = saved === undefined ? 'null' : JSON.stringify(saved).replace(/</g, '\\u003c');
  const vp0 = Math.max(0, Math.floor(viewportHeightFor(stateKey === 'test', container))); // 패널에서 보이는 높이(정수) — 그래픽이 첫 화면부터 맞는 높이로 그릴 수 있게
  const doc = `<!doctype html><html><head><meta charset="utf-8"><style>${panelThemeCss()}${base}</style></head><body><script>window.__ctmInit=${initJson};window.__ctmVp0=${vp0};<\/script><script>${JS_FRAME_BRIDGE}<\/script>${fragment}</body></html>`;
  let url;
  try { url = await window.api.registerPanelFrame(doc); }
  catch (err) { container.textContent = `그래픽을 띄우지 못했습니다: ${errMsg(err)}`; return; }
  if (container.dataset.jsSeq !== String(seq)) return; // 그 사이에 더 새 내용이 그려졌다
  const frame = document.createElement('iframe');
  frame.className = 'sp-html-frame';
  frame.dataset.js = '1';
  frame.dataset.leadId = leadId || '';
  frame.dataset.stateKey = fullKey;
  frame.dataset.callKey = stateKey || '';
  frame.dataset.created = String(Date.now());
  jsFrameFragments.set(frame, fragment);
  frame.setAttribute('sandbox', 'allow-scripts'); // allow-same-origin을 주지 않는다 — 앱 화면과 다른 출처라 앱 화면·앱 기능에 닿지 못한다
  frame.style.height = '120px';
  frame.src = url;
  container.innerHTML = '';
  container.appendChild(frame);
}
// 프레임이 요청(링크·탐색기·편집기 열기)을 폭주시켜 창을 수백 개 띄우지 못하게 한다: 프레임마다 3초에 FRAME_ACTION_LIMIT번까지만 처리한다(높이 알림은 제외).
const FRAME_ACTION_LIMIT = 5, FRAME_ACTION_WINDOW_MS = 3000;
const frameActionLog = new WeakMap();
function allowFrameAction(frame, now = Date.now()) {
  const log = (frameActionLog.get(frame) || []).filter(t => now - t < FRAME_ACTION_WINDOW_MS);
  const ok = log.length < FRAME_ACTION_LIMIT;
  if (ok) log.push(now);
  frameActionLog.set(frame, log);
  return ok;
}
window.addEventListener('message', async e => {
  const d = e.data;
  if (!d || d.ctm !== 1) return;
  const frame = [...document.querySelectorAll('iframe.sp-html-frame[data-js]')].find(f => f.contentWindow === e.source);
  if (!frame) return;
  frame.dataset.last = String(Date.now());
  if (!frameViewportSent.has(frame)) sendFrameViewport(frame);
  if (d.t === 'hb') return;
  if (d.t === 'call') { handleFrameCall(frame, d); return; }
  if (d.t === 'md') { handleFrameMarkdown(frame, d); return; }
  if (d.t === 'state') { // 요청 횟수 제한 대상이 아님(사용자가 누를 때만 보낸다) — 크기만 제한한다
    try {
      const s = JSON.parse(JSON.stringify(d.s));
      if (s && typeof s === 'object' && JSON.stringify(s).length <= 20000 && frame.dataset.stateKey) {
        jsFrameStates.delete(frame.dataset.stateKey);
        jsFrameStates.set(frame.dataset.stateKey, s);
        while (jsFrameStates.size > 60) jsFrameStates.delete(jsFrameStates.keys().next().value);
      }
    } catch { /* 저장하지 못해도 그래픽은 그대로 동작한다 */ }
    return;
  }
  const leadId = frame.dataset.leadId || null;
  const report = msg => { if (typeof psTestPreview !== 'undefined' && psTestPreview.contains(frame)) psStatus.textContent = msg; else showPanelToast(msg, frame); };
  if (d.t !== 'size' && !allowFrameAction(frame)) {
    const now = Date.now();
    if (now - (frameActionLog.warnedAt || 0) > FRAME_ACTION_WINDOW_MS) { frameActionLog.warnedAt = now; report('그래픽의 요청이 너무 많아 일부를 무시했습니다(3초에 5번까지)'); }
    return;
  }
  try {
    if (d.t === 'size') { const h = Number(d.h); if (h > 0) frame.style.height = `${Math.min(4000, Math.max(40, Math.ceil(h) + 4))}px`; }
    else if (d.t === 'open-url') {
      // 그래픽(스크립트가 만든 화면)이 사용자 조작 없이도 보낼 수 있는 요청이라, 주소 뒤에 데이터를 실어 밖으로 내보내는 데 쓰일 수 있다 — 전체 주소를 보여 주고 사용자가 허락할 때만 연다.
      const url = String(d.url);
      if (/^https?:\/\//i.test(url) && !frameUrlConfirming) {
        frameUrlConfirming = true;
        try { if (confirm(`그래픽이 이 주소를 브라우저로 열려고 합니다. 주소에 내 정보가 들어 있지 않은지 확인하세요.

${url.length > 600 ? url.slice(0, 600) + '…(길어서 잘림)' : url}`)) await window.api.openExternalUrl(url); }
        finally { frameUrlConfirming = false; }
      }
    }
    else if (d.t === 'reveal') await window.api.revealPanelPath(String(d.path || ''), leadId);
    else if (d.t === 'editor') await window.api.openPanelPathInEditor(String(d.path || ''), Number.isFinite(d.line) ? d.line : null, leadId);
  } catch (err) { report(errMsg(err)); }
});
let frameUrlConfirming = false;
// ---- 패널에서 보이는 높이를 그래픽에 알려 준다(ctm.onViewport): 그래픽이 그 높이에 맞는 스크롤 영역을 만들어 위쪽 박스를 고정할 수 있게 ----
const frameViewportSent = new WeakMap(); // frame -> 마지막으로 보낸 높이
function frameViewportHeight(frame) { return viewportHeightFor(frame.dataset.callKey === 'test', frame.closest('.sp-body')); }
function viewportHeightFor(isTest, bodyEl) {
  if (isTest) return Math.max(240, Math.min(700, window.innerHeight - 300)); // 설정 화면의 시험 미리보기
  const body = bodyEl && bodyEl.classList && bodyEl.classList.contains('sp-body') ? bodyEl : spEl.querySelector('.sp-body');
  if (!body) return 560;
  const cs = getComputedStyle(body);
  const pad = (parseFloat(cs.paddingTop) || 0) + (parseFloat(cs.paddingBottom) || 0);
  // 분할해서 칸 높이가 정해져 있으면: 그 칸 본문의 보이는 높이에서 여백을 뺀 것이 그래픽이 쓸 수 있는 높이다(마지막 8px: 프레임이 내용 높이 + 4px로 커지므로 칸 안 스크롤바가 생기지 않게 여유).
  if (spEl.classList.contains('split')) return Math.max(120, Math.floor(body.clientHeight - pad - 8));
  // 칸이 하나면 패널은 화면 높이 − 92px까지 커질 수 있다: 거기서 머리글들(도구줄·탭·메타)과 본문 위아래 여백을 뺀 것이 그래픽이 쓸 수 있는 높이다.
  let others = 0;
  for (const c of spEl.children) {
    if (c === spPanesEl || c.hidden) continue;
    const pos = getComputedStyle(c).position;
    if (pos === 'absolute' || pos === 'fixed') continue; // 크기 조절 손잡이 같은 겹쳐 놓은 요소는 높이를 차지하지 않는다
    others += c.offsetHeight;
  }
  const pane = body.closest('.sp-pane');
  if (pane) for (const c of pane.children) { if (c === body || c.hidden) continue; others += c.offsetHeight; }
  const h = (window.innerHeight - 92) - 2 - others - pad - 8;
  return Math.max(200, Math.floor(h));
}
function sendFrameViewport(frame) {
  if (!document.contains(frame) || !frame.contentWindow) return;
  const h = frameViewportHeight(frame);
  if (frameViewportSent.get(frame) === h) return;
  frameViewportSent.set(frame, h);
  try { frame.contentWindow.postMessage({ ctm: 1, t: 'viewport', h, ts: Date.now() }, '*'); } catch { /* 프레임이 사라졌다 */ }
}
function sendAllFrameViewports() { document.querySelectorAll('iframe.sp-html-frame[data-js]').forEach(sendFrameViewport); }
let viewportTimer = null;
window.addEventListener('resize', () => { clearTimeout(viewportTimer); viewportTimer = setTimeout(sendAllFrameViewports, 120); });
if (window.ResizeObserver) {
  paneObserver = new ResizeObserver(() => { clearTimeout(viewportTimer); viewportTimer = setTimeout(sendAllFrameViewports, 60); });
  paneObserver.observe(spEl);
  paneObserver.observe(spToolbarEl);
  paneObserver.observe(spPanesEl);
  panes.forEach(observePane); // 이 설정보다 먼저 만들어진 칸도 지켜본다
}
// ---- ctm.call: 그래픽이 자기 슬롯의 스크립트를 요청과 함께 다시 불러 결과를 받는 통로(앱은 요청의 뜻을 모른다) ----
const FRAME_CALL_MAX_CHARS = 20000;
const FRAME_CALL_WINDOW_MS = 10000;
const FRAME_CALL_MAX_IN_WINDOW = 30;
const frameCallLog = new WeakMap(); // frame -> { times: number[], inFlight: number }
async function handleFrameCall(frame, d) {
  const id = Number(d.id);
  const reply = (ok, payload) => {
    if (!document.contains(frame) || !frame.contentWindow) return; // 그 사이 프레임이 새로 그려졌다 — 이 응답은 버린다
    try { frame.contentWindow.postMessage(Object.assign({ ctm: 1, t: 'result', id, ok }, payload), '*'); } catch { /* 프레임이 사라졌다 */ }
  };
  if (!Number.isFinite(id)) return;
  const req = typeof d.req === 'string' ? d.req : '';
  if (!req || req.length > FRAME_CALL_MAX_CHARS) { reply(false, { err: `요청이 비었거나 ${FRAME_CALL_MAX_CHARS}자를 넘습니다` }); return; }
  const log = frameCallLog.get(frame) || { times: [], inFlight: 0 };
  frameCallLog.set(frame, log);
  const now = Date.now();
  log.times = log.times.filter(x => now - x < FRAME_CALL_WINDOW_MS);
  if (log.inFlight >= 1 || log.times.length >= FRAME_CALL_MAX_IN_WINDOW) { reply(false, { err: '요청이 너무 잦습니다 — 이전 요청이 끝난 뒤 다시 보내세요' }); return; }
  log.times.push(now); log.inFlight++;
  try {
    const leadId = frame.dataset.leadId || null;
    const key = frame.dataset.callKey || '';
    let text;
    if (key.startsWith('slot:')) text = await window.api.callPanelScript(key.slice(5), leadId, req);
    else if (key === 'test') text = await window.api.testPanelScriptCall(psInterp.value, psScript.value, Number(psTimeout.value), leadId, req);
    else throw new Error('이 프레임은 스크립트를 부를 수 없습니다');
    reply(true, { text });
  } catch (err) {
    reply(false, { err: errMsg(err) });
  } finally { log.inFlight--; }
}
// ---- ctm.renderMarkdown: 그래픽이 마크다운 글을 앱의 마크다운 변환기(renderer/lib/markdown.js)로 HTML로 바꿔 받는 통로 ----
// 변환기는 입력의 HTML을 전부 이스케이프하고 링크는 http/https만 허용하므로, 돌려주는 HTML을 프레임이 그대로 넣어도 안전하다(시험: tests/markdown.test.js).
const FRAME_MD_MAX_CHARS = 400000;
const FRAME_MD_WINDOW_MS = 10000;
const FRAME_MD_MAX_IN_WINDOW = 30;
const frameMdLog = new WeakMap(); // frame -> number[]
function handleFrameMarkdown(frame, d) {
  const id = Number(d.id);
  if (!Number.isFinite(id)) return;
  const reply = (ok, payload) => {
    if (!document.contains(frame) || !frame.contentWindow) return;
    try { frame.contentWindow.postMessage(Object.assign({ ctm: 1, t: 'result', id, ok }, payload), '*'); } catch { /* 프레임이 사라졌다 */ }
  };
  if (typeof d.text !== 'string') { reply(false, { err: '글자만 변환할 수 있습니다' }); return; }
  if (d.text.length > FRAME_MD_MAX_CHARS) { reply(false, { err: `글이 너무 깁니다(${FRAME_MD_MAX_CHARS}자까지)` }); return; }
  const now = Date.now();
  const times = (frameMdLog.get(frame) || []).filter(t => now - t < FRAME_MD_WINDOW_MS);
  if (times.length >= FRAME_MD_MAX_IN_WINDOW) { frameMdLog.set(frame, times); reply(false, { err: '변환 요청이 너무 잦습니다' }); return; }
  times.push(now); frameMdLog.set(frame, times);
  try { reply(true, { text: renderMarkdown(d.text) }); } catch (err) { reply(false, { err: errMsg(err) }); }
}
function renderPaneBody(p, slot, c) {
  const auto = slot.mode === 'auto' && Array.isArray(c.items);
  p.filterEl.hidden = !auto;
  let md = c.markdown;
  if (auto) {
    renderPaneFilterBar(p, c.items);
    md = panelItemsMarkdown(filterPanelItems(c.items, p.filter, paneLeadId(p)), c.items.length, slot.preset) || c.markdown;
  }
  if (c.format === 'html' && md.trim()) { if (slot.allowJs) renderJsFrame(p.bodyEl, md, paneLeadId(p), 'slot:' + slot.id, 'p' + p.idx); else renderHtmlFrame(p.bodyEl, md); }
  else p.bodyEl.innerHTML = md.trim() ? renderMarkdown(md) : '<p class="empty-hint">아직 내용이 없습니다.</p>';
  const when = c.updatedAt ? ` · ${formatAgo(c.updatedAt)} 갱신` : '';
  const pinned = panelLayout.pins[p.idx];
  p.metaText = `${pinned ? `📌 ${pinLabel(pinned)} · ` : ''}${PANEL_MODE_LABELS[slot.mode] || slot.mode} · ${c.note}${when}`;
  p.metaEl.textContent = p.metaText;
}
function onPaneFilterChange(p) {
  p.filter.lead = p.filterLeadEl.value;
  p.filter.range = p.filterRangeEl.value;
  p.filter.current = p.filterCurrentEl.checked;
  const slot = paneSlot(p);
  if (slot && p.content) { p.lastKey = ''; renderPaneBody(p, slot, p.content); }
}

async function loadPanelConfig() {
  try { panelConfig = await window.api.getPanelConfig(); } catch (err) { console.error('패널 설정 조회 실패:', err); return; }
  renderPanelChrome();
  renderPanelSettings();
  refreshPanelContent(true);
}

// 패널 너비 조절: 왼쪽 가장자리를 끌면 바뀌고, 값은 이 PC에 저장한다(더블클릭하면 기본 340px).
const PANEL_WIDTH_KEY = 'ctm.panelWidth';
const PANEL_WIDTH_DEFAULT = 340, PANEL_WIDTH_MIN = 240, PANEL_MAIN_MIN = 420;
// 좌우로 나눴을 때 칸들이 최소 너비로 들어가는 데 필요한 패널 너비(위아래이거나 칸이 하나면 0)
function panelWidthNeed() { const n = panelPaneCount(); return panelLayout.dir === 'h' && n > 1 ? n * PANE_MIN_W + (n - 1) * 9 + 2 : 0; }
function clampPanelWidth(w) {
  const max = Math.max(PANEL_WIDTH_MIN, window.innerWidth - PANEL_MAIN_MIN - 30); // 메인이 너무 좁아지지 않게
  const min = Math.min(max, Math.max(PANEL_WIDTH_MIN, panelWidthNeed()));
  return Math.round(Math.min(max, Math.max(min, w)));
}
function syncPanelWidth() { applyPanelWidth(savedPanelWidth()); }
function applyPanelWidth(w) { document.documentElement.style.setProperty('--sp-w', `${clampPanelWidth(w)}px`); }
// 좌우로 나눈 상태(칸이 둘 이상)의 패널 너비는 위아래일 때와 따로, 칸 수마다 따로 기억한다 — 처음에는 칸 수 × 선호 너비로 넓게 잡고, 사용자가 끌면 그 값을 쓴다.
function panelHorizontal() { return panelLayout.dir === 'h' && panelPaneCount() > 1; }
function panelWidthKey() { return panelHorizontal() ? `ctm.panelWidthH${panelPaneCount()}` : PANEL_WIDTH_KEY; }
function panelWidthWanted() { const n = panelPaneCount(); return n * PANE_PREF_W + (n - 1) * 9 + 2; }
function savedPanelWidth() {
  const fallback = panelHorizontal() ? panelWidthWanted() : PANEL_WIDTH_DEFAULT;
  try { const v = Number(localStorage.getItem(panelWidthKey())); return v > 0 ? v : fallback; } catch { return fallback; }
}
applyPanelWidth(savedPanelWidth());
window.addEventListener('resize', () => applyPanelWidth(savedPanelWidth()));
const spResizeEl = document.getElementById('sp-resize');
spResizeEl.addEventListener('pointerdown', e => {
  e.preventDefault();
  spResizeEl.setPointerCapture(e.pointerId);
  document.body.classList.add('sp-resizing');
  const startX = e.clientX, startW = spEl.getBoundingClientRect().width;
  let w = startW;
  const move = ev => { w = clampPanelWidth(startW + (startX - ev.clientX)); applyPanelWidth(w); };
  const up = () => {
    spResizeEl.removeEventListener('pointermove', move);
    spResizeEl.removeEventListener('pointerup', up);
    spResizeEl.removeEventListener('pointercancel', up);
    document.body.classList.remove('sp-resizing');
    try { localStorage.setItem(panelWidthKey(), String(w)); } catch { /* 저장 안 돼도 이번 화면에서는 적용 */ }
  };
  spResizeEl.addEventListener('pointermove', move);
  spResizeEl.addEventListener('pointerup', up);
  spResizeEl.addEventListener('pointercancel', up);
});
spResizeEl.addEventListener('dblclick', () => {
  try { localStorage.removeItem(panelWidthKey()); } catch { /* 지울 게 없으면 그대로 */ }
  syncPanelWidth(); // 기본 너비로(좌우로 나눈 상태면 칸 수에 맞는 너비로)
});
spCollapseBtn.addEventListener('click', () => setPanelCollapsed(true));
spExpandBtn.addEventListener('click', () => setPanelCollapsed(false));
document.querySelectorAll('.tab-btn').forEach(b => b.addEventListener('click', () => setTimeout(() => { renderPanelChrome(); refreshPanelContent(true); }, 0)));
window.addEventListener('resize', () => renderPanelChrome());
setInterval(() => { if (!spEl.hidden) refreshPanelContent(false); }, 3000); // 보이는 모든 칸을 같은 주기로
// 팀장을 바꾸면 3초 주기를 기다리지 않고 바로 반영한다. selectedLeadId는 여러 곳에서 바뀌므로 바뀐 순간을 한 곳에서 지켜본다.
let panelSeenLeadId = selectedLeadId;
setInterval(() => {
  if (selectedLeadId === panelSeenLeadId) return;
  panelSeenLeadId = selectedLeadId;
  if (spEl.hidden) return;
  for (const p of visiblePanes()) {
    if (panelLayout.pins[p.idx]) continue; // 고정한 칸은 선택한 팀장이 바뀌어도 그대로
    const slot = paneSlot(p);
    if (!slot || (slot.mode !== 'auto' && slot.mode !== 'script')) continue;
    if (slot.mode === 'script' || slot.scope === 'selected') { p.lastKey = ''; refreshPane(p, true); } // 서버가 팀장별로 모아 주는 슬롯은 다시 불러온다
    else if (p.filter.current && p.content) { p.lastKey = ''; renderPaneBody(p, slot, p.content); } // 이미 가진 목록을 다시 거르기만 하면 된다
  }
}, 100);

// ---- 설정 화면(앱 설정 탭 > 오른쪽 패널) ----
const panelEnabledEl = document.getElementById('panel-enabled-input');
const panelMaxSplitEl = document.getElementById('panel-maxsplit-input');
panelMaxSplitEl.addEventListener('change', () => {
  panelMaxSplitEl.value = String(setPanelMaxSplit(panelMaxSplitEl.value));
  renderPanelChrome(); refreshPanelContent(true);
});
const panelScriptsEl = document.getElementById('panel-scripts-input');
const panelSlotListEl = document.getElementById('panel-slot-list');
const psName = document.getElementById('ps-name');
const psMode = document.getElementById('ps-mode');
const psPreset = document.getElementById('ps-preset');
const psScope = document.getElementById('ps-scope');
const psLeadInstruction = document.getElementById('ps-lead-instruction');
const psAiInstruction = document.getElementById('ps-ai-instruction');
const psModel = document.getElementById('ps-model');
const psInclude = document.getElementById('ps-include');
const psAutoUpdate = document.getElementById('ps-auto-update');
const psCostHint = document.getElementById('ps-cost-hint');
const psSaveBtn = document.getElementById('ps-save-btn');
const psCancelBtn = document.getElementById('ps-cancel-btn');
const psStatus = document.getElementById('ps-status');
const psInterp = document.getElementById('ps-interp');
const psTimeout = document.getElementById('ps-timeout');
const psScript = document.getElementById('ps-script');
const psTestOut = document.getElementById('ps-test-out');
const psTestPreview = document.getElementById('ps-test-preview');
const psFormat = document.getElementById('ps-format');
const psAllowJs = document.getElementById('ps-allow-js');
const psJsWarn = document.getElementById('ps-js-warn');
// JavaScript 허용은 출력이 HTML일 때만 의미가 있다 — 아니면 끄고 막는다. 켜져 있으면 경고문을 보여 준다.
function updatePsJsUi() {
  const html = psFormat.value === 'html';
  psAllowJs.disabled = !html;
  if (!html) psAllowJs.checked = false;
  psJsWarn.hidden = !psAllowJs.checked;
}
function psJsOn() { return psFormat.value === 'html' && psAllowJs.checked; }
let psLastProblem = '';
function clearPsTest() { psTestOut.hidden = true; psTestOut.textContent = ''; psTestPreview.hidden = true; psTestPreview.innerHTML = ''; psLastProblem = ''; psLastRunScript = ''; }
let psEditingId = null;
let psHistory = []; // 이번 편집에서 AI에게 한 요청들(오래된 순) — "AI로 수정"에 같이 보낸다
let psPrev = null; // AI가 바꾸기 직전 상태 {script, history} — 되돌리기용
let psLastRunScript = ''; // 마지막 시험 실행을 한 스크립트 본문(그 결과가 지금 스크립트의 것인지 가려내는 용도)
let psFormGen = 0; // 폼이 다른 슬롯/새 슬롯으로 바뀔 때마다 올라간다 — AI 작업 중 폼이 바뀌면 늦게 온 결과를 버리기 위한 표시
const PS_DEFAULT_TIMEOUT_MS = 10000;
let psAiScript = ''; // AI가 마지막으로 채워 준 스크립트 — 사용자가 고치지 않고 저장하려 하면 확인을 한 번 더 묻는다
const PS_MODEL_NAMES = { haiku: 'Haiku', sonnet: 'Sonnet', opus: 'Opus', fable: 'Fable' };

function updatePsFormVisibility() {
  document.querySelectorAll('#panel-form .ps-group').forEach(g => g.classList.toggle('show', g.dataset.mode === psMode.value));
  // AI 슬롯은 모델을 따로 호출하므로 어떤 모델이든 추가 토큰이 든다 — 모델·자동 갱신과 상관없이 항상 보이게 한다.
  const price = { haiku: '호출당 거의 무료 수준', sonnet: '호출당 Haiku보다 많이 듭니다', opus: '호출당 약 2센트', fable: '호출당 약 0.2달러' }[psModel.value];
  const when = psAutoUpdate.checked
    ? '팀장이 일을 마칠 때마다 자동으로 호출됩니다(하루에 여러 번 마치면 그만큼 쌓입니다).'
    : '자동 갱신을 꺼 두었으니 패널의 ⟳ 버튼을 누를 때만 호출됩니다.';
  const big = psInclude.value !== 'none' ? ' "재료"에 목록 전체를 넣으면 호출마다 보내는 양도 늘어납니다.' : '';
  psCostHint.textContent = `⚠ 추가 토큰 사용: 갱신할 때마다 ${PS_MODEL_NAMES[psModel.value]}${psModel.value === 'sonnet' || psModel.value === 'fable' ? '을' : '를'} 따로 호출합니다(${price}). ${when}${big}`;
}
psMode.addEventListener('change', updatePsFormVisibility);
psModel.addEventListener('change', updatePsFormVisibility);
psInclude.addEventListener('change', updatePsFormVisibility);
psAutoUpdate.addEventListener('change', updatePsFormVisibility);
psFormat.addEventListener('change', updatePsJsUi);
psAllowJs.addEventListener('change', updatePsJsUi);

function renderPanelSettings() {
  panelEnabledEl.checked = !!panelConfig.enabled;
  panelMaxSplitEl.value = String(panelMaxSplit());
  panelScriptsEl.checked = !!panelConfig.scriptsAllowed;
  // 꺼져 있으면 "스크립트" 방식을 고를 수 없게 한다(백엔드도 저장·실행을 막는다)
  const scriptOpt = psMode.querySelector('option[value="script"]');
  if (scriptOpt) {
    if (!scriptOpt.dataset.label) scriptOpt.dataset.label = scriptOpt.textContent;
    scriptOpt.disabled = !panelConfig.scriptsAllowed;
    scriptOpt.textContent = panelConfig.scriptsAllowed ? scriptOpt.dataset.label : `${scriptOpt.dataset.label} (먼저 위의 "스크립트 슬롯 사용 허용"을 켜세요)`;
  }
  panelSlotListEl.innerHTML = (panelConfig.slots || []).map(s => {
    const extra = s.mode === 'ai' ? ` · ${PS_MODEL_NAMES[s.aiModel] || s.aiModel}${s.aiInclude === 'artifact-reports' ? ' · 보고서 목록 포함' : s.aiInclude === 'github-pr' ? ' · PR 목록 포함' : ''}${s.autoUpdate ? ' · 자동' : ''}` : s.mode === 'script' ? ` · ${{ node: 'Node.js', python: 'Python', shell: '셸' }[s.interpreter] || s.interpreter} · 제한 ${s.timeoutMs}ms · ${s.outputFormat === 'html' ? 'HTML 그래픽' : '마크다운'}${s.allowJs ? ' · JS 허용' : ''}` : s.mode === 'auto' ? ` · ${s.preset === 'github-pr' ? 'GitHub PR' : 'Artifact 보고서'}${s.scope === 'selected' ? ' · 선택한 팀장' : ''}` : '';
    return `<div class="skill-item ${s.enabled ? '' : 'off'}">
      <label><input type="checkbox" data-ps-toggle="${escapeHtml(s.id)}" ${s.enabled ? 'checked' : ''} /> ${escapeHtml(s.name)}</label>
      <span class="skill-desc">${escapeHtml(PANEL_MODE_LABELS[s.mode] || s.mode)}${escapeHtml(extra)}</span>
      <button data-ps-edit="${escapeHtml(s.id)}">수정</button>
      <button data-ps-del="${escapeHtml(s.id)}">삭제</button>
    </div>`;
  }).join('');
  updatePsFormVisibility();
}

function resetPsForm() {
  psEditingId = null; psFormGen++; psResetAiState();
  psName.value = ''; psMode.value = 'auto'; psPreset.value = 'artifact-reports'; psScope.value = 'all';
  psLeadInstruction.value = ''; psAiInstruction.value = ''; psModel.value = 'sonnet'; psInclude.value = 'none'; psAutoUpdate.checked = false;
  psInterp.value = 'node'; psTimeout.value = PS_DEFAULT_TIMEOUT_MS; psScript.value = ''; psFormat.value = 'markdown'; psAllowJs.checked = false; updatePsJsUi(); clearPsTest();
  psSaveBtn.textContent = '슬롯 추가'; psCancelBtn.hidden = true;
  updatePsFormVisibility();
}

function psInputFromForm(enabled) {
  const mode = psMode.value;
  return {
    id: psEditingId, name: psName.value, mode, scope: psScope.value, preset: psPreset.value,
    instruction: mode === 'lead' ? psLeadInstruction.value : mode === 'ai' ? psAiInstruction.value : '',
    autoUpdate: mode === 'ai' && psAutoUpdate.checked, aiModel: psModel.value, aiInclude: mode === 'ai' ? psInclude.value : 'none', enabled,
    interpreter: psInterp.value, script: mode === 'script' ? psScript.value : '', timeoutMs: Number(psTimeout.value) || PS_DEFAULT_TIMEOUT_MS,
    outputFormat: mode === 'script' ? psFormat.value : 'markdown',
    allowJs: mode === 'script' && psJsOn(),
  };
}

panelScriptsEl.addEventListener('change', async () => {
  const want = panelScriptsEl.checked;
  if (want && !confirm('스크립트 슬롯을 허용합니다.\n\n스크립트는 이 PC에서 내 계정 권한으로 실행되며, 파일을 지우거나 프로그램을 실행하거나 인터넷으로 보내는 것까지 가능합니다(앱이 가두지 않습니다). 모르는 사람에게 받은 코드나 읽어 보지 않은 AI 코드는 넣지 마세요.\n\n허용할까요?')) { panelScriptsEl.checked = false; return; }
  try { panelConfig = await window.api.setScriptsEnabled(want); renderPanelChrome(); renderPanelSettings(); refreshPanelContent(true); psStatus.textContent = want ? '스크립트 슬롯을 허용했습니다.' : '스크립트 슬롯을 껐습니다 — 이미 만든 스크립트는 실행되지 않습니다.'; }
  catch (err) { psStatus.textContent = errMsg(err); panelScriptsEl.checked = !want; }
});
panelEnabledEl.addEventListener('change', async () => {
  try { panelConfig = await window.api.setPanelEnabled(panelEnabledEl.checked); renderPanelChrome(); refreshPanelContent(true); psStatus.textContent = ''; }
  catch (err) { psStatus.textContent = errMsg(err); panelEnabledEl.checked = !panelEnabledEl.checked; }
});
psSaveBtn.addEventListener('click', async () => {
  psSaveBtn.disabled = true; psStatus.textContent = '저장하는 중...';
  try {
    const existing = psEditingId ? (panelConfig.slots || []).find(s => s.id === psEditingId) : null;
    const input = psInputFromForm(existing ? existing.enabled : true);
    // AI가 만든(또는 고친) 코드를 한 글자도 안 바꾼 채 저장하려는 경우, 저장하면 이 PC에서 사용자 권한으로 몇 초마다 실행된다는 점을 한 번 더 확인한다
    if (input.mode === 'script' && psAiScript && input.script === psAiScript) {
      if (!confirm('AI가 만든 스크립트를 수정하지 않은 채 저장합니다.\n\n저장하면 이 PC에서 내 계정 권한으로 몇 초마다 자동 실행됩니다(파일 삭제·프로그램 실행·외부 전송도 가능한 권한입니다).\n코드를 끝까지 읽어 보셨나요?')) throw new Error('저장을 취소했습니다. 코드를 읽어 본 뒤 다시 저장하세요.');
      psAiScript = '';
    }
    // 음수·소수 같은 값은 백엔드가 영어 기술 메시지로 거부하므로 여기서 먼저 알기 쉽게 알려 준다
    if (input.mode === 'script' && !(Number.isInteger(input.timeoutMs) && input.timeoutMs >= 500 && input.timeoutMs <= 600000)) throw new Error('제한 시간은 500~600000ms 사이의 정수로 입력하세요.');
    panelConfig = await window.api.savePanelSlot(input);
    resetPsForm(); renderPanelChrome(); renderPanelSettings(); resetPanelCache(); refreshPanelContent(true);
    psStatus.textContent = '저장했습니다.'; setTimeout(() => { psStatus.textContent = ''; }, 3000);
  } catch (err) { psStatus.textContent = errMsg(err); }
  finally { psSaveBtn.disabled = false; }
});
psCancelBtn.addEventListener('click', () => { resetPsForm(); psStatus.textContent = ''; });
panelSlotListEl.addEventListener('click', async e => {
  const edit = e.target.closest('[data-ps-edit]');
  if (edit) {
    const s = (panelConfig.slots || []).find(x => x.id === edit.dataset.psEdit);
    if (!s) return;
    psEditingId = s.id; psFormGen++; psResetAiState(); psName.value = s.name; psMode.value = s.mode; psPreset.value = s.preset; psScope.value = s.scope;
    psLeadInstruction.value = s.mode === 'lead' ? s.instruction : ''; psAiInstruction.value = s.mode === 'ai' ? s.instruction : '';
    psModel.value = s.aiModel; psInclude.value = s.aiInclude || 'none'; psAutoUpdate.checked = !!s.autoUpdate;
    psInterp.value = s.interpreter || 'node'; psTimeout.value = s.timeoutMs || PS_DEFAULT_TIMEOUT_MS; psScript.value = s.mode === 'script' ? s.script : ''; psFormat.value = s.outputFormat || 'markdown'; psAllowJs.checked = !!s.allowJs; updatePsJsUi(); clearPsTest();
    psSaveBtn.textContent = '수정 저장'; psCancelBtn.hidden = false; updatePsFormVisibility();
    psStatus.textContent = `"${s.name}" 수정 중`;
    return;
  }
  const del = e.target.closest('[data-ps-del]');
  if (del) {
    if (!del.classList.contains('confirm')) {
      del.classList.add('confirm'); del.textContent = '정말 삭제';
      setTimeout(() => { del.classList.remove('confirm'); del.textContent = '삭제'; }, 3000);
      return;
    }
    try { panelConfig = await window.api.deletePanelSlot(del.dataset.psDel); renderPanelChrome(); renderPanelSettings(); psStatus.textContent = '삭제했습니다.'; }
    catch (err) { psStatus.textContent = errMsg(err); }
  }
});
panelSlotListEl.addEventListener('change', async e => {
  const t = e.target.closest('[data-ps-toggle]');
  if (!t) return;
  const s = (panelConfig.slots || []).find(x => x.id === t.dataset.psToggle);
  if (!s) return;
  try {
    panelConfig = await window.api.savePanelSlot({ id: s.id, name: s.name, mode: s.mode, scope: s.scope, preset: s.preset, instruction: s.instruction, autoUpdate: s.autoUpdate, aiModel: s.aiModel, aiInclude: s.aiInclude || 'none', interpreter: s.interpreter || 'node', script: s.script || '', timeoutMs: s.timeoutMs || PS_DEFAULT_TIMEOUT_MS, outputFormat: s.outputFormat || 'markdown', allowJs: !!s.allowJs, enabled: t.checked });
    renderPanelChrome(); renderPanelSettings(); resetPanelCache(); refreshPanelContent(true);
  } catch (err) { psStatus.textContent = errMsg(err); t.checked = !t.checked; }
});
// 스크립트 작성 안내 — 앱이 주는 정보 목록은 백엔드가 하나로 관리하고(AI 요청문에도 같은 글이 들어간다), 여기서는 가져와 보여 주기만 한다.
let psReferenceMd = '';
async function loadPsReference() {
  if (psReferenceMd) return;
  const body = document.getElementById('ps-ref-body');
  try { psReferenceMd = await window.api.getPanelScriptReference(); body.innerHTML = renderMarkdown(psReferenceMd); }
  catch (err) { body.textContent = `안내를 불러오지 못했습니다: ${errMsg(err)}`; }
}
document.getElementById('ps-ref').addEventListener('toggle', e => { if (e.target.open) loadPsReference(); });
document.getElementById('ps-ref-copy').addEventListener('click', async e => {
  const btn = e.currentTarget;
  await loadPsReference();
  try { await navigator.clipboard.writeText(psReferenceMd); btn.textContent = '복사했습니다'; }
  catch { btn.textContent = '복사 실패 — 아래 글을 직접 선택해 복사하세요'; document.getElementById('ps-ref').open = true; }
  setTimeout(() => { btn.textContent = '안내문 복사'; }, 2500);
});
const PS_EXAMPLE_GRAPH_JS = String.raw`// git 그래프(상호작용): 커밋을 클릭하면 변경 파일이 나오고, 파일마다 탐색기·VS Code로 열 수 있습니다. 워크트리 표는 열 머리를 눌러 정렬하고, 행(브랜치)을 누르면 위 그래프가 그 브랜치 기준으로 바뀝니다.
// 이 슬롯은 "출력: HTML"과 "JavaScript 허용"을 켜야 합니다(읽기만 하는 git 명령, 상태를 바꾸지 않습니다).
// 그래프는 데이터만 미리 넣고 화면 안에서 그립니다(출력이 200000자를 넘어 뒤쪽 스크립트·표가 잘리지 않도록).
const { execFileSync } = require('child_process');
const LIMIT = 40; // 그래프마다 그릴 커밋 수(많을수록 느려집니다)
const OUT_BUDGET = 160000; // 데이터(JSON) 최대 글자 수 — 넘으면 커밋별 변경 파일 수를 줄인다
const esc = s => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
const dir = process.env.CTM_LEAD_DIR;
if (!dir) { console.log('<p style="color:var(--text-soft)">작업 탭에서 팀장을 선택하세요.</p>'); process.exit(0); }
const git = (...a) => { try { return execFileSync('git', ['-c', 'core.quotePath=false', ...a], { cwd: dir, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], maxBuffer: 32 * 1024 * 1024 }); } catch { return null; } };
if ((git('rev-parse', '--is-inside-work-tree') || '').trim() !== 'true') { console.log('<p>git 저장소가 아닙니다: <code>' + esc(dir) + '</code></p>'); process.exit(0); }

const top = (git('rev-parse', '--show-toplevel') || dir).trim();

// 1) 워크트리 목록(그래프의 📁 표시와 브랜치별 그래프에 쓰므로 먼저 모은다)
const wts = []; let cur = null;
for (const l of (git('worktree', 'list', '--porcelain') || '').split('\n')) {
  if (l.startsWith('worktree ')) { cur = { path: l.slice(9), head: '', branch: '' }; wts.push(cur); }
  else if (cur && l.startsWith('HEAD ')) cur.head = l.slice(5);
  else if (cur && l.startsWith('branch ')) cur.branch = l.slice(7).replace('refs/heads/', '');
  else if (cur && l === 'detached') cur.branch = '(분리된 HEAD)';
}
const norm = p => String(p).replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();
wts.forEach((w, i) => {
  w.name = i === 0 ? '메인' : w.path.split(/[\\/]/).filter(Boolean).pop();
  w.mine = norm(w.path) === norm(dir);
  w.ts = /^[0-9a-f]{7,64}$/.test(w.head) ? (Number((git('log', '-1', '--format=%ct', w.head) || '0').trim()) || 0) : 0;
});

// 2) 그래프 데이터 만들기(rev가 없으면 모든 브랜치) — 레인 배치까지만 하고 그리기는 화면 안에서
const S = '\x1f';
const files = {}; // sha → 변경 파일(상태 문자 M/A/D/R + 경로)
const info = {};  // sha → 커밋 정보

function buildGraph(rev) {
  const range = rev ? [rev] : ['--all'];
  const commits = (git('log', ...range, '--date-order', '-n', String(LIMIT), '--format=%H' + S + '%P' + S + '%D' + S + '%s' + S + '%cr' + S + '%an') || '')
    .split('\n').filter(Boolean).map(l => {
      const [sha, parents, refs, subject, when, author] = l.split(S);
      return { sha, parents: parents ? parents.split(' ') : [], refs: refs ? refs.split(', ').filter(Boolean) : [], subject, when, author };
    });
  if (!commits.length) return null;
  commits.forEach(c => { info[c.sha] = { short: c.sha.slice(0, 7), subject: c.subject, author: c.author, when: c.when }; });

  // 변경 파일(이미 모은 커밋은 건너뜀)
  {
    let fc = null;
    for (const l of (git('log', ...range, '--date-order', '-n', String(LIMIT), '--name-status', '--format=@@%H') || '').split('\n')) {
      if (l.startsWith('@@')) { const s = l.slice(2); fc = files[s] ? null : (files[s] = []); }
      else if (fc && l.trim() && fc.length < 60) { const parts = l.split('\t'); fc.push({ s: parts[0][0], p: parts[parts.length - 1] }); }
    }
  }

  // 레인 배치
  const idx = new Map(commits.map((c, i) => [c.sha, i]));
  const lanes = [];
  const edges = [];
  commits.forEach((c, i) => {
    let col = lanes.indexOf(c.sha);
    if (col === -1) { col = lanes.indexOf(null); if (col === -1) { col = lanes.length; lanes.push(null); } }
    c.row = i; c.col = col;
    lanes.forEach((s, k) => { if (s === c.sha && k !== col) lanes[k] = null; });
    lanes[col] = null;
    c.parents.forEach((p, n) => {
      let lane = lanes.indexOf(p);
      if (lane === -1) {
        lane = n === 0 ? col : lanes.indexOf(null);
        if (lane === -1) { lane = lanes.length; lanes.push(null); }
        lanes[lane] = p;
      }
      edges.push({ from: c, to: p, lane });
    });
  });

  // 압축된 형태: c = [sha, 레인, 병합여부, refs], e = [시작 행, 레인, 부모 행(-1이면 범위 밖)]
  return {
    n: commits.length,
    c: commits.map(c => [c.sha, c.col, c.parents.length > 1 ? 1 : 0, c.refs]),
    e: edges.map(e => [e.from.row, e.lane, idx.has(e.to) ? idx.get(e.to) : -1]),
  };
}

// 3) 그래프 목록: 전체 + 워크트리마다(같은 커밋을 가리키면 하나로 묶음)
const defs = [{ key: 'all', title: '전체 브랜치', rev: null }];
const byHead = new Map();
wts.forEach((w, i) => {
  w.g = null;
  if (!/^[0-9a-f]{7,64}$/.test(w.head)) return;
  if (byHead.has(w.head)) { w.g = byHead.get(w.head); return; }
  const key = 'w' + i;
  byHead.set(w.head, key);
  defs.push({ key, title: (w.branch || '(분리된 HEAD)') + ' · 📁 ' + w.name, rev: w.head });
  w.g = key;
});
const graphs = {};
for (const d of defs) { const g = buildGraph(d.rev); if (g) graphs[d.key] = Object.assign({ title: d.title }, g); }
if (!graphs.all) { console.log('<p>커밋이 없습니다.</p>'); process.exit(0); }
wts.forEach(w => { if (w.g && !graphs[w.g]) w.g = null; });

// 4) 화면 안 상호작용 코드(함수를 글자로 바꿔 넣는다 — 프레임 안에서만 실행된다)
function frameMain() {
  var data = JSON.parse(document.getElementById('data').textContent);
  var pane = document.getElementById('pane');
  var gbox = document.getElementById('graph');
  var sel = null;
  var curG = 'all';
  var ROW = 24, COL = 14, PAD = 10;
  var COLORS = ['#58a6ff', '#3fb950', '#d29922', '#f778ba', '#a371f7', '#39c5cf', '#ff7b72', '#8b949e'];
  function el(tag, cls, text) { var e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; }
  function esc(s) { return String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;'); }
  function badge(txt, style) { return '<span style="flex:none;border-radius:4px;padding:0 5px;font-size:10px;line-height:16px;' + style + '">' + esc(txt) + '</span>'; }
  function join(a, b) { return a.replace(/[\\/]+$/, '') + '/' + b; }
  function iconBtn(label, title, fn) { var b = el('button', 'ib', label); b.title = title; b.addEventListener('click', function (e) { e.stopPropagation(); fn(); }); return b; }
  function resetPane() { pane.textContent = ''; pane.appendChild(el('span', 'empty', '아래 그래프에서 커밋을 클릭하세요.')); }
  function show(sha) {
    var c = data.commits[sha];
    if (!c) return;
    pane.textContent = '';
    var h = el('div', 'ph');
    h.appendChild(el('code', '', c.short));
    h.appendChild(el('b', '', ' ' + c.subject));
    pane.appendChild(h);
    pane.appendChild(el('div', 'pm', c.author + ' · ' + c.when + ' · 변경 파일 ' + c.fn + '개' + (c.fn > c.files.length ? ' (' + c.files.length + '개만 표시)' : '')));
    c.files.forEach(function (f) {
      var full = join(data.top, f.p);
      var r = el('div', 'fr');
      r.appendChild(el('span', 'st st' + f.s, f.s));
      r.appendChild(el('span', 'fp', f.p));
      r.appendChild(iconBtn('📂', '탐색기에서 보기', function () { ctm.reveal(full); }));
      r.appendChild(iconBtn('✎', 'VS Code로 열기', function () { ctm.editor(full); }));
      pane.appendChild(r);
    });
  }
  // 그래프 그리기(선택한 그래프 하나만)
  function renderGraph(g) {
    var cs = g.c, es = g.e, maxLane = 0;
    cs.forEach(function (c) { if (c[1] > maxLane) maxLane = c[1]; });
    es.forEach(function (e) { if (e[1] > maxLane) maxLane = e[1]; });
    var GW = PAD * 2 + (maxLane + 1) * COL, H = cs.length * ROW;
    function X(l) { return PAD + l * COL; }
    function Y(r) { return ROW / 2 + r * ROW; }
    var lines = es.map(function (e) {
      var fr = e[0], lane = e[1], to = e[2], hasP = to >= 0;
      var xa = X(cs[fr][1]), ya = Y(fr), xl = X(lane);
      var yb = hasP ? Y(to) : H, xb = hasP ? X(cs[to][1]) : xl;
      var d = 'M' + xa + ' ' + ya, y = ya;
      if (xl !== xa) { d += ' C' + xa + ' ' + (ya + ROW * 0.6) + ' ' + xl + ' ' + (ya + ROW * 0.4) + ' ' + xl + ' ' + (ya + ROW); y = ya + ROW; }
      if (hasP && xl !== xb) {
        var yc = Math.max(y, yb - ROW);
        d += ' L' + xl + ' ' + yc + ' C' + xl + ' ' + (yc + ROW * 0.4) + ' ' + xb + ' ' + (yc + ROW * 0.6) + ' ' + xb + ' ' + yb;
      } else d += ' L' + xb + ' ' + yb;
      return '<path d="' + d + '" stroke="' + COLORS[lane % COLORS.length] + '" stroke-width="2" fill="none" stroke-linecap="round"' + (hasP ? '' : ' stroke-dasharray="2 3"') + '/>';
    }).join('');
    var dots = cs.map(function (c, i) {
      return '<circle cx="' + X(c[1]) + '" cy="' + Y(i) + '" r="4.5" fill="' + COLORS[c[1] % COLORS.length] + '" stroke="var(--bg)" stroke-width="1.5"/>' +
        (c[2] ? '<circle cx="' + X(c[1]) + '" cy="' + Y(i) + '" r="1.8" fill="var(--bg)"/>' : '');
    }).join('');
    var rows = cs.map(function (c) {
      var sha = c[0], info = data.commits[sha] || { subject: '', when: '' };
      var refs = c[3].map(function (r) {
        if (r.indexOf('tag: ') === 0) return badge('🏷 ' + r.slice(5), 'background:#d2992233;color:#d29922');
        if (r.indexOf('HEAD -> ') === 0) return badge('● ' + r.slice(8), 'background:var(--accent);color:var(--bg);font-weight:600');
        if (r === 'HEAD') return badge('HEAD', 'background:var(--border-2);color:var(--text)');
        if (r.indexOf('/') !== -1) return badge(r, 'border:1px solid var(--border-2);color:var(--text-soft)');
        return badge(r, 'background:#3fb95033;color:#3fb950');
      });
      var shown = refs.slice(0, 3).join('') + (refs.length > 3 ? badge('+' + (refs.length - 3), 'color:var(--text-soft)') : '');
      var here = data.wts.filter(function (w) { return w.sha === sha; }).map(function (w) {
        return badge('📁 ' + w.name + (w.mine ? ' ◀ 여기' : ''), 'border:1px dashed var(--accent);color:var(--accent)' + (w.mine ? ';font-weight:600' : ''));
      }).join('');
      return '<div class="row" data-sha="' + sha + '" style="display:flex;align-items:center;gap:5px;height:' + ROW + 'px;font-size:11px;white-space:nowrap;cursor:pointer">' + here + shown +
        '<span style="flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis">' + esc(info.subject) + '</span>' +
        '<span style="flex:none;color:var(--text-soft);font-size:10px">' + esc(info.when) + '</span></div>';
    }).join('');
    gbox.style.paddingLeft = GW + 'px';
    gbox.innerHTML = '<svg width="' + GW + '" height="' + H + '" viewBox="0 0 ' + GW + ' ' + H + '" style="position:absolute;left:0;top:0;pointer-events:none">' + lines + dots + '</svg>' + rows;
    Array.prototype.forEach.call(gbox.querySelectorAll('.row'), function (r) {
      r.addEventListener('click', function () {
        if (sel) sel.classList.remove('sel');
        sel = r; r.classList.add('sel');
        show(r.getAttribute('data-sha'));
      });
    });
  }
  // 그래프 전환(워크트리 표의 행을 누르거나 '전체 보기')
  var gtitle = document.getElementById('gtitle');
  var gall = document.getElementById('gall');
  function setGraph(g) {
    if (!data.graphs[g]) return;
    curG = g;
    sel = null;
    renderGraph(data.graphs[g]);
    gtitle.textContent = '그래프: ' + data.graphs[g].title + ' · 커밋 ' + data.graphs[g].n + '개';
    gall.style.display = g === 'all' ? 'none' : '';
    resetPane();
    draw();
  }
  gall.addEventListener('click', function () { setGraph('all'); });
  // 워크트리 표(열 머리를 누르면 정렬, 행을 누르면 그 브랜치 그래프)
  var cols = [['name', '이름'], ['branch', '브랜치'], ['head', '커밋'], ['ts', '마지막 커밋']];
  var sortKey = 'ts', dir = -1;
  var wrap = document.getElementById('wt');
  function ago(ts) { if (!ts) return '-'; var s = Math.max(0, Date.now() / 1000 - ts); return s < 3600 ? Math.floor(s / 60) + '분 전' : s < 86400 ? Math.floor(s / 3600) + '시간 전' : Math.floor(s / 86400) + '일 전'; }
  function draw() {
    var list = data.wts.slice().sort(function (a, b) { var x = a[sortKey], y = b[sortKey]; return (x < y ? -1 : x > y ? 1 : 0) * dir; });
    wrap.textContent = '';
    var t = el('table', 'wtt'); var hr = el('tr');
    cols.forEach(function (c) {
      var th = el('th', 'sortable', c[1] + (sortKey === c[0] ? (dir > 0 ? ' ▲' : ' ▼') : ''));
      th.addEventListener('click', function () { if (sortKey === c[0]) dir = -dir; else { sortKey = c[0]; dir = c[0] === 'ts' ? -1 : 1; } draw(); });
      hr.appendChild(th);
    });
    hr.appendChild(el('th', '', ''));
    t.appendChild(hr);
    list.forEach(function (w) {
      var tr = el('tr', w.g ? ('pick' + (w.g === curG ? ' on' : '')) : '');
      if (w.g) { tr.title = '눌러서 위 그래프를 이 브랜치 기준으로 보기'; tr.addEventListener('click', function () { setGraph(w.g); }); }
      tr.appendChild(el('td', '', w.name + (w.mine ? ' ◀' : '')));
      tr.appendChild(el('td', w.g ? 'blink' : '', w.branch || '-'));
      tr.appendChild(el('td', 'mono', w.head));
      tr.appendChild(el('td', '', ago(w.ts)));
      var td = el('td'); td.appendChild(iconBtn('📂', '탐색기에서 이 워크트리 폴더 보기', function () { ctm.reveal(w.path); })); tr.appendChild(td);
      t.appendChild(tr);
    });
    wrap.appendChild(t);
  }
  setGraph('all');
}

// 5) 데이터 묶기 — 출력 한도(200000자)를 넘지 않도록 변경 파일 수를 단계적으로 줄인다
function makeJson(fileCap, onlyAll) {
  const gs = {};
  for (const [k, g] of Object.entries(graphs)) { if (!onlyAll || k === 'all') gs[k] = g; }
  const used = new Set();
  Object.values(gs).forEach(g => g.c.forEach(c => used.add(c[0])));
  const commitData = {};
  used.forEach(sha => {
    const f = files[sha] || [];
    commitData[sha] = Object.assign({}, info[sha], { files: f.slice(0, fileCap), fn: f.length });
  });
  const DATA = {
    top,
    commits: commitData,
    graphs: gs,
    wts: wts.map(w => ({ name: w.name, path: w.path, branch: w.branch, head: w.head.slice(0, 7), sha: w.head, ts: w.ts, mine: w.mine, g: w.g && gs[w.g] ? w.g : null })),
  };
  return JSON.stringify(DATA).replace(/</g, '\\u003c');
}
let json = null;
for (const onlyAll of [false, true]) {
  for (const cap of [60, 30, 15, 5, 0]) { json = makeJson(cap, onlyAll); if (json.length <= OUT_BUDGET) break; }
  if (json.length <= OUT_BUDGET) break;
}

const css = '.row:hover{background:var(--surface-2)}.row.sel{background:var(--surface-2);box-shadow:inset 2px 0 0 var(--accent)}'
  + '#pane{border:1px solid var(--border);border-radius:6px;padding:6px 8px;margin:6px 0;height:150px;overflow:auto;font-size:11px;background:var(--surface-2)}'
  + '#pane .ph code{color:var(--accent)}#pane .pm{color:var(--text-soft);margin:2px 0 6px}#pane .empty{color:var(--text-soft)}'
  + '.fr{display:flex;gap:6px;align-items:center;padding:1px 0}.fp{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}'
  + '.st{flex:none;width:14px;text-align:center;font-weight:700}.stM{color:#d29922}.stA{color:#3fb950}.stD{color:#f85149}.stR{color:#a371f7}'
  + '.ib{flex:none;background:transparent;border:1px solid var(--border-2);color:var(--text);border-radius:4px;cursor:pointer;font-size:11px;padding:0 4px;line-height:16px}.ib:hover{border-color:var(--accent)}'
  + '.wtt{width:100%;font-size:11px}.wtt th,.wtt td{border-bottom:1px solid var(--border);padding:3px 4px;text-align:left}.wtt th.sortable{cursor:pointer;color:var(--text-soft)}.wtt th.sortable:hover{color:var(--accent)}.mono{font-family:Consolas,monospace}'
  + '.wtt tr.pick{cursor:pointer}.wtt tr.pick:hover td{background:var(--surface-2)}.wtt tr.on td{background:var(--surface-2)}.wtt tr.on td:first-child{box-shadow:inset 2px 0 0 var(--accent)}'
  + '.blink{color:var(--accent);text-decoration:underline dotted}'
  + '#gbar{display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin:2px 0 4px;font-size:11px}#gtitle{min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}';

console.log('<style>' + css + '</style>');
console.log('<div style="font-size:11px;color:var(--text-soft);margin-bottom:4px">' + esc(process.env.CTM_LEAD_LABEL || '팀장') + ' · 최근 커밋 ' + graphs.all.n + '개 · 워크트리 ' + wts.length + '개 · 커밋을 클릭하면 변경 파일이 나옵니다</div>');
console.log('<div id="pane"><span class="empty">아래 그래프에서 커밋을 클릭하세요.</span></div>');
console.log('<div id="gbar"><b id="gtitle">그래프: ' + esc(graphs.all.title) + ' · 커밋 ' + graphs.all.n + '개</b><button id="gall" class="ib" style="display:none">전체 보기</button></div>');
console.log('<div id="graph" class="graph" style="position:relative"><span style="color:var(--text-soft)">그래프를 그리는 중… (보이지 않으면 이 슬롯의 "JavaScript 허용"을 켜세요)</span></div>');
console.log('<div style="margin:10px 0 4px;font-weight:600">워크트리 ' + wts.length + '개 <span style="font-weight:400;color:var(--text-soft);font-size:10px">(열 머리를 누르면 정렬 · 행을 누르면 위 그래프가 그 브랜치로 바뀜)</span></div>');
console.log('<div id="wt"></div>');
console.log('<script type="application/json" id="data">' + json + '</script>');
console.log('<script>(' + frameMain.toString() + ')()</script>');
`;
// 두 번째 예제: 팀장(설계) 저장소와 허용한 팀원(구현) 저장소를 탭으로 골라 보는 git 그래프(팀원 저장소가 먼저·기본 선택).
const PS_EXAMPLE_GRAPH_TEAM_JS = String.raw`// git 그래프(팀장+팀원 · 질의 방식): 처음에는 가벼운 정보(저장소별 전체 브랜치 목록과 "전체 브랜치" 그래프)만 그리고, 브랜치를 누르면 그 브랜치의 그래프를 화면이 이 스크립트를 다시 불러(ctm.call) 받아 옵니다.
// 화면 구성: 맨 위(저장소 탭·그래프 제목줄·커밋 설명 박스)는 고정되고, 그 아래의 그래프와 브랜치 목록만 스크롤됩니다(패널이 알려 주는 보이는 높이 ctm.onViewport에 맞춤). 커밋 설명 박스는 접을 수 있습니다.
// 위쪽 탭에서 팀장 저장소(설계)와 허용한 팀원 저장소(구현)를 고르고, 아래 "브랜치" 목록(검색 가능)이나 "워크트리" 표의 행을 누르면 그래프가 그 브랜치 기준으로 바뀝니다. "더 보기"로 더 옛날 커밋까지, "↻"로 최신 상태로 다시 불러옵니다.
// 커밋을 누르면 그 커밋의 변경 내용이 그래프 아래에 바로 열립니다: 첫 파일의 전체 내용(바뀐 줄은 색으로)을 보여 주고, 커밋 설명 칸의 파일 줄을 누르면 그 파일로 바뀝니다. 탭으로 "전체/변경만"(마크다운은 "렌더링"도)을 고르고, ⤢로 변경 내용을 크게 볼 수 있습니다.
// 이 슬롯은 "출력: HTML"과 "JavaScript 허용"을 켜야 합니다(읽기만 하는 git 명령, 상태를 바꾸지 않습니다).
// 동작 방식: 환경 변수 CTM_REQUEST가 비어 있으면 페이지 전체를 출력하고, 채워져 있으면(화면이 ctm.call로 부른 것) 요청에 맞는 데이터만 JSON으로 출력합니다.
// 캐시: 커밋 하나의 내용(변경 파일)은 해시가 같으면 영원히 같으므로 임시 폴더에 기억하고, 브랜치 목록·브랜치 끝 커밋처럼 바뀌는 것은 매번 새로 읽습니다.
const { execFile } = require('child_process');
const crypto = require('crypto');
const fs = require('fs');
const os = require('os');
const path = require('path');
const LIMIT = 100; // 처음 그리는 "전체 브랜치" 그래프의 커밋 수
const PAGE = 100; // "더 보기" 한 번에 늘어나는 커밋 수
const MAX_LIMIT = 2000; // 요청 한 번에 가져올 최대 커밋 수
const FILE_CAP = 60; // 커밋당 변경 파일 최대 표시 수
const OUT_BUDGET = 900000; // 데이터(JSON) 최대 글자 수 — 넘으면 변경 파일 수를 줄인다(HTML 출력 한도 1000000자 안쪽)
const esc = s => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
const REQ = process.env.CTM_REQUEST || '';
const dir = process.env.CTM_LEAD_DIR;
if (!dir) {
  console.log(REQ ? JSON.stringify({ ok: false, error: '작업 탭에서 팀장을 선택하세요.' }) : '<p style="color:var(--text-soft)">작업 탭에서 팀장을 선택하세요.</p>');
  process.exit(0);
}
const norm = p => String(p).replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();
const sid = x => String(x).slice(0, 12); // 커밋 id는 앞 12자만 쓴다(데이터 크기를 줄이려고 — 한 저장소 안에서 겹칠 일은 사실상 없다)

// git은 프로세스를 새로 띄우는 비용이 커서 순서대로 부르면 느리다 — 동시에 최대 8개까지 병렬로 부른다.
let running = 0; const waitq = [];
const take = () => new Promise(r => { if (running < 8) { running++; r(); } else waitq.push(r); });
const give = () => { const n = waitq.shift(); if (n) n(); else running--; };
const mkGit = cwd => async (...a) => {
  await take();
  try { return await new Promise(res => execFile('git', ['-c', 'core.quotePath=false', '--no-optional-locks', ...a], { cwd, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, windowsHide: true }, (e, out) => res(e ? null : out))); }
  finally { give(); }
};

// 커밋 하나의 변경 파일 목록은 만들어진 뒤로 절대 바뀌지 않는다 — 임시 폴더에 기억해 두면 다음부터는 새 커밋만 git에 묻는다.
const FCACHE_PATH = path.join(os.tmpdir(), 'ctm-git-graph-files.json');
const FCACHE_MAX = 8000;
let fcache = {}; let fcacheDirty = false;
try { const j = JSON.parse(fs.readFileSync(FCACHE_PATH, 'utf8')); if (j && typeof j === 'object' && !Array.isArray(j)) fcache = j; } catch { /* 처음이거나 깨졌으면 새로 시작 */ }
function saveFcache() {
  if (!fcacheDirty) return;
  try {
    const keys = Object.keys(fcache);
    if (keys.length > FCACHE_MAX) keys.slice(0, keys.length - FCACHE_MAX).forEach(k => { delete fcache[k]; });
    const tmp = FCACHE_PATH + '.' + process.pid + '.tmp';
    fs.writeFileSync(tmp, JSON.stringify(fcache)); fs.renameSync(tmp, FCACHE_PATH);
  } catch { /* 캐시를 못 써도 결과에는 영향 없다 */ }
}
async function ensureFiles(git, shas) {
  const need = shas.filter(s => !Object.prototype.hasOwnProperty.call(fcache, s));
  const chunks = [];
  for (let i = 0; i < need.length; i += 100) chunks.push(need.slice(i, i + 100));
  const outs = await Promise.all(chunks.map(c => git('log', '--no-walk', '--name-status', '--format=@@%H', ...c)));
  const got = {};
  for (const out of outs) {
    let fc = null;
    for (const l of (out || '').split('\n')) {
      if (l.startsWith('@@')) { const s = l.slice(2); fc = got[s] ? null : (got[s] = []); }
      else if (fc && l.trim() && fc.length < 60) { const parts = l.split('\t'); fc.push({ s: parts[0][0], p: parts[parts.length - 1] }); }
    }
  }
  for (const s of need) { if (got[s]) { fcache[s] = got[s]; fcacheDirty = true; } }
}

// 0) 이 팀장이 허용한 팀원 폴더(CTM_LEADS_FILE에서 읽기만 한다)
let members = [];
try {
  const leads = JSON.parse(fs.readFileSync(process.env.CTM_LEADS_FILE, 'utf8'));
  if (Array.isArray(leads)) {
    const me = leads.find(l => l && l.id && l.id === process.env.CTM_LEAD_ID)
      || leads.find(l => l && l.sessionId && l.sessionId === process.env.CTM_SESSION_ID)
      || leads.find(l => l && l.targetDir && norm(l.targetDir) === norm(dir));
    if (me && Array.isArray(me.approvedMembers)) members = me.approvedMembers.filter(p => typeof p === 'string' && p.trim());
  }
} catch { /* 목록을 못 읽으면 팀장 저장소만 보여 준다 */ }
{ const seen = new Set([norm(dir)]); members = members.filter(m => { const k = norm(m); if (seen.has(k)) return false; seen.add(k); return true; }); }
const memberSet = new Set(members.map(norm));
const candidates = members.map(m => ({ dir: m, role: '팀원' })).concat([{ dir: dir, role: '팀장' }]); // 화면이 요청할 수 있는 저장소는 이 목록뿐이다

// 팀장·서브에이전트가 실제로 파일을 고친 곳: 팀장은 자기 작업 폴더가 아니라 다른 저장소의 워크트리에서 일하기도 한다(팀원을 쓰지 않아도). 대화 기록(팀장 + 서브에이전트)에서
// Edit/Write 한 파일 경로를 모아 그 파일이 속한 git 저장소(워크트리) 폴더를 찾는다. 기록의 뒷부분만 읽고, git 저장소가 아니거나 앱 설정 폴더 안이면 건너뛴다. 읽기만 한다.
function editedPaths() {
  const sf = process.env.CTM_SESSION_FILE;
  const counts = new Map();
  if (!sf) return counts;
  const files = [{ f: sf, tail: 16 * 1024 * 1024 }];
  try { const sd = sf.replace(/\.jsonl$/i, '') + path.sep + 'subagents'; for (const f of fs.readdirSync(sd)) if (/\.jsonl$/i.test(f)) files.push({ f: path.join(sd, f), tail: 4 * 1024 * 1024 }); } catch { /* 서브에이전트 기록이 없으면 건너뜀 */ }
  for (const it of files) {
    let text = '';
    try {
      const fd = fs.openSync(it.f, 'r');
      try { const size = fs.fstatSync(fd).size; const len = Math.min(size, it.tail); const buf = Buffer.alloc(len); fs.readSync(fd, buf, 0, len, size - len); text = buf.toString('utf8'); } finally { fs.closeSync(fd); }
    } catch { continue; }
    for (const l of text.split('\n')) {
      if (l.indexOf('"tool_use"') === -1 || !/"name":"(Edit|Write|NotebookEdit)"/.test(l)) continue;
      let r; try { r = JSON.parse(l); } catch { continue; }
      const c = r && r.message && r.message.content;
      if (!Array.isArray(c)) continue;
      for (const b of c) {
        if (!b || b.type !== 'tool_use' || !/^(Edit|Write|NotebookEdit)$/.test(b.name)) continue;
        const fp = b.input && (b.input.file_path || b.input.notebook_path);
        if (typeof fp !== 'string' || !path.isAbsolute(fp)) continue;
        const d = path.dirname(fp);
        counts.set(d, (counts.get(d) || 0) + 1);
      }
    }
  }
  return counts;
}
async function editedTops() {
  const entries = Array.from(editedPaths().entries()).sort((a, b) => b[1] - a[1]).slice(0, 80);
  const home = process.env.CTM_CLAUDE_HOME ? String(process.env.CTM_CLAUDE_HOME).replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase() : null;
  const tops = new Map();
  await Promise.all(entries.map(async e => {
    let cur = e[0];
    if (home && cur.replace(/\\/g, '/').toLowerCase().indexOf(home + '/') === 0) return;
    for (let i = 0; i < 8 && cur && !fs.existsSync(cur); i++) cur = path.dirname(cur);
    if (!cur || !fs.existsSync(cur)) return;
    const out = await new Promise(res => execFile('git', ['-C', cur, 'rev-parse', '--show-toplevel'], { encoding: 'utf8', windowsHide: true, timeout: 15000 }, (err, o) => res(err ? null : o)));
    const top = (out || '').trim();
    if (!top) return;
    const k = top.replace(/\\/g, '/').toLowerCase();
    const prev = tops.get(k) || { dir: top, n: 0 };
    prev.n += e[1]; tops.set(k, prev);
  }));
  return Array.from(tops.values()).sort((a, b) => b.n - a.n).slice(0, 6).map(t => t.dir);
}

// 저장소 확인: 폴더가 있는지, git 저장소인지, 같은 저장소(워크트리 포함)의 공통 키
async function probe(d) {
  if (!fs.existsSync(d)) return { dir: d, err: '폴더가 없습니다' };
  const out = await mkGit(d)('rev-parse', '--is-inside-work-tree', '--git-common-dir', '--show-toplevel');
  const l = (out || '').split('\n').map(s => s.trim());
  if (l[0] !== 'true') return { dir: d, err: 'git 저장소가 아닙니다' };
  return { dir: d, key: l[1] ? norm(path.resolve(d, l[1])) : norm(d), top: l[2] || d };
}

// 모든 브랜치(로컬+원격)와 각 브랜치 끝 커밋 정보 — 가볍다(저장소당 수십 ms)
async function listRefs(git) {
  const out = await git('for-each-ref', '--format=%(refname)%1f%(objectname)%1f%(committerdate:unix)%1f%(authorname)%1f%(subject)', 'refs/heads', 'refs/remotes');
  const list = [];
  for (const l of (out || '').split('\n')) {
    if (!l) continue;
    const [full, sha, ts, author, subject] = l.split('\x1f');
    if (/^refs\/remotes\/[^/]+\/HEAD$/.test(full)) continue;
    list.push({ full, sha, ts: Number(ts) || 0, author: author || '', subject: subject || '', kind: full.indexOf('refs/heads/') === 0 ? 'l' : 'r', name: full.replace(/^refs\/(heads|remotes)\//, '') });
  }
  list.sort((a, b) => b.ts - a.ts);
  return list;
}
const compactRef = r => ({ n: r.name, f: r.full, k: r.kind, t: r.ts, a: r.author, s: r.subject.slice(0, 120) });

// 워크트리 목록(+마지막 커밋 시각)
async function listWorktrees(git, top) {
  const wts = []; let cur = null;
  for (const l of ((await git('worktree', 'list', '--porcelain')) || '').split('\n')) {
    if (l.startsWith('worktree ')) { cur = { path: l.slice(9), head: '', branch: '' }; wts.push(cur); }
    else if (cur && l.startsWith('HEAD ')) cur.head = l.slice(5);
    else if (cur && l.startsWith('branch ')) cur.branch = l.slice(7).replace('refs/heads/', '');
    else if (cur && l === 'detached') cur.branch = '(분리된 HEAD)';
  }
  const isSha = h => /^[0-9a-f]{7,64}$/.test(h);
  const heads = [...new Set(wts.map(w => w.head).filter(isSha))];
  const tsMap = new Map();
  if (heads.length) {
    const tsOut = await git('log', '--no-walk', '--format=%H\x1f%ct', ...heads);
    for (const l of (tsOut || '').split('\n')) { const p = l.split('\x1f'); if (p[0]) tsMap.set(p[0], Number(p[1]) || 0); }
  }
  return wts.map((w, i) => ({
    name: i === 0 ? '메인' : w.path.split(/[\\/]/).filter(Boolean).pop(),
    path: w.path, branch: w.branch, bf: (w.branch && w.branch.indexOf('(') !== 0) ? 'refs/heads/' + w.branch : '',
    head: w.head.slice(0, 7), hf: isSha(w.head) ? w.head : '', ts: tsMap.get(w.head) || 0,
    mine: norm(w.path) === norm(dir), member: memberSet.has(norm(w.path)),
  }));
}

// 그래프 하나: rev(전체 이름의 브랜치 또는 커밋 해시, null이면 모든 브랜치)에서 limit개의 커밋과 줄(lane) 배치. 변경 파일은 캐시를 거쳐 가져온다.
async function loadGraph(git, rev, limit, fileCap) {
  const S = '\x1f';
  const raw = await git('log', ...(rev ? [rev] : ['--all']), '--date-order', '-n', String(limit + 1), '--format=%H' + S + '%P' + S + '%D' + S + '%s' + S + '%ct' + S + '%an');
  let commits = (raw || '').split('\n').filter(Boolean).map(l => {
    const [sha, parents, refs, subject, ts, author] = l.split(S);
    return { sha, parents: parents ? parents.split(' ') : [], refs: refs ? refs.split(', ').filter(Boolean) : [], subject, ts: Number(ts) || 0, author };
  });
  const more = commits.length > limit;
  if (more) commits = commits.slice(0, limit);
  await ensureFiles(git, commits.map(c => c.sha));
  const idx = new Map(commits.map((c, i) => [c.sha, i]));
  const lanes = []; const edges = [];
  commits.forEach((c, i) => {
    let col = lanes.indexOf(c.sha);
    if (col === -1) { col = lanes.indexOf(null); if (col === -1) { col = lanes.length; lanes.push(null); } }
    c.row = i; c.col = col;
    lanes.forEach((s, k) => { if (s === c.sha && k !== col) lanes[k] = null; });
    lanes[col] = null;
    c.parents.forEach((p, n) => {
      let lane = lanes.indexOf(p);
      if (lane === -1) {
        lane = n === 0 ? col : lanes.indexOf(null);
        if (lane === -1) { lane = lanes.length; lanes.push(null); }
        lanes[lane] = p;
      }
      edges.push({ from: c, to: p, lane });
    });
  });
  const info = {};
  commits.forEach(c => { const f = fcache[c.sha] || []; info[sid(c.sha)] = { short: c.sha.slice(0, 7), subject: c.subject, author: c.author, ts: c.ts, files: f.slice(0, fileCap), fn: f.length }; });
  return {
    n: commits.length, more,
    c: commits.map(c => [sid(c.sha), c.col, c.parents.length > 1 ? 1 : 0, c.refs]),
    e: edges.map(e => [e.from.row, e.lane, idx.has(e.to) ? idx.get(e.to) : -1]),
    commits: info,
  };
}
// 응답이 너무 크면 변경 파일 수를 줄여 한도 안에 맞춘다
async function graphFit(git, rev, limit) {
  let out = null;
  for (const cap of [FILE_CAP, 30, 15, 8, 4, 0]) {
    out = await loadGraph(git, rev, limit, cap);
    if (JSON.stringify(out).length <= OUT_BUDGET) return Object.assign(out, { cap });
  }
  return Object.assign(out, { cap: 0 });
}
const refsFingerprint = refs => crypto.createHash('sha1').update(refs.map(r => r.full + ' ' + r.sha).join('\n')).digest('hex').slice(0, 12);

// ---------------------------------------------------------------------------------------------------
// 커밋 안 파일 하나의 변경 내용: 파일 전체 + 줄별 변경 표시(rows = [종류('+','-',' '), 옛 줄번호, 새 줄번호, 글자]). 마크다운은 렌더링용 원문(raw)도 준다.
// ---------------------------------------------------------------------------------------------------
const CF_MAX_BYTES = 400000; // 파일 하나에서 읽는 최대 크기(넘으면 앞부분만)
const CF_MAX_ROWS = 8000; // 파일 하나에서 보내는 최대 줄 수
function cfParseDiff(out) {
  const rows = []; let o = 0, n = 0, inHunk = false;
  for (const l of out.split('\n')) {
    const h = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(l);
    if (h) { o = Number(h[1]); n = Number(h[2]); inHunk = true; continue; }
    if (!inHunk || l.startsWith('\\')) continue; // 머리글, "\ No newline at end of file"
    const c = l[0];
    if (c === '+') rows.push(['+', 0, n++, l.slice(1)]);
    else if (c === '-') rows.push(['-', o++, 0, l.slice(1)]);
    else if (c === ' ') rows.push([' ', o++, n++, l.slice(1)]);
  }
  return rows;
}
function cfPlainRows(text, kind) {
  const lines = text.split('\n'); if (lines.length && lines[lines.length - 1] === '') lines.pop();
  return lines.map((tx, i) => kind === '-' ? ['-', i + 1, 0, tx] : kind === '+' ? ['+', 0, i + 1, tx] : [' ', i + 1, i + 1, tx]);
}
function cfValidRel(p) {
  if (typeof p !== 'string' || !p || p.length > 1000) return false;
  if (/^[\\/:]/.test(p) || /^[A-Za-z]:/.test(p) || p.indexOf('\0') !== -1 || p.indexOf('\n') !== -1) return false; // 절대 경로·git 경로 마법(:)·줄바꿈 금지
  return !p.split(/[\\/]/).some(seg => seg === '..');
}
async function commitFile(git, sha, rel, st) {
  const relG = rel.replace(/\\/g, '/');
  const parent = ((await git('rev-parse', '--verify', '--quiet', sha + '^')) || '').trim();
  const isMd = /\.(md|markdown)$/i.test(rel);
  let rows = [], raw = '', binary = false, truncated = false, status = ['M', 'A', 'D', 'R'].includes(st) ? st : 'M';
  const cut = text => { if (text.length > CF_MAX_BYTES) { truncated = true; return text.slice(0, CF_MAX_BYTES); } return text; };
  if (status === 'D') {
    const old = parent ? await git('show', parent + ':' + relG) : null;
    if (old === null) return { ok: false, error: '지운 파일의 이전 내용을 읽지 못했습니다' };
    if (old.indexOf('\0') !== -1) binary = true;
    else { raw = cut(old); rows = cfPlainRows(raw, '-'); }
  } else {
    const now = await git('show', sha + ':' + relG);
    if (now === null) return { ok: false, error: '이 커밋에서 그 파일을 읽지 못했습니다' };
    if (now.indexOf('\0') !== -1) binary = true;
    else {
      raw = cut(now);
      const d = parent ? await git('diff', '-U99999', '--no-color', '--no-ext-diff', sha + '^', sha, '--', relG) : await git('show', '-U99999', '--format=', '--no-color', '--no-ext-diff', sha, '--', relG);
      rows = d ? cfParseDiff(d) : [];
      if (!rows.length) rows = cfPlainRows(raw, status === 'A' || !parent ? '+' : ' '); // 내용이 같은 변경(권한 등)은 전체만 보여 준다
    }
  }
  if (rows.length > CF_MAX_ROWS) { rows = rows.slice(0, CF_MAX_ROWS); truncated = true; }
  return { ok: true, op: 'cfile', path: rel, status, binary, truncated, rows, raw: isMd && !binary ? raw : '' };
}

// ---------------------------------------------------------------------------------------------------
// 질의 방식: 화면이 ctm.call로 보낸 요청에 맞는 데이터만 JSON으로 낸다. 요청은 화면이 만든 믿을 수 없는 입력이라 허용 목록과 대조해서 쓴다.
// ---------------------------------------------------------------------------------------------------
async function answer(reqText) {
  let req;
  try { req = JSON.parse(reqText); } catch { return { ok: false, error: '요청을 읽을 수 없습니다' }; }
  if (!req || typeof req !== 'object') return { ok: false, error: '요청 형식이 올바르지 않습니다' };
  const hit = candidates.find(c => norm(c.dir) === norm(String(req.repo || ''))); // 허용된 저장소(팀장 폴더 + 허용한 팀원 폴더)만
  if (!hit) return { ok: false, error: '허용되지 않은 저장소입니다' };
  const p = await probe(hit.dir);
  if (p.err) return { ok: false, error: p.err };
  const git = mkGit(hit.dir);
  if (req.op === 'cfile') { // 커밋 하나 안의 파일 하나의 변경 내용 — 커밋은 16진수 id이고 그 저장소에 실제로 있어야 하며, 경로는 폴더 밖으로 나갈 수 없다
    const sha = String(req.sha || '');
    if (!/^[0-9a-f]{7,40}$/.test(sha) || (await git('cat-file', '-e', sha + '^{commit}')) === null) return { ok: false, error: '알 수 없는 커밋입니다' };
    if (!cfValidRel(req.path)) return { ok: false, error: '경로가 올바르지 않습니다' };
    const r = await commitFile(git, sha, String(req.path), String(req.st || 'M'));
    return r.ok ? Object.assign({ repo: hit.dir, sha }, r) : r;
  }
  const refs = await listRefs(git);
  if (req.op === 'refs') {
    const wts = await listWorktrees(git, p.top);
    return { ok: true, op: 'refs', repo: hit.dir, at: Date.now(), fp: refsFingerprint(refs), branches: refs.map(compactRef), wts };
  }
  if (req.op === 'graph') {
    const limit = Math.max(10, Math.min(MAX_LIMIT, parseInt(req.limit, 10) || LIMIT));
    let rev = null; let tip = '';
    if (req.rev) {
      const r = String(req.rev);
      const ref = refs.find(x => x.full === r); // 브랜치는 방금 읽은 목록의 전체 이름과 정확히 같을 때만
      if (ref) { rev = ref.full; tip = ref.sha; }
      else if (/^[0-9a-f]{7,40}$/.test(r) && (await git('cat-file', '-e', r + '^{commit}')) !== null) { rev = r; tip = r; }
      else return { ok: false, error: '알 수 없는 브랜치입니다(삭제됐거나 이름이 바뀌었을 수 있습니다). 목록을 새로고침하세요.' };
    } else tip = refsFingerprint(refs);
    const g = await graphFit(git, rev, limit);
    saveFcache();
    return Object.assign({ ok: true, op: 'graph', repo: hit.dir, rev: req.rev ? String(req.rev) : '', limit, tip, at: Date.now(), nb: refs.length }, g);
  }
  return { ok: false, error: '알 수 없는 요청입니다' };
}

// ---------------------------------------------------------------------------------------------------
// 페이지 방식: 저장소마다 전체 브랜치 목록·워크트리·"전체 브랜치" 그래프(최근 LIMIT개)만 담는다. 브랜치별 그래프는 누를 때 불러온다.
// ---------------------------------------------------------------------------------------------------
async function collectRepo(c, p) {
  const name0 = c.dir.split(/[\\/]/).filter(Boolean).pop() || c.dir;
  const role = c.roles.join('·') + (c.roles.length === 1 && c.roles[0] === '팀장' ? '(설계)' : '');
  if (p.err) return { name: name0, role, dir: c.dir, err: p.err, last: 0 };
  const git = mkGit(c.dir);
  const [refs, wts, g] = await Promise.all([listRefs(git), listWorktrees(git, p.top), graphFit(git, null, LIMIT)]);
  if (!g.n) return { name: name0, role, dir: c.dir, err: '커밋이 없습니다', last: 0 };
  const repoName = (wts[0] ? wts[0].path : p.top).split(/[\\/]/).filter(Boolean).pop() || name0;
  const last = Math.max(0, ...wts.map(w => w.ts), ...refs.slice(0, 1).map(r => r.ts));
  return { name: repoName, role, dir: c.dir, top: p.top, last, err: null, branches: refs.map(compactRef), wts, fp: refsFingerprint(refs), all: { n: g.n, more: g.more, c: g.c, e: g.e, tip: refsFingerprint(refs) }, commits: g.commits };
}

// 화면 안 상호작용 코드(함수를 글자로 바꿔 넣는다 — 프레임 안에서만 실행된다)
function frameMain() {
  var data = JSON.parse(document.getElementById('data').textContent);
  var pane = document.getElementById('pane');
  var gbox = document.getElementById('graph');
  var rbox = document.getElementById('repos');
  var gtitle = document.getElementById('gtitle');
  var gall = document.getElementById('gall');
  var gmore = document.getElementById('gmore');
  var gre = document.getElementById('gre');
  var gmeta = document.getElementById('gmeta');
  var btabs = document.getElementById('btabs');
  var scrollEl = document.getElementById('scroll');
  var appEl = document.getElementById('app');
  var ptoggle = document.getElementById('ptoggle');
  var paneOff = false, scrollTimer = null, pendingScroll = null;
  var below = document.getElementById('below');
  var detailEl = document.getElementById('detail'), dtool = document.getElementById('dtool'), dbody = document.getElementById('dbody');
  var SZ = { ph: 0, dh: 0, rh: 0 }; // 사용자가 끌어서 정한 높이(0이면 기본값): ph=커밋 설명 칸, dh=변경 내용 칸
  var DV = { sha: null, path: null, st: null, mode: 'full', cur: null, seq: 0, max: false, closed: false, want: null }; // 커밋 안 파일의 변경 내용 보기
  var R = null, curR = -1, curRev = '';
  var sel = null, selSha = null, restoring = false, busy = false, pendingSha = null;
  var tab = 'b', filterText = '', sortKey = 'ts', dir = -1;
  var ROW = 24, COL = 14, PAD = 10;
  var COLORS = ['#58a6ff', '#3fb950', '#d29922', '#f778ba', '#a371f7', '#39c5cf', '#ff7b72', '#8b949e'];
  function el(tag, cls, text) { var e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; }
  function esc(s) { return String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;'); }
  function badge(txt, style) { return '<span style="flex:none;border-radius:4px;padding:0 5px;font-size:10px;line-height:16px;' + style + '">' + esc(txt) + '</span>'; }
  function join(a, b) { return a.replace(/[\\/]+$/, '') + '/' + b; }
  function iconBtn(label, title, fn) { var b = el('button', 'ib', label); b.title = title; b.addEventListener('click', function (e) { e.stopPropagation(); fn(); }); return b; }
  function ago(ts) { if (!ts) return '-'; var s = Math.max(0, Date.now() / 1000 - ts); return s < 3600 ? Math.floor(s / 60) + '분 전' : s < 86400 ? Math.floor(s / 3600) + '시간 전' : Math.floor(s / 86400) + '일 전'; }
  function clock(ms) { var d = new Date(ms); function z(n) { return (n < 10 ? '0' : '') + n; } return z(d.getHours()) + ':' + z(d.getMinutes()) + ':' + z(d.getSeconds()); }
  function setMsg(text, isErr) { gmeta.textContent = text || ''; gmeta.className = 'meta' + (isErr ? ' err' : ''); }
  function call(req) {
    return window.ctm.call(req).then(function (text) { var r = JSON.parse(text); if (!r.ok) throw new Error(r.error || '요청 실패'); return r; });
  }
  // 패널이 다시 그려져도(다른 탭에 갔다 와도) 보던 저장소·브랜치·커밋·정렬·검색어를 되살린다 — 앱이 상태를 기억해 두었다가 돌려준다(ctm.getState/setState).
  function saveState() {
    if (restoring || !R || !window.ctm || !window.ctm.setState) return;
    try { window.ctm.setState({ repo: R.name + '|' + R.dir, rev: curRev, sha: selSha, sk: sortKey, sd: dir, tab: tab, q: filterText, pc: paneOff, sy: scrollEl.scrollTop, df: DV.path, dm: DV.mode, dc: DV.closed ? 1 : 0, dx: DV.max ? 1 : 0, ph: SZ.ph, dh: SZ.dh, rh: SZ.rh }); } catch (e) { /* 저장 못 해도 화면은 그대로 */ }
  }
  function setPane(off) {
    paneOff = !!off;
    pane.style.display = paneOff ? 'none' : '';
    ptoggle.textContent = paneOff ? '커밋 설명 ▸' : '커밋 설명 ▾';
    saveState();
  }
  ptoggle.addEventListener('click', function () { setPane(!paneOff); });
  // 스크롤 위치도 기억한다(너무 자주 저장하지 않게 잠깐 모아서)
  scrollEl.addEventListener('scroll', function () { clearTimeout(scrollTimer); scrollTimer = setTimeout(saveState, 400); });
  // 패널에서 보이는 높이(앱이 알려 준다)에 맞춰 스크롤 영역의 높이를 정한다 — 높이를 받기 전에는 기본 높이로 그려 둔다
  if (window.ctm && window.ctm.onViewport) {
    window.ctm.onViewport(function (h) {
      appEl.style.setProperty('--vh', Math.max(320, Math.min(2000, Math.floor(h))) + 'px');
      appEl.classList.toggle('compact', h < 520);
    });
  }
  // ---- 영역 크기 조절: 칸 사이의 가는 막대를 끌면 높이가 바뀐다(더블클릭하면 기본 크기) ----
  function applySizes() {
    pane.style.height = SZ.ph ? SZ.ph + 'px' : '';
    var rp = document.getElementById('repos'); rp.style.height = SZ.rh ? SZ.rh + 'px' : ''; rp.style.overflowY = SZ.rh ? 'auto' : ''; rp.style.alignContent = SZ.rh ? 'flex-start' : '';
    appEl.classList.toggle('dfix', !!SZ.dh);
    if (SZ.dh) { detailEl.style.flex = 'none'; detailEl.style.height = SZ.dh + 'px'; } else { detailEl.style.flex = ''; detailEl.style.height = ''; }
  }
  function bindSplitter(bar, which) {
    bar.addEventListener('pointerdown', function (e) {
      if (e.button !== 0) return;
      e.preventDefault();
      var y0 = e.clientY, startPane = pane.offsetHeight, startRepos = document.getElementById('repos').offsetHeight, startDet = detailEl.offsetHeight, total = appEl.clientHeight;
      try { bar.setPointerCapture(e.pointerId); } catch (x) { /* 캡처 실패해도 끌기는 동작 */ }
      bar.classList.add('drag');
      function move(ev) {
        var dy = ev.clientY - y0;
        if (which === 'r') { SZ.rh = Math.max(24, Math.min(Math.max(60, total - 260), Math.round(startRepos + dy))); }
        else if (which === 'p') { SZ.ph = Math.max(36, Math.min(Math.max(60, total - 220), Math.round(startPane + dy))); }
        else { SZ.dh = Math.max(60, Math.min(Math.max(80, total - document.getElementById('top').offsetHeight - 90), Math.round(startDet - dy))); }
        applySizes();
      }
      function up() { bar.classList.remove('drag'); bar.removeEventListener('pointermove', move); bar.removeEventListener('pointerup', up); bar.removeEventListener('pointercancel', up); saveState(); }
      bar.addEventListener('pointermove', move); bar.addEventListener('pointerup', up); bar.addEventListener('pointercancel', up);
    });
    bar.addEventListener('dblclick', function () { if (which === 'r') SZ.rh = 0; else if (which === 'p') SZ.ph = 0; else SZ.dh = 0; applySizes(); saveState(); });
  }
  function resetPane() { pane.textContent = ''; pane.appendChild(el('span', 'empty', '아래 그래프에서 커밋을 클릭하세요.')); closeDetail(true); }
  function show(sha) {
    var c = R.commits[sha];
    if (!c) return;
    if (paneOff) setPane(false); // 커밋을 눌렀는데 설명 박스가 접혀 있으면 펼친다
    pane.textContent = '';
    var h = el('div', 'ph');
    h.appendChild(el('code', '', c.short));
    h.appendChild(el('b', '', ' ' + c.subject));
    pane.appendChild(h);
    pane.appendChild(el('div', 'pm', R.name + ' · ' + c.author + ' · ' + ago(c.ts) + ' · 변경 파일 ' + c.fn + '개' + (c.fn > c.files.length ? ' (' + c.files.length + '개만 표시)' : '')));
    c.files.forEach(function (f) {
      var full = join(R.top, f.p);
      var r = el('div', 'fr');
      r.setAttribute('data-p', f.p);
      r.title = '눌러서 이 파일의 변경 내용 보기';
      r.appendChild(el('span', 'st st' + f.s, f.s));
      r.appendChild(el('span', 'fp', f.p));
      r.appendChild(iconBtn('📂', '탐색기에서 보기', function () { ctm.reveal(full); }));
      r.appendChild(iconBtn('✎', 'VS Code로 열기', function () { ctm.editor(full); }));
      r.addEventListener('click', function () { openFile(sha, f); });
      pane.appendChild(r);
    });
    // 커밋을 누르면 바로 변경 내용을 보여 준다: 저장해 둔 파일이 이 커밋에 있으면 그 파일을, 아니면 첫 파일을
    var want = DV.want; DV.want = null;
    var first = c.files.length ? c.files[0] : null;
    if (want && want.sha === sha) { for (var wi = 0; wi < c.files.length; wi++) if (c.files[wi].p === want.path) { first = c.files[wi]; break; } }
    if (!first) { showDetailMessage(sha, '이 커밋에는 보여 줄 변경 파일이 없습니다(병합 커밋 등).'); return; }
    if (want && want.sha === sha && want.closed) { DV.sha = sha; DV.closed = true; return; }
    openFile(sha, first, want && want.sha === sha ? want.mode : null);
  }

  // ---- 커밋 안 파일의 변경 내용: 그래프 아래에 파일 전체(바뀐 줄은 색으로)·변경만·마크다운 렌더링을 보여 준다 ----
  function isMd(p) { return /\.(md|markdown)$/i.test(p); }
  function openFile(sha, f, mode) {
    DV.sha = sha; DV.path = f.p; DV.st = f.s; DV.closed = false; DV.cur = null;
    DV.mode = mode || (isMd(f.p) ? 'md' : 'full');
    Array.prototype.forEach.call(pane.querySelectorAll('.fr'), function (r) { r.classList.toggle('on', r.getAttribute('data-p') === f.p); });
    detailEl.hidden = false; appEl.classList.add('dopen');
    renderDetailTool();
    dbody.textContent = ''; dbody.appendChild(el('div', 'empty', '불러오는 중…'));
    var mySeq = ++DV.seq, repo = R;
    call({ op: 'cfile', repo: repo.dir, sha: sha, path: f.p, st: f.s }).then(function (r) {
      if (mySeq !== DV.seq) return;
      DV.cur = r; renderDetailBody(); saveState();
    }, function (e) { if (mySeq !== DV.seq) return; dbody.textContent = ''; dbody.appendChild(el('div', 'meta err', '변경 내용을 불러오지 못했습니다: ' + e.message)); });
    saveState();
  }
  function showDetailMessage(sha, msg) {
    DV.sha = sha; DV.path = null; DV.cur = null; DV.closed = false; ++DV.seq;
    detailEl.hidden = false; appEl.classList.add('dopen');
    dtool.textContent = ''; var x = iconBtn('✕', '변경 내용 닫기', function () { closeDetail(false); }); dtool.appendChild(x);
    dbody.textContent = ''; dbody.appendChild(el('div', 'empty', msg));
  }
  function closeDetail(silent) {
    ++DV.seq; DV.cur = null; DV.path = null;
    detailEl.hidden = true; appEl.classList.remove('dopen', 'dmax'); DV.max = false;
    if (!silent) { DV.closed = true; saveState(); }
  }
  function renderDetailTool() {
    dtool.textContent = '';
    var nm = DV.path.replace(/\\/g, '/');
    var title = el('b', 'dtitle', nm.slice(nm.lastIndexOf('/') + 1)); title.title = nm; dtool.appendChild(title);
    dtool.appendChild(iconBtn('✎', 'VS Code로 열기', function () { ctm.editor(join(R.top, DV.path)); }));
    dtool.appendChild(iconBtn('📂', '탐색기에서 보기', function () { ctm.reveal(join(R.top, DV.path)); }));
    var mb = iconBtn(DV.max ? '⤡ 원래 크기' : '⤢ 크게', DV.max ? '그래프도 같이 보기(원래 크기로)' : '변경 내용을 크게 보기(그래프 숨김)', function () { DV.max = !DV.max; appEl.classList.toggle('dmax', DV.max); renderDetailTool(); saveState(); });
    if (DV.max) { mb.style.background = 'var(--accent)'; mb.style.color = '#fff'; } // 크게 보는 중이면 눈에 띄게 칠한다
    dtool.appendChild(mb);
    dtool.appendChild(iconBtn('✕', '변경 내용 닫기', function () { closeDetail(false); }));
    var tabs = el('div', 'chips');
    function tabBtn(mode, text, tip) { var b = el('button', 'chip' + (DV.mode === mode ? ' on' : ''), text); b.title = tip; b.addEventListener('click', function () { DV.mode = mode; renderDetailTool(); renderDetailBody(); saveState(); }); tabs.appendChild(b); }
    if (isMd(DV.path)) tabBtn('md', '렌더링', '서식이 적용된 모습');
    tabBtn('full', '전체(변경 표시)', '파일 전체를 보고 바뀐 줄은 색으로 표시');
    tabBtn('diff', '변경만', '바뀐 줄과 앞뒤 3줄만');
    var jump = el('button', 'chip', '다음 변경 ↓'); jump.title = '다음에 바뀐 곳으로 이동'; jump.addEventListener('click', nextChange); tabs.appendChild(jump);
    dtool.appendChild(tabs);
  }
  function nextChange() {
    var rows = dbody.querySelectorAll('tr.add, tr.del'); if (!rows.length) return;
    var top = dbody.getBoundingClientRect().top + 4, target = null;
    for (var i = 0; i < rows.length; i++) { if (rows[i].getBoundingClientRect().top > top + 24 && (i === 0 || rows[i - 1].nextElementSibling !== rows[i])) { target = rows[i]; break; } }
    if (!target) target = rows[0];
    dbody.scrollTop += target.getBoundingClientRect().top - top;
  }
  function codeTable(rows, onlyChanges) {
    var keep = null;
    if (onlyChanges) { keep = new Array(rows.length).fill(false); rows.forEach(function (r, i) { if (r[0] !== ' ') for (var k = Math.max(0, i - 3); k <= Math.min(rows.length - 1, i + 3); k++) keep[k] = true; }); }
    var table = el('table', 'code'); var tb = document.createElement('tbody'); table.appendChild(tb);
    var gap = false;
    rows.forEach(function (r, i) {
      if (keep && !keep[i]) { if (!gap) { var g = document.createElement('tr'); g.className = 'gap'; var gc = el('td', null, '⋯'); gc.colSpan = 3; g.appendChild(gc); tb.appendChild(g); gap = true; } return; }
      gap = false;
      var tr = document.createElement('tr'); tr.className = r[0] === '+' ? 'add' : r[0] === '-' ? 'del' : '';
      tr.appendChild(el('td', 'ln', r[0] === '-' ? '' : String(r[2])));
      tr.appendChild(el('td', 'mk', r[0] === ' ' ? '' : r[0]));
      tr.appendChild(el('td', 'tx', r[3] === '' ? ' ' : r[3]));
      tb.appendChild(tr);
    });
    return table;
  }
  function renderDetailBody() {
    dbody.textContent = '';
    var cur = DV.cur;
    if (!cur) { dbody.appendChild(el('div', 'empty', '불러오는 중…')); return; }
    if (cur.binary) { dbody.appendChild(el('div', 'empty', '이진 파일이라 내용을 보여 줄 수 없습니다.')); return; }
    if (cur.truncated) dbody.appendChild(el('div', 'meta err', '파일이 커서 앞부분만 보여 줍니다.'));
    if (DV.mode === 'md' && isMd(cur.path)) {
      var box = el('div', 'md', '렌더링하는 중…'); dbody.appendChild(box);
      var seq = DV.seq;
      window.ctm.renderMarkdown(cur.raw).then(function (html) {
        if (seq !== DV.seq) return;
        box.innerHTML = html;
        Array.prototype.forEach.call(box.querySelectorAll('a[data-url]'), function (a) { a.addEventListener('click', function (e) { e.preventDefault(); window.ctm.open(a.getAttribute('data-url')); }); });
      }, function (e) { box.textContent = '렌더링하지 못했습니다: ' + e.message; });
      if (cur.status === 'D') box.insertAdjacentHTML('beforebegin', '<div class="meta err">삭제된 파일입니다(지우기 전 내용).</div>');
      return;
    }
    dbody.appendChild(codeTable(cur.rows, DV.mode === 'diff'));
    if (!cur.rows.length) dbody.appendChild(el('div', 'empty', '빈 파일입니다.'));
  }
  // 그래프 그리기(보고 있는 그래프 하나만)
  function renderGraph(g) {
    var cs = g.c, es = g.e, maxLane = 0;
    cs.forEach(function (c) { if (c[1] > maxLane) maxLane = c[1]; });
    es.forEach(function (e) { if (e[1] > maxLane) maxLane = e[1]; });
    var GW = PAD * 2 + (maxLane + 1) * COL, H = cs.length * ROW;
    function X(l) { return PAD + l * COL; }
    function Y(r) { return ROW / 2 + r * ROW; }
    var lines = es.map(function (e) {
      var fr = e[0], lane = e[1], to = e[2], hasP = to >= 0;
      var xa = X(cs[fr][1]), ya = Y(fr), xl = X(lane);
      var yb = hasP ? Y(to) : H, xb = hasP ? X(cs[to][1]) : xl;
      var d = 'M' + xa + ' ' + ya, y = ya;
      if (xl !== xa) { d += ' C' + xa + ' ' + (ya + ROW * 0.6) + ' ' + xl + ' ' + (ya + ROW * 0.4) + ' ' + xl + ' ' + (ya + ROW); y = ya + ROW; }
      if (hasP && xl !== xb) {
        var yc = Math.max(y, yb - ROW);
        d += ' L' + xl + ' ' + yc + ' C' + xl + ' ' + (yc + ROW * 0.4) + ' ' + xb + ' ' + (yc + ROW * 0.6) + ' ' + xb + ' ' + yb;
      } else d += ' L' + xb + ' ' + yb;
      return '<path d="' + d + '" stroke="' + COLORS[lane % COLORS.length] + '" stroke-width="2" fill="none" stroke-linecap="round"' + (hasP ? '' : ' stroke-dasharray="2 3"') + '/>';
    }).join('');
    var dots = cs.map(function (c, i) {
      return '<circle cx="' + X(c[1]) + '" cy="' + Y(i) + '" r="4.5" fill="' + COLORS[c[1] % COLORS.length] + '" stroke="var(--bg)" stroke-width="1.5"/>' +
        (c[2] ? '<circle cx="' + X(c[1]) + '" cy="' + Y(i) + '" r="1.8" fill="var(--bg)"/>' : '');
    }).join('');
    var rows = cs.map(function (c) {
      var sha = c[0], info = R.commits[sha] || { subject: '', ts: 0 };
      var refs = c[3].map(function (r) {
        if (r.indexOf('tag: ') === 0) return badge('🏷 ' + r.slice(5), 'background:#d2992233;color:#d29922');
        if (r.indexOf('HEAD -> ') === 0) return badge('● ' + r.slice(8), 'background:var(--accent);color:var(--bg);font-weight:600');
        if (r === 'HEAD') return badge('HEAD', 'background:var(--border-2);color:var(--text)');
        if (r.indexOf('/') !== -1) return badge(r, 'border:1px solid var(--border-2);color:var(--text-soft)');
        return badge(r, 'background:#3fb95033;color:#3fb950');
      });
      var shown = refs.slice(0, 3).join('') + (refs.length > 3 ? badge('+' + (refs.length - 3), 'color:var(--text-soft)') : '');
      var here = R.wts.filter(function (w) { return w.hf && w.hf.slice(0, 12) === sha; }).map(function (w) {
        var tag = w.mine ? ' ◀ 여기' : w.member ? ' ◀ 팀원' : '';
        return badge('📁 ' + w.name + tag, 'border:1px dashed var(--accent);color:var(--accent)' + (tag ? ';font-weight:600' : ''));
      }).join('');
      return '<div class="row" data-sha="' + sha + '" style="display:flex;align-items:center;gap:5px;height:' + ROW + 'px;font-size:11px;white-space:nowrap;cursor:pointer">' + here + shown +
        '<span style="flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis">' + esc(info.subject) + '</span>' +
        '<span style="flex:none;color:var(--text-soft);font-size:10px">' + esc(ago(info.ts)) + '</span></div>';
    }).join('');
    gbox.style.paddingLeft = GW + 'px';
    gbox.innerHTML = '<svg width="' + GW + '" height="' + H + '" viewBox="0 0 ' + GW + ' ' + H + '" style="position:absolute;left:0;top:0;pointer-events:none">' + lines + dots + '</svg>' + rows;
    Array.prototype.forEach.call(gbox.querySelectorAll('.row'), function (r) {
      r.addEventListener('click', function () {
        if (sel) sel.classList.remove('sel');
        sel = r; r.classList.add('sel');
        selSha = r.getAttribute('data-sha'); saveState();
        show(r.getAttribute('data-sha'));
      });
    });
  }
  function branchName(rev) {
    if (!rev) return '전체 브랜치';
    for (var i = 0; i < R.branches.length; i++) if (R.branches[i].f === rev) return R.branches[i].n;
    return rev.slice(0, 7);
  }
  function setButtons() {
    var v = R && R.views ? R.views[curRev] : null;
    gall.style.display = curRev ? '' : 'none';
    gmore.style.display = v && v.more ? '' : 'none';
    gmore.disabled = gre.disabled = gall.disabled = busy;
  }
  // 보고 있는 그래프를 그린다(이미 불러온 것은 그대로, 없으면 showView가 먼저 불러온다)
  function renderView(keepScroll) {
    var v = R.views[curRev];
    if (!v) return;
    var y = scrollEl.scrollTop;
    sel = null; selSha = null;
    renderGraph(v);
    scrollEl.scrollTop = keepScroll ? y : 0;
    gtitle.textContent = '그래프: ' + branchName(curRev) + ' · 커밋 ' + v.n + (v.more ? '개 이상' : '개');
    resetPane();
    setButtons();
    renderBelow();
    saveState();
  }
  // 브랜치(전체 이름) 또는 '' (전체)의 그래프를 보여 준다. 처음 보는 것은 앱을 거쳐 스크립트에 요청해서 가져온다.
  function showView(rev) {
    if (busy || !R || R.err) return;
    if (R.views[rev]) { curRev = rev; setMsg('불러온 시각 ' + clock(R.views[rev].at) + ' (↻ 로 최신 상태 확인)'); renderView(); return; }
    loadView(rev, data.limit, false);
  }
  function loadView(rev, limit, isReload) {
    if (busy || !R || R.err) return;
    var repo = R, prev = repo.views[rev] || null;
    busy = true; setMsg('불러오는 중…'); setButtons();
    call({ op: 'graph', repo: repo.dir, rev: rev, limit: limit }).then(function (r) {
      Object.keys(r.commits).forEach(function (k) { repo.commits[k] = r.commits[k]; });
      repo.views[rev] = { n: r.n, more: r.more, c: r.c, e: r.e, tip: r.tip, at: r.at, limit: r.limit };
      busy = false;
      if (R !== repo) return; // 그 사이 다른 저장소로 옮겼다 — 결과만 저장해 둔다
      curRev = rev;
      var note = '';
      if (isReload && prev) note = prev.tip !== r.tip ? ' · 새 커밋이 있어 갱신했습니다' : ' · 바뀐 것이 없습니다';
      setMsg('불러온 시각 ' + clock(r.at) + note);
      renderView(isReload && !!prev);
      if (pendingScroll !== null) { scrollEl.scrollTop = pendingScroll; pendingScroll = null; }
      if (pendingSha) { var row = gbox.querySelector('.row[data-sha="' + pendingSha + '"]'); pendingSha = null; if (row) row.click(); }
    }, function (e) { busy = false; setMsg('⚠ ' + e.message, true); setButtons(); });
  }
  gall.addEventListener('click', function () { showView(''); });
  gmore.addEventListener('click', function () { var v = R.views[curRev]; if (v) loadView(curRev, Math.min(v.limit + data.page, data.maxLimit), true); });
  gre.addEventListener('click', function () { var v = R.views[curRev]; loadView(curRev, v ? v.limit : data.limit, true); });
  // 저장소 탭(팀원 구현 저장소 / 팀장 설계 저장소)
  function drawTabs() {
    rbox.textContent = '';
    data.repos.forEach(function (r, i) {
      var b = el('button', 'rt' + (i === curR ? ' on' : '') + (r.err ? ' bad' : ''));
      b.title = r.dir;
      var isMember = r.role.indexOf('팀원') !== -1;
      b.appendChild(el('span', 'rr ' + (isMember ? 'rm' : 'rl'), r.role));
      b.appendChild(el('span', '', ' ' + r.name));
      b.appendChild(el('span', 'ra', r.err ? ' · ' + r.err : ' · ' + ago(r.last)));
      b.addEventListener('click', function () { if (!busy) setRepo(i); });
      rbox.appendChild(b);
    });
  }
  function setRepo(i) {
    curR = i; R = data.repos[i];
    drawTabs();
    if (R.err) {
      gbox.style.paddingLeft = '0'; gbox.textContent = '';
      gbox.appendChild(el('span', 'empty', R.err + ': ' + R.dir));
      gtitle.textContent = R.role + ' · ' + R.name;
      gall.style.display = gmore.style.display = 'none';
      btabs.textContent = ''; below.textContent = ''; setMsg('');
      resetPane();
      return;
    }
    if (!R.views) { R.views = { '': { n: R.all.n, more: R.all.more, c: R.all.c, e: R.all.e, tip: R.all.tip, at: data.at, limit: data.limit } }; }
    curRev = ''; setMsg('');
    renderView();
  }
  // 아래 영역: 브랜치 목록(검색)과 워크트리 표
  function renderBelow() {
    btabs.textContent = '';
    [['b', '브랜치 ' + R.branches.length + '개'], ['w', '워크트리 ' + R.wts.length + '개']].forEach(function (t) {
      var b = el('button', 'rt' + (tab === t[0] ? ' on' : ''), t[1]);
      b.addEventListener('click', function () { tab = t[0]; renderBelow(); saveState(); });
      btabs.appendChild(b);
    });
    below.textContent = '';
    if (tab === 'b') renderBranches(); else renderWts();
  }
  function renderBranches() {
    var bar = el('div', 'bbar');
    var inp = el('input'); inp.type = 'text'; inp.placeholder = '브랜치 검색(이름·작성자·제목)'; inp.value = filterText;
    var rows = el('div');
    inp.addEventListener('input', function () { filterText = inp.value; fillBranchRows(rows); saveState(); });
    bar.appendChild(inp);
    var rf = el('button', 'ib', '↻ 목록 새로고침'); rf.title = '브랜치 목록과 워크트리를 다시 읽습니다(새 브랜치가 생겼는지 확인)';
    rf.addEventListener('click', function () {
      if (busy) return; var repo = R; busy = true; setMsg('브랜치 목록을 다시 읽는 중…'); setButtons();
      call({ op: 'refs', repo: repo.dir }).then(function (r) {
        busy = false; var n0 = repo.branches.length;
        repo.branches = r.branches; repo.wts = r.wts;
        var d = r.branches.length - n0;
        setMsg('목록을 ' + clock(r.at) + '에 다시 읽었습니다' + (d > 0 ? ' · 새 브랜치 ' + d + '개' : d < 0 ? ' · 브랜치 ' + (-d) + '개 사라짐' : ' · 브랜치 수는 같습니다'));
        setButtons(); if (R === repo) renderBelow();
      }, function (e) { busy = false; setMsg('⚠ ' + e.message, true); setButtons(); });
    });
    bar.appendChild(rf);
    below.appendChild(bar); below.appendChild(rows);
    fillBranchRows(rows);
  }
  function fillBranchRows(host) {
    var q = filterText.toLowerCase();
    var list = R.branches.filter(function (b) { return !q || (b.n + ' ' + b.a + ' ' + b.s).toLowerCase().indexOf(q) !== -1; });
    var MAXROWS = 300;
    host.textContent = '';
    var t = el('table', 'wtt'); var hr = el('tr');
    ['브랜치', '작성자', '마지막 커밋'].forEach(function (h) { hr.appendChild(el('th', '', h)); });
    t.appendChild(hr);
    list.slice(0, MAXROWS).forEach(function (b) {
      var tr = el('tr', 'pick' + (b.f === curRev ? ' on' : ''));
      tr.title = b.s + '\n눌러서 위 그래프를 이 브랜치 기준으로 보기';
      var td = el('td'); td.appendChild(el('span', 'kd ' + (b.k === 'l' ? 'kl' : 'kr'), b.k === 'l' ? '로컬' : '원격')); td.appendChild(el('span', 'blink', ' ' + b.n)); tr.appendChild(td);
      tr.appendChild(el('td', '', b.a));
      tr.appendChild(el('td', '', ago(b.t)));
      tr.addEventListener('click', function () { showView(b.f); });
      t.appendChild(tr);
    });
    host.appendChild(t);
    if (list.length > MAXROWS) host.appendChild(el('div', 'meta', '… ' + (list.length - MAXROWS) + '개 더 있습니다 — 검색으로 좁혀 보세요'));
    if (!list.length) host.appendChild(el('div', 'meta', '검색 결과가 없습니다'));
  }
  var cols = [['name', '이름'], ['branch', '브랜치'], ['head', '커밋'], ['ts', '마지막 커밋']];
  function renderWts() {
    var list = R.wts.slice().sort(function (a, b) { var x = a[sortKey], y = b[sortKey]; return (x < y ? -1 : x > y ? 1 : 0) * dir; });
    var t = el('table', 'wtt'); var hr = el('tr');
    cols.forEach(function (c) {
      var th = el('th', 'sortable', c[1] + (sortKey === c[0] ? (dir > 0 ? ' ▲' : ' ▼') : ''));
      th.addEventListener('click', function () { if (sortKey === c[0]) dir = -dir; else { sortKey = c[0]; dir = c[0] === 'ts' ? -1 : 1; } renderBelow(); saveState(); });
      hr.appendChild(th);
    });
    hr.appendChild(el('th', '', ''));
    t.appendChild(hr);
    list.forEach(function (w) {
      var rev = w.bf || w.hf;
      var tr = el('tr', rev ? ('pick' + (rev === curRev ? ' on' : '')) : '');
      if (rev) { tr.title = '눌러서 위 그래프를 이 워크트리의 브랜치 기준으로 보기'; tr.addEventListener('click', function () { showView(rev); }); }
      tr.appendChild(el('td', '', w.name + (w.mine ? ' ◀' : '') + (w.member ? ' 👥' : '')));
      tr.appendChild(el('td', rev ? 'blink' : '', w.branch || '-'));
      tr.appendChild(el('td', 'mono', w.head));
      tr.appendChild(el('td', '', ago(w.ts)));
      var td = el('td'); td.appendChild(iconBtn('📂', '탐색기에서 이 워크트리 폴더 보기', function () { ctm.reveal(w.path); })); tr.appendChild(td);
      t.appendChild(tr);
    });
    below.appendChild(t);
  }
  // 시작: 저장해 둔 상태가 있으면 그 저장소·브랜치·커밋으로 되돌린다
  var st = null;
  try { st = window.ctm && window.ctm.getState ? window.ctm.getState() : null; } catch (e) { st = null; }
  var startRepo = data.def;
  if (st && typeof st === 'object') {
    if (['name', 'branch', 'head', 'ts'].indexOf(st.sk) !== -1) { sortKey = st.sk; dir = st.sd === 1 ? 1 : -1; }
    if (st.tab === 'b' || st.tab === 'w') tab = st.tab;
    if (typeof st.q === 'string') filterText = st.q.slice(0, 200);
    if (st.pc === true) paneOff = true;
    for (var ri = 0; ri < data.repos.length; ri++) { var rr = data.repos[ri]; if (!rr.err && rr.name + '|' + rr.dir === st.repo) { startRepo = ri; break; } }
  }
  if (st && typeof st === 'object') { SZ.ph = Math.max(0, Math.min(2000, Number(st.ph) || 0)); SZ.dh = Math.max(0, Math.min(3000, Number(st.dh) || 0)); SZ.rh = Math.max(0, Math.min(1500, Number(st.rh) || 0)); }
  bindSplitter(document.getElementById('sph0'), 'r'); bindSplitter(document.getElementById('sph1'), 'p'); bindSplitter(document.getElementById('sph2'), 'd');
  applySizes();
  restoring = true;
  setRepo(startRepo);
  if (paneOff) setPane(true);
  restoring = false;
  var wantScroll = st && typeof st.sy === 'number' && st.sy > 0 ? st.sy : null;
  var wantSha = st && st.sha ? String(st.sha).replace(/[^0-9a-f]/gi, '') : '';
  if (st && wantSha && typeof st.df === 'string' && st.df) DV.want = { sha: wantSha, path: st.df.slice(0, 1000), mode: ['md', 'full', 'diff'].indexOf(st.dm) !== -1 ? st.dm : null, closed: st.dc === 1 };
  if (st && st.dx === 1) { DV.max = true; appEl.classList.add('dmax'); }
  if (st && typeof st.rev === 'string' && st.rev && R && !R.err) {
    pendingSha = wantSha || null; pendingScroll = wantScroll;
    loadView(st.rev, data.limit, false); // 보던 브랜치는 다시 불러온다(그 사이 바뀌었을 수 있으므로 저장해 둔 그래프를 쓰지 않는다)
  } else {
    if (wantScroll !== null) scrollEl.scrollTop = wantScroll;
    if (wantSha) { var srow = gbox.querySelector('.row[data-sha="' + wantSha + '"]'); if (srow) srow.click(); }
  }
  saveState();
}

// ---------------------------------------------------------------------------------------------------
(async () => {
  { const have = new Set(candidates.map(c => norm(c.dir))); for (const t of await editedTops()) { if (have.has(norm(t))) continue; have.add(norm(t)); candidates.push({ dir: t, role: '팀장이 고친 곳' }); } }
  if (REQ) { console.log(JSON.stringify(await answer(REQ))); return; }
  const probes = await Promise.all(candidates.map(c => probe(c.dir)));
  const groups = []; const byKey = new Map();
  probes.forEach((p, i) => {
    const role = candidates[i].role;
    if (p.err) { groups.push({ dir: p.dir, roles: [role], p }); return; }
    if (byKey.has(p.key)) { const g = byKey.get(p.key); if (g.roles.indexOf(role) === -1 && !(role === '팀장이 고친 곳' && g.roles.length)) g.roles.push(role); return; }
    const g = { dir: p.dir, roles: [role], p }; byKey.set(p.key, g); groups.push(g);
  });
  const repos = await Promise.all(groups.map(g => collectRepo(g, g.p)));
  saveFcache();
  const okRepos = repos.filter(r => !r.err);
  if (!okRepos.length) {
    console.log(repos.map(r => '<p>' + esc(r.role) + ' · ' + esc(r.err) + ': <code>' + esc(r.dir) + '</code></p>').join(''));
    return;
  }
  const defIdx = repos.findIndex(r => !r.err); // 팀원 저장소가 먼저 오므로 정상인 첫 저장소를 기본으로
  const payload = { def: defIdx, at: Date.now(), limit: LIMIT, page: PAGE, maxLimit: MAX_LIMIT, repos };
  const json = JSON.stringify(payload).replace(/</g, '\\u003c');
  const nMem = repos.filter(r => r.role.indexOf('팀원') !== -1).length;
  const nBr = okRepos.reduce((s, r) => s + r.branches.length, 0);
  const cssBase = '.row:hover{background:var(--surface-2)}.row.sel{background:var(--surface-2);box-shadow:inset 2px 0 0 var(--accent)}'
    + '#pane{border:1px solid var(--border);border-radius:6px;padding:6px 8px;margin:6px 0;height:150px;overflow:auto;font-size:11px;background:var(--surface-2)}'
    + '#pane .ph code{color:var(--accent)}#pane .pm{color:var(--text-soft);margin:2px 0 6px}.empty{color:var(--text-soft)}'
    + '.fr{display:flex;gap:6px;align-items:center;padding:1px 0}.fp{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}'
    + '.st{flex:none;width:14px;text-align:center;font-weight:700}.stM{color:#d29922}.stA{color:#3fb950}.stD{color:#f85149}.stR{color:#a371f7}'
    + '.ib{flex:none;background:transparent;border:1px solid var(--border-2);color:var(--text);border-radius:4px;cursor:pointer;font-size:11px;padding:0 4px;line-height:16px}.ib:hover{border-color:var(--accent)}'
    + '.wtt{width:100%;font-size:11px}.wtt th,.wtt td{border-bottom:1px solid var(--border);padding:3px 4px;text-align:left}.wtt th.sortable{cursor:pointer;color:var(--text-soft)}.wtt th.sortable:hover{color:var(--accent)}.mono{font-family:Consolas,monospace}'
    + '.wtt tr.pick{cursor:pointer}.wtt tr.pick:hover td{background:var(--surface-2)}.wtt tr.on td{background:var(--surface-2)}.wtt tr.on td:first-child{box-shadow:inset 2px 0 0 var(--accent)}'
    + '.blink{color:var(--accent);text-decoration:underline dotted}'
    + '#gbar{display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin:2px 0 4px;font-size:11px}#gtitle{min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}'
    + '#repos{display:flex;flex-wrap:wrap;gap:4px;margin:0 0 4px}'
    + '.rt{display:flex;align-items:center;max-width:100%;background:transparent;border:1px solid var(--border-2);color:var(--text);border-radius:6px;cursor:pointer;font-size:11px;padding:2px 6px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}'
    + '.rt:hover{border-color:var(--accent)}.rt.on{border-color:var(--accent);background:var(--surface-2);font-weight:600}.rt.bad{opacity:.7}'
    + '.rr{border-radius:4px;padding:0 4px;font-size:10px;line-height:15px;font-weight:600}.rm{background:#3fb95033;color:#3fb950}.rl{background:var(--border-2);color:var(--text)}.ra{color:var(--text-soft);font-weight:400;font-size:10px}';
  const css2 = '.bbar{display:flex;gap:6px;align-items:center;margin:4px 0}.bbar input{flex:1;min-width:0;background:var(--surface-2);border:1px solid var(--border-2);color:var(--text);border-radius:4px;padding:2px 6px;font-size:11px}'
    + '.kd{border-radius:4px;padding:0 5px;font-size:10px;line-height:15px;font-weight:600}.kl{background:#3fb95033;color:#3fb950}.kr{background:var(--border-2);color:var(--text)}'
    + '.meta{color:var(--text-soft);font-size:10px;margin-left:6px}.meta.err{color:#f85149}.ib:disabled{opacity:.5;cursor:default}#btabs .rt,#repos .rt{margin:0}'
    + 'html,body{overflow:hidden}body{margin:0;padding:0 !important}'
    + '#app{display:flex;flex-direction:column;height:var(--vh,560px);min-height:0}'
    + '#top{flex:none;position:relative;z-index:5;background:var(--bg);padding:2px 0 4px;border-bottom:1px solid var(--border)}'
    + '#scroll{flex:1;min-height:0;overflow:auto;padding-top:6px}'
    + '#info{display:flex;align-items:center;gap:8px;font-size:11px;color:var(--text-soft);margin-bottom:4px}'
    + '#app.compact #pane{height:84px;margin:4px 0}#app.compact #repos{margin-bottom:2px}'
    + '#app.dopen #pane{height:76px}#app.dopen.compact #pane{height:60px}#app.dmax #scroll{display:none}.fr{cursor:pointer}.fr:hover,.fr.on{background:var(--surface)}'
    + '.sph{flex:none;height:7px;margin:1px 0;cursor:row-resize;touch-action:none;position:relative;background:transparent}.sph::after{content:"";position:absolute;left:30%;right:30%;top:3px;height:2px;border-radius:1px;background:var(--border-2)}.sph:hover::after,.sph.drag::after{background:var(--accent)}'
    + '#pane[style*="display: none"]+#sph1{display:none}#app:not(.dopen) #sph2,#app.dmax #sph2{display:none}'
    + '#app.dopen:not(.dfix) #scroll{flex:0 1 auto;max-height:45%}'
    + '#app.dopen:not(.dmax):not(.dfix) #top{flex:0 1 auto;max-height:48%;overflow-y:auto}#app.dopen:not(.dmax):not(.dfix) #detail{min-height:42%}' // 칸이 낮아도(화면 분할) 변경 내용 칸이 최소한 이만큼은 보이게 — 위쪽(저장소·설명·그래프 제목줄)이 넘치면 스스로 스크롤한다
    + '#detail{flex:1 1 0;min-height:0;display:flex;flex-direction:column;border-top:2px solid var(--border-2);margin-top:4px}#detail[hidden]{display:none}'
    + '#dtool{flex:none;display:flex;flex-wrap:wrap;gap:4px 6px;align-items:center;padding:3px 0;border-bottom:1px solid var(--border);font-size:11px}.dtitle{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}#dtool .chips{flex-basis:100%}'
    + '#dbody{flex:1;min-height:0;overflow:auto;padding-top:4px}.chips{display:flex;flex-wrap:wrap;gap:4px}'
    + '.chip{background:var(--surface-2);color:var(--text);border:1px solid var(--border-2);border-radius:10px;padding:1px 8px;font-size:11px;cursor:pointer}.chip.on{background:var(--accent);color:var(--bg);border-color:transparent}'
    + 'table.code{border-collapse:collapse;width:100%;font-family:Consolas,monospace;font-size:11px}table.code td{padding:0 4px;vertical-align:top}.ln{color:var(--text-soft);text-align:right;width:38px;user-select:none}.mk{width:12px;text-align:center;user-select:none}'
    + 'table.code td.tx{white-space:pre-wrap;word-break:break-all}tr.add{background:#2ea04326}tr.del{background:#f8514926}tr.add .mk{color:#3fb950}tr.del .mk{color:#f85149}tr.gap td{color:var(--text-soft);text-align:center}'
    + '.md{padding:4px 6px;line-height:1.55;font-size:12px}.md h2{font-size:17px;margin:14px 0 6px;border-bottom:1px solid var(--border);padding-bottom:3px}.md h3{font-size:15px;margin:12px 0 5px}.md h4{font-size:13px;margin:10px 0 4px}.md h5,.md h6{font-size:12px;margin:8px 0 3px}'
    + '.md p{margin:6px 0}.md ul,.md ol{margin:4px 0;padding-left:20px}.md li{margin:2px 0}.md code{background:var(--surface-2);padding:0 4px;border-radius:3px;font-family:Consolas,monospace;font-size:11px}'
    + '.md pre{background:var(--surface-2);border:1px solid var(--border);border-radius:4px;padding:6px 8px;overflow:auto}.md pre code{background:none;padding:0}.md blockquote{margin:6px 0;padding:2px 10px;border-left:3px solid var(--border-2);color:var(--text-soft)}'
    + '.md hr{border:0;border-top:1px solid var(--border);margin:10px 0}.md table{border-collapse:collapse;margin:6px 0}.md th,.md td{border:1px solid var(--border-2);padding:3px 8px}.md th{background:var(--surface-2)}.md a{color:var(--accent)}';
  const css = cssBase + css2;
  console.log('<style>' + css + '</style>');
  console.log('<div id="app"><div id="top">');
  console.log('<div id="info"><span style="flex:1;min-width:0">' + esc(process.env.CTM_LEAD_LABEL || '팀장') + ' · 저장소 ' + repos.length + '개 (팀원 ' + nMem + ') · 브랜치 ' + nBr + '개 · 브랜치나 워크트리를 누르면 그 그래프를 불러옵니다</span><button id="ptoggle" class="ib" title="커밋 설명 박스를 접거나 폅니다">커밋 설명 ▾</button></div>');
  console.log('<div id="repos"></div><div id="sph0" class="sph" title="끌어서 저장소 선택 칸 높이 조절 (더블클릭: 기본)"></div>');
  console.log('<div id="pane"><span class="empty">아래 그래프에서 커밋을 클릭하세요.</span></div><div id="sph1" class="sph" title="끌어서 설명 칸 높이 조절 (더블클릭: 기본)"></div>');
  console.log('<div id="gbar"><b id="gtitle">그래프를 그리는 중…</b><button id="gall" class="ib" style="display:none">전체 보기</button><button id="gmore" class="ib" style="display:none">더 보기</button><button id="gre" class="ib" title="이 그래프를 다시 불러와 최신 상태로 만듭니다">↻</button><span id="gmeta" class="meta"></span></div>');
  console.log('</div><div id="scroll">');
  console.log('<div id="graph" class="graph" style="position:relative"><span style="color:var(--text-soft)">그래프를 그리는 중… (보이지 않으면 이 슬롯의 "JavaScript 허용"을 켜세요)</span></div>');
  console.log('<div id="btabs" style="display:flex;gap:4px;margin:10px 0 4px"></div>');
  console.log('<div id="below"></div>');
  console.log('</div><div id="sph2" class="sph" title="끌어서 변경 내용 칸 높이 조절 (더블클릭: 기본)"></div><div id="detail" hidden><div id="dtool"></div><div id="dbody"></div></div></div>');
  console.log('<script type="application/json" id="data">' + json + '</script>');
  console.log('<script>(' + frameMain.toString() + ')()</script>');
})().catch(e => { console.log(REQ ? JSON.stringify({ ok: false, error: String((e && e.message) || e) }) : '<pre style="color:#f85149;white-space:pre-wrap">' + esc((e && e.stack) || e) + '</pre>'); });
`;
const PS_EXAMPLE_CHANGES_JS = String.raw`// 작업 중 변경 보기(팀장+팀원 · 질의 방식): 선택한 팀장의 작업 폴더·워크트리와 떠 있는 팀원 폴더에서 "바뀐 파일"을 모아 보여 줍니다.
// 무엇과 비교할지는 위쪽 칩으로 고릅니다 — 기본은 "브랜치 전체"(기본 브랜치와 갈라진 뒤 이 브랜치에서 한 모든 변경: 이미 커밋한 것 + 아직 커밋 안 한 것, ●는 커밋 전 변경 포함), "최근 N커밋", "커밋 전만".
// 파일을 누르면 바뀐 줄만이 아니라 파일 전체가 나오고(바뀐 줄은 색으로 표시), 마크다운(.md)은 "렌더링" 탭에서 서식이 적용된 모습으로 볼 수 있습니다.
// 이 슬롯은 "출력: HTML"과 "JavaScript 허용"을 켜야 합니다(읽기만 하는 git 명령을 쓰고 파일을 고치지 않습니다).
// 동작 방식: 환경 변수 CTM_REQUEST가 비어 있으면 페이지 전체(변경 목록)를 출력하고, 채워져 있으면(화면이 ctm.call로 부른 것) 요청에 맞는 JSON만 출력합니다.
//   요청 {op:"list"}: 변경 목록을 다시 모읍니다 / 요청 {op:"file", dir, path}: 파일 하나의 전체 내용과 줄별 변경 표시.
// 어떤 폴더를 보나: ① 이 팀장 세션의 현재 작업 폴더(대화 기록에서 읽음) ② 팀장 등록 폴더와 그 git 워크트리 전부 ③ 지금 떠 있는 팀원 세션의 작업 폴더 — 시작 폴더(claude agents --json)와, 팀원이 도중에 들어간 워크트리(대화 기록의 마지막 cwd).
//   ①과 ③은 처음부터 펼쳐 보이고 ②의 나머지 워크트리는 접혀 있습니다(제목줄을 누르면 펼침).
const { execFile } = require('child_process');
const fs = require('fs');
const path = require('path');
const MAX_FILES_PER_DIR = 400; // 폴더 하나에서 목록에 올리는 변경 파일 최대 수
const MAX_BYTES = 400000; // 파일 하나에서 읽는 최대 크기(넘으면 앞부분만)
const MAX_ROWS = 8000; // 파일 하나에서 보내는 최대 줄 수
const esc = s => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
// 폴더 비교용 이름: 실제 경로(심볼릭 링크·바로가기·8.3 짧은 이름을 푼 것)를 소문자 슬래시로. git worktree list는 실제 경로를 돌려주므로, 같은 폴더가 다른 이름으로 알려져 있어도 하나로 묶인다.
const real = p => { try { return fs.realpathSync.native(p); } catch { return String(p); } };
const norm = p => real(p).replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();
const REQ = process.env.CTM_REQUEST || '';
const leadDir = process.env.CTM_LEAD_DIR;
const fail = msg => { console.log(REQ ? JSON.stringify({ ok: false, error: msg }) : '<p style="color:var(--text-soft)">' + esc(msg) + '</p>'); process.exit(0); };
if (!leadDir) fail('작업 탭에서 팀장을 선택하세요.');

const run = (cmd, args, cwd, timeout) => new Promise(res => execFile(cmd, args, { cwd, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, windowsHide: true, timeout: timeout || 20000 }, (e, out) => res(e ? null : out)));
const git = (cwd, ...a) => run('git', ['-c', 'core.quotePath=false', '--no-optional-locks', ...a], cwd);

// 1) 세션의 현재 작업 폴더 — 대화 기록 맨 끝쪽에서 마지막으로 적힌 cwd. 세션은 시작한 폴더가 아니라 도중에 들어간 git 워크트리에서 일하는 일이 흔하다(팀원이 자기 워크트리를 만들어 거기서 고치고 커밋함).
const currentCwd = () => lastCwdOf(process.env.CTM_SESSION_FILE);
function lastCwdOf(f) {
  if (!f) return null;
  try {
    const fd = fs.openSync(f, 'r');
    try {
      const size = fs.fstatSync(fd).size;
      const len = Math.min(size, 262144);
      const buf = Buffer.alloc(len);
      fs.readSync(fd, buf, 0, len, size - len);
      const lines = buf.toString('utf8').split('\n');
      for (let i = lines.length - 1; i >= 0; i--) {
        const m = /"cwd":"((?:[^"\\]|\\.)*)"/.exec(lines[i]);
        if (m) { try { return JSON.parse('"' + m[1] + '"'); } catch { /* 다음 줄 */ } }
      }
    } finally { fs.closeSync(fd); }
  } catch { /* 기록이 없으면 건너뜀 */ }
  return null;
}

// 2) 저장소 하나의 워크트리 목록
async function worktrees(dir) {
  const out = await git(dir, 'worktree', 'list', '--porcelain');
  const list = [];
  for (const l of (out || '').split('\n')) if (l.startsWith('worktree ')) list.push(l.slice(9).trim());
  return list;
}

// 세션 id로 그 세션의 대화 기록 파일을 찾는다(기록은 세션을 시작한 폴더 이름의 프로젝트 폴더 아래에 있다). id는 모양을 검사해 경로 조작을 막는다.
function findSessionFile(sessionId) {
  const home = process.env.CTM_CLAUDE_HOME;
  if (!home || typeof sessionId !== 'string' || !/^[0-9a-f][0-9a-f-]{7,}$/i.test(sessionId)) return null;
  try {
    const pd = path.join(home, 'projects');
    for (const d of fs.readdirSync(pd)) { const f = path.join(pd, d, sessionId + '.jsonl'); if (fs.existsSync(f)) return f; }
  } catch { /* 기록 폴더가 없으면 건너뜀 */ }
  return null;
}

// 3) 떠 있는 팀원(이 팀장 소속): 등록 파일의 leadId + claude agents --json 의 시작 폴더·세션 id
async function liveMembers() {
  const home = process.env.CTM_CLAUDE_HOME;
  const leadId = process.env.CTM_LEAD_ID;
  if (!home || !leadId) return [];
  const mine = new Map(); // 짧은 id → 이름표
  try {
    const mdir = path.join(home, 'claude-team-monitor', 'members');
    for (const f of fs.readdirSync(mdir)) {
      if (!f.endsWith('.json')) continue;
      try {
        const m = JSON.parse(fs.readFileSync(path.join(mdir, f), 'utf8'));
        if (m && m.leadId === leadId && m.memberId) mine.set(String(m.memberId), String(m.label || m.role || m.memberId));
      } catch { /* 깨진 파일은 건너뜀 */ }
    }
  } catch { return []; }
  if (!mine.size) return [];
  const out = await run('claude', ['agents', '--json'], undefined, 10000);
  let agents = [];
  try { agents = JSON.parse(out || '[]'); } catch { return []; }
  const res = [];
  for (const a of Array.isArray(agents) ? agents : []) {
    if (a && mine.has(String(a.id)) && typeof a.cwd === 'string' && a.cwd) res.push({ dir: a.cwd, label: mine.get(String(a.id)), sessionId: a.sessionId });
  }
  return res;
}

// 팀장·서브에이전트가 실제로 파일을 고친 곳: 팀장은 자기 작업 폴더가 아니라 다른 저장소의 워크트리에서 일하기도 한다(팀원을 쓰지 않아도). 대화 기록(팀장 + 서브에이전트)에서
// Edit/Write 한 파일 경로를 모아 그 파일이 속한 git 저장소(워크트리) 폴더를 찾는다. 기록의 뒷부분만 읽고, git 저장소가 아니거나 앱 설정 폴더 안이면 건너뛴다. 읽기만 한다.
function editedPaths() {
  const sf = process.env.CTM_SESSION_FILE;
  const counts = new Map();
  if (!sf) return counts;
  const files = [{ f: sf, tail: 16 * 1024 * 1024 }];
  try { const sd = sf.replace(/\.jsonl$/i, '') + path.sep + 'subagents'; for (const f of fs.readdirSync(sd)) if (/\.jsonl$/i.test(f)) files.push({ f: path.join(sd, f), tail: 4 * 1024 * 1024 }); } catch { /* 서브에이전트 기록이 없으면 건너뜀 */ }
  for (const it of files) {
    let text = '';
    try {
      const fd = fs.openSync(it.f, 'r');
      try { const size = fs.fstatSync(fd).size; const len = Math.min(size, it.tail); const buf = Buffer.alloc(len); fs.readSync(fd, buf, 0, len, size - len); text = buf.toString('utf8'); } finally { fs.closeSync(fd); }
    } catch { continue; }
    for (const l of text.split('\n')) {
      if (l.indexOf('"tool_use"') === -1 || !/"name":"(Edit|Write|NotebookEdit)"/.test(l)) continue;
      let r; try { r = JSON.parse(l); } catch { continue; }
      const c = r && r.message && r.message.content;
      if (!Array.isArray(c)) continue;
      for (const b of c) {
        if (!b || b.type !== 'tool_use' || !/^(Edit|Write|NotebookEdit)$/.test(b.name)) continue;
        const fp = b.input && (b.input.file_path || b.input.notebook_path);
        if (typeof fp !== 'string' || !path.isAbsolute(fp)) continue;
        const d = path.dirname(fp);
        counts.set(d, (counts.get(d) || 0) + 1);
      }
    }
  }
  return counts;
}
async function editedTops() {
  const entries = Array.from(editedPaths().entries()).sort((a, b) => b[1] - a[1]).slice(0, 80);
  const home = process.env.CTM_CLAUDE_HOME ? String(process.env.CTM_CLAUDE_HOME).replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase() : null;
  const tops = new Map();
  await Promise.all(entries.map(async e => {
    let cur = e[0];
    if (home && cur.replace(/\\/g, '/').toLowerCase().indexOf(home + '/') === 0) return;
    for (let i = 0; i < 8 && cur && !fs.existsSync(cur); i++) cur = path.dirname(cur);
    if (!cur || !fs.existsSync(cur)) return;
    const out = await new Promise(res => execFile('git', ['-C', cur, 'rev-parse', '--show-toplevel'], { encoding: 'utf8', windowsHide: true, timeout: 15000 }, (err, o) => res(err ? null : o)));
    const top = (out || '').trim();
    if (!top) return;
    const k = top.replace(/\\/g, '/').toLowerCase();
    const prev = tops.get(k) || { dir: top, n: 0 };
    prev.n += e[1]; tops.set(k, prev);
  }));
  return Array.from(tops.values()).sort((a, b) => b.n - a.n).slice(0, 6).map(t => t.dir);
}

// 이 팀장에 대해 볼 폴더 목록(화면이 요청할 수 있는 폴더는 이 목록뿐이다 — 요청은 믿을 수 없는 입력이므로 매번 다시 계산해 대조한다)
async function sources() {
  const list = []; const seen = new Set();
  const add = (dir, role) => { if (!dir || !fs.existsSync(dir)) return; const k = norm(dir); if (seen.has(k)) return; seen.add(k); list.push({ dir, role }); };
  add(currentCwd(), '팀장 작업 폴더');
  add(leadDir, '팀장 폴더');
  for (const w of await worktrees(leadDir)) add(w, '팀장 워크트리');
  for (const t of await editedTops()) add(t, '팀장·서브에이전트가 고친 곳');
  for (const m of await liveMembers()) {
    // 팀원은 시작한 폴더(agents의 cwd)가 아니라 도중에 들어간 워크트리에서 일했을 수 있다 — 대화 기록의 마지막 cwd가 실제 작업 폴더다
    const cur = lastCwdOf(findSessionFile(m.sessionId));
    if (cur && fs.existsSync(cur) && norm(cur) !== norm(m.dir)) { add(cur, '팀원 ' + m.label); add(m.dir, '팀원 ' + m.label + ' (시작 폴더)'); }
    else add(m.dir, '팀원 ' + m.label);
  }
  return list;
}

// 비교 기준(scope): 무엇과 비교해 "바뀐 파일"로 볼지 — 'branch'(기본 브랜치와 갈라진 뒤 이 브랜치에서 한 모든 변경, 커밋한 것 + 커밋 전 것),
//   'last:N'(최근 커밋 N개와 그 뒤의 커밋 전 변경), 'wt'(아직 커밋하지 않은 변경만). 기준은 요청이 아니라 이 스크립트가 git으로 직접 계산한다.
const normScope = s => { const m = /^last:(\d{1,2})$/.exec(String(s || '')); if (m && Number(m[1]) >= 1 && Number(m[1]) <= 50) return 'last:' + Number(m[1]); return s === 'wt' ? 'wt' : 'branch'; };
async function defaultBranch(dir) {
  const o = ((await git(dir, 'symbolic-ref', '--quiet', '--short', 'refs/remotes/origin/HEAD')) || '').trim();
  if (o && (await git(dir, 'rev-parse', '--verify', '--quiet', o + '^{commit}')) !== null) return o;
  for (const n of ['main', 'master', 'develop']) if ((await git(dir, 'rev-parse', '--verify', '--quiet', 'refs/heads/' + n)) !== null) return n;
  return null;
}
async function baseFor(dir, scope) {
  const head = ((await git(dir, 'rev-parse', '--verify', '--quiet', 'HEAD')) || '').trim();
  if (!head) return { sha: null, label: '커밋이 아직 없음' }; // 기준이 없으면 추적 안 되는 파일만 보인다
  if (scope === 'wt') return { sha: head, label: '커밋 전 변경만' };
  const lm = /^last:(\d+)$/.exec(scope);
  if (lm) {
    const sha = ((await git(dir, 'rev-parse', '--verify', '--quiet', 'HEAD~' + lm[1])) || '').trim();
    if (sha) return { sha, label: '최근 커밋 ' + lm[1] + '개' };
    // 기록이 N개보다 짧으면 첫 커밋 이후의 변경으로 대신한다(첫 커밋에서 처음 생긴 파일은 "달라진 것"에 들지 않는다)
    const root = ((await git(dir, 'rev-list', '--max-parents=0', 'HEAD')) || '').trim().split('\n')[0];
    return { sha: root || head, label: '전체 기록(첫 커밋 이후)' };
  }
  const def = await defaultBranch(dir);
  if (!def) return { sha: head, label: '기본 브랜치를 찾지 못해 커밋 전 변경만' };
  const mb = ((await git(dir, 'merge-base', 'HEAD', def)) || '').trim();
  if (!mb || mb === head) return { sha: head, label: def + ' 대비 새 커밋 없음' };
  return { sha: mb, label: def + ' 대비' };
}

// 변경 목록: ① git diff --name-status 로 기준 커밋과 달라진 추적 파일(커밋한 것 + 스테이지·작업 중), ② git status 로 추적 안 되는 새 파일과 "아직 커밋 안 함" 표시
const STATUS = { M: 'M', A: 'A', D: 'D', R: 'R', C: 'A', T: 'M', U: 'M' };
function parseNameStatus(out) {
  const t = (out || '').split('\0'); const files = [];
  for (let i = 0; i < t.length;) {
    const st = t[i] || '';
    if (!st) { i++; continue; }
    if (st[0] === 'R' || st[0] === 'C') { if (t[i + 2]) files.push({ s: st[0] === 'R' ? 'R' : 'A', p: t[i + 2] }); i += 3; }
    else { if (t[i + 1]) files.push({ s: STATUS[st[0]] || 'M', p: t[i + 1] }); i += 2; }
  }
  return files;
}
function parsePorcelain(out) {
  const parts = (out || '').split('\0'); const files = [];
  for (let i = 0; i < parts.length; i++) {
    const e = parts[i];
    if (e.length < 4) continue;
    const x = e[0], y = e[1], p = e.slice(3);
    if (x === 'R' || x === 'C') i++; // 이름 바꾸기·복사는 원래 경로가 다음 칸에 한 번 더 온다
    if (x === '!') continue;
    files.push({ p, untracked: x === '?' && y === '?' });
  }
  return files;
}
async function dirChanges(src, scope) {
  const status = await git(src.dir, 'status', '--porcelain=v1', '-z', '-uall');
  if (status === null) return { dir: src.dir, role: src.role, err: 'git 저장소가 아니거나 상태를 읽지 못했습니다', files: [] };
  const branch = ((await git(src.dir, 'rev-parse', '--abbrev-ref', 'HEAD')) || '').trim();
  const base = await baseFor(src.dir, scope);
  const wt = parsePorcelain(status);
  const dirty = new Set(wt.map(f => f.p));
  const tracked = base.sha ? parseNameStatus(await git(src.dir, 'diff', '--name-status', '-M', '-z', '--no-color', '--no-ext-diff', base.sha)) : [];
  const seen = new Set(tracked.map(f => f.p));
  const all = tracked.map(f => ({ s: f.s, p: f.p, u: dirty.has(f.p) }));
  for (const f of wt) if (f.untracked && !seen.has(f.p)) all.push({ s: '?', p: f.p, u: true });
  all.sort((a, b) => (a.p < b.p ? -1 : a.p > b.p ? 1 : 0));
  return { dir: src.dir, role: src.role, branch, base: base.label, files: all.slice(0, MAX_FILES_PER_DIR), more: Math.max(0, all.length - MAX_FILES_PER_DIR) };
}
async function collect(scope) {
  const srcs = await sources();
  return Promise.all(srcs.map(s => dirChanges(s, scope)));
}

// 파일 하나: 전체 내용 + 줄별 변경 표시. rows = [종류('+','-',' '), 옛 줄번호, 새 줄번호, 글자]
const isBinary = buf => buf.indexOf(0) !== -1;
function parseDiff(out) {
  const rows = []; let o = 0, n = 0, inHunk = false;
  for (const l of out.split('\n')) {
    const h = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(l);
    if (h) { o = Number(h[1]); n = Number(h[2]); inHunk = true; continue; }
    if (!inHunk) continue;
    if (l.startsWith('\\')) continue; // "\ No newline at end of file"
    const c = l[0];
    if (c === '+') rows.push(['+', 0, n++, l.slice(1)]);
    else if (c === '-') rows.push(['-', o++, 0, l.slice(1)]);
    else if (c === ' ') rows.push([' ', o++, n++, l.slice(1)]);
  }
  return rows;
}
function plainRows(text, kind) {
  const lines = text.split('\n'); if (lines.length && lines[lines.length - 1] === '') lines.pop();
  return lines.map((t, i) => kind === '-' ? ['-', i + 1, 0, t] : kind === '+' ? ['+', 0, i + 1, t] : [' ', i + 1, i + 1, t]);
}
function validRel(p) {
  if (typeof p !== 'string' || !p || p.length > 1000) return false;
  if (/^[\\/]/.test(p) || /^[A-Za-z]:/.test(p) || p.indexOf('\0') !== -1) return false;
  return !p.split(/[\\/]/).some(seg => seg === '..');
}
async function fileDetail(dir, rel, status, scope) {
  const abs = path.resolve(dir, rel);
  const lex = path.relative(path.resolve(dir), abs);
  if (!lex || lex.startsWith('..') || path.isAbsolute(lex)) return { ok: false, error: '폴더 밖의 경로입니다' };
  // 저장소 안에 폴더 밖을 가리키는 바로가기(심볼릭 링크)가 있어도 그 밖의 파일을 읽지 않는다
  if (fs.existsSync(abs) && norm(abs).indexOf(norm(dir) + '/') !== 0) return { ok: false, error: '폴더 밖을 가리키는 파일입니다' };
  const isMd = /\.(md|markdown)$/i.test(rel);
  let rows = [], raw = '', binary = false, truncated = false, st = status || 'M';
  const base = await baseFor(dir, scope); // 목록과 같은 기준(커밋한 변경까지 포함)과 비교한다
  const exists = fs.existsSync(abs) && fs.statSync(abs).isFile();
  if ((st === 'D' || !exists) && !base.sha) return { ok: false, error: '비교할 커밋이 없어 내용을 읽지 못했습니다' };
  if (st === 'D' || !exists) {
    const old = await run('git', ['-c', 'core.quotePath=false', '--no-optional-locks', 'show', base.sha + ':' + rel.replace(/\\/g, '/')], dir);
    if (old === null) return { ok: false, error: '파일 내용을 읽지 못했습니다' };
    if (old.indexOf('\0') !== -1) binary = true;
    else { rows = plainRows(old.slice(0, MAX_BYTES), '-'); raw = old.slice(0, MAX_BYTES); truncated = old.length > MAX_BYTES; }
    st = 'D';
  } else {
    const fd = fs.openSync(abs, 'r');
    let buf;
    try { const size = fs.fstatSync(fd).size; buf = Buffer.alloc(Math.min(size, MAX_BYTES)); fs.readSync(fd, buf, 0, buf.length, 0); truncated = size > MAX_BYTES; } finally { fs.closeSync(fd); }
    if (isBinary(buf)) binary = true;
    else {
      const text = buf.toString('utf8'); raw = text;
      if (st === '?' || !base.sha) rows = plainRows(text, '+');
      else {
        const d = await git(dir, 'diff', '-U99999', '--no-color', '--no-ext-diff', base.sha, '--', rel.replace(/\\/g, '/'));
        rows = d ? parseDiff(d) : [];
        if (!rows.length) rows = plainRows(text, ' '); // 줄 내용이 같은 변경(권한 등)은 전체만 보여 준다
      }
    }
  }
  if (rows.length > MAX_ROWS) { rows = rows.slice(0, MAX_ROWS); truncated = true; }
  return { ok: true, path: rel, status: st, binary, truncated, rows, raw: isMd && !binary ? raw : '' };
}

function frameMain() {
  var D = JSON.parse(document.getElementById('data').textContent);
  var root = document.getElementById('app');
  var el = function (tag, cls, text) { var e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  var listEl = document.getElementById('list'), detailEl = document.getElementById('detail'), topEl = document.getElementById('top');
  var S = { view: 'list', dir: null, path: null, st: null, mode: 'full', q: '', ext: '', closed: {}, scope: D.scope || 'branch' };
  var SCOPES = [['branch', '브랜치 전체', '기본 브랜치와 갈라진 뒤 이 브랜치에서 한 모든 변경(커밋한 것 + 커밋 전 것)'], ['last:1', '최근 1커밋', '마지막 커밋과 그 뒤의 커밋 전 변경'], ['last:3', '최근 3커밋', '마지막 3개 커밋과 그 뒤의 커밋 전 변경'], ['last:10', '최근 10커밋', '마지막 10개 커밋과 그 뒤의 커밋 전 변경'], ['wt', '커밋 전만', '아직 커밋하지 않은 변경만']];
  try { var saved = window.ctm && window.ctm.getState ? window.ctm.getState() : null; if (saved && typeof saved === 'object') { if (saved.scope && SCOPES.some(function (x) { return x[0] === saved.scope; })) S.scope = saved.scope; S.q = String(saved.q || ''); S.ext = String(saved.ext || ''); S.closed = saved.closed && typeof saved.closed === 'object' ? saved.closed : {}; S.view = saved.view === 'detail' ? 'detail' : 'list'; S.dir = saved.dir || null; S.path = saved.path || null; S.st = saved.st || null; S.mode = saved.mode || 'full'; } } catch (e) { /* 저장된 상태가 없으면 목록부터 */ }
  var save = function () { try { if (window.ctm && window.ctm.setState) window.ctm.setState({ view: S.view, dir: S.dir, path: S.path, st: S.st, mode: S.mode, q: S.q, ext: S.ext, closed: S.closed, scope: S.scope }); } catch (e) { /* 못 저장해도 화면은 그대로 */ } };
  var call = function (req) { return window.ctm.call(req).then(function (t) { var r = JSON.parse(t); if (!r.ok) throw new Error(r.error || '요청 실패'); return r; }); };
  var extOf = function (p) { var m = /\.([A-Za-z0-9]+)$/.exec(p); return m ? m[1].toLowerCase() : '(없음)'; };
  var baseOf = function (p) { var i = Math.max(p.lastIndexOf('/'), p.lastIndexOf('\\')); return i < 0 ? '' : p.slice(0, i + 1); };
  var nameOf = function (p) { var i = Math.max(p.lastIndexOf('/'), p.lastIndexOf('\\')); return i < 0 ? p : p.slice(i + 1); };
  var shortDir = function (d) { var parts = d.replace(/\\/g, '/').split('/').filter(Boolean); return parts.slice(-2).join('/'); };

  function totalFiles() { var n = 0; D.dirs.forEach(function (d) { n += d.files.length; }); return n; }
  // 목록을 다시 모은다(비교 기준을 바꿨거나 ↻을 눌렀을 때). 불러오는 동안 화면은 그대로 두고 끝나면 새로 그린다.
  function reload(btn) {
    if (btn) btn.disabled = true;
    call({ op: 'list', scope: S.scope }).then(function (r) { D.dirs = r.dirs; D.at = r.at; if (r.scope) S.scope = r.scope; cur = null; renderAll(); })
      .catch(function (e) { alert('불러오지 못했습니다: ' + e.message); }).then(function () { if (btn) btn.disabled = false; });
  }
  function renderTop() {
    topEl.textContent = '';
    var info = el('div', 'info');
    var lbl = el('span', null, (D.lead || '팀장') + ' · 폴더 ' + D.dirs.length + '개에서 변경 ' + totalFiles() + '개' + (D.at ? ' · ' + D.at : ''));
    lbl.style.flex = '1'; lbl.style.minWidth = '0';
    var re = el('button', 'ib', '↻'); re.title = '변경 목록을 다시 모읍니다';
    re.onclick = function () { reload(re); };
    info.appendChild(lbl); info.appendChild(re); topEl.appendChild(info);
    if (S.view === 'list') {
      var sc = el('div', 'chips');
      SCOPES.forEach(function (x) { var b = el('button', 'chip' + (S.scope === x[0] ? ' on' : ''), x[1]); b.title = x[2]; b.onclick = function () { if (S.scope === x[0]) return; S.scope = x[0]; save(); reload(b); }; sc.appendChild(b); });
      topEl.appendChild(sc);
      var bar = el('div', 'bbar');
      var q = document.createElement('input'); q.placeholder = '파일 이름·경로 검색'; q.value = S.q;
      q.oninput = function () { S.q = q.value; renderList(); save(); };
      bar.appendChild(q); topEl.appendChild(bar);
      var counts = {}; D.dirs.forEach(function (d) { d.files.forEach(function (f) { var x = extOf(f.p); counts[x] = (counts[x] || 0) + 1; }); });
      var exts = Object.keys(counts).sort(function (a, b) { return counts[b] - counts[a]; }).slice(0, 8);
      var chips = el('div', 'chips');
      var chip = function (value, text) { var b = el('button', 'chip' + (S.ext === value ? ' on' : ''), text); b.onclick = function () { S.ext = value; renderTop(); renderList(); save(); }; chips.appendChild(b); };
      chip('', '전체'); exts.forEach(function (x) { chip(x, x + ' ' + counts[x]); });
      topEl.appendChild(chips);
    }
  }
  // 처음부터 펼쳐 보일 폴더: 세션의 현재 작업 폴더와 떠 있는 팀원 폴더. 그런 폴더를 하나도 못 찾았으면 팀장 폴더를 펼친다.
  var primaryRole = function (d) { return d.role === '팀장 작업 폴더' || d.role.indexOf('팀원') === 0; };
  function isPrimary(d) { return primaryRole(d) || (d.role === '팀장 폴더' && !D.dirs.some(primaryRole)); }
  function renderList() {
    listEl.textContent = '';
    var q = S.q.trim().toLowerCase(); var any = false;
    D.dirs.forEach(function (d, di) {
      var files = d.files.filter(function (f) { return (!S.ext || extOf(f.p) === S.ext) && (!q || f.p.toLowerCase().indexOf(q) !== -1); });
      if (!files.length) return;
      any = true;
      // 처음에는 이 팀장의 작업 폴더와 떠 있는 팀원 폴더만 펼친다 — 같은 저장소의 다른 워크트리는 접어 두고(제목줄의 개수는 보인다) 누르면 펼친다
      var key = d.dir; var closed = S.closed[key] !== undefined ? !!S.closed[key] : !isPrimary(d);
      var h = el('div', 'sec');
      h.appendChild(el('span', 'arrow', closed ? '▸' : '▾'));
      h.appendChild(el('span', 'role', d.role));
      h.appendChild(el('b', null, shortDir(d.dir)));
      if (d.branch) h.appendChild(el('span', 'meta', d.branch));
      if (d.base) h.appendChild(el('span', 'meta', '· ' + d.base));
      h.appendChild(el('span', 'meta', files.length + '개'));
      h.title = d.dir;
      h.onclick = function () { S.closed[key] = !closed; renderList(); save(); };
      listEl.appendChild(h);
      if (closed) return;
      files.forEach(function (f) {
        var row = el('div', 'frow');
        row.appendChild(el('span', 'st st' + (f.s === '?' ? 'N' : f.s), f.s === '?' ? 'N' : f.s));
        var nm = el('span', 'fname'); nm.appendChild(el('span', 'fdir', baseOf(f.p))); nm.appendChild(el('b', null, nameOf(f.p)));
        row.appendChild(nm); row.title = f.p + (f.u ? ' (아직 커밋하지 않은 변경 포함)' : ' (커밋한 변경)');
        if (f.u) row.appendChild(el('span', 'dirty', '●'));
        row.onclick = function () { open(d.dir, f.p, f.s); };
        listEl.appendChild(row);
      });
      if (d.more) listEl.appendChild(el('div', 'meta', '… 외 ' + d.more + '개는 표시하지 않았습니다'));
    });
    if (!any) listEl.appendChild(el('div', 'empty', totalFiles() ? '조건에 맞는 변경 파일이 없습니다.' : '아직 커밋하지 않은 변경이 없습니다.'));
    var clean = D.dirs.filter(function (d) { return !d.files.length && !d.err; }).map(function (d) { return shortDir(d.dir); });
    if (clean.length && !q && !S.ext) listEl.appendChild(el('div', 'meta', '변경 없음: ' + clean.join(', ')));
    D.dirs.forEach(function (d) { if (d.err) listEl.appendChild(el('div', 'meta err', shortDir(d.dir) + ' — ' + d.err)); });
  }

  // 지금 보는 폴더(워크트리) 안의 변경 파일을 목록 순서대로(검색어·확장자 조건 반영) — 이전/다음 파일 이동에 쓴다. 다른 워크트리의 파일은 넘나들지 않는다.
  function flatFiles() {
    var q = S.q.trim().toLowerCase(); var out = [];
    D.dirs.forEach(function (d) { if (d.dir !== S.dir) return; d.files.forEach(function (f) { if ((!S.ext || extOf(f.p) === S.ext) && (!q || f.p.toLowerCase().indexOf(q) !== -1)) out.push({ dir: d.dir, p: f.p, s: f.s }); }); });
    return out;
  }
  // ---- 파일 보기 ----
  var cur = null; // 지금 보는 파일의 서버 응답
  function open(dir, p, st) { S.view = 'detail'; S.dir = dir; S.path = p; S.st = st; S.mode = /\.(md|markdown)$/i.test(p) ? 'md' : 'full'; save(); renderAll(); }
  function back() { S.view = 'list'; cur = null; save(); renderAll(); }
  function fullPath() { var sep = S.dir.indexOf('\\') >= 0 ? '\\' : '/'; return S.dir.replace(/[\\/]+$/, '') + sep + S.path.replace(/[\\/]/g, sep); }
  function renderDetailTop() {
    var b = el('div', 'bbar');
    var bk = el('button', 'ib', '← 목록'); bk.onclick = back; b.appendChild(bk);
    var t = el('b', 'dtitle', nameOf(S.path)); t.title = S.path; b.appendChild(t);
    var ed = el('button', 'ib', '편집기'); ed.title = 'VS Code로 엽니다'; ed.onclick = function () { window.ctm.editor(fullPath(), null); }; b.appendChild(ed);
    var rv = el('button', 'ib', '탐색기'); rv.title = '탐색기에서 위치를 봅니다'; rv.onclick = function () { window.ctm.reveal(fullPath()); }; b.appendChild(rv);
    topEl.appendChild(b);
    var tabs = el('div', 'chips');
    var isMd = /\.(md|markdown)$/i.test(S.path);
    var tab = function (mode, text, title) { var x = el('button', 'chip' + (S.mode === mode ? ' on' : ''), text); x.title = title; x.onclick = function () { S.mode = mode; save(); renderDetailBody(); renderTopTabs(); }; tabs.appendChild(x); };
    var renderTopTabs = function () { tabs.textContent = ''; if (isMd) tab('md', '렌더링', '서식이 적용된 모습'); tab('full', '전체(변경 표시)', '파일 전체를 보고 바뀐 줄은 색으로 표시'); tab('diff', '변경만', '바뀐 줄과 앞뒤 3줄만'); };
    renderTopTabs();
    var jump = el('button', 'ib', '다음 변경 ↓'); jump.title = '다음에 바뀐 곳으로 이동'; jump.onclick = nextChange; tabs.appendChild(jump);
    topEl.appendChild(tabs);
    // 목록으로 돌아가지 않고 이전/다음 변경 파일로 바로 넘어간다(목록과 같은 순서·같은 검색/확장자 조건)
    var fl = flatFiles(); var at = -1;
    for (var fi = 0; fi < fl.length; fi++) { if (fl[fi].dir === S.dir && fl[fi].p === S.path) { at = fi; break; } }
    if (fl.length > 1 && at !== -1) {
      var nav = el('div', 'chips');
      var pv = el('button', 'ib', '◀ 이전 파일'); pv.title = '이 폴더의 앞 파일: ' + fl[(at - 1 + fl.length) % fl.length].p; pv.onclick = function () { var t = fl[(at - 1 + fl.length) % fl.length]; open(t.dir, t.p, t.s); };
      var nx = el('button', 'ib', '다음 파일 ▶'); nx.title = '이 폴더의 다음 파일: ' + fl[(at + 1) % fl.length].p; nx.onclick = function () { var t = fl[(at + 1) % fl.length]; open(t.dir, t.p, t.s); };
      nav.appendChild(pv); nav.appendChild(nx); nav.appendChild(el('span', 'meta', (at + 1) + ' / ' + fl.length + ' 파일 · ' + shortDir(S.dir) + ' (끝에서 누르면 처음으로)'));
      topEl.appendChild(nav);
    }
    topEl.appendChild(el('div', 'meta', shortDir(S.dir) + ' · ' + S.path));
  }
  function nextChange() {
    var sc = document.getElementById('scroll'); var rows = detailEl.querySelectorAll('tr.add, tr.del'); if (!rows.length) return;
    var top = sc.getBoundingClientRect().top + 8; var target = null;
    for (var i = 0; i < rows.length; i++) { if (rows[i].getBoundingClientRect().top > top + 24 && (i === 0 || rows[i - 1].nextElementSibling !== rows[i])) { target = rows[i]; break; } }
    if (!target) target = rows[0];
    sc.scrollTop += target.getBoundingClientRect().top - top - 4;
  }
  function codeTable(rows, onlyChanges) {
    var keep = null;
    if (onlyChanges) { keep = new Array(rows.length).fill(false); rows.forEach(function (r, i) { if (r[0] !== ' ') for (var k = Math.max(0, i - 3); k <= Math.min(rows.length - 1, i + 3); k++) keep[k] = true; }); }
    var table = el('table', 'code'); var tb = document.createElement('tbody'); table.appendChild(tb);
    var gap = false;
    rows.forEach(function (r, i) {
      if (keep && !keep[i]) { if (!gap) { var g = document.createElement('tr'); g.className = 'gap'; var gc = el('td', null, '⋯'); gc.colSpan = 3; g.appendChild(gc); tb.appendChild(g); gap = true; } return; }
      gap = false;
      var tr = document.createElement('tr'); tr.className = r[0] === '+' ? 'add' : r[0] === '-' ? 'del' : '';
      tr.appendChild(el('td', 'ln', r[0] === '-' ? '' : String(r[2])));
      tr.appendChild(el('td', 'mk', r[0] === ' ' ? '' : r[0]));
      tr.appendChild(el('td', 'tx', r[3] === '' ? ' ' : r[3]));
      tb.appendChild(tr);
    });
    return table;
  }
  function renderDetailBody() {
    detailEl.textContent = '';
    if (!cur) { detailEl.appendChild(el('div', 'empty', '불러오는 중…')); return; }
    if (cur.binary) { detailEl.appendChild(el('div', 'empty', '이진 파일이라 내용을 보여 줄 수 없습니다.')); return; }
    if (cur.truncated) detailEl.appendChild(el('div', 'meta err', '파일이 커서 앞부분만 보여 줍니다.'));
    if (S.mode === 'md' && cur.raw !== undefined) {
      var box = el('div', 'md', '렌더링하는 중…'); detailEl.appendChild(box);
      window.ctm.renderMarkdown(cur.raw).then(function (html) { box.innerHTML = html; box.querySelectorAll('a[data-url]').forEach(function (a) { a.onclick = function (e) { e.preventDefault(); window.ctm.open(a.getAttribute('data-url')); }; }); })
        .catch(function (e) { box.textContent = '렌더링하지 못했습니다: ' + e.message; });
      if (cur.status === 'D') box.insertAdjacentHTML('beforebegin', '<div class="meta err">삭제된 파일입니다(지우기 전 내용).</div>');
      return;
    }
    detailEl.appendChild(codeTable(cur.rows, S.mode === 'diff'));
    if (!cur.rows.length) detailEl.appendChild(el('div', 'empty', '빈 파일입니다.'));
  }
  function renderDetail() {
    renderDetailTop();
    if (cur && cur.path === S.path) { renderDetailBody(); return; }
    cur = null; renderDetailBody();
    var want = S.path;
    call({ op: 'file', dir: S.dir, path: S.path, st: S.st, scope: S.scope }).then(function (r) { if (S.path !== want) return; cur = r; renderDetailBody(); })
      .catch(function (e) { detailEl.textContent = ''; detailEl.appendChild(el('div', 'meta err', '파일을 불러오지 못했습니다: ' + e.message)); });
  }
  function renderAll() {
    topEl.textContent = '';
    if (S.view === 'detail' && S.dir && S.path) { listEl.hidden = true; detailEl.hidden = false; renderDetail(); }
    else { S.view = 'list'; listEl.hidden = false; detailEl.hidden = true; renderTop(); renderList(); }
  }
  // 보이는 높이에 맞춰 위쪽은 고정하고 아래만 스크롤(깃 그래프 예제와 같은 방식)
  function fit(h) { root.style.setProperty('--vh', Math.max(240, h - 8) + 'px'); }
  if (window.ctm && window.ctm.onViewport) window.ctm.onViewport(fit);
  renderAll();
}

(async () => {
  if (REQ) {
    let req; try { req = JSON.parse(REQ); } catch { fail('요청을 해석하지 못했습니다'); }
    if (!req || typeof req !== 'object') fail('요청 형식이 맞지 않습니다');
    if (req.op === 'list') { const scope = normScope(req.scope); console.log(JSON.stringify({ ok: true, scope, dirs: await collect(scope), at: new Date().toTimeString().slice(0, 5) })); return; }
    if (req.op === 'file') {
      const allowed = await sources();
      const src = allowed.find(s => norm(s.dir) === norm(String(req.dir || '')));
      if (!src) fail('이 팀장이 볼 수 있는 폴더가 아닙니다');
      if (!validRel(req.path)) fail('경로가 올바르지 않습니다');
      const st = ['M', 'A', 'D', 'R', '?'].includes(req.st) ? req.st : 'M';
      console.log(JSON.stringify(await fileDetail(src.dir, req.path, st, normScope(req.scope))));
      return;
    }
    fail('알 수 없는 요청입니다');
  }
  const dirs = await collect('branch');
  const css = [
    'html,body{overflow:hidden}body{margin:0;padding:0 !important}',
    '#app{display:flex;flex-direction:column;height:var(--vh,560px);min-height:0;font-size:12px}',
    '#top{flex:none;position:relative;z-index:5;background:var(--bg);padding:2px 0 4px;border-bottom:1px solid var(--border)}',
    '#scroll{flex:1;min-height:0;overflow:auto;padding-top:6px}',
    '.info{display:flex;align-items:center;gap:8px;font-size:11px;color:var(--text-soft);margin-bottom:4px}',
    '.bbar{display:flex;gap:6px;align-items:center;margin:4px 0}',
    '.bbar input{flex:1;min-width:0;background:var(--surface-2);border:1px solid var(--border-2);color:var(--text);border-radius:4px;padding:3px 6px;font-size:11px}',
    '.ib{background:var(--border-2);color:var(--text);border:0;border-radius:4px;padding:2px 8px;font-size:11px;cursor:pointer}.ib:disabled{opacity:.5;cursor:default}',
    '.dtitle{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}',
    '.chips{display:flex;flex-wrap:wrap;gap:4px;margin:2px 0}',
    '.chip{background:var(--surface-2);color:var(--text);border:1px solid var(--border-2);border-radius:10px;padding:1px 8px;font-size:11px;cursor:pointer}.chip.on{background:var(--accent-3,#3b82f6);color:#fff;border-color:transparent}',
    '.sec{display:flex;flex-wrap:wrap;gap:2px 6px;align-items:baseline;padding:4px 2px;margin-top:6px;border-bottom:1px solid var(--border);cursor:pointer}',
    '.sec .role{background:var(--border-2);border-radius:4px;padding:0 5px;font-size:10px;white-space:nowrap}.sec .arrow{flex:none}.sec b{word-break:break-all}',
    '.meta{color:var(--text-soft);font-size:10px}.sec .meta{white-space:nowrap}.meta.err{color:#f85149}',
    '.frow{display:flex;gap:6px;align-items:baseline;padding:2px 4px;cursor:pointer;border-radius:3px}.frow:hover{background:var(--surface-2)}',
    '.st{flex:none;width:16px;text-align:center;border-radius:3px;font-size:10px;font-weight:700;line-height:15px}',
    '.stM{background:#d29922aa}.stA,.stN{background:#3fb950aa}.stD{background:#f85149aa}.stR{background:#58a6ffaa}',
    '.fname{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.fdir{color:var(--text-soft)}.dirty{flex:none;color:#d29922;font-size:9px}',
    '.empty{color:var(--text-soft);padding:10px 4px}',
    'table.code{border-collapse:collapse;width:100%;font-family:Consolas,monospace;font-size:11px}',
    'table.code td{padding:0 4px;vertical-align:top}.ln{color:var(--text-soft);text-align:right;width:38px;user-select:none}.mk{width:12px;text-align:center;user-select:none}',
    'table.code td.tx{white-space:pre-wrap;word-break:break-all}',
    'tr.add{background:#2ea04326}tr.del{background:#f8514926}tr.add .mk{color:#3fb950}tr.del .mk{color:#f85149}tr.gap td{color:var(--text-soft);text-align:center}',
    '.md{padding:4px 6px;line-height:1.55;font-size:12px}.md h2{font-size:17px;margin:14px 0 6px;border-bottom:1px solid var(--border);padding-bottom:3px}.md h3{font-size:15px;margin:12px 0 5px}.md h4{font-size:13px;margin:10px 0 4px}.md h5,.md h6{font-size:12px;margin:8px 0 3px}',
    '.md p{margin:6px 0}.md ul,.md ol{margin:4px 0;padding-left:20px}.md li{margin:2px 0}.md code{background:var(--surface-2);padding:0 4px;border-radius:3px;font-family:Consolas,monospace;font-size:11px}',
    '.md pre{background:var(--surface-2);border:1px solid var(--border);border-radius:4px;padding:6px 8px;overflow:auto}.md pre code{background:none;padding:0}',
    '.md blockquote{margin:6px 0;padding:2px 10px;border-left:3px solid var(--border-2);color:var(--text-soft)}.md hr{border:0;border-top:1px solid var(--border);margin:10px 0}',
    '.md table{border-collapse:collapse;margin:6px 0}.md th,.md td{border:1px solid var(--border-2);padding:3px 8px}.md th{background:var(--surface-2)}.md a{color:var(--accent-3,#58a6ff)}',
  ].join('\n');
  const data = { lead: process.env.CTM_LEAD_LABEL || '', scope: 'branch', dirs, at: new Date().toTimeString().slice(0, 5) };
  console.log('<style>' + css + '</style>');
  console.log('<div id="app"><div id="top"></div><div id="scroll"><div id="list"></div><div id="detail" hidden></div></div></div>');
  console.log('<script type="application/json" id="data">' + JSON.stringify(data).replace(/</g, '\\u003c') + '</script>');
  console.log('<script>(' + frameMain.toString() + ')()</script>');
})().catch(e => { console.log(REQ ? JSON.stringify({ ok: false, error: String((e && e.message) || e) }) : '<pre style="color:#f85149;white-space:pre-wrap">' + esc((e && e.stack) || e) + '</pre>'); });
`;
document.getElementById('ps-example-changes-btn').addEventListener('click', () => {
  if (psScript.value.trim() && !confirm('입력해 둔 스크립트를 예제로 바꿉니다. 계속할까요?')) return;
  psInterp.value = 'node'; psFormat.value = 'html'; psAllowJs.checked = true; updatePsJsUi(); psTimeout.value = 40000; psScript.value = PS_EXAMPLE_CHANGES_JS; clearPsTest();
  if (!psName.value.trim()) psName.value = '작업 중 변경 보기';
});
document.getElementById('ps-example-graph-team-btn').addEventListener('click', () => {
  if (psScript.value.trim() && !confirm('입력해 둔 스크립트를 예제로 바꿉니다. 계속할까요?')) return;
  psInterp.value = 'node'; psFormat.value = 'html'; psAllowJs.checked = true; updatePsJsUi(); psTimeout.value = 40000; psScript.value = PS_EXAMPLE_GRAPH_TEAM_JS; clearPsTest();
  if (!psName.value.trim()) psName.value = '깃 그래프(팀장+팀원)';
});
document.getElementById('ps-example-graph-js-btn').addEventListener('click', () => {
  if (psScript.value.trim() && !confirm('입력해 둔 스크립트를 예제로 바꿉니다. 계속할까요?')) return;
  psInterp.value = 'node'; psFormat.value = 'html'; psAllowJs.checked = true; updatePsJsUi(); psTimeout.value = 15000; psScript.value = PS_EXAMPLE_GRAPH_JS; clearPsTest();
  if (!psName.value.trim()) psName.value = '깃 그래프(상호작용)';
});
// 시험 실행 결과: 실제로 패널에서 보일 모습(마크다운은 렌더링, HTML은 격리 프레임)을 미리 보여 주고, 표준 오류 출력은 따로 보여 준다.
function showPsTestResult(res) {
  const stderrBlock = res.stderr ? `[표준 오류 출력 — 시험 실행에서만 보입니다]\n${res.stderr}` : '';
  psTestPreview.hidden = false;
  if (res.format === 'html') { if (psJsOn()) renderJsFrame(psTestPreview, res.output, selectedLeadId, 'test'); else renderHtmlFrame(psTestPreview, res.output); }
  else psTestPreview.innerHTML = renderMarkdown(res.output);
  psTestOut.hidden = !stderrBlock; psTestOut.textContent = stderrBlock;
  psLastProblem = `${res.format === 'html' ? '(HTML 출력 앞부분)\n' : ''}${res.output.slice(0, 3000)}${stderrBlock ? `\n\n${stderrBlock}` : ''}`;
}
psTestPreview.addEventListener('click', async e => {
  const a = e.target.closest('a[data-url]');
  if (!a) return;
  e.preventDefault();
  try { await window.api.openExternalUrl(a.dataset.url); } catch (err) { console.error('링크 열기 실패:', err); }
});
async function runPsTest() {
  const btn = document.getElementById('ps-test-btn');
  const ran = psScript.value;
  btn.disabled = true; clearPsTest(); psTestOut.hidden = false; psTestOut.textContent = '실행하는 중...';
  try { showPsTestResult(await window.api.testPanelScript(psInterp.value, ran, Number(psTimeout.value) || PS_DEFAULT_TIMEOUT_MS, selectedLeadId, psFormat.value, psJsOn())); }
  catch (err) { psTestOut.hidden = false; psTestOut.textContent = errMsg(err); psLastProblem = errMsg(err); }
  finally { psLastRunScript = ran; btn.disabled = false; if (document.getElementById('ps-errors').open) loadPsErrors(); }
}
document.getElementById('ps-test-btn').addEventListener('click', () => { runPsTest(); });
// 최근 에러 보기 — 화면에서 사라진 스크립트 오류를 다시 볼 수 있게 백엔드가 파일에 남긴 기록을 보여 준다.
const PS_ERR_KIND = { spawn: '실행 실패', timeout: '시간 초과', overflow: '출력이 너무 커서 중단', exit: '비정상 종료', stderr: '오류 출력(정상 종료)' };
async function loadPsErrors() {
  const body = document.getElementById('ps-errors-body');
  let list;
  try { list = await window.api.getPanelScriptErrors(); } catch (err) { body.textContent = `불러오지 못했습니다: ${errMsg(err)}`; return; }
  document.getElementById('ps-errors-summary').textContent = `🕘 최근 에러 보기${list.length ? ` (${list.length})` : ''}`;
  if (!list.length) { body.innerHTML = '<p class="empty-hint">기록된 에러가 없습니다.</p>'; return; }
  const t = ms => new Date(ms).toLocaleString();
  body.innerHTML = list.map(e => `<div class="ps-err ${e.kind === 'stderr' ? 'warn' : ''}">
    <div class="ps-err-head"><strong>${escapeHtml(e.slotName)}</strong><span>${escapeHtml(PS_ERR_KIND[e.kind] || e.kind)}</span><span>${e.source === 'test' ? '시험 실행' : '패널'}</span><span>${e.count > 1 ? `${e.count}회 · ${escapeHtml(t(e.at))} ~ ${escapeHtml(t(e.lastAt))}` : escapeHtml(t(e.at))}</span></div>
    <pre>${escapeHtml(e.detail)}</pre></div>`).join('');
}
document.getElementById('ps-errors').addEventListener('toggle', e => { if (e.target.open) loadPsErrors(); });
document.getElementById('ps-errors-refresh').addEventListener('click', loadPsErrors);
document.getElementById('ps-errors-clear').addEventListener('click', async () => {
  try { await window.api.clearPanelScriptErrors(); } catch (err) { psStatus.textContent = errMsg(err); }
  loadPsErrors();
});
document.getElementById('ps-fix-btn').addEventListener('click', async e => {
  const btn = e.currentTarget;
  if (!psScript.value.trim()) { psStatus.textContent = '고칠 스크립트가 없습니다.'; return; }
  if (!psLastProblem.trim()) { psStatus.textContent = '먼저 "▶ 시험 실행"으로 문제가 나오는 결과를 만든 뒤 눌러 주세요.'; return; }
  btn.disabled = true; psStatus.textContent = 'AI가 시험 실행 결과를 보고 스크립트를 고치는 중입니다(Esc로 취소)...';
  const busyDone = aiBusyStart('AI가 스크립트를 고치는 중입니다');
  const gen = psFormGen;
  try {
    const fixed = await window.api.fixPanelScript(psScript.value, psLastProblem, document.getElementById('ps-gen-request').value, psInterp.value, document.getElementById('ps-gen-model').value, psFormat.value, psJsOn());
    if (gen !== psFormGen) { psStatus.textContent = 'AI가 고치는 동안 다른 슬롯으로 옮겨서 그 결과는 버렸습니다.'; return; }
    psRememberBeforeAi();
    psScript.value = psAiScript = fixed;
    psRenderAiMeta(psPrev ? psPrev.script : '', fixed);
    if (psAutoTestOn()) { busyDone(); await runPsTest(); }
    psStatus.textContent = '고쳤습니다. 코드를 읽어 보고 다시 "▶ 시험 실행"으로 확인하세요(아직 저장되지 않았습니다).';
  } catch (err) { psStatus.textContent = errMsg(err); }
  finally { busyDone(); btn.disabled = false; }
});
document.getElementById('ps-gen-btn').addEventListener('click', async e => {
  const btn = e.currentTarget;
  const request = document.getElementById('ps-gen-request').value.trim();
  if (!request) { psStatus.textContent = '만들고 싶은 내용을 먼저 적어 주세요.'; return; }
  if (psScript.value.trim() && !confirm('입력해 둔 스크립트가 AI가 만든 것으로 바뀝니다. 계속할까요?')) return;
  btn.disabled = true; psStatus.textContent = 'AI가 스크립트를 만드는 중입니다(Esc로 취소)...';
  const busyDone = aiBusyStart('AI가 스크립트를 만드는 중입니다');
  const gen = psFormGen;
  try {
    const generated = await window.api.generatePanelScript(request, psInterp.value, document.getElementById('ps-gen-model').value, psFormat.value, psJsOn());
    if (gen !== psFormGen) { psStatus.textContent = 'AI가 만드는 동안 다른 슬롯으로 옮겨서 그 결과는 버렸습니다.'; return; }
    psRememberBeforeAi();
    psScript.value = psAiScript = generated;
    psHistory = [request];
    psRenderAiMeta(psPrev ? psPrev.script : '', generated);
    psStatus.textContent = '만들었습니다. 코드를 읽어 보고, 시험 실행으로 확인한 뒤 저장하세요(아직 저장되지 않았습니다).';
    if (!psName.value.trim()) psName.value = request.slice(0, 30);
  } catch (err) { psStatus.textContent = errMsg(err); }
  finally { busyDone(); btn.disabled = false; }
});
// AI 작업 중 "스크립트 설정" 영역만 막는 표시: 경과 시간을 1초마다 올려 "돌아가는 중"임을 보여 준다. 반환값을 호출하면 닫힌다.
// 요소는 사라지지 않으므로 다른 탭에 갔다 돌아와도 작업 중이면 그대로 보인다.
function aiBusyStart(title) {
  const box = document.getElementById('ai-busy');
  const t0 = Date.now();
  const timeEl = document.getElementById('ai-busy-time');
  document.getElementById('ai-busy-title').textContent = title;
  const tick = () => { timeEl.textContent = `${Math.floor((Date.now() - t0) / 1000)}초 경과 · 보통 10~60초 (시간 제한 없음)`; };
  tick();
  const timer = setInterval(tick, 1000);
  box.hidden = false;
  return () => { clearInterval(timer); box.hidden = true; };
}
// 작업 중 취소: 버튼 또는 Esc. 모델 호출 프로세스를 멈추고, 호출한 쪽은 "사용자가 취소했습니다" 오류로 정리된다.
async function cancelAiWork() {
  const box = document.getElementById('ai-busy');
  if (box.hidden) return;
  try { await window.api.cancelAi(); } catch (err) { console.error('AI 작업 취소 실패:', err); }
}
document.getElementById('ai-busy-cancel').addEventListener('click', cancelAiWork);
document.addEventListener('keydown', e => {
  if (e.key === 'Escape' && !e.defaultPrevented && !document.getElementById('ai-busy').hidden) { e.preventDefault(); cancelAiWork(); }
});
// AI가 스크립트를 바꾸기 직전 내용(과 그때까지의 요청 이력)을 한 단계 보관해 되돌릴 수 있게 한다(만들기·수정·고치기 모두).
const psUndoBtn = document.getElementById('ps-undo-btn');
function psRememberBeforeAi() { psPrev = psScript.value.trim() ? { script: psScript.value, history: [...psHistory] } : null; psUndoBtn.hidden = psPrev === null; }
function psResetAiState() {
  psHistory = []; psPrev = null; psLastRunScript = '';
  psUndoBtn.hidden = true;
  document.getElementById('ps-history').hidden = true;
  document.getElementById('ps-diff').hidden = true;
}
function psAutoTestOn() { return document.getElementById('ps-auto-test').checked; }
{
  const box = document.getElementById('ps-auto-test');
  try { box.checked = localStorage.getItem('ctm.psAutoTest') === '1'; } catch { /* 저장 안 돼도 꺼진 채로 시작 */ }
  box.addEventListener('change', () => { try { localStorage.setItem('ctm.psAutoTest', box.checked ? '1' : '0'); } catch { /* 이번 화면에서만 적용 */ } });
}
// 이번 편집에서 한 요청 목록과 "바뀐 부분 보기"(전후 차이)를 갱신한다. before가 비어 있으면(처음 만든 경우) 차이는 숨긴다.
function psRenderAiMeta(before, after) {
  const hist = document.getElementById('ps-history');
  hist.hidden = psHistory.length === 0;
  hist.textContent = psHistory.length
    ? `이번 편집에서 AI에게 한 요청 ${psHistory.length}개 — 다음 "AI로 수정"에 함께 전달됩니다: ` + psHistory.map((h, i) => `${i + 1}) ${h.length > 40 ? h.slice(0, 40) + '…' : h}`).join(' · ')
    : '';
  const box = document.getElementById('ps-diff');
  if (!String(before).trim() || before === after) { box.hidden = true; return; }
  const lines = diffLines(before, after);
  const { added, removed } = summarizeDiff(lines);
  document.getElementById('ps-diff-sum').textContent = `바뀐 부분 보기 — +${added}줄 / −${removed}줄 (아직 저장되지 않았습니다)`;
  const keep = lines.map(() => false);
  lines.forEach((l, i) => { if (l.type !== 'same') for (let k = Math.max(0, i - 2); k <= Math.min(lines.length - 1, i + 2); k++) keep[k] = true; });
  let out = '', gap = false;
  lines.forEach((l, i) => {
    if (!keep[i]) { if (!gap) { out += '<span class="ps-diff-gap">⋯</span>'; gap = true; } return; }
    gap = false;
    out += `<span class="ps-diff-${l.type}">${l.type === 'add' ? '+' : l.type === 'del' ? '−' : ' '} ${escapeHtml(l.text)}</span>`;
  });
  document.getElementById('ps-diff-body').innerHTML = out;
  box.hidden = false; box.open = true;
}
psUndoBtn.addEventListener('click', () => {
  if (!psPrev) return;
  psScript.value = psPrev.script; psHistory = psPrev.history; psAiScript = ''; psPrev = null; psUndoBtn.hidden = true;
  psRenderAiMeta('', '');
  psStatus.textContent = 'AI가 바꾸기 전 스크립트로 되돌렸습니다(아직 저장되지 않았습니다).';
});
document.getElementById('ps-modify-btn').addEventListener('click', async e => {
  const btn = e.currentTarget;
  const change = document.getElementById('ps-gen-request').value.trim();
  if (!psScript.value.trim()) { psStatus.textContent = '수정할 스크립트가 없습니다. 비어 있으면 "AI로 만들기"를 쓰세요.'; return; }
  if (!change) { psStatus.textContent = '바꾸고 싶은 내용을 위 입력칸에 먼저 적어 주세요.'; return; }
  btn.disabled = true; psStatus.textContent = 'AI가 지금 스크립트를 바탕으로 수정하는 중입니다(Esc로 취소)...';
  const busyDone = aiBusyStart('AI가 스크립트를 수정하는 중입니다');
  const gen = psFormGen;
  try {
    const before = psScript.value;
    const lastRun = psLastRunScript === before ? psLastProblem : ''; // 지금 스크립트로 한 시험 실행일 때만 결과를 같이 보낸다
    const code = await window.api.modifyPanelScript(before, change, psHistory, lastRun, psInterp.value, document.getElementById('ps-gen-model').value, psFormat.value, psJsOn());
    if (gen !== psFormGen) { psStatus.textContent = 'AI가 수정하는 동안 다른 슬롯으로 옮겨서 그 결과는 버렸습니다.'; return; }
    psPrev = { script: before, history: [...psHistory] }; psUndoBtn.hidden = false;
    psHistory.push(change);
    psScript.value = psAiScript = code;
    psRenderAiMeta(before, code);
    document.getElementById('ps-gen-request').value = ''; // 다음 변경을 바로 적을 수 있게 비운다(이번 요청은 이력에 남는다)
    psStatus.textContent = '수정했습니다. 아래 "바뀐 부분 보기"와 코드를 읽어 보고 "▶ 시험 실행"으로 확인하세요(아직 저장되지 않았습니다. 마음에 안 들면 "↩ 되돌리기").';
    if (psAutoTestOn()) { busyDone(); await runPsTest(); psStatus.textContent += ' — 자동 시험 실행을 했습니다.'; }
  } catch (err) { psStatus.textContent = errMsg(err); }
  finally { busyDone(); btn.disabled = false; }
});
document.querySelector('.tab-btn[data-tab="app-settings"]').addEventListener('click', loadPanelConfig);
resetPsForm();
loadPanelConfig();

// ---------------- 공통 스킬(앱 설정 탭) ----------------
// 등록한 스킬은 모든 팀장이 쓴다(~/.claude/skills에 설치 + 팀장에게 안내) — 자세한 동작은 src-tauri/src/app_skills.rs 맨 위 설명 참고.
const skillsListEl = document.getElementById('skills-list');
const skillImportEl = document.getElementById('skill-import-select');
const skillNameEl = document.getElementById('skill-name-input');
const skillDescEl = document.getElementById('skill-desc-input');
const skillContentEl = document.getElementById('skill-content-input');
const skillSaveBtn = document.getElementById('skill-save-btn');
const skillCancelBtn = document.getElementById('skill-cancel-btn');
const skillStatusEl = document.getElementById('skill-status');
let appSkills = [];
let editingSkillId = null;

function renderSkillList() {
  skillsListEl.innerHTML = appSkills.map(s => `
    <div class="skill-item ${s.enabled ? '' : 'off'}">
      <label title="끄면 팀장 안내에서 빠지고 설치된 파일도 지워집니다"><input type="checkbox" data-skill-toggle="${escapeHtml(s.id)}" ${s.enabled ? 'checked' : ''} /> ${escapeHtml(s.name)}</label>
      <span class="skill-desc" title="${escapeHtml(s.description)}">${escapeHtml(s.description || '(설명 없음)')}</span>
      <label class="skill-global" title="켜면 ~/.claude/skills에도 설치되어 이 앱과 무관한 claude 세션에서도 Skill 도구로 쓸 수 있습니다"><input type="checkbox" data-skill-global="${escapeHtml(s.id)}" ${s.global ? 'checked' : ''} ${s.enabled ? '' : 'disabled'} /> 전역</label>
      <button data-skill-edit="${escapeHtml(s.id)}">수정</button>
      <button data-skill-del="${escapeHtml(s.id)}">삭제</button>
    </div>`).join('');
}

async function loadSkills() {
  try { appSkills = await window.api.getAppSkills(); } catch (err) { skillStatusEl.textContent = `스킬 목록을 불러오지 못했습니다: ${errMsg(err)}`; return; }
  renderSkillList();
  try {
    const existing = await window.api.listUserSkills();
    skillImportEl.innerHTML = '<option value="">기존 스킬에서 불러오기…</option>' + existing.map(s => `<option value="${escapeHtml(s.name)}">${escapeHtml(s.name)}${s.description ? ' — ' + escapeHtml(s.description.slice(0, 40)) : ''}</option>`).join('');
  } catch { /* 불러오기 목록은 없어도 된다 */ }
}

function resetSkillForm() {
  editingSkillId = null;
  skillNameEl.value = ''; skillNameEl.readOnly = false;
  skillDescEl.value = ''; skillContentEl.value = ''; skillImportEl.value = '';
  skillSaveBtn.textContent = '스킬 추가';
  skillCancelBtn.hidden = true;
}

skillImportEl.addEventListener('change', async () => {
  if (!skillImportEl.value || editingSkillId) return;
  try {
    const s = await window.api.readUserSkill(skillImportEl.value);
    if (!s) { skillStatusEl.textContent = '그 스킬을 읽지 못했습니다.'; return; }
    skillNameEl.value = s.name; skillDescEl.value = s.description; skillContentEl.value = s.content;
    skillStatusEl.textContent = '불러왔습니다. 같은 이름은 등록할 수 없으니 이름을 바꿔서 추가하세요(원본은 건드리지 않습니다).';
  } catch (err) { skillStatusEl.textContent = `불러오지 못했습니다: ${errMsg(err)}`; }
});

skillSaveBtn.addEventListener('click', async () => {
  skillSaveBtn.disabled = true;
  skillStatusEl.textContent = '저장하는 중...';
  try {
    appSkills = editingSkillId
      ? await window.api.updateAppSkill(editingSkillId, skillDescEl.value, skillContentEl.value)
      : await window.api.addAppSkill(skillNameEl.value, skillDescEl.value, skillContentEl.value);
    renderSkillList();
    resetSkillForm();
    skillStatusEl.textContent = '저장했습니다. 팀장들에게 알렸습니다.';
    setTimeout(() => { skillStatusEl.textContent = ''; }, 3000);
    loadSkills();
  } catch (err) {
    skillStatusEl.textContent = errMsg(err);
  } finally {
    skillSaveBtn.disabled = false;
  }
});
skillCancelBtn.addEventListener('click', () => { resetSkillForm(); skillStatusEl.textContent = ''; });

skillsListEl.addEventListener('click', async e => {
  const editBtn = e.target.closest('[data-skill-edit]');
  if (editBtn) {
    const s = appSkills.find(x => x.id === editBtn.dataset.skillEdit);
    if (!s) return;
    editingSkillId = s.id;
    skillNameEl.value = s.name; skillNameEl.readOnly = true;
    skillDescEl.value = s.description; skillContentEl.value = s.content;
    skillSaveBtn.textContent = '수정 저장'; skillCancelBtn.hidden = false;
    skillStatusEl.textContent = `"${s.name}" 수정 중 — 이름은 바꿀 수 없습니다(바꾸려면 삭제 후 새로 추가).`;
    return;
  }
  const delBtn = e.target.closest('[data-skill-del]');
  if (delBtn) {
    if (!delBtn.classList.contains('confirm')) {
      delBtn.classList.add('confirm'); delBtn.textContent = '정말 삭제';
      setTimeout(() => { delBtn.classList.remove('confirm'); delBtn.textContent = '삭제'; }, 3000);
      return;
    }
    try { appSkills = await window.api.deleteAppSkill(delBtn.dataset.skillDel); renderSkillList(); skillStatusEl.textContent = '삭제했습니다. 팀장들에게 알렸습니다.'; }
    catch (err) { skillStatusEl.textContent = errMsg(err); }
  }
});
skillsListEl.addEventListener('change', async e => {
  const g = e.target.closest('[data-skill-global]');
  if (g) {
    try { appSkills = await window.api.toggleAppSkillGlobal(g.dataset.skillGlobal); renderSkillList(); skillStatusEl.textContent = ''; }
    catch (err) { skillStatusEl.textContent = errMsg(err); g.checked = !g.checked; }
    return;
  }
  const t = e.target.closest('[data-skill-toggle]');
  if (!t) return;
  try { appSkills = await window.api.toggleAppSkill(t.dataset.skillToggle); renderSkillList(); skillStatusEl.textContent = ''; }
  catch (err) { skillStatusEl.textContent = errMsg(err); t.checked = !t.checked; }
});
document.querySelector('.tab-btn[data-tab="app-settings"]').addEventListener('click', loadSkills);
loadSkills();

// ---------------- 앱 버전 · 새 버전 확인 ----------------
// 헤더의 버전 표시를 누르면 GitHub 최신 릴리스와 비교한다. 시작 직후와 6시간마다 조용히 확인하고(실패·릴리스 없음은 알리지 않는다), 새 버전이 있으면
// 배너로 알린다 — 자동 설치는 하지 않고 릴리스 페이지를 열어 준다. "이 버전 알림 끄기"는 그 버전에 대해서만 이 PC에 기억한다.
const versionBtnEl = document.getElementById('version-btn');
const updateBannerEl = document.getElementById('update-banner');
const DISMISSED_UPDATE_KEY = 'ctm.dismissedUpdateVersion';
let appVersion = '';
let infoBannerTimer = null;

function dismissedUpdateVersion() {
  try { return localStorage.getItem(DISMISSED_UPDATE_KEY) || ''; } catch { return ''; }
}

function showUpdateBanner(html, kind, autoHideMs) {
  clearTimeout(infoBannerTimer);
  updateBannerEl.innerHTML = `<div class="update-card ${kind}">${html}<button class="update-close" data-update-close title="닫기">✕</button></div>`;
  if (autoHideMs) infoBannerTimer = setTimeout(() => { updateBannerEl.innerHTML = ''; }, autoHideMs);
}

const aboutVersionEl = document.getElementById('about-version');
const aboutLatestEl = document.getElementById('about-latest');
const aboutCheckBtn = document.getElementById('about-check-btn');
const aboutOpenBtn = document.getElementById('about-open-release-btn');
const aboutStatusEl = document.getElementById('about-update-status');
const autoUpdateCheckEl = document.getElementById('auto-update-check-input');
const AUTO_UPDATE_KEY = 'ctm.autoUpdateCheck';
let lastReleaseUrl = null;

function autoUpdateCheckEnabled() {
  try { return localStorage.getItem(AUTO_UPDATE_KEY) !== 'off'; } catch { return true; }
}
autoUpdateCheckEl.checked = autoUpdateCheckEnabled();
autoUpdateCheckEl.addEventListener('change', () => {
  try { localStorage.setItem(AUTO_UPDATE_KEY, autoUpdateCheckEl.checked ? 'on' : 'off'); } catch { /* 저장 실패해도 이번 실행에서는 적용 */ }
});

// 앱 설정 탭의 "앱 정보 · 업데이트" 칸을 확인 결과로 채운다. manual이면 결과 문장도 보여준다.
function renderAboutUpdate(r, manual) {
  aboutVersionEl.textContent = `v${r.current}`;
  const checkedAt = new Date().toLocaleTimeString('ko-KR');
  if (r.error) {
    aboutLatestEl.textContent = '확인하지 못했습니다';
    if (manual) aboutStatusEl.textContent = r.error;
  } else if (r.noRelease) {
    aboutLatestEl.textContent = '아직 GitHub에 올라온 릴리스가 없습니다';
    if (manual) aboutStatusEl.textContent = `${checkedAt} 확인 — 새 버전을 알려면 저장소에 릴리스가 올라와 있어야 합니다.`;
  } else {
    const when = r.publishedAt ? ` (${String(r.publishedAt).slice(0, 10)})` : '';
    aboutLatestEl.textContent = `${r.latest}${when}`;
    if (manual) aboutStatusEl.textContent = r.updateAvailable ? `${checkedAt} 확인 — 새 버전이 있습니다.` : `${checkedAt} 확인 — 최신 버전입니다.`;
  }
  lastReleaseUrl = r.url || null;
  aboutOpenBtn.hidden = !(r.updateAvailable && r.url);
}

async function runUpdateCheck(manual) {
  if (manual) { aboutCheckBtn.disabled = true; aboutStatusEl.textContent = '확인하는 중...'; }
  try {
    const r = await window.api.checkForUpdate();
    renderAboutUpdate(r, manual);
    if (r.updateAvailable) {
      versionBtnEl.classList.add('has-update');
      versionBtnEl.title = `새 버전 ${r.latest}이(가) 있습니다 — 누르면 앱 설정 탭에서 확인합니다`;
      if (!manual && dismissedUpdateVersion() === r.latest) return;
      const when = r.publishedAt ? ` · ${escapeHtml(String(r.publishedAt).slice(0, 10))}` : '';
      showUpdateBanner(
        `<span>🆕 새 버전 <strong>${escapeHtml(r.latest)}</strong>이(가) 나왔습니다 (현재 ${escapeHtml(r.current)}${when})</span>` +
          (r.url ? `<button data-update-open="${escapeHtml(r.url)}">릴리스 페이지 열기</button>` : '') +
          `<button data-update-skip="${escapeHtml(r.latest)}">이 버전 알림 끄기</button>`,
        'available', 0);
    } else {
      versionBtnEl.classList.remove('has-update');
      versionBtnEl.title = '앱 버전 — 누르면 앱 설정 탭에서 새 버전을 확인합니다';
    }
  } catch (err) {
    if (manual) aboutStatusEl.textContent = `업데이트 확인에 실패했습니다: ${errMsg(err)}`;
  } finally {
    aboutCheckBtn.disabled = false;
  }
}

// ---- 실행 환경 점검(claude·node·설치 파일) — 문제가 있을 때만 위쪽에 안내한다. 세션 동안 닫을 수 있고, "다시 확인"으로 고친 뒤 바로 확인할 수 있다 ----
const envBannerEl = document.getElementById('env-banner');
let envBannerDismissed = false;
async function runEnvironmentCheck() {
  let r;
  try { r = await window.api.checkEnvironment(); } catch (err) { console.warn('환경 점검 실패:', err); return; }
  const problems = [];
  for (const [label, t] of [['claude CLI', r.claude], ['claude 기능', r.claudeFeatures], ['Node.js', r.node]]) {
    if (!t) continue;
    // 문제 문장이 이미 "claude CLI를…"처럼 이름으로 시작하면 "claude CLI: claude CLI를…"처럼 겹치지 않게 접두를 붙이지 않는다.
    if (t.problem) problems.push({ blocking: t.blocking, text: t.problem.startsWith(label) ? t.problem : `${label}${t.version ? ` ${t.version}` : ''}: ${t.problem}` });
  }
  for (const res of r.resources || []) if (res.problem) problems.push({ blocking: true, text: res.problem });
  if (!problems.length || envBannerDismissed && problems.every(p => !p.blocking)) { envBannerEl.innerHTML = ''; return; }
  const blocking = problems.some(p => p.blocking);
  envBannerEl.innerHTML = `<div class="env-card ${blocking ? 'error' : ''}">
    <strong>${blocking ? '⚠ 이 PC에서 앱이 제대로 일하지 못합니다' : 'ℹ 참고'}</strong>
    <ul>${problems.map(p => `<li>${escapeHtml(p.text)}</li>`).join('')}</ul>
    <button class="env-recheck" data-env-recheck>다시 확인</button>
    <button class="env-close" data-env-close title="닫기">✕</button>
  </div>`;
}
envBannerEl.addEventListener('click', e => {
  if (e.target.closest('[data-env-close]')) { envBannerDismissed = true; envBannerEl.innerHTML = ''; return; }
  if (e.target.closest('[data-env-recheck]')) { envBannerDismissed = false; runEnvironmentCheck(); }
});
runEnvironmentCheck();

aboutCheckBtn.addEventListener('click', () => runUpdateCheck(true));
aboutOpenBtn.addEventListener('click', async () => {
  if (!lastReleaseUrl) return;
  try { await window.api.openReleasePage(lastReleaseUrl); } catch (err) { console.error('릴리스 페이지 열기 실패:', err); }
});
document.getElementById('reset-dismissed-btn').addEventListener('click', async () => {
  try { localStorage.removeItem('ctm.dismissedUnapprovedDirs'); localStorage.removeItem(DISMISSED_UPDATE_KEY); } catch { /* 접근 안 되면 지울 것도 없다 */ }
  document.getElementById('reset-dismissed-status').textContent = '숨긴 알림을 모두 되돌렸습니다.';
  setTimeout(() => { document.getElementById('reset-dismissed-status').textContent = ''; }, 3000);
  await refreshBoardNow();
  runUpdateCheck(false);
});

updateBannerEl.addEventListener('click', async e => {
  if (e.target.closest('[data-update-close]')) { clearTimeout(infoBannerTimer); updateBannerEl.innerHTML = ''; return; }
  const openBtn = e.target.closest('[data-update-open]');
  if (openBtn) { try { await window.api.openReleasePage(openBtn.dataset.updateOpen); } catch (err) { console.error('릴리스 페이지 열기 실패:', err); } return; }
  const skipBtn = e.target.closest('[data-update-skip]');
  if (skipBtn) {
    try { localStorage.setItem(DISMISSED_UPDATE_KEY, skipBtn.dataset.updateSkip); } catch { /* 저장 실패해도 이번에는 닫는다 */ }
    updateBannerEl.innerHTML = '';
  }
});

versionBtnEl.addEventListener('click', () => {
  document.querySelector('.tab-btn[data-tab="app-settings"]').click();
  runUpdateCheck(true);
});

(async () => {
  try {
    appVersion = await window.api.getAppVersion();
    // 같은 버전 번호로 여러 번 빌드해도 구분되도록 빌드 시각(내 PC 시간)을 같이 보인다. 못 읽으면 버전만.
    let stamp = '';
    try {
      const secs = Number(await window.api.getBuildTime());
      if (secs > 0) { const d = new Date(secs * 1000), p = n => String(n).padStart(2, '0'); stamp = `${p(d.getMonth() + 1)}/${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`; }
    } catch { /* 빌드 시각을 못 읽어도 버전은 보인다 */ }
    versionBtnEl.textContent = stamp ? `v${appVersion} · 빌드 ${stamp}` : `v${appVersion}`;
    aboutVersionEl.textContent = stamp ? `v${appVersion} (빌드 ${stamp})` : `v${appVersion}`;
  } catch { versionBtnEl.hidden = true; return; }
  if (autoUpdateCheckEnabled()) setTimeout(() => runUpdateCheck(false), 8000);
  setInterval(() => { if (autoUpdateCheckEnabled()) runUpdateCheck(false); }, 6 * 60 * 60 * 1000);
})();

// ---------------- 보내는 대상 표시 · 팀장별 입력 초안 · 자동 전환 보호 ----------------
// 팀장 선택이 사용자 모르게 바뀐 채 질문을 보내는 사고(사용자 지적)를 막는다: (1) 입력창 위에 보내는 대상을 항상 보여주고, (2) 쓰던 글을
// 팀장별로 따로 보관해서 선택이 바뀌면 입력창이 그 팀장의 글로 바뀌게 하며(엉뚱한 팀장에게 글이 따라가지 않는다), (3) 선택이 자동으로 바뀐
// 직후의 첫 전송은 한 번 더 확인한다.
const chatDrafts = new Map(); // leadId -> 입력창에 쓰다 만 글(앱이 켜져 있는 동안만 보관)
let draftOwnerId = null;      // 지금 입력창 내용이 속한 팀장
let autoSwitch = null;        // { at, fromId, toId, acknowledged } — 선택이 자동으로 바뀐 기록(사용자가 직접 고르면 지운다)
let selectedMissingSince = null;
const SELECTED_MISSING_GRACE_MS = 30000; // 선택한 팀장이 목록에서 잠깐 안 보여도 이 시간 동안은 선택을 유지한다
const AUTO_SWITCH_GUARD_MS = 120000;

function leadDisplayName(id) {
  const r = lastRows.find(x => x.isLead && x.id === id);
  return r ? (r.label || r.projectName || id) : (id || '(선택 없음)');
}

function migrateDraftId(oldId, newId) {
  if (!oldId || oldId === newId) return;
  if (chatDrafts.has(oldId)) { chatDrafts.set(newId, chatDrafts.get(oldId)); chatDrafts.delete(oldId); }
  if (draftOwnerId === oldId) draftOwnerId = newId;
}

function syncChatDraft() {
  if (draftOwnerId === selectedLeadId) return;
  if (draftOwnerId) {
    if (chatInputEl.value) chatDrafts.set(draftOwnerId, chatInputEl.value); else chatDrafts.delete(draftOwnerId);
  }
  chatInputEl.value = (selectedLeadId && chatDrafts.get(selectedLeadId)) || '';
  draftOwnerId = selectedLeadId;
}

function autoSwitchPending() {
  return !!autoSwitch && !autoSwitch.acknowledged && autoSwitch.toId === selectedLeadId && Date.now() - autoSwitch.at < AUTO_SWITCH_GUARD_MS;
}

function updateChatTarget() {
  if (!chatTargetEl) return;
  if (previousView) {
    // 3초마다 다시 그리면 누르는 순간 버튼이 바뀔 수 있어, 한 번만 그린다.
    if (chatTargetEl.className !== 'chat-target previous') {
      chatTargetEl.className = 'chat-target previous';
      chatTargetEl.innerHTML = '📖 이전 대화를 읽는 중이라 메시지를 보낼 수 없습니다. <button data-back-to-current>현재 대화로 돌아가기</button>';
    }
    return;
  }
  if (!selectedLeadId) { chatTargetEl.className = 'chat-target'; chatTargetEl.textContent = '보낼 팀장을 위에서 선택하세요'; return; }
  const name = leadDisplayName(selectedLeadId);
  const recent = !!autoSwitch && autoSwitch.toId === selectedLeadId && Date.now() - autoSwitch.at < AUTO_SWITCH_GUARD_MS;
  chatTargetEl.className = recent ? 'chat-target warn' : 'chat-target';
  const hint = recent && !autoSwitch.acknowledged ? ' — 맞으면 한 번 더 전송을 누르세요' : '';
  chatTargetEl.innerHTML = recent
    ? `⚠ 보내는 대상이 자동으로 바뀌었습니다: ${escapeHtml(leadDisplayName(autoSwitch.fromId))} → <strong>${escapeHtml(name)}</strong>${hint}`
    : `→ <strong>${escapeHtml(name)}</strong>에게 전송`;
}

async function selectLead(leadId, { previous = false } = {}) {
  autoSwitch = null; // 사용자가 직접 고른 선택
  selectedLeadId = leadId;
  previousView = null; // 팀장 카드를 누르면 항상 현재 대화부터 보여준다
  formMode = 'none';
  hideModal(restartLeadPanelEl);
  hideModal(endWorkPanelEl);
  setChatHtml(''); // 새 팀장의 대화를 불러오는 동안 이전 팀장의 대화가 잠깐 보이는 걸 막는다
  if (previous) openPreviousChats(); else await renderChat();
  // "이 팀장 전용" 템플릿 드롭다운은 selectedLeadId 기준으로 걸러지므로, 팀장을 바꿀 때마다
  // 다시 그려야 한다 — 안 그러면 예전에 선택돼있던(혹은 없던) 팀장 기준으로 필터링된 채 굳어버린다.
  rebuildMemberTemplateSelect();
  renderMemberRow(); // 팀원 목록도 폴링 안 기다리고 바로 갱신 — lastRows 캐시 기준이라 즉시 가능
  updateLeadSectionVisibility();
  updateMemberSectionVisibility();
  renderRequests(lastRequests); // 승인/종료 요청 카드는 선택한 팀장 것만 보인다 — 팀장을 바꾸면 바로 다시 그린다
  document.querySelectorAll('[data-lead]').forEach(el => {
    el.classList.toggle('selected', el.dataset.lead === leadId);
  });
}

// 첫 실행 시 자동으로 붙는 "/team-lead" 접두어와 사전승인 브리핑 블록은 실제로 claude에 보내는
// 내용에는 필요하지만, 화면에는 사용자가 실제로 입력한 지시만 보이는 게 깔끔하다.
function cleanPrompt(prompt) {
  let p = (prompt || '').replace(/^\/team-lead\s*/, '');
  const idx = p.indexOf('사전 승인된 팀원');
  if (idx !== -1) p = p.slice(0, idx).trim();
  return p || '(초기 지시 없음)';
}

// 팀장 세션의 트랜스크립트에는 사용자가 직접 타이핑한 메시지 말고도, Claude Code 하네스가
// 자동으로 주입하는 백그라운드 작업 완료 알림이나(<task-notification> XML 블록), 이 앱 자신이
// queueLeadNotice로 큐에 쌓아뒀다가 전달하는 [알림] 문구가 그대로 prompt로 남는다(실측: 실제
// 팀장 세션 트랜스크립트에서 두 패턴 다 확인). 사용자가 보낸 것처럼 "▸ "로 보이면 헷갈리므로
// 구분해서 표시한다.
function isAutoInjectedPrompt(prompt) {
  const p = (prompt || '').trim();
  if (!p) return false;
  // 대기 메시지 묶음 배달(main.ts combinePendingNoticeMessages)로 여러 건이 번호가 매겨져 하나의
  // turn으로 합쳐지면 이 패턴들이 문자열 맨 앞이 아니라 중간(예: "2) <task-notification>...")에
  // 올 수 있다 — startsWith 대신 문자열 어디에든 있으면 자동주입으로 인정한다(묶인 항목 중
  // 하나라도 자동주입이면 턴 전체를 자동주입으로 표시한다는 뜻이기도 하다).
  return p.includes('<task-notification>') || p.includes('[알림]');
}

// <task-notification> 블록은 task-id/tool-use-id/output-file 경로 등 잡음이 많아 그대로 보여주면
// 너무 길다 — 나오는 블록마다 status/summary 태그만 뽑아서 한 줄로 줄인다(실측 포맷:
// <status>completed</status><summary>Background command "..." completed (exit code 0)</summary>).
// 대기 메시지 묶음 배달 때문에 이 블록이 번호 매겨진 항목들 사이 어딘가에 끼어있을 수 있어서,
// 문자열 전체에서 찾은 블록을 전부(하나든 여럿이든) 제자리에서 축약하고 나머지 텍스트(번호,
// 다른 항목, [알림] 문구 등)는 그대로 둔다. 블록이 하나도 없으면(예: [알림]만 있는 경우) 원문
// 그대로 돌려준다 — [알림] 문구는 이미 짧은 한국어 문장이라 축약이 필요 없다.
function summarizeAutoInjectedPrompt(prompt) {
  const p = (prompt || '').trim();
  return p.replace(/<task-notification>[\s\S]*?<\/task-notification>/g, block => {
    const status = block.match(/<status>([\s\S]*?)<\/status>/)?.[1]?.trim();
    const summary = block.match(/<summary>([\s\S]*?)<\/summary>/)?.[1]?.trim();
    if (summary) return status ? `[${status}] ${summary}` : summary;
    return block.length > 150 ? `${block.slice(0, 150)}…` : block;
  });
}

// 트랜스크립트 한 턴의 prompt 줄을 렌더링한다 — 자동 주입된 것이면 🔔 아이콘과 다른 스타일
// (.chat-prompt-auto)로, 사용자가 직접 친 것이면 기존과 동일하게 "▸ "로 보여준다.
function renderPromptLineHtml(prompt) {
  if (isAutoInjectedPrompt(prompt)) {
    return promptLineHtml('🔔', summarizeAutoInjectedPrompt(prompt), 'chat-prompt-auto');
  }
  return promptLineHtml('▸', cleanPrompt(prompt));
}

// 내가 보낸 말(▸)·자동 알림(🔔) 줄 — 표시(▸)는 첫 줄에만 붙고, 줄바꿈이 있거나 길어서 접힌 아랫줄은 표시가 없지만 첫 줄 글자가 시작하는 곳에 맞춘다.
// 표시와 글자를 따로 두고 나란히(flex) 놓아서, 표시 글자의 너비가 폰트마다 달라도 아랫줄이 항상 첫 줄 글자와 같은 칸에서 시작한다.
function promptLineHtml(mark, text, extraClass) {
  const cls = extraClass ? 'chat-prompt ' + extraClass : 'chat-prompt';
  return `<div class="${escapeHtml(cls)}"><span class="chat-prompt-mark">${escapeHtml(mark)}</span><span class="chat-prompt-text">${escapeHtml(text)}</span></div>`;
}

// 팀장이 팀원 보고를 요약해서 최종 답변에 적어줘도 "그래서 뭐가 바뀌었는데?"는 여전히 안 보인다 —
// 굳이 팀원 카드까지 내려가서 찾지 않아도, 팀장 대화창 바로 위에서 소속 팀원별 변경 파일을 바로
// 열어볼 수 있게 한다(터미널 열기처럼 원본을 다 보여주는 게 아니라, 훑어보기 용도로 가볍게).
function renderLeadMemberChips() {
  syncAutoStallNudgeToggle();
  if (!selectedLeadId) { leadMembersChipsEl.innerHTML = ''; return; }
  const members = lastRows.filter(r => !r.isLead && r.leadId === selectedLeadId);
  leadMembersChipsEl.innerHTML = members.length
    ? members.map(m => `
        <button class="member-chip" data-files="${escapeHtml(m.cwd)}">
          ${escapeHtml(m.label || dirLabel(m.cwd))}${m.role ? ` · ${escapeHtml(m.role)}` : ''} — 커밋 대상
        </button>
      `).join('')
    : '';
}

// 정체 감시 자동 진행 여부는 팀장별 속성(LeadRecord.autoStallNudge)이라, 선택된 팀장이 바뀌거나
// 폴링으로 최신 rows가 들어올 때마다 체크박스 상태를 그 팀장 값에 맞춰 동기화한다. 사용자가 직접
// 클릭한 값을 폴링이 덮어쓰지 않아야 하는데, activeElement로 "지금 클릭한 직후인지"를 판단하면
// 안 된다 — change 핸들러가 요청 중에 disabled=true를 거는데, 폼 컨트롤을 disable하면 브라우저가
// 강제로 blur시켜서 activeElement가 곧바로 빠져나가버린다(리뷰에서 지적됨). 그러면 요청이 아직
// 안 끝났는데도 다음 폴링이 곧바로 체크박스를 원래 값으로 되돌리고 disabled까지 풀어버려서,
// 응답이 늦게 와도 사용자가 다시 누를 수 있는 상태로 보인다 — 아래 pendingAutoStallNudgeLeadId가
// 진짜 가드다(요청 중인 팀장 id를 직접 추적, 포커스 상태에 기대지 않는다).
let pendingAutoStallNudgeLeadId = null;

function syncAutoStallNudgeToggle() {
  if (pendingAutoStallNudgeLeadId) return; // 요청이 끝날 때까지 폴링이 값을 건드리지 않는다
  const lead = lastRows.find(r => r.isLead && r.id === selectedLeadId);
  autoStallNudgeToggle.checked = !!lead?.autoStallNudge;
  autoStallNudgeToggle.disabled = !lead;
}

// 위 chip은 renderChat()이 돌 때마다(폴링 포함) innerHTML이 통째로 새로 그려지므로, 개별
// addEventListener 대신 부모에 한 번만 위임 리스너를 건다.
leadMembersChipsEl.addEventListener('click', e => {
  const btn = e.target.closest('[data-files]');
  if (btn) showFileList(btn.dataset.files);
});

// 대기 중(큐/즉시전송 둘 다)인 메시지 중 실제로 전달된 게 있는지 항목별로 확인해서 로컬 상태를
// 갱신한다. kind별로 판단 방법이 다르다:
// - 'in-flight'(즉시 stop→resume으로 보낸 것)는 resumeLead가 메시지를 가공 없이 그대로
//   프롬프트로 쓰므로, 트랜스크립트에 똑같은 prompt가 나타나면 전달된 것으로 본다.
// - 'queued'(팀장이 busy라 main.ts pendingNotices에 쌓인 것)는 main.ts의 deliverPendingNotices가
//   같은 팀장 앞으로 쌓인 여러 건을 번호를 매겨 하나로 합쳐서 보낼 수 있어서, 더 이상 원문
//   메시지가 트랜스크립트 prompt와 정확히 일치하는지로 판단할 수 없다 — 대신 서버
//   (pendingNotices.json)에 그 notice id가 아직 남아있는지로 판단한다.
// get-lead-transcript는 그 세션(sessionId)의 "오늘"이 아니라 stop→resume으로 이어온 전체 기간의
// 기록을 통째로 돌려준다 — 실측으로 확인해보니 "그래", "커밋해줘", "이어서" 같은 짧고 흔한 지시는
// 몇 주에 걸쳐 같은 세션 안에서 수십 번씩 반복 등장한다. transcript 전체를 대상으로 "같은 prompt가
// 있는지"만 보면, 지금 막 보낸 메시지가 예전에 이미 보냈던 것과 문구가 같다는 이유만으로 응답이
// 오기도 전에 "이미 전달됨"으로 오판해서 pendingChatTurns에서 즉시 지워버린다 — 대기 중 말풍선이
// busy 배너와 함께 그려지지도 못하고 사라지는 버그가 바로 이것이다(실사용 재현: "busy 배너는 뜨는데
// 그 위에 말풍선이 안 뜬다"). 그래서 각 항목이 큐/즉시전송으로 넘어간 시점의 transcript 길이를
// item.transcriptBaselineLen에 한 번만 기록해두고(그 뒤로는 절대 안 바꿈), 그 길이 이후에 새로 추가된
// 항목에서만 일치를 찾는다 — 이미 지나간 과거 기록은 매칭 대상에서 아예 제외한다.
async function syncQueuedMessagesWithTranscript(leadId, transcript) {
  const listForLead = pendingChatTurns.get(leadId);
  if (!listForLead || !listForLead.length) return;

  let remainingQueuedIds = null;
  if (listForLead.some(item => item.kind === 'queued')) {
    try {
      // get-pending-notice-ids는 이제 {id, exhausted}를 돌려준다(exhausted: 자동 재시도
      // MAX_NOTICE_DELIVERY_ATTEMPTS회를 다 써서 더 이상 자동으로는 안 풀리는 항목) — id만
      // 있으면 되는 자리(존재 여부 확인)는 Map을 Set처럼 .has()로 그대로 쓰고, exhausted
      // 값이 필요한 자리는 .get()으로 꺼낸다.
      remainingQueuedIds = new Map((await window.api.getPendingNoticeIds(leadId)).map(n => [n.id, n.exhausted]));
    } catch (err) {
      console.error('대기열 상태 확인 실패:', err);
      // 조회 실패 시 성급하게 지우지 않고 다음 폴링에 다시 시도한다(remainingQueuedIds는 null로
      // 유지 — 아래에서 'queued' 항목을 그대로 보존하는 신호로 쓰인다).
    }
  }

  // 위 IPC await 도중에 다른 renderChat() 호출(다음 폴링 틱, 취소 버튼 클릭 등)이 먼저
  // pendingChatTurns를 갱신했을 수 있다 — await 전에 캡처해둔 listForLead로 필터링해서 그냥
  // 덮어쓰면, 그 사이 다른 호출이 이미 지운 항목을 되살려버릴 수 있다(예: 취소한 항목이 잠깐
  // 다시 나타났다 사라짐). await 이후 최신 상태를 다시 읽어서 그 위에 필터링한다.
  const currentList = pendingChatTurns.get(leadId);
  if (!currentList || !currentList.length) return;

  // main.ts의 deliverPendingNotices는 배달을 "시작"하는 순간(stop→resume을 걸며 resumeLead를
  // 큐잉하는 순간) pendingNotices.json에서 그 notice id를 바로 지운다 — 그런데 실제로 트랜스크립트에
  // 그 턴이 나타나기까지는 재기동+응답 생성 시간이 더 걸린다. id가 사라졌다고 여기서 곧바로
  // pendingChatTurns에서도 지우면, 그 사이 구간엔 대기열 placeholder도 없고 실제 트랜스크립트에도
  // 없어서 화면에 아무것도 안 보이는 공백이 생긴다(실사용 재현: "작업중인 메시지가 안 뜬다"). 그래서
  // id가 사라진 'queued' 항목은 지우지 않고 이미 있는 in-flight 처리로 전환해서 실제로 나타날
  // 때까지 계속 보여준다. 같은 팀장 앞으로 쌓인 여러 건이 한 번에 그룹으로 묶여 배달될 수 있어서
  // (main.ts combinePendingNoticeMessages) 각 원문은 실제 턴의 prompt 안에 번호가 매겨져 그대로
  // 포함되지만 정확히 같은 문자열은 아니다 — 그래서 전환된 항목은 정확히 일치가 아니라 "트랜스크립트
  // prompt 안에 원문이 포함돼있는지"로 판단한다(matchBySubstring). pendingChatTurns에 저장된
  // 객체를 직접 변형하므로(참조 공유) 별도로 다시 set() 안 해도 상태가 그대로 반영된다.
  if (remainingQueuedIds) {
    for (const item of currentList) {
      if (item.kind === 'queued' && !remainingQueuedIds.has(item.id)) {
        item.kind = 'in-flight';
        item.matchBySubstring = true;
        // 큐 배달은 팀장이 idle일 때만 시작되므로, 이 시점 이후 팀장이 busy면 이 메시지를 처리 중인 것이다.
        item.delivered = true;
        item.deliveredAt = Date.now();
        // 배달이 막 시작된 시점 — 이 시점까지 쌓인 기록은 전부 "이미 지나간 것"으로 보고 매칭
        // 대상에서 뺀다(아래 baseline 설명 참고).
        if (item.transcriptBaselineLen === undefined) item.transcriptBaselineLen = transcript.length;
        // item.createdAt은 사용자가 이 메시지를 "처음 보낸"(대기열에 들어가기 전) 시각이라 —
        // 대기열에서 30초 넘게 기다리다 막 배달이 시작된 항목은 이 시점에 이미 IN_FLIGHT_STUCK_MS를
        // 넘겨서, isStuck 판정(아래 renderQueuedTurnsHtml)이 "방금 막 시작했는데" 먹통이라고
        // 오판해 재시도/삭제 버튼이 잠깐 반짝 떴다 사라지는 버그로 이어졌다(실사용 지적: "대기에서
        // 작업중으로 변할 때 잠깐 재시도 버튼이 뜬다"). in-flight로 전환되는 지금 이 순간을
        // "응답을 기다리기 시작한 시각"으로 다시 잡아야 한다.
        item.createdAt = Date.now();
      }
    }
  }

  const stillPending = currentList.filter(item => {
    if (item.kind === 'queued') {
      if (!remainingQueuedIds) return true;
      if (!remainingQueuedIds.has(item.id)) return false;
      item.exhausted = remainingQueuedIds.get(item.id);
      return true;
    }
    // 전송이 거절된 항목은 트랜스크립트에 나타날 일이 없다 — 사용자가 재시도/삭제할 때까지 그대로 둔다.
    if (item.kind === 'failed') return true;
    // 이 항목을 처음 보는 순간(즉시전송으로 push된 직후 첫 렌더)의 transcript 길이를 기준선으로
    // 고정한다 — 그 이후로는 절대 다시 계산하지 않는다. 항상 최신 transcript.length로 다시 계산하면
    // "아직 응답이 안 와서 길이가 그대로인" 정상적인 경우와 구별이 안 된다.
    if (item.transcriptBaselineLen === undefined) item.transcriptBaselineLen = transcript.length;
    const newEntries = transcript.slice(item.transcriptBaselineLen);
    // 4000자 넘는 긴 메시지는 파일 안내문으로 바뀌어 기록에 남는다 — lib/chatDelivery.js 참고.
    return !isChatItemDelivered(item, newEntries);
  });
  if (stillPending.length === currentList.length) return;
  if (stillPending.length) pendingChatTurns.set(leadId, stillPending);
  else pendingChatTurns.delete(leadId);
}

function removePendingChatTurn(leadId, itemId) {
  const list = pendingChatTurns.get(leadId) || [];
  const remaining = list.filter(item => item.id !== itemId);
  if (remaining.length) pendingChatTurns.set(leadId, remaining);
  else pendingChatTurns.delete(leadId);
}

function updatePendingChatTurn(leadId, itemId, patch) {
  const list = pendingChatTurns.get(leadId) || [];
  const item = list.find(i => i.id === itemId);
  if (item) Object.assign(item, patch);
}

// "먹통(stuck)"으로 표시된 in-flight 항목을 사용자가 직접(수동으로만) 정리할 때 쓴다 — 자동으로
// 지우거나 재전송하지는 않는다. 원래 걸려있던 sendChatMessage/sendMessageToLead 호출은 백그라운드에서
// 계속 응답을 기다리는 채로 남아있다가 언젠가 끝나면(또는 영영 안 끝나도) 이미 지워진 localId를
// 대상으로 하는 후속 처리(updatePendingChatTurn/removePendingChatTurn)를 시도하는데, 둘 다 대상 id가
// 없으면 조용히 아무 일도 안 하므로 안전하다. busyLeadIds는 그 걸린 호출의 finally가 언젠가 다시
// 지우려 시도하겠지만, 사용자가 지금 바로 다시 보낼 수 있어야 하므로 여기서 먼저 강제로 풀어준다 —
// 백엔드가 여전히 이 팀장 앞으로 걸려있는 stop→resume을 처리 중이라면 새로 보낸 메시지도 같은
// 문제를 다시 겪을 수 있지만(그 근본 원인은 이 수정 범위 밖), 최소한 화면에서 손 놓고 기다리기만
// 하는 상태는 벗어날 수 있다.
function unstickInFlightTurn(leadId, itemId) {
  removePendingChatTurn(leadId, itemId);
  busyLeadIds.delete(leadId);
  updateBusyUI();
}

// resumeLead가 다른 짧은 id로 깨어나면(main.ts 주석 참고) selectedLeadId가 바뀌는데,
// pendingChatTurns는 옛 id 밑에 남아있으면 새 id 기준으로 조회하는 renderChat()이 못 찾는다 —
// 그 lead의 대기 항목 전부를 새 id 밑으로 옮긴다.
function movePendingChatTurns(fromLeadId, toLeadId) {
  if (fromLeadId === toLeadId) return;
  const fromList = pendingChatTurns.get(fromLeadId);
  if (!fromList || !fromList.length) return;
  const toList = pendingChatTurns.get(toLeadId) || [];
  pendingChatTurns.set(toLeadId, toList.concat(fromList));
  pendingChatTurns.delete(fromLeadId);
}

// 팀장 자신이 busy인지, busy는 아니지만 소속 팀원이 아직 작업 중이라 사실상 대기 중인지를
// 배너 문구로 계산한다.
function computeBusyBannerHtml(row) {
  // resumeSpawnWithRetry가 daemon 레이스로 인한 크래시를 재시도하는 중이면(main.ts 참고) 다른 어떤
  // 상태보다도 먼저 보여준다 — 이 구간은 이 팀장이 잠깐 오프라인처럼 보일 수 있어서(stop 이후,
  // 재시도용 재spawn 전) 사용자가 "채팅이 안 간다"고 오해하기 딱 좋은 타이밍이다.
  if (row && row.resumeRetrying) {
    const { attempt, max } = row.resumeRetrying;
    return `<div class="chat-working"><span class="chat-working-text">🔄 재연결 재시도 중 (${attempt}/${max})...</span></div>`;
  }
  const ownStatus = row && !row.offline ? getStatus(row) : '';
  const isBusy = ownStatus === 'busy';
  const waitingOnMember = !isBusy && !!row && (ownStatus === 'idle' || ownStatus === 'done') && hasBusyMember(row.id);
  if (isBusy && row.backgroundOnly) {
    return `
      <div class="chat-working">
        <span class="chat-background-text" title="${escapeHtml(backgroundOnlyTitle(row))}">💤 팀장은 쉬는 중 — 백그라운드 작업 ${row.backgroundOnly.count}개 실행 중 (메시지는 이 작업을 멈추지 않고 바로 전달됩니다)</span>
      </div>
    `;
  }
  if (isBusy) {
    return `
      <div class="chat-working">
        <span class="chat-working-text">● 작업 중...</span>
        <span class="chat-background-text" title="터미널에서 일하는 도중에 입력하는 것과 같습니다 — 하던 작업을 이어가면서 반영합니다">(보낸 메시지는 작업 중간에 바로 전달됩니다)</span>
        <button class="emergency-stop-btn" data-emergency-stop="${escapeHtml(row.id)}" title="이 팀장이 하던 작업을 그 자리에서 중단합니다(대화는 남고, 메시지를 보내면 다시 이어집니다)">⛔ 긴급 중지</button>
      </div>
    `;
  }
  if (waitingOnMember) return '<div class="chat-working"><span class="chat-working-text">⏳ 팀원 작업 대기중...</span></div>';
  return '';
}

// in-flight(즉시 stop→resume) 항목이 이만큼(ms) 지나도 트랜스크립트에 안 나타나면 "먹통"일 수
// 있다고 보고 수동 재시도/삭제 버튼을 보여준다. 정상적인 stop→resume도 CLI 재기동+응답 생성으로
// 수 초~십수 초 걸릴 수 있어서(실사용 관찰) 너무 짧게 잡으면 정상 대기 중에도 오탐한다 — 실제
// 먹통 사례(팀장이 busy인 동안 보내져 stop이 안전한 정지 지점을 못 찾고 걸리는 경우)는 수십 초~
// 무한정 걸리므로, 이 값은 "느리지만 정상"과 "먹통"을 가르는 대략적인 휴리스틱이다.
const IN_FLIGHT_STUCK_MS = 30000;

// 대기 중인 항목 전부를(가장 오래된 것부터, 배열에 push한 순서 그대로) 각각 별도의 chat-turn으로
// 렌더링한다. kind==='queued'(팀장 busy라 큐에 쌓임)와 kind==='in-flight'(즉시 전송해서 응답
// 대기 중)는 안내 문구가 다르다. queued는 서버측에 취소할 대상(pendingNotices)이 있어 취소
// 버튼을 보여준다. in-flight는 서버측에 취소할 대상이 없어 평소엔 버튼을 안 보여주지만,
// IN_FLIGHT_STUCK_MS보다 오래 안 끝나면 먹통일 수 있다는 안내와 함께 재시도/삭제 버튼을 보여준다
// (자동 재전송/자동 삭제는 하지 않는다 — 항상 사용자가 직접 눌러야 한다). 버튼 클릭은
// chatTranscriptEl 위임 리스너 하나로 처리하므로(아래 참고) 여기선 매번 새로 안 걸어도 된다.
// .chat-answer에 white-space:pre-wrap이 걸려있어서, 이 템플릿을 여러 줄로 들여써서 만들면 그
// 들여쓰기/개행이 그대로 화면에 빈 줄로 보이고 버튼도 엉뚱한 줄로 밀려난다 — 한 줄로 이어서 만든다.
function renderQueuedTurnsHtml(leadId) {
  const list = pendingChatTurns.get(leadId) || [];
  const now = Date.now();
  // 전송이 성공해서(resume이 세션을 깨움) 팀장이 지금 "작업 중"이면, 메시지는 이미 세션에 들어가 처리되는
  // 중이다 — 트랜스크립트에 아직 안 보이는 건 daily-journal이 턴이 끝나는 Stop 훅에서야 기록하기 때문이지
  // 먹통이어서가 아니다(실측: 연달아 도는 팀장은 보낸 프롬프트의 85%가 30초 시점에 앱에 안 보인다).
  // 예전엔 이걸 구분 못 해서 대답하는 도중에도 재시도/삭제가 떴다. 전송 호출 자체가 30초 넘게 안 끝났거나,
  // 전송은 됐는데 팀장이 busy가 아닌 채로 30초가 지났을 때만 먹통으로 본다.
  const leadRow = lastRows.find(r => r.isLead && r.id === leadId);
  const leadBusy = !!leadRow && !leadRow.offline && getStatus(leadRow) === 'busy';
  return list.map(item => {
    const stuckSince = typeof item.deliveredAt === 'number' ? item.deliveredAt : item.createdAt;
    const processingNow = !!item.delivered && leadBusy;
    const isStuck = item.kind === 'in-flight' && typeof stuckSince === 'number' && (now - stuckSince) > IN_FLIGHT_STUCK_MS && !processingNow;
    // exhausted(큐 자동 재시도를 MAX_NOTICE_DELIVERY_ATTEMPTS회 다 쓰고 포기한 상태)는 일반
    // 'queued'와 구분해서 보여준다 — 안 그러면 사실상 다시 안 풀리는 메시지가 "완료되면
    // 자동으로 전달됩니다"라고 계속 표시돼서 사용자가 영구 미배달을 알 수 없었다. "터미널에서
    // 직접 열기"로 인한 경합은 이제 attempts를 안 깎고 그냥 이번 폴링만 건너뛰므로(main.ts
    // deliverPendingNotices의 attachOpen 분기) 더 이상 exhausted의 주된 원인이 아니다 — 그래도
    // 다른 이유(daemon 일시적 오류 등)로 exhausted에 도달할 수 있으니, "팀장 복구" 같은 전용
    // 버튼은 이 앱에 없다는 전제로 실제로 있는 조치만 안내한다: 아래 취소 버튼으로 이 항목을
    // 빼고 다시 보내보거나, 계속되면 상단의 "새 작업 시작"으로 세션을 통째로 새로 띄운다.
    const statusText = item.exhausted
      ? '자동 재시도가 모두 실패해 전달을 멈췄습니다. 아래 취소 버튼으로 지우고 다시 보내보세요 — 계속 반복되면 "새 작업 시작"으로 세션을 새로 띄우세요.'
      : item.kind === 'queued'
        ? '작업 중간에 바로 끼워 넣지 못해 대기열에 넣었습니다 — 팀장이 한가해지면 자동으로 전달됩니다.'
        : (isStuck ? '⚠️ 응답이 오래 걸리고 있습니다 — 먹통일 수 있습니다.' : (processingNow ? '팀장이 응답을 작성하는 중...' : '응답을 기다리는 중...'));
    // 전송 자체가 거절된 항목(kind==='failed') — 예전엔 빨간 안내를 chatTranscriptEl에 직접 끼워 넣었는데
    // 3초 폴링의 innerHTML 재렌더에 곧바로 지워져서 뭐가 문제인지 알아볼 새도 없이 사라졌다. 항목을
    // pendingChatTurns에 남겨서 사용자가 직접 재시도/삭제할 때까지 유지하고, 사유는 그 아래에 빨간 글씨로 보여준다.
    if (item.kind === 'failed') {
      const failedBtns = ` <button class="cancel-queued-btn" data-retry-stuck="${escapeHtml(item.id)}" data-retry-lead="${escapeHtml(leadId)}">재시도</button> <button class="cancel-queued-btn" data-delete-stuck="${escapeHtml(item.id)}" data-delete-lead="${escapeHtml(leadId)}">삭제</button>`;
      return `<div class="chat-turn">${promptLineHtml('▸', item.message)}<div class="chat-answer chat-pending chat-pending-exhausted">전달되지 않았습니다.${failedBtns}</div><div class="chat-send-error">${escapeHtml(item.failedReason || '전송에 실패했습니다.')}</div></div>`;
    }
    const answerClass = item.exhausted ? 'chat-answer chat-pending chat-pending-exhausted' : 'chat-answer chat-pending';
    const actionBtnHtml = item.kind === 'queued'
      ? ` <button class="cancel-queued-btn" data-cancel-queued="${escapeHtml(item.id)}" data-cancel-lead="${escapeHtml(leadId)}">취소</button>`
      : (isStuck ? ` <button class="cancel-queued-btn" data-retry-stuck="${escapeHtml(item.id)}" data-retry-lead="${escapeHtml(leadId)}">재시도</button> <button class="cancel-queued-btn" data-delete-stuck="${escapeHtml(item.id)}" data-delete-lead="${escapeHtml(leadId)}">삭제</button>` : '');
    return `<div class="chat-turn">${promptLineHtml('▸', item.message)}<div class="${answerClass}">${statusText}${actionBtnHtml}</div></div>`;
  }).join('');
}

// renderChat()은 3초 폴링(renderBoard)마다, 그리고 메시지를 보낼 때(sendChatMessage)마다 await 없이
// (fire-and-forget으로) 호출된다 — 그래서 같은 팀장에 대해 여러 renderChat() 호출이 동시에 실행 중일
// 수 있다. get-lead-transcript는 daily-journal 기록 전체를 매번 동기로 다시 읽고 파싱해서(캐시
// 없음) 프로젝트 기록이 쌓일수록 IPC 왕복 시간이 늘어나고 편차도 커지는데(실측: g1cl-mgt처럼 두 달치
// 기록이 쌓인 프로젝트는 회당 130~145ms), 즉시전송처럼 응답까지 수십 초가 걸리는 동안 3초 폴링이
// 여러 번 겹쳐 돌면 나중에 시작한 호출이 먼저 끝나고 더 먼저 시작했던(그래서 아직 새 턴이 반영 안 된
// 시점의 낡은 transcript를 쥔) 호출이 그 뒤에 끝나 화면을 덮어써버릴 수 있다 — 방금 보낸 메시지가
// 잠깐(다음 폴링까지) 화면에서 통째로 사라지는 버그가 바로 이 순서 역전 때문이다(실사용 재현: "즉시
// 작업 시작한 메시지가 화면에 안 뜬다"). renderChatSeq로 "가장 나중에 시작된 호출"만 실제로 화면을
// 쓰게 하고, 그 사이 더 최신 호출이 시작된 낡은 결과는 버린다. 또한 selectedLeadId는 각 await 사이에
// 바뀔 수 있는 전역 변수라 함수 안에서 여러 번 다시 읽으면(예전 코드) 같은 호출 안에서도 팀장이
// 뒤바뀔 수 있었다 — 시작할 때 leadId로 한 번만 캡처해서 끝까지 그 값만 쓴다.
let renderChatSeq = 0;

// 채팅 답변 글: 터미널처럼 마크다운 서식을 입혀 보여 준다. 줄바꿈은 예전처럼 그대로 두고(pre-wrap), 서식이 없는 줄은 줄 안 서식(굵게 **, 기울임 *, 인라인 코드 `, 링크)만 적용하며,
// 덩어리 서식(``` 코드 블록, 표, # 제목, 목록, > 인용, --- 구분선)은 앱의 마크다운 변환기(renderMarkdown)로 그린다. 두 변환기 모두 입력의 HTML을 먼저 이스케이프하므로 날것 태그가 살아남지 않는다.
const CHAT_TABLE_SEP_RE = /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/;
const CHAT_LIST_RE = /^\s*(?:[-*+]|\d+[.)])\s+\S/;
const CHAT_HR_RE = /^\s*([-*_])(\s*\1){2,}\s*$/;
const chatAnswerCache = new Map(); // 답변 글 → HTML (3초마다 다시 그려도 같은 글은 한 번만 변환한다)
// lines[i]에서 덩어리 서식이 시작하면 그 덩어리의 끝(제외) 위치와 종류를, 아니면 null
function chatBlockAt(lines, i) {
  const line = lines[i];
  const n = lines.length;
  let j;
  if (/^\s*```/.test(line)) { j = i + 1; while (j < n && !/^\s*```/.test(lines[j])) j++; return { end: Math.min(j + 1, n), kind: 'code' }; }
  if (line.indexOf('|') !== -1 && i + 1 < n && lines[i + 1].indexOf('-') !== -1 && CHAT_TABLE_SEP_RE.test(lines[i + 1])) {
    j = i + 2;
    while (j < n && lines[j].trim() && lines[j].indexOf('|') !== -1) j++;
    return { end: j, kind: 'table' };
  }
  if (/^#{1,6}\s+\S/.test(line)) return { end: i + 1, kind: 'heading' };
  if (CHAT_HR_RE.test(line)) return { end: i + 1, kind: 'hr' };
  if (/^\s*>/.test(line)) { j = i; while (j < n && /^\s*>/.test(lines[j])) j++; return { end: j, kind: 'quote' }; }
  if (CHAT_LIST_RE.test(line)) {
    // 목록은 같은 종류(글머리표/번호)인 동안 한 덩어리 — 맨 앞 칸에서 종류가 바뀌면 새 목록으로 나눈다(변환기는 한 덩어리를 첫 항목의 종류로만 그린다)
    const topKind = /^\s*\d/.test(line) ? 'ol' : 'ul';
    j = i;
    while (j < n && CHAT_LIST_RE.test(lines[j]) && !CHAT_HR_RE.test(lines[j])) {
      if (!/^\s/.test(lines[j]) && (/^\d/.test(lines[j]) ? 'ol' : 'ul') !== topKind) break;
      j++;
    }
    return { end: j, kind: 'list' };
  }
  return null;
}
function chatAnswerHtml(text) {
  const src = String(text == null ? '' : text);
  if (typeof renderMarkdown !== 'function' || typeof renderInline !== 'function') return escapeHtml(src);
  const cached = chatAnswerCache.get(src);
  if (cached !== undefined) return cached;
  const lines = src.split('\n');
  const parts = []; // 글자 덩어리({t:'text', lines})와 서식 덩어리({t:'block', kind, v})를 차례로 담는다
  let buf = [];
  const flush = () => { if (buf.length) { parts.push({ t: 'text', v: buf.join('\n') }); buf = []; } };
  for (let i = 0; i < lines.length; i++) {
    const b = chatBlockAt(lines, i);
    if (b) { flush(); parts.push({ t: 'block', kind: b.kind, v: lines.slice(i, b.end).join('\n') }); i = b.end - 1; }
    else buf.push(lines[i]);
  }
  flush();
  let html = '';
  parts.forEach((part, k) => {
    if (part.t === 'block') {
      html += '<div class="chat-md' + (part.kind === 'table' ? ' chat-table-wrap' : '') + '">' + renderMarkdown(part.v) + '</div>';
    } else {
      // 덩어리 바로 앞뒤의 줄바꿈은 덩어리 자체가 줄을 바꾸므로 한 번씩 덜어 낸다(빈 줄이 하나 더 생기지 않게)
      let v = part.v;
      if (k > 0) v = v.replace(/^\n/, '');
      if (k < parts.length - 1) v = v.replace(/\n$/, '');
      html += v.split('\n').map(renderInline).join('\n');
    }
  });
  if (chatAnswerCache.size > 600) chatAnswerCache.clear();
  chatAnswerCache.set(src, html);
  return html;
}
// 대화창에 지금 그려져 있는 조각들. 3초 폴링마다 통째로 다시 그리면 긴 대화(수백 턴)에서 1~2초씩 멈춰 입력이 안 먹고, 화면 밖 턴의 높이가
// 추정치로 돌아가(style.css의 content-visibility) 읽던 자리가 튄다 — 바뀐 조각만 고친다. 대화창의 내용을 바꿀 때는 항상 이 함수들을 거쳐야 한다.
let chatParts = []; // { html, nodes }

/** 조각들을 순서대로 보이게 한다. 바뀐 것이 있으면 true. */
function setChatParts(htmls) {
  const next = htmls.filter(h => h.trim());
  const { keepStart, keepEnd } = unchangedEnds(chatParts.map(p => p.html), next);
  const gone = chatParts.slice(keepStart, chatParts.length - keepEnd);
  const added = next.slice(keepStart, next.length - keepEnd);
  if (!gone.length && !added.length) return false;
  const after = chatParts.slice(chatParts.length - keepEnd);
  const before = after.length ? after[0].nodes[0] : null;
  const fresh = added.map((html, i) => {
    const holder = document.createElement('template');
    holder.innerHTML = html.trim();
    const nodes = [...holder.content.childNodes];
    const old = gone[i];
    // 답이 이어지는 턴은 요소를 그대로 두고 안쪽만 바꾼다 — 새 요소로 바꾸면 잠깐 추정 높이가 되어 스크롤이 위로 밀린다.
    if (old && isChatTurn(old.nodes) && isChatTurn(nodes)) {
      old.nodes[0].replaceChildren(...nodes[0].childNodes);
      gone[i] = null;
      return { html, nodes: old.nodes };
    }
    return { html, nodes };
  });
  gone.forEach(p => { if (p) p.nodes.forEach(n => n.remove()); });
  fresh.forEach(p => p.nodes.forEach(n => { if (!n.isConnected) chatTranscriptEl.insertBefore(n, before); }));
  chatParts = [...chatParts.slice(0, keepStart), ...fresh, ...after];
  return true;
}

const isChatTurn = nodes => nodes.length === 1 && nodes[0].className === 'chat-turn';
const setChatHtml = html => setChatParts([html]);

// ---------------- 이전 대화 보기(읽기 전용) ----------------
// null이면 현재 대화를 보는 중이다. 보는 동안에는 입력을 막고 3초 갱신이 화면을 건드리지 않는다(renderChat이 바로 돌아간다).
let previousView = null; // { leadId, internalId, sessions, sessionId, entries, start, message, loadSeq, loadingOlder }
const chatViewSwitchEl = document.getElementById('chat-view-switch');
const chatViewCurrentBtn = document.getElementById('chat-view-current-btn');
const chatViewPreviousBtn = document.getElementById('chat-view-previous-btn');
const chatViewSessionSelect = document.getElementById('chat-view-session');

function syncChatViewUi() {
  const row = lastRows.find(r => r.isLead && r.id === selectedLeadId);
  if (previousView && !keepsPreviousView(previousView, selectedLeadId, row)) {
    previousView = null;
    setChatHtml(''); // 다른 팀장으로 바뀌었다 — 앞 팀장의 이전 대화가 남아 보이면 안 된다
  }
  const viewing = !!previousView;
  const count = (row && row.previousSessionCount) || 0;
  chatViewSwitchEl.hidden = !viewing && count === 0;
  chatViewPreviousBtn.textContent = count ? `이전 대화 ${count}개` : '이전 대화';
  chatViewCurrentBtn.setAttribute('aria-pressed', String(!viewing));
  chatViewPreviousBtn.setAttribute('aria-pressed', String(viewing));
  chatViewSessionSelect.hidden = !viewing || !previousView.sessions.length;
  chatInputEl.disabled = viewing;
  chatAttachBtn.disabled = viewing;
  updateBusyUI();
}

async function openPreviousChats() {
  const row = lastRows.find(r => r.isLead && r.id === selectedLeadId);
  if (!row || !row.internalId) { await renderChat(); return; }
  const view = { leadId: selectedLeadId, internalId: row.internalId, sessions: [], sessionId: null, entries: [], start: 0, message: '이전 대화 목록을 불러오는 중...', loadSeq: 0, loadingOlder: false };
  previousView = view;
  await renderChat(); // 진행 중이던 현재 대화 요청을 무효로 만들고 입력을 막는다
  renderPreviousChat();
  try {
    view.sessions = await window.api.getPreviousSessions(view.internalId);
  } catch (err) {
    view.message = `이전 대화 목록을 불러오지 못했습니다: ${errMsg(err)}`;
  }
  if (previousView !== view) return;
  if (!view.sessions.length) {
    if (view.message.startsWith('이전 대화 목록을 불러오는 중')) view.message = '볼 수 있는 이전 대화가 없습니다(claude가 오래된 대화 파일을 정리했을 수 있습니다).';
    renderPreviousChat();
    return;
  }
  chatViewSessionSelect.innerHTML = view.sessions.map(s => `<option value="${escapeHtml(s.sessionId)}">${escapeHtml(previousSessionLabel(s))}</option>`).join('');
  syncChatViewUi();
  await loadPreviousSession(view, view.sessions[0].sessionId);
}

async function loadPreviousSession(view, sessionId) {
  const seq = ++view.loadSeq;
  Object.assign(view, { sessionId, entries: [], start: 0, loadingOlder: false, message: '이전 대화를 불러오는 중...' });
  chatViewSessionSelect.value = sessionId;
  renderPreviousChat();
  try {
    const page = await window.api.getPreviousTranscript(view.internalId, sessionId, null);
    if (previousView !== view || seq !== view.loadSeq) return;
    view.entries = page.entries;
    view.start = page.start;
    view.message = page.entries.length ? '' : '이 대화에는 표시할 내용이 없습니다.';
  } catch (err) {
    if (previousView !== view || seq !== view.loadSeq) return;
    view.message = `이전 대화를 불러오지 못했습니다: ${errMsg(err)}`;
  }
  renderPreviousChat();
  scrollChatToBottom();
}

async function loadOlderPreviousTurns() {
  const view = previousView;
  if (!view || view.loadingOlder || view.start === 0) return;
  view.loadingOlder = true;
  const seq = view.loadSeq;
  try {
    const page = await window.api.getPreviousTranscript(view.internalId, view.sessionId, view.start);
    if (previousView !== view || seq !== view.loadSeq) return;
    const merged = prependOlderPage(view, page);
    if (merged) Object.assign(view, merged);
    view.message = '';
  } catch (err) {
    if (previousView !== view || seq !== view.loadSeq) return;
    view.message = `더 불러오지 못했습니다: ${errMsg(err)}`;
  } finally {
    if (seq === view.loadSeq) view.loadingOlder = false;
  }
  const anchor = topVisibleTurn();
  renderPreviousChat();
  if (anchor) holdTurnInPlace(view, anchor);
}

// 지금 화면 맨 위에 걸린 턴(뒤에서 몇 번째인지)과 그 화면 위치.
function topVisibleTurn() {
  const top = chatTranscriptEl.getBoundingClientRect().top;
  const turns = chatTranscriptEl.querySelectorAll('.chat-turn');
  for (let i = 0; i < turns.length; i++) {
    const r = turns[i].getBoundingClientRect();
    if (r.bottom > top) return { fromEnd: turns.length - i, offset: r.top - top };
  }
  return null;
}

const HOLD_TURN_FRAMES = 20;
/**
 * 앞쪽에 내용이 붙은 뒤에도 읽던 턴을 같은 화면 위치에 둔다. 화면 밖 턴은 추정 높이(content-visibility)라 전체 높이 차이로는 맞출 수 없고,
 * 화면에 들어오면서 실제 높이로 바뀌므로 몇 프레임 동안 다시 맞춘다. 그 사이 사용자가 움직이면 바로 그만둔다.
 */
function holdTurnInPlace(view, anchor) {
  const turns = chatTranscriptEl.querySelectorAll('.chat-turn');
  const el = turns[turns.length - anchor.fromEnd];
  if (!el) return;
  let frames = HOLD_TURN_FRAMES;
  const userMoves = ['wheel', 'pointerdown', 'touchstart', 'keydown'];
  const stop = () => { frames = 0; userMoves.forEach(t => window.removeEventListener(t, stop, true)); };
  userMoves.forEach(t => window.addEventListener(t, stop, { capture: true, passive: true }));
  const align = () => {
    if (frames-- <= 0 || previousView !== view || !el.isConnected) { stop(); return; }
    const drift = el.getBoundingClientRect().top - chatTranscriptEl.getBoundingClientRect().top - anchor.offset;
    if (Math.abs(drift) >= 1) chatTranscriptEl.scrollTop += drift;
    requestAnimationFrame(align);
  };
  align();
}

function renderPreviousChat() {
  const view = previousView;
  if (!view) return;
  const older = view.start > 0 ? `<div class="chat-load-older"><button data-load-older>이전 내용 더 보기 (${escapeHtml(String(view.start))}개 남음)</button></div>` : '';
  const message = view.message ? `<p class="empty-hint">${escapeHtml(view.message)}</p>` : '';
  const redrawn = setChatParts([older, message, ...view.entries.map(chatTurnHtml)]);
  if (redrawn && chatFindState.query) refreshChatFindMarks();
}

async function closePreviousChats() {
  if (!previousView) return;
  previousView = null;
  setChatHtml('');
  await renderChat();
  scrollChatToBottom();
}

chatViewCurrentBtn.addEventListener('click', closePreviousChats);
chatViewPreviousBtn.addEventListener('click', () => { if (!previousView) openPreviousChats(); });
chatViewSessionSelect.addEventListener('change', () => { if (previousView) loadPreviousSession(previousView, chatViewSessionSelect.value); });
chatTargetEl.addEventListener('click', e => { if (e.target.closest('[data-back-to-current]')) closePreviousChats(); });

function chatTurnHtml(t) {
  return `
      <div class="chat-turn">
        <div class="chat-time">${escapeHtml(t.time)}</div>
        ${renderPromptLineHtml(t.prompt)}
        <div class="chat-answer">${chatAnswerHtml(t.answer)}</div>
      </div>
    `;
}

let chatRenderedLeadId = null; // 대화창에 지금 그려져 있는 현재 대화의 팀장

async function renderChat() {
  syncChatViewUi();
  syncChatDraft();
  updateChatTarget();
  if (previousView) {
    renderChatSeq++; // 이미 떠난 현재 대화 요청이 돌아와 이전 대화를 덮지 않게 한다
    chatRenderedLeadId = null;
    renderLeadMemberChips();
    return;
  }
  // 드래그 중이거나 선택이 아직 남아있으면 건너뛴다(아래 리스너/함수 참고). 단 화면이 다른 팀장의 대화면 건너뛰지 않는다 — 엉뚱한 대화가 남는다.
  if (chatRenderedLeadId === selectedLeadId && (isInteractingWithChatTranscript || hasActiveSelectionInChatTranscript())) return;
  const mySeq = ++renderChatSeq;
  renderLeadMemberChips();
  const leadId = selectedLeadId;
  const isStale = () => isStaleChatResult({ seq: mySeq, currentSeq: renderChatSeq, leadId, selectedLeadId, viewingPrevious: !!previousView });
  if (!leadId) {
    setChatHtml(''); // 선택이 풀렸는데 예전 대화가 그대로 남아있으면 안 된다
    return;
  }
  let transcript;
  try {
    transcript = await window.api.getLeadTranscript(leadId);
  } catch (err) {
    if (isStale()) return; // 더 최신 renderChat() 호출이 이미 시작됐거나 다른 대화를 보고 있다 — 이 결과는 버린다
    setChatHtml(`<p style="color:#f14c4c">대화 기록을 불러오지 못했습니다: ${escapeHtml(errMsg(err))}</p>`);
    return;
  }

  await syncQueuedMessagesWithTranscript(leadId, transcript);
  if (isStale()) return; // 위와 같은 이유로, 이 시점에도 더 최신 호출이 없을 때만 화면을 쓴다

  const row = lastRows.find(r => r.isLead && r.id === leadId);
  const busyBanner = computeBusyBannerHtml(row);
  const queuedTurnHtml = renderQueuedTurnsHtml(leadId);

  // waitingFor==='input needed'일 때만 조회한다 — 매 폴링마다 모든 팀장에 대해 파일을 읽을 필요는
  // 없고, 실제로 선택지 응답을 기다리는 이 팀장 하나만 필요할 때 가져온다(readPendingChoiceQuestions
  // 주석 참고). 조회 자체가 실패해도(파일 형식이 예상과 다르거나 이미 사라졌거나) 채팅창은 그대로
  // 정상 표시돼야 하므로 조용히 빈 값으로 넘어간다.
  //
  // 답변 버튼(채팅 전송)은 없앴다 — stop→resume으로 답을 보내봤더니 실사용에서 반복적으로 "User
  // declined to answer questions"로 잡혔다(2026-09-18, 실측 확인). 원인이 daemon의 자체 재기동
  // 타이밍이든 stop→resume 방식 자체든, 결과적으로 이 경로로는 확실하게 답이 전달된다고 보장할 수
  // 없다고 판단해 아예 버튼을 없애고 "터미널에서 직접 열기" 하나만 남겼다 — 세션을 죽이지 않고
  // 살아있는 프로세스에 바로 답하는 유일한 방법이다. 질문·선택지 내용은 참고용으로 텍스트로만 보여준다.
  const terminalBtnHtml = row && !row.offline
    ? `<button class="pending-choice-terminal-btn" data-attach="${escapeHtml(leadId)}">터미널에서 직접 열기</button>`
    : '';
  let pendingChoiceHtml = '';
  // 선택지(AskUserQuestion)뿐 아니라 계획 승인·권한 확인(waitingFor="permission prompt")처럼 선택지 없이 멈춘 경우도 있다 —
  // 멈춘 팀장이면 waitingFor가 무엇이든(또는 비어 있어도) 선택지부터 읽어 보고, 없으면 기다리는 내용(needs)을 보여 준다.
  if (row && (row.waitingFor === 'input needed' || getStatus(row) === 'blocked' || row.waitingFor === 'permission prompt')) {
    let questions = null;
    try {
      questions = await window.api.getPendingChoice(leadId);
    } catch { /* 아래에서 questions가 null이면 그냥 안내를 안 보여준다 */ }
    if (isStale()) return; // 위와 같은 이유로 최신 호출만 화면을 쓴다
    if (!(questions && questions.length)) {
      let unresolvable = null;
      let needs = null;
      try { unresolvable = await window.api.getChatUnresolvableDetail(leadId); } catch { /* 조회 실패 시 안내 없음 */ }
      if (!unresolvable) { try { needs = await window.api.getBlockedNeeds(leadId); } catch { /* 조회 실패 시 안내 없음 */ } }
      if (isStale()) return;
      if (unresolvable) {
        pendingChoiceHtml = `
        <div class="pending-choice pending-choice-unresolvable">
          <div class="pending-choice-question">⚠ 채팅으로는 풀 수 없는 문제입니다 — 터미널에서 직접 확인하세요.</div>
          <div class="pending-choice-detail">${escapeHtml(unresolvable)}</div>
          <div class="pending-choice-options">${terminalBtnHtml}</div>
        </div>`;
      } else if (needs) {
        // 터미널에서만 고를 수 있는 건 승인/권한 확인뿐이다. 팀장이 자연어로 물어보고 멈춘 경우는 채팅으로 답하면 되므로 터미널 버튼을 붙이지 않는다(사용자 지적).
        const terminalOnly = row.waitingFor === 'permission prompt';
        const title = terminalOnly ? '⚠ 승인/권한 확인을 기다리고 있습니다 — 터미널에서 선택하세요.' : '⚠ 팀장이 답변을 기다리고 있습니다 — 아래 입력창에 답하면 됩니다.';
        pendingChoiceHtml = `
        <div class="pending-choice">
          <div class="pending-choice-question">${title}</div>
          <div class="pending-choice-detail">${escapeHtml(needs === 'approve plan' ? '계획 승인 요청 (approve plan) — 계획을 승인할지, 수정을 요청할지 고릅니다.' : needs)}</div>
          ${terminalOnly ? `<div class="pending-choice-options">${terminalBtnHtml}</div>` : ''}
        </div>`;
      }
    } else {
      // AskUserQuestion 한 번 호출에 질문이 여러 개 실릴 수 있다 — 예전엔 질문마다 카드를 통째로
      // 반복해서 "터미널에서 직접 열기" 버튼까지 여러 개 찍혔다(실사용 지적, 2026-09-18: 답은 터미널
      // 하나로만 하는데 버튼이 여러 개면 어느 걸 눌러야 하는지 헷갈림). 첫 질문만 카드로 보여주고,
      // 나머지는 "+N개 더"로 한 줄만 더 붙인다 — 버튼은 카드당 하나로 고정.
      const [first, ...rest] = questions;
      const extraBadge = rest.length ? `<span class="pending-choice-extra">+${rest.length}개 더</span>` : '';
      const restLineHtml = rest.length
        ? `<div class="pending-choice-detail">${rest.map(q => escapeHtml(q.question)).join(' · ')}</div>`
        : '';
      pendingChoiceHtml = `
        <div class="pending-choice">
          <div class="pending-choice-question">${escapeHtml(first.question)} ${extraBadge}</div>
          <div class="pending-choice-detail">선택지: ${first.options.map(o => escapeHtml(o.label)).join(' / ')}</div>
          ${restLineHtml}
          <div class="pending-choice-options">${terminalBtnHtml}</div>
        </div>
      `;
    }
  }

  // 3초마다 도는 폴링 갱신마다 무조건 맨 아래로 스크롤하면, 옛날 대화를 읽으려고 위로 스크롤해둔 걸
  // 계속 끌어내린다 — 이미 맨 아래 근처에 있을 때만("계속 따라가기") 다시 맨 아래로 붙인다.
  const follow = chatFollowing || isChatNearBottom();

  let turns;
  if (!transcript || transcript.length === 0) {
    turns = ['<p style="color:#777">아직 대화 기록이 없습니다 (첫 응답을 기다리는 중일 수 있습니다).</p>'];
  } else {
    turns = transcript.map(chatTurnHtml);
  }
  const redrawn = setChatParts([...turns, queuedTurnHtml, busyBanner, pendingChoiceHtml]);
  chatRenderedLeadId = leadId;
  if (redrawn && follow) scrollChatToBottom();
  // 방금 다시 그린 턴에서는 이전 하이라이트(<mark>)가 사라졌다 — 찾기가 활성 상태면
  // 같은 검색어로 다시 표시해준다(스크롤은 옮기지 않음, refreshChatFindMarks 주석 참고).
  if (redrawn && chatFindState.query) refreshChatFindMarks();
  updateBusyUI();
}

// 화면 밖 대화는 높이를 추정치로 잡아 두므로(style.css의 content-visibility), 맨 아래로 내린 뒤 실제 높이가 계산되는 동안 몇 프레임 더 맞춘다.
// 그 사이 사용자가 위로 올리면 그만둔다.
const SETTLE_BOTTOM_FRAMES = 12;
function scrollChatToBottom() {
  chatFollowing = true;
  let frames = SETTLE_BOTTOM_FRAMES;
  const toBottom = () => {
    if (!chatFollowing) return;
    chatTranscriptEl.scrollTop = chatTranscriptEl.scrollHeight;
    if (frames-- > 0) requestAnimationFrame(toBottom);
  };
  toBottom();
}

const isChatNearBottom = () => chatTranscriptEl.scrollHeight - chatTranscriptEl.scrollTop - chatTranscriptEl.clientHeight < 40;
// 맨 아래에 닿았으면 위로 올리기 전까지 새 내용을 따라간다. 멀리서 한 번에 내려오면 화면에 들어온 턴이 실제 높이로 늘어나 바닥이 다시 멀어지므로,
// 그 순간의 거리만 보면 맨 아래로 내렸는데도 따라가지 않는다.
let chatFollowing = true;
let chatLastScrollTop = 0;
chatTranscriptEl.addEventListener('scroll', () => {
  const top = chatTranscriptEl.scrollTop;
  if (isChatNearBottom()) {
    if (!chatFollowing) { chatFollowing = true; scrollChatToBottom(); }
  } else if (top < chatLastScrollTop) chatFollowing = false;
  chatLastScrollTop = top;
}, { passive: true });

// #chat-transcript 안에서 마우스로 뭔가를 하는 동안(텍스트를 드래그로 선택하거나, CSS
// resize:vertical 모서리를 드래그해 높이를 조절하거나) renderChat()의 3초 폴링이 innerHTML을
// 통째로 새로 그리면(위 renderChatSeq 주석 참고) 그 DOM을 건드리게 된다. 텍스트 선택 중이면
// 브라우저의 Selection이 물고 있던 옛 텍스트 노드가 통째로 사라지고 화면 같은 위치에 새 노드가
// 들어서면서 선택 앵커가 엉뚱한 지점을 잡아 위아래로 튀고(실사용 확인), 리사이즈 드래그 중이면
// 레이아웃 재계산 때문에 같은 증상이 난다.
//
// mousedown~mouseup(버튼을 누르고 있는 동안)만 막으면 부족하다 — 텍스트 선택은 마우스를 뗀
// 뒤에도(복사하려고 Ctrl+C를 누르기 전까지) 그대로 화면에 남아있어야 하는데, mouseup 순간 바로
// 가드를 꺼버리면 그 직후 폴링 틱이 선택을 통째로 날려버린다(실사용 확인: "드래그는 안 튀는데
// 떼고 나면 선택이 초기화된다"). 그래서 mouseup 이후에도 실제로 살아있는 선택(non-collapsed)이
// 이 요소 안에 있으면 계속 건너뛴다 — 사용자가 다른 곳을 클릭해 선택이 풀리면(브라우저가 알아서
// 선택을 지운다) 자연히 다음 폴링부터 다시 그려진다.
let isInteractingWithChatTranscript = false;
chatTranscriptEl.addEventListener('mousedown', () => { isInteractingWithChatTranscript = true; });
window.addEventListener('mouseup', () => { isInteractingWithChatTranscript = false; });

function hasActiveSelectionInChatTranscript() {
  const sel = window.getSelection();
  return !!sel && !sel.isCollapsed && chatTranscriptEl.contains(sel.anchorNode);
}

// Ctrl+F로 채팅 전사(chatTranscriptEl) 안에서 단어를 찾는 기능. chatTranscriptEl은 3초 폴링마다
// (renderChat) innerHTML을 통째로 다시 그리므로, 하이라이트용 <mark>도 그때마다 사라진다 —
// renderChat이 화면을 새로 그린 직후 항상 refreshChatFindMarks()를 다시 불러서 같은 검색어로
// 재적용한다. 다만 그 주기적 재적용에서는 스크롤을 옮기지 않는다(스크롤은 사용자가 검색어를 치거나
// 이전/다음을 눌렀을 때만) — 안 그러면 3초마다 사용자가 읽고 있던 위치에서 현재 매치 위치로 화면이
// 강제로 튀는 불편한 경험이 된다.
const chatFindState = { query: '', matches: [], currentIndex: 0 };

function clearChatFindHighlights() {
  chatTranscriptEl.querySelectorAll('mark.find-match').forEach(mark => {
    const parent = mark.parentNode;
    if (!parent) return;
    parent.replaceChild(document.createTextNode(mark.textContent), mark);
    parent.normalize();
  });
}

function refreshChatFindMarks() {
  clearChatFindHighlights();
  chatFindState.matches = [];
  const query = chatFindState.query.trim();
  if (!query) {
    chatFindStatusEl.textContent = '';
    return;
  }
  const lowerQuery = query.toLowerCase();
  // 매치를 찾는 동안 DOM을 바로 바꾸면(교체된 새 텍스트 노드까지 같이 순회 대상이 되는 등) 트리
  // 순회가 꼬일 수 있어서, 먼저 대상 텍스트 노드를 전부 모아두고 순회가 끝난 뒤에만 교체한다.
  const walker = document.createTreeWalker(chatTranscriptEl, NodeFilter.SHOW_TEXT, null);
  const textNodes = [];
  let node;
  while ((node = walker.nextNode())) textNodes.push(node);

  for (const textNode of textNodes) {
    const text = textNode.textContent;
    const lowerText = text.toLowerCase();
    if (!lowerText.includes(lowerQuery)) continue;
    const parent = textNode.parentNode;
    if (!parent) continue;
    const frag = document.createDocumentFragment();
    let lastEnd = 0;
    let idx;
    while ((idx = lowerText.indexOf(lowerQuery, lastEnd)) !== -1) {
      if (idx > lastEnd) frag.appendChild(document.createTextNode(text.slice(lastEnd, idx)));
      const mark = document.createElement('mark');
      mark.className = 'find-match';
      mark.textContent = text.slice(idx, idx + query.length);
      frag.appendChild(mark);
      chatFindState.matches.push(mark);
      lastEnd = idx + query.length;
    }
    if (lastEnd < text.length) frag.appendChild(document.createTextNode(text.slice(lastEnd)));
    parent.replaceChild(frag, textNode);
  }

  if (chatFindState.matches.length === 0) chatFindState.currentIndex = 0;
  else if (chatFindState.currentIndex >= chatFindState.matches.length) chatFindState.currentIndex = chatFindState.matches.length - 1;
  updateChatFindCurrentClassAndStatus();
}

function updateChatFindCurrentClassAndStatus() {
  chatFindState.matches.forEach((m, i) => m.classList.toggle('find-match-current', i === chatFindState.currentIndex));
  chatFindStatusEl.textContent = chatFindState.matches.length
    ? `${chatFindState.currentIndex + 1}/${chatFindState.matches.length}`
    : (chatFindState.query ? '0/0' : '');
}

function scrollToCurrentChatFindMatch() {
  const current = chatFindState.matches[chatFindState.currentIndex];
  if (current) current.scrollIntoView({ block: 'center' });
}

function moveChatFindMatch(delta) {
  if (!chatFindState.matches.length) return;
  chatFindState.currentIndex = (chatFindState.currentIndex + delta + chatFindState.matches.length) % chatFindState.matches.length;
  updateChatFindCurrentClassAndStatus();
  scrollToCurrentChatFindMatch();
}

function openChatFindBar() {
  chatFindBarEl.hidden = false;
  chatFindInputEl.focus();
  chatFindInputEl.select();
}

function closeChatFindBar() {
  chatFindBarEl.hidden = true;
  chatFindInputEl.value = ''; // 내부 상태(chatFindState.query)만 비우고 이 입력창 값은 안 지우면,
  // 다시 Ctrl+F로 열었을 때 옛 검색어가 그대로 보이는 채로 남아있었다(실사용 지적).
  chatFindState.query = '';
  chatFindState.currentIndex = 0;
  clearChatFindHighlights();
  chatFindState.matches = [];
  chatFindStatusEl.textContent = '';
}

// 다른 입력창(chat-input 등)에 포커스가 있어도 Ctrl+F는 채팅 찾기로 가로챈다 — 브라우저 기본
// 페이지 찾기는 이 앱(Electron)엔 별 의미가 없고, 사용자가 원하는 건 지금 열려있는 대화 내용
// 검색이다. 채팅 패널 자체가 안 열려있으면(팀장 미선택 등) 가로채지 않는다.
document.addEventListener('keydown', e => {
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f' && !leadChatPanelEl.hidden) {
    e.preventDefault();
    openChatFindBar();
  } else if (e.key === 'Escape' && !chatFindBarEl.hidden) {
    closeChatFindBar();
  }
});

chatFindInputEl.addEventListener('input', () => {
  chatFindState.query = chatFindInputEl.value;
  chatFindState.currentIndex = 0;
  refreshChatFindMarks();
  scrollToCurrentChatFindMatch();
});

chatFindInputEl.addEventListener('keydown', e => {
  if (e.key === 'Enter' && !e.isComposing && e.keyCode !== 229) {
    e.preventDefault();
    moveChatFindMatch(e.shiftKey ? -1 : 1);
  } else if (e.key === 'Escape') {
    closeChatFindBar();
  }
});

chatFindPrevBtn.addEventListener('click', () => moveChatFindMatch(-1));
chatFindNextBtn.addEventListener('click', () => moveChatFindMatch(1));
chatFindCloseBtn.addEventListener('click', closeChatFindBar);

// 대기열 항목의 "취소" 버튼 — chatTranscriptEl이 폴링마다(그리고 renderChat 호출마다) innerHTML을
// 통째로 다시 그리므로, 다른 곳(leadMembersChipsEl/fileListContentEl)과 같은 패턴으로 위임 리스너
// 하나만 걸어둔다.
chatTranscriptEl.addEventListener('click', async e => {
  const mdLink = e.target.closest('a[data-url]'); // 답변 안의 링크(보고서·PR 주소 등)는 기본 브라우저로 연다
  if (mdLink) { e.preventDefault(); try { await window.api.openExternalUrl(mdLink.dataset.url); } catch (err) { console.error('링크 열기 실패:', err); } return; }
  if (e.target.closest('[data-load-older]')) { await loadOlderPreviousTurns(); return; }
  const deleteStuckBtn = e.target.closest('[data-delete-stuck]');
  if (deleteStuckBtn) {
    unstickInFlightTurn(deleteStuckBtn.dataset.deleteLead, deleteStuckBtn.dataset.deleteStuck);
    await renderChat();
    return;
  }

  const retryStuckBtn = e.target.closest('[data-retry-stuck]');
  if (retryStuckBtn) {
    const leadId = retryStuckBtn.dataset.retryLead;
    const itemId = retryStuckBtn.dataset.retryStuck;
    // 먹통 항목을 지우기 전에 원문 메시지를 먼저 챙겨둔다 — unstickInFlightTurn이 pendingChatTurns에서
    // 지워버리면 더 이상 꺼내올 수 없다.
    const item = (pendingChatTurns.get(leadId) || []).find(i => i.id === itemId);
    unstickInFlightTurn(leadId, itemId);
    await renderChat();
    if (item) await sendMessageToLead(leadId, item.message);
    return;
  }

  const btn = e.target.closest('[data-cancel-queued]');
  if (!btn) return;
  const leadId = btn.dataset.cancelLead;
  const noticeId = btn.dataset.cancelQueued;
  const answerEl = btn.closest('.chat-answer');
  btn.disabled = true;
  try {
    await window.api.cancelQueuedMessage(leadId, noticeId);
  } catch (err) {
    console.error('대기열 메시지 취소 실패:', err);
    // 실패를 콘솔에만 남기면 사용자는 버튼이 그냥 안 눌리는 것처럼 보인다 — 항목 옆에 짧게
    // 알려준다(다음 renderChat 때 자연스럽게 사라짐). 로컬 상태는 건드리지 않아서 다시 눌러 재시도할 수 있다.
    if (answerEl) {
      answerEl.insertAdjacentHTML('beforeend', `<div style="color:#f14c4c">취소 요청이 실패했습니다: ${escapeHtml(errMsg(err))}</div>`);
    }
    btn.disabled = false;
    return;
  }
  // main.ts 쪽 파일에서 못 찾았어도(이미 전달됐거나 이미 취소됨) 사용자가 취소를 누른 의도는
  // 그대로 반영한다 — 실제로 이미 전달된 경우라면 다음 renderChat에서 트랜스크립트 비교로도
  // 결국 지워지므로 여기서 먼저 지워도 안전하다.
  removePendingChatTurn(leadId, noticeId);
  await renderChat();
});

// formMode('none'/'launch'/'adopt')만으로는 "팀장이 0개라 launch 폼이 기본으로 뜬 상태"를 못
// 구분해서, 대화창/팀원 목록 양쪽에서 써야 하는 이 계산을 함수 하나로 뽑아둔다.
function getEffectiveLeadMode() {
  const hasLeads = lastLeadIds.size > 0;
  return formMode === 'none' && !hasLeads ? 'launch' : formMode;
}

function updateLeadSectionVisibility() {
  const hasLeads = lastLeadIds.size > 0;
  const effectiveMode = getEffectiveLeadMode();

  launchFormPanelEl.hidden = effectiveMode !== 'launch';
  adoptFormPanelEl.hidden = effectiveMode !== 'adopt';
  leadChatPanelEl.hidden = effectiveMode !== 'none' || !selectedLeadId;

  cancelFormBtn.hidden = !(effectiveMode === 'launch' && hasLeads);
  cancelAdoptBtn.hidden = false;
  // 각 버튼은 "자기 자신의 폼이 지금 보이고 있을 때만" 숨긴다 — 팀장이 0개라 launch 폼이 기본으로
  // 뜬 상태에서도 "터미널 세션 이어가기"는 여전히 눌러서 전환할 수 있어야 한다.
  newLeadBtn.hidden = effectiveMode === 'launch';
  adoptLeadBtn.hidden = effectiveMode === 'adopt';
}

newLeadBtn.addEventListener('click', () => {
  formMode = 'launch';
  updateLeadSectionVisibility();
});

cancelFormBtn.addEventListener('click', () => {
  formMode = 'none';
  updateLeadSectionVisibility();
});

// add-member-panel(addMemberBtn/cancelAddMemberBtn)은 열 때/취소할 때 입력값을 전부 비우는데,
// 이 폼은 그게 빠져있어서 세션 ID/디렉토리를 입력했다가 취소하고 나중에 다시 열어도 옛 값이
// 그대로 남아있었다 — 사용자가 새로 입력한다고 착각하고 옛 값 그대로 제출할 위험이 있어서
// 같은 패턴으로 맞춘다.
function resetManualSessionForm() {
  manualSessionIdEl.value = '';
  manualSessionCustomPickedDir = null;
  manualSessionDirSelect.value = '';
  manualSessionStatusEl.textContent = '';
  syncManualSessionResumeBtnState();
}

adoptLeadBtn.addEventListener('click', () => {
  formMode = 'adopt';
  resetManualSessionForm();
  updateLeadSectionVisibility();
  renderAdoptableSessions();
});

cancelAdoptBtn.addEventListener('click', () => {
  formMode = 'none';
  resetManualSessionForm();
  updateLeadSectionVisibility();
});

chatSendBtn.addEventListener('click', sendChatMessage);
chatInputEl.addEventListener('keydown', (e) => {
  // 한글 등 IME로 글자를 조합하는 중의 Enter는 조합을 확정하는 키다 — 이걸 보내기로 처리하면 마지막 글자가 남은 채 메시지가 두 번 나간다.
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && e.keyCode !== 229) {
    e.preventDefault();
    sendChatMessage();
  }
});

// ---------------- 채팅 첨부 ----------------
// 선택한 팀장별로 따로 들고 있다가(다른 팀장 화면으로 가도 섞이지 않게) 전송할 때 메시지 끝에 경로로 붙인다.
const chatAttachmentsEl = document.getElementById('chat-attachments');
const chatAttachBtn = document.getElementById('chat-attach-btn');
const chatAttachHintEl = document.getElementById('chat-attach-hint');
const attachmentsByLead = new Map();
const attachmentThumbs = new Map(); // 붙여넣은 이미지 경로 → 미리보기(data URL). 화면에서만 쓰고 전송과는 무관하다.
function dropAttachmentThumbs(paths) {
  for (const p of paths || []) attachmentThumbs.delete(p);
}

// 칩에는 아주 작은 썸네일만 필요하므로 큰 이미지를 그대로 들고 있지 않고 작게 줄인 data URL로 만든다.
// (이 웹뷰에서는 blob: 이미지 URL이 로드되지 않아 data URL을 쓴다 — 실측.)
function makeThumbDataUrl(srcDataUrl) {
  return new Promise(resolve => {
    const img = new Image();
    img.onload = () => {
      const size = 44; // 칩에서는 22px로 보이지만 고해상도 화면을 위해 2배로 만든다
      const canvas = document.createElement('canvas');
      canvas.width = size; canvas.height = size;
      const scale = Math.max(size / img.width, size / img.height);
      const w = img.width * scale, h = img.height * scale;
      canvas.getContext('2d').drawImage(img, (size - w) / 2, (size - h) / 2, w, h);
      resolve(canvas.toDataURL('image/png'));
    };
    img.onerror = () => resolve(srcDataUrl);
    img.src = srcDataUrl;
  });
}

function renderAttachments() {
  const paths = (selectedLeadId && attachmentsByLead.get(selectedLeadId)) || [];
  chatAttachmentsEl.innerHTML = paths.map((p, i) => `
    <span class="chat-attach-chip" title="${escapeHtml(p)}">
      ${attachmentThumbs.has(p) ? `<img class="chip-thumb" src="${escapeHtml(attachmentThumbs.get(p))}" alt="" />` : ''}
      <span class="chip-name">${escapeHtml(attachmentLabel(p))}</span>
      <button data-remove-attachment="${i}" title="첨부 취소">✕</button>
    </span>`).join('');
  chatAttachHintEl.hidden = paths.length > 0;
}

function addAttachments(paths) {
  if (!selectedLeadId || !paths || !paths.length) return;
  attachmentsByLead.set(selectedLeadId, mergeAttachmentPaths(attachmentsByLead.get(selectedLeadId), paths));
  renderAttachments();
}

// 입력창에 이미지를 붙여넣으면(Ctrl+V) 파일로 저장해서 그 경로를 첨부한다. 글만 붙여넣을 땐 가로채지 않는다.
function blobToBase64(blob) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result).split(',')[1] || '');
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });
}

chatInputEl.addEventListener('paste', async e => {
  const images = [...(e.clipboardData ? e.clipboardData.items : [])]
    .filter(it => it.kind === 'file' && it.type.startsWith('image/'))
    .map(it => it.getAsFile())
    .filter(Boolean);
  if (!images.length || !selectedLeadId) return;
  e.preventDefault();
  const leadId = selectedLeadId;
  for (const file of images) {
    try {
      // 붙여넣기 이벤트가 끝나면 클립보드 파일 객체는 무효가 되므로, 먼저 읽어둔 base64로 미리보기를 새로 만든다.
      const b64 = await blobToBase64(file);
      const saved = await window.api.savePastedImage(b64, file.type);
      attachmentThumbs.set(saved, await makeThumbDataUrl('data:' + file.type + ';base64,' + b64));
      const prev = selectedLeadId;
      selectedLeadId = leadId; // 붙여넣는 동안 팀장 선택이 바뀌었어도 붙여넣은 팀장에게 붙인다
      addAttachments([saved]);
      selectedLeadId = prev;
      renderAttachments();
    } catch (err) {
      console.error('이미지 붙여넣기 실패:', err);
      chatAttachHintEl.hidden = false;
      chatAttachHintEl.textContent = '이미지를 붙여넣지 못했습니다: ' + (err && err.message ? err.message : err);
    }
  }
});

chatAttachBtn.addEventListener('click', async () => {
  try {
    addAttachments(await window.api.pickFiles());
  } catch (err) {
    console.error('파일 선택 실패:', err);
  }
});

chatAttachmentsEl.addEventListener('click', e => {
  const btn = e.target.closest('[data-remove-attachment]');
  if (!btn || !selectedLeadId) return;
  const list = (attachmentsByLead.get(selectedLeadId) || []).slice();
  dropAttachmentThumbs(list.splice(Number(btn.dataset.removeAttachment), 1));
  if (list.length) attachmentsByLead.set(selectedLeadId, list);
  else attachmentsByLead.delete(selectedLeadId);
  renderAttachments();
});

// 창에 파일을 끌어다 놓으면 지금 보고 있는 팀장 대화에 첨부한다(채팅 패널이 보일 때만).
if (window.api.onFilesDropped) {
  window.api.onFilesDropped(paths => {
    if (!leadChatPanelEl.hidden && !previousView) addAttachments(paths);
  });
}
if (window.api.onFilesDragState) {
  window.api.onFilesDragState(active => {
    const on = active && !leadChatPanelEl.hidden && !previousView;
    document.querySelector('.chat-input-row').classList.toggle('drop-active', on);
    document.querySelector('.chat-attach-row').classList.toggle('drop-active', on);
  });
}

async function sendChatMessage() {
  const paths = (selectedLeadId && attachmentsByLead.get(selectedLeadId)) || [];
  if (!selectedLeadId || previousView || busyLeadIds.has(selectedLeadId) || (!chatInputEl.value.trim() && !paths.length)) return;
  // 선택이 자동으로 바뀐 직후의 첫 전송은 보내지 않고 대상 변경을 알린다 — 맞으면 한 번 더 누르면 전송된다.
  if (autoSwitchPending()) {
    autoSwitch.acknowledged = true;
    updateChatTarget();
    return;
  }
  const leadId = selectedLeadId;
  const message = buildMessageWithAttachments(chatInputEl.value, paths);
  chatInputEl.value = '';
  chatDrafts.delete(leadId);
  attachmentsByLead.delete(leadId);
  dropAttachmentThumbs(paths);
  renderAttachments();
  await sendMessageToLead(leadId, message);
}

// sendChatMessage(입력창+선택된 팀장 기준)와 "먹통" 재시도 버튼(임의의 leadId+원문 메시지 기준)이
// 공유하는 실제 전송 로직. leadId는 호출 시점에 selectedLeadId와 다를 수 있으므로(재시도는 사용자가
// 다른 팀장 화면을 보고 있는 동안에도 누를 수 있다) chatSendBtn 라벨 갱신처럼 "현재 보이는 화면"에만
// 영향을 줘야 하는 부분은 매번 selectedLeadId와 비교해서 가드한다.
async function sendMessageToLead(leadId, message) {
  busyLeadIds.add(leadId);
  updateBusyUI();

  // 서버 응답(sendToLead의 IPC 왕복)을 기다리는 동안에도 방금 보낸 메시지가 즉시 보여야 전송이
  // 된 것처럼 느껴진다 — 대기열(queued)과 완전히 같은 pendingChatTurns 구조에 우선 'in-flight'로
  // 넣어서 지금 바로 renderChat()으로 그려준다. 서버가 실제로는 큐에 넣었다고 하면 아래에서
  // kind를 'queued'로 바꾼다. 이렇게 하면 즉시 전송 건도 refreshBoardNow()가 renderChat()으로
  // 화면을 서버 트랜스크립트로 통째로 다시 그려도(아직 이 턴이 없으니) 계속 보인다 — 예전엔
  // optimisticTurn을 DOM에 직접 얹기만 해서, 그 직후 refreshBoardNow()가 화면을 덮어쓰며 이
  // 메시지가 잠깐 사라졌다 나중에 다시 뜨는 것처럼 보이는 버그가 있었다. createdAt은
  // renderQueuedTurnsHtml의 먹통(stuck) 판정 기준선이다.
  const localId = `local-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
  const list = pendingChatTurns.get(leadId) || [];
  list.push({ id: localId, message, kind: 'in-flight', createdAt: Date.now() });
  pendingChatTurns.set(leadId, list);
  renderChat();

  // 버튼이 disabled로 회색이 되는 것만으로는(updateBusyUI) "전송 중"인지 "다른 이유로 잠김"인지
  // 구분이 잘 안 된다는 피드백이 있어서, 전송 자체가 진행 중인 동안엔 버튼 라벨도 짧게 바꿔준다.
  // 지금 화면에 보이는 팀장이 이 leadId일 때만 바꾼다 — 다른 팀장으로 보낸 "먹통 재시도"가 지금
  // 보고 있는 화면의 버튼 라벨을 엉뚱하게 바꿔서는 안 된다.
  const affectsSendBtn = selectedLeadId === leadId;
  if (affectsSendBtn) chatSendBtn.textContent = '전송 중...';

  try {
    const result = await window.api.sendToLead(leadId, message);
    if (!result || result.status === 'not-found') {
      // 오프라인 팀장을 이어하려다 실패한 경우(세션 만료 등) 여기서 걸린다 — 조용히 넘어가지 않는다.
      updatePendingChatTurn(leadId, localId, { kind: 'failed', failedReason: '이어하기에 실패했습니다 — 세션이 만료됐거나 claude CLI 실행에 문제가 있을 수 있습니다.' });
      await renderChat();
      return;
    }
    if (result.status === 'attach-open') {
      // main.ts의 send-to-lead가 이 팀장에 "터미널에서 직접 열기"로 띄운 attach 창이 아직
      // 붙어있는 걸 감지하고 stop→resume 자체를 시도하지 않은 경우 — 그대로 보냈다간 attach의
      // 독립적인 재연결과 경합해서 세션이 갈라질 수 있다(실사용 재현). 'failed'와 달리 원인을
      // 정확히 알 수 있으니 그대로 알려준다.
      updatePendingChatTurn(leadId, localId, { kind: 'failed', failedReason: '터미널이 열려있어서 보낼 수 없습니다 — 이 팀장에 연결된 터미널 창(터미널에서 직접 열기)을 닫은 뒤 "재시도"를 누르세요.' });
      await renderChat();
      return;
    }
    if (result.status === 'paused') {
      // 사용 한도로 일시정지 중 — 보내지 않았다. 쓴 내용은 남겨 두고 풀린 뒤 "재시도"로 보낼 수 있게 한다.
      updatePendingChatTurn(leadId, localId, { kind: 'failed', failedReason: result.message });
      await renderChat();
      return;
    }
    if (result.status === 'failed') {
      // main.ts의 resumeLead가 null을 반환한 경우(정지 실패 등으로 resume 자체를 포기) — 예전엔
      // 이걸 'sent'로 뭉뚱그려서 selectedLeadId가 null로 덮어써지며 대화창이 조용히 사라지는 것처럼
      // 보이는 버그가 있었다. 'not-found'와 같은 방식으로 명확히 실패를 알린다.
      updatePendingChatTurn(leadId, localId, { kind: 'failed', failedReason: '전송에 실패했습니다 — 팀장 세션을 정지하지 못해 재개를 포기했습니다. 잠시 후 "재시도"를 눌러보세요.' });
      await renderChat();
      return;
    }
    if (result.status === 'queued') {
      // 팀장이 지금 작업 중이면 claude CLI 자체에 실행 중인 세션에 끼어들어 입력만 추가하는 기능이
      // 없어서(claude --help 확인) stop→resume으로 끊는 수밖에 없다 — main.ts가 끊지 않고 큐에
      // 담아뒀다가 팀장이 idle/blocked가 되면 자동으로 전달한다. 방금 'in-flight'로 넣어둔 항목을
      // 'queued'로 바꾸고 id도 main.ts가 발급한 PendingNotice.id로 갱신한다(이후 취소/전달완료
      // 판정에 쓰인다).
      updatePendingChatTurn(leadId, localId, { id: result.id, kind: 'queued' });
      // 3초 폴링을 기다리지 않고 팀장의 busy 표시 등을 바로 반영한다(카드 새로고침 버튼과 동일한 방식).
      await refreshBoardNow();
      return;
    }
    // 여기까지 왔으면 resume이 성공해서 메시지가 세션에 들어갔다 — renderQueuedTurnsHtml이 "처리 중"과
    // "먹통"을 가르는 근거다. movePendingChatTurns 전에(옛 id 밑에 있을 때) 표시해야 한다.
    updatePendingChatTurn(leadId, localId, { delivered: true, deliveredAt: Date.now() });
    // resumeLead가 다른 짧은 id로 깨어날 수 있다(main.ts resumeLead 주석 참고) — 반영하지 않으면
    // 대화창 선택이 풀려서 방금 보낸 대화가 사라진 것처럼 보인다. pendingChatTurns는 사용자가 그
    // 사이 어디로 이동했든 항상 새 id 밑으로 옮긴다(대기 중이던 메시지 자체는 새 id로 계속
    // 추적돼야 renderChat()이 나중에 그 팀장으로 돌아왔을 때 찾을 수 있다).
    movePendingChatTurns(leadId, result.id);
    migrateDraftId(leadId, result.id);
    // 그런데 화면 전환(selectedLeadId 갱신)은 사용자가 이 응답을 기다리는 동안 다른 팀장으로
    // 이미 옮겨갔으면 하면 안 된다 — autoStallNudgeToggle 핸들러가 이미 쓰는 것과 같은 가드
    // (요청 시작 시점의 leadId와 지금 selectedLeadId가 같을 때만 갱신). 안 그러면 사용자가
    // B로 이동해 있는데 응답이 늦게 온 A의 결과가 selectedLeadId를 다시 A로 덮어써서, 화면이
    // 사용자가 보고 있던 B에서 A로 튕겨나가는 사고가 난다(실사용 재현).
    if (selectedLeadId === leadId) selectedLeadId = result.id;
    // renderChat()만 부르면 대화 내용만 갱신되고, 카드의 busy 표시 등은 다음 3초 폴링까지 그대로다 —
    // refreshBoardNow()가 renderBoard()를 거쳐 renderChat()까지 알아서 호출해주므로 이걸로 대체한다.
    // 이건 selectedLeadId가 바뀌었든 아니든 항상 호출해야 한다(카드 목록 자체는 항상 최신이어야 함).
    await refreshBoardNow();
  } catch (err) {
    updatePendingChatTurn(leadId, localId, { kind: 'failed', failedReason: `이어하기 중 오류가 발생했습니다: ${errMsg(err)}` });
    await renderChat();
  } finally {
    if (affectsSendBtn) chatSendBtn.textContent = chatSendBtnDefaultLabel;
    busyLeadIds.delete(leadId);
    updateBusyUI();
  }
}

// 재시작/작업종료 확인 모달을 열 때, 그 팀장에게 아직 전달 안 된 대기열 메시지가 있으면 몇 건
// 있는지 미리 경고해준다 — 재시작은 internalId가 그대로라 큐가 자연히 이어서 전달되지만, 작업종료는
// 세션 자체를 멈추므로 그 전에 사용자가 알고 결정할 수 있어야 한다.
async function updatePendingNoticeWarning(warningEl, leadId) {
  if (!leadId) { warningEl.hidden = true; return; }
  try {
    const count = (await window.api.getPendingNoticeIds(leadId)).length;
    if (count > 0) {
      warningEl.textContent = `⚠ 아직 전달되지 않은 대기열 메시지가 ${count}건 있습니다.`;
      warningEl.hidden = false;
    } else {
      warningEl.hidden = true;
    }
  } catch (err) {
    console.error('대기열 메시지 수 확인 실패:', err);
    warningEl.hidden = true;
  }
}

autoStallNudgeToggle.addEventListener('change', async () => {
  if (!selectedLeadId) return;
  const targetLeadId = selectedLeadId; // 요청 도중 사용자가 다른 팀장으로 바꿀 수 있어 스냅샷해둔다
  const value = autoStallNudgeToggle.checked;
  pendingAutoStallNudgeLeadId = targetLeadId;
  autoStallNudgeToggle.disabled = true;
  try {
    await window.api.setLeadAutoStallNudge(targetLeadId, value);
  } catch (err) {
    console.error('자동 진행 설정 변경 실패:', err);
    // 그 사이 사용자가 다른 팀장을 선택했으면, 지금 체크박스는 이미 다른 팀장을 나타내고 있다 —
    // 되돌리면 엉뚱한 팀장의 값을 건드리는 꼴이라 여전히 같은 팀장을 보고 있을 때만 되돌린다.
    if (selectedLeadId === targetLeadId) autoStallNudgeToggle.checked = !value;
  } finally {
    pendingAutoStallNudgeLeadId = null;
    if (selectedLeadId === targetLeadId) autoStallNudgeToggle.disabled = false;
    // 팀장이 바뀌었으면 여기서 손대지 않는다 — 다음 syncAutoStallNudgeToggle(폴링 등)이 지금
    // 선택된 팀장 값으로 알아서 다시 맞춰준다.
  }
});

restartLeadBtn.addEventListener('click', () => {
  showModal(restartLeadPanelEl);
  restartInstructionEl.value = '';
  restartStatusEl.textContent = '';
  updatePendingNoticeWarning(restartPendingWarningEl, selectedLeadId);
});

restartCancelBtn.addEventListener('click', () => {
  hideModal(restartLeadPanelEl);
});

restartConfirmBtn.addEventListener('click', async () => {
  if (!selectedLeadId || busyLeadIds.has(selectedLeadId)) return;
  const leadId = selectedLeadId;
  busyLeadIds.add(leadId);
  updateBusyUI();
  restartConfirmBtn.disabled = true;
  restartStatusEl.textContent = '새 세션을 시작하는 중...';
  try {
    const result = await window.api.restartLead(leadId, restartInstructionEl.value.trim());
    if (result && result.id) {
      // 다음 보드 갱신 전까지 목록에는 옛 id만 있다 — 그대로 두면 새 id로 이 팀장을 못 찾아 "이전 대화" 버튼 등이 잠깐 사라진다.
      const restartedRow = lastRows.find(r => r.isLead && r.id === leadId);
      if (restartedRow) restartedRow.id = result.id;
      selectedLeadId = result.id;
      previousView = null; // 새로 시작한 대화를 보여준다
      hideModal(restartLeadPanelEl);
      restartStatusEl.textContent = '';
      await renderChat();
      renderMemberRow(); // 새 세션이라 소속 팀원이 없을 테니, 폴링 안 기다리고 바로 비워서 보여준다
    } else {
      // main.ts가 실패 사유(타임아웃/레코드 없음 등)를 함께 돌려주므로 그대로 보여준다 — "왜"를
      // 몰라 재현·진단이 안 되던 문제를 해결하기 위한 것이다.
      restartStatusEl.textContent = result && result.error
        ? `새 세션 시작에 실패했습니다 — ${result.error}`
        : '새 세션 시작에 실패했습니다.';
    }
  } catch (err) {
    restartStatusEl.textContent = `새 세션 시작 중 오류가 발생했습니다: ${errMsg(err)}`;
  } finally {
    busyLeadIds.delete(leadId);
    restartConfirmBtn.disabled = false;
    updateBusyUI();
  }
});

endWorkBtn.addEventListener('click', () => {
  showModal(endWorkPanelEl);
  endWorkStatusEl.textContent = '';
  updatePendingNoticeWarning(endWorkPendingWarningEl, selectedLeadId);
});

endWorkCancelBtn.addEventListener('click', () => {
  hideModal(endWorkPanelEl);
});

endWorkConfirmBtn.addEventListener('click', async () => {
  if (!selectedLeadId || busyLeadIds.has(selectedLeadId)) return;
  const leadId = selectedLeadId;
  busyLeadIds.add(leadId);
  updateBusyUI();
  endWorkConfirmBtn.disabled = true;
  endWorkStatusEl.textContent = '팀원부터 종료하는 중...';
  try {
    const result = await window.api.endLeadWork(leadId);
    if (result && result.success) {
      hideModal(endWorkPanelEl);
      endWorkStatusEl.textContent = '';
      await refreshBoardNow();
    } else if (result && result.memberFailures && result.memberFailures.length > 0) {
      endWorkStatusEl.textContent = `팀장 종료에 실패했습니다. (팀원 종료도 일부 실패: ${result.memberFailures.join(', ')})`;
    } else {
      endWorkStatusEl.textContent = '팀장 종료에 실패했습니다.';
    }
  } catch (err) {
    endWorkStatusEl.textContent = `작업 종료 중 오류가 발생했습니다: ${errMsg(err)}`;
  } finally {
    busyLeadIds.delete(leadId);
    endWorkConfirmBtn.disabled = false;
    updateBusyUI();
  }
});

// ---------------- 작업 탭: 기존 세션 연결 ----------------

function relativeAge(startedAt) {
  if (!startedAt) return '';
  const mins = Math.floor((Date.now() - startedAt) / 60000);
  if (mins < 1) return '방금';
  if (mins < 60) return `${mins}분 전`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}시간 전`;
  return `${Math.floor(hours / 24)}일 전`;
}

// 백그라운드 세션(그대로 연결)과 인터랙티브 세션(복사본을 만들어 연결)을 하나의 목록으로 합친다 —
// 사용자 입장에선 어느 쪽이든 "연결하기" 하나로 충분하고, 내부 처리 방식만 달라진다.
async function renderAdoptableSessions() {
  let bgSessions, itSessions;
  try {
    [bgSessions, itSessions] = await Promise.all([
      window.api.getAdoptableSessions(),  // 최신순 정렬됨(main.ts)
      window.api.getInteractiveSessions(),
    ]);
  } catch (err) {
    adoptableSelect.innerHTML = '<option value="">-- 연결할 세션 선택 --</option>';
    adoptStatusEl.textContent = `세션 목록을 불러오지 못했습니다: ${errMsg(err)}`;
    return;
  }
  adoptableEntriesByValue = new Map();
  const options = ['<option value="">-- 연결할 세션 선택 --</option>'];

  bgSessions.forEach(s => {
    const value = `bg:${s.id}`;
    adoptableEntriesByValue.set(value, { kind: 'background', id: s.id });
    const age = relativeAge(s.startedAt);
    const state = s.status || s.state || '';
    options.push(`<option value="${escapeHtml(value)}">${escapeHtml(dirLabel(s.cwd))} · ${age}${state ? ` · ${escapeHtml(state)}` : ''}</option>`);
  });
  itSessions.forEach(s => {
    const value = `it:${s.sessionId}`;
    adoptableEntriesByValue.set(value, { kind: 'interactive', sessionId: s.sessionId, cwd: s.cwd });
    const age = relativeAge(s.startedAt);
    options.push(`<option value="${escapeHtml(value)}">${escapeHtml(dirLabel(s.cwd))} · ${age} · 대화중(복사본 생성)</option>`);
  });

  adoptableSelect.innerHTML = options.join('');
  syncAdoptBtnState();
  adoptStatusEl.textContent = adoptableEntriesByValue.size === 0
    ? '연결할 수 있는 세션이 없습니다.'
    : '';
}

refreshAdoptableBtn.addEventListener('click', renderAdoptableSessions);

adoptableSelect.addEventListener('change', () => {
  syncAdoptBtnState();
});

adoptBtn.addEventListener('click', async () => {
  const entry = adoptableEntriesByValue.get(adoptableSelect.value);
  if (!entry) return;
  adoptBtn.disabled = true;
  adoptStatusEl.textContent = entry.kind === 'background' ? '연결하는 중...' : '복사본을 만드는 중...';
  try {
    const id = entry.kind === 'background'
      ? await window.api.adoptLead(entry.id)
      : await window.api.forkSessionAsLead(entry.sessionId, entry.cwd);
    if (id) {
      adoptStatusEl.textContent = entry.kind === 'background'
        ? `연결됐습니다(${id}).`
        : `복사본을 연결했습니다(${id}). 원본 세션은 그대로입니다.`;
      formMode = 'none';
      selectedLeadId = id;
      renderMemberRow(); // 폴링 안 기다리고 이 팀장 소속 팀원으로 바로 갱신
      updateLeadSectionVisibility();
    } else {
      adoptStatusEl.textContent = '연결에 실패했습니다 — 세션이 이미 종료됐을 수 있습니다.';
    }
  } catch (err) {
    adoptStatusEl.textContent = `연결 중 오류가 발생했습니다: ${errMsg(err)}`;
  } finally {
    adoptBtn.disabled = false;
  }
});

manualSessionIdEl.addEventListener('input', () => {
  syncManualSessionResumeBtnState();
});

manualSessionDirSelect.addEventListener('change', () => {
  syncManualSessionResumeBtnState();
});

pickManualSessionDirBtn.addEventListener('click', async () => {
  try {
    const dir = await window.api.pickDirectory();
    if (dir) {
      manualSessionCustomPickedDir = dir;
      await renderFavorites();
    }
  } catch (err) {
    manualSessionStatusEl.textContent = `폴더 선택에 실패했습니다: ${errMsg(err)}`;
  }
});

manualSessionResumeBtn.addEventListener('click', async () => {
  const sessionId = manualSessionIdEl.value.trim();
  const dir = manualSessionDirSelect.value;
  if (!sessionId || !dir) return;
  manualSessionResumeBtn.disabled = true;
  manualSessionStatusEl.textContent = '이어하는 중...';
  try {
    const id = await window.api.forkSessionAsLead(sessionId, dir);
    if (id) {
      // 원본 세션이 이미 죽어있었으면 그 세션 자체가 그대로 복구되고(같은 짧은 id로 재등록됨),
      // 아직 살아있었으면(예: 다른 터미널에서 대화 중) 복사본이 새로 생긴다 — CLI 자체의 동작이라
      // 여기서 미리 구분할 수 없어서 문구도 두 경우를 다 포괄해서 안내한다.
      manualSessionStatusEl.textContent = `이어졌습니다(${id}). 원래 세션이 죽어있었다면 그 세션이 그대로 복구된 것이고, 살아있었다면 복사본입니다.`;
      manualSessionIdEl.value = '';
      formMode = 'none';
      selectedLeadId = id;
      renderMemberRow(); // 폴링 안 기다리고 이 팀장 소속 팀원으로 바로 갱신
      updateLeadSectionVisibility();
    } else {
      manualSessionStatusEl.textContent = '이어하기에 실패했습니다 — 세션 ID가 정확한지, claude --version/claude --bg가 정상 동작하는지 확인해보세요.';
    }
  } catch (err) {
    manualSessionStatusEl.textContent = `이어하는 중 오류가 발생했습니다: ${errMsg(err)}`;
  } finally {
    manualSessionResumeBtn.disabled = false;
  }
});

// ---------------- 세션 정리 탭 ----------------

function tagLabel(s) {
  if (s.tag === 'lead') return '팀장';
  if (s.tag === 'member') return '팀원';
  // 등록은 안 됐지만(SKILL.md의 "띄우자마자 등록해라"를 놓친 경우 — 실사용에서 팀장 자신도
  // 이걸 깜빡한 적이 있다) 그 팀장의 승인된 디렉토리에서 그 팀장이 뜬 뒤 나타났다는 정황만으로
  // "이 팀장 소속일 수 있음"이라고 추정된 경우를 구분해서 보여준다(guessProbableLeadId, main.ts).
  return s.probableLeadId ? '미등록(추정 팀원)' : '미등록';
}

function cleanupItemHtml(s, indented) {
  const registerBtn = s.tag === 'untracked' && s.probableLeadId
    ? `<button class="register-probable-btn" data-register-probable="${escapeHtml(s.id)}" data-lead-id="${escapeHtml(s.probableLeadId)}" title="이 세션을 ${escapeHtml(s.probableLeadId)} 팀장의 정식 팀원으로 등록합니다">팀원으로 등록</button>`
    : '';
  // 팀장이 EnterWorktree로 잠깐 자리를 옮기면 s.cwd가 등록된 디렉토리와 달라진다 — 그걸로 제목을
  // 지으면 마치 새 팀장이 생긴 것처럼 보이므로(실사용 재현), 등록된 디렉토리(registeredDir)가 있으면
  // 그걸 제목으로 쓴다. cwd 자체는 메타 줄에 그대로 남겨서 "지금 어디 있는지"는 계속 보이게 한다.
  const titleDir = s.registeredDir || s.cwd;
  return `
    <div class="cleanup-item ${statusClass(s)}${indented ? ' cleanup-item-indented' : ''}">
      <div class="cleanup-info">
        <div class="cleanup-top">${escapeHtml(dirLabel(titleDir))}<span class="cleanup-tag">${tagLabel(s)}</span></div>
        <div class="cleanup-meta">${escapeHtml(s.cwd)} · ${relativeAge(s.startedAt)} · ${escapeHtml(s.status || s.state || '')}</div>
      </div>
      ${registerBtn}
      <button class="stop-btn" data-stop-bg="${escapeHtml(s.id)}">종료</button>
    </div>
  `;
}

// 팀장 카드 먼저, 그 아래 소속 팀원들을 들여쓴 카드로 묶어서 보여준다(cleanup-item-indented).
// 묶는 로직 자체는 lib/cleanupGrouping.js의 groupSessionsByTeam(순수 함수, 테스트 대상)이 맡고,
// 여기서는 그 결과를 HTML로만 옮긴다.
function groupCleanupSessions(sessions) {
  const { teams, orphans } = groupSessionsByTeam(sessions);
  const teamsHtml = teams
    .map(({ lead, members }) => cleanupItemHtml(lead, false) + members.map(m => cleanupItemHtml(m, true)).join(''))
    .join('');
  const orphansHtml = orphans.length
    ? `<div class="cleanup-group-label">소속 팀장이 없는 세션</div>${orphans.map(s => cleanupItemHtml(s, false)).join('')}`
    : '';
  return teamsHtml + orphansHtml;
}

// 이 탭이 보는 세션 목록은 "지금 이 프로세스가 아는 leads.json"에 등록됐는지로만 팀장/팀원/미등록을
// 가른다 — 그래서 같은 앱을 다른 --user-data-dir(예: 격리된 테스트 인스턴스)로 하나 더 띄우면, 그
// 인스턴스 입장에선 실제로는 다른 프로세스(원래 인스턴스)가 멀쩡히 쓰고 있는 세션도 전부 "소속 팀장이
// 없는 세션"으로 보여서 실수로 종료 버튼을 누르기 쉽다(실측 확인, 2026-09-17 UI 점검 중) — 이 탭 자체가
// "실수로 끄는 걸 막기 위해 작업 탭과 분리했다"는 목적을 갖고 있었는데, 정작 탭 안에서는 클릭 한 번으로
// 되돌릴 수 없이 즉시 종료돼버려서 그 목적을 절반만 채우고 있었다. 어느 세션인지 이름을 보여주고 한 번
// 더 확인받는 모달을 거치도록 한다.
let lastCleanupSessions = [];
let cleanupStopTargetId = null;

async function renderCleanupSessions() {
  let sessions;
  try {
    sessions = await window.api.getAllBackgroundSessions();
  } catch (err) {
    cleanupListEl.innerHTML = `<div class="empty-hint">세션 목록을 불러오지 못했습니다: ${escapeHtml(errMsg(err))}</div>`;
    return;
  }
  lastCleanupSessions = sessions;
  cleanupListEl.innerHTML = sessions.length ? groupCleanupSessions(sessions) : '<div class="empty-hint">떠있는 백그라운드 세션이 없습니다.</div>';

  cleanupListEl.querySelectorAll('[data-stop-bg]').forEach(btn => {
    btn.addEventListener('click', () => {
      const id = btn.dataset.stopBg;
      const s = lastCleanupSessions.find(x => x.id === id);
      cleanupStopTargetId = id;
      cleanupStopInfoEl.textContent = s
        ? `${tagLabel(s)} · ${dirLabel(s.registeredDir || s.cwd)} (${s.cwd}) · ${s.status || s.state || ''}`
        : id;
      showModal(cleanupStopPanelEl);
    });
  });

  cleanupListEl.querySelectorAll('[data-register-probable]').forEach(btn => {
    btn.addEventListener('click', async () => {
      btn.disabled = true;
      try {
        const ok = await window.api.registerProbableMember(btn.dataset.registerProbable, btn.dataset.leadId);
        if (!ok) console.error('팀원 등록 실패 — 세션 또는 팀장이 이미 사라졌을 수 있습니다.');
      } catch (err) {
        console.error('팀원 등록 중 오류:', err);
      } finally {
        await renderCleanupSessions();
      }
    });
  });
}

refreshCleanupBtn.addEventListener('click', renderCleanupSessions);

document.querySelector('.tab-btn[data-tab="cleanup"]').addEventListener('click', renderCleanupSessions);

cleanupStopCancelBtn.addEventListener('click', () => {
  cleanupStopTargetId = null;
  hideModal(cleanupStopPanelEl);
});

cleanupStopConfirmBtn.addEventListener('click', async () => {
  if (!cleanupStopTargetId) return hideModal(cleanupStopPanelEl);
  const id = cleanupStopTargetId;
  cleanupStopConfirmBtn.disabled = true;
  try {
    await window.api.stopBackgroundSession(id);
  } catch (err) {
    console.error('세션 종료 실패:', err);
  } finally {
    cleanupStopConfirmBtn.disabled = false;
    cleanupStopTargetId = null;
    hideModal(cleanupStopPanelEl);
    await renderCleanupSessions();
  }
});

// ---------------- 히스토리 탭 (오프라인 팀장 모음 + 이어하기) ----------------

// resume 유효기간이 공식적으로 알려진 게 없어서 정확한 컷오프는 못 정한다 — 그냥 "오래됐다"는 걸
// 경고 색으로만 알려주고, 실제 이어짐 여부는 시도해봐야 안다(sendChatMessage의 실패 처리 참고).
// daily-journal이 남기는 summary([F]/[T]/[S] 구조로 파일·도구·핵심을 정리한 것)가 있으면 그걸 쓰고,
// 없으면 prompt/answer 원문을 잘라서 보여준다.
// 원본 문자열 기준으로 길이를 재서 자르고(이스케이프 후에 자르면 "&amp;" 같은 엔티티가 중간에
// 잘려 보일 수 있다), 잘렸을 때만 끝에 말줄임표를 붙인다 — 안 그러면 문장이 뚝 끊긴 것처럼 보인다.
function truncateForPreview(str, len) {
  if (!str) return '';
  return str.length > len ? `${escapeHtml(str.slice(0, len))}…` : escapeHtml(str);
}

function formatPreview(preview, promptLen, answerLen) {
  if (!preview) return '(대화 기록 없음)';
  if (preview.summary) return escapeHtml(preview.summary);
  return `${truncateForPreview(preview.prompt, promptLen)}\n→ ${truncateForPreview(preview.answer, answerLen)}`;
}

// 마지막으로 대화한 시각(ms) — daily-journal의 마지막 기록 시각이 있으면 그걸, 없으면(저널이 한 번도
// 안 남은 세션) 시작 시각을 쓴다. 히스토리 정렬과 만료 위험 배지가 같은 기준을 쓴다. 알 수 없으면 0.
function historyLastActiveMs(row) {
  const journalMs = row.preview?.time ? new Date(row.preview.time.replace(' ', 'T')).getTime() : NaN;
  // 저널이 안 남는 세션(시크릿 모드 등)은 preview가 없다 — 세션 원본 파일의 마지막 수정 시각(lastActiveAt)이
  // 대신 마지막 대화 시각을 알려준다. 둘 다 있으면 더 늦은 쪽(저널은 분 단위라 파일 시각이 더 정확하다).
  const fileMs = typeof row.lastActiveAt === 'number' ? row.lastActiveAt : NaN;
  const best = Math.max(Number.isNaN(journalMs) ? 0 : journalMs, Number.isNaN(fileMs) ? 0 : fileMs);
  if (best) return best;
  const startedMs = new Date(row.startedAt).getTime();
  return Number.isNaN(startedMs) ? 0 : startedMs;
}

function historyRiskBadge(row) {
  const lastActiveMs = historyLastActiveMs(row);
  if (!lastActiveMs) return '';
  const days = Math.floor((Date.now() - lastActiveMs) / 86400000);
  if (days > 30) return `<span class="history-risk risk-high">${days}일 전 — 만료됐을 수 있음</span>`;
  if (days > 20) return `<span class="history-risk risk-mid">${days}일 전 — 곧 만료 위험</span>`;
  return '';
}

function renderHistoryCard(row) {
  return `
    <div class="history-item" data-history-lead="${escapeHtml(row.id)}">
      <div class="history-top">
        <span>${escapeHtml(row.label || row.projectName)}</span>
        ${row.secret ? '<span class="secret-badge" title="시크릿 모드로 띄웠던 팀장입니다">🔒</span>' : ''}
        ${row.name ? `<span class="history-topic">${escapeHtml(row.name)}</span>` : ''}
        ${historyRiskBadge(row)}
        <button class="history-delete-btn" data-delete-history="${escapeHtml(row.internalId || '')}" title="Team Monitor 히스토리에서만 삭제합니다(실제 대화 파일은 안 지움)">삭제</button>
      </div>
      <div class="history-meta">${escapeHtml(row.cwd)} · ${relativeAge(row.startedAt)} 시작</div>
      ${row.startupWarning ? `<div class="history-startup-warning">⚠️ ${escapeHtml(row.startupWarning)}</div>` : ''}
      ${row.preview ? `<div class="history-preview">${formatPreview(row.preview, 80, 160)}</div>` : ''}
      ${row.previousSessionCount ? `<button class="history-previous-btn" data-previous-history="${escapeHtml(row.id)}" title="맥락을 초기화하기 전의 대화를 읽기 전용으로 봅니다(이어하기가 아닙니다)">이전 대화 ${escapeHtml(String(row.previousSessionCount))}개</button>` : ''}
      <div class="history-hint">눌러서 이어하기 — 작업 탭으로 이동해 대화창에서 메시지를 보내면 다시 깨어나고, "새 작업 시작"을 누르면 이전 대화 없이 완전히 새로운 작업으로 다시 띄울 수도 있습니다</div>
    </div>
  `;
}

let historyDeleteTargetId = null;

function renderHistory() {
  // 만든 순서(leads.json 기록 순서)가 아니라 가장 최근에 대화한 팀장이 위로 오게 정렬한다. 같은 시각이면
  // 원래 순서를 유지한다(Array.prototype.sort는 안정 정렬).
  const offlineLeads = lastRows.filter(r => r.isLead && r.offline)
    .sort((a, b) => historyLastActiveMs(b) - historyLastActiveMs(a));
  historyListEl.innerHTML = offlineLeads.length
    ? offlineLeads.map(renderHistoryCard).join('')
    : '<div class="empty-hint">이전에 작업한 팀장이 없습니다.</div>';

  historyListEl.querySelectorAll('[data-history-lead]').forEach(el => {
    el.addEventListener('click', () => {
      document.querySelector('.tab-btn[data-tab="work"]').click();
      selectLead(el.dataset.historyLead);
    });
  });

  // "이전 대화" 버튼도 카드 클릭(이어하기)과 겹치지 않게 전파를 막는다.
  historyListEl.querySelectorAll('[data-previous-history]').forEach(btn => {
    btn.addEventListener('click', e => {
      e.stopPropagation();
      document.querySelector('.tab-btn[data-tab="work"]').click();
      selectLead(btn.dataset.previousHistory, { previous: true });
    });
  });

  // "삭제" 버튼은 카드 전체의 클릭(이어하기로 이동)과 같은 영역에 있으므로 stopPropagation으로
  // 부모 카드의 클릭 리스너를 막는다 — 안 그러면 삭제 확인 모달을 열려다 작업 탭으로 튕겨나간다.
  historyListEl.querySelectorAll('[data-delete-history]').forEach(btn => {
    btn.addEventListener('click', e => {
      e.stopPropagation();
      const internalId = btn.dataset.deleteHistory;
      const row = lastRows.find(r => r.isLead && r.internalId === internalId);
      historyDeleteTargetId = internalId;
      historyDeleteInfoEl.textContent = row ? `${row.label || row.projectName} · ${row.cwd}` : '';
      showModal(historyDeletePanelEl);
    });
  });
}

historyDeleteCancelBtn.addEventListener('click', () => {
  historyDeleteTargetId = null;
  hideModal(historyDeletePanelEl);
});

historyDeleteConfirmBtn.addEventListener('click', async () => {
  if (!historyDeleteTargetId) return hideModal(historyDeletePanelEl);
  const internalId = historyDeleteTargetId;
  historyDeleteConfirmBtn.disabled = true;
  try {
    const result = await window.api.deleteLeadHistory(internalId);
    if (!result || !result.success) {
      historyDeleteInfoEl.insertAdjacentHTML('beforeend', `<div style="color:#f14c4c">삭제 실패: ${escapeHtml((result && result.error) || '알 수 없는 오류')}</div>`);
      return;
    }
    historyDeleteTargetId = null;
    hideModal(historyDeletePanelEl);
    await renderHistory();
  } catch (err) {
    historyDeleteInfoEl.insertAdjacentHTML('beforeend', `<div style="color:#f14c4c">삭제 중 오류: ${escapeHtml(errMsg(err))}</div>`);
  } finally {
    historyDeleteConfirmBtn.disabled = false;
  }
});

refreshHistoryBtn.addEventListener('click', renderHistory);

document.querySelector('.tab-btn[data-tab="history"]').addEventListener('click', renderHistory);

// ---------------- 작업 탭: 보드(팀장 목록 / 팀원) ----------------

// 데몬이 저장한 모델 문자열("opus", "sonnet[1m]" 등)을 선택지 값/표시 이름으로 바꾼다. 없으면 기본 모델.
function modelBase(model) {
  const m = String(model || '').toLowerCase();
  return ['haiku', 'sonnet', 'opus', 'fable'].find(x => m.startsWith(x)) || (m ? 'custom' : 'default');
}
function modelButtonHtml(row) {
  if (!row.id || row.offline) return '';
  const label = row.model ? row.model : '기본';
  return `<button class="model-pill" data-change-model="${escapeHtml(row.id)}" data-model-name="${escapeHtml(row.label || row.projectName || row.id)}" data-model-current="${escapeHtml(row.model || '')}" title="이 세션의 모델을 바꿉니다(세션을 잠시 멈췄다 같은 대화로 재개)">${escapeHtml(label)}</button>`;
}

function modelRowHtml(row) {
  const pill = modelButtonHtml(row);
  return pill ? `<div class="model-row"><span>모델</span>${pill}</div>` : '';
}

function renderMemberCard(row, leadLabelById) {
  const statusLabel = statusLabelKo(row);
  const preview = formatPreview(row.preview, 100, 220);
  const attachBtn = row.kind === 'background' && row.id
    ? `<button data-attach="${escapeHtml(row.id)}">터미널 열기</button>`
    : '';
  const leadDisplay = row.leadId ? (leadLabelById.get(row.leadId) || row.leadId) : '';
  return `
    <div class="session-card member-card ${statusClass(row)}">
      <div class="top-line">
        <span>${escapeHtml(row.label || row.projectName)}</span>
        ${row.secret ? '<span class="secret-badge" title="시크릿 팀장이 만든 팀원입니다">🔒</span>' : ''}
        <span>${escapeHtml(statusLabel)}</span>
      </div>
      ${modelRowHtml(row)}
      ${row.leadId ? `<div class="member-of">소속 팀장: ${escapeHtml(leadDisplay)}${row.role ? ` · 역할: ${escapeHtml(row.role)}` : ''}</div>` : ''}
      <div class="meta">${escapeHtml(row.cwd)}</div>
      <div class="preview">${preview}</div>
      <div class="actions">
        ${attachBtn}
        ${row.sessionId ? `<button data-member-activity="${escapeHtml(row.sessionId)}" data-activity-cwd="${escapeHtml(row.cwd)}" data-activity-title="${escapeHtml(row.label || row.projectName)}" title="이 팀원이 받은 지시와 한 일(도구 호출 포함)을 봅니다">대화 보기</button>` : ''}
        <div class="card-menu">
          <button class="menu-btn" data-menu-toggle title="더 보기">⋯</button>
          <div class="menu-pop" hidden>
            <button data-files="${escapeHtml(row.cwd)}">커밋 대상</button>
            <button data-refresh-member="${escapeHtml(row.id)}" title="이 팀원 최신 상태 새로고침">새로고침</button>
            <button class="stop-btn" data-stop-member="${escapeHtml(row.id)}" title="이 팀원 세션 종료">삭제</button>
          </div>
        </div>
      </div>
    </div>
  `;
}

function renderBoard(rows) {
  lastRows = rows;
  const leads = rows.filter(r => r.isLead);
  const onlineLeads = leads.filter(r => !r.offline);
  const members = rows.filter(r => !r.isLead);
  lastLeadIds = new Set(leads.map(r => r.id)); // 오프라인 포함 — 히스토리에서 골라도 선택 상태가 안 풀리게

  // 3초마다 도는 폴링 갱신이라, 이름표 입력 중에 그대로 다시 그리면 포커스/타이핑이 날아간다 —
  // 편집 중일 땐 이 영역만 건너뛰고 다음 폴링에서 다시 그린다.
  const editingLabel = document.activeElement && document.activeElement.classList.contains('lead-label-input');
  if (!editingLabel) {
    // 오프라인 팀장은 여기서 빼고 "히스토리" 탭에 모아서 보여준다 — 작업 보드가 계속 안 쓰는
    // 예전 팀장으로 지저분해지는 걸 막는다.
    // 팀장 기록이 하나도 없으면(처음 쓰는 사용자) 시작 안내를, 기록은 있는데 지금 떠 있는 팀장만 없으면 짧은 안내를 보여 준다.
    const firstRunGuide = `<div class="empty-hint first-run">
      <strong>처음이신가요?</strong>
      <ol>
        <li>위쪽 <b>+ 새 팀장</b>을 눌러 작업할 폴더(저장소)를 고르고, 시킬 일을 적어 시작하세요.</li>
        <li>팀장이 여러 저장소에 팀원을 나눠 맡기면 아래 <b>팀원</b> 칸에서 진행 상황을 볼 수 있습니다.</li>
        <li>팀원을 승인 안 된 폴더에 만들려고 하면 <b>승인 요청</b> 카드가 뜹니다 — 허용/거부를 누르면 됩니다.</li>
      </ol>
      <span>자세한 사용법은 오른쪽 위 <b>?</b>(도움말)에 있습니다. 앱이 쓰는 claude CLI에 문제가 있으면 화면 위쪽에 안내가 뜹니다.</span>
    </div>`;
    leadRowEl.innerHTML = onlineLeads.length
      ? onlineLeads.map(renderLeadCard).join('')
      : (leads.length === 0 ? firstRunGuide : '<div class="empty-hint">지금 띄운 팀장이 없습니다. (예전 팀장은 히스토리 탭에서 이어할 수 있습니다)</div>');

    leadRowEl.querySelectorAll('[data-lead]').forEach(el => {
      el.addEventListener('click', () => selectLead(el.dataset.lead));
    });

    leadRowEl.querySelectorAll('[data-lead-label]').forEach(input => {
      input.addEventListener('click', e => e.stopPropagation());
      input.addEventListener('keydown', e => { if (e.key === 'Enter') input.blur(); });
      input.addEventListener('change', async () => {
        try {
          await window.api.updateLeadLabel(input.dataset.leadLabel, input.value);
        } catch (err) {
          alert(`이름표를 저장하지 못했습니다: ${errMsg(err)}`);
        }
      });
    });
  }

  // 선택된 팀장이 없어졌으면(종료됨) 남아있는 첫 팀장으로, 없으면 선택 해제 — 단, reconcileLeadIds가
  // 폴링 중 짧은 id만 조용히 바꾼 경우(이 앱이 관여 안 한 재시작)라면 진짜로 없어진 게 아니라
  // 같은 팀장이 새 id로 살아있는 것이므로, internalId로 찾아서 그 새 id로 조용히 따라간다.
  // 이게 없으면 팀장을 여러 개 띄워둔 상황에서 드리프트가 날 때마다 사용자 모르게 대화창이
  // 엉뚱한(그냥 첫 번째) 팀장으로 튀어버렸다.
  // 선택한 팀장이 목록에서 잠깐 안 보인다고 바로 다른 팀장으로 옮기지 않는다(사용자 모르게 대상이 바뀌어 엉뚱한 팀장에게 질문을 보내던
  // 문제) — SELECTED_MISSING_GRACE_MS 동안은 선택을 유지하고, 그래도 안 돌아오면 옮기되 옮겼다는 사실을 화면에 알린다(autoSwitch).
  let switchedFromId = null;
  if (selectedLeadId && !lastLeadIds.has(selectedLeadId)) {
    const followed = selectedLeadInternalId && leads.find(l => l.internalId === selectedLeadInternalId);
    if (followed) {
      migrateDraftId(selectedLeadId, followed.id);
      selectedLeadId = followed.id;
      selectedMissingSince = null;
    } else {
      if (selectedMissingSince === null) selectedMissingSince = Date.now();
      if (Date.now() - selectedMissingSince > SELECTED_MISSING_GRACE_MS) {
        switchedFromId = selectedLeadId;
        selectedLeadId = null;
        selectedMissingSince = null;
      }
    }
  } else {
    selectedMissingSince = null;
  }
  if (!selectedLeadId && onlineLeads.length > 0 && formMode === 'none') {
    selectedLeadId = onlineLeads[0].id;
    if (switchedFromId) {
      autoSwitch = { at: Date.now(), fromId: switchedFromId, toId: selectedLeadId, acknowledged: false };
      console.warn(`[선택 자동 전환] ${switchedFromId} → ${selectedLeadId} (선택한 팀장이 ${SELECTED_MISSING_GRACE_MS / 1000}초 넘게 목록에 없음)`);
    }
  }
  // 다음 폴링에서도 계속 같은 팀장을 따라갈 수 있게, 지금 선택된 팀장의 internalId로 맞춰둔다 —
  // selectedLeadId를 직접 바꾸는 다른 7군데(selectLead/sendChatMessage/재시작 성공 처리 등)를
  // 전부 따로 고칠 필요 없이 여기 한 곳에서만 동기화하면 된다.
  selectedLeadInternalId = (leads.find(l => l.id === selectedLeadId) || {}).internalId || null;

  // 여기서도 selectedLeadId가 바뀔 수 있어서(자동 선택 등, selectLead()를 안 거침) 매 폴링마다
  // 다시 맞춰준다 — IPC 호출 없이 캐시만 쓰는 가벼운 함수라 3초마다 불러도 부담 없다.
  rebuildMemberTemplateSelect();

  updateLeadSectionVisibility();
  updateMemberSectionVisibility();
  if (selectedLeadId) renderChat();

  renderMemberRow();
}

// 팀장 선택이 바뀔 때(카드 클릭, 자동 선택, 재시작/작업종료 등) 3초 폴링을 기다리지 않고 바로
// 반영되도록 멤버 행 렌더링을 별도 함수로 뺐다 — lastRows는 이미 캐시돼있으니 IPC 없이 즉시
// 다시 그릴 수 있다. 버튼 클릭 리스너는 아래 workTabEl 위임 하나로 처리하므로 여기서 매번
// 새로 안 걸어도 된다(그래서 이 함수를 몇 번을 다시 불러도 리스너가 중복되지 않는다).
function closeCardMenus() {
  document.querySelectorAll('.menu-pop').forEach(p => { p.hidden = true; });
}
// 작업 탭 바깥(헤더 등)을 눌러도 열린 ⋯ 메뉴가 닫히게 한다.
document.addEventListener('click', e => { if (!e.target.closest('.card-menu')) closeCardMenus(); });

function renderMemberRow() {
  // 메뉴가 열려 있는 동안엔 다시 그리지 않는다 — 3초 폴링이 innerHTML을 갈아엎으면 열어 둔 메뉴가 닫혀 버린다.
  if (document.querySelector('.menu-pop:not([hidden])')) return;
  renderSubagentSection();
  renderBackgroundSection();
  renderAttachments(); // 팀장 선택이 바뀌면 그 팀장의 첨부 목록으로 바꿔 보여준다
  const leadLabelById = new Map(lastRows.filter(r => r.isLead).map(l => [l.id, l.label || l.projectName]));
  const members = lastRows.filter(r => !r.isLead);
  // 팀장을 바꿔도 팀원 목록이 그대로 다 보이면, 지금 보는 게 어느 팀장 소속 팀원인지 헷갈린다 —
  // 대화창의 "소속 팀원" chip과 마찬가지로 지금 선택된 팀장의 팀원만 보여준다. "+ 새 팀장"/"터미널
  // 세션 이어가기"처럼 새로 만드는 동작 중(대화창이 설정 폼으로 바뀌는 상태)엔 아직 어느 팀장도
  // "선택"된 게 아니므로 팀원 목록도 같이 비워서, 예전 팀장의 팀원이 계속 보이는 걸 막는다.
  const isCreatingLead = getEffectiveLeadMode() !== 'none';
  const visibleMembers = isCreatingLead ? [] : members.filter(m => m.leadId === selectedLeadId);
  memberRowEl.innerHTML = isCreatingLead
    ? ''
    : visibleMembers.length
      ? visibleMembers.map(row => renderMemberCard(row, leadLabelById)).join('')
      : '<div class="empty-hint">이 팀장 소속의 팀원이 없습니다.</div>';
}

// 팀장/팀원 카드의 액션 버튼들은 폴링·선택 변경마다 innerHTML이 통째로 다시 그려지므로, 매번
// addEventListener를 새로 걸면 예전 리스너가 안 지워진 채 쌓일 위험이 있다 — 그래서 작업 탭
// 전체에 한 번만 위임 리스너를 걸어서 이 문제 자체를 없앤다. capture:true로 걸어서, 팀장 카드
// 자체의 클릭(selectLead) 리스너보다 먼저 처리하고 stopPropagation으로 그쪽을 막을 수 있게 한다.
const workTabEl = document.getElementById('work-tab');
workTabEl.addEventListener('click', async e => {
  const attachBtn = e.target.closest('[data-attach]');
  if (attachBtn) {
    e.stopPropagation();
    try {
      await window.api.openInTerminal(attachBtn.dataset.attach);
    } catch (err) {
      console.error('터미널 열기 실패:', err);
    }
    return;
  }
  const menuToggle = e.target.closest('[data-menu-toggle]');
  if (menuToggle) {
    e.stopPropagation();
    const pop = menuToggle.parentElement.querySelector('.menu-pop');
    const willOpen = pop.hidden;
    closeCardMenus();
    pop.hidden = !willOpen;
    return;
  }
  closeCardMenus(); // 메뉴 밖을 눌렀거나 메뉴 안 버튼을 눌렀으면(동작은 아래 핸들러가 처리) 열린 메뉴를 닫는다
  const modelBtn = e.target.closest('[data-change-model]');
  if (modelBtn) {
    e.stopPropagation();
    modelChangeId = modelBtn.dataset.changeModel;
    const base = modelBase(modelBtn.dataset.modelCurrent);
    modelChangeSelectEl.value = base === 'custom' ? 'default' : base;
    modelChangeTargetEl.textContent = `"${modelBtn.dataset.modelName}"의 모델을 바꿉니다(지금: ${modelBtn.dataset.modelCurrent || '기본 모델'}).`;
    modelChangeStatusEl.textContent = '';
    modelChangeYesBtn.disabled = false;
    showModal(modelChangePanelEl);
    return;
  }
  const filesBtn = e.target.closest('[data-files]');
  if (filesBtn) {
    e.stopPropagation();
    await showFileList(filesBtn.dataset.files);
    return;
  }
  const refreshBtn = e.target.closest('[data-refresh-member]');
  if (refreshBtn) {
    refreshBtn.disabled = true;
    try {
      await refreshBoardNow();
    } catch (err) {
      console.error('새로고침 실패:', err);
    } finally {
      refreshBtn.disabled = false;
    }
    return;
  }
  const stopBtn = e.target.closest('[data-stop-member]');
  if (stopBtn) {
    stopBtn.disabled = true;
    try {
      await window.api.stopBackgroundSession(stopBtn.dataset.stopMember);
    } catch (err) {
      console.error('팀원 세션 종료 실패:', err);
    } finally {
      await refreshBoardNow();
    }
    return;
  }
  const emergencyStopBtn = e.target.closest('[data-emergency-stop]');
  if (emergencyStopBtn) {
    e.stopPropagation();
    emergencyStopLeadId = emergencyStopBtn.dataset.emergencyStop;
    emergencyStopStatusEl.textContent = '';
    showModal(emergencyStopPanelEl);
  }
}, true);

modelChangeNoBtn.addEventListener('click', () => {
  if (modelChangeYesBtn.disabled) return; // 바꾸는 중에는 닫지 않는다
  hideModal(modelChangePanelEl);
  modelChangeId = null;
});

modelChangeYesBtn.addEventListener('click', async () => {
  const id = modelChangeId;
  if (!id) return;
  const model = modelChangeSelectEl.value;
  modelChangeYesBtn.disabled = true;
  modelChangeStatusEl.textContent = '모델을 바꾸는 중입니다(세션을 멈췄다 다시 이어요, 최대 1분 정도)...';
  busyLeadIds.add(id);
  updateBusyUI();
  try {
    const result = await window.api.changeSessionModel(id, model);
    if (result && result.ok) {
      hideModal(modelChangePanelEl);
      modelChangeId = null;
      await refreshBoardNow();
    } else {
      modelChangeStatusEl.textContent = (result && result.error) || '모델을 바꾸지 못했습니다.';
    }
  } catch (err) {
    modelChangeStatusEl.textContent = `모델을 바꾸지 못했습니다: ${errMsg(err)}`;
  } finally {
    busyLeadIds.delete(id);
    updateBusyUI();
    modelChangeYesBtn.disabled = false;
  }
});

emergencyStopNoBtn.addEventListener('click', () => {
  hideModal(emergencyStopPanelEl);
  emergencyStopLeadId = null;
});

emergencyStopYesBtn.addEventListener('click', async () => {
  const leadId = emergencyStopLeadId;
  if (!leadId) return;
  emergencyStopYesBtn.disabled = true;
  emergencyStopStatusEl.textContent = '중지하는 중...';
  try {
    if (await window.api.emergencyStopLead(leadId)) {
      hideModal(emergencyStopPanelEl);
      emergencyStopLeadId = null;
      await refreshBoardNow();
    } else {
      emergencyStopStatusEl.textContent = '중지하지 못했습니다(이미 꺼졌거나 팀장을 찾을 수 없음) — 보드를 새로 고쳐 상태를 확인하세요.';
    }
  } catch (err) {
    emergencyStopStatusEl.textContent = `중지 중 오류가 발생했습니다: ${errMsg(err)}`;
  } finally {
    emergencyStopYesBtn.disabled = false;
  }
});

// 3초 폴링을 기다리지 않고 지금 바로 보드를 다시 그린다 — 카드의 새로고침/삭제 버튼에서 쓴다.
async function refreshBoardNow() {
  try {
    const { rows, requests, stallAlerts, unapprovedDirs } = await window.api.refreshBoard();
    renderBoard(rows || []);
    renderRequests(requests || []);
    renderStallAlerts(stallAlerts || []);
    renderUnapprovedDirs(unapprovedDirs || []);
    renderHistory();
    lastUpdatedEl.textContent = `마지막 갱신: ${new Date().toLocaleTimeString('ko-KR')}`;
  } catch (err) {
    console.error('보드 새로고침 실패:', err);
  }
}

// ---------------- 작업 탭: 팀원 직접 추가 ----------------

function updateMemberSectionVisibility() {
  const hasSelectedLead = !!selectedLeadId && getEffectiveLeadMode() === 'none';
  addMemberPanelEl.hidden = !showAddMember;
  addMemberBtn.hidden = showAddMember;
  addMemberBtn.disabled = !hasSelectedLead;
  addMemberBtn.title = hasSelectedLead ? '' : '먼저 위에서 팀장을 선택하세요';
}

addMemberBtn.addEventListener('click', () => {
  if (!selectedLeadId) return;
  showAddMember = true;
  // 디렉토리 선택은 이전에 뭘 골랐든 매번 새로 고르게 한다 — 안 그러면 예전 선택이 그대로 남아있어서
  // (예: 예전에 팀장 자신의 디렉토리에 팀원을 넣었던 기록) 실수로 엉뚱한 곳에 팀원이 뜬다.
  memberCustomPickedDir = null;
  memberNameEl.value = '';
  memberDirSelect.value = '';
  memberTemplateSelect.value = '';
  setRoleValue(memberRoleSelect, memberRoleCustom, '');
  memberInstructionEl.value = '';
  selectedMemberModel = 'default';
  syncAddMemberSubmitBtnState();
  updateMemberSectionVisibility();
});

cancelAddMemberBtn.addEventListener('click', () => {
  showAddMember = false;
  memberNameEl.value = '';
  updateMemberSectionVisibility();
});

memberNameEl.addEventListener('input', () => {
  syncAddMemberSubmitBtnState();
});

memberTemplateSelect.addEventListener('change', async () => {
  if (!memberTemplateSelect.value) return;
  try {
    const templates = await window.api.getMemberTemplates();
    const tpl = templates.find(t => t.id === memberTemplateSelect.value);
    if (!tpl) return;
    setRoleValue(memberRoleSelect, memberRoleCustom, tpl.role);
    memberInstructionEl.value = tpl.instruction;
    selectedMemberModel = tpl.model || 'default';
    if (tpl.path) {
      // 디렉토리가 고정된 템플릿은 그대로 채운다 — 그 경로가 즐겨찾기에 등록 안 돼있으면
      // memberDirSelect 옵션 목록에 아예 없어서 .value 대입이 조용히 실패하니, customDir로
      // 넣어서 옵션에 강제로 포함시킨 뒤 채운다.
      memberCustomPickedDir = tpl.path;
      await renderFavorites(); // 드롭다운을 다시 그려서 tpl.path가 선택 가능한 상태로 만든 뒤
      memberDirSelect.value = tpl.path;
    }
    // 디렉토리가 없는 템플릿은 memberDirSelect를 그대로 두고 사용자가 직접 고르게 한다.
    syncAddMemberSubmitBtnState();
  } catch (err) {
    addMemberStatusEl.textContent = `템플릿을 불러오지 못했습니다: ${errMsg(err)}`;
  }
});

memberDirSelect.addEventListener('change', () => {
  syncAddMemberSubmitBtnState();
});

pickMemberDirBtn.addEventListener('click', async () => {
  try {
    const dir = await window.api.pickDirectory();
    if (dir) {
      memberCustomPickedDir = dir;
      await renderFavorites();
    }
  } catch (err) {
    addMemberStatusEl.textContent = `폴더 선택에 실패했습니다: ${errMsg(err)}`;
  }
});

addMemberSubmitBtn.addEventListener('click', async () => {
  if (!memberDirSelect.value || !selectedLeadId) return;
  // 버튼이 disabled로 막고 있어야 정상이지만(syncAddMemberSubmitBtnState), 혹시 모를 경우를
  // 대비해 실제 제출 직전에도 한 번 더 확인한다 — 이름 없이 팀원이 추가되는 실수를 막는 게
  // 이 검증의 목적이라 이중으로 막아둔다.
  if (!memberNameEl.value.trim()) {
    addMemberStatusEl.textContent = '이 팀원을 구분할 이름을 입력해주세요.';
    return;
  }
  if (!memberInstructionEl.value.trim()) {
    addMemberStatusEl.textContent = '이 팀원에게 줄 지시를 입력해주세요.';
    return;
  }
  addMemberSubmitBtn.disabled = true;
  addMemberStatusEl.textContent = '추가하는 중...';
  try {
    const id = await window.api.launchMember(selectedLeadId, memberDirSelect.value, memberInstructionEl.value.trim(), getRoleValue(memberRoleSelect, memberRoleCustom), memberNameEl.value.trim(), selectedMemberModel);
    if (id) {
      addMemberStatusEl.textContent = `팀원을 추가했습니다(${id}).`;
      memberNameEl.value = '';
      memberInstructionEl.value = '';
      setRoleValue(memberRoleSelect, memberRoleCustom, '');
      memberTemplateSelect.value = '';
      selectedMemberModel = 'default';
      showAddMember = false;
      updateMemberSectionVisibility();
    } else {
      addMemberStatusEl.textContent = '팀원 추가에 실패했습니다 — 터미널을 직접 열어 claude --version, claude --bg가 정상 동작하는지 확인해보세요(CLI 미설치·PATH 문제·로그인 만료가 흔한 원인입니다).';
    }
  } catch (err) {
    addMemberStatusEl.textContent = `팀원 추가 중 오류가 발생했습니다: ${errMsg(err)}`;
  } finally {
    addMemberSubmitBtn.disabled = false;
  }
});

// ---------------- 작업 탭: 승인 대기 ----------------

// 위쪽 알림: 승인/종료 요청을 기다리는 팀장을 팀장별로 한 줄씩 보여 준다(어느 탭에 있어도 보인다). 누르면 그 팀장으로 들어간다.
// 요청 카드 자체는 그 팀장을 선택했을 때만 아래 "팀원 모니터링 및 관리"에 뜬다.
// 처리 결과 알림은 목록이 3초마다 다시 그려져도 남아 있어야 하므로 따로 기억한다.
const requestErrors = new Map();   // 요청 id → 결정되지 않은 이유(그 요청 카드 안에 보인다)
const undeliveredNotices = new Map(); // 요청 id → 결정은 됐지만 전달 못 했다는 안내(카드가 사라지므로 위쪽 알림에 보인다)

function undeliveredNoticesHtml() {
  return [...undeliveredNotices].map(([id, text]) => `<div class="stall-alert-card request-alert-card"><button class="stall-alert-close" data-dismiss-undelivered="${escapeHtml(id)}" title="닫기">✕</button><div class="stall-alert-title">⚠ ${escapeHtml(text)}</div></div>`).join('');
}

requestAlertsListEl.addEventListener('click', e => {
  const btn = e.target.closest('[data-dismiss-undelivered]');
  if (!btn) return;
  undeliveredNotices.delete(btn.dataset.dismissUndelivered);
  renderRequestAlerts();
});

function renderRequestAlerts() {
  const byLead = new Map();
  for (const req of lastRequests) {
    const e = byLead.get(req.teamLeadId) || { approve: 0, stop: 0 };
    if (req.type === 'stop-member') e.stop++; else e.approve++;
    byLead.set(req.teamLeadId, e);
  }
  requestAlertsListEl.innerHTML = undeliveredNoticesHtml() + [...byLead.entries()].map(([leadId, c]) => {
    const known = lastRows.some(r => r.isLead && r.id === leadId);
    const parts = [];
    if (c.approve) parts.push(`팀원 승인 ${c.approve}건`);
    if (c.stop) parts.push(`팀원 종료 ${c.stop}건`);
    const title = known
      ? `⏳ ${leadDisplayName(leadId)} 팀장이 ${parts.join(' · ')} 대기 중`
      : `⏳ 팀장 ${leadId}(목록에 없음)의 ${parts.join(' · ')} 대기 중 — 아래에서 처리하세요`;
    const action = known ? `<button class="stall-confirm-btn" data-open-requests="${escapeHtml(leadId)}">${escapeHtml(leadId === selectedLeadId ? '아래에서 보기' : '이 팀장 열기')}</button>` : '';
    return `<div class="stall-alert-card request-alert-card"><div class="stall-alert-title">${escapeHtml(title)}</div><div class="stall-alert-actions">${action}</div></div>`;
  }).join('');
  requestAlertsListEl.querySelectorAll('[data-open-requests]').forEach(btn => {
    btn.addEventListener('click', async () => {
      const id = btn.dataset.openRequests;
      const workTab = document.querySelector('.tab-btn[data-tab="work"]');
      if (workTab) workTab.click();
      if (id !== selectedLeadId) await selectLead(id);
      renderRequests(lastRequests);
      requestsListEl.scrollIntoView({ block: 'center' });
    });
  });
}

function renderRequests(allRequests) {
  lastRequests = allRequests || [];
  for (const id of requestErrors.keys()) if (!lastRequests.some(r => r.id === id)) requestErrors.delete(id);
  renderRequestAlerts();
  // 선택한 팀장의 요청만 카드로 그린다. 단 어느 팀장 것인지 알 수 없는 요청(팀장이 목록에서 사라짐)은 처리할 길이 없어지지 않게 항상 보여 준다.
  const requests = lastRequests.filter(req => req.teamLeadId === selectedLeadId || !lastRows.some(r => r.isLead && r.id === req.teamLeadId));
  if (requests.length === 0) {
    requestsListEl.innerHTML = '';
    return;
  }
  requestsListEl.innerHTML = requests.map(req => {
    const isStop = req.type === 'stop-member';
    let title;
    if (isStop) {
      // req.memberId는 짧은 세션 id라 사람이 읽고 뭔지 알 수 없다 — 아직 떠있는 팀원이면
      // dirLabel/역할처럼 다른 곳에서 쓰는 것과 같은 방식으로 사람이 읽을 수 있게 바꿔서 보여준다.
      const memberRow = lastRows.find(r => !r.isLead && r.id === req.memberId);
      title = memberRow
        ? `팀원 종료 요청 — ${memberRow.label || dirLabel(memberRow.cwd)}${memberRow.role ? ` (${memberRow.role})` : ''}`
        : `팀원 종료 요청 — ${req.memberId}(이미 종료된 세션이라 상세 정보를 알 수 없음)`;
    } else {
      title = req.requestedDir || '';
    }
    return `
    <div class="request-card">
      <div class="req-dir">${isStop ? '⏹ ' : ''}${escapeHtml(title)}</div>
      <div class="req-reason">${escapeHtml(req.reason)}</div>
      <div class="req-meta">팀장: ${escapeHtml(req.teamLeadId)} · ${new Date(req.createdAt).toLocaleTimeString('ko-KR')}</div>
      <div class="req-actions">
        <button class="approve-btn" data-approve="${escapeHtml(req.id)}" data-team-lead="${escapeHtml(req.teamLeadId)}">승인</button>
        <button class="deny-btn" data-deny="${escapeHtml(req.id)}" data-team-lead="${escapeHtml(req.teamLeadId)}">거부</button>
      </div>
      ${requestErrors.has(req.id) ? `<div class="chat-send-error">${escapeHtml(requestErrors.get(req.id))}</div>` : ''}
    </div>
  `;
  }).join('');

  // 같은 요청 카드를 승인/거부 버튼 연타로 중복 처리하지 않도록, 클릭 즉시 카드 전체를 비활성화한다.
  async function handleDecision(btn, apiCall) {
    const card = btn.closest('.request-card');
    const leadId = btn.dataset.teamLead;
    const reqId = btn.dataset.approve || btn.dataset.deny;
    // 이 요청 카드만 잠근다(연타 방지). 같은 팀장의 다른 요청 카드는 계속 누를 수 있다(updateBusyUI 설명 참고).
    card.querySelectorAll('button').forEach(b => { b.disabled = true; });
    if (reqId) { decidingRequestIds.add(reqId); requestErrors.delete(reqId); }
    if (leadId) { decisionLeadCount.set(leadId, (decisionLeadCount.get(leadId) || 0) + 1); busyLeadIds.add(leadId); }
    updateBusyUI();
    try {
      const result = await apiCall();
      // decided=false면 아무것도 바뀌지 않아 카드가 남고(다시 누를 수 있다), decided인데 delivered가 아니면 팀장만 아직 모르는 상태다.
      const notice = describeDecision(result, btn.dataset.deny ? 'deny' : 'approve');
      if (notice && notice.kind === 'undecided') requestErrors.set(reqId, notice.text);
      else if (notice && (notice.kind === 'undelivered' || notice.kind === 'held')) undeliveredNotices.set(reqId, notice.text);
      // 앱 승인과 Claude 작업폴더 신뢰 확인은 별개다 — 아래 경고 배너의 "터미널에서 승인하기"로 한 번 열어 확인해야 팀원이 뜬다.
      else if (notice) alert(notice.text);
    } catch (err) {
      requestErrors.set(reqId, `처리 중 오류가 발생했습니다: ${errMsg(err)}`);
    } finally {
      if (reqId) decidingRequestIds.delete(reqId);
      if (leadId) {
        // 같은 팀장의 다른 요청이 아직 처리 중이면 그 팀장의 잠금(채팅 전송 등)은 그 요청이 끝날 때까지 유지한다.
        const left = (decisionLeadCount.get(leadId) || 1) - 1;
        if (left > 0) decisionLeadCount.set(leadId, left);
        else { decisionLeadCount.delete(leadId); busyLeadIds.delete(leadId); }
      }
      updateBusyUI();
      await refreshBoardNow();
    }
  }

  requestsListEl.querySelectorAll('[data-approve]').forEach(btn => {
    btn.addEventListener('click', () => handleDecision(btn, () => window.api.approveRequest(btn.dataset.approve)));
  });
  requestsListEl.querySelectorAll('[data-deny]').forEach(btn => {
    btn.addEventListener('click', () => handleDecision(btn, () => window.api.denyRequest(btn.dataset.deny)));
  });
  updateBusyUI();
}

// 정체 감시(백그라운드에서 Haiku가 판단)가 만들어낸 알림 — 사용자가 직접 "이어서 진행 지시"를
// 눌러야만 실제로 팀장에게 전달된다(반자동). 팀장/팀원 목록과 별개로 화면 어디서든 눈에 띄게
// 헤더 바로 아래에 띄운다.
function renderStallAlerts(alerts) {
  if (!alerts || alerts.length === 0) {
    stallAlertsListEl.innerHTML = '';
    return;
  }
  stallAlertsListEl.innerHTML = alerts.map(a => `
    <div class="stall-alert-card">
      <div class="stall-alert-title">⏸ 팀원 ${escapeHtml(a.memberId)}가 방치된 것 같습니다</div>
      <div class="stall-alert-reason">${escapeHtml(a.reason || '')}</div>
      <div class="stall-alert-meta">${new Date(a.createdAt).toLocaleTimeString('ko-KR')}</div>
      <div class="stall-alert-actions">
        <button class="stall-confirm-btn" data-confirm-stall="${escapeHtml(a.id)}">이어서 진행 지시</button>
        <button class="stall-dismiss-btn" data-dismiss-stall="${escapeHtml(a.id)}">무시</button>
      </div>
    </div>
  `).join('');

  async function handleStallDecision(btn, apiCall) {
    const card = btn.closest('.stall-alert-card');
    card.querySelectorAll('button').forEach(b => { b.disabled = true; });
    try {
      await apiCall();
    } catch (err) {
      // 다른 곳(renderRequests 등)의 하드코딩된 #f14c4c는 다크모드 기준값이라 라이트모드에서
      // 대비가 떨어지는 기존 버그가 있다 — 새로 추가하는 이 카드는 처음부터 테마 토큰을 쓴다.
      card.insertAdjacentHTML('beforeend', `<div style="color:var(--danger)">처리 중 오류가 발생했습니다: ${escapeHtml(errMsg(err))}</div>`);
      card.querySelectorAll('button').forEach(b => { b.disabled = false; });
      return;
    }
    await refreshBoardNow();
  }

  stallAlertsListEl.querySelectorAll('[data-confirm-stall]').forEach(btn => {
    btn.addEventListener('click', () => handleStallDecision(btn, () => window.api.confirmStallAlert(btn.dataset.confirmStall)));
  });
  stallAlertsListEl.querySelectorAll('[data-dismiss-stall]').forEach(btn => {
    btn.addEventListener('click', () => handleStallDecision(btn, () => window.api.dismissStallAlert(btn.dataset.dismissStall)));
  });
}

// claude CLI가 새 디렉토리에서 처음 뜰 때 요구하는 워크스페이스 신뢰/CLAUDE.md include 승인은
// headless(--bg) 세션이 절대 대신 클릭해줄 수 없다(아무도 답 못 해서 "시작 단계 다이얼로그에
// 멈춘 채" 영구 대기하게 된다, main.ts의 checkDirectoryClaudeReady 주석 참고) — 그래서 팀장/팀원
// 디렉토리 중 이 승인이 안 된 곳을 여기서 눈에 띄게 보여주고, "터미널에서 승인하기"를 누르면
// open-in-terminal과 같은 방식으로 그 디렉토리에서 claude를 인터랙티브로 새 창에 띄워서 사용자가
// 그 자리에서 바로 다이얼로그를 눌러 넘길 수 있게 한다.
// "최초 실행 승인이 안 된 디렉토리" 경고는 ~/.claude.json에 그 폴더가 없으면 계속 뜬다 — 앱에서 팀원 폴더로는 이미 승인했어도(approvedMembers)
// claude를 그 폴더에서 직접 실행해본 적이 없으면 그대로라, 사용자가 필요 없다고 판단하면 ✕로 숨길 수 있게 한다(이 PC에 기억해 둔다).
const DISMISSED_DIRS_KEY = 'ctm.dismissedUnapprovedDirs';
// 폴더 → 숨긴 시각(ms). 그 뒤에 같은 폴더에서 시작이 또 실패하면(failedAt이 더 최근) 다시 띄우고, 승인이 확인돼 목록에서 빠지면 기억도 지운다.
function loadDismissedDirs() {
  try {
    const v = JSON.parse(localStorage.getItem(DISMISSED_DIRS_KEY) || '{}');
    if (Array.isArray(v)) return Object.fromEntries(v.map(d => [d, Date.now()])); // 예전 형식(폴더 목록)
    return v && typeof v === 'object' ? v : {};
  } catch { return {}; }
}
function saveDismissedDirs(map) {
  try { localStorage.setItem(DISMISSED_DIRS_KEY, JSON.stringify(map)); } catch { /* 저장 실패해도 이번 화면에서는 숨긴다 */ }
}
function dismissUnapprovedDir(dir) {
  const map = loadDismissedDirs();
  map[dir] = Date.now();
  saveDismissedDirs(map);
}

function renderUnapprovedDirs(items) {
  const dismissed = loadDismissedDirs();
  const all = items || [];
  // 목록에서 빠진 폴더(승인이 확인됨)는 기억을 지운다 — 나중에 다시 문제가 생기면 경고가 다시 뜬다.
  const stale = Object.keys(dismissed).filter(d => !all.some(u => u.dir === d));
  if (Array.isArray(items) && stale.length) { stale.forEach(d => delete dismissed[d]); saveDismissedDirs(dismissed); }
  items = all.filter(u => !(u.dir in dismissed) || (u.failedAt && u.failedAt > dismissed[u.dir]));
  if (items.length === 0) {
    unapprovedDirListEl.innerHTML = '';
    return;
  }
  unapprovedDirListEl.innerHTML = items.map(u => `
    <div class="stall-alert-card">
      <button class="stall-alert-close" data-dismiss-dir="${escapeHtml(u.dir)}" title="이 경고를 숨깁니다(이 폴더는 다시 표시되지 않습니다)">✕</button>
      <div class="stall-alert-title">⚠ 최초 실행 승인이 안 된 디렉토리</div>
      <div class="stall-alert-reason">${escapeHtml(u.dir)} — ${escapeHtml(u.reason)}</div>
      <div class="stall-alert-actions">
        <button class="stall-confirm-btn" data-approve-dir="${escapeHtml(u.dir)}">터미널에서 승인하기</button>
      </div>
    </div>
  `).join('');

  unapprovedDirListEl.querySelectorAll('[data-dismiss-dir]').forEach(btn => {
    btn.addEventListener('click', () => {
      dismissUnapprovedDir(btn.dataset.dismissDir);
      btn.closest('.stall-alert-card').remove();
    });
  });

  unapprovedDirListEl.querySelectorAll('[data-approve-dir]').forEach(btn => {
    btn.addEventListener('click', async () => {
      btn.disabled = true;
      try {
        await window.api.openTerminalForApproval(btn.dataset.approveDir);
      } catch (err) {
        console.error('승인용 터미널 열기 실패:', err);
        alert('터미널을 열지 못했습니다.\n' + (err && err.message ? err.message : String(err)) + '\n\n직접 터미널에서 그 폴더로 이동해 claude를 한 번 실행해 주세요.');
      } finally {
        // 승인 여부는 다음 폴링이 자동으로 다시 확인해서 목록에서 빼주므로, 여기서 직접 지우지
        // 않는다 — 사용자가 터미널에서 실제로 승인을 눌러야만 없어져야 한다.
        btn.disabled = false;
      }
    });
  });
}

window.api.onAgentsUpdate(({ rows, requests, stallAlerts, unapprovedDirs }) => {
  renderBoard(rows || []);
  renderRequests(requests || []);
  renderStallAlerts(stallAlerts || []);
  renderUnapprovedDirs(unapprovedDirs || []);
  // 히스토리 탭은 원래 탭을 클릭하거나 새로고침 버튼을 눌러야만 다시 그려졌다 — 앱을 껐다 켠
  // 직후 이미 죽어있던 팀장이 "아직 오프라인 확정 전" 상태로 잠깐 안 보이다가(콜드 스타트 유예,
  // computeOfflineLeads 참고) 뒤늦게 오프라인으로 확정돼도, 탭을 벗어났다 다시 들어오지 않는 한
  // 화면이 그 변화를 반영하지 못했다(실사용 재현: 팀장이 작업 탭에도 히스토리 탭에도 안 보여서
  // 세션 ID를 직접 찾아 수동으로 이어야 했음). 카드 자체엔 입력창처럼 보존해야 할 상태가 없어서
  // (renderRequests/renderStallAlerts와 마찬가지로) 매 폴링마다 다시 그려도 안전하다.
  renderHistory();
  lastUpdatedEl.textContent = `마지막 갱신: ${new Date().toLocaleTimeString('ko-KR')}`;
});

// ---------------- 설정 탭 ①: 팀장 디렉토리 + 작업 탭 드롭다운 연동 ----------------

async function renderFavorites() {
  let favs;
  try {
    favs = await window.api.getFavorites();
  } catch (err) {
    favoritesListEl.innerHTML = `<div class="empty-hint">디렉토리 목록을 불러오지 못했습니다: ${escapeHtml(errMsg(err))}</div>`;
    return;
  }

  favoritesListEl.innerHTML = favs.length ? favs.map(f => `
    <div class="fav-item">
      <div class="fav-lines">
        <input class="fav-name" data-name="${escapeHtml(f.path)}" value="${escapeHtml(f.name)}" />
        <div class="fav-path">${escapeHtml(f.path)}</div>
      </div>
      <span class="remove" data-remove="${escapeHtml(f.path)}">×</span>
    </div>
  `).join('') : '<div class="empty-hint">등록된 디렉토리가 없습니다.</div>';

  favoritesListEl.querySelectorAll('[data-remove]').forEach(el => {
    el.addEventListener('click', async () => {
      try {
        await window.api.removeFavorite(el.dataset.remove);
      } catch (err) {
        console.error('디렉토리 삭제 실패:', err);
      } finally {
        await renderFavorites();
      }
    });
  });
  favoritesListEl.querySelectorAll('[data-name]').forEach(input => {
    input.addEventListener('change', async () => {
      try {
        await window.api.updateFavoriteName(input.dataset.name, input.value);
      } catch (err) {
        console.error('디렉토리 이름 변경 실패:', err);
      } finally {
        await renderFavorites();
      }
    });
  });

  setSelectValuePreserving(targetDirSelect, buildDirOptionsHtml(favs, customPickedDir, '-- 등록된 디렉토리에서 선택 --'), customPickedDir);
  syncLaunchBtnState();

  setSelectValuePreserving(memberDirSelect, buildDirOptionsHtml(favs, memberCustomPickedDir, '-- 등록된 디렉토리에서 선택 --'), memberCustomPickedDir);
  syncAddMemberSubmitBtnState();

  setSelectValuePreserving(manualSessionDirSelect, buildDirOptionsHtml(favs, manualSessionCustomPickedDir, '-- 등록된 디렉토리에서 선택 --'), manualSessionCustomPickedDir);
  syncManualSessionResumeBtnState();

  setSelectValuePreserving(newTplDirSelect, buildDirOptionsHtml(favs, tplCustomPickedDir, '-- 이 팀원이 일할 디렉토리 선택 (비워도 됨) --'), tplCustomPickedDir);

  // "소속" — 공통(모든 팀장) 또는 등록된 팀장 디렉토리 중 하나(그 팀장 전용). 디렉토리(위 선택)와는
  // 독립적인 축이라 별도 목록으로 관리한다.
  const scopeOptions = ['<option value="shared">공통 (모든 팀장 사용 가능)</option>']
    .concat(favs.map(f => `<option value="${escapeHtml(f.path)}">${escapeHtml(f.name)} 팀장 전용</option>`))
    .join('');
  setSelectValuePreserving(newTplScopeSelect, scopeOptions, newTplScopeSelect.value);
}
renderFavorites();

targetDirSelect.addEventListener('change', () => {
  syncLaunchBtnState();
});

pickDirBtn.addEventListener('click', async () => {
  try {
    const dir = await window.api.pickDirectory();
    if (dir) {
      customPickedDir = dir;
      await renderFavorites();
    }
  } catch (err) {
    launchStatusEl.textContent = `폴더 선택에 실패했습니다: ${errMsg(err)}`;
  }
});

browseFavBtn.addEventListener('click', async () => {
  try {
    const dir = await window.api.pickDirectory();
    if (dir) newFavDirInput.value = dir;
  } catch (err) {
    console.error('폴더 선택 실패:', err);
  }
});

favAddBtn.addEventListener('click', async () => {
  if (!newFavDirInput.value) return;
  try {
    await window.api.addFavorite(newFavDirInput.value);
    newFavDirInput.value = '';
  } catch (err) {
    console.error('디렉토리 등록 실패:', err);
  } finally {
    await renderFavorites();
  }
});

launchBtn.addEventListener('click', async () => {
  if (!targetDirSelect.value) return;
  launchBtn.disabled = true;
  launchStatusEl.textContent = '띄우는 중...';
  try {
    // launchTeamLead가 이제 실패 시에도 그냥 null이 아니라 구체적 사유({ error })를 돌려준다 —
    // 예전엔 readiness 실패든 runClaudeBg 타임아웃이든 항상 이 하드코딩된 범용 메시지만 봤는데,
    // 이제는 실제 원인(예: "워크스페이스 신뢐 승인이 안 돼 있습니다")이 그대로 화면에 보인다.
    const result = await window.api.launchTeamLead(targetDirSelect.value, instructionEl.value, leadNameEl.value.trim(), launchSecretToggle.checked);
    if (result && result.id) {
      launchStatusEl.textContent = `팀장 세션(${result.id})을 시작했습니다.`;
      formMode = 'none';
      selectedLeadId = result.id;
      launchSecretToggle.checked = false; // 다음 팀장은 기본값(일반 모드)에서 다시 시작 — 매번 실수로 켜져 있으면 안 됨
      leadNameEl.value = ''; // 다음 팀장 띄울 때 이전 이름이 남아있지 않게 초기화
      renderMemberRow(); // 새 팀장이라 소속 팀원이 없을 테니, 폴링 안 기다리고 바로 비워서 보여준다
    } else {
      launchStatusEl.textContent = (result && result.error) || '팀장 세션 시작에 실패했습니다 — 터미널을 직접 열어 claude --version, claude --bg가 정상 동작하는지 확인해보세요(CLI 미설치·PATH 문제·로그인 만료가 흔한 원인입니다).';
    }
  } catch (err) {
    launchStatusEl.textContent = `팀장 세션 시작 중 오류가 발생했습니다: ${errMsg(err)}`;
  } finally {
    launchBtn.disabled = false;
  }
});

// ---------------- 설정 탭 ②: 팀원 등록(역할 템플릿) ----------------

const MEMBER_MODEL_LABELS = { default: '기본 모델', haiku: 'Haiku', sonnet: 'Sonnet', opus: 'Opus', fable: 'Fable' };

function renderTemplateCard(t, favNameByPath) {
  const dirLine = t.path
    ? `<div class="tpl-path">${escapeHtml(favNameByPath.get(t.path) || t.path)}</div>`
    : '<div class="tpl-path">(쓸 때마다 대상 디렉토리를 고름)</div>';
  const model = t.model || 'default';
  const modelSelect = `
    <select class="tpl-model" data-model="${escapeHtml(t.id)}" title="이 역할을 띄울 때 쓸 모델">
      ${Object.entries(MEMBER_MODEL_LABELS).map(([value, label]) =>
        `<option value="${value}" ${value === model ? 'selected' : ''}>${label}</option>`).join('')}
    </select>`;
  return `
    <div class="template-card ${t.approved ? 'approved' : ''}">
      <div class="tpl-top">
        <input class="tpl-name" data-name="${escapeHtml(t.id)}" value="${escapeHtml(t.name)}" />
        <input class="tpl-role" value="${escapeHtml(t.role)}" placeholder="역할" readonly title="등록 후에는 역할을 바꿀 수 없습니다 — 새로 등록해주세요" />
        ${modelSelect}
        <span class="remove" data-remove-tpl="${escapeHtml(t.id)}">×</span>
      </div>
      ${dirLine}
      <div class="readonly-hint">🔒 등록 후에는 역할·아래 지시를 수정할 수 없습니다 — 바꾸려면 새로 등록하세요</div>
      <textarea class="tpl-instruction" rows="2" readonly title="등록 후에는 기본 지시를 바꿀 수 없습니다 — 새로 등록해주세요">${escapeHtml(t.instruction)}</textarea>
      ${t.path ? `
      <div class="tpl-bottom">
        <label class="tpl-approved-label">
          <input type="checkbox" data-approve-tpl="${escapeHtml(t.id)}" ${t.approved ? 'checked' : ''} />
          사전승인 (소속 팀장에게 자동 안내)
        </label>
      </div>` : ''}
    </div>
  `;
}

function renderTplGroup(title, list, favNameByPath) {
  return `
    <div class="tpl-group">
      <div class="tpl-group-title">${escapeHtml(title)}</div>
      ${list.map(t => renderTemplateCard(t, favNameByPath)).join('')}
    </div>
  `;
}

// "소속"(공통 또는 특정 팀장 전용)으로 그룹을 묶어서 보여준다 — 어느 팀장이 쓸 수 있는 팀원인지
// 한눈에 구분되게. 팀원 자신이 일할 디렉토리(path)는 카드 안에 별도로 표시한다.
//
// 작업 탭 드롭다운(memberTemplateSelect)은 "지금 선택된 팀장"에 따라 필터링되는데, selectedLeadId는
// 팀장을 새로 띄우거나 카드를 클릭하거나 폴링으로 자동 선택되는 등 여러 경로로 바뀐다 — 그때마다
// 매번 이 무거운 함수(IPC 두 번 호출) 전체를 다시 부르는 대신, 마지막으로 불러온 템플릿 목록을
// 캐싱해두고 드롭다운만 즉시(동기적으로) 다시 그리는 rebuildMemberTemplateSelect를 따로 둔다.
let cachedTemplates = [];
let cachedFavNameByPath = new Map();

function rebuildMemberTemplateSelect() {
  const shared = cachedTemplates.filter(t => !t.scope || t.scope === 'shared');
  const byLead = new Map();
  cachedTemplates.filter(t => t.scope && t.scope !== 'shared').forEach(t => {
    if (!byLead.has(t.scope)) byLead.set(t.scope, []);
    byLead.get(t.scope).push(t);
  });

  const currentLeadDir = lastRows.find(r => r.isLead && r.id === selectedLeadId)?.cwd;
  const tplOption = t => `<option value="${escapeHtml(t.id)}">${escapeHtml(t.name)}${t.role ? ` (${escapeHtml(t.role)})` : ''}</option>`;
  const optgroups = [];
  if (shared.length) optgroups.push(`<optgroup label="공통">${shared.map(tplOption).join('')}</optgroup>`);
  [...byLead.entries()].forEach(([leadDir, list]) => {
    if (leadDir !== currentLeadDir) return;
    optgroups.push(`<optgroup label="${escapeHtml(cachedFavNameByPath.get(leadDir) || dirLabel(leadDir))} 팀장 전용">${list.map(tplOption).join('')}</optgroup>`);
  });
  // 3초 폴링마다 이 함수가 다시 불릴 수 있어서, innerHTML을 그냥 덮어쓰면 사용자가 방금 고른 값이
  // 매번 초기화돼버린다 — 다른 select들과 같은 패턴으로 지금 선택값을 보존한다.
  setSelectValuePreserving(
    memberTemplateSelect,
    `<option value="">-- 등록된 팀원 템플릿에서 불러오기 (선택) --</option>${optgroups.join('')}`,
    memberTemplateSelect.value,
  );
}

async function renderMemberTemplates() {
  let templates, favs;
  try {
    [templates, favs] = await Promise.all([window.api.getMemberTemplates(), window.api.getFavorites()]);
  } catch (err) {
    memberTemplatesListEl.innerHTML = `<div class="empty-hint">팀원 템플릿을 불러오지 못했습니다: ${escapeHtml(errMsg(err))}</div>`;
    return;
  }
  const favNameByPath = new Map(favs.map(f => [f.path, f.name]));
  cachedTemplates = templates;
  cachedFavNameByPath = favNameByPath;

  const shared = templates.filter(t => !t.scope || t.scope === 'shared');
  const byLead = new Map();
  templates.filter(t => t.scope && t.scope !== 'shared').forEach(t => {
    if (!byLead.has(t.scope)) byLead.set(t.scope, []);
    byLead.get(t.scope).push(t);
  });

  const groups = [];
  if (shared.length) groups.push(renderTplGroup('공통 (모든 팀장 사용 가능)', shared, favNameByPath));
  [...byLead.entries()].forEach(([leadDir, list]) => {
    groups.push(renderTplGroup(`${favNameByPath.get(leadDir) || dirLabel(leadDir)} 팀장 전용`, list, favNameByPath));
  });

  memberTemplatesListEl.innerHTML = groups.length ? groups.join('') : '<div class="empty-hint">등록된 팀원이 없습니다.</div>';

  memberTemplatesListEl.querySelectorAll('[data-name]').forEach(el => {
    el.addEventListener('change', async () => {
      try {
        await window.api.updateMemberTemplate(el.dataset.name, { name: el.value });
      } catch (err) {
        console.error('템플릿 이름 변경 실패:', err);
      } finally {
        await renderMemberTemplates();
      }
    });
  });
  memberTemplatesListEl.querySelectorAll('[data-model]').forEach(el => {
    el.addEventListener('change', async () => {
      try {
        await window.api.updateMemberTemplate(el.dataset.model, { model: el.value });
      } catch (err) {
        console.error('템플릿 모델 변경 실패:', err);
      } finally {
        await renderMemberTemplates();
      }
    });
  });
  memberTemplatesListEl.querySelectorAll('[data-approve-tpl]').forEach(el => {
    el.addEventListener('change', async () => {
      try {
        await window.api.toggleMemberTemplateApproved(el.dataset.approveTpl);
      } catch (err) {
        console.error('사전승인 토글 실패:', err);
      } finally {
        await renderMemberTemplates();
      }
    });
  });
  memberTemplatesListEl.querySelectorAll('[data-remove-tpl]').forEach(el => {
    el.addEventListener('click', async () => {
      try {
        await window.api.deleteMemberTemplate(el.dataset.removeTpl);
      } catch (err) {
        console.error('템플릿 삭제 실패:', err);
      } finally {
        await renderMemberTemplates();
      }
    });
  });

  // 작업 탭의 "등록된 팀원 템플릿에서 불러오기" 드롭다운도 같이 갱신 — 지금 선택된 팀장 전용
  // 템플릿 중 "다른 팀장 전용"인 건 빼고, 공통 + 이 팀장 전용만 보여준다.
  rebuildMemberTemplateSelect();
}
renderMemberTemplates();

pickTplDirBtn.addEventListener('click', async () => {
  try {
    const dir = await window.api.pickDirectory();
    if (dir) {
      tplCustomPickedDir = dir;
      await renderFavorites();
    }
  } catch (err) {
    console.error('폴더 선택 실패:', err);
  }
});

tplAddBtn.addEventListener('click', async () => {
  const scope = newTplScopeSelect.value || 'shared';
  try {
    await window.api.addMemberTemplate(scope, newTplDirSelect.value, newTplName.value.trim(), getRoleValue(newTplRoleSelect, newTplRoleCustom), newTplInstruction.value.trim(), newTplModelSelect.value);
    newTplName.value = '';
    setRoleValue(newTplRoleSelect, newTplRoleCustom, '');
    newTplInstruction.value = '';
    newTplDirSelect.value = '';
    newTplScopeSelect.value = 'shared';
    newTplModelSelect.value = 'default';
    tplCustomPickedDir = null;
  } catch (err) {
    console.error('팀원 템플릿 등록 실패:', err);
  } finally {
    await renderFavorites();
    await renderMemberTemplates();
  }
});

updateLeadSectionVisibility();
updateMemberSectionVisibility();

// ---------------- 도움말 탭 ----------------
// 항목을 탭으로 나눠 한 번에 하나만 보여 준다. 마지막으로 본 탭을 기억한다.
const HELP_TAB_KEY = 'ctm.helpTab';
function showHelpTab(key) {
  const secs = [...document.querySelectorAll('#help-content .help-section[data-help]')];
  if (!secs.length) return;
  if (!secs.some(sec => sec.dataset.help === key)) key = secs[0].dataset.help;
  secs.forEach(sec => { sec.hidden = sec.dataset.help !== key; });
  document.querySelectorAll('#help-tabs [data-help-tab]').forEach(b => {
    const on = b.dataset.helpTab === key;
    b.classList.toggle('active', on);
    b.setAttribute('aria-selected', on ? 'true' : 'false');
  });
  try { localStorage.setItem(HELP_TAB_KEY, key); } catch { /* 저장 안 돼도 이번 화면에서는 적용 */ }
  const scroller = helpPanelEl.querySelector('.modal-scroll-inner');
  if (scroller) scroller.scrollTop = 0;
}
document.getElementById('help-tabs').addEventListener('click', e => {
  const b = e.target.closest('[data-help-tab]');
  if (b) showHelpTab(b.dataset.helpTab);
});
{
  let last = '';
  try { last = localStorage.getItem(HELP_TAB_KEY) || ''; } catch { /* 첫 탭으로 */ }
  showHelpTab(last);
}

// ---------------- 진단 정보 ----------------
{
  const diagStatus = document.getElementById('diag-status');
  const say = text => { diagStatus.textContent = text; setTimeout(() => { if (diagStatus.textContent === text) diagStatus.textContent = ''; }, 6000); };
  document.getElementById('diag-copy-btn').addEventListener('click', async e => {
    const btn = e.currentTarget;
    btn.disabled = true; diagStatus.textContent = '정보를 모으는 중입니다...';
    try {
      const text = await window.api.getDiagnostics();
      try { await navigator.clipboard.writeText(text); say('진단 정보를 복사했습니다. 문제를 알릴 때 붙여 넣으세요.'); }
      catch { diagStatus.textContent = ''; window.prompt('자동 복사가 막혀 있습니다. 아래 글을 직접 선택해 복사하세요(Ctrl+A, Ctrl+C).', text); }
    } catch (err) { say(errMsg(err)); }
    finally { btn.disabled = false; }
  });
  document.getElementById('open-log-folder-btn').addEventListener('click', async () => {
    try { await window.api.openLogFolder(); } catch (err) { say(errMsg(err)); }
  });
}
