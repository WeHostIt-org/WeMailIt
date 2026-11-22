//! Tauri build script: validates `tauri.conf.json`, embeds icons and Windows resources.
//!
//! The app manifest lists the app's own commands, so Tauri generates an
//! `allow-<command>` permission for each and the webview may call only the ones a
//! capability grants (`capabilities/default.json`). Keep this list equal to
//! `commands::COMMANDS` (a test checks it).

fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&["engine_info", "startup_status"]),
    ))
    .expect("failed to run the Tauri build script");
    link_windows_resource_into_tests();
}

/// `tauri-build` links its Windows resource (which carries the application
/// manifest selecting Common Controls v6) into the binary only. Test executables
/// link Tauri too, and without that manifest Windows refuses to start them
/// (`STATUS_ENTRYPOINT_NOT_FOUND`: `TaskDialogIndirect` exists only in Common
/// Controls v6). Link the same compiled resource into the test executables.
fn link_windows_resource_into_tests() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Some(out_dir) = std::env::var_os("OUT_DIR") else {
        return;
    };
    let name = if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        "libresource.a"
    } else {
        "resource.lib"
    };
    let resource = std::path::Path::new(&out_dir).join(name);
    if resource.is_file() {
        // Integration tests (`tests/`): by path.
        println!("cargo:rustc-link-arg-tests={}", resource.display());
        // The library's unit tests have no link-argument directive of their own:
        // `src/lib.rs` links `resource` under `cfg(test)`, found here.
        println!(
            "cargo:rustc-link-search=native={}",
            std::path::Path::new(&out_dir).display()
        );
    }
}
