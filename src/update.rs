//! Self-update from GitHub releases.
//!
//! The app checks GitHub for a newer release. Once the user approves that
//! version, it downloads the DMG, checks that the app inside is signed by
//! the same developer, swaps the bundle in place and relaunches. All of it
//! runs on a background thread and reports progress to the UI.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use serde_json::Value;
use sha2::{Digest, Sha256};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const RELEASES_URL: &str = "https://api.github.com/repos/rohanphw/hotline/releases/latest";
/// Updates must be signed by the same Developer ID team as this app.
const TEAM_ID: &str = "L75A27832H";
const BUNDLE_ID: &str = "app.hotline.mac";
/// No installer is anywhere near this big; a larger download is a broken feed.
const MAX_DOWNLOAD: u64 = 1 << 30;

/// Set while the app bundle is being replaced, so quitting can wait for the
/// swap to finish instead of interrupting it halfway.
pub static INSTALLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Checking,
    UpToDate,
    Available { version: String },
    Downloading { version: String, received: u64, total: u64 },
    Installing { version: String },
    /// The new version is in place; the app should quit so it can relaunch.
    Ready { version: String, bundle: PathBuf },
    Failed(String),
}

/// The version this build reports. Debug builds can pretend to be older to
/// exercise the updater.
pub fn current_version() -> String {
    if cfg!(debug_assertions) {
        if let Ok(version) = std::env::var("HOTLINE_FAKE_VERSION") {
            return version;
        }
    }
    CURRENT_VERSION.to_string()
}

fn feed_url() -> String {
    if cfg!(debug_assertions) {
        if let Ok(url) = std::env::var("HOTLINE_UPDATE_FEED") {
            return url;
        }
    }
    RELEASES_URL.to_string()
}

/// True when a debug build was pointed at a test feed.
pub fn has_test_feed() -> bool {
    cfg!(debug_assertions) && std::env::var("HOTLINE_UPDATE_FEED").is_ok()
}

/// Check for an update. Install only if the latest version was explicitly approved.
/// Runs on its own thread; events arrive on the returned channel.
pub fn run(approved_version: Option<String>) -> async_channel::Receiver<Event> {
    let (tx, rx) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("updater".into())
        .spawn(move || {
            let send = |event: Event| {
                let _ = tx.send_blocking(event);
            };
            send(Event::Checking);
            send(check_and_install(approved_version.as_deref(), &send).unwrap_or_else(Event::Failed));
        })
        .ok();
    rx
}

/// A terminal check result stops the updater before any download.
fn check_result(latest: &str, current: &str, approved: Option<&str>) -> Option<Event> {
    if !is_newer(latest, current) {
        return Some(Event::UpToDate);
    }
    (approved != Some(latest)).then(|| Event::Available { version: latest.to_owned() })
}

fn check_and_install(approved: Option<&str>, send: &dyn Fn(Event)) -> Result<Event, String> {
    let release = latest_release()?;
    // Tidy up after any interrupted update, whether or not there is a new one.
    let dir = cache_dir();
    if dir.exists() {
        sweep(&dir);
    }
    if let Some(event) = check_result(&release.version, &current_version(), approved) {
        return Ok(event);
    }
    send(Event::Downloading { version: release.version.clone(), received: 0, total: release.size });
    let bundle = installed_bundle()?;
    let version = release.version.clone();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't prepare the update folder: {e}"))?;
    // The process id keeps two running copies of the app out of each other's way.
    let dmg = dir.join(format!("Hotline-{version}-{}.dmg", std::process::id()));
    let result = download(&release, &dmg, send).and_then(|()| {
        send(Event::Installing { version: version.clone() });
        INSTALLING.store(true, std::sync::atomic::Ordering::SeqCst);
        let installed = install(&dmg, &bundle, &version);
        INSTALLING.store(false, std::sync::atomic::Ordering::SeqCst);
        installed
    });
    let _ = std::fs::remove_file(&dmg);
    result?;
    Ok(Event::Ready { version, bundle })
}

/// Clear out what an interrupted update left behind: downloads, and disk
/// images that are still mounted. Each is named after the process that made
/// it, and those of a copy of the app that is still running are left alone.
fn sweep(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let owner = name.trim_end_matches(".dmg").rsplit('-').next().and_then(|pid| pid.parse::<i32>().ok());
        if owner.is_some_and(|pid| pid > 0 && unsafe { libc::kill(pid, 0) } == 0) {
            continue;
        }
        if name.starts_with("mount") {
            let _ = run_tool("/usr/bin/hdiutil", &["detach", &path.to_string_lossy(), "-force"]);
            let _ = std::fs::remove_dir(&path);
        } else if name.ends_with(".dmg") {
            let _ = std::fs::remove_file(&path);
        }
    }
}

struct Release {
    version: String,
    url: String,
    size: u64,
    digest: Option<String>,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .user_agent(&format!("Hotline/{CURRENT_VERSION}"))
        .build()
}

fn latest_release() -> Result<Release, String> {
    let response = agent()
        .get(&feed_url())
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(code, _) => format!("GitHub answered with status {code}"),
            other => format!("Couldn't reach GitHub: {other}"),
        })?;
    let body = response.into_string().map_err(|e| format!("Unreadable release info: {e}"))?;
    let release: Value = serde_json::from_str(&body).map_err(|e| format!("Unreadable release info: {e}"))?;
    parse_release(&release, has_test_feed())
}

/// Pick the version and installer out of GitHub's description of a release.
/// Plain http is only acceptable from a local test feed.
fn parse_release(release: &Value, allow_http: bool) -> Result<Release, String> {
    let tag = release["tag_name"].as_str().unwrap_or("");
    let version = tag.strip_prefix('v').unwrap_or(tag).to_string();
    if release["draft"] == true || release["prerelease"] == true
        || !version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || parse_version(&version).is_none()
    {
        return Err("The latest release has no usable version number".into());
    }
    let installer = format!("Hotline-{version}.dmg");
    let asset = release["assets"]
        .as_array()
        .and_then(|assets| assets.iter().find(|a| a["name"] == installer))
        .ok_or("The latest release has no installer attached")?;
    let url = asset["browser_download_url"].as_str().unwrap_or("").to_string();
    if !(url.starts_with("https://") || (allow_http && url.starts_with("http://"))) {
        return Err("The latest release has no usable download link".into());
    }
    let digest = match &asset["digest"] {
        Value::Null if allow_http => None,
        Value::String(value) if value.starts_with("sha256:") && value.len() == 71
            && value[7..].bytes().all(|b| b.is_ascii_hexdigit()) => Some(value[7..].to_ascii_lowercase()),
        _ => return Err("The installer has no usable SHA-256 checksum".into()),
    };
    Ok(Release { version, url, size: asset["size"].as_u64().unwrap_or(0), digest })
}

fn download(release: &Release, to: &Path, send: &dyn Fn(Event)) -> Result<(), String> {
    // GitHub redirects asset links to its file store; the agent follows that.
    let response = agent().get(&release.url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("Download failed with status {code}"),
        other => format!("Download failed: {other}"),
    })?;
    // The size GitHub lists for the installer is the one to trust; the header
    // only stands in when the feed doesn't give one.
    let total = match release.size {
        0 => response.header("Content-Length").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0),
        size => size,
    };
    if total > MAX_DOWNLOAD {
        return Err("The update is implausibly large".into());
    }
    save_download(release, to, send, total, response.into_reader())
}

fn save_download(release: &Release, to: &Path, send: &dyn Fn(Event), total: u64, mut reader: impl Read) -> Result<(), String> {
    let save_error = |e: std::io::Error| format!("Couldn't save the update: {e}");
    let mut file = std::fs::File::create_new(to).map_err(save_error)?;

    let mut received = 0u64;
    let mut buffer = vec![0u8; 64 * 1024];
    let mut last_report = Instant::now();
    let progress = |received| Event::Downloading { version: release.version.clone(), received, total };
    let mut hash = Sha256::new();
    loop {
        let n = reader.read(&mut buffer).map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buffer[..n]).map_err(save_error)?;
        hash.update(&buffer[..n]);
        received += n as u64;
        if received > if total > 0 { total } else { MAX_DOWNLOAD } {
            return Err("The update is larger than expected".into());
        }
        if last_report.elapsed() >= Duration::from_millis(60) {
            last_report = Instant::now();
            send(progress(received));
        }
    }
    file.sync_all().map_err(save_error)?;
    if total > 0 && received != total {
        return Err("Download was incomplete".into());
    }
    if let Some(expected) = &release.digest {
        let checksum: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        if checksum != *expected {
            return Err("The download doesn't match the GitHub checksum".into());
        }
    }
    send(progress(received));
    Ok(())
}

/// The `.app` this process is running from, if it can be replaced.
fn installed_bundle() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let bundle = exe
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
        .ok_or("Updates need Hotline to run as an app")?;
    let text = bundle.to_string_lossy();
    if text.contains("/AppTranslocation/") || text.starts_with("/Volumes/") {
        return Err("Move Hotline to your Applications folder to get updates".into());
    }
    let parent = bundle.parent().ok_or("Unexpected app location")?;
    tempfile::tempfile_in(parent).map_err(|_| "Hotline can't write to the folder it is installed in")?;
    Ok(bundle)
}

fn tool_output(tool: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(tool).args(args).output().map_err(|e| format!("{tool}: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        let detail = String::from_utf8_lossy(&output.stderr);
        Err(detail.lines().last().unwrap_or("failed").trim().to_string())
    }
}

fn run_tool(tool: &str, args: &[&str]) -> Result<(), String> {
    tool_output(tool, args).map(|_| ())
}

fn with_mounted_app(dmg: &Path, check: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    let mount = dmg.with_file_name(format!("mount-{}", std::process::id()));
    let mount_arg = mount.to_string_lossy().into_owned();
    std::fs::create_dir_all(&mount).map_err(|e| format!("Couldn't prepare the update folder: {e}"))?;
    let dmg_arg = dmg.to_string_lossy();
    let attached = run_tool(
        "/usr/bin/hdiutil",
        &["attach", &dmg_arg, "-nobrowse", "-readonly", "-noautoopen", "-mountpoint", &mount_arg],
    )
    .map_err(|e| format!("Couldn't open the update: {e}"));

    let result = attached.and_then(|()| {
        let result = check(&mount.join("Hotline.app"));
        let detach = run_tool("/usr/bin/hdiutil", &["detach", &mount_arg])
            .or_else(|_| run_tool("/usr/bin/hdiutil", &["detach", &mount_arg, "-force"]));
        result.and(detach.map_err(|e| format!("Couldn't detach the update: {e}")))
    });
    // Only succeeds once the image is detached, so a stuck mount is never emptied.
    let _ = std::fs::remove_dir(&mount);
    result
}

/// What an update must satisfy: this app, signed with a Developer ID
/// certificate issued by Apple to our team. The two certificate fields are
/// Apple's markers for the Developer ID authority and a Developer ID
/// Application certificate; without them a development or ad-hoc signature
/// naming the same team would pass.
fn signing_requirement() -> String {
    format!(
        "=anchor apple generic and identifier \"{BUNDLE_ID}\" \
         and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
         and certificate leaf[subject.OU] = \"{TEAM_ID}\""
    )
}

fn install(dmg: &Path, bundle: &Path, version: &str) -> Result<(), String> {
    let parent = bundle.parent().ok_or("Unexpected app location")?;
    let work = tempfile::tempdir_in(parent).map_err(|e| format!("Couldn't stage the update: {e}"))?;
    let staged = work.path().join("Hotline.app");
    with_mounted_app(dmg, |source| {
        // A link would have the checks below pass on whatever it points at.
        if !std::fs::symlink_metadata(source).is_ok_and(|m| m.file_type().is_dir()) {
            return Err("The update doesn't contain Hotline".into());
        }
        run_tool("/usr/bin/ditto", &[&source.to_string_lossy(), &staged.to_string_lossy()])
            .map_err(|e| format!("Couldn't copy the update: {e}"))
    })?;

    verify(&staged, version)?;
    if !is_newer(version, &current_version()) {
        return Err("The update isn't newer than this version, so it was not installed".into());
    }
    swap(&staged, bundle)?;
    // The swap exchanges two directories under one path without Launch
    // Services seeing it, so its record can keep the previous icon. A failure
    // only risks the old icon; the relaunched app registers again too.
    if let Err(status) = crate::launch_services::register(bundle) {
        // The path names the user's folders, so only the status is logged.
        log::warn!("Launch Services did not refresh the updated app ({status}); its old icon may linger.");
    }
    Ok(())
}

/// Check the copy that is about to be installed, not the disk image it came
/// from, so nothing can change between the check and the swap.
fn verify(app: &Path, expected: &str) -> Result<(), String> {
    let path = app.to_string_lossy();
    run_tool("/usr/bin/codesign", &["--verify", "--deep", "--strict", "-R", &signing_requirement(), &path])
        .map_err(|_| "The update's signature couldn't be verified, so it was not installed".to_string())?;

    let plist = app.join("Contents/Info.plist");
    let version = tool_output(
        "/usr/bin/plutil",
        &["-extract", "CFBundleShortVersionString", "raw", "-o", "-", &plist.to_string_lossy()],
    )
    .map_err(|_| "The update has no version number, so it was not installed".to_string())?;
    if version != expected {
        return Err("The installer version doesn't match the GitHub release".into());
    }
    Ok(())
}

/// Put `staged` where `bundle` is, leaving the old version at `staged`.
fn swap(staged: &Path, bundle: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|e| e.to_string());
    let (from, to) = (c_path(staged)?, c_path(bundle)?);
    // Exchange the two in one step, so there is never a moment with no app
    // at the installed path.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) } == 0 {
        return Ok(());
    }
    // Not every filesystem can exchange; fall back to moving one at a time.
    let previous = bundle.with_file_name(format!(".Hotline-previous-{}.app", std::process::id()));
    std::fs::rename(bundle, &previous).map_err(|e| format!("Couldn't replace the app: {e}"))?;
    if let Err(error) = std::fs::rename(staged, bundle) {
        // Put the old version back rather than leaving nothing installed.
        let _ = std::fs::rename(&previous, bundle);
        return Err(format!("Couldn't replace the app: {error}"));
    }
    let _ = std::fs::rename(&previous, staged);
    Ok(())
}

/// Start the freshly installed app as soon as this process has exited.
pub fn relaunch_after_exit(bundle: &Path) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    // Gives up after a minute: if the app never quits there is nothing to reopen.
    let script = format!(
        "n=0; while /bin/kill -0 {pid} 2>/dev/null; do \
         n=$((n+1)); [ $n -gt 600 ] && exit 0; /bin/sleep 0.1; done; /usr/bin/open \"$0\"",
        pid = std::process::id()
    );
    Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own group, so a signal aimed at the quitting app doesn't take it too.
        .process_group(0)
        .spawn().map(|_| ())
}

fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("Hotline").join("update")
}

fn parse_version(text: &str) -> Option<Vec<u64>> {
    let core = text.trim_start_matches('v').split(['-', '+']).next()?;
    let parts: Option<Vec<u64>> = core.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| !p.is_empty())
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => {
            let len = a.len().max(b.len());
            let pad = |v: Vec<u64>| (0..len).map(|i| v.get(i).copied().unwrap_or(0)).collect::<Vec<_>>();
            pad(a) > pad(b)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Event, check_result, is_newer, parse_release, signing_requirement};

    #[test]
    #[ignore = "downloads the latest GitHub DMG and mounts it read-only on macOS"]
    fn verifies_published_release_without_installing() -> Result<(), String> {
        assert!(!super::has_test_feed(), "Unset HOTLINE_UPDATE_FEED to check GitHub");
        let release = super::latest_release()?;
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let dmg = dir.path().join("Hotline.dmg");
        super::download(&release, &dmg, &|_| {})?;
        super::with_mounted_app(&dmg, |app| super::verify(app, &release.version))?;
        eprintln!("Verified {} ({} bytes)", release.url, release.size);
        Ok(())
    }

    /// The PNG `iconutil` stored for one icon size, by its four-letter type.
    fn icns_png<'a>(icns: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
        if icns.get(..4)? != b"icns" {
            return None;
        }
        let mut at = 8;
        while at + 8 <= icns.len() {
            let len = u32::from_be_bytes(icns[at + 4..at + 8].try_into().ok()?) as usize;
            if len < 8 || at + len > icns.len() {
                return None;
            }
            if &icns[at..at + 4] == kind {
                return Some(&icns[at + 8..at + len]);
            }
            at += len;
        }
        None
    }

    /// Notification Center draws the bundle's icon file, never the runtime
    /// Dock image, so a stale icon resource would show old art on banners
    /// while the Dock of a `cargo run` build looked right. The bundle, its
    /// Info.plist and the DMG volume icon all name `HotlineGhost.icns`.
    #[test]
    fn bundled_icon_is_the_winking_ghost() {
        let script = include_str!("../scripts/bundle.sh");
        assert!(script.contains(r#"cp assets/Hotline.icns "$app/Contents/Resources/HotlineGhost.icns""#));
        assert!(script.contains("<key>CFBundleIconFile</key><string>HotlineGhost</string>"));
        assert!(script.contains("<key>CFBundleIdentifier</key><string>app.hotline.mac</string>"));
        assert!(script.contains(r#"rm -rf "$app""#), "a rebuilt bundle must not keep old resources");
        assert!(!script.contains("Resources/Hotline.icns"));
        let package = include_str!("../scripts/package.sh");
        assert!(package.contains(r#"-D icon="$app/Contents/Resources/HotlineGhost.icns""#));
        assert!(!package.contains("Resources/Hotline.icns"));

        let icns = include_bytes!("../assets/Hotline.icns");
        let png = [b"ic10", b"ic14", b"ic09"]
            .into_iter()
            .find_map(|kind| icns_png(icns, kind))
            .expect("Hotline.icns has a large PNG rendition");
        let packaged = image::load_from_memory(png).expect("readable icns PNG").to_rgba8();
        let source = image::load_from_memory(include_bytes!("../assets/icon.png")).expect("readable icon.png").to_rgba8();
        let source = if source.dimensions() == packaged.dimensions() {
            source
        } else {
            image::imageops::resize(&source, packaged.width(), packaged.height(), image::imageops::FilterType::Lanczos3)
        };
        let premultiplied = |p: &image::Rgba<u8>| {
            let alpha = p[3] as f64 / 255.0;
            [p[0] as f64 * alpha, p[1] as f64 * alpha, p[2] as f64 * alpha, p[3] as f64]
        };
        let (mut diff, mut tinted) = (0.0, 0usize);
        for (packed, wanted) in packaged.pixels().zip(source.pixels()) {
            let (a, b) = (premultiplied(packed), premultiplied(wanted));
            diff += a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f64>();
            // The ghost is black and white; the retired art was blue.
            if packed[3] > 128 && (packed[2] as i32 - packed[0] as i32).abs() > 40 {
                tinted += 1;
            }
        }
        let mean = diff / (packaged.width() as f64 * packaged.height() as f64 * 4.0);
        assert!(mean < 2.0, "Hotline.icns differs from icon.png (mean {mean:.2}); rerun scripts/make_art.py");
        assert_eq!(tinted, 0, "Hotline.icns has coloured pixels; the app icon is black and white");
    }

    #[test]
    fn swaps_bundles_and_cleans_up_the_previous_copy() {
        let parent = tempfile::tempdir().unwrap();
        let bundle = parent.path().join("Hotline.app");
        let work = tempfile::tempdir_in(parent.path()).unwrap();
        let staged = work.path().join("Hotline.app");
        for (path, contents) in [(&bundle, "old"), (&staged, "new")] {
            std::fs::create_dir(path).unwrap();
            std::fs::write(path.join("version"), contents).unwrap();
        }
        super::swap(&staged, &bundle).unwrap();
        assert_eq!(std::fs::read_to_string(staged.join("version")).unwrap(), "old");
        drop(work);
        assert!(!staged.exists());
        assert_eq!(std::fs::read_to_string(bundle.join("version")).unwrap(), "new");
    }

    #[test]
    fn only_the_approved_newer_version_can_start_downloading() {
        let offer = Some(Event::Available { version: "1.2".into() });
        assert_eq!(check_result("1.2", "1.0", None), offer);
        assert_eq!(check_result("1.2", "1.0", Some("1.1")), offer);
        assert_eq!(check_result("1.2", "1.0", Some("1.2")), None);
        assert_eq!(check_result("1.2", "1.2", None), Some(Event::UpToDate));
        assert_eq!(check_result("1.1", "1.2", Some("1.1")), Some(Event::UpToDate));
    }

    #[test]
    fn compares_versions_numerically() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(!is_newer("garbage", "0.1.0"));
        assert!(!is_newer("", "0.1.0"));
    }

    fn release(tag: &str, url: &str) -> serde_json::Value {
        json!({
            "tag_name": tag,
            "assets": [
                { "name": "notes.txt", "browser_download_url": "https://example.com/notes.txt", "size": 3 },
                { "name": "Hotline-0.2.0.dmg", "browser_download_url": url, "size": 1234,
                  "digest": "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" },
            ],
        })
    }

    #[test]
    fn reads_a_release() {
        let parsed = parse_release(&release("v0.2.0", "https://example.com/Hotline-0.2.0.dmg"), false).unwrap();
        assert_eq!(parsed.version, "0.2.0");
        assert_eq!(parsed.url, "https://example.com/Hotline-0.2.0.dmg");
        assert_eq!(parsed.size, 1234);
    }

    #[test]
    fn selects_only_the_stable_release_installer() {
        let mut feed = release("v0.2.0", "https://example.com/Hotline-0.2.0.dmg");
        feed["assets"][0]["name"] = json!("other.dmg");
        assert_eq!(parse_release(&feed, false).unwrap().size, 1234);
        for tag in ["v0.2.1", "v0.2.0-rc1", "v0.2.0+extra/../file"] {
            feed["tag_name"] = json!(tag);
            assert!(parse_release(&feed, false).is_err());
        }
        feed["tag_name"] = json!("v0.2.0");
        feed["prerelease"] = json!(true);
        assert!(parse_release(&feed, false).is_err());
        feed["prerelease"] = json!(false);
        feed["assets"][1]["digest"] = json!(null);
        assert!(parse_release(&feed, false).is_err());
    }

    #[test]
    fn checks_download_contents_before_mounting() {
        let feed = release("v0.2.0", "https://example.com/Hotline-0.2.0.dmg");
        let parsed = parse_release(&feed, false).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let save = |name: &str, bytes: &[u8]| super::save_download(&parsed, &dir.path().join(name), &|_| {}, 3, bytes);
        save("good", b"abc").unwrap();
        assert!(save("corrupt", b"abd").unwrap_err().contains("checksum"));
        assert!(save("short", b"ab").unwrap_err().contains("incomplete"));
        assert!(save("long", b"abcd").unwrap_err().contains("larger"));
    }

    #[test]
    fn rejects_unusable_releases() {
        assert!(parse_release(&release("nightly", "https://example.com/a.dmg"), false).is_err());
        assert!(parse_release(&json!({ "tag_name": "v0.2.0", "assets": [] }), false).is_err());
        assert!(parse_release(&json!({ "message": "rate limited" }), false).is_err());
        assert!(parse_release(&release("v0.2.0", ""), true).is_err());
        assert!(parse_release(&release("v0.2.0", "file:///tmp/a.dmg"), true).is_err());
    }

    #[test]
    fn plain_http_is_for_test_feeds_only() {
        let insecure = release("v0.2.0", "http://127.0.0.1:8000/Hotline-0.2.0.dmg");
        assert!(parse_release(&insecure, false).is_err());
        assert!(parse_release(&insecure, true).is_ok());
    }

    /// The system must accept the requirement as written, or every update
    /// would be turned away.
    #[test]
    fn signing_requirement_compiles() {
        let requirement = signing_requirement();
        let output = std::process::Command::new("/usr/bin/csreq").args(["-r", &requirement, "-t"]).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
}
