//! Bot payments: invoice messages, Telegram Stars checkout, and links to a
//! seller's own payment page.
//!
//! Hotline never collects card details. Stars are paid through TDLib only
//! after an explicit final confirmation. Regular (money) invoices can only
//! continue on the provider's web page, opened in the browser after the user
//! agrees. One payment is on its way at a time, the sheet cannot be closed
//! while it is, and an invoice that carries a receipt or was paid in this
//! session is never offered for payment again. A payment Telegram did not
//! clearly accept or refuse is treated as possibly charged.

use std::{
    collections::HashMap,
    sync::Arc,
};

use gpui::{AnyElement, Context, Div, ElementId, FontWeight, SharedString, Stateful, div, http_client::Url, prelude::*};
use serde_json::{Value, json};

use super::Hotline;
use super::convo::overlay::dialog_row;
use super::widgets::{primary_button, tab_button};
use crate::store::{Entity as Mark, RichText};
use crate::td::{Td, TdError};
use crate::theme::{self, px};
use crate::util;

const PAID_NOTE: &str = "This invoice has already been paid.";
const PAID_DONE: &str = "Payment complete. The seller has been notified.";
const UNCONFIRMED: &str =
    "Telegram didn’t confirm this payment. Check the chat for a receipt and your Stars balance before trying again.";
const NO_CARDS: &str =
    "This invoice is paid by card, and Hotline doesn’t collect card details. Pay it in an official Telegram app.";

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

fn st(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// TDLib sends 64-bit numbers as strings.
fn int(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).unwrap_or(0)
}

fn flag(v: &Value) -> bool {
    v.as_bool().unwrap_or(false)
}

/// What an invoice costs.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Price {
    Stars(i64),
    /// Stars charged every `period` seconds until cancelled.
    Subscription { stars: i64, period: i32 },
    /// Real money, through a payment provider.
    Regular {
        currency: String,
        total: i64,
        parts: Vec<(String, i64)>,
        test: bool,
        /// The provider's own payment page (`https` only).
        page: Option<String>,
        /// Other pages Telegram offers for paying (title, `https` URL).
        options: Vec<(String, String)>,
    },
}

impl Price {
    /// Stars charged now, for prices Hotline can pay itself.
    pub(super) fn stars(&self) -> Option<i64> {
        match self {
            Price::Stars(stars) | Price::Subscription { stars, .. } => Some(*stars),
            Price::Regular { .. } => None,
        }
    }

    fn label(&self) -> String {
        match self {
            Price::Stars(stars) => stars_label(*stars),
            Price::Subscription { stars, period } => format!("{} {}", stars_label(*stars), period_label(*period)),
            Price::Regular { currency, total, .. } => format_amount(currency, *total),
        }
    }
}

/// A payment form ready to show.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Offer {
    /// Sent back unchanged to pay this exact form.
    pub form_id: String,
    pub seller: i64,
    pub provider: i64,
    pub title: String,
    pub description: String,
    pub price: Price,
}

/// A payment page Hotline may offer to open: parsed strictly, `https` only,
/// with a named host and no embedded credentials. Returns the canonical
/// serialization, which is what gets opened, so the host shown is the host
/// visited. Anything the parser would silently repair (spaces, tabs,
/// backslashes, control characters) is refused instead.
pub(super) fn web_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let suspicious = |c: char| c.is_whitespace() || c.is_control() || c == '\\';
    if raw.is_empty() || raw.len() > 2048 || raw.chars().any(suspicious) {
        return None;
    }
    // Exactly "https://" then the host: the parser would otherwise read
    // "https:host" or "https:///host" as a link to that host.
    let rest = raw.get(..8).filter(|scheme| scheme.eq_ignore_ascii_case("https://")).map(|_| &raw[8..])?;
    if rest.is_empty() || rest.starts_with('/') {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let host = url.host_str().filter(|host| !host.is_empty())?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() || host.ends_with('.') {
        return None;
    }
    Some(url.as_str().to_string())
}

/// The host of a URL `web_url` accepted (punycode for international names,
/// so look-alike letters show as what they are).
fn host(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?.to_string();
            Some(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
        })
        .unwrap_or_default()
}

/// Strip characters that could disguise a name (bidi overrides, isolates,
/// zero-width and control characters) and keep it a readable length.
fn clean_name(raw: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
    };
    let name: String = raw.chars().filter(|c| !hidden(*c)).collect();
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    match name.char_indices().nth(64) {
        Some((cut, _)) => format!("{}…", &name[..cut]),
        None => name,
    }
}

/// How a seller is named on the sheet. Never empty: an unknown or nameless
/// account still shows which one will be paid.
pub(super) fn recipient_label(name: &str, username: &str, id: i64) -> String {
    let name = clean_name(name);
    let username = clean_name(username);
    match (name.is_empty(), username.is_empty()) {
        (false, false) => format!("{name} (@{username})"),
        (false, true) => name,
        (true, false) => format!("@{username}"),
        (true, true) if id != 0 => format!("Unknown bot (ID {id})"),
        (true, true) => "Unknown seller".into(),
    }
}

/// Who may be paid for an invoice message: the bot that sent it, or the bot
/// it was sent through. Empty when the message names no bot at all.
pub(super) fn expected_sellers(message: &Value) -> Vec<i64> {
    let mut sellers = Vec::new();
    if st(&message["sender_id"]["@type"]) == "messageSenderUser" {
        sellers.push(int(&message["sender_id"]["user_id"]));
    }
    sellers.push(int(&message["via_bot_user_id"]));
    // A forwarded invoice is still the original bot's.
    let origin = &message["forward_info"]["origin"];
    if st(&origin["@type"]) == "messageOriginUser" {
        sellers.push(int(&origin["sender_user_id"]));
    }
    sellers.retain(|id| *id != 0);
    sellers.dedup();
    sellers
}

/// The form must be for the bot the invoice came from.
pub(super) fn check_seller(offer: &Offer, sellers: &[i64]) -> Result<(), String> {
    if offer.seller == 0 || (!sellers.is_empty() && !sellers.contains(&offer.seller)) {
        return Err("This payment form doesn’t match the invoice. Nothing was charged.".into());
    }
    Ok(())
}

/// The `paymentForm` TDLib returned, or why it cannot be shown.
pub(super) fn parse_offer(form: &Value) -> Result<Offer, String> {
    if st(&form["@type"]) != "paymentForm" {
        return Err("Telegram didn’t return a payment form.".into());
    }
    let form_id = match &form["id"] {
        Value::String(id) => id.trim().to_string(),
        Value::Number(id) => id.to_string(),
        _ => String::new(),
    };
    // An int64 id, sent back exactly as received.
    if form_id.parse::<i64>().map_or(true, |id| id == 0) {
        return Err("Telegram didn’t return a payment form.".into());
    }
    let kind = &form["type"];
    let price = match st(&kind["@type"]) {
        "paymentFormTypeStars" => match int(&kind["star_count"]) {
            stars if stars > 0 => Price::Stars(stars),
            _ => return Err("This invoice has no price.".into()),
        },
        "paymentFormTypeStarSubscription" => {
            let pricing = &kind["pricing"];
            let (stars, period) = (int(&pricing["star_count"]), int(&pricing["period"]));
            if stars <= 0 || period <= 0 || period > i64::from(i32::MAX) {
                return Err("This subscription has no price.".into());
            }
            Price::Subscription { stars, period: period as i32 }
        }
        "paymentFormTypeRegular" => {
            let invoice = &kind["invoice"];
            let currency = st(&invoice["currency"]).trim().to_ascii_uppercase();
            let parts: Vec<(String, i64)> = invoice["price_parts"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|part| (st(&part["label"]).trim().to_string(), int(&part["amount"])))
                .collect();
            let total = parts.iter().try_fold(0i64, |sum, (_, amount)| sum.checked_add(*amount));
            let (Some(total), false) = (total, currency.is_empty()) else {
                return Err("This invoice has no price.".into());
            };
            let page = match st(&kind["payment_provider"]["@type"]) {
                "paymentProviderOther" => web_url(st(&kind["payment_provider"]["url"])),
                _ => None,
            };
            let options = kind["additional_payment_options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    let url = web_url(st(&option["url"]))?;
                    let title = match clean_name(st(&option["title"])) {
                        title if title.is_empty() => host(&url),
                        title => title,
                    };
                    Some((title, url))
                })
                .collect();
            Price::Regular { currency, total, parts, test: flag(&invoice["is_test"]), page, options }
        }
        _ => return Err("This kind of payment isn’t supported in Hotline yet.".into()),
    };
    let info = &form["product_info"];
    Ok(Offer {
        form_id,
        seller: int(&form["seller_bot_user_id"]),
        provider: int(&kind["payment_provider_user_id"]),
        title: st(&info["title"]).trim().to_string(),
        description: st(&info["description"]["text"]).trim().to_string(),
        price,
    })
}

/// Pay a Stars form. Credentials are null: nothing but Stars is spent.
pub(super) fn pay_request(chat_id: i64, message_id: i64, form_id: &str) -> Value {
    json!({
        "@type": "sendPaymentForm",
        "input_invoice": {"@type": "inputInvoiceMessage", "chat_id": chat_id, "message_id": message_id},
        "payment_form_id": form_id,
        "order_info_id": "",
        "shipping_option_id": "",
        "credentials": null,
        "tip_amount": 0,
    })
}

fn form_request(chat_id: i64, message_id: i64) -> Value {
    json!({
        "@type": "getPaymentForm",
        "input_invoice": {"@type": "inputInvoiceMessage", "chat_id": chat_id, "message_id": message_id},
        "theme": null,
    })
}

fn balance_request(me: i64) -> Value {
    json!({
        "@type": "getStarTransactions",
        "owner_id": {"@type": "messageSenderUser", "user_id": me},
        "subscription_id": "",
        "direction": null,
        "offset": "",
        "limit": 1,
    })
}

/// Whole Stars owned, from `starTransactions`. None when the answer has no
/// balance or a nonsensical one.
pub(super) fn parse_balance(answer: &Value) -> Option<i64> {
    let amount = &answer["star_amount"];
    if st(&answer["@type"]) != "starTransactions" || !amount.is_object() {
        return None;
    }
    Some(int(&amount["star_count"])).filter(|stars| *stars >= 0)
}

/// What a fresh copy of the message says about paying it.
#[derive(Debug, PartialEq)]
pub(super) enum InvoiceState {
    NotInvoice,
    /// Paid; the id of the receipt message.
    Paid(i64),
    Open,
}

/// The message must be the one asked for: same chat, same id.
pub(super) fn invoice_state(message: &Value, chat_id: i64, message_id: i64) -> InvoiceState {
    let content = &message["content"];
    let same = int(&message["chat_id"]) == chat_id && int(&message["id"]) == message_id;
    if !same || st(&content["@type"]) != "messageInvoice" {
        return InvoiceState::NotInvoice;
    }
    match int(&content["receipt_message_id"]) {
        0 => InvoiceState::Open,
        receipt => InvoiceState::Paid(receipt),
    }
}

/// "You paid 50 Stars." from a `paymentReceipt`.
pub(super) fn receipt_summary(receipt: &Value) -> Option<String> {
    let kind = &receipt["type"];
    let amount = match st(&kind["@type"]) {
        "paymentReceiptTypeStars" => stars_label(int(&kind["star_count"])),
        "paymentReceiptTypeRegular" => {
            let invoice = &kind["invoice"];
            let parts = invoice["price_parts"].as_array().into_iter().flatten().map(|p| int(&p["amount"]));
            let total = parts.chain([int(&kind["tip_amount"])]).try_fold(0i64, i64::checked_add)?;
            format_amount(st(&invoice["currency"]), total)
        }
        _ => return None,
    };
    Some(format!("You paid {amount}."))
}

fn stars_label(stars: i64) -> String {
    if stars == 1 { "1 Star".into() } else { format!("{stars} Stars") }
}

fn period_label(seconds: i32) -> String {
    match seconds {
        2_592_000 => "per month".into(),
        31_536_000 => "per year".into(),
        604_800 => "per week".into(),
        86_400 => "per day".into(),
        s if s % 86_400 == 0 => format!("every {} days", s / 86_400),
        s => format!("every {}", crate::store::self_destruct_label(s)),
    }
}

/// Digits after the point in Telegram's smallest units.
fn exponent(currency: &str) -> u32 {
    match currency {
        "XTR" | "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX" | "UYI"
        | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        _ => 2,
    }
}

/// An amount in the currency's smallest units: 1250 USD → "12.50 USD".
pub(super) fn format_amount(currency: &str, amount: i64) -> String {
    let currency = currency.trim().to_ascii_uppercase();
    if currency == "XTR" {
        return stars_label(amount);
    }
    let sign = if amount < 0 { "-" } else { "" };
    let abs = amount.unsigned_abs();
    let digits = exponent(&currency);
    let number = if digits == 0 {
        abs.to_string()
    } else {
        let unit = 10u64.pow(digits);
        format!("{}.{:0width$}", abs / unit, abs % unit, width = digits as usize)
    };
    format!("{sign}{number} {currency}").trim_end().to_string()
}

/// The service line for `messagePaymentSuccessful`.
pub(crate) fn payment_line(content: &Value) -> String {
    let currency = st(&content["currency"]);
    if currency.is_empty() {
        return "Payment completed".into();
    }
    format!("Payment of {} completed", format_amount(currency, int(&content["total_amount"])))
}

/// The bubble text of a `messageInvoice`: bold title, description, price.
pub(crate) fn invoice_text(content: &Value) -> RichText {
    let info = &content["product_info"];
    let title = st(&info["title"]).trim();
    let description = RichText::parse(&info["description"]);
    let mut text = String::new();
    let mut entities = Vec::new();
    let mut custom_emoji = Vec::new();
    if !title.is_empty() {
        text.push_str(title);
        entities.push((0..title.len(), Mark::Bold));
    }
    if !description.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        let base = text.len();
        text.push_str(&description.text);
        entities.extend(description.entities.into_iter().map(|(range, mark)| (range.start + base..range.end + base, mark)));
        custom_emoji.extend(description.custom_emoji.into_iter().map(|(range, id)| (range.start + base..range.end + base, id)));
    }
    let currency = st(&content["currency"]);
    if !currency.is_empty() {
        let mut line = format_amount(currency, int(&content["total_amount"]));
        if flag(&content["is_test"]) {
            line.push_str(" · Test");
        }
        if int(&content["receipt_message_id"]) != 0 {
            line.push_str(" · Paid");
        }
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        let start = text.len();
        text.push_str(&line);
        entities.push((start..start + line.find(" · ").unwrap_or(line.len()), Mark::Bold));
    }
    if text.is_empty() {
        text.push_str("Invoice");
    }
    RichText { text: text.into(), entities, custom_emoji }
}

// ---------------------------------------------------------------------------
// Payment state
// ---------------------------------------------------------------------------

/// How a payment request ended.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Outcome {
    Paid,
    /// The bank wants the user to confirm on this page.
    Verify(String),
    /// Refused; nothing was charged.
    Failed(String),
    /// No clear answer: possibly charged.
    Unconfirmed(String),
}

fn error_text(error: &TdError) -> String {
    let code = error.message.to_ascii_uppercase();
    if code.contains("BALANCE_TOO_LOW") || code.contains("NOT_ENOUGH") {
        "You don’t have enough Stars for this payment.".into()
    } else if code.contains("FORM_EXPIRED") || code.contains("FORM_INVALID") || code.contains("FORM_ID") {
        "This payment form expired. Open the invoice again.".into()
    } else {
        error.to_string()
    }
}

pub(super) fn outcome(result: Result<&Value, &TdError>) -> Outcome {
    match result {
        Ok(answer) if flag(&answer["success"]) => Outcome::Paid,
        Ok(answer) => match web_url(st(&answer["verification_url"])) {
            Some(url) => Outcome::Verify(url),
            None => Outcome::Unconfirmed(UNCONFIRMED.into()),
        },
        Err(error) if error.message.to_ascii_uppercase().contains("ALREADY_PAID") => Outcome::Paid,
        // Telegram looked at the request and turned it down.
        Err(error) if (400..500).contains(&error.code) && error.code != 408 => Outcome::Failed(error_text(error)),
        Err(_) => Outcome::Unconfirmed(UNCONFIRMED.into()),
    }
}

/// What happened to an invoice earlier in this session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prior {
    Paid,
    Unconfirmed,
}

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Loading,
    Ready(Offer),
    /// The explicit last step before paying.
    Confirm(Offer),
    Paying(Offer),
    /// Asking before the browser opens the seller's page.
    External { offer: Offer, url: String },
    Verify(String),
    /// A previous attempt was not confirmed; offer to look again.
    Unconfirmed,
    Done(String),
    Failed(String),
}

/// Which sheet, session and TDLib client an answer belongs to. Every
/// callback carries one; an answer whose ticket is not the current one
/// changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ticket {
    seq: u64,
    /// Bumped by `reset` (sign-out): answers from before it are void.
    epoch: u64,
    /// Identity of the TDLib client the sheet was opened with.
    td: usize,
}

struct Sheet {
    ticket: Ticket,
    chat_id: i64,
    message_id: i64,
    phase: Phase,
    balance: Option<i64>,
}

#[derive(Default)]
pub(super) struct State {
    sheet: Option<Sheet>,
    seq: u64,
    epoch: u64,
    priors: HashMap<(i64, i64), Prior>,
    /// The invoice being paid, and the session it is being paid in.
    in_flight: Option<((i64, i64), u64)>,
}

fn td_key(td: &Arc<Td>) -> usize {
    Arc::as_ptr(td) as *const () as usize
}

impl State {
    pub(super) fn open(&self) -> bool {
        self.sheet.is_some()
    }

    fn paying(&self) -> bool {
        self.in_flight.is_some() || self.sheet.as_ref().is_some_and(|s| matches!(s.phase, Phase::Paying(_)))
    }

    /// A fresh sheet for an invoice: its ticket and whether to load it.
    /// None while a payment is on its way. `recheck` looks again at an
    /// invoice whose payment was not confirmed.
    fn start(&mut self, chat_id: i64, message_id: i64, td: usize, recheck: bool) -> Option<(Ticket, bool)> {
        if self.paying() {
            return None;
        }
        self.seq += 1;
        let ticket = Ticket { seq: self.seq, epoch: self.epoch, td };
        let phase = match self.priors.get(&(chat_id, message_id)) {
            Some(Prior::Paid) => Phase::Done(PAID_NOTE.into()),
            Some(Prior::Unconfirmed) if !recheck => Phase::Unconfirmed,
            _ => Phase::Loading,
        };
        let load = phase == Phase::Loading;
        self.sheet = Some(Sheet { ticket, chat_id, message_id, phase, balance: None });
        Some((ticket, load))
    }

    /// The sheet this ticket opened, if it is still the one showing in this
    /// session on this client.
    fn live(&mut self, ticket: Ticket, td: usize) -> Option<&mut Sheet> {
        if ticket.epoch != self.epoch || ticket.td != td {
            return None;
        }
        self.sheet.as_mut().filter(|s| s.ticket == ticket)
    }

    /// The open invoice had an attempt Telegram never confirmed.
    fn retried(&self, ticket: Ticket) -> bool {
        self.sheet
            .as_ref()
            .filter(|s| s.ticket == ticket)
            .is_some_and(|s| self.priors.get(&(s.chat_id, s.message_id)) == Some(&Prior::Unconfirmed))
    }

    fn mark(&mut self, key: (i64, i64), prior: Prior) {
        let entry = self.priors.entry(key).or_insert(prior);
        if prior == Prior::Paid {
            *entry = Prior::Paid;
        }
    }

    /// Ready → the final confirmation, for an affordable Stars price.
    fn confirm(&mut self, ticket: Ticket) -> bool {
        let Some(sheet) = self.live(ticket, ticket.td) else { return false };
        let Phase::Ready(offer) = &sheet.phase else { return false };
        let Some(stars) = offer.price.stars() else { return false };
        if sheet.balance.is_some_and(|balance| balance < stars) {
            return false;
        }
        sheet.phase = Phase::Confirm(offer.clone());
        true
    }

    /// Confirmed → paying. The request to send, once and only from the
    /// confirmation of the sheet with this ticket.
    fn begin_payment(&mut self, ticket: Ticket, td: usize) -> Option<((i64, i64), Value)> {
        if self.in_flight.is_some() {
            return None;
        }
        let epoch = self.epoch;
        if ticket.epoch != epoch || ticket.td != td {
            return None;
        }
        let sheet = self.sheet.as_mut().filter(|s| s.ticket == ticket)?;
        let Phase::Confirm(offer) = &sheet.phase else { return None };
        let key = (sheet.chat_id, sheet.message_id);
        // An unconfirmed attempt is only payable after an explicit recheck
        // found no receipt (`start` refuses it otherwise).
        if self.priors.get(&key) == Some(&Prior::Paid) || offer.price.stars().is_none() {
            return None;
        }
        let request = pay_request(key.0, key.1, &offer.form_id);
        sheet.phase = Phase::Paying(offer.clone());
        self.in_flight = Some((key, epoch));
        Some((key, request))
    }

    /// The answer came back on a client that is no longer this account's:
    /// it says nothing about this session. Only the in-flight marker of
    /// the same session is released, so payments are not blocked forever.
    fn abandon(&mut self, ticket: Ticket, key: (i64, i64)) {
        if self.in_flight == Some((key, ticket.epoch)) {
            self.in_flight = None;
        }
        if let Some(sheet) = self.sheet.as_mut().filter(|s| s.ticket == ticket && matches!(s.phase, Phase::Paying(_))) {
            sheet.phase = Phase::Failed(UNCONFIRMED.into());
        }
    }

    /// The answer to a payment, from the client it was sent on. Returns a
    /// notice when its sheet is gone. An answer from before a sign-out is
    /// dropped without touching anything.
    fn settle(&mut self, ticket: Ticket, key: (i64, i64), outcome: Outcome) -> Option<String> {
        if ticket.epoch != self.epoch {
            return None;
        }
        if self.in_flight == Some((key, ticket.epoch)) {
            self.in_flight = None;
        }
        match &outcome {
            Outcome::Paid => self.mark(key, Prior::Paid),
            Outcome::Verify(_) | Outcome::Unconfirmed(_) => self.mark(key, Prior::Unconfirmed),
            Outcome::Failed(_) => {}
        }
        let (phase, notice) = match outcome {
            Outcome::Paid => (Phase::Done(PAID_DONE.into()), PAID_DONE.to_string()),
            Outcome::Verify(url) => (Phase::Verify(url), "Your payment needs verification.".into()),
            Outcome::Failed(text) | Outcome::Unconfirmed(text) => (Phase::Failed(text.clone()), text),
        };
        match self.sheet.as_mut().filter(|s| s.ticket == ticket && matches!(s.phase, Phase::Paying(_))) {
            Some(sheet) => {
                sheet.phase = phase;
                None
            }
            None => Some(notice),
        }
    }

    /// Escape or a click outside: one step back. False if nothing is open.
    fn back(&mut self) -> bool {
        let Some(sheet) = self.sheet.as_mut() else { return false };
        match &sheet.phase {
            // Nothing interrupts a payment on its way.
            Phase::Paying(_) => {}
            Phase::Confirm(offer) | Phase::External { offer, .. } => sheet.phase = Phase::Ready(offer.clone()),
            _ => self.sheet = None,
        }
        true
    }

    /// Signed out: nothing about the old account is kept, and every answer
    /// still on its way is void (its ticket is from the old epoch).
    pub(super) fn reset(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.sheet = None;
        self.priors.clear();
        self.in_flight = None;
    }

    /// Ready → asking before a seller's page opens. Only a page the offer
    /// itself lists, and only one that still parses as a safe link.
    fn ask_page(&mut self, ticket: Ticket, url: &str) -> bool {
        let Some(sheet) = self.live(ticket, ticket.td) else { return false };
        let Phase::Ready(offer) = &sheet.phase else { return false };
        let Price::Regular { page, options, .. } = &offer.price else { return false };
        let listed = page.as_deref() == Some(url) || options.iter().any(|(_, option)| option == url);
        let Some(url) = web_url(url).filter(|_| listed) else { return false };
        sheet.phase = Phase::External { offer: offer.clone(), url };
        true
    }

    /// The page the user just agreed to open, once; the sheet closes.
    fn take_page(&mut self, ticket: Ticket, td: usize) -> Option<String> {
        let sheet = self.live(ticket, td)?;
        let url = match &sheet.phase {
            Phase::External { url, .. } | Phase::Verify(url) => web_url(url),
            _ => return None,
        };
        self.sheet = None;
        url
    }

    fn close(&mut self) {
        if !self.sheet.as_ref().is_some_and(|s| matches!(s.phase, Phase::Paying(_))) {
            self.sheet = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Hotline
// ---------------------------------------------------------------------------

fn heading(text: impl Into<SharedString>) -> Div {
    div().text_size(px(16.)).line_height(px(21.)).font_weight(FontWeight::SEMIBOLD).child(text.into())
}

fn note(text: impl Into<SharedString>) -> Div {
    div().text_size(px(13.)).line_height(px(18.)).text_color(theme::text_dim()).child(text.into())
}

fn price_line(label: impl Into<SharedString>, value: impl Into<SharedString>, strong: bool) -> Div {
    div()
        .flex()
        .justify_between()
        .gap(px(12.))
        .text_size(px(13.5))
        .child(div().min_w_0().text_color(theme::text_dim()).child(label.into()))
        .child(div().flex_none().font_weight(if strong { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM }).child(value.into()))
}

/// A choice row with a computed id.
fn choice(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .map(tab_button)
        .h(px(40.))
        .px(px(14.))
        .rounded(px(theme::RADIUS_INSET))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .font_weight(FontWeight::MEDIUM)
        .bg(theme::overlay(0.05))
        .hover(|s| s.bg(theme::overlay(0.09)))
        .active(|s| s.bg(theme::overlay(0.13)))
        .child(label.into())
}

impl Hotline {
    /// Show an invoice: its price and recipient, then (for Stars) pay it
    /// after a final confirmation. The ids are captured here; nothing later
    /// follows the open chat.
    pub(super) fn open_invoice(&mut self, chat_id: i64, message_id: i64, cx: &mut Context<Self>) {
        self.open_invoice_inner(chat_id, message_id, false, cx);
    }

    fn open_invoice_inner(&mut self, chat_id: i64, message_id: i64, recheck: bool, cx: &mut Context<Self>) {
        if !self.payments_allowed() || chat_id == 0 || message_id == 0 {
            return;
        }
        let td = self.store.td.clone();
        let Some((ticket, load)) = self.payments.start(chat_id, message_id, td_key(&td), recheck) else {
            self.show_notice("A payment is still being processed.", cx);
            return;
        };
        self.menu = None;
        cx.notify();
        if !load {
            return;
        }
        let response = td.request(json!({"@type": "getMessage", "chat_id": chat_id, "message_id": message_id}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if Arc::ptr_eq(&td, &this.store.td) {
                    this.payments_message_loaded(ticket, chat_id, message_id, result, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn payments_open(&self) -> bool {
        self.payments.open()
    }

    /// Escape: one step back in the sheet. True if it took the key.
    pub(super) fn payments_escape(&mut self, cx: &mut Context<Self>) -> bool {
        let handled = self.payments.back();
        if handled {
            cx.notify();
        }
        handled
    }

    fn payments_allowed(&self) -> bool {
        self.account_active && !self.app_lock.locked && self.store.auth == crate::store::Auth::Ready
    }

    fn payments_td(&self) -> usize {
        td_key(&self.store.td)
    }

    /// Only for an answer that came back on the current client; the
    /// ticket then decides whether it is still this sheet's.
    fn payments_message_loaded(
        &mut self,
        ticket: Ticket,
        chat_id: i64,
        message_id: i64,
        result: Result<Value, TdError>,
        cx: &mut Context<Self>,
    ) {
        let td = self.payments_td();
        let Some(sheet) = self.payments.live(ticket, td) else { return };
        let (state, sellers) = match result {
            Ok(message) => (invoice_state(&message, chat_id, message_id), expected_sellers(&message)),
            Err(error) => {
                sheet.phase = Phase::Failed(error.to_string());
                cx.notify();
                return;
            }
        };
        match state {
            InvoiceState::NotInvoice => sheet.phase = Phase::Failed("This message isn’t an invoice.".into()),
            InvoiceState::Paid(receipt) => {
                sheet.phase = Phase::Done(PAID_NOTE.into());
                self.payments.mark((chat_id, message_id), Prior::Paid);
                self.payments_load_receipt(ticket, chat_id, receipt, cx);
            }
            InvoiceState::Open => self.payments_load_form(ticket, chat_id, message_id, sellers, cx),
        }
        cx.notify();
    }

    fn payments_load_receipt(&mut self, ticket: Ticket, chat_id: i64, receipt: i64, cx: &mut Context<Self>) {
        let td = self.store.td.clone();
        let response = td.request(json!({"@type": "getPaymentReceipt", "chat_id": chat_id, "message_id": receipt}));
        cx.spawn(async move |this, cx| {
            let Ok(receipt) = response.await else { return };
            this.update(cx, |this, cx| {
                if !Arc::ptr_eq(&td, &this.store.td) {
                    return;
                }
                let td = this.payments_td();
                let Some(sheet) = this.payments.live(ticket, td) else { return };
                let Some(summary) = receipt_summary(&receipt) else { return };
                let date = int(&receipt["date"]);
                sheet.phase = Phase::Done(if date > 0 {
                    format!("{summary} Paid {} at {}.", util::day_label(date), util::clock(date))
                } else {
                    summary
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn payments_load_form(&mut self, ticket: Ticket, chat_id: i64, message_id: i64, sellers: Vec<i64>, cx: &mut Context<Self>) {
        let td = self.store.td.clone();
        let response = td.request(form_request(chat_id, message_id));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if !Arc::ptr_eq(&td, &this.store.td) {
                    return;
                }
                let td = this.payments_td();
                let Some(sheet) = this.payments.live(ticket, td) else { return };
                if !matches!(sheet.phase, Phase::Loading) {
                    return;
                }
                let offer = result
                    .map_err(|error| error_text(&error))
                    .and_then(|form| parse_offer(&form))
                    .and_then(|offer| check_seller(&offer, &sellers).map(|()| offer));
                let stars = offer.as_ref().ok().and_then(|offer| offer.price.stars()).is_some();
                sheet.phase = match offer {
                    Ok(offer) => Phase::Ready(offer),
                    Err(text) => Phase::Failed(text),
                };
                if stars {
                    this.payments_load_balance(ticket, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The Stars balance, to say up front when it falls short. A failure
    /// leaves it unknown; Telegram still checks when paying.
    fn payments_load_balance(&mut self, ticket: Ticket, cx: &mut Context<Self>) {
        let td = self.store.td.clone();
        let response = td.request(balance_request(self.store.me));
        cx.spawn(async move |this, cx| {
            let Ok(answer) = response.await else { return };
            let Some(balance) = parse_balance(&answer) else { return };
            this.update(cx, |this, cx| {
                if !Arc::ptr_eq(&td, &this.store.td) {
                    return;
                }
                let td = this.payments_td();
                if let Some(sheet) = this.payments.live(ticket, td) {
                    sheet.balance = Some(balance);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn payments_pay(&mut self, ticket: Ticket, cx: &mut Context<Self>) {
        if !self.payments_allowed() {
            return;
        }
        let td = self.store.td.clone();
        let Some((key, request)) = self.payments.begin_payment(ticket, td_key(&td)) else { return };
        let response = td.request(request);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                // A replaced client (another session) learns nothing from
                // this answer: no outcome is recorded against it.
                if !Arc::ptr_eq(&td, &this.store.td) {
                    this.payments.abandon(ticket, key);
                    cx.notify();
                    return;
                }
                if let Some(text) = this.payments.settle(ticket, key, outcome(result.as_ref())) {
                    this.show_notice(text, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn payment_name(&self, id: i64) -> String {
        match self.store.users.get(&id) {
            Some(user) => recipient_label(&user.name, &user.username, id),
            None => recipient_label("", "", id),
        }
    }

    fn payment_recipient(&self, offer: &Offer) -> SharedString {
        let seller = self.payment_name(offer.seller);
        if offer.provider != 0 && offer.provider != offer.seller {
            format!("{seller} via {}", self.payment_name(offer.provider)).into()
        } else {
            seller.into()
        }
    }

    pub(super) fn render_payments(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.payments_allowed() {
            return None;
        }
        let td = self.payments_td();
        let epoch = self.payments.epoch;
        let sheet = self.payments.sheet.as_ref().filter(|s| s.ticket.td == td && s.ticket.epoch == epoch)?;
        let (ticket, phase, balance) = (sheet.ticket, sheet.phase.clone(), sheet.balance);
        let card = div().w(px(340.)).p(px(20.)).flex().flex_col().gap(px(10.));
        let close = |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            dialog_row(id, label, false).on_click(cx.listener(|this, _, _, cx| {
                this.payments.close();
                cx.notify();
            }))
        };
        let back = |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            dialog_row(id, label, false).on_click(cx.listener(|this, _, _, cx| {
                this.payments.back();
                cx.notify();
            }))
        };
        let card = match phase {
            Phase::Loading => card
                .child(heading("Invoice"))
                .child(note("Loading payment details…"))
                .child(close("pay-cancel", "Cancel", cx)),
            Phase::Ready(offer) => self.render_offer(ticket, &offer, balance, card, cx),
            Phase::Confirm(offer) => {
                let recipient = self.payment_recipient(&offer);
                let what = if offer.title.is_empty() { String::new() } else { format!(" for “{}”", offer.title) };
                let amount = offer.price.stars().map(stars_label).unwrap_or_default();
                let action = match offer.price {
                    Price::Subscription { period, .. } => format!(
                        "This subscription charges {amount} {} until you cancel it in an official Telegram app.",
                        period_label(period)
                    ),
                    _ => "Stars payments are final. Refunds are up to the seller.".to_string(),
                };
                card.child(heading("Confirm Payment"))
                    .child(div().text_size(px(14.)).line_height(px(20.)).child(SharedString::from(format!(
                        "Pay {amount} to {recipient}{what}?"
                    ))))
                    .child(note(action))
                    .child(primary_button("pay-confirm", format!("Confirm and Pay {amount}"), false).on_click(
                        cx.listener(move |this, _, _, cx| this.payments_pay(ticket, cx)),
                    ))
                    .child(back("pay-confirm-cancel", "Cancel", cx))
            }
            Phase::Paying(offer) => card
                .child(heading("Paying…"))
                .child(note(format!("Sending {} to Telegram. Keep Hotline open.", offer.price.label())))
                .child(primary_button("pay-busy", "Paying…", true)),
            Phase::External { url, .. } => {
                let site = host(&url);
                card.child(heading("Open Payment Page?"))
                    .child(div().text_size(px(14.)).line_height(px(20.)).child(SharedString::from(format!(
                        "Hotline will open {site} in your browser."
                    ))))
                    .child(note(
                        "The seller’s page handles the payment. Hotline never sees your card details. \
                         Some providers can only finish a payment inside an official Telegram app.",
                    ))
                    .child(primary_button("pay-open-page", "Open in Browser", false).on_click(cx.listener(
                        move |this, _, _, cx| this.payments_open_page(ticket, cx),
                    )))
                    .child(back("pay-page-cancel", "Cancel", cx))
            }
            Phase::Verify(url) => {
                let site = host(&url);
                card.child(heading("Verification Needed"))
                    .child(note(format!(
                        "Your bank asked to confirm this payment on {site}. Open it in your browser to finish."
                    )))
                    .child(primary_button("pay-verify", "Open in Browser", false).on_click(cx.listener(
                        move |this, _, _, cx| this.payments_open_page(ticket, cx),
                    )))
                    .child(close("pay-verify-close", "Close", cx))
            }
            Phase::Unconfirmed => {
                let Some((chat_id, message_id)) = self.payments.sheet.as_ref().map(|s| (s.chat_id, s.message_id)) else {
                    return None;
                };
                card.child(heading("Payment Not Confirmed"))
                    .child(note(UNCONFIRMED))
                    .child(dialog_row("pay-recheck", "Check Again", false).on_click(cx.listener(
                        move |this, _, _, cx| this.open_invoice_inner(chat_id, message_id, true, cx),
                    )))
                    .child(close("pay-unconfirmed-close", "Close", cx))
            }
            Phase::Done(text) => card.child(heading("Paid")).child(note(text)).child(close("pay-done", "Done", cx)),
            Phase::Failed(text) => {
                card.child(heading("Payment Unavailable")).child(note(text)).child(close("pay-failed", "Close", cx))
            }
        };
        Some(self.dialog("payment-sheet", card, |this, _, cx| {
            this.payments.back();
            cx.notify();
        }, cx))
    }

    /// The user agreed to open the page the sheet named. It is checked again
    /// here, so only what was shown can open.
    fn payments_open_page(&mut self, ticket: Ticket, cx: &mut Context<Self>) {
        if !self.payments_allowed() {
            return;
        }
        let td = self.payments_td();
        if let Some(url) = self.payments.take_page(ticket, td) {
            cx.open_url(&url);
        }
        cx.notify();
    }

    fn render_offer(&self, ticket: Ticket, offer: &Offer, balance: Option<i64>, card: Div, cx: &mut Context<Self>) -> Div {
        let title = if offer.title.is_empty() { "Invoice".to_string() } else { offer.title.clone() };
        let card = card
            .child(heading(title))
            .when(!offer.description.is_empty(), |card| card.child(note(offer.description.clone())))
            .child(price_line("To", self.payment_recipient(offer), false));
        let cancel = dialog_row("pay-cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
            this.payments.close();
            cx.notify();
        }));
        match &offer.price {
            Price::Stars(stars) | Price::Subscription { stars, .. } => {
                let short = balance.is_some_and(|balance| balance < *stars);
                let label = match offer.price {
                    Price::Subscription { .. } => format!("Subscribe for {}", stars_label(*stars)),
                    _ => format!("Pay {}", stars_label(*stars)),
                };
                card.child(price_line("Price", offer.price.label(), true))
                    .when(self.payments.retried(ticket), |card| {
                        card.child(note("Your last attempt wasn’t confirmed. Pay again only if no receipt appeared in the chat."))
                    })
                    .when_some(balance, |card, balance| card.child(price_line("Your balance", stars_label(balance), false)))
                    .when(short, |card| card.child(note("You don’t have enough Stars. Buy Stars in an official Telegram app.")))
                    .child(primary_button("pay-stars", label, short).when(!short, |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            if this.payments.confirm(ticket) {
                                cx.notify();
                            }
                        }))
                    }))
                    .child(cancel)
            }
            Price::Regular { currency, total, parts, test, page, options } => {
                let card = parts.iter().fold(card, |card, (label, amount)| {
                    card.child(price_line(if label.is_empty() { "Item".to_string() } else { label.clone() }, format_amount(currency, *amount), false))
                });
                let card = card
                    .when(parts.len() != 1, |card| card.child(price_line("Total", format_amount(currency, *total), true)))
                    .when(*test, |card| card.child(note("Test invoice. No real money is charged.")));
                let pages: Vec<(String, String)> = page
                    .iter()
                    .map(|url| ("Continue on Payment Page".to_string(), url.clone()))
                    .chain(options.iter().map(|(title, url)| (format!("Pay with {title}"), url.clone())))
                    .collect();
                if pages.is_empty() {
                    return card.child(note(NO_CARDS)).child(cancel);
                }
                let card = card.child(note("Hotline doesn’t collect card details. You can continue on the seller’s page."));
                pages
                    .into_iter()
                    .enumerate()
                    .fold(card, |card, (ix, (label, url))| {
                        card.child(choice(("pay-page", ix), label).on_click(cx.listener(move |this, _, _, cx| {
                            if this.payments.ask_page(ticket, &url) {
                                cx.notify();
                            }
                        })))
                    })
                    .child(cancel)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stars_form(stars: i64) -> Value {
        json!({
            "@type": "paymentForm", "id": "5012345678901234567",
            "type": {"@type": "paymentFormTypeStars", "star_count": stars},
            "seller_bot_user_id": 77,
            "product_info": {"title": " Bonus pack ", "description": {"text": "Ten levels"}},
        })
    }

    fn ready(state: &mut State, stars: i64) -> Ticket {
        let (ticket, load) = state.start(-10, 42, 1, false).unwrap();
        assert!(load);
        state.live(ticket, 1).unwrap().phase = Phase::Ready(parse_offer(&stars_form(stars)).unwrap());
        ticket
    }

    fn paying(state: &mut State) -> (Ticket, (i64, i64)) {
        let ticket = ready(state, 5);
        assert!(state.confirm(ticket));
        let (key, _) = state.begin_payment(ticket, 1).unwrap();
        (ticket, key)
    }

    #[test]
    fn stars_forms_keep_the_exact_form_id_and_recipient() {
        let offer = parse_offer(&stars_form(50)).unwrap();
        assert_eq!(offer.form_id, "5012345678901234567");
        assert_eq!((offer.seller, offer.price.clone()), (77, Price::Stars(50)));
        assert_eq!((offer.title.as_str(), offer.description.as_str()), ("Bonus pack", "Ten levels"));
        let request = pay_request(-10, 42, &offer.form_id);
        assert_eq!(request["payment_form_id"], "5012345678901234567");
        assert_eq!(request["input_invoice"], json!({"@type": "inputInvoiceMessage", "chat_id": -10, "message_id": 42}));
        assert!(request["credentials"].is_null(), "Stars never send credentials");
        assert_eq!(request["tip_amount"], 0);

        let sub = json!({"@type": "paymentForm", "id": 9, "type": {"@type": "paymentFormTypeStarSubscription",
            "pricing": {"period": 2_592_000, "star_count": 25}}, "seller_bot_user_id": 3, "product_info": {}});
        let sub = parse_offer(&sub).unwrap();
        assert_eq!(sub.price, Price::Subscription { stars: 25, period: 2_592_000 });
        assert_eq!(sub.price.label(), "25 Stars per month");
        assert!(parse_offer(&stars_form(0)).is_err());
        assert!(parse_offer(&json!({"@type": "paymentForm", "id": "0", "type": {"@type": "paymentFormTypeStars", "star_count": 5}})).is_err());
        assert!(parse_offer(&json!({"@type": "error"})).is_err());
    }

    #[test]
    fn regular_forms_only_offer_https_pages_and_never_ask_for_cards() {
        let form = json!({
            "@type": "paymentForm", "id": "7",
            "type": {
                "@type": "paymentFormTypeRegular",
                "invoice": {"currency": "usd", "is_test": true,
                    "price_parts": [{"label": "Shirt", "amount": 1999}, {"label": "Shipping", "amount": 501}]},
                "payment_provider_user_id": 8,
                "payment_provider": {"@type": "paymentProviderOther", "url": "https://pay.example.com/form?id=1"},
                "additional_payment_options": [
                    {"title": "Wallet", "url": "https://wallet.example/pay"},
                    {"title": "Sneaky", "url": "javascript:alert(1)"},
                    {"title": "Plain", "url": "http://insecure.example"},
                    {"title": "", "url": "https://user@evil.example"},
                ],
            },
            "seller_bot_user_id": 3, "product_info": {"title": "Shirt"},
        });
        let offer = parse_offer(&form).unwrap();
        let Price::Regular { currency, total, parts, test, page, options } = &offer.price else { panic!() };
        assert_eq!((currency.as_str(), *total, parts.len(), *test), ("USD", 2500, 2, true));
        assert_eq!(page.as_deref(), Some("https://pay.example.com/form?id=1"));
        assert_eq!(options, &vec![("Wallet".to_string(), "https://wallet.example/pay".to_string())]);
        assert_eq!(offer.price.stars(), None);
        assert_eq!(offer.provider, 8);

        // Card providers get no in-app path at all.
        let mut stripe = form.clone();
        stripe["type"]["payment_provider"] = json!({"@type": "paymentProviderStripe", "publishable_key": "pk"});
        stripe["type"]["additional_payment_options"] = json!([]);
        let Price::Regular { page, options, .. } = parse_offer(&stripe).unwrap().price else { panic!() };
        assert!(page.is_none() && options.is_empty());
    }

    #[test]
    fn amounts_use_each_currencys_minor_units() {
        assert_eq!(format_amount("USD", 1250), "12.50 USD");
        assert_eq!(format_amount("usd", 5), "0.05 USD");
        assert_eq!(format_amount("JPY", 1200), "1200 JPY");
        assert_eq!(format_amount("KWD", 12345), "12.345 KWD");
        assert_eq!(format_amount("EUR", -199), "-1.99 EUR");
        assert_eq!(format_amount("XTR", 1), "1 Star");
        assert_eq!(format_amount("XTR", 40), "40 Stars");
    }

    #[test]
    fn invoice_messages_render_title_description_and_price() {
        let content = json!({
            "@type": "messageInvoice", "currency": "XTR", "total_amount": 50, "is_test": false, "receipt_message_id": 0,
            "product_info": {"title": "Pack", "description": {"text": "😀 bold", "entities": [
                {"offset": 3, "length": 4, "type": {"@type": "textEntityTypeBold"}}]}},
        });
        let text = invoice_text(&content);
        assert_eq!(text.text.as_ref(), "Pack\n😀 bold\n\n50 Stars");
        assert_eq!(&text.text[text.entities[1].0.clone()], "bold");
        assert_eq!(&text.text[text.entities[2].0.clone()], "50 Stars");
        let mut paid = content.clone();
        paid["receipt_message_id"] = json!(99);
        paid["currency"] = json!("USD");
        paid["total_amount"] = json!(300);
        paid["is_test"] = json!(true);
        let text = invoice_text(&paid);
        assert!(text.text.ends_with("3.00 USD · Test · Paid"));
        assert_eq!(&text.text[text.entities.last().unwrap().0.clone()], "3.00 USD");
        assert_eq!(invoice_text(&json!({"@type": "messageInvoice"})).text.as_ref(), "Invoice");
    }

    #[test]
    fn a_fresh_message_says_whether_the_invoice_is_open() {
        let message = |content: Value| json!({"chat_id": -10, "id": 42, "content": content});
        let state = |message: &Value| invoice_state(message, -10, 42);
        assert_eq!(state(&message(json!({"@type": "messageText"}))), InvoiceState::NotInvoice);
        assert_eq!(state(&message(json!({"@type": "messageInvoice", "receipt_message_id": 0}))), InvoiceState::Open);
        assert_eq!(state(&message(json!({"@type": "messageInvoice", "receipt_message_id": "12"}))), InvoiceState::Paid(12));
        // Another message, or the same id in another chat, is not this invoice.
        let open = message(json!({"@type": "messageInvoice", "receipt_message_id": 0}));
        assert_eq!(invoice_state(&open, -10, 43), InvoiceState::NotInvoice);
        assert_eq!(invoice_state(&open, -11, 42), InvoiceState::NotInvoice);
        let receipt = json!({"type": {"@type": "paymentReceiptTypeStars", "star_count": 50, "transaction_id": "t"}});
        assert_eq!(receipt_summary(&receipt).as_deref(), Some("You paid 50 Stars."));
        let regular = json!({"type": {"@type": "paymentReceiptTypeRegular", "tip_amount": 100,
            "invoice": {"currency": "EUR", "price_parts": [{"amount": 900}]}}});
        assert_eq!(receipt_summary(&regular).as_deref(), Some("You paid 10.00 EUR."));
    }

    #[test]
    fn paying_needs_the_final_confirmation_and_is_sent_once() {
        let mut state = State::default();
        let ticket = ready(&mut state, 50);
        // Straight from the preview: nothing is sent.
        assert!(state.begin_payment(ticket, 1).is_none());
        assert!(state.confirm(ticket));
        // Another client, an older sheet or an older session cannot pay.
        assert!(state.begin_payment(ticket, 2).is_none());
        assert!(state.begin_payment(Ticket { seq: ticket.seq + 1, ..ticket }, 1).is_none());
        assert!(state.begin_payment(Ticket { epoch: ticket.epoch + 1, ..ticket }, 1).is_none());
        let (key, request) = state.begin_payment(ticket, 1).unwrap();
        assert_eq!(request["@type"], "sendPaymentForm");
        // A second click, Escape, and another invoice all wait for the answer.
        assert!(state.begin_payment(ticket, 1).is_none());
        assert!(state.back());
        assert!(matches!(state.sheet.as_ref().unwrap().phase, Phase::Paying(_)));
        state.close();
        assert!(state.open());
        assert!(state.start(-10, 43, 1, false).is_none());

        assert_eq!(state.settle(ticket, key, Outcome::Paid), None);
        assert!(matches!(&state.sheet.as_ref().unwrap().phase, Phase::Done(text) if text == PAID_DONE));
        // Reopened: already paid, nothing to load, no way to pay again.
        let (again, load) = state.start(-10, 42, 1, false).unwrap();
        assert!(!load);
        assert!(!state.confirm(again));
        assert!(state.begin_payment(again, 1).is_none());
    }

    #[test]
    fn a_short_balance_cannot_reach_confirmation() {
        let mut state = State::default();
        let ticket = ready(&mut state, 50);
        state.live(ticket, 1).unwrap().balance = Some(49);
        assert!(!state.confirm(ticket));
        state.live(ticket, 1).unwrap().balance = Some(50);
        assert!(state.confirm(ticket));
        // Escape from the confirmation goes back to the preview, not out.
        assert!(state.back());
        assert!(matches!(state.sheet.as_ref().unwrap().phase, Phase::Ready(_)));
        assert!(state.back());
        assert!(!state.open());
        assert!(!state.back());
    }

    #[test]
    fn unclear_answers_block_a_second_charge_until_rechecked() {
        let error = |code: i64, message: &str| TdError { code, message: message.into() };
        assert_eq!(outcome(Ok(&json!({"success": true}))), Outcome::Paid);
        assert_eq!(
            outcome(Ok(&json!({"success": false, "verification_url": "https://bank.example/3ds"}))),
            Outcome::Verify("https://bank.example/3ds".into())
        );
        assert!(matches!(outcome(Ok(&json!({"success": false, "verification_url": "javascript:x"}))), Outcome::Unconfirmed(_)));
        assert_eq!(
            outcome(Err(&error(400, "BALANCE_TOO_LOW"))),
            Outcome::Failed("You don’t have enough Stars for this payment.".into())
        );
        assert!(matches!(outcome(Err(&error(400, "PAYMENT_FORM_EXPIRED"))), Outcome::Failed(t) if t.contains("expired")));
        assert_eq!(outcome(Err(&error(400, "INVOICE_ALREADY_PAID"))), Outcome::Paid);
        assert!(matches!(outcome(Err(&error(500, "Request aborted"))), Outcome::Unconfirmed(_)));
        assert!(matches!(outcome(Err(&error(408, "Timeout"))), Outcome::Unconfirmed(_)));

        let mut state = State::default();
        let (ticket, key) = paying(&mut state);
        state.settle(ticket, key, Outcome::Unconfirmed(UNCONFIRMED.into()));
        let (again, load) = state.start(-10, 42, 1, false).unwrap();
        assert!(!load);
        assert_eq!(state.sheet.as_ref().unwrap().phase, Phase::Unconfirmed);
        assert!(!state.confirm(again));
        // Looking again reloads the invoice; with no receipt it may be paid,
        // still only through the confirmation.
        let (recheck, load) = state.start(-10, 42, 1, true).unwrap();
        assert!(load);
        state.live(recheck, 1).unwrap().phase = Phase::Ready(parse_offer(&stars_form(5)).unwrap());
        assert!(state.retried(recheck));
        assert!(state.begin_payment(recheck, 1).is_none());
        assert!(state.confirm(recheck));
        assert!(state.begin_payment(recheck, 1).is_some());

        // A refusal charges nothing and can be tried again.
        let mut state = State::default();
        let (ticket, key) = paying(&mut state);
        state.settle(ticket, key, Outcome::Failed("no".into()));
        let (again, load) = state.start(-10, 42, 1, false).unwrap();
        assert!(load);
        state.live(again, 1).unwrap().phase = Phase::Ready(parse_offer(&stars_form(5)).unwrap());
        assert!(state.confirm(again));
        assert!(state.begin_payment(again, 1).is_some());
    }

    #[test]
    fn a_late_answer_for_a_closed_sheet_becomes_a_notice() {
        let mut state = State::default();
        let (ticket, key) = paying(&mut state);
        // The sheet was dropped while the account stayed signed in.
        state.sheet = None;
        assert_eq!(state.settle(ticket, key, Outcome::Paid).as_deref(), Some(PAID_DONE));
        assert!(!state.paying());
        assert_eq!(state.priors.get(&key), Some(&Prior::Paid));
        // A later unclear answer never downgrades a known payment.
        state.mark(key, Prior::Unconfirmed);
        assert_eq!(state.priors.get(&key), Some(&Prior::Paid));
    }

    #[test]
    fn answers_from_before_a_sign_out_change_nothing() {
        let mut state = State::default();
        let (ticket, key) = paying(&mut state);
        state.reset();
        // The next account opens the same ids (they are per account).
        let (fresh, load) = state.start(-10, 42, 1, false).unwrap();
        assert!(load && fresh.epoch != ticket.epoch);
        for result in [Outcome::Paid, Outcome::Unconfirmed("x".into()), Outcome::Verify("https://bank.example/".into())] {
            assert_eq!(state.settle(ticket, key, result), None);
        }
        assert!(state.priors.is_empty(), "no outcome lands on the new session");
        assert_eq!(state.sheet.as_ref().unwrap().phase, Phase::Loading);
        assert!(!state.paying());
        // Loads for the old sheet are dropped too.
        assert!(state.live(ticket, 1).is_none());
        assert!(!state.confirm(ticket));
        assert!(state.take_page(ticket, 1).is_none());
    }

    #[test]
    fn answers_on_a_replaced_client_record_nothing() {
        let mut state = State::default();
        let (ticket, key) = paying(&mut state);
        // Same session, but the client the request went to is gone.
        state.abandon(ticket, key);
        assert!(state.priors.is_empty());
        assert!(!state.paying(), "payments are not blocked forever");
        assert!(matches!(&state.sheet.as_ref().unwrap().phase, Phase::Failed(t) if t == UNCONFIRMED));
        // Loads that come back for another client's sheet are ignored.
        let (other, _) = state.start(-10, 42, 1, false).unwrap();
        assert!(state.live(other, 2).is_none());
        assert!(state.live(other, 1).is_some());
        // An abandon from an older session leaves the current payment alone.
        let mut live = State::default();
        let (now, now_key) = paying(&mut live);
        live.abandon(Ticket { epoch: now.epoch.wrapping_add(7), ..now }, now_key);
        assert!(live.paying());
    }

    #[test]
    fn only_strict_https_links_open_and_only_listed_ones() {
        assert_eq!(web_url(" https://pay.example/x "), Some("https://pay.example/x".into()));
        assert_eq!(web_url("HTTPS://Pay.Example"), Some("https://pay.example/".into()));
        assert_eq!(web_url("https://bücher.example/a"), Some("https://xn--bcher-kva.example/a".into()));
        for bad in [
            "", "http://pay.example", "https://", "https:///path", "https:pay.example", "tg://resolve",
            "javascript:alert(1)", "https://a b.example", "https://x@evil.example", "https://x:y@evil.example",
            "https://:pw@evil.example", "https://evil.example\\@pay", "https://pay.example/\u{0}", "https://pay.example\t/",
            "https://pay.example./", "file:///etc/hosts", "data:text/html,hi", "https://[::1",
        ] {
            assert_eq!(web_url(bad), None, "{bad:?}");
        }
        assert_eq!(web_url(&format!("https://pay.example/{}", "a".repeat(3000))), None);
        assert_eq!(host("https://pay.example:8443/a?b"), "pay.example:8443");
        assert_eq!(host("https://pay.example:443/a"), "pay.example");
        assert_eq!(host("not a url"), "");

        // Only a page the offer lists can reach the consent step.
        let mut state = State::default();
        let (ticket, _) = state.start(-10, 42, 1, false).unwrap();
        let offer = Offer {
            form_id: "7".into(), seller: 3, provider: 8, title: "Shirt".into(), description: String::new(),
            price: Price::Regular {
                currency: "USD".into(), total: 100, parts: vec![("Shirt".into(), 100)], test: true,
                page: Some("https://pay.example/form".into()), options: vec![],
            },
        };
        state.live(ticket, 1).unwrap().phase = Phase::Ready(offer);
        assert!(!state.ask_page(ticket, "https://evil.example/"));
        assert!(state.take_page(ticket, 1).is_none(), "nothing opens without consent");
        assert!(state.ask_page(ticket, "https://pay.example/form"));
        assert!(state.take_page(ticket, 2).is_none(), "not from another client");
        assert_eq!(state.take_page(ticket, 1).as_deref(), Some("https://pay.example/form"));
        assert!(!state.open());
    }

    /// A request to the offline demo, answered the way `Td::request` does.
    fn ask(demo: &crate::demo::Demo, request: Value) -> Result<Value, TdError> {
        let (answer, _) = demo.handle(&request);
        if answer["@type"] == "error" {
            Err(TdError { code: int(&answer["code"]), message: st(&answer["message"]).into() })
        } else {
            Ok(answer)
        }
    }

    #[test]
    fn demo_shop_previews_cancels_and_pays_once_with_a_receipt() {
        use crate::demo::{Demo, payments::{BOT, CHAT, INVOICE_ID, PRICE, START_BALANCE}};
        let demo = Demo::new();
        let balance = |demo: &Demo| parse_balance(&ask(demo, balance_request(1)).unwrap());
        let get = |demo: &Demo| ask(demo, json!({"@type": "getMessage", "chat_id": CHAT, "message_id": INVOICE_ID})).unwrap();
        let mut state = State::default();
        assert_eq!(balance(&demo), Some(START_BALANCE));

        // Preview, then cancel at the confirmation: nothing is sent or spent.
        let (ticket, load) = state.start(CHAT, INVOICE_ID, 1, false).unwrap();
        assert!(load);
        let message = get(&demo);
        assert_eq!(invoice_state(&message, CHAT, INVOICE_ID), InvoiceState::Open);
        let first = parse_offer(&ask(&demo, form_request(CHAT, INVOICE_ID)).unwrap()).unwrap();
        check_seller(&first, &expected_sellers(&message)).unwrap();
        assert_eq!((first.seller, first.price.clone()), (BOT, Price::Stars(PRICE)));
        state.live(ticket, 1).unwrap().phase = Phase::Ready(first.clone());
        assert!(state.confirm(ticket));
        assert!(state.back() && state.back());
        assert!(!state.open());
        assert_eq!(balance(&demo), Some(START_BALANCE));

        // Reopened: a fresh form. The cancelled one can no longer be paid.
        let (ticket, _) = state.start(CHAT, INVOICE_ID, 1, false).unwrap();
        let offer = parse_offer(&ask(&demo, form_request(CHAT, INVOICE_ID)).unwrap()).unwrap();
        assert_ne!(offer.form_id, first.form_id);
        let stale = ask(&demo, pay_request(CHAT, INVOICE_ID, &first.form_id));
        assert!(matches!(outcome(stale.as_ref()), Outcome::Failed(text) if text.contains("expired")));
        assert_eq!(balance(&demo), Some(START_BALANCE));

        // Pay after the explicit confirmation: one request, one charge.
        state.live(ticket, 1).unwrap().phase = Phase::Ready(offer);
        state.live(ticket, 1).unwrap().balance = balance(&demo);
        assert!(state.confirm(ticket));
        let (key, request) = state.begin_payment(ticket, 1).unwrap();
        assert!(request["credentials"].is_null());
        let answer = ask(&demo, request.clone());
        assert_eq!(state.settle(ticket, key, outcome(answer.as_ref())), None);
        assert!(matches!(&state.sheet.as_ref().unwrap().phase, Phase::Done(text) if text == PAID_DONE));
        assert_eq!(balance(&demo), Some(START_BALANCE - PRICE));
        // The same request again is refused and charges nothing more.
        assert!(ask(&demo, request).is_err());
        assert_eq!(balance(&demo), Some(START_BALANCE - PRICE));

        // The invoice now carries a receipt, which the sheet shows instead of a price.
        let message = get(&demo);
        let InvoiceState::Paid(receipt) = invoice_state(&message, CHAT, INVOICE_ID) else { panic!("not paid") };
        let receipt = ask(&demo, json!({"@type": "getPaymentReceipt", "chat_id": CHAT, "message_id": receipt})).unwrap();
        assert_eq!(receipt_summary(&receipt), Some(format!("You paid {PRICE} Stars.")));
        assert!(invoice_text(&message["content"]).text.ends_with("· Test · Paid"));
        assert!(ask(&demo, form_request(CHAT, INVOICE_ID)).is_err());
        let (again, load) = state.start(CHAT, INVOICE_ID, 1, false).unwrap();
        assert!(!load);
        assert!(!state.confirm(again));
        assert_eq!(payment_line(&json!({"currency": "XTR", "total_amount": PRICE})), format!("Payment of {PRICE} Stars completed"));
    }

    #[test]
    fn demo_shop_charges_once_and_never_takes_credentials() {
        use crate::demo::{Demo, payments::{CHAT, INVOICE_ID, PRICE, START_BALANCE}};
        let demo = Demo::new();
        // Another message in the shop's chat is not an invoice.
        assert!(ask(&demo, form_request(CHAT, INVOICE_ID + 1)).is_err());
        // Fetching and paying fresh forms over and over still charges once.
        let mut paid = 0;
        for _ in 0..(START_BALANCE / PRICE + 1) {
            let Ok(form) = ask(&demo, form_request(CHAT, INVOICE_ID)) else { break };
            let offer = parse_offer(&form).unwrap();
            if ask(&demo, pay_request(CHAT, INVOICE_ID, &offer.form_id)).is_ok() {
                paid += 1;
            }
        }
        // The single invoice is paid once; afterwards it has a receipt.
        assert_eq!(paid, 1);
        assert_eq!(parse_balance(&ask(&demo, balance_request(1)).unwrap()), Some(START_BALANCE - PRICE));
        // Credentials are never accepted for Stars.
        let demo = Demo::new();
        let offer = parse_offer(&ask(&demo, form_request(CHAT, INVOICE_ID)).unwrap()).unwrap();
        let mut card = pay_request(CHAT, INVOICE_ID, &offer.form_id);
        card["credentials"] = json!({"@type": "inputCredentialsNew", "data": "{}", "allow_save": false});
        assert!(ask(&demo, card).is_err());
        assert_eq!(parse_balance(&ask(&demo, balance_request(1)).unwrap()), Some(START_BALANCE));
    }

    #[test]
    fn the_form_must_be_for_the_invoices_bot_and_names_are_safe() {
        let offer = parse_offer(&stars_form(5)).unwrap();
        let message = json!({"sender_id": {"@type": "messageSenderUser", "user_id": 77}, "via_bot_user_id": 0});
        assert_eq!(expected_sellers(&message), vec![77]);
        assert!(check_seller(&offer, &[77]).is_ok());
        assert!(check_seller(&offer, &[78]).is_err());
        // Sent through an inline bot by someone else.
        let via = json!({"sender_id": {"@type": "messageSenderUser", "user_id": 5}, "via_bot_user_id": "77"});
        assert!(check_seller(&offer, &expected_sellers(&via)).is_ok());
        // A channel post names no bot: the form's seller is shown as is.
        let channel = json!({"sender_id": {"@type": "messageSenderChat", "chat_id": -100}});
        assert!(expected_sellers(&channel).is_empty());
        assert!(check_seller(&offer, &[]).is_ok());
        let mut nobody = offer.clone();
        nobody.seller = 0;
        assert!(check_seller(&nobody, &[]).is_err());
        assert!(parse_offer(&json!({"@type": "paymentForm", "id": "abc",
            "type": {"@type": "paymentFormTypeStars", "star_count": 5}})).is_err());

        assert_eq!(recipient_label("Shop Bot", "shopbot", 77), "Shop Bot (@shopbot)");
        assert_eq!(recipient_label("", "shopbot", 77), "@shopbot");
        assert_eq!(recipient_label("  ", "", 77), "Unknown bot (ID 77)");
        assert_eq!(recipient_label("", "", 0), "Unknown seller");
        // Direction overrides and invisible characters cannot disguise a name.
        assert_eq!(recipient_label("Shop\u{202E}toB\u{200B}", "", 1), "ShoptoB");
        assert_eq!(recipient_label(&"x".repeat(100), "", 1).chars().count(), 65);

        assert_eq!(parse_balance(&json!({"@type": "starTransactions", "star_amount": {"star_count": "120"}})), Some(120));
        assert_eq!(parse_balance(&json!({"@type": "starTransactions"})), None);
        assert_eq!(parse_balance(&json!({"@type": "error", "star_amount": {"star_count": 5}})), None);
    }
}
