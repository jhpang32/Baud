fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/baud.rc");
    println!("cargo:rerun-if-changed=assets/baud.ico");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();

    if target_os == "windows" {
        embed_resource::compile("assets/baud.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("failed to compile Windows icon resource");
    }

    if target_os == "macos" {
        embed_macos_info_plist();
    }
}

fn embed_macos_info_plist() {
    let out_dir = std::path::PathBuf::from(
        std::env::var_os("OUT_DIR").expect("OUT_DIR must be set by Cargo"),
    );
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_string());
    let plist_path = out_dir.join("Info.plist");
    // Deliberately omit `CFBundleIdentifier` here: `gpui_platform_macos` checks
    // `NSBundle::mainBundle().bundleIdentifier()` to guard `UNUserNotificationCenter`,
    // which aborts on macOS when the binary is not inside a real `.app` bundle.
    // Bundled `Baud.app` supplies the full `Info.plist` (including `CFBundleIdentifier`)
    // via `scripts/bundle_macos.sh`.
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>Baud</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>Baud</string>
    <key>CFBundleShortVersionString</key>
    <string>{version}</string>
    <key>CFBundleVersion</key>
    <string>{version}</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
</dict>
</plist>
"#
    );
    std::fs::write(&plist_path, plist).expect("failed to write embedded macOS Info.plist");

    // Embed Info.plist into the Mach-O `__TEXT,__info_plist` section of the `baud` binary so
    // unbundled runs (`cargo run`) display `Baud` instead of lowercase `baud` in the macOS menu bar.
    println!("cargo:rustc-link-arg-bin=baud=-sectcreate");
    println!("cargo:rustc-link-arg-bin=baud=__TEXT");
    println!("cargo:rustc-link-arg-bin=baud=__info_plist");
    println!("cargo:rustc-link-arg-bin=baud={}", plist_path.display());
}
