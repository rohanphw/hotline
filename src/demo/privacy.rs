//! Read-time privacy for the offline account. Privacy rules and their
//! exceptions are stored with the rest of the account settings in `demo.rs`.

use serde_json::{Value, json};

use super::{State, failure};

pub(super) fn handle(state: &mut State, request: &Value) -> Option<(Value, Vec<Value>)> {
    match request["@type"].as_str()? {
        "getReadDatePrivacySettings" => {
            let show = state.account["show_read_date"].as_bool().unwrap_or(true);
            Some((json!({"@type": "readDatePrivacySettings", "show_read_date": show}), vec![]))
        }
        "setReadDatePrivacySettings" => Some(match request["settings"]["show_read_date"].as_bool() {
            Some(show) => {
                state.account["show_read_date"] = json!(show);
                (json!({"@type": "ok"}), vec![])
            }
            None => (failure("Settings must be non-empty"), vec![]),
        }),
        _ => None,
    }
}
