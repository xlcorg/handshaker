//! Handshaker Tauri shell library.

pub mod agent_ipc;
pub mod commands;
pub mod ipc;
#[cfg(target_os = "linux")]
mod boot_logo;
#[cfg(target_os = "macos")]
mod boot_logo_mac;
#[cfg(target_os = "windows")]
mod boot_logo_win;
mod boot_trace;
mod splash_metrics;
mod state;

use commands::agent::{agent_presence_get, install as install_agent_ipc};
use commands::auth::{auth_effective, auth_invalidate, auth_oauth2_preview, auth_resolve};
use commands::base64::{base64_inspect, base64_save, base64_save_encoded};
use commands::dialog::file_save_text;
use commands::collection_history::{
    clear_collection_versions, collection_versions, preview_collection_restore,
    restore_collection_version, save_collection_version,
};
use commands::collection::{
    catalog_initialize, catalog_snapshot, collection_add_item, collection_bump_usage,
    collection_create, collection_delete, collection_delete_item, collection_duplicate_item,
    collection_edit, collection_get, collection_list, collection_move_item,
    collection_move_item_across, collection_rename_item, collection_restore_item,
    collection_set_expanded, collection_set_node_auth, collection_set_variables,
};
use commands::env::{env_active_get, env_active_set, env_delete, env_list, env_rename, env_reorder, env_upsert};
use commands::events::{CatalogChanged,AgentPresenceChanged, ContractUpdated, HistoryChanged, HistoryRecordFailed};
use commands::grpc::{
    grpc_cancel, grpc_contract_read, grpc_send, stream_assemble, stream_half_close, stream_message,
    stream_open, stream_release, stream_save_messages, stream_send,
};
use commands::history::{history_clear, history_get, history_list, history_record};
use commands::http::http_send;
use commands::mcp::{mcp_binary_path, mcp_config_get, mcp_config_set};
use commands::meta::{app_version, startup_recovery_take};
use commands::bundle::{bundle_export, bundle_import_apply, bundle_import_inspect};
use commands::ui_state::{app_settings_get, app_settings_set};
use commands::vars::vars_resolve;
use specta_typescript::Typescript;
use state::AppState;
use tauri::Manager;
use tauri_specta::{collect_commands, collect_events, Builder};

/// Build a `tauri_specta::Builder` populated with every command and event the
/// app exposes. Used by both `run()` and the `export-bindings` helper binary.
pub fn specta_builder() -> Builder<tauri::Wry> {
    Builder::<tauri::Wry>::new()
        .commands(collect_commands![
            app_version,
            startup_recovery_take,
            agent_presence_get,
            grpc_contract_read,
            grpc_send,
            grpc_cancel,
            http_send,
            stream_message,
            stream_open,
            stream_release,
            stream_send,
            stream_half_close,
            stream_save_messages,
            stream_assemble,
            env_list,
            env_active_get,
            env_active_set,
            env_upsert,
            env_rename,
            env_delete,
            env_reorder,
            vars_resolve,
            base64_inspect,
            base64_save,
            base64_save_encoded,
            file_save_text,
            auth_resolve,
            auth_oauth2_preview,
            auth_invalidate,
            auth_effective,
            catalog_initialize,
            catalog_snapshot,
            collection_versions,
            save_collection_version,
            clear_collection_versions,
            preview_collection_restore,
            restore_collection_version,
            collection_list,
            collection_get,
            collection_create,
            collection_edit,
            collection_delete,
            collection_set_variables,
            collection_add_item,
            collection_rename_item,
            collection_move_item,
            collection_move_item_across,
            collection_duplicate_item,
            collection_delete_item,
            collection_restore_item,
            collection_set_node_auth,
            collection_set_expanded,
            collection_bump_usage,
            app_settings_get,
            app_settings_set,
            mcp_config_get,
            mcp_config_set,
            mcp_binary_path,
            bundle_export,
            bundle_import_inspect,
            bundle_import_apply,
            history_list,
            history_get,
            history_record,
            history_clear,
        ])
        .events(collect_events![
            ContractUpdated,
            CatalogChanged,
            AgentPresenceChanged,
            HistoryChanged,
            HistoryRecordFailed,
        ])
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    boot_trace::start();
    // Install rustls' default crypto provider once at process start. tonic 0.14 with
    // `tls-ring` does NOT install it automatically; without this the first TLS handshake
    // panics with "no process-level CryptoProvider available".
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("install rustls ring provider");

    let specta_builder = specta_builder();

    #[cfg(debug_assertions)]
    {
        let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("src")
            .join("ipc")
            .join("bindings.ts");
        specta_builder
            .export(
                Typescript::default()
                    .bigint(specta_typescript::BigIntExportBehavior::Number)
                    .formatter(specta_typescript::formatter::prettier)
                    .header(
                        "// @ts-nocheck\n\
                         // AUTO-GENERATED by tauri-specta. Do NOT edit.\n",
                    ),
                &out,
            )
            .expect("failed to export tauri-specta bindings");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        handshaker_core::var_tables::write_generated_var_tables(&root)
            .expect("failed to write generated var tables");
    }

    tauri::Builder::default()
        .invoke_handler(specta_builder.invoke_handler())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_decorum::init())
        .on_page_load(|_webview, payload| {
            boot_trace::on_page_load(payload.event());
        })
        .setup(move |app| {
            boot_trace::mark("setup_enter");
            specta_builder.mount_events(app);
            let data_dir = app
                .path()
                .app_data_dir()
                .expect("resolve app_data_dir");
            let state = AppState::load(&data_dir)
                .expect("initialize AppState from data dir");
            boot_trace::mark("state_loaded");
            app.manage(state);
            install_agent_ipc(app.handle());

            // macOS: vertically center the native traffic lights in our 36px (h-9)
            // titlebar. decorum repositions the buttons and — unlike the static
            // `trafficLightPosition` config — re-applies after resize / fullscreen-exit,
            // fixing the position reset. y=16 centers a ~20px-tall button cluster in the
            // 36px bar (button center = (button_height + y) / 2 ≈ 18). Tune via the inset.
            #[cfg(target_os = "macos")]
            {
                use tauri_plugin_decorum::WebviewWindowExt;
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.set_traffic_lights_inset(14.0, 16.0);
                }
            }

            #[cfg(target_os = "linux")]
            if let Some(win) = app.get_webview_window("main") {
                boot_logo::install(&win);
            }

            #[cfg(target_os = "macos")]
            if let Some(win) = app.get_webview_window("main") {
                boot_logo_mac::install(&win);
            }

            #[cfg(target_os = "windows")]
            if let Some(win) = app.get_webview_window("main") {
                boot_logo_win::install(&win);
            }

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
