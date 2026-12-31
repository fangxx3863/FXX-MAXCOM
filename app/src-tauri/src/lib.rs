//! MAXCOM Tauri 外壳：commands ↔ SessionManager，events → 前端。
//! 业务逻辑全部在 maxcom-core / maxcom-engine；本 crate 只做参数搬运与事件发射。
//! 多会话：每个标签页一个 SessionManager（见 commands::AppState），事件按 session 标签路由。

#[cfg(target_os = "android")]
mod android_serial;

mod automation;
pub mod commands;
pub mod events;
mod protocol;

#[cfg(feature = "desktop")]
pub mod mcp;

#[cfg(windows)]
pub mod win32;

use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let state = commands::AppState::new(app.handle().clone());
            app.manage(state.clone());
            app.manage(automation::Runs::default());
            // 上次崩溃或被强行结束时留下的捕获文件，可能有几百 MB
            std::thread::spawn(maxcom_engine::session::remove_stale_captures);

            // MCP 服务（ADR-0021）：仅桌面端编译，且只监听回环地址。
            // 默认随应用启动；`MAXCOM_MCP=off` 可关闭，`MAXCOM_MCP_PORT` 换端口。
            #[cfg(feature = "desktop")]
            {
                app.manage(crate::mcp::McpService::new());
                match crate::mcp::options_from_env() {
                    Some(opts) => {
                        let svc = app.state::<crate::mcp::McpService>();
                        crate::mcp::start(&svc, state.clone(), opts);
                    }
                    None => eprintln!("MAXCOM MCP 服务已按环境变量 MAXCOM_MCP 关闭"),
                }
            }

            // 主窗口在 tauri.conf.json 里设了 create: false，由这里按同一份配置创建：
            // 右键「粘贴」要读剪贴板，而 WebKitGTK / WebView2 默认不许网页读，只有构建时能放开
            if let Some(conf) = app.config().app.windows.first().cloned() {
                tauri::WebviewWindowBuilder::from_config(app.handle(), &conf)?
                    .enable_clipboard_access()
                    .build()?;
            }

            #[cfg(windows)]
            win32::setup_win32_window(app.handle());

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Destroyed = event {
                let state = window.state::<commands::AppState>();
                state.outbox.detach(window.label());
                // 主窗口关了（该问的已经问过）就退出：弹出的接收窗口还开着的话，
                // 进程会一直留着、占着端口，而用户已经没有界面可以断开它
                if window.label() == "main" {
                    window.app_handle().exit(0);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::project_open,
            commands::project_export,
            commands::replay_open,
            commands::replay_control,
            commands::replay_stop,
            commands::list_ports,
            commands::set_active_session,
            #[cfg(feature = "desktop")]
            commands::mcp_status,
            #[cfg(feature = "desktop")]
            commands::mcp_set_enabled,
            #[cfg(feature = "desktop")]
            commands::mcp_set_port,
            commands::encode_text,
            protocol::can_import_dbc,
            protocol::can_decode,
            protocol::can_encode,
            #[cfg(feature = "desktop")]
            commands::list_probes,
            #[cfg(feature = "desktop")]
            commands::list_chips,
            #[cfg(feature = "desktop")]
            commands::list_usb_devices,
            #[cfg(feature = "desktop")]
            commands::list_hid_devices,
            #[cfg(feature = "desktop")]
            commands::flash_firmware,
            #[cfg(feature = "desktop")]
            commands::modem_transfer,
            #[cfg(feature = "desktop")]
            commands::cancel_modem_transfer,
            commands::connect,
            commands::set_ssh_forwards,
            commands::cancel_connect,
            commands::disconnect,
            commands::conn_state,
            commands::transfer_running,
            commands::send,
            commands::resize_pty,
            commands::set_log_options,
            commands::set_filters,
            commands::set_color_rules,
            commands::check_patterns,
            automation::automation_run,
            automation::automation_control,
            commands::clear_log,
            commands::get_stats,
            commands::set_plot_format,
            commands::set_plot_buffer,
            commands::plot_snapshot,
            commands::plot_view,
            commands::plot_analysis,
            commands::plot_hold,
            commands::plot_clear,
            commands::plot_skip_byte,
            commands::plot_export_csv,
            commands::set_dtr,
            commands::set_rts,
            commands::set_auto_reconnect,
            commands::start_capture,
            commands::save_capture,
            commands::cancel_capture,
            commands::capture_state,
            commands::start_log_capture,
            commands::set_log_capture_hex,
            commands::save_log_capture,
            commands::cancel_log_capture,
            commands::log_capture_state,
            commands::attach_events,
            commands::ack_events,
            commands::close_session,
            commands::save_text_file,
        ])
        .build(tauri::generate_context!())
        .expect("error while running MAXCOM")
        .run(|app, event| {
            // Tauri 随后直接结束进程，不会再有析构
            if let tauri::RunEvent::Exit = event {
                app.state::<commands::AppState>().shutdown();
            }
        });
}
