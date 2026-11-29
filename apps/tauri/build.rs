fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "availability_status",
            "set_availability",
            "mcp_client_configs",
            "install_mcp_client",
            "startup_error",
        ]),
    ))
    .expect("failed to build Tauri application");
}
