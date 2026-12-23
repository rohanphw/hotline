//! Pure settings logic: request building, privacy-rule merging, parsing.

use serde_json::{Value, json};

use crate::td::{self, TdError};

fn st(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

/// Readable text for the errors Telegram returns to settings requests.
pub fn friendly_error(error: &TdError) -> String {
    match error.message.as_str() {
        "USERNAME_OCCUPIED" => "That username is already taken.".into(),
        "USERNAME_INVALID" => {
            "That username isn't valid. Use 5 to 32 letters, digits or underscores, starting with a letter.".into()
        }
        "USERNAME_NOT_MODIFIED" => "That is already your username.".into(),
        "USERNAME_PURCHASE_AVAILABLE" => "That username is reserved and can only be bought.".into(),
        "FIRSTNAME_INVALID" => "The first name isn't valid.".into(),
        "LASTNAME_INVALID" => "The last name isn't valid.".into(),
        "ABOUT_TOO_LONG" => "The bio is too long.".into(),
        "PRIVACY_PREMIUM_REQUIRED" => "That option needs Telegram Premium.".into(),
        "PRIVACY_VALUE_INVALID" | "PRIVACY_KEY_INVALID" => "Telegram doesn't allow that option for this setting.".into(),
        "PRIVACY_TOO_LONG" => "That list is as long as Telegram allows. Remove someone first.".into(),
        "FRESH_RESET_AUTHORISATION_FORBIDDEN" => {
            "For security, a device that logged in recently can't end other sessions yet. Try again in a day.".into()
        }
        "PHOTO_CROP_SIZE_SMALL" | "PHOTO_EXT_INVALID" | "PHOTO_INVALID" | "IMAGE_PROCESS_FAILED" => {
            "That image can't be used as a profile photo.".into()
        }
        "PASSWORD_HASH_INVALID" => "That isn't your current password.".into(),
        "NEW_PASSWORD_BAD" | "NEW_SALT_INVALID" | "NEW_SETTINGS_INVALID" => "Telegram didn't accept that password. Try a different one.".into(),
        "EMAIL_INVALID" => "That email address isn't valid.".into(),
        "CODE_INVALID" | "EMAIL_VERIFY_EXPIRED" => "That code isn't right. Check the email and try again.".into(),
        "EMAIL_HASH_EXPIRED" => "That code has expired. Ask for a new one.".into(),
        "USER_ID_INVALID" | "INPUT_USER_DEACTIVATED" => "That account can't be blocked.".into(),
        other => td::humanize_error(other),
    }
}

// ---------------------------------------------------------------------------
// Profile
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileFields {
    pub first_name: String,
    pub last_name: String,
    pub bio: String,
    pub username: String,
}

/// Which request a profile change belongs to, for attributing errors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProfilePart {
    Name,
    Bio,
    Username,
}

/// Usernames are typed with or without the leading "@".
pub fn normalize_username(text: &str) -> String {
    text.trim().trim_start_matches('@').trim().to_string()
}

impl ProfileFields {
    pub fn normalized(&self) -> ProfileFields {
        ProfileFields {
            first_name: self.first_name.trim().to_string(),
            last_name: self.last_name.trim().to_string(),
            bio: self.bio.trim().to_string(),
            username: normalize_username(&self.username),
        }
    }
}

/// Problems that can be caught before asking Telegram.
pub fn validate_profile(fields: &ProfileFields) -> Option<&'static str> {
    let fields = fields.normalized();
    if fields.first_name.is_empty() {
        return Some("First name can't be empty.");
    }
    let name = &fields.username;
    if !name.is_empty() {
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Some("Usernames can only contain letters, digits and underscores.");
        }
        if name.chars().count() < 5 {
            return Some("Usernames must be at least 5 characters long.");
        }
    }
    None
}

/// The requests needed to turn `old` into `new`; nothing for unchanged parts.
pub fn profile_requests(old: &ProfileFields, new: &ProfileFields) -> Vec<(ProfilePart, Value)> {
    let (old, new) = (old.normalized(), new.normalized());
    let mut out = Vec::new();
    if old.first_name != new.first_name || old.last_name != new.last_name {
        out.push((
            ProfilePart::Name,
            json!({"@type": "setName", "first_name": new.first_name, "last_name": new.last_name}),
        ));
    }
    if old.bio != new.bio {
        out.push((ProfilePart::Bio, json!({"@type": "setBio", "bio": new.bio})));
    }
    if old.username != new.username {
        out.push((ProfilePart::Username, json!({"@type": "setUsername", "username": new.username})));
    }
    out
}

pub fn photo_request(path: &str) -> Value {
    json!({
        "@type": "setProfilePhoto",
        "photo": {"@type": "inputChatPhotoStatic", "photo": {"@type": "inputFileLocal", "path": path}},
        "is_public": false,
    })
}

// ---------------------------------------------------------------------------
// Notification scopes
// ---------------------------------------------------------------------------

/// TDLib treats any mute longer than a year as permanent; official apps send
/// the largest 32-bit value for "muted until turned back on".
pub const MUTE_FOREVER: i64 = i32::MAX as i64;

pub const SCOPES: [(&str, &str); 3] = [
    ("notificationSettingsScopePrivateChats", "Private chats"),
    ("notificationSettingsScopeGroupChats", "Groups"),
    ("notificationSettingsScopeChannelChats", "Channels"),
];

pub fn scope_enabled(settings: &Value) -> bool {
    int(&settings["mute_for"]) == 0
}

pub fn scope_preview(settings: &Value) -> bool {
    settings["show_preview"].as_bool().unwrap_or(false)
}

/// The fetched settings with only the mute state changed.
pub fn with_scope_enabled(settings: &Value, enabled: bool) -> Value {
    let mut out = settings.clone();
    out["mute_for"] = json!(if enabled { 0 } else { MUTE_FOREVER });
    out
}

/// The fetched settings with only the preview flag changed.
pub fn with_scope_preview(settings: &Value, show: bool) -> Value {
    let mut out = settings.clone();
    out["show_preview"] = json!(show);
    out
}

pub fn scope_request(scope: &str, settings: &Value) -> Value {
    let mut settings = settings.clone();
    settings["@type"] = json!("scopeNotificationSettings");
    json!({
        "@type": "setScopeNotificationSettings",
        "scope": {"@type": scope},
        "notification_settings": settings,
    })
}

// ---------------------------------------------------------------------------
// Privacy
// ---------------------------------------------------------------------------

pub const PRIVACY: [(&str, &str); 7] = [
    ("userPrivacySettingShowStatus", "Last seen & online"),
    ("userPrivacySettingShowProfilePhoto", "Profile photo"),
    ("userPrivacySettingShowPhoneNumber", "Phone number"),
    ("userPrivacySettingShowLinkInForwardedMessages", "Forwarded messages"),
    ("userPrivacySettingAllowCalls", "Calls"),
    ("userPrivacySettingAllowChatInvites", "Groups & channels"),
    ("userPrivacySettingShowBio", "Bio"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Everybody,
    Contacts,
    Nobody,
}

impl Base {
    pub const ALL: [Base; 3] = [Base::Everybody, Base::Contacts, Base::Nobody];

    pub fn label(self) -> &'static str {
        match self {
            Base::Everybody => "Everybody",
            Base::Contacts => "My Contacts",
            Base::Nobody => "Nobody",
        }
    }

    fn rule(self) -> &'static str {
        match self {
            Base::Everybody => "userPrivacySettingRuleAllowAll",
            Base::Contacts => "userPrivacySettingRuleAllowContacts",
            Base::Nobody => "userPrivacySettingRuleRestrictAll",
        }
    }
}

/// Rules that set the general audience, as opposed to exceptions for
/// particular users, chats, bots or Premium subscribers.
pub fn is_base_rule(rule: &Value) -> bool {
    matches!(
        st(&rule["@type"]),
        "userPrivacySettingRuleAllowAll"
            | "userPrivacySettingRuleAllowContacts"
            | "userPrivacySettingRuleRestrictAll"
    )
}

/// Rules apply in order, so the first general rule decides the audience.
/// With none at all Telegram restricts everyone.
pub fn base_of(rules: &[Value]) -> Base {
    for rule in rules {
        match st(&rule["@type"]) {
            "userPrivacySettingRuleAllowAll" => return Base::Everybody,
            "userPrivacySettingRuleAllowContacts" => return Base::Contacts,
            "userPrivacySettingRuleRestrictAll" => return Base::Nobody,
            _ => {}
        }
    }
    Base::Nobody
}

/// Replace the general rule and keep every exception, in its original order.
pub fn with_base(rules: &[Value], base: Base) -> Vec<Value> {
    let mut out: Vec<Value> = rules.iter().filter(|rule| !is_base_rule(rule)).cloned().collect();
    out.push(json!({"@type": base.rule()}));
    out
}

/// How many users, chats and special groups are singled out by exceptions.
pub fn exception_count(rules: &[Value]) -> usize {
    rules
        .iter()
        .filter(|rule| !is_base_rule(rule))
        .map(|rule| {
            let ids = |key: &str| rule[key].as_array().map(Vec::len);
            ids("user_ids").or(ids("chat_ids")).unwrap_or(1)
        })
        .sum()
}

pub fn privacy_get(setting: &str) -> Value {
    json!({"@type": "getUserPrivacySettingRules", "setting": {"@type": setting}})
}

pub fn privacy_set(setting: &str, rules: &[Value]) -> Value {
    json!({
        "@type": "setUserPrivacySettingRules",
        "setting": {"@type": setting},
        "rules": {"@type": "userPrivacySettingRules", "rules": rules},
    })
}

/// The list inside a `userPrivacySettingRules` object.
pub fn rules_of(rules: &Value) -> Vec<Value> {
    rules["rules"].as_array().cloned().unwrap_or_default()
}

/// The setting index and its new rules, for `updateUserPrivacySettingRules`
/// about a setting shown here.
pub fn privacy_update(update: &Value) -> Option<(usize, Vec<Value>)> {
    if update["@type"] != "updateUserPrivacySettingRules" || !update["rules"].is_object() {
        return None;
    }
    let setting = update["setting"]["@type"].as_str()?;
    let ix = PRIVACY.iter().position(|(known, _)| *known == setting)?;
    Some((ix, rules_of(&update["rules"])))
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    /// 64-bit id, kept in TDLib's string form.
    pub id: String,
    pub current: bool,
    pub app: String,
    pub device: String,
    pub place: String,
    pub last_active: i64,
}

fn join_nonempty(parts: &[&str], separator: &str) -> String {
    parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(separator)
}

pub fn parse_session(v: &Value) -> Session {
    let id = match &v["id"] {
        Value::String(s) => s.clone(),
        other => int(other).to_string(),
    };
    let app = join_nonempty(&[st(&v["application_name"]), st(&v["application_version"])], " ");
    let system = join_nonempty(&[st(&v["platform"]), st(&v["system_version"])], " ");
    Session {
        id,
        current: v["is_current"].as_bool().unwrap_or(false),
        app: if app.is_empty() { "Unknown app".into() } else { app },
        device: join_nonempty(&[st(&v["device_model"]), &system], ", "),
        place: join_nonempty(&[st(&v["location"]), st(&v["ip_address"])], " · "),
        last_active: int(&v["last_active_date"]),
    }
}

/// This device first, then the most recently used.
pub fn parse_sessions(v: &Value) -> Vec<Session> {
    let mut sessions: Vec<Session> = v["sessions"].as_array().map(|list| list.iter().map(parse_session).collect()).unwrap_or_default();
    sessions.sort_by(|a, b| b.current.cmp(&a.current).then(b.last_active.cmp(&a.last_active)));
    sessions
}

// ---------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Storage {
    pub files_size: i64,
    pub file_count: i64,
    pub database_size: i64,
    pub other_size: i64,
}

pub fn parse_storage(v: &Value) -> Storage {
    Storage {
        files_size: int(&v["files_size"]),
        file_count: int(&v["file_count"]),
        database_size: int(&v["database_size"]),
        other_size: int(&v["language_pack_database_size"]) + int(&v["log_size"]),
    }
}

/// Delete downloaded media and documents. Zero limits mean "keep nothing";
/// with no file types listed TDLib skips thumbnails, profile photos, stickers
/// and wallpapers. Only the files folder is touched: the message database and
/// the login session are stored elsewhere and stay intact.
pub fn clear_cache_request() -> Value {
    json!({
        "@type": "optimizeStorage",
        "size": 0,
        "ttl": 0,
        "count": 0,
        "immunity_delay": 0,
        "file_types": [],
        "chat_ids": [],
        "exclude_chat_ids": [],
        "return_deleted_file_statistics": false,
        "chat_limit": 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(first: &str, last: &str, bio: &str, username: &str) -> ProfileFields {
        ProfileFields { first_name: first.into(), last_name: last.into(), bio: bio.into(), username: username.into() }
    }

    fn kinds(rules: &[Value]) -> Vec<&str> {
        rules.iter().map(|r| r["@type"].as_str().unwrap()).collect()
    }

    #[test]
    fn profile_sends_only_what_changed() {
        let old = fields("Ada", "Stone", "Hello", "adastone");
        assert!(profile_requests(&old, &old).is_empty());
        assert!(profile_requests(&old, &fields(" Ada ", "Stone", "Hello ", "@adastone")).is_empty());

        let requests = profile_requests(&old, &fields("Ada", "Stone", "New bio", "adastone"));
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, ProfilePart::Bio);
        assert_eq!(requests[0].1, json!({"@type": "setBio", "bio": "New bio"}));

        let requests = profile_requests(&old, &fields("Ada", "", "Hello", "@ada_s"));
        assert_eq!(requests.iter().map(|r| r.0).collect::<Vec<_>>(), [ProfilePart::Name, ProfilePart::Username]);
        assert_eq!(requests[0].1, json!({"@type": "setName", "first_name": "Ada", "last_name": ""}));
        assert_eq!(requests[1].1, json!({"@type": "setUsername", "username": "ada_s"}));
    }

    #[test]
    fn username_can_be_removed_or_recased() {
        let old = fields("Ada", "", "", "adastone");
        let removed = profile_requests(&old, &fields("Ada", "", "", ""));
        assert_eq!(removed[0].1["username"], "");
        let recased = profile_requests(&old, &fields("Ada", "", "", "AdaStone"));
        assert_eq!(recased[0].1["username"], "AdaStone");
    }

    #[test]
    fn profile_validation() {
        assert!(validate_profile(&fields("", "x", "", "")).is_some());
        assert!(validate_profile(&fields("Ada", "", "", "abc")).is_some());
        assert!(validate_profile(&fields("Ada", "", "", "has space")).is_some());
        assert!(validate_profile(&fields("Ada", "", "", "")).is_none());
        assert!(validate_profile(&fields("Ada", "", "", "@ada_stone")).is_none());
    }

    #[test]
    fn mute_mapping_keeps_other_fields() {
        let fetched = json!({
            "@type": "scopeNotificationSettings", "mute_for": 0, "sound_id": "5078299559046677200",
            "show_preview": true, "mute_stories": false, "disable_pinned_message_notifications": true,
        });
        assert!(scope_enabled(&fetched));
        let muted = with_scope_enabled(&fetched, false);
        assert_eq!(muted["mute_for"], json!(2147483647));
        assert!(!scope_enabled(&muted));
        assert_eq!(muted["sound_id"], fetched["sound_id"]);
        assert_eq!(muted["show_preview"], json!(true));
        assert_eq!(muted["disable_pinned_message_notifications"], json!(true));
        assert_eq!(with_scope_enabled(&muted, true), fetched);

        // A temporary mute still counts as off.
        assert!(!scope_enabled(&json!({"mute_for": 3600})));

        let hidden = with_scope_preview(&fetched, false);
        assert!(!scope_preview(&hidden));
        assert_eq!(hidden["mute_for"], json!(0));

        let request = scope_request(SCOPES[1].0, &hidden);
        assert_eq!(request["scope"]["@type"], "notificationSettingsScopeGroupChats");
        assert_eq!(request["notification_settings"]["@type"], "scopeNotificationSettings");
        assert_eq!(request["notification_settings"]["sound_id"], fetched["sound_id"]);
    }

    #[test]
    fn privacy_base_is_first_general_rule() {
        let rule = |kind: &str| json!({"@type": kind});
        assert_eq!(base_of(&[rule("userPrivacySettingRuleAllowAll")]), Base::Everybody);
        assert_eq!(
            base_of(&[rule("userPrivacySettingRuleAllowContacts"), rule("userPrivacySettingRuleRestrictAll")]),
            Base::Contacts
        );
        assert_eq!(
            base_of(&[
                json!({"@type": "userPrivacySettingRuleAllowUsers", "user_ids": [5]}),
                rule("userPrivacySettingRuleRestrictAll"),
            ]),
            Base::Nobody
        );
        assert_eq!(base_of(&[]), Base::Nobody);
    }

    #[test]
    fn privacy_merge_preserves_exceptions() {
        let rules = vec![
            json!({"@type": "userPrivacySettingRuleRestrictUsers", "user_ids": [7, 8]}),
            json!({"@type": "userPrivacySettingRuleAllowContacts"}),
            json!({"@type": "userPrivacySettingRuleAllowChatMembers", "chat_ids": [-100]}),
            json!({"@type": "userPrivacySettingRuleAllowPremiumUsers"}),
            json!({"@type": "userPrivacySettingRuleRestrictAll"}),
        ];
        assert_eq!(exception_count(&rules), 4);

        let merged = with_base(&rules, Base::Everybody);
        assert_eq!(
            kinds(&merged),
            [
                "userPrivacySettingRuleRestrictUsers",
                "userPrivacySettingRuleAllowChatMembers",
                "userPrivacySettingRuleAllowPremiumUsers",
                "userPrivacySettingRuleAllowAll",
            ]
        );
        assert_eq!(merged[0]["user_ids"], json!([7, 8]));
        assert_eq!(merged[1]["chat_ids"], json!([-100]));
        assert_eq!(base_of(&merged), Base::Everybody);
        assert_eq!(exception_count(&merged), 4);

        for base in Base::ALL {
            let merged = with_base(&rules, base);
            assert_eq!(base_of(&merged), base);
            assert_eq!(merged.iter().filter(|r| is_base_rule(r)).count(), 1);
        }
        assert_eq!(kinds(&with_base(&[], Base::Nobody)), ["userPrivacySettingRuleRestrictAll"]);

        let request = privacy_set(PRIVACY[0].0, &merged);
        assert_eq!(request["setting"]["@type"], "userPrivacySettingShowStatus");
        assert_eq!(request["rules"]["rules"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn sessions_parse_and_sort() {
        let v = json!({"sessions": [
            {"id": "111", "is_current": false, "application_name": "Telegram Android", "application_version": "11.2",
             "device_model": "Pixel 9", "platform": "Android", "system_version": "15", "last_active_date": 50,
             "ip_address": "203.0.113.9", "location": "Oslo, Norway"},
            {"id": "222", "is_current": false, "application_name": "", "application_version": "",
             "device_model": "", "platform": "", "system_version": "", "last_active_date": 90,
             "ip_address": "", "location": ""},
            {"id": "9007199254740993", "is_current": true, "application_name": "Hotline", "application_version": "0.1.0",
             "device_model": "MacBook Pro", "platform": "macOS", "system_version": "", "last_active_date": 10,
             "ip_address": "198.51.100.4", "location": ""},
        ]});
        let sessions = parse_sessions(&v);
        assert_eq!(sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["9007199254740993", "222", "111"]);
        assert!(sessions[0].current);
        assert_eq!(sessions[0].app, "Hotline 0.1.0");
        assert_eq!(sessions[0].device, "MacBook Pro, macOS");
        assert_eq!(sessions[0].place, "198.51.100.4");
        assert_eq!(sessions[1].app, "Unknown app");
        assert_eq!(sessions[1].device, "");
        assert_eq!(sessions[2].device, "Pixel 9, Android 15");
        assert_eq!(sessions[2].place, "Oslo, Norway · 203.0.113.9");
    }

    #[test]
    fn storage_parses() {
        let s = parse_storage(&json!({"files_size": 1000, "file_count": 3, "database_size": 200,
            "language_pack_database_size": 30, "log_size": 4}));
        assert_eq!(s, Storage { files_size: 1000, file_count: 3, database_size: 200, other_size: 34 });
    }

    #[test]
    fn errors_are_readable() {
        let error = TdError { code: 400, message: "USERNAME_OCCUPIED".into() };
        assert_eq!(friendly_error(&error), "That username is already taken.");
        let other = TdError { code: 400, message: "Something else".into() };
        assert_eq!(friendly_error(&other), "Something else");
    }

    /// Every settings request gets a usable answer from the offline backend.
    #[test]
    fn demo_backend_round_trips() {
        let demo = crate::demo::Demo::new();
        let ask = |request: Value| demo.handle(&request).0;

        let info = ask(json!({"@type": "getUserFullInfo", "user_id": 1}));
        assert!(!info["bio"]["text"].as_str().unwrap().is_empty());
        assert_eq!(ask(json!({"@type": "setBio", "bio": "Hi"}))["@type"], "ok");
        assert_eq!(ask(json!({"@type": "getUserFullInfo", "user_id": 1}))["bio"]["text"], "Hi");
        assert_eq!(ask(json!({"@type": "setUsername", "username": "taken"}))["message"], "USERNAME_OCCUPIED");
        let (answer, updates) = demo.handle(&json!({"@type": "setName", "first_name": "Ada", "last_name": "Stone"}));
        assert_eq!(answer["@type"], "ok");
        assert_eq!(updates[0]["user"]["first_name"], "Ada");

        for (scope, _) in SCOPES {
            let get = json!({"@type": "getScopeNotificationSettings", "scope": {"@type": scope}});
            let fetched = ask(get.clone());
            assert_eq!(fetched["@type"], "scopeNotificationSettings");
            let flipped = with_scope_enabled(&fetched, !scope_enabled(&fetched));
            assert_eq!(ask(scope_request(scope, &flipped))["@type"], "ok");
            assert_eq!(scope_enabled(&ask(get)), scope_enabled(&flipped));
        }

        for (setting, _) in PRIVACY {
            let rules = ask(privacy_get(setting))["rules"].as_array().cloned().unwrap();
            assert!(!rules.is_empty());
            let exceptions = exception_count(&rules);
            for base in Base::ALL {
                assert_eq!(ask(privacy_set(setting, &with_base(&rules, base)))["@type"], "ok");
                let stored = ask(privacy_get(setting))["rules"].as_array().cloned().unwrap();
                assert_eq!(base_of(&stored), base);
                assert_eq!(exception_count(&stored), exceptions);
            }
        }

        let sessions = parse_sessions(&ask(json!({"@type": "getActiveSessions"})));
        assert_eq!(sessions.len(), 3);
        assert!(sessions[0].current);
        ask(json!({"@type": "terminateSession", "session_id": sessions[1].id}));
        assert_eq!(parse_sessions(&ask(json!({"@type": "getActiveSessions"}))).len(), 2);
        ask(json!({"@type": "terminateAllOtherSessions"}));
        assert_eq!(parse_sessions(&ask(json!({"@type": "getActiveSessions"}))).len(), 1);

        assert!(parse_storage(&ask(json!({"@type": "getStorageStatisticsFast"}))).files_size > 0);
        assert_eq!(ask(clear_cache_request())["@type"], "storageStatistics");
        let after = parse_storage(&ask(json!({"@type": "getStorageStatisticsFast"})));
        assert_eq!(after.files_size, 0);
        assert!(after.database_size > 0);
    }
}
