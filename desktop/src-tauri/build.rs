#[path = "src/exchange_trust.rs"]
mod exchange_trust;

fn main() {
    println!("cargo:rerun-if-env-changed=QUBIC_EXCHANGE_FEED_URL");
    println!("cargo:rerun-if-changed=src/exchange-trust.json");
    println!("cargo:rerun-if-changed=src/exchange_trust.rs");
    let local =
        std::env::var("QUBIC_EXCHANGE_FEED_URL").is_ok_and(|url| url.starts_with("http://"));
    if std::env::var("PROFILE").as_deref() == Ok("release") && !local {
        exchange_trust::Trust::parse(include_bytes!("src/exchange-trust.json")).expect(
            "Check exchange-trust.json or run ./setup-desktop-signing.swift before packaging",
        );
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("native/security_dialog.m")
            .flag("-fobjc-arc")
            .compile("qubic_security_dialog");
        println!("cargo:rustc-link-lib=framework=AppKit");
    }
    cc::Build::new()
        .cpp(true)
        .opt_level(2)
        .flag_if_supported("-Wno-unused-function")
        .file("native/qubic.cpp")
        .flag_if_supported("-std=c++17")
        .compile("qubic_crypto");
    println!("cargo:rerun-if-changed=native");
    let commands = &[
        "check_desktop_update",
        "desktop_update",
        "cancel_desktop_update",
        "wallet_status",
        "wallet_open",
        "wallet_close",
        "wallet_disconnect",
        "wallet_sign",
        "wallet_cancel_sign",
        "wallet_screen",
        "wallet_generate_seed",
        "wallet_preview_seed",
        "wallet_check_password_strength",
        "wallet_pick_import_file",
        "wallet_connect",
        "wallet_lock",
        "wallet_remove_wallet",
        "wallet_show_wallet_file",
        "wallet_restore_wallet_file",
        "wallet_unlock",
        "wallet_change_password",
        "wallet_import_wallet",
        "wallet_create_wallet",
        "wallet_rename_profile",
        "wallet_select_account",
        "wallet_create_account",
        "wallet_rename_account",
        "wallet_remove_account",
        "wallet_backup_seed",
        "wallet_save_backup_copy",
    ];
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(commands)),
    )
    .expect("Tauri build");
}
