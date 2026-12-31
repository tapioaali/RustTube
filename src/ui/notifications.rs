//! Notifications page and the in-memory unread badge.
//!
//! Notification content is never written to disk: pages hold it only while
//! open, and the badge only keeps a session identity, the unread count and
//! YouTube's poll interval.

use crate::api::notifications::{NotificationItem, NotificationTarget, Notifications};
use crate::i18n::t;
use crate::ui::widgets::*;
use crate::ui::*;
use gpui_kit::*;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// Never poll the unread count more often than this, even if the server suggests
/// a shorter timeout.
pub const MIN_POLL_MS: u64 = 15 * 60 * 1000;
pub const DEFAULT_POLL_MS: u64 = 30 * 60 * 1000;
const MAX_POLL_MS: u64 = 24 * 60 * 60 * 1000;

pub fn poll_delay(timeout_ms: Option<u64>) -> Duration {
    let ms = timeout_ms
        .unwrap_or(DEFAULT_POLL_MS)
        .clamp(MIN_POLL_MS, MAX_POLL_MS);
    Duration::from_millis(ms)
}

#[derive(Clone)]
pub struct NotificationBadge {
    /// The browser session this count belongs to.
    session: Option<Arc<()>>,
    /// The unread bell count; None when it hasn't loaded or isn't supported.
    pub unread: Option<u64>,
    timeout_ms: Option<u64>,
    generation: u64,
    polling: bool,
}

impl Default for NotificationBadge {
    fn default() -> Self {
        Self {
            session: None,
            unread: None,
            timeout_ms: None,
            generation: 0,
            polling: false,
        }
    }
}

impl Global for NotificationBadge {}

/// The badge label to draw: 1-99 as a number, 100+ as "99+", none when the
/// count is zero, unsupported, signed out, expired or hidden by Incognito.
pub fn badge_label(cx: &App) -> Option<String> {
    if crate::incognito::active() || crate::api::web::expired() {
        return None;
    }
    let count = cx.try_global::<NotificationBadge>()?.unread?;
    if count == 0 {
        return None;
    }
    Some(if count > 99 { "99+".to_string() } else { count.to_string() })
}

/// Keeps the unread badge in step with the browser session. Starts an immediate
/// poll for a new session (or a manual refresh); otherwise the existing timer
/// loop is left alone. Clears the in-memory count when signed out, expired or
/// Incognito.
pub fn sync_badge(cx: &mut App, force: bool) {
    if crate::incognito::active() || crate::api::web::expired() {
        clear_badge(cx);
        return;
    }
    let Some(session) = Notifications::current() else {
        clear_badge(cx);
        return;
    };
    let state = cx.try_global::<NotificationBadge>().cloned().unwrap_or_default();
    let same_session = state
        .session
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, session.identity()));
    if !same_session {
        let badge = cx.default_global::<NotificationBadge>();
        badge.session = Some(session.identity().clone());
        badge.unread = None;
        badge.timeout_ms = None;
        badge.polling = true;
        badge.generation = badge.generation.wrapping_add(1);
        let generation = badge.generation;
        spawn_poll(cx, session, generation);
    } else if force || !state.polling {
        let badge = cx.default_global::<NotificationBadge>();
        badge.polling = true;
        badge.generation = badge.generation.wrapping_add(1);
        let generation = badge.generation;
        spawn_poll(cx, session, generation);
    }
}

fn clear_badge(cx: &mut App) {
    let is_set = cx
        .try_global::<NotificationBadge>()
        .is_some_and(|badge| badge.session.is_some() || badge.unread.is_some() || badge.polling);
    if !is_set {
        return;
    }
    let badge = cx.default_global::<NotificationBadge>();
    badge.session = None;
    badge.unread = None;
    badge.timeout_ms = None;
    badge.polling = false;
    badge.generation = badge.generation.wrapping_add(1);
}

fn spawn_poll(cx: &mut App, session: Notifications, generation: u64) {
    cx.spawn(async move |cx| {
        let mut delay = Duration::ZERO;
        loop {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let still_current = cx.update(|cx| {
                let badge = cx.try_global::<NotificationBadge>();
                let session_current = Notifications::current()
                    .is_some_and(|current| Arc::ptr_eq(current.identity(), session.identity()));
                !crate::incognito::active()
                    && !crate::api::web::expired()
                    && session_current
                    && badge.is_some_and(|badge| {
                        badge.generation == generation
                            && badge
                                .session
                                .as_ref()
                                .is_some_and(|current| Arc::ptr_eq(current, session.identity()))
                    })
            });
            if !still_current {
                let _ = cx.update(|cx| {
                    let current = cx
                        .try_global::<NotificationBadge>()
                        .is_some_and(|badge| badge.generation == generation);
                    if current {
                        let badge = cx.default_global::<NotificationBadge>();
                        badge.session = None;
                        badge.unread = None;
                        badge.timeout_ms = None;
                        badge.polling = false;
                        badge.generation = badge.generation.wrapping_add(1);
                    }
                });
                return;
            }
            let request = session.clone();
            let result = blocking(move || request.unseen_count()).await;
            let next_delay = cx.update(|cx| {
                let stale = cx.try_global::<NotificationBadge>().is_none_or(|badge| {
                    badge.generation != generation
                        || !badge
                            .session
                            .as_ref()
                            .is_some_and(|current| Arc::ptr_eq(current, session.identity()))
                });
                if stale {
                    return None;
                }
                if crate::incognito::active() || crate::api::web::expired() {
                    let badge = cx.default_global::<NotificationBadge>();
                    badge.session = None;
                    badge.unread = None;
                    badge.timeout_ms = None;
                    badge.polling = false;
                    badge.generation = badge.generation.wrapping_add(1);
                    return None;
                }
                let badge = cx.default_global::<NotificationBadge>();
                match result {
                    Ok(unseen) => {
                        badge.unread = Some(unseen.count);
                        badge.timeout_ms = unseen.timeout_ms;
                        Some(poll_delay(unseen.timeout_ms))
                    }
                    Err(_) => Some(poll_delay(badge.timeout_ms)),
                }
            });
            match next_delay {
                Some(delay_ms) => delay = delay_ms,
                None => return,
            }
        }
    })
    .detach();
}

pub struct NotificationsPage {
    session: Option<Notifications>,
    items: Load<Arc<Vec<NotificationItem>>>,
    continuation: Option<String>,
    seen_continuations: HashSet<String>,
    loading_more: bool,
    more_failed: bool,
    serial: u64,
    scroll: ListState,
    list_len: usize,
    row_width: Pixels,
}

impl NotificationsPage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            session: None,
            items: Load::Loading,
            continuation: None,
            seen_continuations: HashSet::new(),
            loading_more: false,
            more_failed: false,
            serial: 0,
            scroll: ListState::new(0, ListAlignment::Top, px(120.)),
            list_len: 0,
            row_width: px(0.),
        };
        page.sync_session(cx);
        page
    }

    /// Follows browser sign-in connects, disconnects and account changes. The
    /// notification data belongs to the session that fetched it and is dropped
    /// when that session changes.
    fn sync_session(&mut self, cx: &mut Context<Self>) {
        let current = Notifications::current();
        let same = match (&self.session, &current) {
            (Some(current), Some(latest)) => Arc::ptr_eq(current.identity(), latest.identity()),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.session = current;
        self.reset(cx);
        if self.session.is_some() && !crate::api::web::expired() {
            self.load(cx);
        } else {
            cx.notify();
        }
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.serial = self.serial.wrapping_add(1);
        self.items = Load::Loading;
        self.continuation = None;
        self.seen_continuations.clear();
        self.loading_more = false;
        self.more_failed = false;
        self.scroll.reset(0);
        self.list_len = 0;
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.reset(cx);
        let serial = self.serial;
        let Some(session) = Notifications::current().filter(|_| !crate::api::web::expired()) else {
            return;
        };
        self.session = Some(session.clone());
        cx.spawn(async move |this, cx| {
            let request = session.clone();
            let result = blocking(move || request.inbox_page(None)).await;
            let _ = this.update(cx, |this, cx| {
                if this.serial != serial {
                    return;
                }
                match result {
                    Ok(page) => {
                        this.items = Load::Ready(Arc::new(page.items));
                        this.continuation = page.continuation;
                    }
                    Err(error) => {
                        if crate::api::web::expired() {
                            this.items = Load::Loading;
                            sync_badge(cx, false);
                        } else {
                            this.items = Load::Error(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        sync_badge(cx, true);
        self.load(cx);
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.loading_more {
            return;
        }
        let Some(token) = self.continuation.clone() else {
            self.loading_more = false;
            return;
        };
        if self.seen_continuations.contains(&token) {
            self.continuation = None;
            self.loading_more = false;
            cx.notify();
            return;
        }
        let Some(session) = self.session.clone() else {
            self.loading_more = false;
            return;
        };
        self.loading_more = true;
        self.more_failed = false;
        let serial = self.serial;
        cx.spawn(async move |this, cx| {
            let request = session.clone();
            let cursor = token.clone();
            let result = blocking(move || request.inbox_page(Some(&cursor))).await;
            let _ = this.update(cx, |this, cx| {
                if this.serial != serial {
                    return;
                }
                this.loading_more = false;
                match result {
                    Ok(page) => {
                        if let Load::Ready(items) = &mut this.items {
                            let items = Arc::make_mut(items);
                            let mut seen: HashSet<String> = items.iter().map(|item| item.id.clone()).collect();
                            items.extend(page.items.into_iter().filter(|item| seen.insert(item.id.clone())));
                        }
                        this.seen_continuations.insert(token.clone());
                        this.continuation = page.continuation.filter(|next| {
                            next != &token && !this.seen_continuations.contains(next)
                        });
                    }
                    Err(_) => {
                        if crate::api::web::expired() {
                            this.items = Load::Loading;
                            sync_badge(cx, false);
                        } else {
                            this.more_failed = true;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_notification(&mut self, index: usize, background: bool, window: &mut Window, cx: &mut Context<Self>) {
        let item = match &self.items {
            Load::Ready(items) => items.get(index).cloned(),
            _ => None,
        };
        let Some(item) = item else { return };
        if !item.read {
            if let Load::Ready(items) = &mut self.items {
                let items = Arc::make_mut(items);
                if let Some(row) = items.get_mut(index).filter(|row| row.id == item.id) {
                    row.read = true;
                }
            }
            self.scroll.remeasure_items(index..index + 1);
        }
        if let (Some(session), Some(token)) = (self.session.clone(), item.interaction_token.clone()) {
            cx.spawn(async move |this, cx| {
                let request = session.clone();
                let result = blocking(move || request.mark_read(&token)).await;
                let _ = this.update(cx, |_, cx| {
                    if result.is_err() {
                        if crate::api::web::expired() {
                            sync_badge(cx, false);
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.activate_target(&item.target, background, window, cx);
        cx.notify();
    }

    fn activate_target(&self, target: &NotificationTarget, background: bool, window: &mut Window, cx: &mut Context<Self>) {
        let route = match target {
            NotificationTarget::Video { id, playlist, start } => Some(crate::ui::app::Route::Watch {
                id: id.clone(),
                playlist: playlist.clone(),
                start: *start,
            }),
            NotificationTarget::Short { id } => Some(crate::ui::app::Route::Shorts(Some(id.clone()))),
            NotificationTarget::Channel { id } => Some(crate::ui::app::Route::Channel(id.clone())),
            NotificationTarget::Playlist { id } => Some(crate::ui::app::Route::Playlist(id.clone())),
            NotificationTarget::YoutubeLink(url) => {
                if let Some(route) = crate::ui::app::route_from_link(url) {
                    Some(route)
                } else {
                    crate::ui::open_web(url);
                    None
                }
            }
            NotificationTarget::Unsupported => None,
        };
        if let Some(route) = route {
            // New tab by default; a modifier click keeps the Notifications tab
            // in front and opens the destination in the background.
            crate::ui::app::open_in_new_tab(route, !background, window, cx);
        }
    }

    fn sync_list(&mut self, count: usize, width: Pixels, window: &Window, cx: &Context<Self>) {
        let width_changed = self.row_width != width;
        let count_changed = self.list_len != count;
        if !width_changed && !count_changed {
            return;
        }
        if width_changed {
            self.row_width = width;
            self.scroll.remeasure();
        }
        if count_changed {
            let old = self.list_len;
            let shared = old.min(count);
            self.scroll.splice(shared..old, count - shared);
            self.list_len = count;
        }
        let scroll = self.scroll.clone();
        let entity = cx.entity_id();
        window.on_next_frame(move |_, cx| {
            scroll.with_uniform_item_height(px(112.));
            cx.notify(entity);
        });
    }
}

impl Render for NotificationsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_session(cx);
        if crate::incognito::active() {
            return incognito_state("Notifications are hidden while Incognito is on.", cx).into_any_element();
        }
        let p = pal(cx);
        let expired = crate::api::web::expired();
        let connected = self.session.is_some() && !expired;
        let refreshing = matches!(self.items, Load::Loading);
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .pb_4()
            .child(section_title(t("Notifications"), cx))
            .when(connected, |row| {
                row.child(
                    pill(
                        "notifications-refresh",
                        Some("refresh-cw"),
                        if refreshing { "Refreshing…" } else { "Refresh" },
                        cx,
                    )
                    .when(!refreshing, |button| {
                        button.on_click(cx.listener(|this, _, _, cx| this.refresh(cx)))
                    }),
                )
            });
        let width = content_width(cx).min(px(920.));
        let header = div().flex_none().px_6().pt_6().child(
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(div().w(width).child(header)),
        );

        let body: AnyElement = if !connected {
            let (title, subtitle) = if expired {
                (
                    "Browser sign-in expired",
                    "YouTube no longer accepts this browser session. Connect it again to see notifications.",
                )
            } else {
                (
                    "Browser sign-in required",
                    "Connect your browser sign-in to see YouTube notifications.",
                )
            };
            div()
                .size_full()
                .p_6()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .child(empty_state("bell", title, t(subtitle), cx))
                        .child(
                            pill("notifications-connect", Some("history"), "Connect", cx)
                                .on_click(|_, _, cx| crate::ui::app::open_web_sign_in(cx)),
                        ),
                )
                .into_any_element()
        } else {
            match &self.items {
                Load::Loading => div().size_full().p_6().child(spinner(cx)).into_any_element(),
                Load::Error(error) => div()
                    .size_full()
                    .p_6()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(error_state(error, cx))
                            .child(
                                pill("notifications-retry", Some("refresh-cw"), "Retry", cx)
                                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                            ),
                    )
                    .into_any_element(),
                Load::Ready(items) if items.is_empty() => div()
                    .size_full()
                    .p_6()
                    .child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(empty_state("bell", "No notifications", t("You're all caught up."), cx)),
                    )
                    .into_any_element(),
                Load::Ready(items) => {
                    let items = items.clone();
                    let count = items.len() + 1;
                    self.sync_list(count, width, window, cx);
                    let has_more = self.continuation.is_some() && !self.more_failed;
                    maybe_load_more(&self.scroll, &mut self.loading_more, has_more, cx, |this, cx| {
                        this.load_more(cx)
                    });
                    let loading_more = self.loading_more;
                    let more_failed = self.more_failed;
                    let has_continuation = self.continuation.is_some();
                    let page = cx.entity().downgrade();
                    let row_page = page.clone();
                    list(self.scroll.clone(), move |index, _, cx| {
                        if index < items.len() {
                            return notification_row(index, &items[index], row_page.clone(), width, cx);
                        }
                        div()
                            .flex()
                            .justify_center()
                            .py_6()
                            .when(loading_more, |footer| footer.child(spinner(cx)))
                            .when(!loading_more && more_failed, |footer| {
                                let page = page.clone();
                                footer.child(
                                    pill("notifications-more-retry", Some("refresh-cw"), "Retry", cx).on_click(
                                        move |_, _, cx| {
                                            let _ = page.update(cx, |this, cx| {
                                                this.more_failed = false;
                                                this.loading_more = false;
                                                this.load_more(cx);
                                            });
                                        },
                                    ),
                                )
                            })
                            .when(!loading_more && !more_failed && !has_continuation, |footer| footer.child(div().h(px(16.))))
                            .into_any_element()
                    })
                    .absolute()
                    .inset_0()
                    .px_6()
                    .into_any_element()
                }
            }
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .when(!crate::incognito::active(), |page| page.child(header))
            .child(
                div()
                    .relative()
                    .min_h_0()
                    .flex_1()
                    .child(scroll_viewport("notifications-scroll", &self.scroll, body, window, cx)),
            )
            .into_any_element()
    }
}

fn notification_row(
    index: usize,
    item: &NotificationItem,
    page: WeakEntity<NotificationsPage>,
    width: Pixels,
    cx: &mut App,
) -> AnyElement {
    let p = pal(cx);
    let actionable = !matches!(item.target, NotificationTarget::Unsupported);
    let mut row = div()
        .id(SharedString::from(format!("notification-row-{index}")))
        .flex()
        .items_start()
        .gap_4()
        .w_full()
        .p_3()
        .rounded_xl()
        .when(!item.read, |row| row.bg(p.surface))
        .when(actionable, move |row| {
            row.cursor_pointer()
                .hover(move |style| style.bg(p.hover))
                .active(move |style| style.bg(p.pressed()))
        });
    if actionable {
        row = row.on_click(move |_, window, cx| {
            let background = window.modifiers().secondary(cx);
            let _ = page.update(cx, |this, cx| {
                this.open_notification(index, background, window, cx);
            });
        });
    }
    let media = if let Some(url) = item.video_thumbnail.clone() {
        let thumbnail = div()
            .relative()
            .flex_none()
            .w(px(168.))
            .h(px(94.))
            .rounded_lg()
            .overflow_hidden()
            .bg(p.surface2)
            .child(
                img(SharedString::from(url))
                    .lazy()
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            );
        if let Some(avatar) = item.thumbnail.clone() {
            thumbnail.child(
                div()
                    .absolute()
                    .left_1()
                    .bottom_1()
                    .size(px(28.))
                    .rounded_full()
                    .overflow_hidden()
                    .border_1()
                    .border_color(p.bg)
                    .child(
                        img(SharedString::from(avatar))
                            .lazy()
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    ),
            )
        } else {
            thumbnail
        }
    } else if let Some(avatar) = item.thumbnail.clone() {
        div()
            .flex_none()
            .w(px(168.))
            .h(px(94.))
            .rounded_lg()
            .bg(p.surface2)
            .flex()
            .items_center()
            .justify_center()
            .child(
                img(SharedString::from(avatar))
                    .lazy()
                    .size(px(48.))
                    .rounded_full()
                    .object_fit(ObjectFit::Cover),
            )
    } else {
        div()
            .flex_none()
            .w(px(168.))
            .h(px(94.))
            .rounded_lg()
            .bg(p.surface2)
            .flex()
            .items_center()
            .justify_center()
            .child(icon("bell").size_8().text_color(p.text3))
    };
    let dot = div()
        .flex_none()
        .size(px(8.))
        .mt(px(6.))
        .rounded_full()
        .when(!item.read, |dot| dot.bg(p.accent));
    let text = div()
        .flex()
        .flex_col()
        .gap_1()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .text_sm()
                .text_color(p.text)
                .when(!item.read, |text| text.font_weight(FontWeight::MEDIUM))
                .child(item.message.clone()),
        )
        .when(!item.sent_time.is_empty(), |text| {
            text.child(div().text_xs().text_color(p.text2).child(item.sent_time.clone()))
        });
    row.child(dot)
        .child(media)
        .child(text)
        .when(actionable, |row| {
            row.child(icon("chevron-right").size_4().mt(px(4.)).text_color(p.text3))
        })
        .max_w(width)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn poll_floor_ignores_short_server_timeouts() {
        assert_eq!(poll_delay(None), Duration::from_millis(DEFAULT_POLL_MS));
        assert_eq!(poll_delay(Some(0)), Duration::from_millis(MIN_POLL_MS));
        assert_eq!(poll_delay(Some(1000)), Duration::from_millis(MIN_POLL_MS));
        assert_eq!(poll_delay(Some(1_800_000)), Duration::from_millis(1_800_000));
        assert_eq!(poll_delay(Some(u64::MAX)), Duration::from_millis(MAX_POLL_MS));
    }
}
