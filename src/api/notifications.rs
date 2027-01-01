//! YouTube's notification inbox, through the browser (WEB) session.
//!
//! The TV sign-in has no notification inbox; these endpoints belong to the
//! website session used for home, history and comments. Notification content,
//! interaction tokens and thumbnails are kept in memory only and are never
//! persisted by RustTube.

use super::json;
use super::web;
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

/// A browser session's notification API. Calls stay on the session that was
/// current when this value was taken, so an account switch can't mix accounts.
#[derive(Clone)]
pub struct Notifications {
    identity: Arc<()>,
}

pub struct UnseenCount {
    pub count: u64,
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InboxPage {
    pub items: Vec<NotificationItem>,
    pub continuation: Option<String>,
}

#[derive(Debug)]
pub struct InvalidCursor;

impl std::fmt::Display for InvalidCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("YouTube returned an invalid notification cursor. Refresh the inbox.")
    }
}

impl std::error::Error for InvalidCursor {}

#[derive(Clone, Debug, PartialEq)]
pub struct NotificationItem {
    pub id: String,
    pub message: String,
    pub sent_time: String,
    pub read: bool,
    pub thumbnail: Option<String>,
    pub video_thumbnail: Option<String>,
    pub target: NotificationTarget,
    pub interaction_token: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NotificationTarget {
    Video {
        id: String,
        playlist: Option<String>,
        start: Option<f64>,
    },
    Short {
        id: String,
    },
    Channel {
        id: String,
    },
    Playlist {
        id: String,
    },
    /// A validated youtube.com (or youtu.be) URL from another command target.
    YoutubeLink(String),
    Unsupported,
}

impl Notifications {
    /// The connected browser session, if notifications can be used right now.
    pub fn current() -> Option<Self> {
        web::session_identity().map(|identity| Self { identity })
    }

    pub fn identity(&self) -> &Arc<()> {
        &self.identity
    }

    fn call(&self, endpoint: &str, body: Value) -> Result<Value> {
        let response = web::web_call_for_session(&self.identity, endpoint, body)?;
        if web::logged_out(&response) {
            web::mark_expired_for_session(&self.identity);
            anyhow::bail!("YouTube refused the browser session. Connect it again.");
        }
        Ok(response)
    }

    /// The unread count for the account's bell, with YouTube's suggested poll interval.
    pub fn unseen_count(&self) -> Result<UnseenCount> {
        let response = self.call("notification/get_unseen_count", json!({}))?;
        parse_unseen_response(&response)
    }

    /// One page of the inbox; `ctoken` asks for the next page from a previous
    /// page's continuation token.
    pub fn inbox_page(&self, ctoken: Option<&str>) -> Result<InboxPage> {
        let response = self.call("notification/get_notification_menu", inbox_body(ctoken))
            .map_err(|error| {
                if ctoken.is_some()
                    && error.downcast_ref::<web::WebHttpStatus>()
                        .is_some_and(|status| matches!(status.0, 400 | 404 | 410))
                {
                    InvalidCursor.into()
                } else {
                    error
                }
            })?;
        parse_inbox_response(&response)
    }

    /// Marks one notification as read. The token comes from that notification's
    /// `recordClickEndpoint`; the request key is the one YouTube's WEB client uses.
    pub fn mark_read(&self, token: &str) -> Result<()> {
        anyhow::ensure!(!token.is_empty(), "missing notification interaction token");
        let _ = self.call("notification/record_interactions", mark_read_body(token))?;
        Ok(())
    }
}

fn inbox_body(ctoken: Option<&str>) -> Value {
    match ctoken.map(str::trim).filter(|token| !token.is_empty()) {
        Some(token) => json!({ "ctoken": token }),
        None => json!({ "notificationsMenuRequestType": "NOTIFICATIONS_MENU_REQUEST_TYPE_INBOX" }),
    }
}

fn mark_read_body(token: &str) -> Value {
    json!({ "serializedRecordNotificationInteractionsRequest": token })
}

fn ensure_signed_in(response: &Value) -> Result<()> {
    if web::logged_out(response) {
        anyhow::bail!("YouTube refused the browser session. Connect it again.");
    }
    Ok(())
}

fn parse_unseen_response(response: &Value) -> Result<UnseenCount> {
    ensure_signed_in(response)?;
    let count = response
        .get("unseenCount")
        .and_then(number_u64)
        .ok_or_else(|| anyhow!("invalid YouTube response"))?;
    let timeout_ms = response.get("timeoutMs").and_then(number_u64);
    Ok(UnseenCount { count, timeout_ms })
}

fn parse_inbox_response(response: &Value) -> Result<InboxPage> {
    ensure_signed_in(response)?;
    anyhow::ensure!(
        response.get("error").is_none() && [
            ("reloadContinuationItemsCommand", "continuationItems"),
            ("appendContinuationItemsAction", "continuationItems"),
            ("multiPageMenuNotificationSectionRenderer", "items"),
        ].iter().any(|(wrapper, key)| {
            let mut sections = Vec::new();
            json::find_all(response, wrapper, &mut sections);
            sections.iter().any(|section| section.get(key).is_some_and(Value::is_array))
        }),
        "invalid YouTube notification page"
    );
    let mut renderers = Vec::new();
    let mut continuation = None;
    collect_renderers(response, &mut renderers, &mut continuation)?;

    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for renderer in renderers {
        let Some(item) = parse_item(renderer) else { continue };
        if !seen.insert(item.id.clone()) {
            continue;
        }
        items.push(item);
    }
    Ok(InboxPage { items, continuation })
}

/// Finds notification and continuation renderers in array order, whatever
/// action or section wrapper YouTube uses (page 1 section items, continuation
/// items, or a future wrapper around the same renderers).
fn collect_renderers<'a>(
    value: &'a Value,
    items: &mut Vec<&'a Value>,
    continuation: &mut Option<String>,
) -> Result<()> {
    match value {
        Value::Array(array) => {
            for child in array {
                collect_renderers(child, items, continuation)?;
            }
        }
        Value::Object(map) => {
            if let Some(renderer) = map.get("notificationRenderer") {
                if renderer.is_object() {
                    items.push(renderer);
                }
                return Ok(());
            }
            if let Some(renderer) = map.get("continuationItemRenderer") {
                let token = continuation_token(renderer).ok_or(InvalidCursor)?;
                if continuation.as_ref().is_some_and(|previous| previous != &token) {
                    return Err(InvalidCursor.into());
                }
                *continuation = Some(token);
                return Ok(());
            }
            for child in map.values() {
                collect_renderers(child, items, continuation)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn continuation_token(renderer: &Value) -> Option<String> {
    let endpoint = renderer.get("continuationEndpoint")?;
    for pointer in [
        "/getNotificationMenuEndpoint/ctoken",
        "/getNotificationMenuEndpoint/token",
        "/continuationCommand/token",
        "/ctoken",
    ] {
        if let Some(token) = endpoint.pointer(pointer).and_then(Value::as_str).map(str::trim).filter(|token| !token.is_empty()) {
            return Some(token.to_string());
        }
    }
    json::find(endpoint, "ctoken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
}

fn parse_item(renderer: &Value) -> Option<NotificationItem> {
    let id = string_field(renderer, &["notificationId", "id"])?;
    if id.is_empty() {
        return None;
    }
    let message_value = renderer
        .get("shortMessage")
        .or_else(|| renderer.get("message"))
        .or_else(|| renderer.get("title"));
    let mut message = message_value.map(json::text).unwrap_or_default();
    json::one_line(&mut message);
    let mut sent_time = renderer
        .get("sentTimeText")
        .or_else(|| renderer.get("sentTime"))
        .or_else(|| renderer.get("timestampText"))
        .map(json::text)
        .unwrap_or_default();
    json::one_line(&mut sent_time);

    let thumbnail = renderer.get("thumbnail").and_then(thumbnail_url);
    let video_thumbnail = renderer
        .get("videoThumbnail")
        .and_then(thumbnail_url)
        .or_else(|| renderer.pointer("/navigationEndpoint/reelWatchEndpoint/thumbnail").and_then(thumbnail_url))
        .or_else(|| renderer.pointer("/navigationEndpoint/watchEndpoint/thumbnail").and_then(thumbnail_url));

    let target = parse_target(renderer, message_value);
    Some(NotificationItem {
        id,
        message,
        sent_time,
        read: parse_read(renderer),
        thumbnail,
        video_thumbnail,
        target,
        interaction_token: interaction_token(renderer),
    })
}

fn string_field(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    })
}

fn parse_read(renderer: &Value) -> bool {
    match renderer.get("read").or_else(|| renderer.get("isRead")) {
        Some(Value::Bool(read)) => *read,
        Some(Value::String(read)) => matches!(read.as_str(), "true" | "READ" | "read"),
        Some(Value::Number(read)) => read.as_u64() == Some(1),
        _ => false,
    }
}

fn interaction_token(renderer: &Value) -> Option<String> {
    if let Some(record) = renderer.get("recordClickEndpoint") {
        if let Some(token) = record
            .pointer("/recordNotificationInteractionsEndpoint/serializedInteractionsRequest")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|token| !token.is_empty())
        {
            return Some(token.to_string());
        }
    }
    let mut endpoints = Vec::new();
    json::find_all(renderer, "recordNotificationInteractionsEndpoint", &mut endpoints);
    endpoints
        .into_iter()
        .find_map(|endpoint| endpoint.get("serializedInteractionsRequest").and_then(Value::as_str).map(str::trim).filter(|token| !token.is_empty()).map(str::to_string))
        .or_else(|| {
            json::find(renderer, "serializedInteractionsRequest")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|token| !token.is_empty())
                .map(str::to_string)
        })
}

fn parse_target(renderer: &Value, message: Option<&Value>) -> NotificationTarget {
    if let Some(endpoint) = renderer.get("navigationEndpoint") {
        if let Some(target) = command_target(endpoint) {
            return target;
        }
    }
    if let Some(endpoint) = renderer.pointer("/onTap/innertubeCommand") {
        if let Some(target) = command_target(endpoint) {
            return target;
        }
    }
    // Some notifications put the link on the message's first linked run instead
    // of on the renderer itself.
    if let Some(runs) = message.and_then(|message| message.get("runs")).and_then(Value::as_array) {
        for run in runs {
            let endpoint = run
                .get("navigationEndpoint")
                .or_else(|| run.pointer("/onTap/innertubeCommand"));
            if let Some(target) = endpoint.and_then(command_target) {
                return target;
            }
        }
    }
    NotificationTarget::Unsupported
}

fn command_target(command: &Value) -> Option<NotificationTarget> {
    let mut current = command;
    for _ in 0..4 {
        let Some(inner) = current
            .get("command")
            .or_else(|| current.get("innertubeCommand"))
            .filter(|inner| inner.is_object())
        else {
            break;
        };
        current = inner;
    }
    if let Some(reel) = current.get("reelWatchEndpoint") {
        if let Some(id) = reel.get("videoId").and_then(Value::as_str).filter(|id| valid_video_id(id)) {
            return Some(NotificationTarget::Short { id: id.to_string() });
        }
    }
    if let Some(watch) = current.get("watchEndpoint") {
        if let Some(id) = watch.get("videoId").and_then(Value::as_str).filter(|id| valid_video_id(id)) {
            let playlist = watch
                .get("playlistId")
                .and_then(Value::as_str)
                .filter(|id| valid_browse_id(id))
                .map(str::to_string);
            let start = watch
                .get("startTimeSeconds")
                .and_then(number_f64)
                .filter(|start| *start > 0.0);
            return Some(NotificationTarget::Video {
                id: id.to_string(),
                playlist,
                start,
            });
        }
    }
    if let Some(browse) = current.get("browseEndpoint") {
        if let Some(id) = browse.get("browseId").and_then(Value::as_str) {
            if let Some(playlist) = id.strip_prefix("VL").filter(|id| valid_browse_id(id)) {
                return Some(NotificationTarget::Playlist { id: playlist.to_string() });
            }
            if id.starts_with("UC") && valid_browse_id(id) {
                return Some(NotificationTarget::Channel { id: id.to_string() });
            }
        }
        if let Some(url) = browse
            .get("canonicalBaseUrl")
            .and_then(Value::as_str)
            .and_then(validated_youtube_url)
        {
            return Some(NotificationTarget::YoutubeLink(url));
        }
    }
    if let Some(url) = current
        .pointer("/commandMetadata/webCommandMetadata/url")
        .and_then(Value::as_str)
        .and_then(validated_youtube_url)
    {
        return Some(NotificationTarget::YoutubeLink(url));
    }
    if let Some(url) = current
        .pointer("/urlEndpoint/url")
        .and_then(Value::as_str)
        .and_then(validated_youtube_url)
    {
        return Some(NotificationTarget::YoutubeLink(url));
    }
    None
}

fn valid_video_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn valid_browse_id(id: &str) -> bool {
    (2..=64).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn thumbnail_url(value: &Value) -> Option<String> {
    json::best_thumb(value)
        .or_else(|| json::small_thumb(value))
        .filter(|url| {
            let lower = url.to_ascii_lowercase();
            (lower.starts_with("https://") || lower.starts_with("http://")) && !url.contains(char::is_whitespace)
        })
}

/// A safe youtube.com link from an InnerTube command: relative paths, absolute
/// youtube.com URLs and youtube.com/redirect wrappers only, upgraded to https.
fn validated_youtube_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains(char::is_whitespace) {
        return None;
    }
    let candidate = if raw.starts_with("//") {
        format!("https:{raw}")
    } else if raw.starts_with('/') {
        format!("https://www.youtube.com{raw}")
    } else {
        raw.to_string()
    };
    let mut url = url::Url::parse(&candidate).ok()?;
    if !matches!(url.scheme(), "https" | "http") || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let youtube = host == "youtu.be" || host == "youtube.com" || host.ends_with(".youtube.com");
    if !youtube {
        return None;
    }
    if url.path() == "/redirect" {
        let target = url
            .query_pairs()
            .find_map(|(key, value)| (key == "q").then(|| value.into_owned()))?;
        return validated_youtube_url(&target);
    }
    if url.scheme() == "http" {
        url.set_scheme("https").ok()?;
    }
    Some(url.to_string())
}

fn number_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number
            .as_u64()
            .or_else(|| number.as_i64().filter(|number| *number >= 0).map(|number| number as u64))
            .or_else(|| number.as_f64().filter(|number| number.is_finite() && *number >= 0.0).map(|number| number as u64)),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn number_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn renderer(id: &str, message: Value, endpoint: Value) -> Value {
        json!({
            "notificationRenderer": {
                "notificationId": id,
                "shortMessage": message,
                "sentTimeText": { "simpleText": "2 hours ago" },
                "read": false,
                "thumbnail": { "thumbnails": [
                    { "url": "https://example.com/avatar.jpg", "width": 88, "height": 88 }
                ] },
                "videoThumbnail": { "thumbnails": [
                    { "url": "https://example.com/thumb.jpg", "width": 360, "height": 202 }
                ] },
                "navigationEndpoint": endpoint,
                "recordClickEndpoint": {
                    "recordNotificationInteractionsEndpoint": {
                        "apiUrl": "/youtubei/v1/notification/record_interactions",
                        "serializedInteractionsRequest": format!("token-{id}")
                    }
                }
            }
        })
    }

    fn continuation(token: &str) -> Value {
        json!({
            "continuationItemRenderer": {
                "continuationEndpoint": {
                    "getNotificationMenuEndpoint": { "ctoken": token }
                }
            }
        })
    }

    #[test]
    fn parses_page_one_section_order_tokens_and_deduplicates() {
        let response = json!({
            "responseContext": { "mainAppWebResponseContext": { "loggedOut": false } },
            "actions": [{
                "reloadContinuationItemsCommand": {
                    "continuationItems": [{
                        "multiPageMenuNotificationSectionRenderer": {
                            "items": [
                                renderer("notification-1", json!({ "simpleText": "First message" }), json!({
                                    "reelWatchEndpoint": { "videoId": "vid00000001" }
                                })),
                                renderer("notification-2", json!({ "simpleText": "Second message" }), json!({
                                    "reelWatchEndpoint": { "videoId": "vid00000002" }
                                })),
                                renderer("notification-1", json!({ "simpleText": "Duplicate" }), json!({
                                    "reelWatchEndpoint": { "videoId": "vid00000003" }
                                })),
                                continuation("next-page-token")
                            ]
                        }
                    }]
                }
            }]
        });
        let page = parse_inbox_response(&response).unwrap();
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].id, "notification-1");
        assert_eq!(page.items[0].message, "First message");
        assert_eq!(page.items[1].id, "notification-2");
        assert_eq!(page.items[0].target, NotificationTarget::Short { id: "vid00000001".into() });
        assert_eq!(page.items[0].thumbnail.as_deref(), Some("https://example.com/avatar.jpg"));
        assert_eq!(page.items[0].video_thumbnail.as_deref(), Some("https://example.com/thumb.jpg"));
        assert_eq!(page.items[0].interaction_token.as_deref(), Some("token-notification-1"));
        assert_eq!(page.continuation.as_deref(), Some("next-page-token"));
    }

    #[test]
    fn parses_continuation_append_action() {
        let response = json!({
            "actions": [{
                "appendContinuationItemsAction": {
                    "continuationItems": [
                        renderer("notification-3", json!({ "runs": [
                            { "text": "A " },
                            { "text": "run message", "navigationEndpoint": {
                                "watchEndpoint": { "videoId": "vid00000004", "playlistId": "PLexample123", "startTimeSeconds": 42 }
                            } }
                        ] }), json!({ "reelWatchEndpoint": { "videoId": "vid00000004" } })),
                        continuation("next-page-token-2")
                    ]
                }
            }]
        });
        let page = parse_inbox_response(&response).unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].message, "A run message");
        assert_eq!(page.continuation.as_deref(), Some("next-page-token-2"));
    }

    #[test]
    fn parses_target_variants_and_unsupported_items() {
        let run_endpoint = json!({
            "watchEndpoint": { "videoId": "vid00000005", "playlistId": "PLexample123", "startTimeSeconds": 90 }
        });
        let response = json!({
            "actions": [{
                "appendContinuationItemsAction": {
                    "continuationItems": [
                        renderer("n-watch", json!({ "simpleText": "Watch" }), run_endpoint),
                        renderer("n-channel", json!({ "simpleText": "Channel" }), json!({
                            "browseEndpoint": { "browseId": "UCexamplechannel123456" }
                        })),
                        renderer("n-playlist", json!({ "simpleText": "Playlist" }), json!({
                            "browseEndpoint": { "browseId": "VLPLexample123" }
                        })),
                        renderer("n-url", json!({ "simpleText": "Link" }), json!({
                            "commandMetadata": { "webCommandMetadata": { "url": "/watch?v=vid00000006" } }
                        })),
                        renderer("n-redirect", json!({ "simpleText": "Redirect" }), json!({
                            "urlEndpoint": { "url": "https://www.youtube.com/redirect?q=https%3A%2F%2Fexample.com%2Fbad" }
                        })),
                        renderer("n-unknown", json!({ "simpleText": "Unknown" }), json!({
                            "someFutureEndpoint": { "videoId": "vid00000007" }
                        })),
                        renderer("n-bad-id", json!({ "simpleText": "Bad id" }), json!({
                            "watchEndpoint": { "videoId": "bad id!" }
                        })),
                        renderer("n-run", json!({ "runs": [
                            { "text": "Open " },
                            { "text": "this", "navigationEndpoint": { "browseEndpoint": { "browseId": "VLPLfromrun456" } } }
                        ] }), json!({}))
                    ]
                }
            }]
        });
        let page = parse_inbox_response(&response).unwrap();
        let find = |id: &str| page.items.iter().find(|item| item.id == id).unwrap();
        assert_eq!(
            find("n-watch").target,
            NotificationTarget::Video {
                id: "vid00000005".into(),
                playlist: Some("PLexample123".into()),
                start: Some(90.0)
            }
        );
        assert_eq!(find("n-channel").target, NotificationTarget::Channel { id: "UCexamplechannel123456".into() });
        assert_eq!(find("n-playlist").target, NotificationTarget::Playlist { id: "PLexample123".into() });
        assert_eq!(find("n-url").target, NotificationTarget::YoutubeLink("https://www.youtube.com/watch?v=vid00000006".into()));
        assert_eq!(find("n-redirect").target, NotificationTarget::Unsupported);
        assert_eq!(find("n-unknown").target, NotificationTarget::Unsupported);
        assert_eq!(find("n-bad-id").target, NotificationTarget::Unsupported);
        assert_eq!(find("n-run").target, NotificationTarget::Playlist { id: "PLfromrun456".into() });
        assert_eq!(find("n-run").message, "Open this");
    }

    #[test]
    fn rejects_logged_out_responses() {
        let response = json!({
            "responseContext": { "mainAppWebResponseContext": { "loggedOut": true } },
            "actions": []
        });
        assert!(parse_inbox_response(&response).is_err());
        assert!(parse_unseen_response(&response).is_err());
    }

    #[test]
    fn parses_empty_inbox_and_unseen_count() {
        let empty = json!({
            "responseContext": { "mainAppWebResponseContext": { "loggedOut": false } },
            "actions": [{ "appendContinuationItemsAction": { "continuationItems": [] } }]
        });
        let page = parse_inbox_response(&empty).unwrap();
        assert!(page.items.is_empty());
        assert!(page.continuation.is_none());

        let unseen = parse_unseen_response(&json!({
            "responseContext": { "mainAppWebResponseContext": { "loggedOut": false } },
            "unseenCount": 7,
            "timeoutMs": 1800000
        }))
        .unwrap();
        assert_eq!(unseen.count, 7);
        assert_eq!(unseen.timeout_ms, Some(1800000));
    }

    #[test]
    fn mark_read_request_uses_the_verified_top_level_key() {
        let body = mark_read_body("opaque-token");
        assert_eq!(body["serializedRecordNotificationInteractionsRequest"], "opaque-token");
        assert!(body.get("serializedInteractionsRequest").is_none());
        assert_eq!(body.as_object().unwrap().len(), 1);

        let first = inbox_body(None);
        assert_eq!(first["notificationsMenuRequestType"], "NOTIFICATIONS_MENU_REQUEST_TYPE_INBOX");
        let next = inbox_body(Some("cursor-token"));
        assert_eq!(next["ctoken"], "cursor-token");
    }

    #[test]
    fn parser_handles_malformed_renderers_defensively() {
        let response = json!({
            "actions": [
                null,
                { "appendContinuationItemsAction": { "continuationItems": [
                    { "notificationRenderer": {} },
                    { "notificationRenderer": { "notificationId": "" } },
                    { "notificationRenderer": { "notificationId": "n-good", "shortMessage": { "simpleText": "Line one\nLine two" }, "read": "READ" } },
                    { "continuationItemRenderer": { "continuationEndpoint": { "continuationCommand": { "token": "fallback-token" } } } }
                ] } },
            ]
        });
        let page = parse_inbox_response(&response).unwrap();
        assert_eq!(page.items.len(), 1);
        let item = &page.items[0];
        assert_eq!(item.id, "n-good");
        assert_eq!(item.message, "Line one Line two");
        assert!(item.read);
        assert!(item.sent_time.is_empty());
        assert!(item.thumbnail.is_none());
        assert!(item.video_thumbnail.is_none());
        assert!(item.interaction_token.is_none());
        assert_eq!(item.target, NotificationTarget::Unsupported);
        assert_eq!(page.continuation.as_deref(), Some("fallback-token"));
    }

    #[test]
    fn distinguishes_terminal_pages_from_malformed_pages_and_cursors() {
        let response = |items: Value| json!({
            "actions": [{ "appendContinuationItemsAction": { "continuationItems": items } }]
        });
        assert!(parse_inbox_response(&json!({"actions": []})).is_err());
        assert!(parse_inbox_response(&response(json!(null))).is_err());
        assert!(parse_inbox_response(&response(json!([]))).unwrap().continuation.is_none());
        for items in [
            json!([continuation("")]),
            json!([continuation("a"), continuation("b")]),
            json!([{ "continuationItemRenderer": { "continuationEndpoint": {} } }]),
        ] {
            assert!(parse_inbox_response(&response(items)).unwrap_err().is::<InvalidCursor>());
        }
        let empty_with_cursor = parse_inbox_response(&response(json!([continuation("next")]))).unwrap();
        assert!(empty_with_cursor.items.is_empty());
        assert_eq!(empty_with_cursor.continuation.as_deref(), Some("next"));
    }

    #[test]
    fn validates_only_youtube_links() {
        assert_eq!(validated_youtube_url("/watch?v=vid00000001").as_deref(), Some("https://www.youtube.com/watch?v=vid00000001"));
        assert_eq!(validated_youtube_url("http://youtu.be/vid00000001").as_deref(), Some("https://youtu.be/vid00000001"));
        assert_eq!(
            validated_youtube_url("https://www.youtube.com/redirect?q=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3Dvid00000002").as_deref(),
            Some("https://www.youtube.com/watch?v=vid00000002")
        );
        assert_eq!(validated_youtube_url("https://youtube.com.evil.example/watch?v=vid00000001"), None);
        assert_eq!(validated_youtube_url("javascript:alert(1)"), None);
        assert_eq!(validated_youtube_url("https://example.com/watch?v=vid00000001"), None);
        assert_eq!(validated_youtube_url("https://user:pass@www.youtube.com/watch?v=vid00000001"), None);
    }
}
