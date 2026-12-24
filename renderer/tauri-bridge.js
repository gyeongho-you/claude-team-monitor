// Electron 버전은 preload.ts가 contextBridge로 window.api를 채워준다. Tauri 버전은 preload가
// 없으므로, window.__TAURI__가 있을 때(=Tauri 런타임)만 이 파일이 그 역할을 대신한다 — Electron으로
// 띄우면 window.__TAURI__가 없어서 아무 것도 하지 않고 그대로 preload.ts에게 맡긴다.
//
// src-tauri/src/lib.rs의 generate_handler! 목록(45개 커맨드)이 이제 preload.ts의 window.api 함수
// 43개(onAgentsUpdate 포함)를 전부 커버한다 — 이 파일은 src/preload.ts와 정확히 같은 window.api
// 표면을 invoke()로 다시 구현한다.
// 함수명(camelCase)·인자 순서는 preload.ts와 동일하게 맞췄다(renderer.js가 그 계약에 의존한다).
//
// Tauri v2 invoke(cmd, args)는 두 번째 인자가 객체이고, 그 키는 Rust 파라미터 이름의 camelCase
// 버전으로 자동 변환된다(예: Rust `fn confirm_stall_alert(alert_id: String)` → JS
// `invoke('confirm_stall_alert', { alertId })`) — 커맨드 이름 자체는 snake_case 그대로 둔다.
(function () {
  if (!window.__TAURI__) return;

  const { invoke } = window.__TAURI__.core;
  const warned = new Set();
  function stub(name) {
    return function () {
      if (!warned.has(name)) {
        warned.add(name);
        console.warn(`[tauri-bridge] '${name}'에 대응하는 Rust 커맨드를 찾지 못했습니다(빠진 IPC 포팅일 수 있음).`);
      }
      return Promise.resolve([]);
    };
  }

  // ---- 세션 목록/정리 ----
  async function getAllBackgroundSessions() {
    return invoke('get_all_background_sessions');
  }

  async function getAdoptableSessions() {
    return invoke('get_adoptable_sessions');
  }

  async function stopBackgroundSession(shortId) {
    return invoke('stop_background_session_command', { shortId });
  }

  async function registerProbableMember(agentId, leadId) {
    return invoke('register_probable_member_command', { agentId, leadId });
  }

  async function getInteractiveSessions() {
    return invoke('get_interactive_sessions_command');
  }

  // ---- 작업 탭 보드 새로고침 ----
  // refresh_board_command 하나로 rows/requests/unapprovedDirs/stallAlerts 네 필드를 한 번에
  // 받아온다(main.ts의 `{...(await buildSessionRows()), stallAlerts: listStallAlertsForUi()}`와
  // 동일한 응답 모양 — 필드명도 이미 camelCase로 직렬화된다).
  async function refreshBoard() {
    return invoke('refresh_board_command');
  }

  // main.ts의 3초 폴링(POLL_INTERVAL_MS)과 같은 주기로 직접 폴링해서 'agents-update' push를
  // 흉내낸다 — Rust 쪽에 아직 이 이벤트를 실제로 emit하는 백그라운드 타이머가 없어서(리뷰 예정),
  // 폴링이 부르는 스냅샷도 refresh_board_command 기반으로 통일한다(get_live_session_rows/
  // get_stall_alerts를 따로 합치던 이전 방식 대신).
  const AGENTS_UPDATE_POLL_MS = 3000;
  function onAgentsUpdate(callback) {
    // 이전 조회가 아직 끝나지 않았으면(느린 PC·claude 응답 지연) 새로 시작하지 않는다 — 안 그러면 조회가 겹쳐 쌓이고, 오래된 결과가 더 새 결과를 덮어 화면이 되돌아간다.
    let inFlight = false;
    const tick = () => {
      if (inFlight) return;
      inFlight = true;
      refreshBoard()
        .then(callback)
        .catch(err => console.error('[tauri-bridge] refresh_board_command 폴링 실패:', err))
        .finally(() => { inFlight = false; });
    };
    tick();
    setInterval(tick, AGENTS_UPDATE_POLL_MS);
  }

  // ---- 즐겨찾기(팀장 디렉토리) ----
  async function pickDirectory() {
    return invoke('pick_directory_command');
  }

  // ---- 채팅 첨부 ----
  // Tauri는 창에 떨어뜨린 파일을 HTML5 drop이 아니라 자체 이벤트(tauri://drag-drop)로 경로와 함께 준다.
  // ---- 서브에이전트·팀원 대화 / 백그라운드 작업 보기 ----
  async function getMemberActivity(cwd, sessionId) {
    return invoke('get_member_activity_command', { cwd, sessionId });
  }
  async function getSubagentActivity(leadId, agentId) {
    return invoke('get_subagent_activity_command', { leadId, agentId });
  }
  async function getBackgroundTasks(leadId) {
    return invoke('get_background_tasks_command', { leadId });
  }
  async function getTaskOutput(leadId, taskId) {
    return invoke('get_task_output_command', { leadId, taskId });
  }
  async function pickFiles() {
    return invoke('pick_files_command');
  }
  async function savePastedImage(dataBase64, mime) {
    return invoke('save_pasted_image_command', { data: dataBase64, mime });
  }
  function onFilesDropped(callback) {
    window.__TAURI__.event.listen('tauri://drag-drop', e => {
      const paths = e && e.payload && e.payload.paths;
      if (paths && paths.length) callback(paths);
    });
  }
  function onFilesDragState(callback) {
    window.__TAURI__.event.listen('tauri://drag-enter', () => callback(true));
    window.__TAURI__.event.listen('tauri://drag-leave', () => callback(false));
    window.__TAURI__.event.listen('tauri://drag-drop', () => callback(false));
  }

  async function getFavorites() {
    return invoke('get_favorites_command');
  }

  async function addFavorite(dir) {
    return invoke('add_favorite_command', { dir });
  }

  async function removeFavorite(dir) {
    return invoke('remove_favorite_command', { dir });
  }

  async function updateFavoriteName(dir, name) {
    return invoke('update_favorite_name_command', { dir, name });
  }

  // ---- 팀장/팀원 라이프사이클 ----
  async function adoptLead(shortId) {
    return invoke('adopt_lead_command', { shortId });
  }

  async function forkSessionAsLead(sessionId, cwd) {
    return invoke('fork_session_as_lead_command', { sessionId, cwd });
  }

  async function launchTeamLead(targetDir, instruction, label, secret) {
    return invoke('launch_team_lead_command', { targetDir, instruction, label, secret });
  }

  async function launchMember(leadId, targetDir, instruction, role, label, model) {
    return invoke('launch_member_command', { leadId, targetDir, instruction, role, label, model });
  }

  async function restartLead(leadId, instruction) {
    return invoke('restart_lead_command', { leadId, instruction });
  }

  async function getPanelConfig() { return invoke('get_panel_config_command'); }
  async function setPanelEnabled(enabled) { return invoke('set_panel_enabled_command', { enabled }); }
  async function cancelAi() { return invoke('cancel_ai_command'); }
  // 그래픽의 ctm.call 중계: 저장된 슬롯의 스크립트를 요청과 함께 다시 실행하고 출력을 글자 그대로 돌려받는다 / 시험 실행 미리보기용(저장 전 스크립트)
  async function callPanelScript(slotId, leadId, request) { return invoke('call_panel_script_command', { slotId, leadId: leadId || null, request }); }
  async function testPanelScriptCall(interpreter, script, timeoutMs, leadId, request) { return invoke('test_panel_script_call_command', { interpreter, script, timeoutMs, leadId: leadId || null, request }); }
  async function setScriptsEnabled(enabled) { return invoke('set_scripts_enabled_command', { enabled }); }
  async function savePanelSlot(input) { return invoke('save_panel_slot_command', { input }); }
  async function deletePanelSlot(id) { return invoke('delete_panel_slot_command', { id }); }
  async function getPanelContent(slotId, leadId, force) { return invoke('get_panel_content_command', { slotId, leadId: leadId || null, force: !!force }); }
  async function testPanelScript(interpreter, script, timeoutMs, leadId, outputFormat, allowJs) { return invoke('test_panel_script_command', { interpreter, script, timeoutMs, leadId: leadId || null, outputFormat: outputFormat || 'markdown', allowJs: !!allowJs }); }
  async function generatePanelScript(request, interpreter, model, outputFormat, allowJs) { return invoke('generate_panel_script_command', { request, interpreter, model, outputFormat: outputFormat || 'markdown', allowJs: !!allowJs }); }
  async function modifyPanelScript(script, change, history, lastRun, interpreter, model, outputFormat, allowJs) { return invoke('modify_panel_script_command', { script, change, history: history || [], lastRun: lastRun || '', interpreter, model, outputFormat: outputFormat || 'markdown', allowJs: !!allowJs }); }
  async function fixPanelScript(script, problem, note, interpreter, model, outputFormat, allowJs) { return invoke('fix_panel_script_command', { script, problem, note, interpreter, model, outputFormat: outputFormat || 'markdown', allowJs: !!allowJs }); }
  async function checkEnvironment() { return invoke('check_environment_command'); }
  async function getDiagnostics() { return invoke('get_diagnostics_command'); }
  async function openLogFolder() { return invoke('open_log_folder_command'); }
  async function restartApp() { return invoke('restart_app_command'); }
  async function appendInputDiag(lines) { return invoke('append_input_diag', { lines }); }
  async function registerPanelFrame(html) { return invoke('register_panel_frame_command', { html }); }
  async function revealPanelPath(path, leadId) { return invoke('reveal_panel_path_command', { path, leadId: leadId || null }); }
  async function openPanelPathInEditor(path, line, leadId) { return invoke('open_panel_path_in_editor_command', { path, line: line == null ? null : line, leadId: leadId || null }); }
  async function getPanelScriptErrors() { return invoke('get_panel_script_errors_command'); }
  async function clearPanelScriptErrors() { return invoke('clear_panel_script_errors_command'); }
  async function getPanelScriptReference() { return invoke('get_panel_script_reference_command'); }
  async function savePanelContent(slotId, markdown) { return invoke('save_panel_content_command', { slotId, markdown }); }
  async function refreshPanelSlot(slotId) { return invoke('refresh_panel_slot_command', { slotId }); }
  async function openExternalUrl(url) { return invoke('open_external_url_command', { url }); }
  async function getAppSkills() { return invoke('get_app_skills_command'); }
  async function addAppSkill(name, description, content) { return invoke('add_app_skill_command', { name, description, content }); }
  async function updateAppSkill(id, description, content) { return invoke('update_app_skill_command', { id, description, content }); }
  async function toggleAppSkill(id) { return invoke('toggle_app_skill_command', { id }); }
  async function toggleAppSkillGlobal(id) { return invoke('toggle_app_skill_global_command', { id }); }
  async function deleteAppSkill(id) { return invoke('delete_app_skill_command', { id }); }
  async function listUserSkills() { return invoke('list_user_skills_command'); }
  async function readUserSkill(name) { return invoke('read_user_skill_command', { name }); }
  async function getAppVersion() {
    return invoke('get_app_version_command');
  }
  async function getBuildTime() { return invoke('get_build_time_command'); }
  async function checkForUpdate() {
    return invoke('check_for_update_command');
  }
  async function openReleasePage(url) {
    return invoke('open_release_page_command', { url });
  }
  async function changeSessionModel(id, model) {
    return invoke('change_session_model_command', { id, model });
  }
  async function emergencyStopLead(leadId) {
    return invoke('emergency_stop_lead_command', { leadId });
  }
  async function endLeadWork(leadId) {
    return invoke('end_lead_work_command', { leadId });
  }

  // ---- 팀원 템플릿 ----
  async function getMemberTemplates() {
    return invoke('get_member_templates_command');
  }

  async function addMemberTemplate(scope, dir, name, role, instruction, model) {
    // add_member_template_command의 dir/model은 Rust 쪽에서 Option<String>이다 — 빈 문자열을
    // 그대로 보내면 Some("")로 역직렬화돼(main.ts의 `dir || undefined`와 다르게) path:""가 저장될
    // 수 있으므로, 여기서 falsy를 null로 정규화해 None과 동일하게 맞춘다.
    return invoke('add_member_template_command', {
      scope,
      dir: dir || null,
      name,
      role,
      instruction,
      model: model || null,
    });
  }

  async function updateMemberTemplate(id, fields) {
    return invoke('update_member_template_command', { id, fields });
  }

  async function toggleMemberTemplateApproved(id) {
    return invoke('toggle_member_template_approved_command', { id });
  }

  async function deleteMemberTemplate(id) {
    return invoke('delete_member_template_command', { id });
  }

  // ---- 팀원 요청 승인/거부 ----
  async function approveRequest(requestId) {
    return invoke('approve_request_command', { requestId });
  }

  async function denyRequest(requestId) {
    return invoke('deny_request_command', { requestId });
  }

  // ---- 터미널 열기 ----
  async function openInTerminal(id) {
    return invoke('open_in_terminal_command', { sessionShortId: id });
  }

  async function openTerminalForApproval(targetDir) {
    return invoke('open_terminal_for_approval_command', { targetDir });
  }

  // ---- 대화/트랜스크립트 ----
  async function getLeadTranscript(leadId) {
    return invoke('get_lead_transcript_command', { leadId });
  }

  async function getPreviousSessions(internalId) {
    return invoke('get_previous_sessions_command', { internalId });
  }

  async function getPreviousTranscript(internalId, sessionId, before) {
    return invoke('get_previous_transcript_command', { internalId, sessionId, before });
  }

  async function getPendingChoice(shortId) {
    return invoke('get_pending_choice_command', { shortId });
  }

  async function getBlockedNeeds(shortId) {
    return invoke('get_blocked_needs_command', { shortId });
  }
  async function getChatUnresolvableDetail(shortId) {
    return invoke('get_chat_unresolvable_detail_command', { shortId });
  }

  // ---- 변경 파일 diff ----
  async function getChangedFiles(cwd) {
    return invoke('get_changed_files_command', { cwd });
  }

  async function getFileDiff(cwd, file) {
    return invoke('get_file_diff_command', { cwd, file });
  }

  // ---- 채팅(알림 큐) ----
  async function sendToLead(leadId, message) {
    return invoke('send_to_lead_command', { leadId, message });
  }

  async function cancelQueuedMessage(leadId, noticeId) {
    return invoke('cancel_queued_message_command', { leadId, noticeId });
  }

  async function getPendingNoticeIds(leadId) {
    return invoke('get_pending_notice_ids_command', { leadId });
  }

  // ---- 히스토리 삭제 ----
  async function deleteLeadHistory(internalId) {
    return invoke('delete_lead_history_command', { internalId });
  }

  // ---- 정체 감시 알림 ----
  async function getStallAlerts() {
    return invoke('get_stall_alerts');
  }

  async function confirmStallAlert(alertId) {
    return invoke('confirm_stall_alert', { alertId });
  }

  async function dismissStallAlert(alertId) {
    return invoke('dismiss_stall_alert', { alertId });
  }

  // ---- 설정 ----
  // ---- 사용 한도 ----
  const getUsageStatus = () => invoke('get_usage_status_command');
  const saveUsageSettings = settings => invoke('save_usage_settings_command', { settings });
  const releaseUsagePause = () => invoke('release_usage_pause_command');
  const resumeUsageSessions = () => invoke('resume_usage_sessions_command');
  const dismissUsageRecovery = () => invoke('dismiss_usage_recovery_command');
  const dismissUsageWarning = kind => invoke('dismiss_usage_warning_command', { kind });

  async function getSettings() {
    return invoke('get_settings_command');
  }

  async function updateSettings(partial) {
    return invoke('update_settings_command', { partial });
  }

  async function setLeadAutoStallNudge(leadId, value) {
    return invoke('set_lead_auto_stall_nudge_command', { leadId, value });
  }

  async function updateLeadLabel(leadId, label) {
    return invoke('update_lead_label_command', { leadId, label });
  }

  const implemented = {
    onAgentsUpdate,
    pickDirectory,
    pickFiles,
    getMemberActivity,
    getSubagentActivity,
    getBackgroundTasks,
    getTaskOutput,
    savePastedImage,
    onFilesDropped,
    onFilesDragState,
    getFavorites,
    addFavorite,
    removeFavorite,
    updateFavoriteName,
    getAdoptableSessions,
    getAllBackgroundSessions,
    stopBackgroundSession,
    registerProbableMember,
    refreshBoard,
    adoptLead,
    getInteractiveSessions,
    forkSessionAsLead,
    launchTeamLead,
    launchMember,
    getMemberTemplates,
    addMemberTemplate,
    updateMemberTemplate,
    toggleMemberTemplateApproved,
    deleteMemberTemplate,
    approveRequest,
    denyRequest,
    openInTerminal,
    openTerminalForApproval,
    getLeadTranscript,
    getPreviousSessions,
    getPreviousTranscript,
    getPendingChoice,
    getChatUnresolvableDetail,
    getBlockedNeeds,
    getChangedFiles,
    getFileDiff,
    sendToLead,
    cancelQueuedMessage,
    deleteLeadHistory,
    getPendingNoticeIds,
    getStallAlerts,
    confirmStallAlert,
    dismissStallAlert,
    getSettings,
    updateSettings,
    getUsageStatus,
    saveUsageSettings,
    releaseUsagePause,
    resumeUsageSessions,
    dismissUsageRecovery,
    dismissUsageWarning,
    setLeadAutoStallNudge,
    updateLeadLabel,
    restartLead,
    emergencyStopLead,
    changeSessionModel,
    getPanelConfig,
    setPanelEnabled,
    setScriptsEnabled,
    cancelAi,
    callPanelScript,
    testPanelScriptCall,
    savePanelSlot,
    deletePanelSlot,
    getPanelContent,
    testPanelScript,
    generatePanelScript,
    getPanelScriptReference,
    getPanelScriptErrors,
    clearPanelScriptErrors,
    fixPanelScript,
    modifyPanelScript,
    registerPanelFrame,
    restartApp,
    appendInputDiag,
    checkEnvironment,
    revealPanelPath,
    openPanelPathInEditor,
    savePanelContent,
    refreshPanelSlot,
    openExternalUrl,
    getAppSkills,
    addAppSkill,
    updateAppSkill,
    toggleAppSkill,
    toggleAppSkillGlobal,
    deleteAppSkill,
    listUserSkills,
    readUserSkill,
    getAppVersion,
    getBuildTime,
    getDiagnostics,
    openLogFolder,
    checkForUpdate,
    openReleasePage,
    endLeadWork,
  };

  // preload.ts의 43개 함수를 전부 위에서 구현했다 — 이 Proxy의 stub 폴백은 "혹시 이후에 preload.ts에
  // 함수가 추가됐는데 여기 안 옮겨진" 경우를 위한 안전망일 뿐, 지금은 어떤 호출도 stub을 타지 않는다.
  window.api = new Proxy(implemented, {
    get(target, prop) {
      if (prop in target) return target[prop];
      return stub(prop);
    },
  });
})();
