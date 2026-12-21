//! Lift the foreground locally with Vision on a background thread.

use std::{path::Path, ptr};

use objc2::{
    class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::AnyObject,
};
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use objc2_foundation::{NSData, NSString};

#[link(name = "Vision", kind = "framework")]
#[link(name = "CoreImage", kind = "framework")]
unsafe extern "C" {}

pub(super) fn available() -> bool {
    objc2::available!(macos = 14.0)
}

pub(super) fn extract(path: &Path) -> Result<Vec<u8>, &'static str> {
    if !available() {
        return Err("Copy Subject requires macOS 14 or later");
    }
    const FAILED: &str = "Couldn’t isolate the subject";
    const EMPTY: &str = "No subject found";
    autoreleasepool(|_| unsafe {
        let path = NSString::from_str(path.to_str().ok_or(FAILED)?);
        let url: Retained<AnyObject> = msg_send![class!(NSURL), fileURLWithPath: &*path];
        let options: Retained<AnyObject> = msg_send![class!(NSDictionary), new];
        let handler: Retained<AnyObject> = msg_send![
            msg_send![class!(VNImageRequestHandler), alloc], initWithURL: &*url, options: &*options
        ];
        let request: Retained<AnyObject> = msg_send![class!(VNGenerateForegroundInstanceMaskRequest), new];
        let requests: Retained<AnyObject> = msg_send![class!(NSArray), arrayWithObject: &*request];
        let ok: bool = msg_send![&*handler, performRequests: &*requests, error: ptr::null_mut::<*mut AnyObject>()];
        if !ok {
            return Err(FAILED);
        }

        let results: Option<Retained<AnyObject>> = msg_send![&*request, results];
        let mask: Option<Retained<AnyObject>> = msg_send![&*results.ok_or(EMPTY)?, firstObject];
        let mask = mask.ok_or(EMPTY)?;
        let instances: Retained<AnyObject> = msg_send![&*mask, allInstances];
        let count: usize = msg_send![&*instances, count];
        if count == 0 {
            return Err(EMPTY);
        }
        let pixels: *mut CVPixelBuffer = msg_send![
            &*mask, generateMaskedImageOfInstances: &*instances, fromRequestHandler: &*handler,
            croppedToInstancesExtent: true, error: ptr::null_mut::<*mut AnyObject>()
        ];
        // Vision returns a retained pixel buffer. Keep its alpha channel through PNG encoding.
        let pixels = CFRetained::from_raw(ptr::NonNull::new(pixels).ok_or(FAILED)?);
        let image: Retained<AnyObject> = msg_send![class!(CIImage), imageWithCVPixelBuffer: &*pixels];
        let bitmap: Option<Retained<AnyObject>> = msg_send![
            msg_send![class!(NSBitmapImageRep), alloc], initWithCIImage: &*image
        ];
        let png: Option<Retained<NSData>> = msg_send![
            &*bitmap.ok_or(FAILED)?, representationUsingType: 4usize, properties: &*options
        ];
        Ok(png.ok_or(FAILED)?.to_vec())
    })
}
