//! Tells Launch Services about the installed Hotline.app.
//!
//! An update swapped in place can leave the previous bundle's icon in the
//! Launch Services record, and notification banners draw that record's icon.
//! `LSRegisterURL` with `inUpdate` asks Launch Services to read the bundle's
//! Info.plist and icon again. Nothing else is touched. Whether already drawn
//! banners or the Dock pick up the change is up to macOS.
//!
//! It also reads and, only when the user asks in Settings, changes which app
//! opens `tg:` links. That scheme is fixed here: `http` and `https` are never
//! touched, and a link is handed only to the app the user picked.

use std::path::{Component, Path, PathBuf};

use block2::RcBlock;
use objc2::{
    class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyObject, Bool},
};
use objc2_foundation::NSString;

/// The only URL scheme whose default app Hotline reads or changes.
const LINK_SCHEME: &str = "tg";
const HOTLINE_ID: &str = "app.hotline.mac";

/// Registers the running app, if it is an installed Hotline.app. Called at the
/// top of `main`, before Cocoa starts and any notification can be posted.
pub fn register_running_app() {
    let Some(bundle) = std::env::current_exe().ok().and_then(|exe| exe.canonicalize().ok()) else { return };
    let Some(bundle) = installed_bundle(&bundle) else { return };
    if let Err(status) = register(&bundle) {
        // The path names the user's folders, so only the status is logged.
        log::warn!("Launch Services did not refresh Hotline ({status}); an old icon may linger.");
    }
}

/// `OSStatus LSRegisterURL(url, true)` for `bundle`. Shared by launch and the
/// updater after it swaps a new version in.
pub fn register(bundle: &Path) -> Result<(), i32> {
    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        /// `OSStatus LSRegisterURL(CFURLRef inURL, Boolean inUpdate)`. NSURL is toll-free bridged to CFURLRef.
        fn LSRegisterURL(url: *const AnyObject, update: u8) -> i32;
    }

    autoreleasepool(|_| unsafe {
        let Some(url) = bundle_url(bundle) else { return Err(-50) }; // paramErr
        match LSRegisterURL(Retained::as_ptr(&url), 1) {
            0 => Ok(()),
            status => Err(status),
        }
    })
}

/// An app registered for `tg:` links.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkApp {
    /// Bundle identifier. macOS keeps default apps by it, whatever the path.
    pub id: String,
    pub path: PathBuf,
}

impl LinkApp {
    /// The name Finder shows for the bundle.
    pub fn name(&self) -> String {
        self.path.file_stem().map_or_else(|| self.id.clone(), |name| name.to_string_lossy().into_owned())
    }

    pub fn is_hotline(&self) -> bool {
        self.id.eq_ignore_ascii_case(HOTLINE_ID)
    }

    pub fn same(&self, other: &LinkApp) -> bool {
        !self.id.is_empty() && self.id.eq_ignore_ascii_case(&other.id)
    }
}

/// Who opens `tg:` links right now, and who could.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkApps {
    pub default: Option<LinkApp>,
    /// This copy, when it is installed where macOS can keep opening it.
    pub hotline: Option<LinkApp>,
    /// Every other registered app, once each.
    pub others: Vec<LinkApp>,
}

/// Why macOS did not take a new default app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeError {
    Canceled,
    /// The app is gone or was replaced by another one since it was listed.
    Missing,
    Failed,
}

/// Ask macOS again; nothing is cached. Reads only, so it may run off the UI thread.
pub fn link_apps() -> LinkApps {
    let (default, all) = autoreleasepool(|_| unsafe {
        let Some(probe) = link_url(&format!("{LINK_SCHEME}://resolve")) else { return (None, Vec::new()) };
        let workspace: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
        let default: Option<Retained<AnyObject>> = msg_send![&workspace, URLForApplicationToOpenURL: &*probe];
        let urls: Option<Retained<AnyObject>> = msg_send![&workspace, URLsForApplicationsToOpenURL: &*probe];
        let mut all = Vec::new();
        if let Some(urls) = urls {
            let count: usize = msg_send![&urls, count];
            for ix in 0..count {
                let url: Retained<AnyObject> = msg_send![&urls, objectAtIndex: ix];
                all.extend(app_at(&url));
            }
        }
        (default.and_then(|url| app_at(&url)), all)
    });
    let hotline = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.canonicalize().ok())
        .and_then(|exe| installed_bundle(&exe))
        .map(|path| LinkApp { id: HOTLINE_ID.to_string(), path });
    LinkApps { default, hotline, others: other_apps(all) }
}

/// Button and row names: two apps with one name, or a name that reads like one
/// of our own choices, also show their identifier.
pub fn labels(apps: &[LinkApp]) -> Vec<String> {
    let names: Vec<String> = apps.iter().map(LinkApp::name).collect();
    let unclear = |name: &String| {
        names.iter().filter(|other| *other == name).count() > 1
            || ["hotline", "cancel", "ok"].iter().any(|own| name.eq_ignore_ascii_case(own))
    };
    apps.iter()
        .zip(&names)
        .map(|(app, name)| if unclear(name) { format!("{name} ({})", app.id) } else { name.clone() })
        .collect()
}

/// Make `app` the default for `tg:` links. macOS may ask the user first, so
/// this can take as long as they do. Call on the main thread, only for a click,
/// and read `link_apps` afterwards: that is the truth, not this answer.
pub async fn set_default_link_app(app: &LinkApp) -> Result<(), ChangeError> {
    let (sender, receiver) = async_channel::bounded(1);
    {
        // Runs on a queue of macOS's choosing; only the sender crosses threads.
        let done = RcBlock::new(move |error: *mut AnyObject| {
            let result = if error.is_null() {
                Ok(())
            } else {
                let code: isize = unsafe { msg_send![error, code] };
                match code {
                    // NSUserCancelledError, userCanceledErr
                    3072 | -128 => Err(ChangeError::Canceled),
                    _ => Err(ChangeError::Failed),
                }
            };
            let _ = sender.try_send(result);
        });
        let started = autoreleasepool(|_| unsafe {
            let Some(target) = bundle_url(&app.path).filter(|url| app_at(url).is_some_and(|found| found.same(app))) else {
                return false;
            };
            let workspace: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
            let scheme = NSString::from_str(LINK_SCHEME);
            let _: () = msg_send![
                &workspace,
                setDefaultApplicationAtURL: &*target,
                toOpenURLsWithScheme: &*scheme,
                completionHandler: &*done
            ];
            true
        });
        if !started {
            return Err(ChangeError::Missing);
        }
    }
    receiver.recv().await.unwrap_or(Err(ChangeError::Failed))
}

/// Hand one link to one other app, never to whatever the default is. True once
/// macOS has opened it. Call on the main thread. The link is not logged.
pub async fn open_in(url: &str, app: &LinkApp) -> bool {
    // Hotline handing itself a link would only come straight back.
    if app.is_hotline() {
        return false;
    }
    let (sender, receiver) = async_channel::bounded(1);
    {
        let done = RcBlock::new(move |_app: *mut AnyObject, error: *mut AnyObject| {
            let _ = sender.try_send(error.is_null());
        });
        let started = autoreleasepool(|_| unsafe {
            let Some(target) = bundle_url(&app.path).filter(|url| app_at(url).is_some_and(|found| found.same(app))) else {
                return false;
            };
            let Some(link) = link_url(url) else { return false };
            let links: Retained<AnyObject> = msg_send![class!(NSArray), arrayWithObject: &*link];
            let options: Retained<AnyObject> = msg_send![class!(NSWorkspaceOpenConfiguration), configuration];
            let workspace: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
            let _: () = msg_send![
                &workspace,
                openURLs: &*links,
                withApplicationAtURL: &*target,
                configuration: &*options,
                completionHandler: &*done
            ];
            true
        });
        if !started {
            return false;
        }
    }
    receiver.recv().await.unwrap_or(false)
}

fn bundle_url(path: &Path) -> Option<Retained<AnyObject>> {
    let path = NSString::from_str(&path.to_string_lossy());
    unsafe { msg_send![class!(NSURL), fileURLWithPath: &*path, isDirectory: Bool::YES] }
}

fn link_url(text: &str) -> Option<Retained<AnyObject>> {
    let text = NSString::from_str(text);
    unsafe { msg_send![class!(NSURL), URLWithString: &*text] }
}

/// The app bundle at a file URL, as it is on disk now.
fn app_at(url: &AnyObject) -> Option<LinkApp> {
    unsafe {
        let path: Option<Retained<NSString>> = msg_send![url, path];
        let bundle: Option<Retained<AnyObject>> = msg_send![class!(NSBundle), bundleWithURL: url];
        let bundle = bundle?;
        let id: Option<Retained<NSString>> = msg_send![&bundle, bundleIdentifier];
        Some(LinkApp { id: id.map(|id| id.to_string()).unwrap_or_default(), path: PathBuf::from(path?.to_string()) })
    }
}

/// Registered apps without Hotline's own copies, unidentifiable bundles and
/// second copies of the same app.
fn other_apps(all: Vec<LinkApp>) -> Vec<LinkApp> {
    let mut out: Vec<LinkApp> = Vec::new();
    for app in all {
        if !app.id.is_empty() && !app.is_hotline() && !out.iter().any(|have| have.same(&app)) {
            out.push(app);
        }
    }
    out
}

/// The `.app` holding `exe` (canonical) when it is a packaged Hotline outside
/// build folders, disk images, Gatekeeper translocation, the Trash and
/// temporary folders. Cargo and test binaries aren't named `Hotline`.
fn installed_bundle(exe: &Path) -> Option<PathBuf> {
    let bundle = exe.ancestors().nth(3)?;
    let layout_ok = exe.is_absolute()
        && exe.file_name()? == "Hotline"
        && exe.parent()?.file_name()? == "MacOS"
        && exe.parent()?.parent()?.file_name()? == "Contents"
        && bundle.extension()? == "app";
    // Anything inside another bundle is a helper or build product.
    let nested = bundle.parent()?.ancestors().any(|a| a.extension().is_some_and(|e| e == "app"));
    let text = bundle.to_string_lossy();
    let transient = ["/Volumes/", "/tmp/", "/private/tmp/", "/var/folders/", "/private/var/folders/"]
        .iter()
        .any(|prefix| text.starts_with(prefix))
        || text.contains("/AppTranslocation/");
    let development = bundle.components().any(|c| {
        matches!(c, Component::Normal(name) if ["target", "dist", ".Trash", "DerivedData"].iter().any(|d| name == *d))
    });
    (layout_ok && !nested && !transient && !development).then(|| bundle.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(exe: &str) -> Option<PathBuf> {
        installed_bundle(Path::new(exe))
    }

    #[test]
    fn accepts_installed_hotline() {
        for root in ["/Applications", "/Users/someone/Applications"] {
            let exe = format!("{root}/Hotline.app/Contents/MacOS/Hotline");
            assert_eq!(bundle(&exe), Some(PathBuf::from(format!("{root}/Hotline.app"))), "{exe}");
        }
    }

    #[test]
    fn rejects_cargo_test_and_odd_layouts() {
        for exe in [
            "/Users/someone/hotline/target/release/hotline",
            "/Users/someone/hotline/target/debug/deps/hotline-0123456789abcdef",
            "Hotline.app/Contents/MacOS/Hotline",
            "/Applications/Hotline.app/Contents/MacOS/Helper",
            "/Applications/Hotline.app/Contents/Resources/Hotline",
            "/Applications/Hotline/Contents/MacOS/Hotline",
            "/MacOS/Hotline",
            "/Applications/Other.app/Contents/Helpers/Hotline.app/Contents/MacOS/Hotline",
        ] {
            assert_eq!(bundle(exe), None, "{exe}");
        }
    }

    #[test]
    fn rejects_development_dmg_and_translocated_copies() {
        for exe in [
            "/Users/someone/hotline/dist/Hotline.app/Contents/MacOS/Hotline",
            "/Users/someone/hotline/target/release/bundle/osx/Hotline.app/Contents/MacOS/Hotline",
            "/Users/someone/Library/Developer/Xcode/DerivedData/x/Hotline.app/Contents/MacOS/Hotline",
            "/Users/someone/.Trash/Hotline.app/Contents/MacOS/Hotline",
            "/Volumes/Hotline/Hotline.app/Contents/MacOS/Hotline",
            "/private/var/folders/ab/xyz/T/AppTranslocation/ID/d/Hotline.app/Contents/MacOS/Hotline",
            "/private/var/folders/ab/xyz/T/.tmpABC/Hotline.app/Contents/MacOS/Hotline",
            "/private/tmp/Hotline.app/Contents/MacOS/Hotline",
            "/tmp/Hotline.app/Contents/MacOS/Hotline",
        ] {
            assert_eq!(bundle(exe), None, "{exe}");
        }
    }

    fn app(id: &str, path: &str) -> LinkApp {
        LinkApp { id: id.into(), path: path.into() }
    }

    #[test]
    fn other_apps_leave_out_hotline_and_second_copies() {
        let telegram = app("ru.keepcoder.Telegram", "/Applications/Telegram.app");
        let listed = other_apps(vec![
            app("app.hotline.mac", "/Applications/Hotline.app"),
            app("App.Hotline.Mac", "/Users/someone/Applications/Hotline.app"),
            telegram.clone(),
            app("RU.keepcoder.telegram", "/Volumes/Telegram/Telegram.app"),
            app("", "/Applications/Broken.app"),
            app("com.tdesktop.Telegram", "/Applications/Telegram Desktop.app"),
        ]);
        assert_eq!(listed, [telegram, app("com.tdesktop.Telegram", "/Applications/Telegram Desktop.app")]);
        // Without an identifier nothing can be verified, not even against itself.
        assert!(!app("", "/A.app").same(&app("", "/A.app")));
    }

    #[test]
    fn labels_tell_same_named_apps_apart() {
        let apps = [
            app("a.one", "/Applications/Telegram.app"),
            app("a.two", "/Users/someone/Applications/Telegram.app"),
            app("a.three", "/Applications/Telegram Lite.app"),
            app("a.four", "/Applications/Cancel.app"),
        ];
        assert_eq!(labels(&apps), ["Telegram (a.one)", "Telegram (a.two)", "Telegram Lite", "Cancel (a.four)"]);
    }

    /// Reads this Mac's registrations and changes nothing.
    #[test]
    fn registered_apps_can_be_read() {
        let apps = link_apps();
        assert_eq!(apps.hotline, None, "a test binary is never offered as a default app");
        assert!(apps.others.iter().all(|app| !app.is_hotline() && !app.id.is_empty()));
    }

    #[test]
    fn a_link_never_goes_to_hotline_or_a_missing_app() {
        use futures::executor::block_on;
        let link = "tg://resolve?domain=example";
        assert!(!block_on(open_in(link, &app(HOTLINE_ID, "/Applications/Hotline.app"))));
        let gone = app("com.example.gone", "/nonexistent/Gone.app");
        assert!(!block_on(open_in(link, &gone)));
        assert_eq!(block_on(set_default_link_app(&gone)), Err(ChangeError::Missing));
    }

    /// The test binary itself is never registered.
    #[test]
    fn running_tests_are_not_an_installed_app() {
        let exe = std::env::current_exe().unwrap().canonicalize().unwrap();
        assert_eq!(installed_bundle(&exe), None);
    }
}
