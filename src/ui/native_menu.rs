//! AppKit owns menu tracking and appearance. The target only records a choice.
use std::cell::Cell;

use block2::RcBlock;
use gpui::{Context, Window};
use objc2::{
    AnyThread, DefinedClass, class, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject},
    sel,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::Hotline;

pub(super) struct Item {
    id: &'static str,
    label: String,
    subtitle: Option<String>,
    symbol: &'static str,
    key: &'static str,
    destructive: bool,
    palette: Option<Vec<Item>>,
    submenu: Option<Vec<Item>>,
    photo: Option<String>,
    stack: Vec<String>,
    emoji: Option<String>,
}

impl Item {
    pub(super) fn new(id: &'static str, label: impl Into<String>, symbol: &'static str) -> Self {
        Self { id, label: label.into(), subtitle: None, symbol, key: "", destructive: false, palette: None, submenu: None, photo: None, stack: Vec::new(), emoji: None }
    }

    pub(super) fn subtitle(mut self, text: String) -> Self {
        self.subtitle = Some(text);
        self
    }

    pub(super) fn shortcut(mut self, key: &'static str) -> Self {
        self.key = key;
        self
    }

    pub(super) fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    pub(super) fn palette(items: Vec<Item>) -> Self {
        Self { palette: Some(items), ..Self::new("", "Reactions", "") }
    }

    pub(super) fn submenu(mut self, items: Vec<Item>) -> Self {
        self.submenu = Some(items);
        self
    }

    pub(super) fn photo(mut self, path: impl Into<String>) -> Self {
        self.photo = Some(path.into());
        self
    }

    pub(super) fn stack(mut self, paths: Vec<String>) -> Self {
        self.stack = paths;
        self
    }

    pub(super) fn emoji(mut self, text: impl Into<String>) -> Self {
        self.emoji = Some(text.into());
        self
    }

    pub(super) fn separator() -> Self {
        Self::new("", "", "")
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. AppKit only invokes this on the main thread.
    #[unsafe(super(NSObject))]
    #[name = "HotlineMenuTarget"]
    #[ivars = Cell<Option<isize>>]
    struct Target;

    impl Target {
        #[unsafe(method(choose:))]
        fn choose(&self, sender: &AnyObject) {
            self.ivars().set(Some(unsafe { msg_send![sender, tag] }));
        }
    }
);

pub(super) fn popup(
    window: &mut Window,
    cx: &mut Context<Hotline>,
    items: Vec<Item>,
    handler: impl FnOnce(&mut Hotline, &'static str, &mut Window, &mut Context<Hotline>) + 'static,
) -> bool {
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return false };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else { return false };
    if items.is_empty() {
        return false;
    }
    // Capture the click in screen coordinates before deferring. No borrowed view crosses the event boundary.
    let point: NSPoint = unsafe {
        let view = appkit.ns_view.cast::<AnyObject>().as_ref();
        let ns_window: *mut AnyObject = msg_send![view, window];
        let Some(ns_window) = ns_window.as_ref() else { return false };
        let mouse: NSPoint = msg_send![ns_window, mouseLocationOutsideOfEventStream];
        msg_send![ns_window, convertPointToScreen: mouse]
    };
    // AppKit spins a nested event loop. Hold no GPUI borrow until tracking has finished.
    cx.spawn_in(window, async move |this, cx| {
        if let Some(id) = track(items, point) {
            this.update_in(cx, |this, window, cx| {
                if this.account_active && !this.app_lock.locked {
                    handler(this, id, window, cx);
                }
            })
            .ok();
        }
    })
    .detach();
    true
}

fn track(items: Vec<Item>, point: NSPoint) -> Option<&'static str> {
    let target = Target::alloc().set_ivars(Cell::new(None));
    let target: Retained<Target> = unsafe { msg_send![super(target), init] };
    let mut ids = Vec::new();
    let menu = build_menu(items, &target, &mut ids, false);
    // The menu holds a weak target. Keep it alive through the synchronous popup.
    let nil = std::ptr::null_mut::<AnyObject>();
    let selected: Bool = unsafe { msg_send![&menu, popUpMenuPositioningItem: nil, atLocation: point, inView: nil] };
    if !selected.as_bool() {
        return None;
    }
    ids.get(target.ivars().get()? as usize).copied()
}

fn build_menu(items: Vec<Item>, target: &Target, ids: &mut Vec<&'static str>, palette: bool) -> Retained<AnyObject> {
    // SAFETY: called on the main thread. NSMenu retains its items.
    unsafe {
        let menu: Retained<AnyObject> = msg_send![class!(NSMenu), new];
        let _: () = msg_send![&menu, setAutoenablesItems: false];
        let supported: Bool = msg_send![&menu, respondsToSelector: sel!(setPresentationStyle:)];
        let inline = palette && supported.as_bool();
        if inline {
            // NSMenuPresentationStylePalette replaces the parent row on macOS 14+.
            let _: () = msg_send![&menu, setPresentationStyle: 1_isize];
        }
        for item in items {
            if item.label.is_empty() {
                let separator: Retained<AnyObject> = msg_send![class!(NSMenuItem), separatorItem];
                let _: () = msg_send![&menu, addItem: &*separator];
                continue;
            }
            let title = NSString::from_str(&item.label);
            let key = NSString::from_str(item.key);
            let row: Retained<AnyObject> =
                msg_send![&menu, addItemWithTitle: &*title, action: sel!(choose:), keyEquivalent: &*key];
            if let Some(text) = item.subtitle.as_ref() {
                let supported: Bool = msg_send![&row, respondsToSelector: sel!(setSubtitle:)];
                if supported.as_bool() {
                    let subtitle = NSString::from_str(text);
                    let _: () = msg_send![&row, setSubtitle: &*subtitle];
                } else if item.id == "receipt" && !text.is_empty() {
                    let combined = NSString::from_str(&format!("{}  {text}", item.label));
                    let _: () = msg_send![&row, setTitle: &*combined];
                }
            }
            if let Some(items) = item.palette {
                let submenu = build_menu(items, target, ids, true);
                let _: () = msg_send![&row, setSubmenu: &*submenu];
                continue;
            }
            let image: Option<Retained<AnyObject>> = if !item.stack.is_empty() {
                face_stack(&item.stack)
            } else if let Some(path) = item.photo.as_deref() {
                face_stack(&[path.to_owned()])
            } else if !item.symbol.is_empty() {
                let name = NSString::from_str(item.symbol);
                msg_send![class!(NSImage), imageWithSystemSymbolName: &*name, accessibilityDescription: &*title]
            } else if let Some(emoji) = item.emoji.as_deref() {
                Some(emoji_image(NSString::from_str(emoji)))
            } else if inline {
                Some(emoji_image(title.clone()))
            } else {
                None
            };
            if let Some(children) = item.submenu {
                if let Some(image) = image {
                    let _: () = msg_send![&row, setImage: &*image];
                }
                let submenu = build_menu(children, target, ids, false);
                let _: () = msg_send![&row, setSubmenu: &*submenu];
                continue;
            }
            if item.id.is_empty() {
                let _: () = msg_send![&row, setEnabled: Bool::NO];
            } else {
                let _: () = msg_send![&row, setTarget: target];
                let _: () = msg_send![&row, setTag: ids.len() as isize];
                ids.push(item.id);
            }
            if let Some(image) = image {
                let _: () = msg_send![&row, setImage: &*image];
                let supported: Bool = msg_send![&row, respondsToSelector: sel!(setPreferredImageVisibility:)];
                if supported.as_bool() {
                    // NSMenuItemImageVisibilityVisible, available since macOS 27.
                    let _: () = msg_send![&row, setPreferredImageVisibility: 1_isize];
                }
            }
            if item.destructive {
                unsafe extern "C" {
                    static NSForegroundColorAttributeName: &'static NSString;
                }
                let red: Retained<AnyObject> = msg_send![class!(NSColor), systemRedColor];
                let attrs: Retained<AnyObject> = msg_send![class!(NSDictionary), dictionaryWithObject: &*red, forKey: NSForegroundColorAttributeName];
                let text: Retained<AnyObject> = msg_send![msg_send![class!(NSAttributedString), alloc], initWithString: &*title, attributes: &*attrs];
                let _: () = msg_send![&row, setAttributedTitle: &*text];
            }
        }
        menu
    }
}

fn file_image(path: &str) -> Option<Retained<AnyObject>> {
    let text = NSString::from_str(path);
    unsafe {
        let image: objc2::rc::Allocated<AnyObject> = msg_send![class!(NSImage), alloc];
        msg_send![image, initWithContentsOfFile: &*text]
    }
}

/// Overlapping circular avatars for the compact receipt row.
fn face_stack(paths: &[String]) -> Option<Retained<AnyObject>> {
    let images: Vec<Retained<AnyObject>> = paths.iter().filter_map(|path| file_image(path)).take(3).collect();
    if images.is_empty() {
        return None;
    }
    let width = 16. + (images.len() as f64 - 1.) * 11.;
    let draw = RcBlock::new(move |rect: NSRect| unsafe {
        let ctx: *mut AnyObject = msg_send![class!(NSGraphicsContext), currentContext];
        for (index, image) in images.iter().enumerate() {
            let _: () = msg_send![ctx, saveGraphicsState];
            let tile = NSRect { origin: NSPoint::new(index as f64 * 11., (rect.size.height - 16.) / 2.), size: NSSize::new(16., 16.) };
            let path: Retained<AnyObject> = msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: tile];
            let _: () = msg_send![&*path, addClip];
            let _: () = msg_send![&**image, drawInRect: tile];
            let _: () = msg_send![ctx, restoreGraphicsState];
        }
        Bool::YES
    });
    Some(unsafe { msg_send![class!(NSImage), imageWithSize: NSSize::new(width, 16.), flipped: false, drawingHandler: &*draw] })
}

/// Palette cells use images. Keep the emoji as the menu title for accessibility.
fn emoji_image(emoji: Retained<NSString>) -> Retained<AnyObject> {
    let draw = RcBlock::new(move |rect: NSRect| unsafe {
        unsafe extern "C" {
            static NSFontAttributeName: &'static NSString;
        }
        let font: Retained<AnyObject> = msg_send![class!(NSFont), systemFontOfSize: 18_f64];
        let attrs: Retained<AnyObject> =
            msg_send![class!(NSDictionary), dictionaryWithObject: &*font, forKey: NSFontAttributeName];
        let size: NSSize = msg_send![&*emoji, sizeWithAttributes: &*attrs];
        let origin = NSPoint::new((rect.size.width - size.width) / 2., (rect.size.height - size.height) / 2.);
        let _: () = msg_send![&*emoji, drawAtPoint: origin, withAttributes: &*attrs];
        Bool::YES
    });
    unsafe { msg_send![class!(NSImage), imageWithSize: NSSize::new(24., 24.), flipped: false, drawingHandler: &*draw] }
}
