//! macOS LocalAuthentication. Each request owns a fresh context so a previous
//! success cannot authorize another action.

use block2::RcBlock;
use objc2::{
    class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool},
};
use objc2_foundation::NSString;

#[link(name = "LocalAuthentication", kind = "framework")]
unsafe extern "C" {}

const OWNER_WITH_BIOMETRICS: isize = 1;
const OWNER: isize = 2;
const TOUCH_ID: isize = 1;

struct Context(Retained<AnyObject>);

impl Context {
    fn new() -> Self {
        Self(unsafe { msg_send![class!(LAContext), new] })
    }

    fn supports_touch_id(&self) -> bool {
        // canEvaluatePolicy populates biometryType without displaying a prompt.
        unsafe {
            let available: bool = msg_send![
                &*self.0,
                canEvaluatePolicy: OWNER_WITH_BIOMETRICS,
                error: std::ptr::null_mut::<*mut AnyObject>()
            ];
            let kind: isize = msg_send![&*self.0, biometryType];
            available && kind == TOUCH_ID
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // Dismiss an outstanding prompt if the caller drops the future.
        unsafe {
            let _: () = msg_send![&*self.0, invalidate];
        }
    }
}

pub fn touch_id_available() -> bool {
    Context::new().supports_touch_id()
}

pub async fn authenticate(reason: &'static str, require_biometrics: bool) -> Result<(), &'static str> {
    let context = Context::new();
    let policy = if require_biometrics {
        if !context.supports_touch_id() {
            return Err("Touch ID is unavailable. Check Touch ID in System Settings.");
        }
        // The fallback button returns LAErrorUserFallback under this policy.
        unsafe {
            let _: () = msg_send![&*context.0, setLocalizedFallbackTitle: &*NSString::from_str("")];
        }
        OWNER_WITH_BIOMETRICS
    } else {
        OWNER
    };

    let (sender, receiver) = async_channel::bounded(1);
    {
        // macOS copies the block and invokes it on a private queue. Only the
        // channel sender crosses threads. NSError stays within the callback.
        let reply = RcBlock::new(move |success: Bool, error: *mut AnyObject| {
            let result = if success.as_bool() {
                Ok(())
            } else {
                let code: isize = if error.is_null() { 0 } else { unsafe { msg_send![error, code] } };
                match code {
                    -2 | -3 | -4 | -9 => Err("Authentication canceled."),
                    -8 => Err("Touch ID is locked. Unlock your Mac with your password."),
                    _ => Err("Authentication failed. Try again."),
                }
            };
            let _ = sender.try_send(result);
        });
        unsafe {
            let _: () = msg_send![
                &*context.0,
                evaluatePolicy: policy,
                localizedReason: &*NSString::from_str(reason),
                reply: &*reply
            ];
        }
    }
    receiver.recv().await.unwrap_or(Err("Authentication canceled."))
}

#[test]
fn capability_probe_works_without_requesting_authentication() {
    // Both unavailable and available are valid on test hosts.
    let _ = touch_id_available();
}
