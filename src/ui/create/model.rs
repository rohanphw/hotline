//! Pure logic for the "new" dialog: request building, answer parsing,
//! validation and contact filtering.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::{
    store::User,
    td::{self, TdError},
};

/// Telegram's limits for titles and channel descriptions.
pub const TITLE_LIMIT: usize = 128;
pub const ABOUT_LIMIT: usize = 255;

/// Auto-delete presets offered for a new group: seconds and label.
pub const AUTO_DELETE: [(i32, &str); 4] = [(0, "Off"), (86_400, "1 day"), (7 * 86_400, "1 week"), (31 * 86_400, "1 month")];

fn st(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// TDLib encodes int64 as strings and int53 as numbers; accept both.
fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

/// Readable text for the errors Telegram returns while creating things.
pub fn friendly_error(error: &TdError) -> String {
    match error.message.as_str() {
        "USERNAME_OCCUPIED" => "That link is already taken.".into(),
        "USERNAME_INVALID" => "That link isn't valid. Use 5 to 32 letters, digits or underscores, starting with a letter.".into(),
        "USERNAME_PURCHASE_AVAILABLE" => "That link is reserved and can only be bought.".into(),
        "USERNAME_NOT_OCCUPIED" => "Nobody uses that username.".into(),
        "CHANNELS_ADMIN_PUBLIC_TOO_MUCH" => {
            "You have too many public groups and channels. Make one of them private first.".into()
        }
        "CHANNELS_TOO_MUCH" => "You are in too many groups and channels. Leave some first.".into(),
        "USER_CHANNELS_TOO_MUCH" => "One of these people is in too many groups and channels.".into(),
        "USERS_TOO_MUCH" => "That is more people than a group can hold.".into(),
        "USERS_TOO_FEW" => "Add at least one person.".into(),
        "USER_PRIVACY_RESTRICTED" => "Their privacy settings don't allow this.".into(),
        "USER_NOT_MUTUAL_CONTACT" => "They can only be added by people in their contacts.".into(),
        "USER_RESTRICTED" | "PEER_FLOOD" => {
            "Telegram has limited your account from doing this for now. Try again later.".into()
        }
        "CHAT_TITLE_EMPTY" => "Enter a name.".into(),
        "CHAT_ABOUT_TOO_LONG" => "The description is too long.".into(),
        "FIRSTNAME_INVALID" => "The first name isn't valid.".into(),
        "LASTNAME_INVALID" => "The last name isn't valid.".into(),
        "PHOTO_CROP_SIZE_SMALL" | "PHOTO_EXT_INVALID" | "PHOTO_INVALID" | "IMAGE_PROCESS_FAILED" => {
            "That image can't be used as a photo.".into()
        }
        other => td::humanize_error(other),
    }
}

// ---------------------------------------------------------------------------
// Contacts
// ---------------------------------------------------------------------------

/// Sorting key: case-insensitive by name; names that don't start with a
/// letter or digit go after those that do.
fn sort_key(name: &str) -> (bool, String) {
    let key = name.trim().to_lowercase();
    let symbol = !key.chars().next().is_some_and(char::is_alphanumeric);
    (symbol, key)
}

/// Whether someone can be listed: known, not deleted and not ourselves.
pub fn listable(users: &HashMap<i64, User>, me: i64, id: i64) -> bool {
    id != me && users.get(&id).is_some_and(|u| !u.is_deleted)
}

/// Known, listable people from `ids`, without duplicates, sorted by name.
pub fn sorted_people(ids: &[i64], users: &HashMap<i64, User>, me: i64) -> Vec<i64> {
    let mut out: Vec<i64> = ids.iter().copied().filter(|id| listable(users, me, *id)).collect();
    out.sort_by_cached_key(|id| (sort_key(&users[id].name), *id));
    out.dedup();
    out
}

/// Whether a person matches what was typed: every word must start a word of
/// the name, or the whole query must prefix the username or be in the number.
pub fn matches(user: &User, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let name = user.name.to_lowercase();
    let by_name = query.split_whitespace().all(|word| name.split_whitespace().any(|part| part.starts_with(word)));
    if by_name {
        return true;
    }
    let handle = query.trim_start_matches('@');
    if !handle.is_empty() && user.username.to_lowercase().starts_with(handle) {
        return true;
    }
    let phone_like = query.chars().all(|c| c.is_ascii_digit() || " +-()".contains(c));
    let digits = phone_digits(&query);
    phone_like && digits.len() >= 3 && user.phone.contains(&digits)
}

/// Contacts matching the query (instant, local), plus whatever Telegram's
/// own contact search found, sorted by name.
pub fn filter_people(contacts: &[i64], found: &[i64], users: &HashMap<i64, User>, me: i64, query: &str) -> Vec<i64> {
    let mut ids: Vec<i64> =
        contacts.iter().copied().filter(|id| users.get(id).is_some_and(|u| matches(u, query))).collect();
    ids.extend_from_slice(found);
    sorted_people(&ids, users, me)
}

/// The username a query may be naming: "@name", or a single word that could
/// be one. Public search is only worth asking for these.
pub fn username_query(query: &str) -> Option<String> {
    let query = query.trim();
    let explicit = query.starts_with('@');
    let name = query.trim_start_matches('@');
    let shaped = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
    let long_enough = name.len() >= if explicit { 3 } else { 4 };
    (shaped && long_enough && name.len() <= 32).then(|| name.to_string())
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

/// Problems with a group or channel name, caught before asking Telegram.
pub fn title_problem(title: &str) -> Option<&'static str> {
    let title = title.trim();
    if title.is_empty() {
        Some("Enter a name.")
    } else if title.chars().count() > TITLE_LIMIT {
        Some("That name is too long.")
    } else {
        None
    }
}

/// Usernames are typed with or without "@" or the t.me prefix.
pub fn normalize_username(text: &str) -> String {
    let text = text.trim();
    let text = text.strip_prefix("https://").unwrap_or(text);
    let text = text.strip_prefix("t.me/").unwrap_or(text);
    text.trim_start_matches('@').trim().to_string()
}

/// Problems with a public link that don't need Telegram to spot.
pub fn username_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("Choose a link so people can find the channel.");
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Some("Use only letters, digits and underscores.");
    }
    if !name.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return Some("The link has to start with a letter.");
    }
    if name.len() < 5 {
        return Some("Use at least 5 characters.");
    }
    if name.len() > 32 {
        return Some("Use at most 32 characters.");
    }
    if name.ends_with('_') || name.contains("__") {
        return Some("Underscores can't be doubled or come last.");
    }
    None
}

pub fn phone_digits(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

/// International numbers have 7 to 15 digits including the country code.
pub fn phone_plausible(text: &str) -> bool {
    (7..=15).contains(&phone_digits(text).len())
}

/// Whether the contact form can be submitted.
pub fn contact_ready(first_name: &str, phone: &str) -> bool {
    !first_name.trim().is_empty() && phone_plausible(phone)
}

/// Images Telegram accepts as a chat photo and the app can preview.
pub fn is_photo_path(path: &str) -> bool {
    matches!(crate::util::extension(path).to_lowercase().as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp")
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

pub fn contacts() -> Value {
    json!({"@type": "getContacts"})
}

pub fn search_contacts(query: &str) -> Value {
    json!({"@type": "searchContacts", "query": query, "limit": 50})
}

pub fn public_chat(username: &str) -> Value {
    json!({"@type": "searchPublicChat", "username": username})
}

pub fn public_chats(query: &str) -> Value {
    json!({"@type": "searchPublicChats", "query": query})
}

pub fn private_chat(user_id: i64) -> Value {
    json!({"@type": "createPrivateChat", "user_id": user_id, "force": false})
}

pub fn new_group(title: &str, user_ids: &[i64], auto_delete: i32) -> Value {
    json!({
        "@type": "createNewBasicGroupChat", "user_ids": user_ids, "title": title.trim(),
        "message_auto_delete_time": auto_delete,
    })
}

pub fn new_channel(title: &str, description: &str) -> Value {
    json!({
        "@type": "createNewSupergroupChat", "title": title.trim(), "is_forum": false, "is_channel": true,
        "description": description.trim(), "message_auto_delete_time": 0, "for_import": false,
    })
}

pub fn chat_photo(chat_id: i64, path: &str) -> Value {
    json!({
        "@type": "setChatPhoto", "chat_id": chat_id,
        "photo": {"@type": "inputChatPhotoStatic", "photo": {"@type": "inputFileLocal", "path": path}},
    })
}

pub fn full_info(supergroup_id: i64) -> Value {
    json!({"@type": "getSupergroupFullInfo", "supergroup_id": supergroup_id})
}

/// Makes the chat's main invite link when it doesn't have one yet.
pub fn primary_link(chat_id: i64) -> Value {
    json!({"@type": "replacePrimaryChatInviteLink", "chat_id": chat_id})
}

pub fn check_username(chat_id: i64, username: &str) -> Value {
    json!({"@type": "checkChatUsername", "chat_id": chat_id, "username": username})
}

pub fn set_username(supergroup_id: i64, username: &str) -> Value {
    json!({"@type": "setSupergroupUsername", "supergroup_id": supergroup_id, "username": username})
}

pub fn add_members(chat_id: i64, user_ids: &[i64]) -> Value {
    json!({"@type": "addChatMembers", "chat_id": chat_id, "user_ids": user_ids})
}

pub fn import_contact(first_name: &str, last_name: &str, phone: &str) -> Value {
    json!({"@type": "importContacts", "contacts": [{
        "@type": "importedContact", "phone_number": format!("+{}", phone_digits(phone)),
        "first_name": first_name.trim(), "last_name": last_name.trim(),
    }]})
}

// ---------------------------------------------------------------------------
// Answers
// ---------------------------------------------------------------------------

/// Whether a click beside the dialog closes it: only from the first page,
/// and not while something started there is still underway.
pub fn scrim_closes(first_page: bool, busy: bool, opening: bool) -> bool {
    first_page && !busy && !opening
}

/// Whether a user is one the people list is built from, so that news about
/// them means the list has to be worked out again.
pub fn lists_user(contacts: Option<&[i64]>, found: &[i64], user_id: i64) -> bool {
    user_id != 0 && (contacts.is_some_and(|contacts| contacts.contains(&user_id)) || found.contains(&user_id))
}

pub fn user_ids(users: &Value) -> Vec<i64> {
    users["user_ids"].as_array().into_iter().flatten().map(int).filter(|id| *id != 0).collect()
}

pub fn chat_ids(chats: &Value) -> Vec<i64> {
    chats["chat_ids"].as_array().into_iter().flatten().map(int).filter(|id| *id != 0).collect()
}

/// Someone Telegram refused to add to a new group or channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    pub user_id: i64,
    /// They only accept invitations from Premium users.
    pub premium_would_help: bool,
}

/// People who could not be added, from the answer to `createNewBasicGroupChat`
/// (a `createdBasicGroupChat`) or to `addChatMembers` (a `failedToAddMembers`).
pub fn refused(answer: &Value) -> Vec<Refused> {
    let list = match st(&answer["@type"]) {
        "createdBasicGroupChat" => &answer["failed_to_add_members"]["failed_to_add_members"],
        _ => &answer["failed_to_add_members"],
    };
    list.as_array()
        .into_iter()
        .flatten()
        .map(|member| Refused {
            user_id: int(&member["user_id"]),
            premium_would_help: member["premium_would_allow_invite"].as_bool().unwrap_or(false),
        })
        .filter(|member| member.user_id != 0)
        .collect()
}

/// "Maya", "Maya and Leo", "Maya, Leo and 3 others".
pub fn name_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        [one, two, three] => format!("{one}, {two} and {three}"),
        [one, two, rest @ ..] => format!("{one}, {two} and {} others", rest.len()),
    }
}

/// What to tell the user about people who weren't added; `None` if all were.
pub fn refused_notice(names: &[String]) -> Option<String> {
    if names.is_empty() {
        return None;
    }
    Some(format!(
        "Couldn't add {} because of their privacy settings. You can send them an invite link instead.",
        name_list(names)
    ))
}

/// A chat object's id and, for supergroups and channels, the supergroup id.
pub fn chat_identity(chat: &Value) -> Option<(i64, i64)> {
    let id = int(&chat["id"]);
    (id != 0).then(|| (id, int(&chat["type"]["supergroup_id"])))
}

/// The invite link in a `supergroupFullInfo` or a `chatInviteLink`.
pub fn invite_link(answer: &Value) -> Option<String> {
    let link = match st(&answer["@type"]) {
        "chatInviteLink" => st(&answer["invite_link"]),
        _ => st(&answer["invite_link"]["invite_link"]),
    };
    (!link.is_empty()).then(|| link.to_string())
}

/// Telegram's verdict on a public link, from `checkChatUsername`.
pub fn username_verdict(answer: &Value) -> Result<(), &'static str> {
    match st(&answer["@type"]) {
        "checkChatUsernameResultOk" => Ok(()),
        "checkChatUsernameResultUsernameInvalid" => Err("That link isn't valid."),
        "checkChatUsernameResultUsernameOccupied" => Err("That link is already taken."),
        "checkChatUsernameResultUsernamePurchasable" => Err("That link is reserved and can only be bought."),
        "checkChatUsernameResultPublicChatsTooMany" => {
            Err("You have too many public groups and channels. Make one of them private first.")
        }
        "checkChatUsernameResultPublicGroupsUnavailable" => Err("Public links aren't available to you right now."),
        _ => Err("Couldn't check that link."),
    }
}

/// The Telegram account behind an imported number; `None` if it has none.
pub fn imported_user(answer: &Value) -> Option<i64> {
    answer["user_ids"].as_array().and_then(|ids| ids.first()).map(int).filter(|id| *id != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Status;

    #[test]
    fn a_click_beside_the_dialog_closes_only_an_idle_first_page() {
        assert!(scrim_closes(true, false, false));
        assert!(!scrim_closes(false, false, false), "later pages hold work in progress");
        assert!(!scrim_closes(true, true, false));
        assert!(!scrim_closes(true, false, true), "a chat is being opened");
    }

    #[test]
    fn only_listed_people_make_the_list_stale() {
        assert!(lists_user(Some(&[4, 5]), &[], 5));
        assert!(lists_user(None, &[9], 9));
        assert!(lists_user(Some(&[4]), &[9], 9));
        assert!(!lists_user(Some(&[4, 5]), &[9], 6));
        assert!(!lists_user(None, &[], 6));
        assert!(!lists_user(Some(&[0]), &[0], 0), "an update without a user id");
    }

    fn person(name: &str, username: &str, phone: &str) -> User {
        let (first, last) = name.split_once(' ').unwrap_or((name, ""));
        User {
            first_name: first.to_string().into(),
            last_name: last.to_string().into(),
            name: name.to_string().into(),
            username: username.to_string().into(),
            phone: phone.to_string().into(),
            photo: None,
            accent: 0,
            status: Status::Recently,
            is_bot: false,
            is_contact: false,
            is_deleted: false,
            premium: false,
            emoji_status: Default::default(),
            verified: false,
        }
    }

    fn people() -> HashMap<i64, User> {
        let mut users = HashMap::new();
        users.insert(1, person("Me Myself", "me", "15550100000"));
        users.insert(2, person("maya Okafor", "maya", "15550101111"));
        users.insert(3, person("Tomás Rivera", "tomas", "34600222333"));
        users.insert(4, person("Ingrid Solberg", "ingrid_s", "4790011222"));
        users.insert(5, person("★ Star", "", ""));
        let mut gone = person("Deleted Account", "", "");
        gone.is_deleted = true;
        users.insert(6, gone);
        users
    }

    #[test]
    fn people_sort_by_name_and_skip_the_unlistable() {
        let users = people();
        // 1 is us, 6 is deleted, 99 is unknown; symbols sort last; case is ignored.
        assert_eq!(sorted_people(&[5, 3, 1, 6, 99, 2, 4, 2], &users, 1), vec![4, 2, 3, 5]);
        assert!(sorted_people(&[], &users, 1).is_empty());
    }

    #[test]
    fn matching_uses_name_words_username_and_number() {
        let users = people();
        assert!(matches(&users[&2], ""));
        assert!(matches(&users[&2], "MAY"));
        assert!(matches(&users[&2], "oka"));
        assert!(matches(&users[&2], "o m"));
        assert!(!matches(&users[&2], "aya"));
        assert!(matches(&users[&4], "@ingrid"));
        assert!(matches(&users[&4], "ingrid_"));
        assert!(!matches(&users[&4], "@solberg"));
        assert!(matches(&users[&3], "600 222"));
        assert!(matches(&users[&3], "+34600"));
        assert!(!matches(&users[&3], "60"));
        assert!(!matches(&users[&5], "555"));
    }

    #[test]
    fn filtering_merges_local_matches_with_found_people() {
        let users = people();
        let contacts = [2, 3, 4];
        assert_eq!(filter_people(&contacts, &[], &users, 1, ""), vec![4, 2, 3]);
        assert_eq!(filter_people(&contacts, &[], &users, 1, "t"), vec![3]);
        // Telegram may match in ways we don't (transliteration); keep its hits, once.
        assert_eq!(filter_people(&contacts, &[3, 5, 1], &users, 1, "t"), vec![3, 5]);
        assert!(filter_people(&contacts, &[], &users, 1, "zzz").is_empty());
    }

    #[test]
    fn spots_queries_that_may_be_usernames() {
        assert_eq!(username_query("@abc"), Some("abc".into()));
        assert_eq!(username_query(" durov "), Some("durov".into()));
        assert_eq!(username_query("abc"), None);
        assert_eq!(username_query("two words"), None);
        assert_eq!(username_query("1abcd"), None);
        assert_eq!(username_query("tomás"), None);
        assert_eq!(username_query("@"), None);
    }

    #[test]
    fn validates_titles_links_and_numbers() {
        assert_eq!(title_problem("  "), Some("Enter a name."));
        assert_eq!(title_problem("Book club"), None);
        assert!(title_problem(&"x".repeat(TITLE_LIMIT)).is_none());
        assert!(title_problem(&"x".repeat(TITLE_LIMIT + 1)).is_some());

        assert_eq!(normalize_username(" @news "), "news");
        assert_eq!(normalize_username("https://t.me/news"), "news");
        assert_eq!(normalize_username("t.me/news"), "news");
        assert!(username_problem("").is_some());
        assert!(username_problem("abcd").is_some());
        assert!(username_problem("1abcd").is_some());
        assert!(username_problem("ab cd").is_some());
        assert!(username_problem("abcd_").is_some());
        assert!(username_problem("ab__cd").is_some());
        assert!(username_problem(&"a".repeat(33)).is_some());
        assert_eq!(username_problem("daily_news"), None);

        assert_eq!(phone_digits("+1 (555) 010-4477"), "15550104477");
        assert!(phone_plausible("+1 555 010 4477"));
        assert!(!phone_plausible("+1 555"));
        assert!(!phone_plausible("1234567890123456"));
        assert!(contact_ready("Ada", "+44 20 7946 0958"));
        assert!(!contact_ready(" ", "+44 20 7946 0958"));
        assert!(!contact_ready("Ada", "+44"));

        assert!(is_photo_path("/tmp/Team Photo.JPG"));
        assert!(is_photo_path("a.png"));
        assert!(!is_photo_path("notes.pdf"));
        assert!(!is_photo_path("noextension"));
    }

    #[test]
    fn builds_requests_with_the_schema_field_names() {
        assert_eq!(
            new_group(" Trip ", &[2, 3], 86_400),
            json!({"@type": "createNewBasicGroupChat", "user_ids": [2, 3], "title": "Trip", "message_auto_delete_time": 86_400})
        );
        assert_eq!(new_group("Solo", &[], 0)["user_ids"], json!([]));
        let channel = new_channel("News", " Daily ");
        assert_eq!(channel["@type"], "createNewSupergroupChat");
        assert_eq!(channel["is_channel"], true);
        assert_eq!(channel["is_forum"], false);
        assert_eq!(channel["description"], "Daily");
        assert_eq!(
            chat_photo(7, "/a.jpg"),
            json!({"@type": "setChatPhoto", "chat_id": 7, "photo": {"@type": "inputChatPhotoStatic",
                   "photo": {"@type": "inputFileLocal", "path": "/a.jpg"}}})
        );
        assert_eq!(private_chat(5), json!({"@type": "createPrivateChat", "user_id": 5, "force": false}));
        assert_eq!(add_members(7, &[2]), json!({"@type": "addChatMembers", "chat_id": 7, "user_ids": [2]}));
        assert_eq!(set_username(9, "news"), json!({"@type": "setSupergroupUsername", "supergroup_id": 9, "username": "news"}));
        assert_eq!(check_username(7, "news"), json!({"@type": "checkChatUsername", "chat_id": 7, "username": "news"}));
        let import = import_contact(" Ada ", "", "+44 20 7946 0958");
        assert_eq!(import["contacts"][0], json!({"@type": "importedContact", "phone_number": "+442079460958", "first_name": "Ada", "last_name": ""}));
        assert_eq!(search_contacts("ma")["limit"], 50);
        for (seconds, _) in AUTO_DELETE {
            assert_eq!(seconds % 86_400, 0, "Telegram only takes whole days");
        }
    }

    #[test]
    fn reads_who_could_not_be_added() {
        let created = json!({"@type": "createdBasicGroupChat", "chat_id": -42, "failed_to_add_members": {
            "@type": "failedToAddMembers", "failed_to_add_members": [
                {"@type": "failedToAddMember", "user_id": 6, "premium_would_allow_invite": false, "premium_required_to_send_messages": false},
                {"@type": "failedToAddMember", "user_id": 7, "premium_would_allow_invite": true, "premium_required_to_send_messages": true},
            ]}});
        assert_eq!(
            refused(&created),
            vec![Refused { user_id: 6, premium_would_help: false }, Refused { user_id: 7, premium_would_help: true }]
        );
        let added = json!({"@type": "failedToAddMembers", "failed_to_add_members": [{"user_id": 3}]});
        assert_eq!(refused(&added), vec![Refused { user_id: 3, premium_would_help: false }]);
        assert!(refused(&json!({"@type": "createdBasicGroupChat", "chat_id": 1, "failed_to_add_members": {"failed_to_add_members": []}})).is_empty());
        assert!(refused(&json!({"@type": "ok"})).is_empty());
    }

    #[test]
    fn words_the_notice_for_refused_people() {
        let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(refused_notice(&[]), None);
        assert!(refused_notice(&names(&["Amara"])).unwrap().starts_with("Couldn't add Amara because of their privacy settings."));
        assert_eq!(name_list(&names(&["A", "B"])), "A and B");
        assert_eq!(name_list(&names(&["A", "B", "C"])), "A, B and C");
        assert_eq!(name_list(&names(&["A", "B", "C", "D", "E"])), "A, B and 3 others");
    }

    #[test]
    fn reads_other_answers() {
        assert_eq!(user_ids(&json!({"user_ids": [2, 0, 3]})), vec![2, 3]);
        assert_eq!(chat_ids(&json!({"chat_ids": [-100123, "5"]})), vec![-100123, 5]);
        let chat = json!({"@type": "chat", "id": -1001234, "type": {"@type": "chatTypeSupergroup", "supergroup_id": 1234, "is_channel": true}});
        assert_eq!(chat_identity(&chat), Some((-1001234, 1234)));
        assert_eq!(chat_identity(&json!({"@type": "chat", "id": 9, "type": {"@type": "chatTypePrivate", "user_id": 9}})), Some((9, 0)));
        assert_eq!(chat_identity(&json!({})), None);

        assert_eq!(invite_link(&json!({"@type": "supergroupFullInfo", "invite_link": {"invite_link": "https://t.me/+abc"}})), Some("https://t.me/+abc".into()));
        assert_eq!(invite_link(&json!({"@type": "supergroupFullInfo", "invite_link": null})), None);
        assert_eq!(invite_link(&json!({"@type": "chatInviteLink", "invite_link": "https://t.me/+xyz"})), Some("https://t.me/+xyz".into()));

        assert_eq!(username_verdict(&json!({"@type": "checkChatUsernameResultOk"})), Ok(()));
        assert!(username_verdict(&json!({"@type": "checkChatUsernameResultUsernameOccupied"})).is_err());
        assert!(username_verdict(&json!({"@type": "ok"})).is_err());

        assert_eq!(imported_user(&json!({"@type": "importedContacts", "user_ids": [77], "importer_count": [0]})), Some(77));
        assert_eq!(imported_user(&json!({"@type": "importedContacts", "user_ids": [0], "importer_count": [3]})), None);
        assert_eq!(imported_user(&json!({"@type": "importedContacts", "user_ids": []})), None);

        let error = TdError { code: 400, message: "USERNAME_OCCUPIED".into() };
        assert_eq!(friendly_error(&error), "That link is already taken.");
        let other = TdError { code: 400, message: "Something else".into() };
        assert_eq!(friendly_error(&other), "Something else");
    }

    /// Every request the dialog sends gets a usable answer from the offline
    /// backend, and the answers parse into what the dialog needs.
    #[test]
    fn demo_backend_round_trips() {
        let ask = |request: Value| crate::demo_ext::handle(&request).expect("answered by the demo backend");

        let (all, _) = ask(contacts());
        assert!(user_ids(&all).contains(&2));
        let (found, _) = ask(search_contacts("maya"));
        assert_eq!(user_ids(&found), vec![2]);

        // Opening a contact: an existing chat, and one that has to be made.
        let (chat, _) = ask(private_chat(2));
        assert_eq!(chat_identity(&chat), Some((10, 0)));
        let (chat, _) = ask(private_chat(9));
        let (priya, _) = chat_identity(&chat).unwrap();
        let (by_name, _) = ask(public_chat("priya"));
        assert_eq!(chat_identity(&by_name), Some((priya, 0)));
        assert_eq!(ask(public_chat("nobody_at_all")).0["@type"], "error");
        // The core backend answers this one before the extensions are asked.
        let (public, _) = crate::demo::Demo::new().handle(&public_chats("priya"));
        assert!(chat_ids(&public).is_empty());

        // A group: created, announced to the chat list, one person refused.
        let (created, updates) = ask(new_group("Canal walk", &[2, 6], 86_400));
        let group = created["chat_id"].as_i64().unwrap();
        assert_eq!(refused(&created), vec![Refused { user_id: 6, premium_would_help: false }]);
        let announced = updates.iter().find(|u| u["@type"] == "updateNewChat").expect("the new chat is announced");
        assert_eq!(announced["chat"]["id"], group);
        assert_eq!(announced["chat"]["title"], "Canal walk");
        assert!(announced["chat"]["positions"][0]["order"].as_str().is_some_and(|order| order != "0"));
        let (photo, updates) = ask(chat_photo(group, "/tmp/walk.jpg"));
        assert_eq!(photo["@type"], "ok");
        assert_eq!(updates[0]["@type"], "updateChatPhoto");
        assert_eq!(ask(new_group(" ", &[], 0)).0["@type"], "error");

        // A channel: created, linked, made public, given subscribers.
        let (chat, updates) = ask(new_channel("Field notes", "Weekly"));
        let (channel, supergroup) = chat_identity(&chat).unwrap();
        assert_ne!(supergroup, 0);
        assert!(updates.iter().any(|u| u["@type"] == "updateNewChat" && u["chat"]["type"]["is_channel"] == true));
        let (info, _) = ask(full_info(supergroup));
        assert_eq!(invite_link(&info), None);
        let (link, _) = ask(primary_link(channel));
        let link = invite_link(&link).expect("a fresh invite link");
        assert_eq!(invite_link(&ask(full_info(supergroup)).0), Some(link));
        assert!(username_verdict(&ask(check_username(channel, "taken")).0).is_err());
        assert_eq!(username_verdict(&ask(check_username(channel, "field_notes_weekly")).0), Ok(()));
        assert_eq!(ask(set_username(supergroup, "field_notes_weekly")).0["@type"], "ok");
        assert_eq!(chat_identity(&ask(public_chat("field_notes_weekly")).0), Some((channel, supergroup)));
        assert_eq!(ask(set_username(supergroup, "")).0["@type"], "ok");
        let (added, _) = ask(add_members(channel, &[2, 6]));
        assert_eq!(refused(&added).len(), 1);

        // A contact: on Telegram, and not.
        let (imported, updates) = ask(import_contact("Ada", "Stone", "+44 20 7946 0958"));
        let ada = imported_user(&imported).expect("the number has an account");
        assert_eq!(updates[0]["user"]["id"], ada);
        assert!(chat_identity(&ask(private_chat(ada)).0).is_some());
        assert_eq!(imported_user(&ask(import_contact("Bo", "", "+44 20 7946 0900")).0), None);
    }
}
