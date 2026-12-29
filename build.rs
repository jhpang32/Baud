fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/baud.rc");
    println!("cargo:rerun-if-changed=assets/baud.ico");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();

    if target_os == "windows" {
        embed_windows_resources();
    }

    if target_os == "macos" {
        embed_macos_info_plist();
    }
}

fn embed_windows_resources() {
    let out_dir = std::path::PathBuf::from(
        std::env::var_os("OUT_DIR").expect("OUT_DIR must be set by Cargo"),
    );
    let manifest_dir = std::path::PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set by Cargo"),
    );
    let ico_path = manifest_dir.join("assets").join("baud.ico");
    let ico_escaped = ico_path.to_string_lossy().replace('\\', "\\\\");

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.2.0".to_string());
    let base_ver = version.split(['-', '+']).next().unwrap_or("0.2.0");
    let mut parts = base_ver
        .split('.')
        .map(|s| s.parse::<u16>().unwrap_or(0))
        .collect::<Vec<_>>();
    while parts.len() < 4 {
        parts.push(0);
    }
    let (v0, v1, v2, v3) = (parts[0], parts[1], parts[2], parts[3]);

    let rc_content = format!(
        r#"1 ICON "{ico_escaped}"

1 VERSIONINFO
FILEVERSION {v0},{v1},{v2},{v3}
PRODUCTVERSION {v0},{v1},{v2},{v3}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "jhpang32\0"
            VALUE "FileDescription", "Baud\0"
            VALUE "FileVersion", "{version}\0"
            VALUE "InternalName", "Baud\0"
            VALUE "LegalCopyright", "Apache-2.0\0"
            VALUE "OriginalFilename", "Baud.exe\0"
            VALUE "ProductName", "Baud\0"
            VALUE "ProductVersion", "{version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );

    let rc_path = out_dir.join("baud_win.rc");
    std::fs::write(&rc_path, rc_content).expect("failed to write generated Windows .rc file");
    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_optional()
        .expect("failed to compile Windows icon & version resource");
}

fn embed_macos_info_plist() {
    let out_dir = std::path::PathBuf::from(
        std::env::var_os("OUT_DIR").expect("OUT_DIR must be set by Cargo"),
    );
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.2.0".to_string());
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

    // Embed Info.plist into the Mach-O `__TEXT,__info_plist` section of the `Baud` binary so
    // unbundled runs (`cargo run`) display `Baud` in the macOS menu bar.
    println!("cargo:rustc-link-arg-bin=Baud=-sectcreate");
    println!("cargo:rustc-link-arg-bin=Baud=__TEXT");
    println!("cargo:rustc-link-arg-bin=Baud=__info_plist");
    println!("cargo:rustc-link-arg-bin=Baud={}", plist_path.display());
}
