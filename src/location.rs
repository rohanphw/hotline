//! Places in messages, Apple Maps links, and this Mac's position.
//!
//! The pure half (parsing, requests, throttling) is tested offline. The
//! native half asks CoreLocation for the position only while something holds
//! a [`Watch`]: the location dialog or a live location being shared. macOS
//! shows its own consent prompt the first time; Hotline never guesses a
//! position, and forgets the last one once nobody is watching.

use std::{cell::RefCell, marker::PhantomData};

use gpui::SharedString;
use objc2::{
    AnyThread, Encode, Encoding, class, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject},
    sel,
};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Places in messages (pure, tested)
// ---------------------------------------------------------------------------

/// `live_period` for a live location shared until it is stopped.
pub const LIVE_FOREVER: i32 = 0x7FFF_FFFF;
/// Telegram's cap on `horizontal_accuracy`, in meters.
const ACCURACY_MAX: f64 = 1500.;

/// A still `messageLocation`, a `messageLiveLocation` or a `messageVenue`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    pub latitude: f64,
    pub longitude: f64,
    /// Venue name; empty for a plain point.
    pub title: SharedString,
    pub address: SharedString,
    /// Seconds a live location may be updated for; 0 for a still one.
    pub live_period: i32,
    /// Unix time the live location stops, by our clock when it was read.
    /// 0 when it is not live, or no longer is.
    pub live_until: i64,
}

fn number(v: &Value) -> f64 {
    v.as_f64().filter(|n| n.is_finite()).unwrap_or(0.)
}

impl Place {
    /// `content` is the message content; `now` is our clock as it arrives.
    pub fn parse(content: &Value, now: i64) -> Place {
        let venue = content["@type"] == "messageVenue";
        // A messageLiveLocation nests its point in a liveLocation, and its
        // expires_in counts down to 0; messageLocation is always still.
        let point = match content["@type"].as_str() {
            Some("messageVenue") => &content["venue"]["location"],
            Some("messageLiveLocation") => &content["location"]["location"],
            _ => &content["location"],
        };
        let text = |v: &Value| SharedString::from(v.as_str().unwrap_or("").trim().to_owned());
        let live_period = live_period(content);
        let expires_in = if live_period > 0 { content["expires_in"].as_i64().unwrap_or(0).max(0) } else { 0 };
        Place {
            latitude: number(&point["latitude"]),
            longitude: number(&point["longitude"]),
            title: if venue { text(&content["venue"]["title"]) } else { "".into() },
            address: if venue { text(&content["venue"]["address"]) } else { "".into() },
            live_period,
            live_until: if live_period > 0 && expires_in > 0 { now.saturating_add(expires_in) } else { 0 },
        }
    }

    pub fn is_live(&self) -> bool {
        self.live_period > 0
    }

    /// Still being updated by its sender.
    pub fn live_now(&self, now: i64) -> bool {
        self.is_live() && self.live_until > now
    }

    /// What the chat list and replies call it.
    pub fn kind_label(&self) -> &'static str {
        if self.is_live() { "Live Location" } else { "Location" }
    }

    pub fn coordinates(&self) -> String {
        coordinates(self.latitude, self.longitude)
    }

    /// The second line of the bubble.
    pub fn detail(&self, now: i64) -> String {
        if !self.is_live() {
            return if self.address.is_empty() { self.coordinates() } else { self.address.to_string() };
        }
        if !self.live_now(now) {
            return "Live location ended".into();
        }
        if self.live_period == LIVE_FOREVER {
            return "Sharing until stopped".into();
        }
        format!("Live for {}", remaining(self.live_until - now))
    }

    pub fn maps_url(&self) -> String {
        let label = if self.title.is_empty() { self.kind_label() } else { self.title.as_ref() };
        maps_url(self.latitude, self.longitude, label)
    }
}

/// A `messageLiveLocation`'s `live_period`, from its nested `liveLocation`;
/// 0 for a still `messageLocation` or anything else.
fn live_period(content: &Value) -> i32 {
    if content["@type"] != "messageLiveLocation" {
        return 0;
    }
    content["location"]["live_period"].as_i64().unwrap_or(0).clamp(0, i32::MAX as i64) as i32
}

/// Whether a message content is a live location TDLib says has ended:
/// stopped by its sender, here or elsewhere, or lapsed.
pub fn live_ended(content: &Value) -> bool {
    live_period(content) > 0 && content["expires_in"].as_i64() == Some(0)
}

/// What previews and logs call a location message's content.
pub fn label(content: &Value) -> &'static str {
    if live_period(content) > 0 { "Live Location" } else { "Location" }
}

pub fn coordinates(latitude: f64, longitude: f64) -> String {
    format!("{latitude:.5}, {longitude:.5}")
}

/// "14 min", "2 h 5 min", "less than a minute".
pub fn remaining(seconds: i64) -> String {
    let minutes = (seconds.max(0) + 59) / 60;
    match minutes {
        0 | 1 if seconds < 60 => "less than a minute".into(),
        m if m < 60 => format!("{m} min"),
        m if m % 60 == 0 => format!("{} h", m / 60),
        m => format!("{} h {} min", m / 60, m % 60),
    }
}

pub fn valid(latitude: f64, longitude: f64) -> bool {
    latitude.is_finite() && longitude.is_finite() && (-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude)
}

/// Opens Apple Maps itself, with a pin at the point.
pub fn maps_url(latitude: f64, longitude: f64, label: &str) -> String {
    format!("maps://?ll={latitude:.6},{longitude:.6}&q={}", encode(label))
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Decimal degrees typed by hand: "51.5074, -0.1278" or "51.5074 -0.1278".
pub fn parse_pair(text: &str) -> Result<(f64, f64), &'static str> {
    let parts: Vec<&str> = text.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()).collect();
    let parse = |s: &str| s.parse::<f64>().ok().filter(|v| v.is_finite());
    let [lat, lon] = parts.as_slice() else {
        return Err("Enter a latitude and a longitude, like 51.5074, -0.1278.");
    };
    let (Some(lat), Some(lon)) = (parse(lat), parse(lon)) else {
        return Err("Enter a latitude and a longitude, like 51.5074, -0.1278.");
    };
    if !(-90.0..=90.0).contains(&lat) {
        return Err("Latitude must be between -90 and 90.");
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err("Longitude must be between -180 and 180.");
    }
    Ok((lat, lon))
}

// ---------------------------------------------------------------------------
// Positions and requests (pure, tested)
// ---------------------------------------------------------------------------

/// A position this Mac reported.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fix {
    pub latitude: f64,
    pub longitude: f64,
    /// Meters; always positive.
    pub accuracy: f64,
    /// Degrees from north, when moving.
    pub heading: Option<f64>,
    /// Unix time it was measured.
    pub at: i64,
}

/// A fix older than this is not "current" and is never sent as such.
pub const FRESH_SECS: i64 = 120;

impl Fix {
    pub fn fresh(&self, now: i64) -> bool {
        now - self.at <= FRESH_SECS && now - self.at >= -30
    }
}

fn location(latitude: f64, longitude: f64, accuracy: f64) -> Value {
    json!({"@type": "location", "latitude": latitude, "longitude": longitude,
           "horizontal_accuracy": accuracy.clamp(0., ACCURACY_MAX)})
}

/// Telegram's heading: 1–360, or 0 when unknown.
fn heading(fix: &Fix) -> i32 {
    match fix.heading.filter(|h| h.is_finite() && *h >= 0.) {
        Some(h) => match (h.round() as i32) % 360 {
            0 => 360,
            h => h,
        },
        None => 0,
    }
}

/// A `liveLocation`: the point, its period (0 in an edit keeps the one it
/// was started with) and heading. No proximity alerts.
fn live_location(fix: &Fix, live_period: i32) -> Value {
    json!({"@type": "liveLocation", "location": location(fix.latitude, fix.longitude, fix.accuracy),
           "live_period": live_period.max(0), "heading": heading(fix), "proximity_alert_radius": 0})
}

/// A still `inputMessageLocation`, or an `inputMessageLiveLocation` for
/// `live_period` seconds.
pub fn input_location(fix: &Fix, live_period: i32) -> Value {
    if live_period > 0 {
        json!({"@type": "inputMessageLiveLocation", "location": live_location(fix, live_period)})
    } else {
        json!({"@type": "inputMessageLocation", "location": location(fix.latitude, fix.longitude, fix.accuracy)})
    }
}

/// A point typed by hand: no accuracy to claim.
pub fn input_point(latitude: f64, longitude: f64) -> Value {
    json!({"@type": "inputMessageLocation", "location": location(latitude, longitude, 0.)})
}

/// Moves a live location, keeping its period, or stops it when `fix` is `None`.
pub fn edit_live(chat_id: i64, message_id: i64, fix: Option<&Fix>) -> Value {
    json!({
        "@type": "editMessageLiveLocation", "chat_id": chat_id, "message_id": message_id, "reply_markup": null,
        // A null location stops sharing.
        "location": fix.map(|f| live_location(f, 0)),
    })
}

pub fn input_contact(user_id: i64, phone: &str, first_name: &str, last_name: &str) -> Value {
    json!({
        "@type": "inputMessageContact", "contact": {
            "@type": "contact", "phone_number": phone, "first_name": first_name,
            "last_name": last_name, "vcard": "", "user_id": user_id
        }
    })
}

/// Meters between two points (haversine).
pub fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat1, lat2) = (a.0.to_radians(), b.0.to_radians());
    let (dlat, dlon) = ((b.0 - a.0).to_radians(), (b.1 - a.1).to_radians());
    let h = (dlat / 2.).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.).sin().powi(2);
    2. * 6_371_000. * h.sqrt().min(1.).asin()
}

/// Edits come no faster than this.
pub const MIN_GAP_SECS: i64 = 10;
/// Standing still, the position is still refreshed this often.
pub const REFRESH_SECS: i64 = 60;
/// Moving this far is worth an edit.
const MOVE_METERS: f64 = 20.;

/// Whether to send `fix` to a live location last moved to `last` at `sent_at`.
pub fn should_send(last: Option<&Fix>, sent_at: i64, fix: &Fix, now: i64) -> bool {
    if !fix.fresh(now) || !valid(fix.latitude, fix.longitude) {
        return false;
    }
    let Some(last) = last else { return true };
    if fix.at <= last.at || now - sent_at < MIN_GAP_SECS {
        return false;
    }
    let moved = distance((last.latitude, last.longitude), (fix.latitude, fix.longitude));
    moved >= MOVE_METERS.max(fix.accuracy / 2.) || now - sent_at >= REFRESH_SECS
}

/// The live periods offered. "Until I stop" isn't offered for now: a share
/// left running by a quit or a crash would never end on its own.
pub const LIVE_PERIODS: [(i32, &str); 3] = [(15 * 60, "15 minutes"), (60 * 60, "1 hour"), (8 * 60 * 60, "8 hours")];

/// When a live location started at `started` for `period` lapses; `None` never.
pub fn live_deadline(started: i64, period: i32) -> Option<i64> {
    (period != LIVE_FOREVER).then(|| started.saturating_add(i64::from(period)))
}

/// How the demo backend shows a location or contact it was sent.
pub(crate) fn demo_sent(content: &Value) -> Option<Value> {
    match content["@type"].as_str()? {
        "inputMessageLocation" if content["location"]["@type"] == "location" => {
            Some(json!({"@type": "messageLocation", "location": content["location"]}))
        }
        "inputMessageLiveLocation" if content["location"]["@type"] == "liveLocation" => {
            let live = &content["location"];
            let period = live["live_period"].as_i64().filter(|p| *p > 0)?;
            Some(json!({"@type": "messageLiveLocation", "location": live, "expires_in": period}))
        }
        "inputMessageContact" => Some(json!({"@type": "messageContact", "contact": content["contact"]})),
        _ => None,
    }
}

/// How the demo backend applies `editMessageLiveLocation` to a message's
/// content: `None` when it isn't a live location that is still running, or
/// the request isn't a `liveLocation` or a null stop.
pub(crate) fn demo_edited(content: &Value, request: &Value) -> Option<Value> {
    if live_period(content) <= 0 || content["expires_in"].as_i64().unwrap_or(0) <= 0 {
        return None;
    }
    let mut edited = content.clone();
    match &request["location"] {
        Value::Null => edited["expires_in"] = json!(0),
        live if live["@type"] == "liveLocation" && live["location"]["@type"] == "location" => {
            edited["location"]["location"] = live["location"].clone();
            edited["location"]["heading"] = live["heading"].clone();
            // 0 keeps the period; a longer one extends what is left.
            let (old, new) = (i64::from(live_period(content)), live["live_period"].as_i64().unwrap_or(0));
            if new > old {
                edited["location"]["live_period"] = json!(new);
                edited["expires_in"] = json!(content["expires_in"].as_i64().unwrap_or(0) + (new - old));
            }
        }
        _ => return None,
    }
    Some(edited)
}

/// A fixed spot for `--demo`, which never asks macOS where it is.
pub fn demo_fix(now: i64) -> Fix {
    Fix { latitude: 52.52, longitude: 13.405, accuracy: 25., heading: None, at: now }
}

// ---------------------------------------------------------------------------
// CoreLocation
// ---------------------------------------------------------------------------

#[link(name = "CoreLocation", kind = "framework")]
unsafe extern "C" {}

/// Whether macOS lets Hotline read the position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
    /// Not asked yet; macOS asks when watching starts.
    #[default]
    Undetermined,
    Allowed,
    Denied,
    /// Parental controls or a profile forbid it.
    Restricted,
}

impl Access {
    /// `CLAuthorizationStatus`.
    fn from_status(status: i32) -> Access {
        match status {
            1 => Access::Restricted,
            2 => Access::Denied,
            3 | 4 => Access::Allowed,
            _ => Access::Undetermined,
        }
    }
}

#[derive(Default)]
struct Shared {
    fix: Option<Fix>,
    access: Access,
    /// CoreLocation could not find the position (not a refusal).
    unavailable: bool,
}

struct Provider {
    manager: Retained<AnyObject>,
    // The manager's delegate is weak: this keeps it alive.
    _delegate: Retained<Delegate>,
    watchers: usize,
}

thread_local! {
    static SHARED: RefCell<Shared> = RefCell::new(Shared::default());
    static PROVIDER: RefCell<Option<Provider>> = const { RefCell::new(None) };
}

/// `CLLocationCoordinate2D`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Coordinate {
    latitude: f64,
    longitude: f64,
}

// SAFETY: two doubles, laid out as CoreLocation declares the struct.
unsafe impl Encode for Coordinate {
    const ENCODING: Encoding = Encoding::Struct("CLLocationCoordinate2D", &[Encoding::Double, Encoding::Double]);
}

/// The newest usable `CLLocation` of an `NSArray`.
unsafe fn read_fix(locations: *mut AnyObject) -> Option<Fix> {
    unsafe {
        let locations = locations.as_ref()?;
        let last: Option<Retained<AnyObject>> = msg_send![locations, lastObject];
        let last = last?;
        let point: Coordinate = msg_send![&*last, coordinate];
        let accuracy: f64 = msg_send![&*last, horizontalAccuracy];
        let course: f64 = msg_send![&*last, course];
        let date: Option<Retained<AnyObject>> = msg_send![&*last, timestamp];
        let at: f64 = match date {
            Some(date) => msg_send![&*date, timeIntervalSince1970],
            None => return None,
        };
        // A negative accuracy marks an invalid reading.
        if !(accuracy > 0.) || !valid(point.latitude, point.longitude) || !at.is_finite() {
            return None;
        }
        Some(Fix {
            latitude: point.latitude,
            longitude: point.longitude,
            accuracy,
            heading: (course >= 0.).then_some(course),
            at: at as i64,
        })
    }
}

/// Someone holds a [`Watch`]. A callback made while `Watch::start` is still
/// setting up (the provider is borrowed) counts as watching.
fn watching() -> bool {
    PROVIDER.with(|provider| provider.try_borrow().map(|p| p.is_some()).unwrap_or(true))
}

unsafe fn status(manager: &AnyObject) -> Access {
    unsafe {
        let instance: Bool = msg_send![manager, respondsToSelector: sel!(authorizationStatus)];
        let status: i32 = if instance.as_bool() {
            msg_send![manager, authorizationStatus]
        } else {
            msg_send![class!(CLLocationManager), authorizationStatus]
        };
        Access::from_status(status)
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. CoreLocation calls a
    // delegate on the run loop of the thread that made its manager: the main
    // thread, the only one that touches `SHARED` and `PROVIDER`.
    #[unsafe(super(NSObject))]
    #[name = "HotlineLocationDelegate"]
    struct Delegate;

    impl Delegate {
        #[unsafe(method(locationManager:didUpdateLocations:))]
        fn did_update(&self, _manager: *mut AnyObject, locations: *mut AnyObject) {
            let Some(fix) = (unsafe { read_fix(locations) }) else { return };
            // Only while someone is watching; never after the last one left.
            if watching() {
                SHARED.with_borrow_mut(|shared| {
                    shared.fix = Some(fix);
                    shared.unavailable = false;
                });
            }
        }

        #[unsafe(method(locationManager:didFailWithError:))]
        fn did_fail(&self, _manager: *mut AnyObject, error: *mut AnyObject) {
            let code: isize = match unsafe { error.as_ref() } {
                Some(error) => unsafe { msg_send![error, code] },
                None => -1,
            };
            SHARED.with_borrow_mut(|shared| match code {
                // kCLErrorLocationUnknown: CoreLocation keeps trying.
                0 => shared.unavailable = shared.fix.is_none(),
                // kCLErrorDenied.
                1 => {
                    shared.access = Access::Denied;
                    shared.fix = None;
                }
                _ => shared.unavailable = true,
            });
        }

        #[unsafe(method(locationManagerDidChangeAuthorization:))]
        fn did_change(&self, manager: *mut AnyObject) {
            let Some(manager) = (unsafe { manager.as_ref() }) else { return };
            let access = unsafe { status(manager) };
            SHARED.with_borrow_mut(|shared| {
                shared.access = access;
                if access != Access::Allowed {
                    shared.fix = None;
                }
            });
            if access == Access::Allowed && watching() {
                unsafe {
                    let _: () = msg_send![manager, startUpdatingLocation];
                }
            }
        }
    }
);

impl Delegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

/// Keeps CoreLocation running while held. Main thread only.
pub struct Watch {
    _main_thread: PhantomData<*const ()>,
}

impl Watch {
    /// Starts watching; macOS asks for consent the first time.
    pub fn start() -> Watch {
        PROVIDER.with_borrow_mut(|provider| {
            if let Some(provider) = provider.as_mut() {
                provider.watchers += 1;
                return;
            }
            // SAFETY: main thread; the manager keeps a weak delegate, which `Provider` owns.
            unsafe {
                let manager: Retained<AnyObject> = msg_send![class!(CLLocationManager), new];
                let delegate = Delegate::new();
                let _: () = msg_send![&*manager, setDelegate: &*delegate];
                // kCLLocationAccuracyBest; report moves of a few meters.
                let _: () = msg_send![&*manager, setDesiredAccuracy: -1.0_f64];
                let _: () = msg_send![&*manager, setDistanceFilter: 5.0_f64];
                let access = status(&manager);
                SHARED.with_borrow_mut(|shared| {
                    shared.access = access;
                    shared.unavailable = false;
                });
                if !matches!(access, Access::Denied | Access::Restricted) {
                    let asks: Bool = msg_send![&*manager, respondsToSelector: sel!(requestWhenInUseAuthorization)];
                    if access == Access::Undetermined && asks.as_bool() {
                        let _: () = msg_send![&*manager, requestWhenInUseAuthorization];
                    }
                    let _: () = msg_send![&*manager, startUpdatingLocation];
                }
                *provider = Some(Provider { manager, _delegate: delegate, watchers: 1 });
            }
        });
        Watch { _main_thread: PhantomData }
    }

    pub fn access(&self) -> Access {
        SHARED.with_borrow(|shared| shared.access)
    }

    pub fn latest(&self) -> Option<Fix> {
        SHARED.with_borrow(|shared| shared.fix)
    }

    /// CoreLocation is allowed but could not place this Mac.
    pub fn unavailable(&self) -> bool {
        SHARED.with_borrow(|shared| shared.unavailable)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let stopped = PROVIDER.with_borrow_mut(|provider| {
            let last = provider.as_mut().is_some_and(|p| {
                p.watchers = p.watchers.saturating_sub(1);
                p.watchers == 0
            });
            if last { provider.take() } else { None }
        });
        if let Some(provider) = stopped {
            unsafe {
                let _: () = msg_send![&*provider.manager, stopUpdatingLocation];
                let nil = std::ptr::null_mut::<AnyObject>();
                let _: () = msg_send![&*provider.manager, setDelegate: nil];
            }
            // The position isn't kept once nobody needs it.
            SHARED.with_borrow_mut(|shared| {
                shared.fix = None;
                shared.unavailable = false;
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_read_points_venues_and_live_locations() {
        let point = Place::parse(&json!({"@type": "messageLocation", "location": {"latitude": 51.5, "longitude": -0.12}}), 1000);
        assert_eq!((point.latitude, point.longitude), (51.5, -0.12));
        assert!(!point.is_live() && !point.live_now(1000));
        assert_eq!(point.kind_label(), "Location");
        assert_eq!(point.detail(1000), "51.50000, -0.12000");

        let venue = Place::parse(&json!({"@type": "messageVenue", "venue": {"location": {"latitude": 1.0, "longitude": 2.0},
                                         "title": " Café ", "address": "1 Main St"}}), 1000);
        assert_eq!(venue.title, "Café");
        assert_eq!(venue.detail(1000), "1 Main St");
        assert!(venue.maps_url().ends_with("&q=Caf%C3%A9"));

        // TDLib 1.8.71: messageLiveLocation nests a liveLocation; expires_in is top-level.
        let live = Place::parse(&live_content(1.0, 2.0, 900, 600), 1000);
        assert_eq!((live.latitude, live.longitude), (1.0, 2.0));
        assert!(live.is_live() && live.live_now(1599) && !live.live_now(1600));
        assert_eq!(live.kind_label(), "Live Location");
        assert_eq!(live.detail(1000), "Live for 10 min");
        assert_eq!(live.detail(1600), "Live location ended");
        // An expired or stopped live location arrives with nothing left.
        let ended = Place::parse(&live_content(1.0, 2.0, 900, 0), 1000);
        assert!(ended.is_live() && !ended.live_now(1000));
        assert_eq!((ended.latitude, ended.longitude), (1.0, 2.0));
        let forever = Place::parse(&live_content(0., 0., LIVE_FOREVER, 50), 0);
        assert_eq!(forever.detail(0), "Sharing until stopped");
        // messageLocation is still only, whatever stray fields it carries.
        let stray = Place::parse(&json!({"@type": "messageLocation", "location": {"@type": "location", "latitude": 3.0, "longitude": 4.0},
                                         "live_period": 900, "expires_in": 600}), 1000);
        assert!(!stray.is_live());
        assert_eq!((stray.latitude, stray.longitude), (3.0, 4.0));
        // Stray live fields on a venue are not trusted.
        let venue = Place::parse(&json!({"@type": "messageVenue", "venue": {"location": {"latitude": 1.0, "longitude": 2.0}},
                                         "live_period": 900, "expires_in": 600}), 1000);
        assert!(!venue.is_live());
    }

    /// An incoming `messageLiveLocation` exactly as TDLib 1.8.71 sends it.
    fn live_content(latitude: f64, longitude: f64, period: i32, expires_in: i64) -> Value {
        json!({"@type": "messageLiveLocation",
               "location": {"@type": "liveLocation",
                            "location": {"@type": "location", "latitude": latitude, "longitude": longitude, "horizontal_accuracy": 0.0},
                            "live_period": period, "heading": 0, "proximity_alert_radius": 0},
               "expires_in": expires_in})
    }

    #[test]
    fn previews_label_live_locations() {
        assert_eq!(label(&live_content(0., 0., 900, 0)), "Live Location");
        assert_eq!(label(&live_content(0., 0., 900, 600)), "Live Location");
        assert_eq!(label(&json!({"@type": "messageLocation", "location": {}, "live_period": 900})), "Location", "flat fields aren't live");
        assert_eq!(label(&json!({"@type": "messageLocation", "location": {}})), "Location");
        assert_eq!(label(&json!({"@type": "messageVenue", "venue": {}, "live_period": 900})), "Location");
    }

    #[test]
    fn ended_live_locations_are_recognized_only_in_the_nested_schema() {
        assert!(live_ended(&live_content(0., 0., 900, 0)));
        assert!(!live_ended(&live_content(0., 0., 900, 30)));
        assert!(!live_ended(&json!({"@type": "messageLocation", "location": {}, "live_period": 900, "expires_in": 0})));
        assert!(!live_ended(&json!({"@type": "messageLocation", "location": {}})));
        assert!(!live_ended(&json!({"@type": "messageLiveLocation"})));
    }

    #[test]
    fn remaining_time_reads_naturally() {
        assert_eq!(remaining(30), "less than a minute");
        assert_eq!(remaining(60), "1 min");
        assert_eq!(remaining(61), "2 min");
        assert_eq!(remaining(3600), "1 h");
        assert_eq!(remaining(3600 + 5 * 60), "1 h 5 min");
    }

    #[test]
    fn apple_maps_links_pin_the_point_with_an_encoded_label() {
        assert_eq!(maps_url(51.5, -0.1278, "Live Location"), "maps://?ll=51.500000,-0.127800&q=Live%20Location");
        assert_eq!(maps_url(0., 0., "a&b=c"), "maps://?ll=0.000000,0.000000&q=a%26b%3Dc");
    }

    #[test]
    fn typed_coordinates_are_validated() {
        assert_eq!(parse_pair(" 51.5, -0.12 "), Ok((51.5, -0.12)));
        assert_eq!(parse_pair("51.5 -0.12"), Ok((51.5, -0.12)));
        for bad in ["", "51.5", "91, 0", "0, 181", "NaN, 0", "inf, 0", "a, b", "1, 2, 3"] {
            assert!(parse_pair(bad).is_err(), "{bad}");
        }
        assert!(valid(90., -180.) && !valid(90.1, 0.) && !valid(f64::NAN, 0.));
    }

    fn fix(lat: f64, lon: f64, at: i64) -> Fix {
        Fix { latitude: lat, longitude: lon, accuracy: 10., heading: None, at }
    }

    #[test]
    fn requests_carry_the_real_fix_and_cap_accuracy() {
        let mut here = fix(1.5, 2.5, 100);
        here.accuracy = 5000.;
        here.heading = Some(359.6);
        // inputMessageLocation(location): still only, exactly one key besides @type.
        let still = input_location(&here, 0);
        assert_eq!(
            still,
            json!({"@type": "inputMessageLocation",
                   "location": {"@type": "location", "latitude": 1.5, "longitude": 2.5, "horizontal_accuracy": 1500.0}})
        );
        // inputMessageLiveLocation(liveLocation(location, live_period, heading, proximity_alert_radius)).
        let live = input_location(&here, 900);
        assert_eq!(
            live,
            json!({"@type": "inputMessageLiveLocation",
                   "location": {"@type": "liveLocation",
                                "location": {"@type": "location", "latitude": 1.5, "longitude": 2.5, "horizontal_accuracy": 1500.0},
                                "live_period": 900, "heading": 360, "proximity_alert_radius": 0}}),
            "north is 360, never 0"
        );
        here.heading = Some(90.2);
        assert_eq!(input_location(&here, 900)["location"]["heading"], 90);
        here.heading = None;
        assert_eq!(input_location(&here, 900)["location"]["heading"], 0, "unknown heading is 0");
        here.heading = Some(90.2);

        let typed = input_point(3., 4.);
        assert_eq!(
            typed,
            json!({"@type": "inputMessageLocation",
                   "location": {"@type": "location", "latitude": 3.0, "longitude": 4.0, "horizontal_accuracy": 0.0}})
        );

        // editMessageLiveLocation(chat_id, message_id, reply_markup, liveLocation).
        let moved = edit_live(7, 42, Some(&here));
        assert_eq!(
            moved,
            json!({"@type": "editMessageLiveLocation", "chat_id": 7, "message_id": 42, "reply_markup": null,
                   "location": {"@type": "liveLocation",
                                "location": {"@type": "location", "latitude": 1.5, "longitude": 2.5, "horizontal_accuracy": 1500.0},
                                "live_period": 0, "heading": 90, "proximity_alert_radius": 0}}),
            "live_period 0 keeps the period it started with"
        );
        let stop = edit_live(7, 42, None);
        assert_eq!(
            stop,
            json!({"@type": "editMessageLiveLocation", "chat_id": 7, "message_id": 42, "reply_markup": null, "location": null}),
            "a null location stops sharing"
        );
        assert!(stop.get("location").is_some_and(Value::is_null), "sent explicitly, not omitted");

        let contact = input_contact(9, "15550100", "Ada", "L");
        assert_eq!(contact["contact"]["phone_number"], "15550100");
        assert_eq!(contact["contact"]["user_id"], 9);
    }

    #[test]
    fn live_updates_are_throttled_and_never_stale() {
        let start = fix(52.52, 13.405, 1000);
        assert!(should_send(None, 0, &start, 1000));
        // A position from long ago is never sent as current.
        assert!(!should_send(None, 0, &fix(52.52, 13.405, 1000 - FRESH_SECS - 1), 1000));
        // Too soon after the last edit, however far.
        assert!(!should_send(Some(&start), 1000, &fix(52.53, 13.405, 1005), 1005));
        // Moved more than 20 m after the gap.
        assert!(should_send(Some(&start), 1000, &fix(52.5205, 13.405, 1011), 1011));
        // Standing still: only the periodic refresh.
        assert!(!should_send(Some(&start), 1000, &fix(52.52, 13.405, 1030), 1030));
        assert!(should_send(Some(&start), 1000, &fix(52.52, 13.405, 1060), 1060));
        // The same reading twice is not news.
        assert!(!should_send(Some(&start), 900, &start, 1000));
        let d = distance((52.52, 13.405), (52.5205, 13.405));
        assert!((50. ..60.).contains(&d), "{d}");
    }

    #[test]
    fn live_periods_lapse_unless_shared_until_stopped() {
        assert_eq!(live_deadline(100, 900), Some(1000));
        assert_eq!(live_deadline(100, LIVE_FOREVER), None);
        // Every offered period ends on its own, even if Hotline never stops it.
        assert_eq!(LIVE_PERIODS.len(), 3);
        assert!(LIVE_PERIODS.iter().all(|(period, _)| *period != LIVE_FOREVER && live_deadline(0, *period).is_some()));
    }

    #[test]
    fn demo_shows_what_was_sent() {
        let sent = demo_sent(&input_location(&fix(1., 2., 0), 900)).unwrap();
        // messageLiveLocation(liveLocation, expires_in), as TDLib 1.8.71 sends it.
        assert_eq!(
            sent,
            json!({"@type": "messageLiveLocation",
                   "location": {"@type": "liveLocation",
                                "location": {"@type": "location", "latitude": 1.0, "longitude": 2.0, "horizontal_accuracy": 10.0},
                                "live_period": 900, "heading": 0, "proximity_alert_radius": 0},
                   "expires_in": 900})
        );
        assert_eq!(label(&sent), "Live Location");
        let place = Place::parse(&sent, 10);
        assert_eq!((place.latitude, place.longitude, place.live_period), (1., 2., 900));
        assert!(place.live_now(10) && place.live_now(909));
        // It lapses on its own at the end of its period.
        assert!(!place.live_now(910));
        assert_eq!(place.detail(910), "Live location ended");
        // Moving keeps it live and its period; stopping ends it; an ended one can't be edited.
        let mut there = fix(5., 6., 1);
        there.heading = Some(45.);
        let moved = demo_edited(&sent, &edit_live(7, 42, Some(&there))).unwrap();
        assert_eq!(moved["@type"], "messageLiveLocation");
        assert_eq!(moved["location"]["@type"], "liveLocation");
        assert_eq!(moved["location"]["location"]["@type"], "location");
        assert_eq!((moved["location"]["location"]["latitude"].as_f64(), moved["location"]["location"]["longitude"].as_f64()), (Some(5.), Some(6.)));
        assert_eq!((moved["location"]["live_period"].as_i64(), moved["location"]["heading"].as_i64()), (Some(900), Some(45)));
        assert_eq!(moved["expires_in"], 900);
        assert!(moved.get("live_period").is_none() && moved.get("heading").is_none(), "no flat fields");
        let place = Place::parse(&moved, 10);
        assert_eq!((place.latitude, place.longitude), (5., 6.));
        assert!(place.live_now(10));
        assert!(!live_ended(&moved));
        let stopped = demo_edited(&moved, &edit_live(7, 42, None)).unwrap();
        assert_eq!((stopped["location"]["live_period"].as_i64(), stopped["expires_in"].as_i64()), (Some(900), Some(0)));
        assert_eq!(stopped["location"]["location"]["latitude"], 5., "the last point stays");
        assert!(live_ended(&stopped));
        assert!(!Place::parse(&stopped, 10).live_now(10));
        assert!(demo_edited(&stopped, &edit_live(7, 42, None)).is_none());
        assert!(demo_edited(&stopped, &edit_live(7, 42, Some(&there))).is_none());
        // A lapsed one (expires_in 0) can't be moved either.
        let lapsed = json!({"@type": "messageLiveLocation", "location": sent["location"], "expires_in": 0});
        assert!(demo_edited(&lapsed, &edit_live(7, 42, Some(&there))).is_none());
        // Flat (pre-1.8.71) edits and messages are refused, not half-applied.
        let flat_edit = json!({"@type": "editMessageLiveLocation", "chat_id": 7, "message_id": 42,
                               "location": {"@type": "location", "latitude": 1.0, "longitude": 2.0}, "live_period": 0});
        assert!(demo_edited(&sent, &flat_edit).is_none());
        let flat_message = json!({"@type": "messageLocation", "location": {"@type": "location"}, "live_period": 900, "expires_in": 900});
        assert!(demo_edited(&flat_message, &edit_live(7, 42, None)).is_none());
        assert!(demo_sent(&json!({"@type": "inputMessageLocation", "location": {"@type": "location"}, "live_period": 900}))
            .is_some_and(|m| m == json!({"@type": "messageLocation", "location": {"@type": "location"}})));
        assert!(demo_sent(&json!({"@type": "inputMessageLiveLocation", "location": {"@type": "location"}})).is_none());
        // A longer period extends what is left.
        let mut longer = edit_live(7, 42, Some(&there));
        longer["location"]["live_period"] = json!(3600);
        let extended = demo_edited(&sent, &longer).unwrap();
        assert_eq!((extended["location"]["live_period"].as_i64(), extended["expires_in"].as_i64()), (Some(3600), Some(3600)));
        let still = demo_sent(&input_point(3., 4.)).unwrap();
        assert_eq!(
            still,
            json!({"@type": "messageLocation",
                   "location": {"@type": "location", "latitude": 3.0, "longitude": 4.0, "horizontal_accuracy": 0.0}})
        );
        assert!(demo_edited(&still, &edit_live(7, 42, None)).is_none());
        let place = Place::parse(&still, 10);
        assert_eq!((place.latitude, place.longitude), (3., 4.));
        assert!(!place.is_live());
        let contact = demo_sent(&input_contact(5, "1", "A", "")).unwrap();
        assert_eq!(contact["@type"], "messageContact");
        assert!(demo_sent(&json!({"@type": "inputMessageText"})).is_none());
    }

    #[test]
    fn authorization_statuses_map_to_access() {
        assert_eq!(Access::from_status(0), Access::Undetermined);
        assert_eq!(Access::from_status(1), Access::Restricted);
        assert_eq!(Access::from_status(2), Access::Denied);
        assert_eq!(Access::from_status(3), Access::Allowed);
        assert_eq!(Access::from_status(4), Access::Allowed);
    }
}
