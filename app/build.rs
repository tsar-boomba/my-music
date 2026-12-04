fn main() {
    // Commands get allow-* permissions, so the server's page can be granted them
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "set_server",
            "set_theme",
            "player_send",
            "player_snapshot",
            "native_info",
        ]),
    ))
    .expect("tauri build failed");
}
