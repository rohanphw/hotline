//! Demo-mode answers that live next to the features they serve. Each area
//! gets the first look at a request the core demo backend doesn't know.

use serde_json::Value;

mod admin;
mod calls;
mod convo;
mod create;
mod info;
mod manage;
mod media;
pub mod reactions;
mod recorder;
mod secret;
mod search;
mod stories;
mod topics;
pub mod stickers;

pub use calls::handle as handle_calls;
pub use recorder::recorded;
pub use secret::{CHAT as SECRET_CHAT, history as secret_history, initial_updates as secret_initial_updates};
pub use topics::{initial_updates as topics_initial_updates, seed as topics_seed};

/// Chats created in the demo (by `create`) get ids from here up; the
/// canned demo chats are all below.
const FIRST_CREATED_ID: i64 = 200;

pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    // Secret chats answer only about themselves, before anyone else.
    if let Some(answer) = secret::handle(request) {
        return Some(answer);
    }
    // Stories answer only their own requests, whoever posted them.
    if let Some(answer) = stories::handle(request) {
        return Some(answer);
    }
    // The demo forum answers for itself.
    if let Some(answer) = topics::handle(request) {
        return Some(answer);
    }
    if let Some(answer) = reactions::handle(request) {
        return Some(answer);
    }
    if let Some(answer) = stickers::handle(request) {
        return Some(answer);
    }
    // Global message search and date jumps read every chat's history.
    if let Some(answer) = search::handle(request) {
        return Some(answer);
    }
    // The admin log of the demo group and channel.
    if let Some(answer) = admin::handle(request) {
        return Some(answer);
    }
    let kind = request["@type"].as_str().unwrap_or("");
    // A request about a chat goes to whoever owns that chat first.
    let target = ["chat_id", "supergroup_id", "basic_group_id"]
        .iter()
        .filter_map(|key| request[*key].as_i64())
        .max()
        .unwrap_or(0);
    // People and contacts are `create`'s: it keeps the demo address book
    // and makes private chats for people who don't have one yet.
    let about_people =
        matches!(kind, "createPrivateChat" | "getContacts" | "searchContacts" | "importContacts" | "searchPublicChat");
    if target >= FIRST_CREATED_ID || about_people {
        // "No such name" from one area isn't final: another may know it.
        let failed = |answer: &(Value, Vec<Value>)| answer.0["@type"] == "error";
        let first = create::handle(request);
        if first.as_ref().is_some_and(|answer| !failed(answer)) {
            return first;
        }
        return info::handle(request)
            .or_else(|| manage::handle(request))
            .or_else(|| convo::handle(request))
            .filter(|answer| first.is_none() || !failed(answer))
            .or(first);
    }

    // Both the info panel and the management screen describe the canned
    // groups. Management holds what can be edited (title, type, rights,
    // the demo user as owner), so its fields win; the rest comes from info.
    let described_by_both =
        matches!(kind, "getChat" | "getSupergroup" | "getBasicGroup" | "getSupergroupFullInfo" | "getBasicGroupFullInfo");
    if described_by_both {
        return match (info::handle(request), manage::handle(request)) {
            (Some((Value::Object(mut base), mut updates)), Some((Value::Object(over), more)))
                if base.get("@type") == over.get("@type") =>
            {
                // An empty value means "management doesn't track this".
                let empty = |v: &Value| v.is_null() || v == "" || v.as_array().is_some_and(Vec::is_empty);
                base.extend(over.into_iter().filter(|(_, value)| !empty(value)));
                updates.extend(more);
                Some((Value::Object(base), updates))
            }
            (Some(answer), None) | (None, Some(answer)) => Some(answer),
            // Disagreement about what the object even is: trust management.
            (Some(_), Some(answer)) => Some(answer),
            (None, None) => create::handle(request).or_else(|| convo::handle(request)),
        };
    }

    info::handle(request)
        .or_else(|| manage::handle(request))
        .or_else(|| create::handle(request))
        .or_else(|| convo::handle(request))
        .or_else(|| media::handle(request))
}
