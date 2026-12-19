fn main() {
    // Commands get allow-* permissions, so the server's page can be granted them
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "set_server",
            "set_theme",
            "player_send",
            "player_snapshot",
            "player_queue",
            "player_queue_view",
            "native_info",
            "page_visible",
            "downloads_status",
            "downloads_pin",
            "downloads_originals",
            "downloaded_tracks",
            "cached_songs",
            "offline_data",
            "go_online",
            "go_offline",
            "current_server",
            "change_server",
            "server_unreachable",
            "page_timing",
            "use_new_web",
            "server_reachable",
            "network_changed",
            "cd_drives",
            "cd_disc",
            "cd_release",
            "cd_import",
            "cd_import_status",
            "cd_cancel",
            "cd_eject",
        ]),
    ))
    .expect("tauri build failed");
}
