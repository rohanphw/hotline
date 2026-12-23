//! A wholly synthetic Stars shop for the offline demo: one bot, one invoice,
//! a pretend balance. Nothing here reaches a network, and no real Stars or
//! money exist; it only lets the payment sheet's preview, cancel, consent and
//! receipt be tried without an account.

use serde_json::{Value, json};

use super::{ME, STEP, State, failure, message, text, user};

/// The bot and its private chat share an id, as private chats do.
pub const CHAT: i64 = 155;
pub const BOT: i64 = 155;
/// The invoice is the chat's second message.
pub const INVOICE_ID: i64 = 2 * STEP;
pub const PRICE: i64 = 25;
pub const START_BALANCE: i64 = 100;
const TITLE: &str = "Demo Theme Pack";
const DESCRIPTION: &str = "A made-up item for trying payments offline. No real Stars are spent.";
/// Form ids handed out start here, so each looks like TDLib's int64 ids.
const FIRST_FORM: i64 = 155_000_000;

pub(super) struct Shop {
    balance: i64,
    /// The receipt message and when it was paid.
    receipt: Option<(i64, i64)>,
    /// The only form that may be paid: the latest one handed out.
    form: Option<i64>,
    forms: i64,
}

impl Default for Shop {
    fn default() -> Self {
        Shop { balance: START_BALANCE, receipt: None, form: None, forms: 0 }
    }
}

fn id_of(value: &Value) -> i64 {
    value.as_i64().or_else(|| value.as_str()?.parse().ok()).unwrap_or(0)
}

fn product() -> Value {
    json!({"@type": "productInfo", "title": TITLE,
        "description": {"@type": "formattedText", "text": DESCRIPTION, "entities": []}, "photo": null})
}

fn invoice_content(receipt: i64) -> Value {
    json!({
        "@type": "messageInvoice", "product_info": product(), "currency": "XTR", "total_amount": PRICE,
        "start_parameter": "demo", "is_test": true, "need_shipping_address": false,
        "receipt_message_id": receipt, "paid_media": null, "paid_media_caption": null,
    })
}

fn invoice_message(date: i64, receipt: i64) -> Value {
    let mut invoice = message(INVOICE_ID / STEP, CHAT, BOT, date, invoice_content(receipt));
    invoice["reply_markup"] = json!({"@type": "replyMarkupInlineKeyboard", "rows": [[
        {"@type": "inlineKeyboardButton", "text": format!("Pay ⭐️{PRICE}"), "type": {"@type": "inlineKeyboardButtonTypeBuy"}},
    ]]});
    invoice
}

pub(super) fn history(t: i64) -> Vec<Value> {
    vec![
        message(1, CHAT, BOT, t - 7200, text("Welcome to the Demo Shop. Everything here is pretend: no real Stars or money change hands.")),
        invoice_message(t - 7140, 0),
    ]
}

fn messages(state: &mut State) -> Option<&mut Vec<Value>> {
    state.history.iter_mut().find(|(id, _)| *id == CHAT).map(|(_, messages)| messages)
}

pub(super) fn initial_updates(state: &State) -> Vec<Value> {
    let mut bot = user(BOT, "Demo Shop", "", 3, json!({"@type": "userStatusRecently"}));
    bot["user"]["type"] = json!({"@type": "userTypeBot", "can_join_groups": false, "can_read_all_group_messages": false,
        "is_inline": false, "inline_query_placeholder": "", "need_location": false, "can_be_added_to_attachment_menu": false});
    bot["user"]["usernames"] = json!({"active_usernames": ["demoshopbot"]});
    let last = state.history.iter().find(|(id, _)| *id == CHAT).and_then(|(_, m)| m.last()).cloned();
    let date = last.as_ref().map(|m| m["date"].as_i64().unwrap_or(0)).unwrap_or(0);
    let last_id = last.as_ref().map(|m| id_of(&m["id"])).unwrap_or(0);
    vec![
        bot,
        json!({"@type": "updateNewChat", "chat": {
            "id": CHAT, "title": "Demo Shop", "type": {"@type": "chatTypePrivate", "user_id": BOT}, "accent_color_id": 3,
            "unread_count": 0, "unread_mention_count": 0,
            "last_read_inbox_message_id": last_id, "last_read_outbox_message_id": 0,
            "notification_settings": {"use_default_mute_for": false, "mute_for": 0},
            "last_message": last,
            "positions": [{"list": {"@type": "chatListMain"}, "order": (date * 1000 + CHAT).to_string(), "is_pinned": false}],
        }}),
    ]
}

/// The invoice the request names, if it is this shop's.
fn names_invoice(invoice: &Value) -> Option<bool> {
    if invoice["@type"] != "inputInvoiceMessage" || id_of(&invoice["chat_id"]) != CHAT {
        return None;
    }
    Some(id_of(&invoice["message_id"]) == INVOICE_ID)
}

fn balance(state: &State) -> Value {
    json!({"@type": "starTransactions", "star_amount": {"@type": "starAmount", "star_count": state.shop.balance, "nanostar_count": 0},
        "transactions": [], "next_offset": ""})
}

pub(super) fn handle(state: &mut State, request: &Value) -> Option<(Value, Vec<Value>)> {
    match request["@type"].as_str()? {
        "getMessage" if id_of(&request["chat_id"]) == CHAT => {
            let id = id_of(&request["message_id"]);
            let found = messages(state)?.iter().find(|m| id_of(&m["id"]) == id).cloned();
            Some((found.unwrap_or_else(|| failure("MESSAGE_NOT_FOUND")), vec![]))
        }
        "getStarTransactions" if id_of(&request["owner_id"]["user_id"]) == ME => Some((balance(state), vec![])),
        "getPaymentForm" => {
            let ours = names_invoice(&request["input_invoice"])?;
            if !ours {
                return Some((failure("MESSAGE_ID_INVALID"), vec![]));
            }
            if state.shop.receipt.is_some() {
                return Some((failure("INVOICE_ALREADY_PAID"), vec![]));
            }
            state.shop.forms += 1;
            let form = FIRST_FORM + state.shop.forms;
            state.shop.form = Some(form);
            Some((
                json!({"@type": "paymentForm", "id": form.to_string(),
                    "type": {"@type": "paymentFormTypeStars", "star_count": PRICE},
                    "seller_bot_user_id": BOT, "product_info": product()}),
                vec![],
            ))
        }
        "sendPaymentForm" => {
            let ours = names_invoice(&request["input_invoice"])?;
            let shop = &mut state.shop;
            let refusal = if !ours {
                Some("MESSAGE_ID_INVALID")
            } else if shop.receipt.is_some() {
                Some("INVOICE_ALREADY_PAID")
            } else if shop.form.is_none_or(|form| id_of(&request["payment_form_id"]) != form) {
                Some("PAYMENT_FORM_EXPIRED")
            } else if !request["credentials"].is_null() || id_of(&request["tip_amount"]) != 0 {
                // Stars never take credentials or tips.
                Some("PAYMENT_CREDENTIALS_INVALID")
            } else if shop.balance < PRICE {
                Some("BALANCE_TOO_LOW")
            } else {
                None
            };
            if let Some(code) = refusal {
                return Some((failure(code), vec![]));
            }
            let now = crate::util::now();
            shop.balance -= PRICE;
            shop.form = None;
            let receipt_id = state.next_id;
            state.next_id += 1;
            state.shop.receipt = Some((receipt_id * STEP, now));
            let mut receipt = message(receipt_id, CHAT, ME, now, json!({
                "@type": "messagePaymentSuccessful", "invoice_chat_id": CHAT, "invoice_message_id": INVOICE_ID,
                "currency": "XTR", "total_amount": PRICE, "subscription_until_date": 0,
                "is_recurring": false, "is_first_recurring": false, "invoice_name": "",
            }));
            receipt["can_be_saved"] = json!(true);
            let paid = invoice_content(receipt_id * STEP);
            if let Some(history) = messages(state) {
                if let Some(invoice) = history.iter_mut().find(|m| id_of(&m["id"]) == INVOICE_ID) {
                    invoice["content"] = paid.clone();
                }
                history.push(receipt.clone());
            }
            let order = (now * 1000 + CHAT).to_string();
            Some((
                json!({"@type": "paymentResult", "success": true, "verification_url": ""}),
                vec![
                    json!({"@type": "updateMessageContent", "chat_id": CHAT, "message_id": INVOICE_ID, "new_content": paid}),
                    json!({"@type": "updateNewMessage", "message": receipt}),
                    json!({"@type": "updateChatLastMessage", "chat_id": CHAT, "last_message": receipt,
                        "positions": [{"list": {"@type": "chatListMain"}, "order": order, "is_pinned": false}]}),
                    json!({"@type": "updateOwnedStarCount", "star_amount": {"@type": "starAmount",
                        "star_count": state.shop.balance, "nanostar_count": 0}}),
                ],
            ))
        }
        "getPaymentReceipt" if id_of(&request["chat_id"]) == CHAT => {
            let asked = id_of(&request["message_id"]);
            match state.shop.receipt {
                Some((id, date)) if id == asked => Some((
                    json!({"@type": "paymentReceipt", "product_info": product(), "date": date, "seller_bot_user_id": BOT,
                        "type": {"@type": "paymentReceiptTypeStars", "star_count": PRICE, "transaction_id": "demo-transaction-1"}}),
                    vec![],
                )),
                _ => Some((failure("MESSAGE_ID_INVALID"), vec![])),
            }
        }
        _ => None,
    }
}
