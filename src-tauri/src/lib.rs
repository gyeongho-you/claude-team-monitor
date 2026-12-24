mod agents_json;
mod attach_terminal;
mod board_state;
mod claude_bg_output;
mod claude_readiness;
mod concurrency;
mod daemon_state;
mod diagnostics;
mod subagents;
mod activity;
mod app_skills;
mod daemon_reply;
mod pasted_images;
mod retired_members;
mod favorites;
mod git_diff;
mod input_diag;
mod json_file;
pub mod mcp_server;
mod mcp_http;
mod lead_admin;
mod lead_lifecycle;
mod live_rows;
mod logging;
mod long_prompt_guard;
mod member_requests;
mod member_templates;
mod native_dialog;
mod notice_queue;
mod path_fix;
mod paths;
mod resume;
mod previous_sessions;
mod session_history;
mod session_lines;
mod session_model;
mod session_name;
mod session_registry;
mod env_check;
mod panel_actions;
mod panel_frames;
mod panel_script;
mod side_panel;
mod settings;
mod stall_watchdog;
mod oauth_tmp_cleanup;
mod timing;
pub mod usage_collector;
mod usage_guard;
mod usage_limits;
mod update_check;
mod transcript;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
  // macOS에서 Dock/Finder로 연 앱은 터미널의 PATH를 못 물려받아 claude/node를 못 찾는다 — 시작할 때 보정한다(path_fix.rs 설명 참고).
  path_fix::fix_path_env();
  logging::install_panic_hook();
  let mut builder = tauri::Builder::default();
  // 앱을 두 번 켜면 같은 leads.json·알림 큐·팀장 제어를 두 프로세스가 동시에 만져 서로 겹칠 수 있다 — 두 번째 실행은 이미 떠 있는 창을 앞으로 가져오고 끝난다.
  // (이 플러그인은 가장 먼저 등록해야 한다.) 시험처럼 일부러 여러 개를 띄워야 할 때만 CTM_ALLOW_MULTI=1로 끈다.
  if std::env::var_os("CTM_ALLOW_MULTI").is_none() {
    builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
      use tauri::Manager;
      if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
      }
    }));
  }
  builder
    // pick-directory(main.ts:2467, dialog.showOpenDialog)의 Tauri 대응 — 네이티브 폴더 선택
    // 다이얼로그는 tauri 코어가 아니라 공식 플러그인(tauri-plugin-dialog)으로 제공된다.
    .plugin(tauri_plugin_dialog::init())
    // JavaScript를 허용한 패널 그래픽을 앱 화면과 다른 출처의 문서로 서빙한다(panel_frames.rs 설명 참고)
    .register_uri_scheme_protocol(panel_frames::SCHEME, |_ctx, request| panel_frames::handle(request.uri().path()))
    .invoke_handler(tauri::generate_handler![
      agents_json::get_agents_json,
      session_registry::get_all_background_sessions,
      session_registry::get_adoptable_sessions,
      live_rows::get_live_session_rows,
      stall_watchdog::get_stall_alerts,
      stall_watchdog::confirm_stall_alert,
      stall_watchdog::dismiss_stall_alert,
      resume::resume_lead_command,
      lead_lifecycle::restart_lead_command,
      lead_lifecycle::end_lead_work_command,
      lead_lifecycle::emergency_stop_lead_command,
      activity::get_member_activity_command,
      activity::get_subagent_activity_command,
      activity::get_background_tasks_command,
      activity::get_task_output_command,
      lead_lifecycle::launch_team_lead_command,
      lead_lifecycle::adopt_lead_command,
      lead_lifecycle::fork_session_as_lead_command,
      lead_lifecycle::launch_member_command,
      resume::stop_background_session_command,
      notice_queue::send_to_lead_command,
      notice_queue::cancel_queued_message_command,
      notice_queue::get_pending_notice_ids_command,
      notice_queue::approve_request_command,
      notice_queue::deny_request_command,
      favorites::get_favorites_command,
      favorites::add_favorite_command,
      favorites::remove_favorite_command,
      favorites::update_favorite_name_command,
      session_registry::register_probable_member_command,
      session_registry::get_interactive_sessions_command,
      member_templates::get_member_templates_command,
      member_templates::add_member_template_command,
      member_templates::update_member_template_command,
      member_templates::toggle_member_template_approved_command,
      member_templates::delete_member_template_command,
      git_diff::get_changed_files_command,
      git_diff::get_file_diff_command,
      transcript::get_lead_transcript_command,
      previous_sessions::get_previous_sessions_command,
      previous_sessions::get_previous_transcript_command,
      daemon_state::get_pending_choice_command,
      daemon_state::get_chat_unresolvable_detail_command,
      session_model::change_session_model_command,
      side_panel::get_panel_config_command,
      side_panel::set_panel_enabled_command,
      side_panel::save_panel_slot_command,
      side_panel::delete_panel_slot_command,
      side_panel::get_panel_content_command,
      side_panel::save_panel_content_command,
      side_panel::refresh_panel_slot_command,
      side_panel::open_external_url_command,
      side_panel::test_panel_script_command,
      side_panel::generate_panel_script_command,
      side_panel::get_panel_script_reference_command,
      side_panel::fix_panel_script_command,
      side_panel::set_scripts_enabled_command,
      side_panel::cancel_ai_command,
      side_panel::call_panel_script_command,
      side_panel::test_panel_script_call_command,
      side_panel::modify_panel_script_command,
      side_panel::get_panel_script_errors_command,
      env_check::check_environment_command,
      diagnostics::get_diagnostics_command,
      diagnostics::open_log_folder_command,
      panel_frames::register_panel_frame_command,
      panel_frames::restart_app_command,
      input_diag::append_input_diag,
      panel_actions::reveal_panel_path_command,
      panel_actions::open_panel_path_in_editor_command,
      side_panel::clear_panel_script_errors_command,
      app_skills::get_app_skills_command,
      app_skills::add_app_skill_command,
      app_skills::update_app_skill_command,
      app_skills::toggle_app_skill_command,
      app_skills::toggle_app_skill_global_command,
      app_skills::delete_app_skill_command,
      app_skills::list_user_skills_command,
      app_skills::read_user_skill_command,
      update_check::get_app_version_command,
      update_check::get_build_time_command,
      update_check::check_for_update_command,
      update_check::open_release_page_command,
      daemon_state::get_blocked_needs_command,
      lead_admin::delete_lead_history_command,
      lead_admin::set_lead_auto_stall_nudge_command,
      lead_admin::update_lead_label_command,
      settings::get_settings_command,
      settings::update_settings_command,
      usage_guard::get_usage_status_command,
      usage_guard::save_usage_settings_command,
      usage_guard::release_usage_pause_command,
      usage_guard::resume_usage_sessions_command,
      usage_guard::dismiss_usage_recovery_command,
      usage_guard::dismiss_usage_warning_command,
      live_rows::refresh_board_command,
      native_dialog::pick_directory_command,
      native_dialog::pick_files_command,
      pasted_images::save_pasted_image_command,
      attach_terminal::open_in_terminal_command,
      attach_terminal::open_terminal_for_approval_command,
    ])
    .setup(|app| {
      // 3일 지난 붙여넣기 이미지 정리(pasted_images.rs 참고).
      pasted_images::purge_old_attachments();
      // 스크립트 허용 여부를 명시값으로 굳힌다(side_panel.rs 참고).
      side_panel::pin_scripts_flag_at_startup();
      // ~/.claude에 쌓이는 claude OAuth 갱신 잠금의 오래된 임시 파일을 보수적으로 정리한다(oauth_tmp_cleanup.rs 참고).
      oauth_tmp_cleanup::spawn_background();
      // 사용 한도 감시(usage_guard.rs 참고). 저장된 일시정지를 MCP 서버보다 먼저 되살린다.
      usage_guard::start();
      // 팀원 생성 MCP를 127.0.0.1 고정 포트로도 제공한다(mcp_http.rs 참고) — 못 열면 stdio 방식 유지.
      mcp_http::start();
      if cfg!(debug_assertions) {
        app.handle().plugin(
          tauri_plugin_log::Builder::default()
            .level(log::LevelFilter::Info)
            .build(),
        )?;
      }
      Ok(())
    })
    .run(tauri::generate_context!())
    .expect("error while running tauri application");
}
