//! Pure logic for the info panel: member statuses, administrator rights,
//! what one member may do to another, and the requests that carry it out.

use gpui::SharedString;
use serde_json::{Map, Value, json};

use crate::td::TdError;

/// TDLib encodes int64 as strings and int53 as numbers; accept both.
pub fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

pub fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn flag(v: &Value) -> bool {
    v.as_bool().unwrap_or(false)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    Basic,
    Super,
    Channel,
}

// ---------------------------------------------------------------------------
// Administrator rights and member permissions
// ---------------------------------------------------------------------------

/// One `chatAdministratorRights` field. An empty label means the right is not
/// offered for that kind of chat (it is still kept when already granted).
pub struct RightDef {
    pub key: &'static str,
    pub group: &'static str,
    pub channel: &'static str,
}

const fn right(key: &'static str, group: &'static str, channel: &'static str) -> RightDef {
    RightDef { key, group, channel }
}

pub const RIGHTS: [RightDef; 18] = [
    right("can_manage_chat", "", ""),
    right("can_change_info", "Change group info", "Change channel info"),
    right("can_post_messages", "", "Post messages"),
    right("can_edit_messages", "", "Edit messages of others"),
    right("can_delete_messages", "Delete messages", "Delete messages of others"),
    right("can_restrict_members", "Ban users", "Remove subscribers"),
    right("can_invite_users", "Add members", "Add subscribers"),
    right("can_pin_messages", "Pin messages", ""),
    right("can_manage_topics", "Manage topics", ""),
    right("can_manage_video_chats", "Manage video chats", "Manage live streams"),
    right("can_post_stories", "Post stories", "Post stories"),
    right("can_edit_stories", "Edit stories of others", "Edit stories of others"),
    right("can_delete_stories", "Delete stories of others", "Delete stories of others"),
    right("can_manage_direct_messages", "", "Manage direct messages"),
    right("can_manage_tags", "Manage member tags", ""),
    right("can_send_welcome_messages", "", ""),
    right("can_promote_members", "Add new admins", "Add new admins"),
    right("is_anonymous", "Remain anonymous", ""),
];

/// `chatPermissions` fields with the wording shown in the restrict sheet.
pub const PERMS: [(&str, &str); 16] = [
    ("can_send_basic_messages", "Send messages"),
    ("can_send_photos", "Send photos"),
    ("can_send_videos", "Send videos"),
    ("can_send_documents", "Send files"),
    ("can_send_audios", "Send music"),
    ("can_send_voice_notes", "Send voice messages"),
    ("can_send_video_notes", "Send video messages"),
    ("can_send_other_messages", "Send stickers and GIFs"),
    ("can_send_polls", "Send polls"),
    ("can_add_link_previews", "Embed links"),
    ("can_react_to_messages", "React to messages"),
    ("can_edit_tag", "Edit own tag"),
    ("can_invite_users", "Add members"),
    ("can_pin_messages", "Pin messages"),
    ("can_change_info", "Change group info"),
    ("can_create_topics", "Create topics"),
];

fn right_bit(key: &str) -> u32 {
    RIGHTS.iter().position(|r| r.key == key).map(|ix| 1 << ix).unwrap_or(0)
}

fn perm_bit(key: &str) -> u32 {
    PERMS.iter().position(|(k, _)| *k == key).map(|ix| 1 << ix).unwrap_or(0)
}

/// A set of administrator rights; bit `n` is `RIGHTS[n]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rights(pub u32);

impl Rights {
    pub const ALL: Rights = Rights((1 << RIGHTS.len()) - 1);

    pub fn parse(v: &Value) -> Rights {
        Rights(RIGHTS.iter().enumerate().filter(|(_, r)| flag(&v[r.key])).fold(0, |bits, (ix, _)| bits | 1 << ix))
    }

    pub fn has(self, key: &str) -> bool {
        self.0 & right_bit(key) != 0
    }

    pub fn to_json(self) -> Value {
        let mut out = Map::new();
        out.insert("@type".into(), json!("chatAdministratorRights"));
        for (ix, r) in RIGHTS.iter().enumerate() {
            out.insert(r.key.into(), json!(self.0 & (1 << ix) != 0));
        }
        Value::Object(out)
    }
}

/// A set of member permissions; bit `n` is `PERMS[n]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Perms(pub u32);

impl Perms {
    #[cfg(test)]
    pub const ALL: Perms = Perms((1 << PERMS.len()) - 1);

    pub fn parse(v: &Value) -> Perms {
        Perms(PERMS.iter().enumerate().filter(|(_, (key, _))| flag(&v[*key])).fold(0, |bits, (ix, _)| bits | 1 << ix))
    }

    pub fn has(self, key: &str) -> bool {
        self.0 & perm_bit(key) != 0
    }

    pub fn to_json(self) -> Value {
        let mut out = Map::new();
        out.insert("@type".into(), json!("chatPermissions"));
        for (ix, (key, _)) in PERMS.iter().enumerate() {
            out.insert((*key).into(), json!(self.0 & (1 << ix) != 0));
        }
        Value::Object(out)
    }
}

/// Indexes into `RIGHTS` that the editor shows: rights that make sense for
/// this kind of chat and that the promoter holds (nobody can hand out a right
/// they don't have).
pub fn offered_rights(kind: GroupKind, me: &Role, is_forum: bool) -> Vec<usize> {
    let mine = me.rights();
    RIGHTS
        .iter()
        .enumerate()
        .filter(|(ix, r)| {
            let label = if kind == GroupKind::Channel { r.channel } else { r.group };
            !label.is_empty() && mine.0 & (1 << ix) != 0 && (r.key != "can_manage_topics" || is_forum)
        })
        .map(|(ix, _)| ix)
        .collect()
}

pub fn right_label(ix: usize, kind: GroupKind) -> &'static str {
    match RIGHTS.get(ix) {
        Some(r) if kind == GroupKind::Channel => r.channel,
        Some(r) => r.group,
        None => "",
    }
}

/// The rights to send for an administrator: the switches the editor offered,
/// plus whatever the member already held that the editor did not show.
pub fn merged_rights(current: Rights, chosen: Rights, offered: &[usize]) -> Rights {
    let mask = offered.iter().fold(0u32, |bits, ix| bits | 1 << ix);
    Rights((current.0 & !mask) | (chosen.0 & mask) | right_bit("can_manage_chat"))
}

// ---------------------------------------------------------------------------
// Members
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemberId {
    User(i64),
    Chat(i64),
}

impl MemberId {
    pub fn parse(v: &Value) -> MemberId {
        match text(&v["@type"]) {
            "messageSenderChat" => MemberId::Chat(int(&v["chat_id"])),
            _ => MemberId::User(int(&v["user_id"])),
        }
    }

    pub fn to_json(self) -> Value {
        match self {
            MemberId::User(id) => json!({"@type": "messageSenderUser", "user_id": id}),
            MemberId::Chat(id) => json!({"@type": "messageSenderChat", "chat_id": id}),
        }
    }

    pub fn user(self) -> Option<i64> {
        match self {
            MemberId::User(id) => Some(id),
            MemberId::Chat(_) => None,
        }
    }
}

/// A `ChatMemberStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Creator { is_member: bool },
    Admin { can_be_edited: bool, rights: Rights },
    Member,
    Restricted { is_member: bool, until: i64, perms: Perms },
    Left,
    Banned { until: i64 },
}

impl Role {
    pub fn parse(v: &Value) -> Role {
        match text(&v["@type"]) {
            "chatMemberStatusCreator" => Role::Creator { is_member: flag(&v["is_member"]) },
            "chatMemberStatusAdministrator" => {
                Role::Admin { can_be_edited: flag(&v["can_be_edited"]), rights: Rights::parse(&v["rights"]) }
            }
            "chatMemberStatusMember" => Role::Member,
            "chatMemberStatusRestricted" => Role::Restricted {
                is_member: flag(&v["is_member"]),
                until: int(&v["restricted_until_date"]),
                perms: Perms::parse(&v["permissions"]),
            },
            "chatMemberStatusBanned" => Role::Banned { until: int(&v["banned_until_date"]) },
            _ => Role::Left,
        }
    }

    pub fn is_creator(&self) -> bool {
        matches!(self, Role::Creator { .. })
    }

    pub fn is_admin(&self) -> bool {
        matches!(self, Role::Creator { .. } | Role::Admin { .. })
    }

    /// Whether the member is currently in the chat.
    pub fn in_chat(&self) -> bool {
        match self {
            Role::Creator { is_member } | Role::Restricted { is_member, .. } => *is_member,
            Role::Admin { .. } | Role::Member => true,
            Role::Left | Role::Banned { .. } => false,
        }
    }

    /// Administrator rights held: everything for the owner, nothing for members.
    pub fn rights(&self) -> Rights {
        match self {
            Role::Creator { .. } => Rights::ALL,
            Role::Admin { rights, .. } => *rights,
            _ => Rights::default(),
        }
    }

    /// Order for a member list: owner, admins, everyone else.
    pub fn rank(&self) -> u8 {
        match self {
            Role::Creator { .. } => 0,
            Role::Admin { .. } => 1,
            _ => 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub id: MemberId,
    /// The member's tag, which for administrators is their custom title.
    pub tag: SharedString,
    pub role: Role,
    pub inviter: i64,
}

impl Member {
    pub fn parse(v: &Value) -> Member {
        Member {
            id: MemberId::parse(&v["member_id"]),
            tag: text(&v["tag"]).to_string().into(),
            role: Role::parse(&v["status"]),
            inviter: int(&v["inviter_user_id"]),
        }
    }
}

/// A `chatMembers` answer: (total, members).
pub fn parse_members(v: &Value) -> (i32, Vec<Member>) {
    let members: Vec<Member> = v["members"].as_array().into_iter().flatten().map(Member::parse).collect();
    (int(&v["total_count"]) as i32, members)
}

/// The small label after a member's name: the owner, an admin, or a tag.
pub fn role_tag(member: &Member) -> Option<SharedString> {
    let fallback = match member.role {
        Role::Creator { .. } => "owner",
        Role::Admin { .. } => "admin",
        _ => "",
    };
    if !member.tag.is_empty() {
        Some(member.tag.clone())
    } else if !fallback.is_empty() {
        Some(fallback.into())
    } else {
        None
    }
}

/// What the signed-in user may do to another member.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Allowed {
    /// Take out of the chat; they can come back.
    pub remove: bool,
    /// Take out and keep out.
    pub ban: bool,
    pub unban: bool,
    /// Open the permissions sheet (new or existing restrictions).
    pub restrict: bool,
    pub unrestrict: bool,
    pub promote: bool,
    pub edit_admin: bool,
    pub demote: bool,
    /// Change the member's tag (an administrator's custom title).
    pub tag: bool,
}

#[cfg(test)]
impl Allowed {
    pub fn any(&self) -> bool {
        *self != Allowed::default()
    }
}

/// Derive the allowed actions from both statuses. `me` is the signed-in
/// user's status in the chat, `my_id` their user id.
pub fn allowed(kind: GroupKind, me: &Role, my_id: i64, target: &Member) -> Allowed {
    let mut out = Allowed::default();
    if target.id == MemberId::User(my_id) {
        return out;
    }
    let basic = kind == GroupKind::Basic;
    if !me.is_admin() {
        // In a basic group anyone may remove the people they added themselves.
        out.remove = basic && *me == Role::Member && target.inviter == my_id && target.role == Role::Member;
        return out;
    }
    let owner = me.is_creator();
    let rights = me.rights();
    let can_restrict = owner || basic || rights.has("can_restrict_members");
    // Basic groups have no per-admin rights: only the owner appoints admins.
    let can_promote = owner || (!basic && rights.has("can_promote_members"));
    let can_tag = kind == GroupKind::Super && (owner || rights.has("can_manage_tags"));

    match target.role {
        Role::Creator { .. } => {}
        Role::Admin { can_be_edited, .. } => {
            let editable = owner || can_be_edited;
            out.edit_admin = editable && can_promote && !basic;
            out.demote = editable && can_promote;
            out.remove = editable && can_restrict;
            out.ban = out.remove && !basic;
            out.tag = can_tag && editable;
        }
        Role::Member => {
            out.remove = can_restrict;
            out.ban = can_restrict && !basic;
            out.restrict = can_restrict && kind == GroupKind::Super;
            out.promote = can_promote && target.id.user().is_some();
            out.tag = can_tag;
        }
        Role::Restricted { is_member, .. } => {
            out.unrestrict = can_restrict;
            out.restrict = can_restrict && kind == GroupKind::Super;
            out.remove = can_restrict && is_member;
            out.ban = can_restrict;
            out.promote = can_promote && is_member && target.id.user().is_some();
        }
        Role::Banned { .. } => out.unban = can_restrict,
        Role::Left => {}
    }
    out
}

/// Whether the signed-in user may add people to the chat.
pub fn can_invite(me: &Role, defaults: Perms) -> bool {
    match me {
        Role::Creator { .. } => true,
        Role::Admin { rights, .. } => rights.has("can_invite_users"),
        Role::Member => defaults.has("can_invite_users"),
        Role::Restricted { is_member, perms, .. } => {
            *is_member && perms.has("can_invite_users") && defaults.has("can_invite_users")
        }
        Role::Left | Role::Banned { .. } => false,
    }
}

/// Whether the signed-in user may change the chat's name, photo and settings.
pub fn can_edit_info(kind: GroupKind, me: &Role, defaults: Perms) -> bool {
    match me {
        Role::Creator { .. } => true,
        Role::Admin { rights, .. } => kind == GroupKind::Basic || rights.has("can_change_info"),
        Role::Member => kind != GroupKind::Channel && defaults.has("can_change_info"),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Member list filters
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Recent,
    Admins,
    Bots,
    Restricted,
    Banned,
}

impl Filter {
    pub fn label(self, channel: bool) -> &'static str {
        match self {
            Filter::Recent if channel => "Subscribers",
            Filter::Recent => "Members",
            Filter::Admins => "Admins",
            Filter::Bots => "Bots",
            Filter::Restricted => "Restricted",
            Filter::Banned => "Removed",
        }
    }

    /// Whether Telegram searches this list itself; the rest are filtered here.
    pub fn searches_on_server(self) -> bool {
        matches!(self, Filter::Recent | Filter::Restricted | Filter::Banned)
    }

    /// The `SupergroupMembersFilter` for this list and search text.
    pub fn to_json(self, query: &str) -> Value {
        match self {
            Filter::Recent if query.is_empty() => json!({"@type": "supergroupMembersFilterRecent"}),
            Filter::Recent => json!({"@type": "supergroupMembersFilterSearch", "query": query}),
            Filter::Admins => json!({"@type": "supergroupMembersFilterAdministrators"}),
            Filter::Bots => json!({"@type": "supergroupMembersFilterBots"}),
            Filter::Restricted => json!({"@type": "supergroupMembersFilterRestricted", "query": query}),
            Filter::Banned => json!({"@type": "supergroupMembersFilterBanned", "query": query}),
        }
    }

    /// Whether a member of a fully loaded list (a basic group) belongs here.
    pub fn admits(self, member: &Member, is_bot: bool) -> bool {
        match self {
            Filter::Recent => member.role.in_chat(),
            Filter::Admins => member.role.is_admin(),
            Filter::Bots => is_bot,
            Filter::Restricted => matches!(member.role, Role::Restricted { .. }),
            Filter::Banned => matches!(member.role, Role::Banned { .. }),
        }
    }
}

/// The filters worth showing for a chat, given the user's own status.
pub fn filters(kind: GroupKind, me: &Role) -> Vec<Filter> {
    let moderates = me.is_creator() || me.rights().has("can_restrict_members");
    match kind {
        GroupKind::Basic => vec![Filter::Recent, Filter::Admins],
        GroupKind::Super if moderates => {
            vec![Filter::Recent, Filter::Admins, Filter::Bots, Filter::Restricted, Filter::Banned]
        }
        GroupKind::Super => vec![Filter::Recent, Filter::Admins, Filter::Bots],
        GroupKind::Channel if moderates => vec![Filter::Recent, Filter::Admins, Filter::Bots, Filter::Banned],
        GroupKind::Channel => vec![Filter::Recent, Filter::Admins, Filter::Bots],
    }
}

/// Case-insensitive match of a search against a name or username.
pub fn name_matches(name: &str, username: &str, query: &str) -> bool {
    let query = query.trim().trim_start_matches('@').to_lowercase();
    query.is_empty()
        || name.to_lowercase().split_whitespace().any(|word| word.starts_with(&query))
        || name.to_lowercase().starts_with(&query)
        || username.to_lowercase().starts_with(&query)
}

// ---------------------------------------------------------------------------
// Restriction length
// ---------------------------------------------------------------------------

/// How long a restriction lasts: label and seconds (0 = until lifted).
pub const UNTIL: [(&str, i64); 5] =
    [("Forever", 0), ("1 hour", 3600), ("1 day", 86_400), ("1 week", 7 * 86_400), ("30 days", 30 * 86_400)];

pub fn until_date(preset: usize, now: i64) -> i64 {
    match UNTIL.get(preset) {
        Some((_, seconds)) if *seconds > 0 => now + seconds,
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

pub fn status_admin(rights: Rights) -> Value {
    json!({"@type": "chatMemberStatusAdministrator", "can_be_edited": true, "rights": rights.to_json()})
}

pub fn status_member() -> Value {
    json!({"@type": "chatMemberStatusMember", "member_until_date": 0})
}

pub fn status_restricted(is_member: bool, until: i64, perms: Perms) -> Value {
    json!({
        "@type": "chatMemberStatusRestricted", "is_member": is_member,
        "restricted_until_date": until, "permissions": perms.to_json(),
    })
}

pub fn status_left() -> Value {
    json!({"@type": "chatMemberStatusLeft"})
}

pub fn status_banned(until: i64) -> Value {
    json!({"@type": "chatMemberStatusBanned", "banned_until_date": until})
}

pub fn set_status(chat_id: i64, member: MemberId, status: Value) -> Value {
    json!({"@type": "setChatMemberStatus", "chat_id": chat_id, "member_id": member.to_json(), "status": status})
}

/// The requests that take a member out of a chat with `status` (left or
/// banned), in order. For an administrator of a supergroup or channel
/// Telegram treats such a status as a demotion and nothing more, so they are
/// made a plain member first and removed once that has gone through.
pub fn removal_requests(kind: GroupKind, chat_id: i64, target: &Member, status: Value) -> Vec<Value> {
    let mut requests = Vec::new();
    if kind != GroupKind::Basic && matches!(target.role, Role::Admin { .. }) {
        requests.push(set_status(chat_id, target.id, status_member()));
    }
    requests.push(set_status(chat_id, target.id, status));
    requests
}

pub fn set_tag(chat_id: i64, user_id: i64, tag: &str) -> Value {
    json!({"@type": "setChatMemberTag", "chat_id": chat_id, "user_id": user_id, "tag": tag})
}

pub fn get_member(chat_id: i64, member: MemberId) -> Value {
    json!({"@type": "getChatMember", "chat_id": chat_id, "member_id": member.to_json()})
}

pub fn supergroup_members(supergroup_id: i64, filter: Filter, query: &str, offset: usize, limit: usize) -> Value {
    json!({
        "@type": "getSupergroupMembers", "supergroup_id": supergroup_id,
        "filter": filter.to_json(query), "offset": offset, "limit": limit.min(200),
    })
}

/// Requests that add people to a chat. Basic groups take one person per
/// request; supergroups and channels take them together.
pub fn add_members(kind: GroupKind, chat_id: i64, user_ids: &[i64]) -> Vec<Value> {
    let one = |user_id: i64| json!({"@type": "addChatMember", "chat_id": chat_id, "user_id": user_id, "forward_limit": 100});
    match (kind, user_ids) {
        (_, []) => Vec::new(),
        (GroupKind::Basic, ids) => ids.iter().map(|id| one(*id)).collect(),
        (_, [id]) => vec![one(*id)],
        (_, ids) => vec![json!({"@type": "addChatMembers", "chat_id": chat_id, "user_ids": ids})],
    }
}

/// Users a `failedToAddMembers` answer says could not be added.
pub fn failed_to_add(v: &Value) -> Vec<i64> {
    v["failed_to_add_members"].as_array().into_iter().flatten().map(|f| int(&f["user_id"])).collect()
}

/// One line telling how adding people went. `failed` holds display names.
pub fn add_summary(added: usize, failed: &[String], errors: &[String]) -> String {
    let mut parts = Vec::new();
    match added {
        0 => {}
        1 => parts.push("Added 1 person.".to_string()),
        n => parts.push(format!("Added {n} people.")),
    }
    if !failed.is_empty() {
        let names = match failed {
            [one] => one.clone(),
            [a, b] => format!("{a} and {b}"),
            [a, rest @ ..] => format!("{a} and {} others", rest.len()),
            [] => String::new(),
        };
        let verb = if failed.len() == 1 { "doesn't" } else { "don't" };
        parts.push(format!("{names} {verb} allow being added to groups; send an invite link instead."));
    }
    parts.extend(errors.iter().cloned());
    if parts.is_empty() { "Nobody was added.".into() } else { parts.join(" ") }
}

pub fn get_chat(chat_id: i64) -> Value {
    json!({"@type": "getChat", "chat_id": chat_id})
}

pub fn get_supergroup(id: i64) -> Value {
    json!({"@type": "getSupergroup", "supergroup_id": id})
}

pub fn get_basic_group(id: i64) -> Value {
    json!({"@type": "getBasicGroup", "basic_group_id": id})
}

pub fn supergroup_full(id: i64) -> Value {
    json!({"@type": "getSupergroupFullInfo", "supergroup_id": id})
}

pub fn basic_group_full(id: i64) -> Value {
    json!({"@type": "getBasicGroupFullInfo", "basic_group_id": id})
}

pub fn user_full(user_id: i64) -> Value {
    json!({"@type": "getUserFullInfo", "user_id": user_id})
}

pub fn get_user(user_id: i64) -> Value {
    json!({"@type": "getUser", "user_id": user_id})
}

pub fn groups_in_common(user_id: i64, limit: usize) -> Value {
    json!({"@type": "getGroupsInCommon", "user_id": user_id, "offset_chat_id": 0, "limit": limit.min(100)})
}

pub fn set_blocked(user_id: i64, blocked: bool) -> Value {
    let list = if blocked { json!({"@type": "blockListMain"}) } else { Value::Null };
    json!({
        "@type": "setMessageSenderBlockList",
        "sender_id": {"@type": "messageSenderUser", "user_id": user_id},
        "block_list": list,
    })
}

pub fn add_contact(user_id: i64, first_name: &str, last_name: &str, phone: &str) -> Value {
    json!({
        "@type": "addContact", "user_id": user_id,
        "contact": {
            "@type": "importedContact", "phone_number": phone,
            "first_name": first_name, "last_name": last_name,
        },
        "share_phone_number": false,
    })
}

pub fn remove_contact(user_id: i64) -> Value {
    json!({"@type": "removeContacts", "user_ids": [user_id]})
}

pub fn contacts() -> Value {
    json!({"@type": "getContacts"})
}

pub fn search_contacts(query: &str) -> Value {
    json!({"@type": "searchContacts", "query": query, "limit": 50})
}

pub fn search_chats(query: &str) -> Value {
    json!({"@type": "searchChats", "query": query, "limit": 30})
}

pub fn private_chat(user_id: i64) -> Value {
    json!({"@type": "createPrivateChat", "user_id": user_id, "force": false})
}

pub fn leave(chat_id: i64) -> Value {
    json!({"@type": "leaveChat", "chat_id": chat_id})
}

/// Delete a private chat from this account's list, keeping the other side's copy.
pub fn delete_chat(chat_id: i64) -> Value {
    json!({"@type": "deleteChatHistory", "chat_id": chat_id, "remove_from_chat_list": true, "revoke": false})
}

/// The public username of a `supergroup` object.
pub fn group_username(supergroup: &Value) -> &str {
    match text(&supergroup["usernames"]["editable_username"]) {
        "" => text(&supergroup["usernames"]["active_usernames"][0]),
        editable => editable,
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub fn friendly_error(error: &TdError) -> String {
    let message = error.message.as_str();
    let known = match message {
        "USER_PRIVACY_RESTRICTED" => "This person's privacy settings don't allow that.",
        "USER_NOT_MUTUAL_CONTACT" => "This person can only be added by their contacts.",
        "USER_ALREADY_PARTICIPANT" => "This person is already here.",
        "USER_KICKED" => "This person was removed and has to be unbanned first.",
        "USER_CHANNELS_TOO_MUCH" => "This person is in too many groups and channels already.",
        "USERS_TOO_MUCH" => "This chat has reached its member limit.",
        "BOTS_TOO_MUCH" => "This chat has too many bots already.",
        "ADMINS_TOO_MUCH" => "This chat has reached its limit of administrators.",
        "CHAT_ADMIN_REQUIRED" | "RIGHT_FORBIDDEN" | "CHAT_WRITE_FORBIDDEN" => "You don't have the rights to do that.",
        "USER_ADMIN_INVALID" => "You can't change this administrator.",
        "USER_CREATOR" => "You can't do that to the owner.",
        "USER_BOT" => "Bots can only be added as administrators here.",
        "USER_ID_INVALID" | "PEER_ID_INVALID" | "PARTICIPANT_ID_INVALID" => "That person couldn't be found.",
        "USER_NOT_PARTICIPANT" => "This person is not a member.",
        "CHANNEL_PRIVATE" => "You no longer have access to this chat.",
        "CONTACT_ID_INVALID" => "That contact couldn't be found.",
        "ADMIN_RANK_INVALID" | "ADMIN_RANK_EMOJI_NOT_ALLOWED" => "That title can't be used. Keep it short, without emoji.",
        _ => "",
    };
    if !known.is_empty() {
        known.into()
    } else if message.contains("Not enough rights") || message.contains("not enough rights") {
        "You don't have the rights to do that.".into()
    } else {
        crate::td::humanize_error(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(id: i64, role: Role) -> Member {
        Member { id: MemberId::User(id), tag: SharedString::default(), role, inviter: 0 }
    }

    fn admin(keys: &[&str], can_be_edited: bool) -> Role {
        Role::Admin { can_be_edited, rights: Rights(keys.iter().fold(0, |bits, key| bits | right_bit(key))) }
    }

    const OWNER: Role = Role::Creator { is_member: true };

    #[test]
    fn tables_match_the_schema_sizes() {
        // 18 administrator rights and 16 permissions in TDLib 1.8.71.
        assert_eq!(RIGHTS.len(), 18);
        assert_eq!(PERMS.len(), 16);
        let mut keys: Vec<&str> = RIGHTS.iter().map(|r| r.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), 18);
    }

    #[test]
    fn removing_an_admin_demotes_first() {
        let kinds = |requests: &[Value]| -> Vec<String> {
            requests.iter().map(|r| text(&r["status"]["@type"]).to_string()).collect()
        };
        let boss = member(7, admin(&["can_delete_messages"], true));
        let removed = removal_requests(GroupKind::Super, -100, &boss, status_left());
        assert_eq!(kinds(&removed), ["chatMemberStatusMember", "chatMemberStatusLeft"]);
        assert!(removed.iter().all(|r| r["@type"] == "setChatMemberStatus" && r["chat_id"] == -100 && r["member_id"]["user_id"] == 7));
        let banned = removal_requests(GroupKind::Channel, -100, &boss, status_banned(0));
        assert_eq!(kinds(&banned), ["chatMemberStatusMember", "chatMemberStatusBanned"]);
        // Basic groups and plain or restricted members need one request.
        assert_eq!(kinds(&removal_requests(GroupKind::Basic, -5, &boss, status_left())), ["chatMemberStatusLeft"]);
        assert_eq!(kinds(&removal_requests(GroupKind::Super, -100, &member(8, Role::Member), status_banned(0))), ["chatMemberStatusBanned"]);
        let limited = member(9, Role::Restricted { is_member: true, until: 0, perms: Perms::default() });
        assert_eq!(kinds(&removal_requests(GroupKind::Super, -100, &limited, status_left())), ["chatMemberStatusLeft"]);
    }

    #[test]
    fn parses_statuses() {
        assert_eq!(Role::parse(&json!({"@type": "chatMemberStatusCreator", "is_member": true})), OWNER);
        let parsed = Role::parse(&json!({
            "@type": "chatMemberStatusAdministrator", "can_be_edited": true,
            "rights": {"can_manage_chat": true, "can_invite_users": true, "can_pin_messages": false},
        }));
        assert_eq!(parsed, admin(&["can_manage_chat", "can_invite_users"], true));
        assert!(parsed.rights().has("can_invite_users"));
        assert!(!parsed.rights().has("can_pin_messages"));
        assert_eq!(Role::parse(&json!({"@type": "chatMemberStatusMember", "member_until_date": 0})), Role::Member);
        assert_eq!(
            Role::parse(&json!({
                "@type": "chatMemberStatusRestricted", "is_member": true, "restricted_until_date": 99,
                "permissions": {"can_send_basic_messages": true},
            })),
            Role::Restricted { is_member: true, until: 99, perms: Perms(perm_bit("can_send_basic_messages")) }
        );
        assert_eq!(Role::parse(&json!({"@type": "chatMemberStatusBanned", "banned_until_date": 5})), Role::Banned { until: 5 });
        assert_eq!(Role::parse(&json!({"@type": "chatMemberStatusLeft"})), Role::Left);
        assert_eq!(Role::parse(&Value::Null), Role::Left);
    }

    #[test]
    fn rights_and_permissions_round_trip() {
        let rights = Rights(0b1010_0101_0000_1111_01);
        assert_eq!(Rights::parse(&rights.to_json()), rights);
        assert_eq!(rights.to_json()["@type"], "chatAdministratorRights");
        assert_eq!(rights.to_json().as_object().unwrap().len(), RIGHTS.len() + 1);
        let perms = Perms(0b1100_0011_1010_0101);
        assert_eq!(Perms::parse(&perms.to_json()), perms);
        assert_eq!(Perms::ALL.to_json().as_object().unwrap().len(), PERMS.len() + 1);
    }

    #[test]
    fn parses_members() {
        let (total, members) = parse_members(&json!({"@type": "chatMembers", "total_count": 40, "members": [
            {"member_id": {"@type": "messageSenderUser", "user_id": 7}, "tag": "Organizer", "inviter_user_id": 3,
             "status": {"@type": "chatMemberStatusAdministrator", "can_be_edited": false, "rights": {}}},
            {"member_id": {"@type": "messageSenderChat", "chat_id": -100}, "tag": "",
             "status": {"@type": "chatMemberStatusBanned", "banned_until_date": 0}},
        ]}));
        assert_eq!(total, 40);
        assert_eq!(members[0].id, MemberId::User(7));
        assert_eq!(members[0].inviter, 3);
        assert_eq!(role_tag(&members[0]).as_deref(), Some("Organizer"));
        assert_eq!(members[1].id, MemberId::Chat(-100));
        assert_eq!(role_tag(&members[1]), None);
        assert_eq!(role_tag(&member(1, OWNER)).as_deref(), Some("owner"));
        assert_eq!(role_tag(&member(1, admin(&[], true))).as_deref(), Some("admin"));
    }

    #[test]
    fn nobody_acts_on_themselves_or_the_owner() {
        assert!(!allowed(GroupKind::Super, &OWNER, 1, &member(1, OWNER)).any());
        let me = admin(&["can_restrict_members", "can_promote_members", "can_manage_tags"], true);
        assert!(!allowed(GroupKind::Super, &me, 1, &member(2, OWNER)).any());
        assert!(!allowed(GroupKind::Super, &Role::Member, 1, &member(2, Role::Member)).any());
        assert!(!allowed(GroupKind::Channel, &Role::Left, 1, &member(2, Role::Member)).any());
    }

    #[test]
    fn owner_of_a_supergroup_can_do_everything() {
        let on_member = allowed(GroupKind::Super, &OWNER, 1, &member(2, Role::Member));
        assert!(on_member.remove && on_member.ban && on_member.restrict && on_member.promote && on_member.tag);
        assert!(!on_member.unban && !on_member.demote && !on_member.edit_admin && !on_member.unrestrict);

        let on_admin = allowed(GroupKind::Super, &OWNER, 1, &member(2, admin(&[], false)));
        assert!(on_admin.edit_admin && on_admin.demote && on_admin.remove && on_admin.ban);
        assert!(!on_admin.promote && !on_admin.restrict);

        let on_banned = allowed(GroupKind::Super, &OWNER, 1, &member(2, Role::Banned { until: 0 }));
        assert_eq!(on_banned, Allowed { unban: true, ..Allowed::default() });

        let restricted = Role::Restricted { is_member: true, until: 0, perms: Perms::default() };
        let on_restricted = allowed(GroupKind::Super, &OWNER, 1, &member(2, restricted));
        assert!(on_restricted.unrestrict && on_restricted.restrict && on_restricted.remove && on_restricted.ban);
    }

    #[test]
    fn admins_are_limited_by_their_rights() {
        let moderator = admin(&["can_restrict_members"], true);
        let on_member = allowed(GroupKind::Super, &moderator, 1, &member(2, Role::Member));
        assert!(on_member.remove && on_member.ban && on_member.restrict);
        assert!(!on_member.promote && !on_member.tag);

        let promoter = admin(&["can_promote_members"], true);
        let on_member = allowed(GroupKind::Super, &promoter, 1, &member(2, Role::Member));
        assert_eq!(on_member, Allowed { promote: true, ..Allowed::default() });

        // Another admin can only be changed when Telegram says so.
        let both = admin(&["can_restrict_members", "can_promote_members"], true);
        assert!(!allowed(GroupKind::Super, &both, 1, &member(2, admin(&[], false))).any());
        let editable = allowed(GroupKind::Super, &both, 1, &member(2, admin(&[], true)));
        assert!(editable.edit_admin && editable.demote && editable.remove && editable.ban);
    }

    #[test]
    fn channels_and_basic_groups_have_fewer_actions() {
        let on_subscriber = allowed(GroupKind::Channel, &OWNER, 1, &member(2, Role::Member));
        assert!(on_subscriber.remove && on_subscriber.ban && on_subscriber.promote);
        assert!(!on_subscriber.restrict && !on_subscriber.tag);

        let on_member = allowed(GroupKind::Basic, &OWNER, 1, &member(2, Role::Member));
        assert_eq!(on_member, Allowed { remove: true, promote: true, ..Allowed::default() });
        let on_admin = allowed(GroupKind::Basic, &OWNER, 1, &member(2, admin(&[], true)));
        assert_eq!(on_admin, Allowed { remove: true, demote: true, ..Allowed::default() });

        // A basic group admin removes members but appoints nobody.
        let basic_admin = admin(&[], false);
        let on_member = allowed(GroupKind::Basic, &basic_admin, 1, &member(2, Role::Member));
        assert_eq!(on_member, Allowed { remove: true, ..Allowed::default() });

        // A plain member may remove the people they invited.
        let mut invited = member(2, Role::Member);
        invited.inviter = 1;
        assert!(allowed(GroupKind::Basic, &Role::Member, 1, &invited).remove);
        assert!(!allowed(GroupKind::Super, &Role::Member, 1, &invited).any());
    }

    #[test]
    fn inviting_and_editing_follow_status_and_defaults() {
        let invite = Perms(perm_bit("can_invite_users"));
        assert!(can_invite(&OWNER, Perms::default()));
        assert!(can_invite(&admin(&["can_invite_users"], true), Perms::default()));
        assert!(!can_invite(&admin(&[], true), invite));
        assert!(can_invite(&Role::Member, invite));
        assert!(!can_invite(&Role::Member, Perms::default()));
        assert!(!can_invite(&Role::Left, invite));
        assert!(!can_invite(&Role::Restricted { is_member: true, until: 0, perms: Perms::default() }, invite));

        assert!(can_edit_info(GroupKind::Channel, &OWNER, Perms::default()));
        assert!(can_edit_info(GroupKind::Super, &admin(&["can_change_info"], true), Perms::default()));
        assert!(!can_edit_info(GroupKind::Super, &admin(&[], true), Perms::ALL));
        assert!(can_edit_info(GroupKind::Basic, &admin(&[], true), Perms::default()));
        assert!(can_edit_info(GroupKind::Super, &Role::Member, Perms::ALL));
        assert!(!can_edit_info(GroupKind::Channel, &Role::Member, Perms::ALL));
    }

    #[test]
    fn editor_offers_only_what_the_promoter_holds() {
        let all: Vec<&str> = offered_rights(GroupKind::Super, &OWNER, false).into_iter().map(|ix| RIGHTS[ix].key).collect();
        assert!(all.contains(&"can_pin_messages") && all.contains(&"is_anonymous"));
        assert!(!all.contains(&"can_post_messages") && !all.contains(&"can_manage_topics"));
        assert!(!all.contains(&"can_manage_chat"));
        assert!(offered_rights(GroupKind::Super, &OWNER, true).iter().any(|ix| RIGHTS[*ix].key == "can_manage_topics"));

        let channel: Vec<&str> =
            offered_rights(GroupKind::Channel, &OWNER, false).into_iter().map(|ix| RIGHTS[ix].key).collect();
        assert!(channel.contains(&"can_post_messages") && !channel.contains(&"can_pin_messages"));

        let me = admin(&["can_promote_members", "can_delete_messages"], true);
        let mine: Vec<&str> = offered_rights(GroupKind::Super, &me, false).into_iter().map(|ix| RIGHTS[ix].key).collect();
        assert_eq!(mine, vec!["can_delete_messages", "can_promote_members"]);
    }

    #[test]
    fn merged_rights_keep_what_was_not_offered() {
        let offered = vec![1usize, 4];
        let current = Rights(right_bit("can_post_stories") | right_bit("can_change_info"));
        let chosen = Rights(right_bit("can_delete_messages"));
        let merged = merged_rights(current, chosen, &offered);
        assert!(merged.has("can_manage_chat"));
        assert!(merged.has("can_post_stories"));
        assert!(merged.has("can_delete_messages"));
        assert!(!merged.has("can_change_info"));
    }

    #[test]
    fn filters_follow_kind_and_rights() {
        assert_eq!(filters(GroupKind::Basic, &OWNER), vec![Filter::Recent, Filter::Admins]);
        assert!(filters(GroupKind::Super, &OWNER).contains(&Filter::Restricted));
        assert!(!filters(GroupKind::Super, &Role::Member).contains(&Filter::Banned));
        assert!(!filters(GroupKind::Channel, &OWNER).contains(&Filter::Restricted));
        assert_eq!(Filter::Recent.to_json("")["@type"], "supergroupMembersFilterRecent");
        assert_eq!(Filter::Recent.to_json("ma"), json!({"@type": "supergroupMembersFilterSearch", "query": "ma"}));
        assert_eq!(Filter::Banned.to_json("x")["query"], "x");
        assert!(Filter::Admins.admits(&member(1, OWNER), false));
        assert!(!Filter::Recent.admits(&member(1, Role::Banned { until: 0 }), false));
        assert!(Filter::Bots.admits(&member(1, Role::Member), true));
    }

    #[test]
    fn names_match_by_word_prefix() {
        assert!(name_matches("Maya Okafor", "maya", "oka"));
        assert!(name_matches("Maya Okafor", "mayao", "@MAY"));
        assert!(name_matches("Maya Okafor", "", ""));
        assert!(!name_matches("Maya Okafor", "maya", "kafor"));
    }

    #[test]
    fn restriction_presets() {
        assert_eq!(until_date(0, 1000), 0);
        assert_eq!(until_date(1, 1000), 4600);
        assert_eq!(until_date(99, 1000), 0);
    }

    #[test]
    fn builds_member_requests() {
        let request = set_status(20, MemberId::User(5), status_banned(0));
        assert_eq!(request["member_id"], json!({"@type": "messageSenderUser", "user_id": 5}));
        assert_eq!(request["status"], json!({"@type": "chatMemberStatusBanned", "banned_until_date": 0}));
        let restricted = status_restricted(true, 77, Perms(1));
        assert_eq!(restricted["permissions"]["can_send_basic_messages"], true);
        assert_eq!(restricted["permissions"]["can_send_polls"], false);
        assert_eq!(status_admin(Rights::ALL)["rights"]["can_promote_members"], true);
        assert_eq!(supergroup_members(20, Filter::Recent, "", 50, 500)["limit"], 200);

        assert!(add_members(GroupKind::Super, 20, &[]).is_empty());
        assert_eq!(add_members(GroupKind::Super, 20, &[5])[0]["@type"], "addChatMember");
        let many = add_members(GroupKind::Channel, 30, &[5, 6]);
        assert_eq!(many.len(), 1);
        assert_eq!(many[0]["user_ids"], json!([5, 6]));
        assert_eq!(add_members(GroupKind::Basic, 50, &[5, 6]).len(), 2);

        assert_eq!(set_blocked(5, true)["block_list"]["@type"], "blockListMain");
        assert!(set_blocked(5, false)["block_list"].is_null());
        assert_eq!(failed_to_add(&json!({"failed_to_add_members": [{"user_id": 7}]})), vec![7]);
    }

    #[test]
    fn summarises_adding_people() {
        assert_eq!(add_summary(2, &[], &[]), "Added 2 people.");
        assert_eq!(add_summary(0, &[], &[]), "Nobody was added.");
        let line = add_summary(1, &["Leo".into()], &[]);
        assert!(line.starts_with("Added 1 person. Leo doesn't allow"));
        assert!(add_summary(0, &["A".into(), "B".into(), "C".into()], &[]).starts_with("A and 2 others don't"));
    }

    #[test]
    fn explains_common_failures() {
        let error = |message: &str| TdError { code: 400, message: message.into() };
        assert!(friendly_error(&error("USER_PRIVACY_RESTRICTED")).contains("privacy"));
        assert!(friendly_error(&error("Not enough rights to restrict the member")).contains("rights"));
        assert_eq!(friendly_error(&error("Something else")), "Something else");
    }

    /// Every request this panel sends gets a sensible answer in demo mode.
    #[test]
    fn demo_answers_every_request() {
        let rights = Rights(right_bit("can_manage_chat") | right_bit("can_delete_messages"));
        let mut requests = vec![
            get_chat(20),
            get_chat(10),
            get_supergroup(20),
            get_supergroup(30),
            get_basic_group(50),
            supergroup_full(20),
            supergroup_full(30),
            basic_group_full(50),
            groups_in_common(2, 100),
            get_user(2),
            get_member(20, MemberId::User(3)),
            get_member(50, MemberId::User(9)),
            supergroup_members(20, Filter::Recent, "", 0, 50),
            supergroup_members(20, Filter::Recent, "ma", 0, 50),
            supergroup_members(20, Filter::Admins, "", 0, 50),
            supergroup_members(20, Filter::Bots, "", 0, 50),
            supergroup_members(20, Filter::Restricted, "", 0, 50),
            supergroup_members(20, Filter::Banned, "", 0, 50),
            contacts(),
            search_contacts("ma"),
            private_chat(3),
            set_blocked(3, true),
            set_blocked(3, false),
            add_contact(5, "Kenji", "Watanabe", ""),
            remove_contact(5),
            set_status(20, MemberId::User(5), status_admin(rights)),
            set_tag(20, 5, "Speaker"),
            set_status(20, MemberId::User(5), status_member()),
            set_status(20, MemberId::User(5), status_restricted(true, 0, Perms(1))),
            set_status(20, MemberId::User(5), status_banned(0)),
            set_status(20, MemberId::User(5), status_left()),
            set_status(50, MemberId::User(9), status_left()),
            delete_chat(40),
            leave(50),
        ];
        requests.extend(add_members(GroupKind::Super, 20, &[5]));
        requests.extend(add_members(GroupKind::Super, 20, &[8, 9]));
        requests.extend(add_members(GroupKind::Basic, 50, &[2]));
        for request in requests {
            let (answer, _) = crate::demo_ext::handle(&request)
                .unwrap_or_else(|| panic!("demo mode has no answer for {}", request["@type"]));
            assert_ne!(answer["@type"], "error", "demo mode failed {request}: {answer}");
        }

        // Answers have the shapes the panel parses.
        let (members, _) = crate::demo_ext::handle(&supergroup_members(20, Filter::Admins, "", 0, 50)).unwrap();
        let (_, admins) = parse_members(&members);
        assert!(admins.iter().any(|m| m.role.is_creator()));
        assert!(admins.iter().any(|m| matches!(m.role, Role::Admin { .. }) && !m.tag.is_empty()));
        let (group, _) = crate::demo_ext::handle(&get_supergroup(20)).unwrap();
        assert!(Role::parse(&group["status"]).is_admin());
        let (full, _) = crate::demo_ext::handle(&basic_group_full(50)).unwrap();
        assert!(parse_members(&full).1.len() >= 3);
        // Requests the core demo backend answers itself still parse here.
        let demo = crate::demo::Demo::new();
        assert_ne!(demo.handle(&user_full(2)).0["@type"], "error");
        assert_ne!(demo.handle(&search_chats("ma")).0["@type"], "error");
    }
}
