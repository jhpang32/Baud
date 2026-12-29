use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use flate2::Crc;
use flate2::read::{DeflateDecoder, GzDecoder};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

/// Current package version embedded at compile time.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// GitHub Releases API endpoint prefix for fetching optional release notes by tag.
const RELEASE_TAG_API_PREFIX: &str = "https://api.github.com/repos/jhpang32/Baud/releases/tags";

/// Public GitHub Releases page URL for manual download / release notes.
pub const RELEASES_PAGE_URL: &str = "https://github.com/jhpang32/Baud/releases";

/// Web redirect URL for the latest stable release (not subject to the 60 req/hr API rate limit).
const LATEST_RELEASE_REDIRECT_URL: &str = "https://github.com/jhpang32/Baud/releases/latest";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const METADATA_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const DOWNLOAD_CHUNK_BYTES: usize = 32 * 1024;
const PROGRESS_EMIT_MIN_BYTES: u64 = 64 * 1024;

/// Metadata for an available newer release matched to the current OS / CPU architecture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// Clean semver string without leading `v` (e.g. `"0.2.0"`).
    pub version: String,
    /// Original GitHub tag name (e.g. `"v0.2.0"`).
    pub tag_name: String,
    /// Release web page URL.
    pub html_url: String,
    /// Release notes body (Markdown).
    pub body: String,
    /// Platform-matched release archive asset name (e.g. `Baud-0.2.0-windows-x86_64.zip`).
    pub asset_name: String,
    /// Direct download URL for the matched release asset.
    pub asset_url: String,
    /// Advertised size in bytes of the matched asset.
    pub asset_size: u64,
    /// Optional `SHA256SUMS.txt` download URL for integrity verification.
    pub checksums_url: Option<String>,
}

/// Result of checking GitHub Releases against [`CURRENT_VERSION`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate { current: String, latest: String },
    UpdateAvailable(ReleaseInfo),
}

/// How the running Baud instance is laid out on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallTarget {
    /// Standalone single executable (`baud.exe` on Windows, `baud` on Linux / macOS CLI).
    SingleBinary(PathBuf),
    /// Native macOS application bundle (`.../Baud.app` containing `Contents/MacOS/baud`).
    MacAppBundle {
        app_dir: PathBuf,
        binary_path: PathBuf,
    },
}

impl InstallTarget {
    /// User-friendly display path of the target being replaced.
    pub fn display_path(&self) -> &Path {
        match self {
            Self::SingleBinary(path) => path,
            Self::MacAppBundle { app_dir, .. } => app_dir,
        }
    }
}

/// Incremental progress emitted on the updater background thread during download & install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateProgress {
    Downloading { downloaded: u64, total: Option<u64> },
    Verifying,
    Installing,
}

/// Completed in-place update ready to take effect on restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledUpdate {
    pub version: String,
    pub target: InstallTarget,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Expected archive suffix for the current platform's GitHub Release artifact.
pub fn platform_asset_suffix() -> Option<&'static str> {
    platform_asset_suffix_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn platform_asset_suffix_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("-macos-arm64.dmg"),
        ("macos", "x86_64") => Some("-macos-x86_64.dmg"),
        ("windows", "x86_64") => Some("-windows-x86_64.zip"),
        ("windows", "aarch64") => Some("-windows-arm64.zip"),
        ("linux", "x86_64") => Some("-linux-x86_64.tar.gz"),
        ("linux", "aarch64") => Some("-linux-arm64.tar.gz"),
        _ => None,
    }
}

fn build_http_client(timeout: Duration, no_proxy: bool) -> Result<reqwest::blocking::Client> {
    let mut builder = reqwest::blocking::Client::builder()
        .user_agent(format!("Baud/{CURRENT_VERSION}"))
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout);
    if no_proxy {
        builder = builder.no_proxy();
    }
    builder.build().context("failed to initialize HTTP client")
}

/// Resolve the live install target for the currently running Baud process.
pub fn current_install_target() -> Result<InstallTarget> {
    let raw_exe = std::env::current_exe().context("failed to determine current executable path")?;
    let exe = fs::canonicalize(&raw_exe).unwrap_or(raw_exe);
    Ok(detect_install_target_from_exe(&exe))
}

fn detect_install_target_from_exe(exe: &Path) -> InstallTarget {
    // Detect `<...>/<Name>.app/Contents/MacOS/<bin>` on macOS.
    if let Some(macos_dir) = exe.parent()
        && macos_dir.file_name().is_some_and(|n| n == "MacOS")
        && let Some(contents_dir) = macos_dir.parent()
        && contents_dir.file_name().is_some_and(|n| n == "Contents")
        && let Some(app_dir) = contents_dir.parent()
        && app_dir
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
    {
        return InstallTarget::MacAppBundle {
            app_dir: app_dir.to_path_buf(),
            binary_path: exe.to_path_buf(),
        };
    }
    InstallTarget::SingleBinary(exe.to_path_buf())
}

/// Remove leftover `.old` backup binary from a prior Windows self-update (safe no-op elsewhere).
pub fn cleanup_old_binary_on_startup() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    let backup = windows_old_backup_path(&exe);
    if !backup.is_file() {
        return;
    }
    if let Err(err) = fs::remove_file(&backup)
        && err.kind() == io::ErrorKind::PermissionDenied
    {
        // Right after self-update relaunch on Windows, the exiting previous process may still
        // hold the `.old` file handle briefly; retry off the startup thread.
        let _ = std::thread::Builder::new()
            .name("baud-old-cleanup".to_string())
            .spawn(move || {
                for _ in 0..15 {
                    std::thread::sleep(Duration::from_millis(200));
                    match fs::remove_file(&backup) {
                        Ok(()) => break,
                        Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                        Err(_) => {}
                    }
                }
            });
    }
}

fn validate_asset_filename(name: &str) -> Result<&str> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.chars().any(|c| c.is_control())
    {
        bail!("refusing unsafe release asset name '{name}'");
    }
    let mut comps = Path::new(name).components();
    match (comps.next(), comps.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(name),
        _ => bail!("refusing unsafe release asset name '{name}'"),
    }
}

fn windows_old_backup_path(exe: &Path) -> PathBuf {
    let mut name = exe
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("Baud.exe"));
    name.push(".old");
    exe.with_file_name(name)
}

fn build_no_redirect_http_client(
    timeout: Duration,
    no_proxy: bool,
) -> Result<reqwest::blocking::Client> {
    let mut builder = reqwest::blocking::Client::builder()
        .user_agent(format!("Baud/{CURRENT_VERSION}"))
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none());
    if no_proxy {
        builder = builder.no_proxy();
    }
    builder.build().context("failed to initialize HTTP client")
}

struct UpdaterEndpoints<'a> {
    latest_redirect_url: &'a str,
    api_tag_prefix: &'a str,
    releases_base_url: &'a str,
    no_proxy: bool,
}

impl UpdaterEndpoints<'static> {
    const GITHUB: Self = Self {
        latest_redirect_url: LATEST_RELEASE_REDIRECT_URL,
        api_tag_prefix: RELEASE_TAG_API_PREFIX,
        releases_base_url: RELEASES_PAGE_URL,
        no_proxy: false,
    };
}

/// Check GitHub Releases for a newer stable release than [`CURRENT_VERSION`].
///
/// Uses the `github.com/.../releases/latest` HTTP 302 redirect first so routine checks never hit
/// GitHub REST API's 60 req/hr unauthenticated IP rate limit (common on shared proxies / VPNs).
/// Only when a newer tag is detected does it optionally query the REST API for release notes,
/// falling back cleanly to deterministic release asset URLs if the API is rate-limited.
///
/// Must be called off the UI thread (blocking network I/O).
pub fn check_for_updates() -> Result<CheckOutcome> {
    let suffix = platform_asset_suffix().ok_or_else(|| {
        anyhow!(
            "Unsupported platform for automatic updates ({}/{})",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    check_for_updates_with(&UpdaterEndpoints::GITHUB, CURRENT_VERSION, suffix)
}

fn check_for_updates_with(
    endpoints: &UpdaterEndpoints<'_>,
    current_version: &str,
    suffix: &str,
) -> Result<CheckOutcome> {
    let no_redirect_client =
        build_no_redirect_http_client(METADATA_TIMEOUT, endpoints.no_proxy)?;
    let resp = no_redirect_client
        .head(endpoints.latest_redirect_url)
        .send()
        .context("failed to reach GitHub Releases")?;

    let status = resp.status();
    if !status.is_redirection() {
        if status == reqwest::StatusCode::NOT_FOUND {
            let current = Version::parse(current_version.trim_start_matches('v'))
                .map(|v| v.to_string())
                .unwrap_or_else(|_| current_version.to_owned());
            return Ok(CheckOutcome::UpToDate {
                current: current.clone(),
                latest: current,
            });
        }
        bail!("GitHub Releases returned unexpected HTTP {}", status.as_u16());
    }

    let location = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| anyhow!("GitHub Releases redirect missing Location header"))?;

    let tag_name = parse_tag_from_redirect_location(location).ok_or_else(|| {
        anyhow!("No published release found at GitHub Releases (redirected to {location})")
    })?;

    let current_ver = Version::parse(current_version.trim_start_matches('v'))
        .with_context(|| format!("invalid current version '{current_version}'"))?;
    let latest_ver = Version::parse(tag_name.trim_start_matches('v'))
        .with_context(|| format!("invalid release tag '{tag_name}'"))?;

    if latest_ver <= current_ver {
        return Ok(CheckOutcome::UpToDate {
            current: current_ver.to_string(),
            latest: latest_ver.to_string(),
        });
    }

    // Newer version detected: try REST API for full asset metadata & release notes,
    // and fall back cleanly to deterministic release download URLs if API is rate-limited.
    let client = build_http_client(METADATA_TIMEOUT, endpoints.no_proxy)?;
    let api_url = format!("{}/{tag_name}", endpoints.api_tag_prefix);
    if let Ok(api_resp) = client
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        && api_resp.status().is_success()
        && let Ok(release) = api_resp.json::<GithubRelease>()
        && let Ok(outcome) = evaluate_release(current_version, &release, suffix)
    {
        return Ok(outcome);
    }

    let mut fallback = build_fallback_release_info_with(
        endpoints.releases_base_url,
        &tag_name,
        &latest_ver.to_string(),
        suffix,
    );
    if let Ok(head_resp) = client.head(&fallback.asset_url).send() {
        if head_resp.status() == reqwest::StatusCode::NOT_FOUND {
            bail!(
                "Release {tag_name} does not contain an asset named '{}'",
                fallback.asset_name
            );
        }
        if head_resp.status().is_success()
            && let Some(len) = head_resp
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
        {
            fallback.asset_size = len;
        }
    }

    Ok(CheckOutcome::UpdateAvailable(fallback))
}

fn parse_tag_from_redirect_location(location: &str) -> Option<String> {
    let trimmed = location.trim().split(['?', '#']).next()?;
    let (_, tag) = trimmed.rsplit_once("/releases/tag/")?;
    let clean = tag.trim_matches('/');
    if clean.is_empty() {
        None
    } else {
        Some(clean.to_owned())
    }
}

fn build_fallback_release_info_with(
    releases_base_url: &str,
    tag_name: &str,
    version: &str,
    asset_suffix: &str,
) -> ReleaseInfo {
    let asset_name = format!("Baud-{version}{asset_suffix}");
    ReleaseInfo {
        version: version.to_owned(),
        tag_name: tag_name.to_owned(),
        html_url: format!("{releases_base_url}/tag/{tag_name}"),
        body: String::new(),
        asset_url: format!("{releases_base_url}/download/{tag_name}/{asset_name}"),
        asset_name,
        asset_size: 0,
        checksums_url: Some(format!(
            "{releases_base_url}/download/{tag_name}/SHA256SUMS.txt"
        )),
    }
}

fn evaluate_release(
    current_version: &str,
    release: &GithubRelease,
    asset_suffix: &str,
) -> Result<CheckOutcome> {
    let current_ver = Version::parse(current_version.trim_start_matches('v'))
        .with_context(|| format!("invalid current version '{current_version}'"))?;
    let latest_clean = release.tag_name.trim().trim_start_matches('v');
    let latest_ver = Version::parse(latest_clean)
        .with_context(|| format!("invalid release tag '{}'", release.tag_name))?;

    if latest_ver <= current_ver {
        return Ok(CheckOutcome::UpToDate {
            current: current_ver.to_string(),
            latest: latest_ver.to_string(),
        });
    }

    let asset = release
        .assets
        .iter()
        .find(|a| a.name.ends_with(asset_suffix))
        .ok_or_else(|| {
            anyhow!(
                "Release {} does not contain an asset matching '*{asset_suffix}'",
                release.tag_name
            )
        })?;

    let checksums_url = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .map(|a| a.browser_download_url.clone());

    let html_url = if release.html_url.trim().is_empty() {
        format!("{RELEASES_PAGE_URL}/tag/{}", release.tag_name)
    } else {
        release.html_url.clone()
    };

    Ok(CheckOutcome::UpdateAvailable(ReleaseInfo {
        version: latest_ver.to_string(),
        tag_name: release.tag_name.clone(),
        html_url,
        body: release.body.clone().unwrap_or_default(),
        asset_name: asset.name.clone(),
        asset_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
        checksums_url,
    }))
}

/// Parse an expected SHA-256 hex digest for `asset_name` from a `SHA256SUMS.txt` file.
pub fn parse_sha256sums(content: &str, asset_name: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let file = parts.next()?.trim_start_matches('*').trim_start_matches("./");
        if file == asset_name
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Download `release`, verify its SHA-256 checksum (when published), extract the updated binary
/// (or `.app` bundle on macOS), and atomically replace the running installation on disk.
///
/// Must be called off the UI thread (blocking network & disk I/O).
pub fn download_and_install_update<F>(
    release: &ReleaseInfo,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<InstalledUpdate>
where
    F: FnMut(UpdateProgress),
{
    let target = current_install_target()?;
    download_and_install_into(release, target, false, cancel, on_progress)
}

fn ensure_target_dir_writable(target: &InstallTarget, version: &str) -> Result<()> {
    let probe_dir = match target {
        InstallTarget::SingleBinary(exe) => exe
            .parent()
            .ok_or_else(|| anyhow!("cannot determine directory of {}", exe.display()))?,
        InstallTarget::MacAppBundle { app_dir, .. } => app_dir
            .parent()
            .ok_or_else(|| anyhow!("cannot determine parent directory of {}", app_dir.display()))?,
    };
    let probe = probe_dir.join(format!(".baud.writecheck.{}", std::process::id()));
    match File::create(&probe) {
        Ok(f) => {
            drop(f);
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(err) => {
            #[cfg(target_os = "linux")]
            if let InstallTarget::SingleBinary(exe) = target
                && exe.starts_with("/usr/")
            {
                let arch = match std::env::consts::ARCH {
                    "aarch64" => "arm64",
                    other => other,
                };
                bail!(
                    "Baud is installed in system directory ({}). Upgrade with the .deb package from GitHub Releases: sudo apt install ./Baud-{version}-linux-{arch}.deb",
                    exe.display()
                );
            }
            #[cfg(windows)]
            if let InstallTarget::SingleBinary(exe) = target {
                let arch = match std::env::consts::ARCH {
                    "aarch64" => "arm64",
                    other => other,
                };
                bail!(
                    "Cannot write to {} ({err}). If Baud was installed for All Users, run Baud-{version}-windows-{arch}-setup.exe from GitHub Releases to upgrade",
                    exe.parent().unwrap_or(probe_dir).display()
                );
            }
            let _ = version;
            bail!(
                "Cannot write to {} ({err}); download v{version} manually from GitHub Releases",
                probe_dir.display()
            );
        }
    }
}

fn download_and_install_into<F>(
    release: &ReleaseInfo,
    target: InstallTarget,
    no_proxy: bool,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<InstalledUpdate>
where
    F: FnMut(UpdateProgress),
{
    ensure_target_dir_writable(&target, &release.version)?;
    let staging_dir = TempDirGuard::new("baud-self-update")?;

    let client = build_http_client(DOWNLOAD_TIMEOUT, no_proxy)?;

    // 1. Fetch and parse SHA256SUMS.txt first (fail closed so we never install an unverified binary).
    let checksums_url = release.checksums_url.as_deref().ok_or_else(|| {
        anyhow!(
            "Release v{} does not provide SHA256SUMS.txt; refusing unverified self-update",
            release.version
        )
    })?;
    if cancel.load(Ordering::Relaxed) {
        bail!("Update cancelled");
    }
    let sums_resp = client
        .get(checksums_url)
        .send()
        .context("failed to download SHA256SUMS.txt")?;
    if !sums_resp.status().is_success() {
        bail!(
            "Failed to download SHA256SUMS.txt (HTTP {}); refusing unverified self-update",
            sums_resp.status().as_u16()
        );
    }
    let sums_text = sums_resp
        .text()
        .context("failed to read SHA256SUMS.txt")?;
    let expected_sha256 = parse_sha256sums(&sums_text, &release.asset_name).ok_or_else(|| {
        anyhow!(
            "SHA256SUMS.txt does not contain a valid checksum entry for {}",
            release.asset_name
        )
    })?;

    // 2. Stream-download the release archive to a temporary file while hashing SHA-256.
    if cancel.load(Ordering::Relaxed) {
        bail!("Update cancelled");
    }
    let safe_asset_name = validate_asset_filename(&release.asset_name)?;
    let archive_path = staging_dir.path().join(safe_asset_name);
    let mut resp = client
        .get(&release.asset_url)
        .send()
        .with_context(|| format!("failed to download {}", release.asset_name))?;
    if !resp.status().is_success() {
        bail!(
            "Failed to download {} (HTTP {})",
            release.asset_name,
            resp.status().as_u16()
        );
    }

    let total_bytes = resp
        .content_length()
        .or((release.asset_size > 0).then_some(release.asset_size));
    on_progress(UpdateProgress::Downloading {
        downloaded: 0,
        total: total_bytes,
    });

    let mut out_file = BufWriter::new(
        File::create(&archive_path)
            .with_context(|| format!("failed to create temp file {}", archive_path.display()))?,
    );
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
    let mut downloaded = 0u64;
    let mut last_reported = 0u64;

    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("Update cancelled");
        }
        let n = resp
            .read(&mut buf)
            .context("network error while downloading update")?;
        if n == 0 {
            break;
        }
        out_file
            .write_all(&buf[..n])
            .context("failed to write downloaded update archive")?;
        hasher.update(&buf[..n]);
        downloaded = downloaded.saturating_add(n as u64);
        if downloaded.saturating_sub(last_reported) >= PROGRESS_EMIT_MIN_BYTES {
            last_reported = downloaded;
            on_progress(UpdateProgress::Downloading {
                downloaded,
                total: total_bytes,
            });
        }
    }
    out_file.flush().context("failed to flush downloaded archive")?;
    drop(out_file);

    on_progress(UpdateProgress::Downloading {
        downloaded,
        total: total_bytes.or(Some(downloaded)),
    });

    // 3. Verify SHA-256 digest (mandatory).
    on_progress(UpdateProgress::Verifying);
    if cancel.load(Ordering::Relaxed) {
        bail!("Update cancelled");
    }
    let actual = hex_lower(&hasher.finalize());
    if actual != expected_sha256 {
        bail!(
            "SHA-256 checksum mismatch for {} (expected {}, got {})",
            release.asset_name,
            &expected_sha256[..12],
            &actual[..12]
        );
    }

    // 4. Extract & atomically replace the installed single binary (or macOS `.app` bundle).
    on_progress(UpdateProgress::Installing);
    if cancel.load(Ordering::Relaxed) {
        bail!("Update cancelled");
    }
    install_archive_into_target(&archive_path, &target, staging_dir.path())?;

    Ok(InstalledUpdate {
        version: release.version.clone(),
        target,
    })
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

fn install_archive_into_target(
    archive_path: &Path,
    target: &InstallTarget,
    work_dir: &Path,
) -> Result<()> {
    let name_lower = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if name_lower.ends_with(".zip") {
        let InstallTarget::SingleBinary(dest_exe) = target else {
            bail!("Unexpected .zip archive for app bundle target");
        };
        let extracted = work_dir.join("Baud.exe");
        extract_zip_entry(archive_path, "Baud.exe", &extracted)?;
        replace_single_binary_in_place(&extracted, dest_exe)?;
        return Ok(());
    }

    if name_lower.ends_with(".tar.gz") {
        let InstallTarget::SingleBinary(dest_exe) = target else {
            bail!("Unexpected .tar.gz archive for app bundle target");
        };
        let extracted = work_dir.join("baud");
        extract_targz_entry(archive_path, "baud", &extracted)?;
        replace_single_binary_in_place(&extracted, dest_exe)?;
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    if name_lower.ends_with(".dmg") {
        install_macos_dmg(archive_path, target, work_dir)?;
        return Ok(());
    }

    bail!("Unsupported update archive format: {}", archive_path.display())
}

/// Replace `dest_exe` in place using a same-directory staged copy + atomic rename.
///
/// On Windows, a running `.exe` cannot be overwritten directly, but NTFS permits renaming it
/// to `<exe>.old` and moving the new binary into its original path; `<exe>.old` is cleaned up
/// automatically on the next launch.
fn replace_single_binary_in_place(new_binary: &Path, dest_exe: &Path) -> Result<()> {
    let parent = dest_exe
        .parent()
        .ok_or_else(|| anyhow!("cannot determine directory of {}", dest_exe.display()))?;
    let pid = std::process::id();
    let staged_name = if cfg!(windows) {
        format!(".baud.update.{pid}.exe")
    } else {
        format!(".baud.update.{pid}")
    };
    let staged_path = parent.join(staged_name);

    fs::copy(new_binary, &staged_path).with_context(|| {
        format!(
            "cannot write updated binary into {} (check folder permissions)",
            parent.display()
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let perms = fs::Permissions::from_mode(0o755);
        fs::set_permissions(&staged_path, perms)
            .context("failed to set executable permissions on updated binary")?;
    }

    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("xattr").args(["-cr"]).arg(&staged_path).status();
    }

    #[cfg(windows)]
    {
        let old_backup = windows_old_backup_path(dest_exe);
        if old_backup.exists() {
            let _ = fs::remove_file(&old_backup);
        }
        if dest_exe.exists() {
            fs::rename(dest_exe, &old_backup).with_context(|| {
                let _ = fs::remove_file(&staged_path);
                format!(
                    "failed to move current binary aside ({} -> {})",
                    dest_exe.display(),
                    old_backup.display()
                )
            })?;
        }
        if let Err(err) = fs::rename(&staged_path, dest_exe) {
            // Roll back so the original binary is never lost.
            let _ = fs::rename(&old_backup, dest_exe);
            let _ = fs::remove_file(&staged_path);
            return Err(err).with_context(|| {
                format!("failed to move updated binary into {}", dest_exe.display())
            });
        }
    }

    #[cfg(not(windows))]
    {
        if let Err(err) = fs::rename(&staged_path, dest_exe) {
            let _ = fs::remove_file(&staged_path);
            return Err(err).with_context(|| {
                format!("failed to replace binary at {}", dest_exe.display())
            });
        }
    }

    Ok(())
}

#[cfg(target_os = "macos")]
fn install_macos_dmg(dmg_path: &Path, target: &InstallTarget, work_dir: &Path) -> Result<()> {
    let mount_dir = work_dir.join("dmg-mount");
    fs::create_dir_all(&mount_dir).context("failed to create temporary DMG mount point")?;

    let status = Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount_dir)
        .arg(dmg_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output()
        .context("failed to execute hdiutil attach")?;
    if !status.status.success() {
        let stderr = String::from_utf8_lossy(&status.stderr);
        bail!("hdiutil attach failed: {}", stderr.trim());
    }
    let _mount_guard = DmgMountGuard(mount_dir.clone());

    let src_app = mount_dir.join("Baud.app");
    if !src_app.is_dir() {
        bail!("Downloaded disk image does not contain Baud.app");
    }

    match target {
        InstallTarget::SingleBinary(dest_exe) => {
            let src_bin = src_app.join("Contents/MacOS/baud");
            if !src_bin.is_file() {
                bail!("Baud.app in DMG is missing Contents/MacOS/baud");
            }
            replace_single_binary_in_place(&src_bin, dest_exe)?;
        }
        InstallTarget::MacAppBundle { app_dir, .. } => {
            let parent = app_dir
                .parent()
                .ok_or_else(|| anyhow!("cannot determine parent directory of {}", app_dir.display()))?;
            let pid = std::process::id();
            let staged_app = parent.join(format!(".Baud.app.update.{pid}"));
            let backup_app = parent.join(format!(".Baud.app.old.{pid}"));
            let _ = fs::remove_dir_all(&staged_app);
            let _ = fs::remove_dir_all(&backup_app);

            let copy_out = Command::new("ditto")
                .arg(&src_app)
                .arg(&staged_app)
                .output()
                .context("failed to run ditto to stage Baud.app")?;
            if !copy_out.status.success() {
                let _ = fs::remove_dir_all(&staged_app);
                let stderr = String::from_utf8_lossy(&copy_out.stderr);
                bail!(
                    "Cannot copy Baud.app into {} (check folder permissions): {}",
                    parent.display(),
                    stderr.trim()
                );
            }

            // Clear any quarantine attributes so the updated app launches cleanly.
            let _ = Command::new("xattr").args(["-cr"]).arg(&staged_app).status();

            if app_dir.exists()
                && let Err(err) = fs::rename(app_dir, &backup_app)
            {
                let _ = fs::remove_dir_all(&staged_app);
                return Err(err).with_context(|| {
                    format!(
                        "cannot replace {} (check folder permissions)",
                        app_dir.display()
                    )
                });
            }

            if let Err(err) = fs::rename(&staged_app, app_dir) {
                let _ = fs::rename(&backup_app, app_dir);
                let _ = fs::remove_dir_all(&staged_app);
                return Err(err)
                    .with_context(|| format!("failed to install updated {}", app_dir.display()));
            }

            let _ = fs::remove_dir_all(&backup_app);
        }
    }

    Ok(())
}

#[cfg(target_os = "macos")]
struct DmgMountGuard(PathBuf);

#[cfg(target_os = "macos")]
impl Drop for DmgMountGuard {
    fn drop(&mut self) {
        let _ = Command::new("hdiutil")
            .args(["detach", "-force"])
            .arg(&self.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// Spawn the newly installed Baud binary / `.app` bundle so the caller can quit cleanly.
pub fn relaunch_installed_update(target: &InstallTarget) -> Result<()> {
    match target {
        #[cfg(target_os = "macos")]
        InstallTarget::MacAppBundle { app_dir, .. } => {
            Command::new("open")
                .arg("-n")
                .arg(app_dir)
                .spawn()
                .with_context(|| format!("failed to relaunch {}", app_dir.display()))?;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        InstallTarget::MacAppBundle { binary_path, .. } => {
            Command::new(binary_path)
                .spawn()
                .with_context(|| format!("failed to relaunch {}", binary_path.display()))?;
            Ok(())
        }
        InstallTarget::SingleBinary(exe) => {
            Command::new(exe)
                .spawn()
                .with_context(|| format!("failed to relaunch {}", exe.display()))?;
            Ok(())
        }
    }
}

/// Validate that an external URL is strictly a safe `https://` URL before handing it to the OS.
fn validate_external_https_url(url: &str) -> Result<()> {
    let Some(rest) = url.strip_prefix("https://") else {
        bail!("refusing to open non-HTTPS URL");
    };
    if rest.is_empty() || url.len() > 2048 {
        bail!("invalid external URL length");
    }
    if !rest.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric()) {
        bail!("invalid external URL host");
    }
    if url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '"' || c == '\'' || c == '\\')
    {
        bail!("external URL contains disallowed characters");
    }
    Ok(())
}

/// Open an external HTTPS URL (such as the GitHub Release page) in the user's default browser.
pub fn open_url_in_browser(url: &str) -> Result<()> {
    validate_external_https_url(url)?;

    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(url)
            .spawn()
            .context("failed to open URL in browser")?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        // Avoid `cmd /C start` (which interprets `&`, `|`, `^`, `%` and flashes a console window).
        // `rundll32.exe url.dll,FileProtocolHandler <url>` delegates directly to ShellExecute without cmd.exe.
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .context("failed to open URL in browser")?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(url)
            .spawn()
            .context("failed to open URL in browser")?;
        Ok(())
    }
}

/// Safety bounds for archive extraction so malformed headers can never trigger OOM or zip-bombs.
const MAX_ZIP_CD_BYTES: usize = 16 * 1024 * 1024;
const MAX_ARCHIVE_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TAR_LONG_NAME_BYTES: u64 = 64 * 1024;

/// Extract a single file matching `target_filename` (by basename, case-insensitive) from a `.zip`
/// archive (supports Stored method 0 and Deflate method 8) and verify its CRC-32 & size.
fn extract_zip_entry(zip_path: &Path, target_filename: &str, dest_path: &Path) -> Result<()> {
    let mut file = File::open(zip_path)
        .with_context(|| format!("failed to open zip archive {}", zip_path.display()))?;
    let file_len = file.metadata()?.len();
    if file_len < 22 {
        bail!("invalid zip archive (too small)");
    }

    // Locate End of Central Directory (EOCD) signature `PK\x05\x06` in the last 64 KiB + 22 bytes,
    // verifying its `comment_len` matches the exact end of the file to avoid false payload matches.
    let tail_len = file_len.min(65_557) as usize;
    file.seek(SeekFrom::End(-(tail_len as i64)))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)?;

    let eocd_rel = (0..=tail_len - 22)
        .rev()
        .find(|&i| {
            if tail[i..i + 4] != [0x50, 0x4B, 0x05, 0x06] {
                return false;
            }
            let comment_len = u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as usize;
            i + 22 + comment_len == tail_len
        })
        .ok_or_else(|| anyhow!("invalid zip archive (missing EOCD record)"))?;

    let cd_entries = u16::from_le_bytes([tail[eocd_rel + 10], tail[eocd_rel + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        tail[eocd_rel + 12],
        tail[eocd_rel + 13],
        tail[eocd_rel + 14],
        tail[eocd_rel + 15],
    ]) as usize;
    let cd_offset = u32::from_le_bytes([
        tail[eocd_rel + 16],
        tail[eocd_rel + 17],
        tail[eocd_rel + 18],
        tail[eocd_rel + 19],
    ]) as u64;

    if cd_size > MAX_ZIP_CD_BYTES
        || cd_offset
            .checked_add(cd_size as u64)
            .is_none_or(|end| end > file_len)
    {
        bail!("corrupt zip central directory bounds");
    }

    file.seek(SeekFrom::Start(cd_offset))?;
    let mut cd = vec![0u8; cd_size];
    file.read_exact(&mut cd)?;

    let mut pos = 0usize;
    let mut found = None;
    for _ in 0..cd_entries {
        if pos + 46 > cd.len() || cd[pos..pos + 4] != [0x50, 0x4B, 0x01, 0x02] {
            bail!("corrupt zip central directory");
        }
        let method = u16::from_le_bytes([cd[pos + 10], cd[pos + 11]]);
        let expected_crc = u32::from_le_bytes([
            cd[pos + 16],
            cd[pos + 17],
            cd[pos + 18],
            cd[pos + 19],
        ]);
        let comp_size = u32::from_le_bytes([
            cd[pos + 20],
            cd[pos + 21],
            cd[pos + 22],
            cd[pos + 23],
        ]) as u64;
        let uncomp_size = u32::from_le_bytes([
            cd[pos + 24],
            cd[pos + 25],
            cd[pos + 26],
            cd[pos + 27],
        ]) as u64;
        let name_len = u16::from_le_bytes([cd[pos + 28], cd[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd[pos + 30], cd[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd[pos + 32], cd[pos + 33]]) as usize;
        let local_offset = u32::from_le_bytes([
            cd[pos + 42],
            cd[pos + 43],
            cd[pos + 44],
            cd[pos + 45],
        ]) as u64;

        let name_end = pos + 46 + name_len;
        if name_end + extra_len + comment_len > cd.len() {
            bail!("truncated zip central directory entry");
        }
        let name = String::from_utf8_lossy(&cd[pos + 46..name_end]);
        let basename = name.rsplit(['/', '\\']).next().unwrap_or("");
        if basename.eq_ignore_ascii_case(target_filename) {
            found = Some((method, expected_crc, comp_size, uncomp_size, local_offset));
            break;
        }
        pos = name_end + extra_len + comment_len;
    }

    let (method, expected_crc, comp_size, uncomp_size, local_offset) = found
        .ok_or_else(|| anyhow!("zip archive does not contain '{target_filename}'"))?;

    file.seek(SeekFrom::Start(local_offset))?;
    let mut lfh = [0u8; 30];
    file.read_exact(&mut lfh)?;
    if lfh[0..4] != [0x50, 0x4B, 0x03, 0x04] {
        bail!("invalid zip local file header");
    }
    let lfh_name_len = u16::from_le_bytes([lfh[26], lfh[27]]) as i64;
    let lfh_extra_len = u16::from_le_bytes([lfh[28], lfh[29]]) as i64;
    file.seek(SeekFrom::Current(lfh_name_len + lfh_extra_len))?;

    if uncomp_size > MAX_ARCHIVE_ENTRY_BYTES {
        bail!("zip entry '{target_filename}' exceeds maximum allowed size ({uncomp_size} bytes)");
    }

    let limited = file.take(comp_size);
    let mut out = BufWriter::new(
        File::create(dest_path)
            .with_context(|| format!("failed to create {}", dest_path.display()))?,
    );
    let (written, actual_crc) = match method {
        0 => copy_with_crc32(limited.take(uncomp_size.saturating_add(1)), &mut out)?,
        8 => copy_with_crc32(
            DeflateDecoder::new(limited).take(uncomp_size.saturating_add(1)),
            &mut out,
        )?,
        other => bail!("unsupported zip compression method {other}"),
    };
    out.flush()?;

    if written != uncomp_size {
        bail!(
            "zip entry '{target_filename}' size mismatch (expected {uncomp_size}, got {written})"
        );
    }
    if actual_crc != expected_crc {
        bail!(
            "zip entry '{target_filename}' CRC-32 mismatch (expected {expected_crc:#010x}, got {actual_crc:#010x})"
        );
    }

    Ok(())
}

fn copy_with_crc32<R: Read, W: Write>(mut reader: R, writer: &mut W) -> io::Result<(u64, u32)> {
    let mut crc = Crc::new();
    let mut buf = [0u8; 32 * 1024];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        crc.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Ok((total, crc.sum()))
}

/// Extract a single regular file matching `target_filename` (by basename) from a `.tar.gz` archive.
fn extract_targz_entry(targz_path: &Path, target_filename: &str, dest_path: &Path) -> Result<()> {
    let file = File::open(targz_path)
        .with_context(|| format!("failed to open tar.gz archive {}", targz_path.display()))?;
    let mut gz = GzDecoder::new(BufReader::new(file));

    let mut header = [0u8; 512];
    let mut next_long_name: Option<String> = None;

    loop {
        if !read_exact_or_eof(&mut gz, &mut header)? {
            break;
        }
        if header.iter().all(|&b| b == 0) {
            break;
        }

        let size = parse_tar_size(&header[124..136])
            .context("invalid size field in tar header")?;
        let typeflag = header[156];
        let padded_remainder = ((512 - (size % 512)) % 512) as usize;

        // Handle GNU LongLink ('L') and POSIX PAX ('x') extended filename headers cleanly.
        if typeflag == b'L' || typeflag == b'x' {
            if size > MAX_TAR_LONG_NAME_BYTES {
                bail!("tar extended filename header too large ({size} bytes)");
            }
            let mut raw_data = vec![0u8; size as usize];
            gz.read_exact(&mut raw_data)?;
            skip_bytes(&mut gz, padded_remainder as u64)?;
            if typeflag == b'L' {
                let name = String::from_utf8_lossy(&raw_data)
                    .trim_end_matches('\0')
                    .to_owned();
                if !name.is_empty() {
                    next_long_name = Some(name);
                }
            } else if let Some(pax_path) = parse_pax_path(&raw_data) {
                next_long_name = Some(pax_path);
            }
            continue;
        }

        let full_name = if let Some(long_name) = next_long_name.take() {
            long_name
        } else {
            let name = tar_cstr(&header[0..100]);
            let prefix = tar_cstr(&header[345..500]);
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };

        let is_regular = typeflag == b'0' || typeflag == 0;
        let basename = full_name.rsplit('/').next().unwrap_or("");
        if is_regular && basename.eq_ignore_ascii_case(target_filename) {
            if size > MAX_ARCHIVE_ENTRY_BYTES {
                bail!("tar entry '{full_name}' exceeds maximum allowed size ({size} bytes)");
            }
            let mut out = BufWriter::new(
                File::create(dest_path)
                    .with_context(|| format!("failed to create {}", dest_path.display()))?,
            );
            let copied = io::copy(&mut (&mut gz).take(size), &mut out)?;
            out.flush()?;
            if copied != size {
                bail!("truncated tar entry '{full_name}'");
            }
            return Ok(());
        }

        let skip_len = size
            .checked_add(padded_remainder as u64)
            .ok_or_else(|| anyhow!("tar entry size overflow ({size})"))?;
        skip_bytes(&mut gz, skip_len)?;
    }

    bail!("tar.gz archive does not contain '{target_filename}'")
}

/// Extract the `path` value from a POSIX PAX (`'x'`) extended header payload.
fn parse_pax_path(data: &[u8]) -> Option<String> {
    let mut cursor = 0usize;
    while cursor < data.len() {
        let rest = &data[cursor..];
        let sp = rest.iter().position(|&b| b == b' ')?;
        let rec_len: usize = std::str::from_utf8(&rest[..sp]).ok()?.parse().ok()?;
        if rec_len <= sp + 1 {
            return None;
        }
        let end = cursor.checked_add(rec_len)?;
        if end > data.len() {
            return None;
        }
        let body = &data[cursor + sp + 1..end];
        let body = body.strip_suffix(b"\n").unwrap_or(body);
        if let Some(val) = body.strip_prefix(b"path=") {
            let path = String::from_utf8_lossy(val).into_owned();
            if !path.is_empty() {
                return Some(path);
            }
        }
        cursor = end;
    }
    None
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = reader.read(&mut buf[filled..])?;
        if n == 0 {
            if filled == 0 {
                return Ok(false);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated tar header",
            ));
        }
        filled += n;
    }
    Ok(true)
}

fn skip_bytes<R: Read>(reader: &mut R, mut count: u64) -> io::Result<()> {
    let mut sink = [0u8; 8192];
    while count > 0 {
        let want = (count as usize).min(sink.len());
        let n = reader.read(&mut sink[..want])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "unexpected EOF skipping tar data",
            ));
        }
        count -= n as u64;
    }
    Ok(())
}

fn tar_cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn parse_tar_size(field: &[u8]) -> Result<u64> {
    // Support GNU base-256 binary sizes (high bit set) as well as standard POSIX octal.
    if field.first().is_some_and(|&b| b & 0x80 != 0) {
        let mut val = u64::from(field[0] & 0x7F);
        for &b in &field[1..] {
            if val > (u64::MAX >> 8) {
                bail!("tar base-256 size overflow");
            }
            val = (val << 8) | u64::from(b);
        }
        return Ok(val);
    }
    let s = tar_cstr(field);
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(trimmed, 8).with_context(|| format!("invalid octal tar size '{trimmed}'"))
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir)
            .with_context(|| format!("failed to create temp dir {}", dir.display()))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::{DeflateEncoder, GzEncoder};

    fn sample_release(tag: &str) -> GithubRelease {
        GithubRelease {
            tag_name: tag.to_owned(),
            html_url: format!("{RELEASES_PAGE_URL}/tag/{tag}"),
            body: Some("## What's Changed\n- Fast serial updates".to_owned()),
            assets: vec![
                GithubAsset {
                    name: format!("Baud-{}-macos-arm64.dmg", tag.trim_start_matches('v')),
                    browser_download_url: "https://example.invalid/macos-arm64.dmg".to_owned(),
                    size: 9_500_000,
                },
                GithubAsset {
                    name: format!("Baud-{}-windows-x86_64.zip", tag.trim_start_matches('v')),
                    browser_download_url: "https://example.invalid/windows-x86_64.zip".to_owned(),
                    size: 10_400_000,
                },
                GithubAsset {
                    name: format!("Baud-{}-linux-x86_64.tar.gz", tag.trim_start_matches('v')),
                    browser_download_url: "https://example.invalid/linux-x86_64.tar.gz".to_owned(),
                    size: 16_100_000,
                },
                GithubAsset {
                    name: "SHA256SUMS.txt".to_owned(),
                    browser_download_url: "https://example.invalid/SHA256SUMS.txt".to_owned(),
                    size: 380,
                },
            ],
        }
    }

    #[test]
    fn evaluates_semver_and_matches_platform_assets() {
        let rel = sample_release("v0.2.0");
        let out = evaluate_release("0.1.0", &rel, "-windows-x86_64.zip").expect("evaluate");
        match out {
            CheckOutcome::UpdateAvailable(info) => {
                assert_eq!(info.version, "0.2.0");
                assert_eq!(info.tag_name, "v0.2.0");
                assert_eq!(info.asset_name, "Baud-0.2.0-windows-x86_64.zip");
                assert_eq!(
                    info.checksums_url.as_deref(),
                    Some("https://example.invalid/SHA256SUMS.txt")
                );
            }
            other => panic!("expected UpdateAvailable, got {other:?}"),
        }

        let same = evaluate_release("0.2.0", &rel, "-macos-arm64.dmg").expect("evaluate same");
        assert!(matches!(same, CheckOutcome::UpToDate { .. }));

        let newer_local =
            evaluate_release("0.3.0", &rel, "-linux-x86_64.tar.gz").expect("evaluate newer local");
        assert!(matches!(newer_local, CheckOutcome::UpToDate { .. }));

        assert_eq!(
            platform_asset_suffix_for("macos", "aarch64"),
            Some("-macos-arm64.dmg")
        );
        assert_eq!(
            platform_asset_suffix_for("macos", "x86_64"),
            Some("-macos-x86_64.dmg")
        );
        assert_eq!(
            platform_asset_suffix_for("windows", "x86_64"),
            Some("-windows-x86_64.zip")
        );
        assert_eq!(
            platform_asset_suffix_for("windows", "aarch64"),
            Some("-windows-arm64.zip")
        );
        assert_eq!(
            platform_asset_suffix_for("linux", "x86_64"),
            Some("-linux-x86_64.tar.gz")
        );
        assert_eq!(
            platform_asset_suffix_for("linux", "aarch64"),
            Some("-linux-arm64.tar.gz")
        );
        assert_eq!(platform_asset_suffix_for("freebsd", "x86_64"), None);
    }

    #[test]
    fn parses_latest_release_redirect_and_builds_rate_limit_free_fallback() {
        assert_eq!(
            parse_tag_from_redirect_location(
                "https://github.com/jhpang32/Baud/releases/tag/v0.2.0"
            )
            .as_deref(),
            Some("v0.2.0")
        );
        assert_eq!(
            parse_tag_from_redirect_location(
                "https://github.com/jhpang32/Baud/releases/tag/v0.2.0?foo=bar"
            )
            .as_deref(),
            Some("v0.2.0")
        );
        assert_eq!(
            parse_tag_from_redirect_location("https://github.com/jhpang32/Baud/releases"),
            None
        );

        let fb = build_fallback_release_info_with(
            RELEASES_PAGE_URL,
            "v0.2.0",
            "0.2.0",
            "-macos-arm64.dmg",
        );
        assert_eq!(fb.asset_name, "Baud-0.2.0-macos-arm64.dmg");
        assert_eq!(
            fb.asset_url,
            "https://github.com/jhpang32/Baud/releases/download/v0.2.0/Baud-0.2.0-macos-arm64.dmg"
        );
        assert_eq!(
            fb.checksums_url.as_deref(),
            Some("https://github.com/jhpang32/Baud/releases/download/v0.2.0/SHA256SUMS.txt")
        );
    }

    #[test]
    fn parses_sha256sums_lines_accurately() {
        let hash_win = "72def5f375179395352d22520457034cc8d2a757c044284ecc566a7b4877ac23";
        let hash_mac = "d451e40748d9d918a28923ca7dc0ded2fc853ee95c2b15e8e5358e8824350ea1";
        let content = format!(
            "{hash_win}  Baud-0.1.0-windows-x86_64.zip\n\
             {} *./Baud-0.1.0-macos-arm64.dmg\n",
            hash_mac.to_ascii_uppercase()
        );
        assert_eq!(
            parse_sha256sums(&content, "Baud-0.1.0-windows-x86_64.zip").as_deref(),
            Some(hash_win)
        );
        assert_eq!(
            parse_sha256sums(&content, "Baud-0.1.0-macos-arm64.dmg").as_deref(),
            Some(hash_mac)
        );
        assert_eq!(parse_sha256sums(&content, "missing.tar.gz"), None);
    }

    #[test]
    fn detects_macos_app_bundle_vs_single_binary() {
        let bundle_exe = Path::new("/Applications/Baud.app/Contents/MacOS/baud");
        assert_eq!(
            detect_install_target_from_exe(bundle_exe),
            InstallTarget::MacAppBundle {
                app_dir: PathBuf::from("/Applications/Baud.app"),
                binary_path: bundle_exe.to_path_buf(),
            }
        );

        let cli_exe = Path::new("/usr/local/bin/baud");
        assert_eq!(
            detect_install_target_from_exe(cli_exe),
            InstallTarget::SingleBinary(cli_exe.to_path_buf())
        );
    }

    fn build_minimal_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();

        for &(name, data, deflate) in entries {
            let local_offset = out.len() as u32;
            let mut crc = Crc::new();
            crc.update(data);
            let crc32 = crc.sum();

            let (method, payload): (u16, Vec<u8>) = if deflate {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                enc.write_all(data).unwrap();
                (8, enc.finish().unwrap())
            } else {
                (0, data.to_vec())
            };

            let name_bytes = name.as_bytes();
            // Local file header
            out.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes()); // mod time/date
            out.extend_from_slice(&crc32.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&payload);

            // Central directory header
            cd.extend_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
            cd.extend_from_slice(&20u16.to_le_bytes()); // version made by
            cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
            cd.extend_from_slice(&0u16.to_le_bytes()); // flags
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes()); // mod time/date
            cd.extend_from_slice(&crc32.to_le_bytes());
            cd.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // extra
            cd.extend_from_slice(&0u16.to_le_bytes()); // comment
            cd.extend_from_slice(&0u16.to_le_bytes()); // disk start
            cd.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            cd.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }

        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);

        // End of central directory
        out.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn extracts_deflated_and_stored_zip_entries_with_crc_verification() {
        let dir = TempDirGuard::new("baud-zip-test").unwrap();
        let expected = b"MZ\x90\x00fake-baud-windows-exe-payload-1234567890".repeat(64);
        let zip_bytes = build_minimal_zip(&[
            ("Baud-0.2.0-windows-x86_64/README.md", b"# Baud", true),
            ("Baud-0.2.0-windows-x86_64/baud.exe", &expected, true),
        ]);
        let zip_path = dir.path().join("release.zip");
        let out_path = dir.path().join("baud.exe");
        fs::write(&zip_path, zip_bytes).unwrap();

        extract_zip_entry(&zip_path, "baud.exe", &out_path).unwrap();
        assert_eq!(fs::read(&out_path).unwrap(), expected);

        // Stored (uncompressed) entry should also extract cleanly.
        let stored_zip = build_minimal_zip(&[("baud.exe", b"STORED_EXE", false)]);
        let stored_path = dir.path().join("stored.zip");
        let stored_out = dir.path().join("stored.exe");
        fs::write(&stored_path, stored_zip).unwrap();
        extract_zip_entry(&stored_path, "baud.exe", &stored_out).unwrap();
        assert_eq!(fs::read(&stored_out).unwrap(), b"STORED_EXE");
    }

    fn write_tar_entry(out: &mut Vec<u8>, name: &str, data: &[u8]) {
        let mut hdr = [0u8; 512];
        hdr[..name.len()].copy_from_slice(name.as_bytes());
        let mode = b"0000755\0";
        hdr[100..108].copy_from_slice(mode);
        let size_oct = format!("{:011o}\0", data.len());
        hdr[124..136].copy_from_slice(size_oct.as_bytes());
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        // Checksum field filled with spaces during computation
        hdr[148..156].fill(b' ');
        let sum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
        let chk = format!("{sum:06o}\0 ");
        hdr[148..156].copy_from_slice(chk.as_bytes());

        out.extend_from_slice(&hdr);
        out.extend_from_slice(data);
        let pad = (512 - (data.len() % 512)) % 512;
        out.resize(out.len() + pad, 0);
    }

    #[test]
    fn extracts_linux_binary_from_targz_archive() {
        let dir = TempDirGuard::new("baud-targz-test").unwrap();
        let expected = b"\x7fELF-fake-baud-linux-binary-payload".repeat(100);
        let mut tar = Vec::new();
        write_tar_entry(&mut tar, "Baud-0.2.0-linux-x86_64/LICENSE", b"Apache-2.0");
        write_tar_entry(&mut tar, "Baud-0.2.0-linux-x86_64/baud", &expected);
        tar.resize(tar.len() + 1024, 0);

        let targz_path = dir.path().join("release.tar.gz");
        let mut gz = GzEncoder::new(File::create(&targz_path).unwrap(), Compression::default());
        gz.write_all(&tar).unwrap();
        gz.finish().unwrap();

        let out_path = dir.path().join("baud");
        extract_targz_entry(&targz_path, "baud", &out_path).unwrap();
        assert_eq!(fs::read(&out_path).unwrap(), expected);
    }

    #[test]
    fn replaces_single_binary_atomically_in_place() {
        let dir = TempDirGuard::new("baud-replace-test").unwrap();
        let dest = dir.path().join("baud");
        let staged_src = dir.path().join("new_baud");
        fs::write(&dest, b"OLD_VERSION").unwrap();
        fs::write(&staged_src, b"NEW_VERSION_0_2_0").unwrap();

        replace_single_binary_in_place(&staged_src, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"NEW_VERSION_0_2_0");
    }

    struct MockHttpServer {
        base_url: String,
        stop: std::sync::Arc<AtomicBool>,
        api_hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl MockHttpServer {
        fn start(
            latest_tag: &'static str,
            asset_name: String,
            asset_bytes: Vec<u8>,
            checksums_body: String,
            api_status: u16,
            slow_chunks: bool,
        ) -> Self {
            use std::net::TcpListener;
            use std::sync::Arc;
            use std::sync::atomic::AtomicUsize;

            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock http");
            let addr = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();

            let base_url = format!("http://{addr}");
            let stop = Arc::new(AtomicBool::new(false));
            let api_hits = Arc::new(AtomicUsize::new(0));

            let stop_bg = Arc::clone(&stop);
            let api_hits_bg = Arc::clone(&api_hits);
            let base_bg = base_url.clone();

            let handle = std::thread::spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    };
                    // Accepted sockets inherit non-blocking mode from `listener` on Windows/BSD;
                    // switch back to blocking before reading the HTTP request so Winsock does not
                    // immediately return `WouldBlock` and abort the connection (os error 10053).
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    let mut req_bytes = Vec::with_capacity(512);
                    let mut chunk = [0u8; 1024];
                    loop {
                        match stream.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(n) => {
                                req_bytes.extend_from_slice(&chunk[..n]);
                                if req_bytes.windows(4).any(|w| w == b"\r\n\r\n")
                                    || req_bytes.len() >= 8192
                                {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    if req_bytes.is_empty() {
                        continue;
                    }
                    let req = String::from_utf8_lossy(&req_bytes);
                    let mut first_line = req.lines().next().unwrap_or("").split_whitespace();
                    let method = first_line.next().unwrap_or("");
                    let path = first_line.next().unwrap_or("");

                    let asset_path = format!("/releases/download/{latest_tag}/{asset_name}");
                    let sums_path = format!("/releases/download/{latest_tag}/SHA256SUMS.txt");

                    if path == "/releases/latest" {
                        let loc = format!("{base_bg}/releases/tag/{latest_tag}");
                        let resp = format!(
                            "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else if path.starts_with("/api/tags/") {
                        api_hits_bg.fetch_add(1, Ordering::Relaxed);
                        let status_line = match api_status {
                            403 => "403 Forbidden",
                            429 => "429 Too Many Requests",
                            _ => "404 Not Found",
                        };
                        let body = r#"{"message":"API rate limit exceeded"}"#;
                        let resp = format!(
                            "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else if path == sums_path {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{checksums_body}",
                            checksums_body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else if path == asset_path {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            asset_bytes.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        if method != "HEAD" {
                            if slow_chunks {
                                for chunk in asset_bytes.chunks(16 * 1024) {
                                    if stop_bg.load(Ordering::Relaxed)
                                        || stream.write_all(chunk).is_err()
                                    {
                                        break;
                                    }
                                    let _ = stream.flush();
                                    std::thread::sleep(Duration::from_millis(15));
                                }
                            } else {
                                let _ = stream.write_all(&asset_bytes);
                            }
                        }
                    } else {
                        let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    let _ = stream.flush();
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                }
            });

            Self {
                base_url,
                stop,
                api_hits,
                handle: Some(handle),
            }
        }

        fn endpoints(&self) -> (String, String, String) {
            (
                format!("{}/releases/latest", self.base_url),
                format!("{}/api/tags", self.base_url),
                format!("{}/releases", self.base_url),
            )
        }
    }

    impl Drop for MockHttpServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn build_sample_targz(binary_payload: &[u8]) -> Vec<u8> {
        let mut tar = Vec::new();
        write_tar_entry(&mut tar, "Baud-0.2.0-linux-x86_64/LICENSE", b"Apache-2.0");
        write_tar_entry(&mut tar, "Baud-0.2.0-linux-x86_64/baud", binary_payload);
        tar.resize(tar.len() + 1024, 0);
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn e2e_mock_http_redirect_api_403_fallback_sha256_and_atomic_replace() {
        let new_bin = b"\x7fELF-baud-v0.2.0-updated-binary-content".repeat(256);
        let archive = build_sample_targz(&new_bin);
        let sha = hex_lower(&Sha256::digest(&archive));
        let asset_name = "Baud-0.2.0-linux-x86_64.tar.gz".to_owned();
        let sums = format!("{sha}  {asset_name}\n");

        let server = MockHttpServer::start("v0.2.0", asset_name.clone(), archive.clone(), sums, 403, false);
        let (latest_url, api_prefix, releases_base) = server.endpoints();
        let endpoints = UpdaterEndpoints {
            latest_redirect_url: &latest_url,
            api_tag_prefix: &api_prefix,
            releases_base_url: &releases_base,
            no_proxy: true,
        };

        let outcome = check_for_updates_with(&endpoints, "0.1.0", "-linux-x86_64.tar.gz")
            .expect("check succeeds despite API 403 rate limit");
        let release = match outcome {
            CheckOutcome::UpdateAvailable(info) => info,
            other => panic!("expected UpdateAvailable, got {other:?}"),
        };
        assert_eq!(release.version, "0.2.0");
        assert_eq!(release.asset_name, asset_name);
        assert_eq!(release.asset_size, archive.len() as u64);

        let dir = TempDirGuard::new("baud-e2e-update").unwrap();
        let dest_exe = dir.path().join("baud");
        fs::write(&dest_exe, b"OLD_0_1_0_BINARY").unwrap();

        let cancel = AtomicBool::new(false);
        let mut saw_downloading = false;
        let mut saw_verifying = false;
        let mut saw_installing = false;
        let installed = download_and_install_into(
            &release,
            InstallTarget::SingleBinary(dest_exe.clone()),
            true,
            &cancel,
            |prog| match prog {
                UpdateProgress::Downloading { .. } => saw_downloading = true,
                UpdateProgress::Verifying => saw_verifying = true,
                UpdateProgress::Installing => saw_installing = true,
            },
        )
        .expect("download, verify, extract, and atomic replace should succeed");

        assert_eq!(installed.version, "0.2.0");
        assert!(saw_downloading && saw_verifying && saw_installing);
        assert_eq!(fs::read(&dest_exe).unwrap(), new_bin);
    }

    #[test]
    fn e2e_mock_http_rejects_tampered_sha256_and_preserves_original_binary() {
        let archive = build_sample_targz(b"MALICIOUS_PAYLOAD");
        let asset_name = "Baud-0.2.0-linux-x86_64.tar.gz".to_owned();
        let bad_sums = format!("{}  {asset_name}\n", "0".repeat(64));

        let server = MockHttpServer::start("v0.2.0", asset_name, archive, bad_sums, 403, false);
        let (latest_url, api_prefix, releases_base) = server.endpoints();
        let endpoints = UpdaterEndpoints {
            latest_redirect_url: &latest_url,
            api_tag_prefix: &api_prefix,
            releases_base_url: &releases_base,
            no_proxy: true,
        };

        let CheckOutcome::UpdateAvailable(release) =
            check_for_updates_with(&endpoints, "0.1.0", "-linux-x86_64.tar.gz").unwrap()
        else {
            panic!("expected UpdateAvailable");
        };

        let dir = TempDirGuard::new("baud-e2e-bad-sha").unwrap();
        let dest_exe = dir.path().join("baud");
        fs::write(&dest_exe, b"ORIGINAL_TRUSTED_BINARY").unwrap();

        let cancel = AtomicBool::new(false);
        let err = download_and_install_into(
            &release,
            InstallTarget::SingleBinary(dest_exe.clone()),
            true,
            &cancel,
            |_| {},
        )
        .expect_err("tampered SHA-256 must fail");

        assert!(
            err.to_string().contains("SHA-256 checksum mismatch"),
            "unexpected error: {err:#}"
        );
        assert_eq!(
            fs::read(&dest_exe).unwrap(),
            b"ORIGINAL_TRUSTED_BINARY",
            "original binary must remain untouched on checksum failure"
        );
    }

    #[test]
    fn e2e_mock_http_cancel_mid_download_preserves_original_binary() {
        // Large pseudo-random incompressible payload so multi-chunk streaming occurs cleanly.
        let mut big_bin = vec![0u8; 256 * 1024];
        let mut x = 0x1234_5678u32;
        for b in &mut big_bin {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *b = x as u8;
        }
        let archive = build_sample_targz(&big_bin);
        let sha = hex_lower(&Sha256::digest(&archive));
        let asset_name = "Baud-0.2.0-linux-x86_64.tar.gz".to_owned();
        let sums = format!("{sha}  {asset_name}\n");

        let server = MockHttpServer::start("v0.2.0", asset_name, archive, sums, 403, true);
        let (latest_url, api_prefix, releases_base) = server.endpoints();
        let endpoints = UpdaterEndpoints {
            latest_redirect_url: &latest_url,
            api_tag_prefix: &api_prefix,
            releases_base_url: &releases_base,
            no_proxy: true,
        };

        let CheckOutcome::UpdateAvailable(release) =
            check_for_updates_with(&endpoints, "0.1.0", "-linux-x86_64.tar.gz").unwrap()
        else {
            panic!("expected UpdateAvailable");
        };

        let dir = TempDirGuard::new("baud-e2e-cancel").unwrap();
        let dest_exe = dir.path().join("baud");
        fs::write(&dest_exe, b"ORIGINAL_BEFORE_CANCEL").unwrap();

        let cancel = AtomicBool::new(false);
        let err = download_and_install_into(
            &release,
            InstallTarget::SingleBinary(dest_exe.clone()),
            true,
            &cancel,
            |prog| {
                if let UpdateProgress::Downloading { downloaded, .. } = prog
                    && downloaded > 0
                {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        )
        .expect_err("cancelled download must abort");

        assert!(err.to_string().contains("cancelled"), "got: {err:#}");
        assert_eq!(fs::read(&dest_exe).unwrap(), b"ORIGINAL_BEFORE_CANCEL");
    }

    #[test]
    fn e2e_mock_http_up_to_date_makes_zero_api_calls() {
        let server = MockHttpServer::start(
            "v0.1.0",
            "Baud-0.1.0-linux-x86_64.tar.gz".to_owned(),
            Vec::new(),
            String::new(),
            403,
            false,
        );
        let (latest_url, api_prefix, releases_base) = server.endpoints();
        let endpoints = UpdaterEndpoints {
            latest_redirect_url: &latest_url,
            api_tag_prefix: &api_prefix,
            releases_base_url: &releases_base,
            no_proxy: true,
        };

        let outcome = check_for_updates_with(&endpoints, "0.1.0", "-linux-x86_64.tar.gz")
            .expect("up-to-date redirect check must succeed");
        assert!(matches!(outcome, CheckOutcome::UpToDate { .. }));
        assert_eq!(
            server.api_hits.load(Ordering::Relaxed),
            0,
            "up-to-date check must never hit GitHub REST API"
        );
    }

    #[test]
    fn e2e_mock_http_fails_closed_when_checksums_missing_or_entry_absent() {
        let archive = build_sample_targz(b"UNVERIFIED_PAYLOAD");
        let asset_name = "Baud-0.2.0-linux-x86_64.tar.gz".to_owned();
        // SHA256SUMS.txt exists (200 OK) but does NOT list `asset_name`.
        let other_sums = format!("{}  Baud-0.2.0-macos-arm64.dmg\n", "a".repeat(64));

        let server = MockHttpServer::start("v0.2.0", asset_name, archive, other_sums, 403, false);
        let (latest_url, api_prefix, releases_base) = server.endpoints();
        let endpoints = UpdaterEndpoints {
            latest_redirect_url: &latest_url,
            api_tag_prefix: &api_prefix,
            releases_base_url: &releases_base,
            no_proxy: true,
        };

        let CheckOutcome::UpdateAvailable(mut release) =
            check_for_updates_with(&endpoints, "0.1.0", "-linux-x86_64.tar.gz").unwrap()
        else {
            panic!("expected UpdateAvailable");
        };

        let dir = TempDirGuard::new("baud-e2e-fail-closed").unwrap();
        let dest_exe = dir.path().join("baud");
        fs::write(&dest_exe, b"ORIGINAL_SAFE_BINARY").unwrap();
        let cancel = AtomicBool::new(false);

        // Case 1: SHA256SUMS.txt lacks matching asset entry -> must refuse install.
        let err = download_and_install_into(
            &release,
            InstallTarget::SingleBinary(dest_exe.clone()),
            true,
            &cancel,
            |_| {},
        )
        .expect_err("missing asset entry in SHA256SUMS.txt must fail closed");
        assert!(err.to_string().contains("valid checksum entry"), "got: {err:#}");
        assert_eq!(fs::read(&dest_exe).unwrap(), b"ORIGINAL_SAFE_BINARY");

        // Case 2: SHA256SUMS.txt URL returns HTTP 404 -> must refuse install.
        release.checksums_url = Some(format!("{}/nonexistent/SHA256SUMS.txt", server.base_url));
        let err = download_and_install_into(
            &release,
            InstallTarget::SingleBinary(dest_exe.clone()),
            true,
            &cancel,
            |_| {},
        )
        .expect_err("404 on SHA256SUMS.txt must fail closed");
        assert!(err.to_string().contains("HTTP 404"), "got: {err:#}");
        assert_eq!(fs::read(&dest_exe).unwrap(), b"ORIGINAL_SAFE_BINARY");

        // Case 3: checksums_url is None -> must refuse install.
        release.checksums_url = None;
        let err = download_and_install_into(
            &release,
            InstallTarget::SingleBinary(dest_exe.clone()),
            true,
            &cancel,
            |_| {},
        )
        .expect_err("absent checksums_url must fail closed");
        assert!(err.to_string().contains("SHA256SUMS.txt"), "got: {err:#}");
        assert_eq!(fs::read(&dest_exe).unwrap(), b"ORIGINAL_SAFE_BINARY");
    }

    #[test]
    fn validate_external_https_url_rejects_unsafe_inputs() {
        assert!(validate_external_https_url("https://github.com/jhpang32/Baud/releases/tag/v0.2.0").is_ok());
        assert!(validate_external_https_url("https://github.com/jhpang32/Baud/releases?a=1&b=2").is_ok());

        for bad in [
            "http://github.com/jhpang32/Baud",
            "file:///C:/Windows/System32/calc.exe",
            "https://",
            "https://-flag.example.com",
            "https://github.com/a b",
            "https://github.com/a\"&calc.exe",
            "https://github.com/a\ncalc.exe",
            "https://github.com/a\\b",
        ] {
            assert!(
                validate_external_https_url(bad).is_err(),
                "should reject unsafe URL: {bad:?}"
            );
        }
    }

    #[test]
    fn validate_asset_filename_rejects_traversal_and_parse_pax_path_extracts_long_name() {
        assert!(validate_asset_filename("Baud-0.3.0-windows-x86_64.zip").is_ok());
        for bad in [
            "",
            ".",
            "..",
            "../evil.zip",
            "dir/baud.zip",
            "dir\\baud.zip",
            "baud\0.zip",
        ] {
            assert!(
                validate_asset_filename(bad).is_err(),
                "must reject unsafe asset_name: {bad:?}"
            );
        }

        // Valid POSIX PAX extended header with `path=` record after a `mtime=` record.
        let rec1 = b"20 mtime=1700000000\n";
        let path_val = "very/deep/path/Baud-0.3.0-linux-x86_64/baud";
        let body2 = format!("path={path_val}\n");
        let mut len2 = body2.len() + 2;
        loop {
            let candidate = format!("{len2} {body2}");
            if candidate.len() == len2 {
                let mut pax = Vec::new();
                pax.extend_from_slice(rec1);
                pax.extend_from_slice(candidate.as_bytes());
                assert_eq!(parse_pax_path(&pax).as_deref(), Some(path_val));
                break;
            }
            len2 = candidate.len();
        }
    }
}
