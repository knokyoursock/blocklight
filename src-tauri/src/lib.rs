mod commands;
mod compatibility;
mod db;
mod dependencies;
mod downloader;
mod error;
mod history;
mod instances;
mod launch;
mod local_content;
mod modpack;
mod modpack_export;
mod minecraft_import;
mod models;
mod msa;
mod network_monitor;
mod performance;
mod presence;
mod profiles;
mod proc_util;
mod providers;
mod server_content;
mod servers;
mod skin_core;
mod skins;
mod url_resolver;
mod version_catalog;

use std::sync::Arc;

use commands::AppState;
use instances::InstanceStore;
use launch::process::RunningProcesses;
use network_monitor::NetworkMonitor;
use providers::ProviderRegistry;
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let db = db::open().expect("failed to open local database");

            let curseforge_key = std::env::var("BLOCKLIGHT_CURSEFORGE_API_KEY").ok();
            let providers = ProviderRegistry::new(curseforge_key);

            let network = NetworkMonitor::new();
            network.start(app.handle().clone());

            let instance_store = InstanceStore::load_or_seed().expect("failed to load instances");

            // Discord status: inert unless this build has a Discord
            // application id; switched on/off by the user in Settings.
            let presence = Arc::new(presence::PresenceManager::new(presence::resolve_client_id()));
            {
                let conn = db.0.lock().unwrap();
                presence.set_enabled(profiles::get_discord_presence_enabled(&conn).unwrap_or(false));
            }

            let http = reqwest::Client::builder()
                .user_agent("Blocklight/0.1.0 (+https://craftgamer9651.github.io/)")
                .build()
                .expect("failed to build http client");

            app.manage(AppState {
                db,
                providers,
                network,
                instances: instance_store,
                http,
                processes: Arc::new(RunningProcesses::new()),
                mc_session: std::sync::Mutex::new(None),
                presence,
                pending_pack: std::sync::Mutex::new(None),
                pending_minecraft: std::sync::Mutex::new(None),
                servers: servers::ServerStore::load().expect("failed to load servers"),
                server_processes: Arc::new(servers::ServerProcesses::new()),
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_instances,
            commands::get_instance,
            commands::create_instance,
            commands::set_instance_jvm_args,
            commands::open_instance_folder,
            commands::remove_instance,
            commands::list_installed_content,
            commands::remove_installed_content,
            commands::add_local_content,
            commands::open_content_folder,
            commands::pick_modpack,
            commands::import_modpack,
            commands::export_modpack,
            commands::scan_minecraft_folder,
            commands::import_from_minecraft,
            commands::get_discord_presence_status,
            commands::set_discord_presence_enabled,
            commands::get_skin_status,
            commands::fetch_skin_from_link,
            commands::inspect_skin_png,
            commands::apply_skin,
            commands::validate_link,
            commands::preview_link_install,
            commands::confirm_link_install,
            commands::search_content,
            commands::list_trending_modrinth,
            commands::list_install_history,
            commands::clear_install_history,
            commands::get_connectivity,
            commands::check_offline_readiness,
            commands::list_worlds,
            commands::backup_world,
            commands::launch_instance,
            commands::stop_instance,
            commands::is_instance_running,
            commands::get_account_state,
            commands::create_offline_profile,
            commands::list_offline_profiles,
            commands::activate_offline_profile,
            commands::delete_offline_profile,
            commands::switch_to_microsoft,
            commands::sign_in_with_microsoft,
            version_catalog::list_minecraft_versions,
            version_catalog::list_loader_versions,
            version_catalog::recommended_java,
            servers::list_servers,
            servers::list_server_software_versions,
            servers::create_server,
            servers::remove_server,
            servers::open_server_folder,
            servers::get_server_phase,
            servers::start_server,
            servers::stop_server,
            servers::send_server_command,
            server_content::search_server_content,
            server_content::list_server_content,
            server_content::install_server_content,
            server_content::remove_server_content,
            server_content::set_server_content_enabled,
            server_content::clear_server_resource_pack,
            server_content::set_custom_server_resource_pack,
            performance::performance_pack_info,
            performance::install_performance_pack,
            commands::set_curseforge_api_key,
            commands::has_curseforge_api_key,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Blocklight");
}
