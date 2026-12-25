//! Tells Launch Services about the installed Hotline.app.
//!
//! An update swapped in place can leave the previous bundle's icon in the
//! Launch Services record, and notification banners draw that record's icon.
//! `LSRegisterURL` with `inUpdate` asks Launch Services to read the bundle's
//! Info.plist and icon again. Nothing else is touched. Whether already drawn
//! banners or the Dock pick up the change is up to macOS.

use std::path::{Component, Path, PathBuf};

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
    use objc2::{class, msg_send, rc::Retained, runtime::{AnyObject, Bool}};
    use objc2_foundation::NSString;

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        /// `OSStatus LSRegisterURL(CFURLRef inURL, Boolean inUpdate)`. NSURL is toll-free bridged to CFURLRef.
        fn LSRegisterURL(url: *const AnyObject, update: u8) -> i32;
    }

    objc2::rc::autoreleasepool(|_| unsafe {
        let path = NSString::from_str(&bundle.to_string_lossy());
        let url: Option<Retained<AnyObject>> = msg_send![class!(NSURL), fileURLWithPath: &*path, isDirectory: Bool::YES];
        let Some(url) = url else { return Err(-50) }; // paramErr
        match LSRegisterURL(Retained::as_ptr(&url), 1) {
            0 => Ok(()),
            status => Err(status),
        }
    })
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

    /// The test binary itself is never registered.
    #[test]
    fn running_tests_are_not_an_installed_app() {
        let exe = std::env::current_exe().unwrap().canonicalize().unwrap();
        assert_eq!(installed_bundle(&exe), None);
    }
}
