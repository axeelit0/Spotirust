//! GitHub Releases update checker, downloader and iOS-style update sheet.

use super::*;
use rust_glass::accessibility::Role;
use spotirust_core::user_data;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod rollback;
mod tour;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES_API: &str = "https://api.github.com/repos/axeelit0/Spotirust/releases/latest";
const DOWNLOAD_ROOT: &str = "https://github.com/axeelit0/Spotirust/releases/download";
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const MAX_UPDATE_BYTES: u64 = 400 * 1024 * 1024;

#[derive(Clone, Debug, serde::Deserialize)]
struct AssetJson {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Clone, Debug, serde::Deserialize)]
struct ReleaseJson {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<AssetJson>,
}

#[derive(Clone, Debug)]
struct UpdateRelease {
    version: String,
    asset: String,
    url: String,
    size: u64,
    sha256: String,
}

fn parse_version(raw: &str) -> (u32, u32, u32) {
    let raw = raw.trim().trim_start_matches(['v', 'V']);
    let core = raw.split(['-', '+']).next().unwrap_or("");
    let mut parts = core.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

pub(super) fn version_newer(latest: &str, current: &str) -> bool {
    let order = |v: &str| (parse_version(v), v.trim().ends_with("-hotfix"));
    order(latest) > order(current)
}

fn checksum_from_sums(text: &str, asset: &str) -> Option<String> {
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(hash) = fields.next() else { continue };
        let Some(name) = fields.next() else { continue };
        let name = name.trim_start_matches('*');
        if name == asset && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn asset_name(version: &str) -> String {
    format!("Spotirust-{version}-windows-x86_64.exe")
}

#[cfg(target_os = "linux")]
fn asset_name(version: &str) -> String {
    if std::env::var_os("APPIMAGE").is_some_and(|v| !v.is_empty()) {
        format!("Spotirust-{version}-x86_64.AppImage")
    } else {
        format!("Spotirust-{version}-linux-x86_64")
    }
}

#[cfg(target_os = "macos")]
fn asset_name(version: &str) -> String {
    format!("Spotirust-{version}-macos-universal.zip")
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn asset_name(version: &str) -> String {
    format!("Spotirust-{version}-linux-x86_64")
}

fn http_client(seconds: u64) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::ClientBuilder::from(spotirust_core::proxy::client_builder())
        .user_agent(format!("Spotirust/{CURRENT_VERSION}"))
        .https_only(true)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(seconds))
        .build()
        .map_err(|e| format!("network client: {e}"))
}

fn stable_version(release: &ReleaseJson) -> Option<String> {
    let version = release.tag_name.strip_prefix('v')?;
    let (a, b, c) = parse_version(version);
    let base = version.strip_suffix("-hotfix").unwrap_or(version);
    (!release.draft && !release.prerelease && base == format!("{a}.{b}.{c}"))
        .then(|| version.to_owned())
}

fn release_asset<'a>(release: &'a ReleaseJson, name: &str, max: u64) -> Result<&'a AssetJson, String> {
    let asset = release.assets.iter().find(|a| a.name == name)
        .ok_or_else(|| format!("release {} has no asset {name}", release.tag_name))?;
    if asset.size == 0 || asset.size > max {
        return Err(tr("release asset has an invalid size").into());
    }
    if asset.browser_download_url != format!("{DOWNLOAD_ROOT}/{}/{name}", release.tag_name) {
        return Err("Unexpected release asset URL".into());
    }
    Ok(asset)
}

fn release_from_page(url: &str) -> Result<ReleaseJson, String> {
    let tag = url.strip_prefix("https://github.com/axeelit0/Spotirust/releases/tag/")
        .ok_or("Unexpected latest release URL")?;
    let release = ReleaseJson {
        tag_name: tag.into(),
        draft: false,
        prerelease: false,
        assets: Vec::new(),
    };
    stable_version(&release).ok_or("Unexpected latest release tag")?;
    Ok(release)
}

// GitHub's public latest redirect selects the stable release without using the API quota.
fn public_latest(client: &reqwest::blocking::Client, current: &str) -> Result<ReleaseJson, String> {
    let head = |url: &str| client.head(url).header("Cache-Control", "no-cache")
        .send().and_then(|r| r.error_for_status())
        .map_err(|e| format!("update check: {}", e.without_url()));
    let page = head("https://github.com/axeelit0/Spotirust/releases/latest")?;
    let mut release = release_from_page(page.url().as_str())?;
    let version = &release.tag_name[1..];
    if version_newer(version, current) {
        for name in [asset_name(version), "SHA256SUMS.txt".into()] {
            let browser_download_url = format!("{DOWNLOAD_ROOT}/{}/{name}", release.tag_name);
            let response = head(&browser_download_url)?;
            // HEAD has no body, so read the declared GET length directly.
            let size = response.headers().get("content-length")
                .and_then(|v| v.to_str().ok()?.parse().ok())
                .ok_or("Missing release asset size")?;
            release.assets.push(AssetJson { name, browser_download_url, size });
        }
    }
    Ok(release)
}

fn fetch_latest() -> Result<Option<UpdateRelease>, String> {
    let client = http_client(18)?;
    let response = client
        .get(RELEASES_API)
        .header("Accept", "application/vnd.github+json")
        .header("Cache-Control", "no-cache")
        .send()
        .map_err(|e| format!("update check: {e}"))?;
    let release: ReleaseJson = match response.status().as_u16() {
        403 | 429 => public_latest(&client, CURRENT_VERSION)?,
        _ => response.error_for_status().and_then(|r| r.json())
            .map_err(|e| format!("update check: {e}"))?,
    };
    let Some(version) = stable_version(&release) else { return Ok(None) };
    if !version_newer(&version, CURRENT_VERSION) {
        return Ok(None);
    }
    let wanted = asset_name(&version);
    let asset = release_asset(&release, &wanted, MAX_UPDATE_BYTES)?;
    let sums_asset = release_asset(&release, "SHA256SUMS.txt", 64 * 1024)?;
    let mut sums = String::new();
    client
        .get(&sums_asset.browser_download_url)
        .send()
        .map_err(|e| format!("checksum download: {e}"))?
        .error_for_status()
        .map_err(|e| format!("checksum download: {e}"))?
        .take(sums_asset.size + 1)
        .read_to_string(&mut sums)
        .map_err(|e| format!("checksum download: {e}"))?;
    if sums.len() as u64 != sums_asset.size { return Err("Invalid checksum file length".into()); }
    let sha256 = checksum_from_sums(&sums, &asset.name)
        .ok_or_else(|| format!("no checksum for {}", asset.name))?;
    Ok(Some(UpdateRelease {
        version,
        asset: asset.name.clone(),
        url: asset.browser_download_url.clone(),
        size: asset.size,
        sha256,
    }))
}

fn update_dir() -> PathBuf {
    user_data::data_dir().join("updates")
}

fn unique_suffix() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
        ^ (std::process::id() as u128)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn dir_writable(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".spotirust-write-{}", unique_suffix()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(f) => {
            drop(f);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

struct DownloadProgress {
    bytes: AtomicU64,
    paused: AtomicBool,
    cancel: AtomicBool,
}

#[allow(dead_code)]
enum StagedInstall {
    ReplaceExe {
        stage: PathBuf,
        target: PathBuf,
        spawn: PathBuf,
        user_desktop: bool,
    },
    MacApp {
        new_app: PathBuf,
        target_app: PathBuf,
        script_dir: PathBuf,
    },
}

struct StagedUpdate {
    install: StagedInstall,
    cleanup: bool,
}

impl Drop for StagedUpdate {
    fn drop(&mut self) {
        if !self.cleanup {
            return;
        }
        match &self.install {
            StagedInstall::ReplaceExe { stage, .. } => {
                let _ = fs::remove_file(stage);
            }
            StagedInstall::MacApp {
                new_app,
                script_dir,
                ..
            } => {
                let _ = fs::remove_dir_all(new_app);
                let _ = fs::remove_dir_all(script_dir);
            }
        }
    }
}

fn download_to_part(
    release: &UpdateRelease,
    part: &Path,
    progress: &DownloadProgress,
) -> Result<(), String> {
    if let Some(parent) = part.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("updates folder: {e}"))?;
    }
    let client = http_client(1800)?;
    let mut response = client
        .get(&release.url)
        .send()
        .map_err(|e| format!("download: {e}"))?
        .error_for_status()
        .map_err(|e| format!("download: {e}"))?;
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(part)
        .map_err(|e| format!("create update file: {e}"))?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        while progress.paused.load(Ordering::Relaxed) && !progress.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        if progress.cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = fs::remove_file(part);
            return Err(tr("Canceled").into());
        }
        let n = match response.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                drop(file);
                let _ = fs::remove_file(part);
                return Err(format!("download: {e}"));
            }
        };
        total = total.saturating_add(n as u64);
        if total > release.size || total > MAX_UPDATE_BYTES {
            drop(file);
            let _ = fs::remove_file(part);
            return Err(tr("Downloaded update has an unexpected size").into());
        }
        if let Err(e) = file.write_all(&buf[..n]) {
            drop(file);
            let _ = fs::remove_file(part);
            return Err(format!("write update: {e}"));
        }
        hash.update(&buf[..n]);
        progress.bytes.store(total, Ordering::Relaxed);
    }
    if let Err(e) = file.sync_all() {
        drop(file);
        let _ = fs::remove_file(part);
        return Err(format!("write update: {e}"));
    }
    drop(file);
    if total != release.size {
        let _ = fs::remove_file(part);
        return Err(format!(
            "Update size mismatch ({} vs {} bytes)",
            total, release.size
        ));
    }
    let hex: String = hash
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if hex != release.sha256 {
        let _ = fs::remove_file(part);
        return Err(tr("Update checksum mismatch").into());
    }
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn finalize_update(_r: &UpdateRelease, _part: &Path) -> Result<(PathBuf, PathBuf, bool), String> {
    Err(tr("Automatic updates aren't supported on this platform").into())
}

#[cfg(target_os = "windows")]
fn finalize_update(_r: &UpdateRelease, part: &Path) -> Result<(PathBuf, PathBuf, bool), String> {
    let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    let stage = exe.with_file_name(format!(
        "{}.{}.update",
        exe.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Spotirust.exe"),
        unique_suffix()
    ));
    if fs::rename(part, &stage).is_err() {
        fs::copy(part, &stage).map_err(|e| format!("stage update: {e}"))?;
        let _ = fs::remove_file(part);
    }
    Ok((stage, exe, false))
}

#[cfg(target_os = "linux")]
fn finalize_update(_r: &UpdateRelease, part: &Path) -> Result<(PathBuf, PathBuf, bool), String> {
    use std::os::unix::fs::PermissionsExt;
    let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    let appimage = std::env::var_os("APPIMAGE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let (target, user_desktop) = if let Some(app) = appimage {
        (app, false)
    } else if exe.parent().is_some_and(dir_writable)
        && exe.parent().is_some_and(|p| p != Path::new("/usr/bin"))
        && exe.parent().is_some_and(|p| p != Path::new("/usr/sbin"))
    {
        (exe.clone(), false)
    } else {
        (update_dir().join("Spotirust"), true)
    };
    let parent = target
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(update_dir);
    fs::create_dir_all(&parent).map_err(|e| format!("updates folder: {e}"))?;
    let stage = parent.join(format!(
        ".{}.{}.update",
        target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Spotirust"),
        unique_suffix()
    ));
    if fs::rename(part, &stage).is_err() {
        fs::copy(part, &stage).map_err(|e| format!("stage update: {e}"))?;
        let _ = fs::remove_file(part);
    }
    let _ = fs::set_permissions(&stage, fs::Permissions::from_mode(0o755));
    Ok((stage, target, user_desktop))
}

#[cfg(target_os = "macos")]
fn mac_app_bundle() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    for ancestor in exe.ancestors() {
        if ancestor.extension().and_then(|e| e.to_str()) == Some("app") {
            return Ok(ancestor.to_path_buf());
        }
    }
    Err("Spotirust is not running from a .app bundle".into())
}

#[cfg(target_os = "macos")]
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(target_os = "macos")]
fn finalize_update(r: &UpdateRelease, part: &Path) -> Result<StagedInstall, String> {
    let work = update_dir();
    fs::create_dir_all(&work).map_err(|e| format!("updates folder: {e}"))?;
    let extract = work.join(format!("extract-{}", unique_suffix()));
    fs::create_dir_all(&extract).map_err(|e| format!("updates folder: {e}"))?;
    let status = std::process::Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(part)
        .arg(&extract)
        .status()
        .map_err(|e| format!("unzip update: {e}"))?;
    if !status.success() {
        let _ = fs::remove_dir_all(&extract);
        let _ = fs::remove_file(part);
        return Err(tr("Couldn't unpack the update").into());
    }
    let mut app = None;
    if let Ok(entries) = fs::read_dir(&extract) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("app") {
                app = Some(path);
                break;
            }
        }
    }
    let Some(found) = app else {
        let _ = fs::remove_dir_all(&extract);
        let _ = fs::remove_file(part);
        return Err(tr("Update archive has no Spotirust.app").into());
    };
    let new_app = work.join(format!("Spotirust-{}.app", r.version));
    if new_app.exists() {
        let _ = fs::remove_dir_all(&new_app);
    }
    fs::rename(&found, &new_app).map_err(|e| format!("stage app: {e}"))?;
    let _ = fs::remove_dir_all(&extract);
    let _ = fs::remove_file(part);

    let current = mac_app_bundle()?;
    let parent = current.parent().ok_or("invalid app location")?;
    let target_app = if dir_writable(parent) {
        current
    } else {
        let home = std::env::var("HOME").map_err(|_| "HOME is not set")?;
        let fallback = PathBuf::from(home).join("Applications").join("Spotirust.app");
        fs::create_dir_all(fallback.parent().unwrap_or(Path::new("/Applications")))
            .map_err(|e| format!("Applications folder: {e}"))?;
        fallback
    };
    let script_dir = work.join(format!("helper-{}", unique_suffix()));
    fs::create_dir_all(&script_dir).map_err(|e| format!("updates folder: {e}"))?;
    let script = script_dir.join("update.sh");
    let content = format!(
        "#!/bin/sh\nwhile kill -0 {} 2>/dev/null; do sleep 0.2; done\nrm -rf {}\nmkdir -p \"$(dirname {})\"\nmv {} {} || exit 1\nopen {}\nrm -rf {}\n",
        std::process::id(),
        sh_quote(&target_app.to_string_lossy()),
        sh_quote(&target_app.to_string_lossy()),
        sh_quote(&new_app.to_string_lossy()),
        sh_quote(&target_app.to_string_lossy()),
        sh_quote(&target_app.to_string_lossy()),
        sh_quote(&script_dir.to_string_lossy()),
    );
    fs::write(&script, content).map_err(|e| format!("write updater helper: {e}"))?;
    Ok(StagedInstall::MacApp {
        new_app,
        target_app,
        script_dir,
    })
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn stage_update(
    r: &UpdateRelease,
    part: &Path,
    _progress: &DownloadProgress,
) -> Result<StagedUpdate, String> {
    let (stage, target, desktop) = finalize_update(r, part)?;
    Ok(StagedUpdate {
        install: StagedInstall::ReplaceExe {
            stage,
            target,
            spawn: target.clone(),
            user_desktop: desktop,
        },
        cleanup: true,
    })
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn stage_update(
    _r: &UpdateRelease,
    part: &Path,
    _progress: &DownloadProgress,
) -> Result<StagedUpdate, String> {
    let (stage, target, user_desktop) = finalize_update(_r, part)?;
    let spawn = target.clone();
    Ok(StagedUpdate {
        install: StagedInstall::ReplaceExe {
            stage,
            target,
            spawn,
            user_desktop,
        },
        cleanup: true,
    })
}

#[cfg(target_os = "macos")]
fn stage_update(
    r: &UpdateRelease,
    part: &Path,
    _progress: &DownloadProgress,
) -> Result<StagedUpdate, String> {
    Ok(StagedUpdate {
        install: finalize_update(r, part)?,
        cleanup: true,
    })
}

fn download_update(r: &UpdateRelease, progress: &DownloadProgress) -> Result<StagedUpdate, String> {
    let part = update_dir().join(format!("{}.{}.part", r.asset, unique_suffix()));
    download_to_part(r, &part, progress)?;
    match stage_update(r, &part, progress) {
        Ok(staged) => Ok(staged),
        Err(e) => {
            let _ = fs::remove_file(&part);
            Err(e)
        }
    }
}

#[cfg(target_os = "linux")]
fn write_user_desktop(exe: &Path) {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".local").join("share"))
        });
    let Some(base) = base else { return };
    let dir = base.join("applications");
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let exec = exe.to_string_lossy().replace('"', "\\\"");
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=Spotirust\nComment=Independent Spotify client\nExec=\"{exec}\"\nIcon=spotirust\nTerminal=false\nCategories=AudioVideo;Audio;Player;\n"
    );
    let _ = fs::write(dir.join("spotirust.desktop"), text);
}

fn prune_previous() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else { return };
    let Some(name) = exe.file_name().and_then(|s| s.to_str()) else {
        return;
    };
    let prefix = format!("{name}.");
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.file_name();
        let Some(name) = file.to_str() else { continue };
        if name.starts_with(&prefix) && name.ends_with(".previous") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

impl StagedUpdate {
    fn install(&mut self) -> Result<(), String> {
        match &self.install {
            StagedInstall::ReplaceExe {
                stage,
                target,
                spawn,
                user_desktop,
            } => {
                let backup = target.with_file_name(format!(
                    "{}.{}.previous",
                    target
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Spotirust"),
                    unique_suffix()
                ));
                if target.exists() {
                    fs::rename(target, &backup).map_err(|e| format!("replace old version: {e}"))?;
                }
                if let Err(e) = fs::rename(stage, target) {
                    if backup.exists() {
                        let _ = fs::rename(&backup, target);
                    }
                    return Err(format!("install update: {e}"));
                }
                if let Err(e) = std::process::Command::new(spawn)
                    .arg("--replace-instance")
                    .spawn()
                {
                    let _ = fs::remove_file(target);
                    if backup.exists() {
                        let _ = fs::rename(&backup, target);
                    }
                    return Err(format!("launch updated version: {e}"));
                }
                #[cfg(target_os = "linux")]
                if *user_desktop {
                    write_user_desktop(target);
                }
                #[cfg(not(target_os = "linux"))]
                let _ = user_desktop;
                self.cleanup = false;
                Ok(())
            }
            StagedInstall::MacApp {
                new_app,
                target_app,
                script_dir,
            } => {
                let script = script_dir.join("update.sh");
                std::process::Command::new("/bin/sh")
                    .arg(&script)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .map_err(|e| format!("launch updater helper: {e}"))?;
                self.cleanup = false;
                let _ = (new_app, target_app);
                Ok(())
            }
        }
    }
}

struct Transfer {
    progress: Arc<DownloadProgress>,
    rx: Receiver<Result<StagedUpdate, String>>,
}

pub struct Updater {
    last_check: Option<std::time::Instant>,
    check_rx: Option<Receiver<Result<Option<UpdateRelease>, String>>>,
    manual: bool,
    offer: Option<UpdateRelease>,
    transfer: Option<Transfer>,
    ready: Option<StagedUpdate>,
    /// The new version has started and takes over once this one is gone.
    pub installed: bool,
    failed: Option<String>,
    status: String,
    opened: f64,
    closing_at: Option<f64>,
    restarting: bool,
}

impl Default for Updater {
    fn default() -> Self {
        Self {
            last_check: None,
            check_rx: None,
            manual: false,
            offer: None,
            transfer: None,
            ready: None,
            installed: false,
            failed: None,
            status: String::new(),
            opened: 0.,
            closing_at: None,
            restarting: false,
        }
    }
}

impl Drop for Updater {
    fn drop(&mut self) {
        if let Some(t) = &self.transfer {
            t.progress.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Updater {
    pub fn automatic_check(&mut self, ctx: &mut Context) {
        if cfg!(any(test, feature = "lab")) || !cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            return;
        }
        if self.checking() || self.offer.is_some() || self.restarting { return; }
        let remaining = self.last_check.map_or(Duration::ZERO, |at| CHECK_INTERVAL.saturating_sub(at.elapsed()));
        if remaining.is_zero() {
            self.check(false);
        } else {
            ctx.request_repaint_after(remaining);
        }
    }

    pub fn check(&mut self, manual: bool) {
        if self.check_rx.is_some() || self.transfer.is_some() {
            return;
        }
        if self.offer.is_some() && self.closing_at.is_none() && manual {
            return;
        }
        if self.closing_at.is_some() {
            self.offer = None;
            self.closing_at = None;
        }
        self.failed = None;
        self.ready = None;
        self.status = tr("Checking for updates…").into();
        self.manual = manual;
        self.last_check = Some(std::time::Instant::now());
        let (tx, rx) = mpsc::channel();
        self.check_rx = Some(rx);
        std::thread::spawn(move || {
            if !manual {
                std::thread::sleep(Duration::from_secs(2));
            }
            prune_previous();
            let _ = tx.send(fetch_latest());
        });
    }

    /// Called from Settings. Returns true when a check was started.
    pub fn check_now(&mut self) -> bool {
        if self.check_rx.is_some() || self.transfer.is_some() {
            return false;
        }
        self.check(true);
        true
    }

    pub fn visible(&self) -> bool {
        self.offer.is_some() && self.closing_at.is_none()
    }

    pub fn checking(&self) -> bool {
        self.check_rx.is_some()
    }

    pub fn restarting(&self) -> bool {
        self.restarting
    }

    pub fn summary(&self) -> String {
        if self.checking() {
            return tr("Checking for updates…").into();
        }
        if let Some(t) = &self.transfer {
            let total = self.offer.as_ref().map_or(1, |r| r.size.max(1));
            let pct = (t.progress.bytes.load(Ordering::Relaxed) as f32 / total as f32 * 100.)
                .clamp(0., 100.);
            return tf(
                "Downloading update… {pct}%",
                &[("pct", &format!("{pct:.0}"))],
            );
        }
        if self.ready.is_some() {
            return tr("Update ready to install").into();
        }
        if self.failed.is_some() {
            return tr("Couldn’t update. Try again.").into();
        }
        if let Some(r) = &self.offer {
            if self.closing_at.is_none() {
                return tf(
                    "Update available: Spotirust {version}",
                    &[("version", &r.version)],
                );
            }
        }
        if self.status.is_empty() {
            tr("Updates arrive through GitHub Releases").into()
        } else {
            self.status.clone()
        }
    }

    pub fn dismiss(&mut self, now: f64) {
        if self.offer.is_none() || self.closing_at.is_some() {
            return;
        }
        if let Some(t) = self.transfer.take() {
            t.progress.cancel.store(true, Ordering::Relaxed);
        }
        self.ready = None;
        self.failed = None;
        self.status.clear();
        self.closing_at = Some(now);
    }

    fn start_download(&mut self, release: UpdateRelease) {
        if self.transfer.is_some() || self.ready.is_some() {
            return;
        }
        self.failed = None;
        let progress = Arc::new(DownloadProgress {
            bytes: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
        });
        let (tx, rx) = mpsc::channel();
        let p = progress.clone();
        let r = release.clone();
        std::thread::spawn(move || {
            let _ = tx.send(download_update(&r, &p));
        });
        self.transfer = Some(Transfer { progress, rx });
    }

    pub fn show(&mut self, ctx: &mut Context, reduce: bool, manual_updates: &mut bool) -> bool {
        let automatic = !*manual_updates;
        if automatic { self.automatic_check(ctx); }
        let now = ctx.time;
        // Poll the background update check.
        if self.check_rx.is_some() {
            let polled = match self.check_rx.as_ref().unwrap().try_recv() {
                Ok(r) => Some(Ok(r)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err(tr("update check stopped").to_string()))
                }
            };
            match polled {
                None => ctx.request_repaint_after(Duration::from_millis(120)),
                Some(result) => {
                    self.check_rx = None;
                    if !self.manual && !automatic { return false; }
                    if automatic { ctx.request_repaint_after(CHECK_INTERVAL); }
                    match result {
                        Ok(Ok(Some(release))) => {
                            self.status = tf(
                                "Update available: Spotirust {version}",
                                &[("version", &release.version)],
                            );
                            if automatic && !self.manual { self.start_download(release.clone()); }
                            self.offer = Some(release);
                            self.opened = now;
                            self.closing_at = None;
                            self.failed = None;
                            self.ready = None;
                        }
                        Ok(Ok(None)) => {
                            self.status = tr("Spotirust is up to date").into();
                            if self.manual {
                                ctx.toast(Some(Icon::Check), tr("Spotirust is up to date"));
                            }
                        }
                        Ok(Err(_)) | Err(_) => {
                            self.status = tr("Couldn’t check for updates").into();
                            if self.manual {
                                ctx.toast(Some(Icon::Warning), tr("Couldn’t check for updates"));
                            }
                        }
                    }
                }
            }
        }
        // Poll the active download.
        if self.transfer.is_some() {
            let polled = match self.transfer.as_ref().unwrap().rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err(tr("update download stopped").to_string()))
                }
            };
            match polled {
                None => ctx.request_repaint_after(Duration::from_millis(50)),
                Some(result) => {
                    self.transfer = None;
                    match result {
                        Ok(staged) => {
                            self.ready = Some(staged);
                            self.failed = None;
                            self.status = tr("Update ready to install").into();
                        }
                        Err(e) => {
                            self.failed = Some(e);
                            self.status = tr("Couldn’t download the update").into();
                        }
                    }
                }
            }
        }
        if self.offer.is_none() {
            return false;
        }
        let open = self.closing_at.is_none();
        let t = if reduce {
            if open {
                1.
            } else {
                0.
            }
        } else if let Some(start) = self.closing_at {
            (1. - stage::phase(now, start, 0.20)).clamp(0., 1.)
        } else {
            stage::phase(now, self.opened, 0.24)
        };
        if !open && t <= 0.001 {
            self.offer = None;
            self.closing_at = None;
            self.failed = None;
            self.ready = None;
            self.status.clear();
            return false;
        }
        if t < 1. {
            ctx.request_repaint();
        }
        let release = self.offer.clone().unwrap();
        let older = version_newer(CURRENT_VERSION, &release.version);
        let screen = ctx.screen;
        let area = Rect::from_center_size(screen.center(), vec2(446., 274.));
        let layer = ctx.layer(Id::new("update-modal-scrim"), Order::Modal);
        ctx.interact(
            Id::new("update-modal-block"),
            screen,
            screen,
            layer,
            Sense::Click,
        );
        ctx.painter(layer, screen).fill(screen, 0., Color::black(0.23 * t));
        let panel_rect = area.scale_from_center(1. - 0.05 * (1. - t), 1. - 0.05 * (1. - t));
        let mut clicked_primary = false;
        let mut clicked_secondary = false;
        let downloading = self.transfer.is_some();
        let ready = self.ready.is_some();
        let failed = self.failed.is_some();
        let fraction = self
            .offer
            .as_ref()
            .map(|r| {
                self.transfer.as_ref().map_or(0., |t| {
                    (t.progress.bytes.load(Ordering::Relaxed) as f32 / r.size.max(1) as f32)
                        .clamp(0., 1.)
                })
            })
            .unwrap_or(0.);
        let paused = self
            .transfer
            .as_ref()
            .is_some_and(|t| t.progress.paused.load(Ordering::Relaxed));
        Panel::new(("update-modal", self.opened.to_bits()), panel_rect)
            .material(Material { tint: Some(Color::hex(0x141619).fade(0.78)), tint_follow: 0., ..ctx.theme.thick })
            .presence(t)
            .order(Order::Popup)
            .padding(0.)
            .corner(30.)
            .show(ctx, |ui| {
                ui.opacity = t;
                let full = ui.available();
                ui.painter().gradient(
                    full,
                    30.,
                    Color::hex(0x2a335f).fade(0.76),
                    Color::hex(0x0b0c1a).fade(0.86),
                    vec2(0.16, 1.),
                );
                ui.painter().stroke(full, 30., 1., Color::white(0.17));
                // Soft top highlight like the FearLink update glass.
                ui.painter().gradient(
                    rect(full.left() + 28., full.top() + 1., full.width() - 56., 70.),
                    0.,
                    Color::hex(0x7b9aff).fade(0.10),
                    Color::TRANSPARENT,
                    vec2(0., 1.),
                );
                center(
                    ui,
                    sub(full, 16., 24., full.width() - 32., 40.),
                    if older { tr("Restore version") } else { tr("Update Available") },
                    27.,
                    Weight::Bold,
                    WHITE,
                );
                let detail = if downloading {
                    format!(
                        "{}  ·  {:.0}%",
                        if paused {
                            tr("Paused")
                        } else {
                            tr("Downloading update")
                        },
                        fraction * 100.
                    )
                } else if ready {
                    tf(
                        "Spotirust {version}  ·  Download complete",
                        &[("version", &release.version)],
                    )
                } else if failed {
                    tr("Couldn’t download the update").to_string()
                } else {
                    tf(
                        "Spotirust {version}  ·  {size} MB",
                        &[
                            ("version", &release.version),
                            ("size", &format!("{:.1}", release.size as f64 / 1_000_000.)),
                        ],
                    )
                };
                center(
                    ui,
                    sub(full, 16., 66., full.width() - 32., 24.),
                    &detail,
                    14.5,
                    Weight::Medium,
                    Color::white(0.64),
                );
                let primary_label = if downloading {
                    if paused {
                        tr("Resume")
                    } else {
                        tr("Pause")
                    }
                } else if ready {
                    if older { tr("Restore and restart") } else { tr("Update & Restart") }
                } else if failed {
                    tr("Try Again")
                } else {
                    if older { tr("Download") } else { tr("Update Now") }
                };
                clicked_primary = update_primary(
                    ui,
                    sub(full, 26., 112., full.width() - 52., 58.),
                    primary_label,
                    downloading,
                    fraction,
                    paused,
                );
                let secondary = if downloading {
                    tr("Cancel")
                } else if ready {
                    tr("Not Now")
                } else {
                    tr("Not Now")
                };
                clicked_secondary =
                    update_secondary(ui, sub(full, 26., 188., full.width() - 52., 52.), secondary);
            });
        if clicked_primary && open {
            if let Some(t) = &self.transfer {
                let now_paused = !t.progress.paused.load(Ordering::Relaxed);
                t.progress.paused.store(now_paused, Ordering::Relaxed);
            } else if self.ready.is_some() {
                let mut staged = self.ready.take().unwrap();
                let mut install = || staged.install();
                #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
                let result = if older { rollback::install(&user_data::data_dir(), install) } else { install() };
                #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
                let result = install();
                match result {
                    Ok(()) => {
                        if older { *manual_updates = true; }
                        self.installed = true;
                        self.restarting = true;
                        ctx.host_commands
                            .push(rust_glass::context::HostCommand::Close);
                    }
                    Err(e) => {
                        drop(staged);
                        self.failed = Some(e);
                        self.status = tr("Couldn’t install the update").into();
                    }
                }
            } else if let Some(release) = self.offer.clone() {
                self.start_download(release);
            }
            ctx.request_repaint();
        }
        if clicked_secondary && open {
            self.dismiss(now);
            ctx.request_repaint();
        }
        true
    }
}

pub(super) fn update_primary(
    ui: &mut Ui,
    slot: Rect,
    label: &str,
    downloading: bool,
    progress: f32,
    paused: bool,
) -> bool {
    let id = ui.make_id("update-primary");
    let t = ui
        .ctx
        .animate_bool(id.with("collapse"), downloading, Tuning::new(0.32, 1.0))
        .clamp(0., 1.);
    let r = Rect::from_center_size(
        slot.center(),
        vec2(slot.width() + (58. - slot.width()) * t, 58. - 4. * t),
    );
    let response = ui.interact(id, r, Sense::Click);
    if ui.enabled {
        ui.ctx.focusable(id);
    }
    if let Some(n) = ui.access(id, Role::Button, r) {
        n.label(label);
    }
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
    }
    let hover = ui
        .ctx
        .animate_bool(id.with("hover"), response.hovered, Tuning::SNAP);
    let press = ui
        .ctx
        .animate_bool(id.with("down"), response.held, Tuning::PRESS);
    let f = ui
        .ctx
        .animate(id.with("progress"), progress, Tuning::new(0.18, 1.0))
        .clamp(0., 1.);
    let a = slot.center();
    let angle = if ui.ctx.theme.reduce_motion {
        0.
    } else {
        ui.ctx.time as f32 * 5.
    };
    if downloading && !paused && progress == 0. && !ui.ctx.theme.reduce_motion {
        ui.ctx.request_repaint();
    }
    let body = r.shrink(press * 1.5);
    let theme = css::active();
    let op = theme.button_opacity.unwrap_or(1.0);
    let fg = theme.button_active_color.unwrap_or(Color::WHITE).fade(op);
    {
        let mut p = ui.painter();
        if t < 0.98 {
            let default_base = Color::hex(0x4f95ff).lerp(Color::hex(0x6cb2ff), hover);
            let default_bottom = Color::hex(0x2f70f2).lerp(Color::hex(0x4e92ff), hover);
            let base = theme
                .button_active_bg
                .map(|c| c.lerp(Color::white(c.a), hover * 0.14))
                .unwrap_or(default_base)
                .fade(op);
            let bottom = theme
                .button_active_bg_bottom
                .or(theme.button_active_bg)
                .map(|c| c.lerp(Color::white(c.a), hover * 0.14))
                .unwrap_or(default_bottom)
                .fade(op);
            let glow = theme
                .button_active_bg
                .unwrap_or(Color::hex(0x3f7dff))
                .fade((0.28 + 0.12 * hover) * (1. - t) * op);
            let border = theme
                .button_border
                .unwrap_or_else(|| Color::white(0.18 * (1. - t)))
                .fade(op);
            p.shadow(body, Corner::Capsule, 15., glow);
            p.gradient(body, Corner::Capsule, base, bottom, vec2(0.15, 1.));
            p.stroke(body, Corner::Capsule, 1., border);
        }
        if t > 0.01 {
            let c = Color::white(t);
            let track = Color::white(0.20 * t);
            p.arc(a, 18., 3.4, 0., std::f32::consts::TAU, track, track);
            if downloading && progress == 0. && !paused {
                p.arc(a, 18., 3.4, angle, 1.5, Color::TRANSPARENT, c);
            } else {
                p.arc(
                    a,
                    18.,
                    3.4,
                    -std::f32::consts::FRAC_PI_2,
                    f * std::f32::consts::TAU,
                    c,
                    c,
                );
                let icon = if paused { Icon::Play } else { Icon::Pause };
                p.icon(a, 16., icon, c);
            }
        }
    }
    if t < 0.6 {
        let alpha = ((0.6 - t) / 0.6).clamp(0., 1.);
        center(ui, body, label, 18., Weight::Bold, fg.fade(alpha));
    }
    ui.focus_ring(id, r, Corner::Capsule);
    response.clicked()
}

pub(super) fn update_secondary(ui: &mut Ui, slot: Rect, label: &str) -> bool {
    let id = ui.make_id("update-secondary");
    let response = ui.interact(id, slot, Sense::Click);
    ui.ctx.focusable(id);
    if let Some(n) = ui.access(id, Role::Button, slot) {
        n.label(label);
    }
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
    }
    let hover = ui
        .ctx
        .animate_bool(id.with("hover"), response.hovered, Tuning::SNAP);
    let press = ui
        .ctx
        .animate_bool(id.with("down"), response.held, Tuning::PRESS);
    let body = slot.shrink(press * 1.5);
    let theme = css::active();
    let op = theme.button_opacity.unwrap_or(1.0);
    let base_top = theme
        .button_bg
        .unwrap_or_else(|| Color::white(0.13 + 0.07 * hover));
    let base_bottom = theme
        .button_bg_bottom
        .or(theme.button_bg)
        .unwrap_or_else(|| Color::white(0.085 + 0.06 * hover));
    let (top, bottom) = if let Some(hov) = theme.button_hover_bg {
        (base_top.lerp(hov, hover), base_bottom.lerp(hov, hover))
    } else {
        (base_top, base_bottom)
    };
    let border = theme
        .button_border
        .unwrap_or_else(|| Color::white(0.10 + 0.08 * hover))
        .fade(op);
    let fg = theme
        .button_color
        .unwrap_or_else(|| Color::WHITE.fade(0.94))
        .fade(op);
    let mut p = ui.painter();
    p.gradient(
        body,
        Corner::Capsule,
        top.fade(op),
        bottom.fade(op),
        vec2(0.15, 1.),
    );
    p.stroke(body, Corner::Capsule, 1., border);
    drop(p);
    center(ui, body, label, 17., Weight::Bold, fg);
    ui.focus_ring(id, slot, Corner::Capsule);
    response.clicked()
}

// The original upstream release notes below the marker have their own version numbers.
fn history() -> impl Iterator<Item = (&'static str, &'static str)> {
    let notes = include_str!("../../../RELEASE_NOTES.md");
    let local = notes.split_once("<!-- End of Spotirust release history -->").map_or(notes, |v| v.0);
    local.strip_prefix("# Spotirust ").unwrap_or_default()
        .split("\n# Spotirust ")
        .filter_map(|s| s.split_once('\n'))
        .filter(|(_, body)| !body.trim_start().starts_with("<!-- internal -->"))
        .map(|(v, body)| (v.trim(), body))
}

fn highlights(body: &str) -> impl Iterator<Item = &str> {
    body.lines()
        .skip_while(|line| *line != "## What’s new")
        .skip(1)
        .take_while(|line| !line.starts_with('#'))
        .filter_map(|line| line.strip_prefix("- "))
        .filter(|line| cfg!(windows) || !line.starts_with("Windows:"))
}

fn pending_news(dir: &Path, current: &str) -> bool {
    fs::read_to_string(dir.join("last-version")).is_ok_and(|old| version_newer(current, &old))
}

fn remember_version(dir: &Path, current: &str) {
    let tmp = dir.join(format!("last-version.{}.tmp", unique_suffix()));
    if fs::create_dir_all(dir)
        .and_then(|_| fs::write(&tmp, current))
        .and_then(|_| fs::rename(&tmp, dir.join("last-version")))
        .is_err()
    {
        let _ = fs::remove_file(tmp);
    }
}

#[derive(Default)]
pub(super) struct News {
    welcome: bool,
    slide: usize,
    slide_since: Option<f64>,
    opened: Option<f64>,
    closing: Option<f64>,
    pending: Option<PathBuf>,
}

impl News {
    pub fn review(now: f64) -> Self {
        Self { opened: Some(now), ..Default::default() }
    }

    // Choosing a skin already writes interface.json, even before sign-in.
    pub fn welcome(dir: PathBuf) -> Option<Self> {
        let fresh = !dir.join("last-version").exists();
        let latest = history().next()?.0;
        if !fresh && !pending_news(&dir, latest) {
            return None;
        }
        Some(Self {
            welcome: fresh && !dir.join("welcome-seen").exists(),
            pending: Some(dir),
            ..Self::default()
        })
    }

    fn finished(&mut self, ctx: &mut Context) -> bool {
        if self.welcome {
            if let Some(dir) = self.pending.as_ref() {
                let _ = fs::create_dir_all(dir);
                let _ = fs::write(dir.join("welcome-seen"), b"1");
            }
            self.welcome = false;
            self.opened = None;
            self.closing = None;
            ctx.request_repaint();
            return false;
        }
        true
    }

    pub fn visible(&self) -> bool {
        self.opened.is_some()
    }

    pub fn show(&mut self, ctx: &mut Context) -> bool {
        let now = ctx.time;
        let open = *self.opened.get_or_insert(now);
        let t = if ctx.theme.reduce_motion {
            if self.closing.is_some() {
                return self.finished(ctx);
            }
            1.
        } else if let Some(start) = self.closing {
            1. - stage::phase(now, start, 0.18)
        } else {
            stage::phase(now, open, 0.36)
        };
        if self.closing.is_some() && t <= 0.001 {
            return self.finished(ctx);
        }
        if t < 1. || self.closing.is_some() {
            ctx.request_repaint();
        }
        let screen = ctx.screen;
        let layer = ctx.layer(Id::new("news-scrim"), Order::Modal);
        let top = if chrome::OWN_FRAME { 36. } else { 0. };
        let body = sub(screen, 0., top, screen.width(), screen.height() - top);
        ctx.interact(Id::new("news-block"), body, screen, layer, Sense::Click);
        let blur = ctx.quality != Quality::Low;
        let mut background = ctx.painter(layer, screen);
        if blur && t > 0.01 {
            background.blur(body, 0., 4. * t);
        }
        background.fill(body, 0., Color::black(0.23 * t));
        drop(background);
        let skip = ctx.input.take_key(Key::Escape);
        let mut done = ctx.input.take_key(Key::Enter) || ctx.input.take_key(Key::Space)
            || (self.welcome && ctx.input.take_key(Key::Right));
        let mut back = self.welcome && ctx.input.take_key(Key::Left);
        welcome_panel("updated", screen, t, 0.)
            .material(Material { tint: Some(Color::hex(0x141619).fade(0.78)), tint_follow: 0., ..ctx.theme.thick })
            .order(Order::Popup)
            .show(ctx, |ui| {
                let a = ui.available();
                if self.welcome {
                    tour::slide(ui, a, self.slide, *self.slide_since.get_or_insert(now));
                    if self.slide > 0 {
                        back |= pill(ui, "tour-back", sub(a, 0., 310., 128., 50.), tr("Back"), None, false);
                    }
                } else {
                    let mark = Rect::from_center_size(vec2(a.center().x, a.top() + 27.), vec2(60., 60.));
                    chrome::app_mark(ui, mark);
                    ui.painter().stroke(mark, 13.5, 1., Color::white(0.22));
                    center(ui, sub(a, 0., 64., a.width(), 36.), tr("Release notes"), 26., Weight::Bold, Color::hex(0xe5e7ea));
                    center(ui, sub(a, 0., 100., a.width(), 22.), tr("Scroll down for previous versions"), 13., Weight::Medium, Color::hex(0xaaafb6));
                    let area = sub(a, 4., 128., a.width() - 8., 165.);
                    ui.in_rect(("history", open.to_bits()), area, |ui| {
                        ScrollArea::new().id("release-history").height(area.height()).fade(6., 14.).show(ui, |ui| {
                            ui.spacing = 0.;
                            for (version, body) in history() {
                                let title = tf("What’s new in {version}", &[("version", version)]);
                                let header = row(ui, 34.);
                                text(ui, header.translate(vec2(12., 0.)), &title, 16., Weight::Bold, WHITE);
                                for line in highlights(body) {
                                    let label = ui.layout_text(tr(line), &TextStyle::new(14.)
                                        .weight(Weight::Medium).wrap(area.width() - 58.));
                                    let r = row(ui, label.size.y + 12.);
                                    if !ui.clip.intersects(&r) { continue; }
                                    let y = r.center().y;
                                    ui.painter().icon(vec2(r.left() + 20., y), 16., Icon::Check, Color::hex(0xb6bfc9));
                                    ui.painter().text(vec2(r.left() + 40., y - label.size.y * 0.5), &label, Color::hex(0xd0d3d8));
                                }
                                ui.space(12.);
                            }
                        });
                    });
                }
                let x = if self.welcome && self.slide > 0 { 140. } else { 0. };
                done |= update_secondary(
                    ui,
                    sub(a, x, 306., a.width() - x, 58.),
                    if !self.welcome { tr("OK") } else if self.slide == 2 { tr("Continue") } else { tr("Next") },
                );
            });
        if self.welcome && !skip && self.closing.is_none() && (back || (done && self.slide < 2)) {
            self.slide = if back { self.slide.saturating_sub(1) } else { self.slide + 1 };
            self.slide_since = Some(now);
            ctx.request_repaint();
            return false;
        }
        done |= skip;
        if !self.welcome && (t >= 0.95 || done) {
            if let Some(dir) = self.pending.take() {
                remember_version(&dir, CURRENT_VERSION);
                let _ = fs::remove_file(dir.join("welcome-seen"));
            }
        }
        if done {
            self.closing.get_or_insert(now);
            ctx.request_repaint();
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_redirect_requires_our_stable_tag() {
        let url = "https://github.com/axeelit0/Spotirust/releases/tag/v0.3.0";
        assert_eq!(release_from_page(url).unwrap().tag_name, "v0.3.0");
        assert!(release_from_page(&url.replace("axeelit0", "other")).is_err());
        for suffix in ["-beta", "/extra", "?query", "#fragment"] {
            assert!(release_from_page(&format!("{url}{suffix}")).is_err());
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    #[test]
    #[ignore = "requires public GitHub access"]
    fn public_release_headers() {
        let client = http_client(18).unwrap();
        let release = public_latest(&client, "0.0.0").unwrap();
        let version = stable_version(&release).unwrap();
        release_asset(&release, &asset_name(&version), MAX_UPDATE_BYTES).unwrap();
        release_asset(&release, "SHA256SUMS.txt", 64 * 1024).unwrap();
    }

    #[test]
    fn updates_only_accept_stable_assets_from_our_repository() {
        let mut release: ReleaseJson = serde_json::from_str(r#"{"tag_name":"v0.2.8"}"#).unwrap();
        assert_eq!(stable_version(&release).as_deref(), Some("0.2.8"));
        let name = asset_name("0.2.8");
        release.assets.push(AssetJson {
            browser_download_url: format!("{DOWNLOAD_ROOT}/v0.2.8/{name}"),
            name: name.clone(), size: 1024,
        });
        assert!(release_asset(&release, &name, MAX_UPDATE_BYTES).is_ok());
        assert!(release_asset(&release, &name, 512).is_err());
        release.assets[0].browser_download_url = "https://example.org/file.exe".into();
        assert!(release_asset(&release, &name, MAX_UPDATE_BYTES).is_err());
        release.prerelease = true;
        assert!(stable_version(&release).is_none());
        release.prerelease = false;
        release.tag_name = "v0.2.11-hotfix".into();
        assert_eq!(stable_version(&release).as_deref(), Some("0.2.11-hotfix"));
        for tag in ["v0.2.9-beta", "v2.0", "v3.0.1/extra"] {
            release.tag_name = tag.into();
            assert!(stable_version(&release).is_none());
        }
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "requires packaged Windows release and previous portable"]
    fn packaged_upgrade_stages_and_rolls_back_on_failed_restart() {
        let packages = PathBuf::from(std::env::var_os("SPOTIRUST_TEST_PACKAGES").unwrap());
        let previous = PathBuf::from(std::env::var_os("SPOTIRUST_TEST_PREVIOUS").unwrap());
        let name = asset_name(CURRENT_VERSION);
        let file = packages.join(&name);
        let release = ReleaseJson {
            tag_name: format!("v{CURRENT_VERSION}"), draft: false, prerelease: false,
            assets: vec![AssetJson {
                name: name.clone(), size: file.metadata().unwrap().len(),
                browser_download_url: format!("{DOWNLOAD_ROOT}/v{CURRENT_VERSION}/{name}"),
            }],
        };
        let version = stable_version(&release).unwrap();
        assert!(version_newer(&version, "0.2.12"));
        let asset = release_asset(&release, &name, MAX_UPDATE_BYTES).unwrap();
        let sums = fs::read_to_string(packages.join("SHA256SUMS.txt")).unwrap();
        let sha256 = checksum_from_sums(&sums, &name).unwrap();
        let r = UpdateRelease {
            version, asset: name, url: asset.browser_download_url.clone(), size: asset.size, sha256,
        };
        let dir = std::env::temp_dir().join(format!("spotirust-upgrade-{}", unique_suffix()));
        fs::create_dir(&dir).unwrap();
        let target = dir.join("Spotirust.exe");
        fs::copy(&previous, &target).unwrap();
        let part = dir.join("download.part");
        assert_eq!(fs::copy(&file, &part).unwrap(), r.size);
        let digest = |path: &Path| ring::digest::digest(&ring::digest::SHA256, &fs::read(path).unwrap());
        let hash: String = digest(&part).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hash, r.sha256);
        let (stage, _, _) = finalize_update(&r, &part).unwrap();
        assert_eq!(digest(&stage).as_ref(), digest(&file).as_ref());
        let mut update = StagedUpdate {
            install: StagedInstall::ReplaceExe {
                stage, target: target.clone(), spawn: dir.join("absent.exe"), user_desktop: false,
            },
            cleanup: true,
        };
        assert!(update.install().unwrap_err().starts_with("launch updated version:"));
        assert_eq!(digest(&target).as_ref(), digest(&previous).as_ref());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn welcome_after_skin_selection_is_separate_from_upgrade_notes() {
        let dir = std::env::temp_dir().join(format!("spotirust-news-{}", unique_suffix()));
        assert_eq!(include_str!("../../../RELEASE_NOTES.md").lines().next(),
            Some(concat!("# Spotirust ", env!("CARGO_PKG_VERSION"))));
        assert!(News::welcome(dir.clone()).is_some());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("interface.json"), r#"{"skin":"Glass"}"#).unwrap();
        assert!(News::welcome(dir.clone()).is_some());
        assert!(!pending_news(&dir, CURRENT_VERSION));
        remember_version(&dir, "0.1.0");
        assert!(!News::welcome(dir.clone()).unwrap().welcome);
        remember_version(&dir, "0.1.1");
        assert!(!News::welcome(dir.clone()).unwrap().welcome);
        remember_version(&dir, CURRENT_VERSION);
        assert!(News::welcome(dir.clone()).is_none());
        remember_version(&dir, "0.1.2");
        assert!(!News::welcome(dir.clone()).unwrap().welcome);
        assert!(!pending_news(&dir, "0.1.2"));
        assert!(pending_news(&dir, "0.1.3"));
        assert_eq!(
            fs::read_to_string(dir.join("last-version")).unwrap(),
            "0.1.2"
        );
        remember_version(&dir, "0.1.3");
        assert!(!pending_news(&dir, "0.1.3"));
        assert!(!pending_news(&dir, "0.1.2"));
        assert!(!pending_news(&dir, "0.1.3"));
        remember_version(&dir, "0.1.4");
        assert!(!pending_news(&dir, "0.1.4"));
        remember_version(&dir, "0.2.11");
        assert!(!News::welcome(dir.clone()).unwrap().welcome);
        remember_version(&dir, "0.2.12");
        assert!(!News::welcome(dir.clone()).unwrap().welcome);
        remember_version(&dir, CURRENT_VERSION);
        assert!(News::welcome(dir.clone()).is_none());
        fs::remove_dir_all(dir).unwrap();
        let releases: Vec<_> = history().collect();
        let public = releases.iter().map(|r| r.0).collect::<Vec<_>>();
        assert!(public.windows(2).any(|p| p == ["0.3.0", "0.2.12"]));
        assert!(releases.iter().all(|(_, body)| highlights(body).next().is_some()));
        assert!(releases.windows(2).all(|p| version_newer(p[0].0, p[1].0)));
        assert_eq!(releases.last().unwrap().0, "0.1.0");
    }

    #[test]
    fn compares_versions() {
        assert!(version_newer("v0.2.0", "0.1.0"));
        assert!(version_newer("0.2.10", "0.2.9"));
        assert!(version_newer("0.2.11-hotfix", "0.2.11"));
        assert!(!version_newer("0.2.11", "0.2.11-hotfix"));
        assert!(version_newer("0.2.12", "0.2.11-hotfix"));
        assert!(!version_newer("v0.2.0", "0.2.0"));
        assert!(!version_newer("0.1.9", "0.2.0"));
        assert_eq!(parse_version("v1.2.3-beta"), (1, 2, 3));
    }

    #[test]
    fn parses_sha256sums() {
        let h = "a".repeat(64);
        let text = format!(
            "{h}  Spotirust-0.2.0-windows-x86_64.exe\n{}  *other.zip\n",
            "b".repeat(64)
        );
        assert_eq!(
            checksum_from_sums(&text, "Spotirust-0.2.0-windows-x86_64.exe").as_deref(),
            Some(h.as_str())
        );
        assert_eq!(checksum_from_sums(&text, "other.zip"), Some("b".repeat(64)));
        assert_eq!(checksum_from_sums(&text, "missing"), None);
        assert_eq!(checksum_from_sums("nothex  x", "x"), None);
    }

    #[test]
    fn asset_name_has_release_version() {
        let n = asset_name("0.2.0");
        assert!(n.contains("0.2.0"));
    }
}
