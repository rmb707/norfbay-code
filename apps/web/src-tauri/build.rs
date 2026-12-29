fn main() {
    let commands = tauri_build::AppManifest::new().commands(&[
        "set_native_zoom",
        "open_thread_window",
        "open_browser_window",
        "show_in_main_window",
        "start_file_drag",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(commands)).expect("could not prepare the desktop app")
}
