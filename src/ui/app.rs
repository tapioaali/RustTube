//! Application shell: routing, top bar, sidebar, overlays, keyboard shortcuts.
use super::pages::*;
use crate::i18n::{t, tf};
use super::*;
use crate::api::innertube;
use crate::api::{auth, types::{PlaylistItem, VideoItem}};
use crate::player::controller::{
    KeyboardFeedback, Player, RestoredLaunchPolicy, WatchQueueOpen, new_tab_player, player, set_active_player, tab_players,
};
use crate::player::view::PlayerView;
use crate::store;
use gpui_kit::component::input::{Input, InputEvent, InputState};

// ───────────────────────── routes ─────────────────────────

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Route {
    Home,
    Explore(usize),
    Shorts(Option<String>),
    Subscriptions,
    Channels,
    History,
    Notifications,
    Library,
    LocalPlaylist(i64),
    Playlist(String),
    Search(String),
    Channel(String),
    Watch { id: String, playlist: Option<String>, start: Option<f64> },
    Settings,
    Downloads,
}

impl Route {
    fn title(&self) -> String {
        match self {
            Route::Home => t("Home").into(),
            Route::Explore(i) => innertube::EXPLORE.get(*i).map(|e| t(e.0).to_string()).unwrap_or_default(),
            Route::Shorts(_) => "Shorts".into(),
            Route::Subscriptions => t("Subscriptions").into(),
            Route::Channels => t("Channels").into(),
            Route::History => t("History").into(),
            Route::Notifications => t("Notifications").into(),
            Route::Library => t("Playlists").into(),
            Route::LocalPlaylist(_) | Route::Playlist(_) => t("Playlist").into(),
            Route::Search(q) => q.clone(),
            Route::Channel(_) => t("Channel").into(),
            Route::Watch { .. } => t("Watch").into(),
            Route::Settings => t("Settings").into(),
            Route::Downloads => t("Downloads").into(),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct UiState {
    pub fullscreen: bool,
    /// the Shorts page is showing
    pub shorts: bool,
    /// fullscreen layout inside the window, without OS fullscreen
    pub windowed: bool,
    pub sidebar_open: bool,
    pub tab_bar_open: bool,
    /// the menu drawer is open over the page (the player dims under its scrim)
    pub drawer_open: bool,
    pub content_width: Pixels,
    pub viewport: Size<Pixels>,
}
impl Global for UiState {}

const COLLAPSED_SIDEBAR_WIDTH: f32 = 88.0;
/// youtube.com's menu breakpoints: narrower than the first, the menu shrinks to the rail;
/// narrower than the second it is hidden. Either way the menu button then slides the
/// full menu over the page, as it does on watch pages.
const RAIL_BELOW: f32 = 1000.0;
const NO_SIDEBAR_BELOW: f32 = 800.0;
pub const TAB_BAR_HEIGHT: f32 = 38.0;

pub struct AppHandle(pub WeakEntity<AppView>);
impl Global for AppHandle {}

pub(crate) fn shortcut_key(key: &str) -> &str {
    // Match the US key positions when the platform reports Russian characters.
    match key {
        "ф" | "Ф" => "a",
        "и" | "И" => "b",
        "с" | "С" => "c",
        "в" | "В" => "d",
        "у" | "У" => "e",
        "а" | "А" => "f",
        "п" | "П" => "g",
        "р" | "Р" => "h",
        "ш" | "Ш" => "i",
        "о" | "О" => "j",
        "л" | "Л" => "k",
        "д" | "Д" => "l",
        "ь" | "Ь" => "m",
        "т" | "Т" => "n",
        "щ" | "Щ" => "o",
        "з" | "З" => "p",
        "й" | "Й" => "q",
        "к" | "К" => "r",
        "ы" | "Ы" => "s",
        "е" | "Е" => "t",
        "г" | "Г" => "u",
        "м" | "М" => "v",
        "ц" | "Ц" => "w",
        "ч" | "Ч" => "x",
        "н" | "Н" => "y",
        "я" | "Я" => "z",
        "б" => ",",
        "Б" => "<",
        "ю" => ".",
        "Ю" => ">",
        "э" => "'",
        "Э" => "\"",
        _ => key,
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::shortcut_key;

    #[::core::prelude::v1::test]
    fn accepts_russian_shortcut_keys() {
        assert_eq!(shortcut_key("л"), "k");
        assert_eq!(shortcut_key("Ш"), "i");
        assert_eq!(shortcut_key("е"), "t");
        assert_eq!(shortcut_key("б"), ",");
        assert_eq!(shortcut_key("Ю"), ">");
        assert_eq!(shortcut_key("э"), "'");
        assert_eq!(shortcut_key("left"), "left");
        assert_eq!(shortcut_key("m"), "m");
    }
}

/// The page a YouTube (or `streamtube:`) link opens, if it's one we understand.
pub fn route_from_link(arg: &str) -> Option<Route> {
    let arg = crate::links::normalize(arg);
    let search_arg = arg
        .contains("/results?")
        .then(|| arg.split(['?', '&']).find_map(|kv| kv.strip_prefix("search_query=")))
        .flatten()
        .map(|q| crate::api::http::urldecode(&q.replace('+', " ")))
        .filter(|q| !q.trim().is_empty());
    let param = |key: &str| {
        arg.split(['?', '&', '#']).skip(1).find_map(|kv| kv.strip_prefix(key).and_then(|v| v.strip_prefix('='))).map(str::to_string)
    };
    search_arg.map(Route::Search).or_else(|| {
        innertube::parse_youtube_url(&arg).map(|r| match r {
            // a shared position (t=90, t=1m30s) and the playlist it's played from
            innertube::ResolvedUrl::Video(id) => Route::Watch {
                id,
                playlist: param("list").filter(|l| !l.is_empty()),
                start: param("t").or_else(|| param("start")).and_then(|t| parse_link_time(&t)).filter(|t| *t > 0.0),
            },
            innertube::ResolvedUrl::Channel(id) => Route::Channel(id),
            innertube::ResolvedUrl::Playlist(id) => Route::Playlist(id),
        })
    })
}

/// "90", "90s", "1m30s" or "1h2m3s" in seconds.
fn parse_link_time(t: &str) -> Option<f64> {
    if let Ok(s) = t.trim_end_matches('s').parse::<f64>() {
        return Some(s);
    }
    let (mut total, mut num) = (0.0, String::new());
    for c in t.chars() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
        } else {
            let n: f64 = num.parse().ok()?;
            num.clear();
            total += n * match c {
                'h' => 3600.0,
                'm' => 60.0,
                's' => 1.0,
                _ => return None,
            };
        }
    }
    (num.is_empty()).then_some(total)
}

#[cfg(test)]
mod link_tests {
    use super::{Route, parse_link_time, route_from_link};

    #[test]
    fn links_keep_time_and_playlist() {
        let r = route_from_link("streamtube://open?url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3DdQw4w9WgXcQ%26t%3D1m30s%26list%3DPL123");
        assert!(matches!(r, Some(Route::Watch { ref id, playlist: Some(ref l), start: Some(s) }) if id == "dQw4w9WgXcQ" && l == "PL123" && s == 90.0), "{r:?}");
        let r = route_from_link("https://youtu.be/dQw4w9WgXcQ?t=42");
        assert!(matches!(r, Some(Route::Watch { start: Some(s), playlist: None, .. }) if s == 42.0), "{r:?}");
        let r = route_from_link("https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        assert!(matches!(r, Some(Route::Watch { start: None, playlist: None, .. })), "{r:?}");
        assert_eq!(parse_link_time("1h2m3s"), Some(3723.0));
        assert_eq!(parse_link_time("abc"), None);
    }
}

#[cfg(test)]
mod session_tab_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn restored_descriptor_stays_inert_with_stable_key_and_no_player_or_page() {
        let descriptor = crate::session::SessionTab {
            key: "restored-key".into(),
            video_id: "dQw4w9WgXcQ".into(),
            playlist: Some("PL123".into()),
            playlist_title: Some("My playlist".into()),
            title: Some("Saved title".into()),
            pinned: true,
        };
        let tab = Tab::restored(7, &descriptor);
        assert_eq!(tab.session_key, "restored-key");
        assert_eq!(tab.route, Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: Some("PL123".into()), start: None });
        assert!(tab.pinned);
        assert!(tab.page.is_none());
        assert!(tab.player.is_none());
        let inert = tab.inert.as_ref().expect("restored tab is inert");
        assert_eq!(inert.display_title(), "Saved title");
        assert_eq!(inert.playlist_title.as_deref(), Some("My playlist"));
    }

    #[::core::prelude::v1::test]
    fn duplicate_video_descriptors_keep_distinct_keys() {
        let a = crate::session::SessionTab {
            key: "a".into(),
            video_id: "same".into(),
            playlist: None,
            playlist_title: None,
            title: None,
            pinned: false,
        };
        let b = crate::session::SessionTab { key: "b".into(), ..a.clone() };
        let first = Tab::restored(1, &a);
        let second = Tab::restored(2, &b);
        assert_eq!(first.route, second.route);
        assert_ne!(first.session_key, second.session_key);
        assert_ne!(first.id, second.id);
    }

    #[::core::prelude::v1::test]
    fn only_watch_routes_are_legacy_pinned_video_owners() {
        assert!(Tab::is_pinned_video_route(&Route::Home).is_none());
        assert!(Tab::is_pinned_video_route(&Route::Channel("UC1".into())).is_none());
        assert!(Tab::is_pinned_video_route(&Route::Watch { id: "bad id".into(), playlist: None, start: None }).is_none());
        let pin = Tab::is_pinned_video_route(&Route::Watch { id: "abc".into(), playlist: Some("PL".into()), start: Some(4.0) }).unwrap();
        assert!(pin.pinned);
        assert_eq!(pin.video_id, "abc");
        assert_eq!(pin.playlist.as_deref(), Some("PL"));
    }

    #[::core::prelude::v1::test]
    fn restored_playback_owns_active_tab_player_in_independent_mode_and_keeps_shared_player() {
        let descriptor = crate::session::SessionTab {
            key: "restored-play".into(),
            video_id: "dQw4w9WgXcQ".into(),
            playlist: None,
            playlist_title: None,
            title: Some("Restored".into()),
            pinned: false,
        };
        let restored_tab = Tab::restored(1, &descriptor);
        assert!(restored_tab.player.is_none());

        // Independent mode: Play must activate/allocate the restored tab's own
        // player instead of reusing the outgoing tab's still-active engine.
        let outgoing_player = 7u64;
        let shared_player = 11u64;
        let mut active_slot: Option<u64> = None;
        let played_player = match restored_playback_player(true) {
            RestoredPlaybackPlayer::ActiveTab => *active_slot.get_or_insert(42u64),
            RestoredPlaybackPlayer::Shared => shared_player,
        };
        assert_eq!(played_player, 42);
        assert_eq!(active_slot, Some(42));
        assert_ne!(played_player, outgoing_player);
        assert_eq!(restored_playback_player(true), RestoredPlaybackPlayer::ActiveTab);

        // Shared mode preserves the single global player; the tab keeps no own player.
        let mut shared_slot = None;
        let played_shared = match restored_playback_player(false) {
            RestoredPlaybackPlayer::ActiveTab => {
                let allocated = 99u64;
                shared_slot = Some(allocated);
                allocated
            }
            RestoredPlaybackPlayer::Shared => shared_player,
        };
        assert_eq!(played_shared, shared_player);
        assert_eq!(shared_slot, None);
        assert_eq!(restored_playback_player(false), RestoredPlaybackPlayer::Shared);
    }

    #[::core::prelude::v1::test]
    fn startup_session_restoration_respects_availability_incognito_and_preference() {
        use StartupSessionRestore::{Automatic, Prompt};
        use crate::session::{LoadedSnapshot, SessionTab, empty_snapshot};

        let mut snapshot = empty_snapshot(1);
        for unavailable in [
            LoadedSnapshot::Missing,
            LoadedSnapshot::Valid(snapshot.clone()),
            LoadedSnapshot::Corrupt("invalid JSON".into()),
            LoadedSnapshot::Unsupported(snapshot.version + 1),
        ] {
            for always_restore in [false, true] {
                assert_eq!(
                    startup_session_restore(unavailable.offerable().is_some(), false, always_restore),
                    None,
                );
            }
        }
        snapshot.tabs.push(SessionTab {
            key: "tab-1".into(),
            video_id: "abcdefghijk".into(),
            playlist: None,
            playlist_title: None,
            title: None,
            pinned: false,
        });
        let available = LoadedSnapshot::Valid(snapshot).offerable().is_some();
        assert_eq!(startup_session_restore(available, false, false), Some(Prompt));
        assert_eq!(startup_session_restore(available, false, true), Some(Automatic));
        for always_restore in [false, true] {
            assert_eq!(startup_session_restore(available, true, always_restore), None);
        }
    }

    fn watch(id: &str, playlist: Option<&str>, start: Option<f64>) -> Route {
        Route::Watch { id: id.into(), playlist: playlist.map(str::to_owned), start }
    }

    #[::core::prelude::v1::test]
    fn all_modes_and_autoplay_next_are_independent_and_never_intercept_continuations() {
        use crate::store::VideoOpenMode::{Automatic, Deferred, PausedPage};
        use OrdinaryOpenMode::{PausedPage as OpensPaused, Placeholder, Play};
        // All three opening modes x autoplay-next: opening obeys only the mode,
        // while continuation obeys only autoplay-next and is never intercepted.
        for mode in [Automatic, PausedPage, Deferred] {
            let expected = match mode {
                Automatic => Play,
                PausedPage => OpensPaused,
                Deferred => Placeholder,
            };
            for autoplay_next in [false, true] {
                for route in [watch("v1", None, None), watch("v2", Some("PL1"), Some(42.0))] {
                    assert_eq!(route_open_mode(&route, mode, PlaybackIntent::Ordinary), expected, "{mode:?}");
                    let inert = watch_open_inert(&route, mode, false, PlaybackIntent::Ordinary, || "pending-x".into());
                    assert_eq!(inert.is_some(), expected == Placeholder, "{mode:?}");
                    // Explicit Play / next-video / Next / Previous never wait.
                    assert_eq!(route_open_mode(&route, mode, PlaybackIntent::ExplicitPlay), Play);
                    assert!(watch_open_inert(&route, mode, false, PlaybackIntent::ExplicitPlay, || "pending-x".into()).is_none());
                    let ended = ended_continuation_intent(autoplay_next, true);
                    if autoplay_next {
                        assert_eq!(ended, Some(PlaybackIntent::ExplicitPlay));
                        assert_eq!(route_open_mode(&route, mode, ended.unwrap()), Play);
                    } else {
                        assert_eq!(ended, None);
                    }
                    assert_eq!(ended_continuation_intent(autoplay_next, false), None);
                }
            }
        }
        assert_eq!(route_open_mode(&Route::Home, Deferred, PlaybackIntent::Ordinary), Play);
        assert!(watch_open_inert(&Route::Home, Deferred, false, PlaybackIntent::Ordinary, || "pending-x".into()).is_none());
    }

    #[::core::prelude::v1::test]
    fn pending_ordinary_inert_retains_timestamp_playlist_and_ordinary_semantics() {
        let route = watch("dQw4w9WgXcQ", Some("PL123"), Some(37.5));
        let inert = InertTab::pending(&route, "pending-1".into()).expect("watch route becomes pending");
        assert_eq!(inert.kind, InertKind::PendingOpen);
        assert_eq!(inert.route(), route);
        assert_eq!(inert.start, Some(37.5));
        assert_eq!(inert.playlist.as_deref(), Some("PL123"));
        assert!(inert.accepts_play("pending-1", &route));
        assert!(!inert.accepts_play("pending-2", &route));
        assert!(!inert.accepts_play("pending-1", &watch("dQw4w9WgXcQ", Some("PL123"), Some(0.0))));

        // #150 restored descriptors stay on the ledger path with no raw timestamp.
        let descriptor = crate::session::SessionTab {
            key: "restored-key".into(),
            video_id: "dQw4w9WgXcQ".into(),
            playlist: Some("PL123".into()),
            playlist_title: Some("Saved playlist".into()),
            title: Some("Saved".into()),
            pinned: false,
        };
        let restored = InertTab::from_session(&descriptor);
        assert_eq!(restored.kind, InertKind::Restored);
        assert_eq!(restored.start, None);
        assert_eq!(restored.route(), watch("dQw4w9WgXcQ", Some("PL123"), None));
        assert_eq!(restored.playlist_title.as_deref(), Some("Saved playlist"));
    }

    #[::core::prelude::v1::test]
    fn startup_deep_link_inert_validates_id_and_filters_playlist() {
        use crate::store::VideoOpenMode::{Automatic, Deferred, PausedPage};
        let valid = watch("dQw4w9WgXcQ", Some("PL123"), Some(37.5));
        for (session_pending, mode) in [
            (true, Automatic),
            (true, PausedPage),
            (true, Deferred),
            (false, Deferred),
        ] {
            let (route, inert) = watch_start_inert(&valid, session_pending, mode)
                .expect("valid deep link stays inert while pending or in deferred mode");
            assert_eq!(route, valid);
            assert_eq!(inert.kind, InertKind::PendingOpen);
            assert_eq!(inert.key, "pending-start-link");
            assert_eq!(inert.route(), valid);
            assert_eq!(inert.start, Some(37.5));
            assert!(validated_inert_play(&inert, "pending-start-link", &route).is_some());
        }
        // Automatic/paused without a pending prompt are not inert; non-watch routes never are.
        assert!(watch_start_inert(&valid, false, Automatic).is_none());
        assert!(watch_start_inert(&valid, false, PausedPage).is_none());
        assert!(watch_start_inert(&Route::Home, true, Deferred).is_none());
        // Invalid video ids never become inert placeholders.
        assert!(watch_start_inert(&watch("bad id!", Some("PL123"), None), true, Deferred).is_none());
        assert!(watch_start_inert(&watch("", None, None), false, Deferred).is_none());
        // Malformed playlist ids are dropped from both route and placeholder, so
        // the guarded Play action still matches the preserved timestamp.
        let (route, inert) = watch_start_inert(&watch("dQw4w9WgXcQ", Some("bad list!"), Some(12.0)), true, Automatic)
            .expect("valid video id with malformed playlist remains an inert deep link");
        let expected = watch("dQw4w9WgXcQ", None, Some(12.0));
        assert_eq!(route, expected);
        assert_eq!(inert.route(), expected);
        assert_eq!(inert.playlist, None);
        assert!(validated_inert_play(&inert, "pending-start-link", &route).is_some());
    }

    #[::core::prelude::v1::test]
    fn pending_tabs_with_duplicate_ids_stay_distinct_and_stale_plays_are_rejected() {
        let mut counter = 1;
        let first_key = next_pending_key(&mut counter);
        let second_key = next_pending_key(&mut counter);
        assert_ne!(first_key, second_key);
        let route_a = watch("same", Some("PLA"), Some(10.0));
        let route_b = watch("same", Some("PLB"), None);
        let first = Tab {
            inert: Some(InertTab::pending(&route_a, first_key.clone()).unwrap()),
            route: route_a.clone(),
            ..Tab::new(1, route_a.clone(), false)
        };
        let second = Tab {
            inert: Some(InertTab::pending(&route_b, second_key.clone()).unwrap()),
            route: route_b.clone(),
            ..Tab::new(2, route_b.clone(), false)
        };
        let a = first.inert.as_ref().unwrap();
        let b = second.inert.as_ref().unwrap();
        assert_eq!(a.video_id, b.video_id);
        assert_ne!(a.key, b.key);
        assert_eq!(validated_inert_play(a, &first_key, &route_a), Some((InertKind::PendingOpen, route_a.clone())));
        // A click from the closed/old tab or a changed destination cannot consume the other pending tab.
        assert!(validated_inert_play(b, &first_key, &route_b).is_none());
        assert!(validated_inert_play(a, &first_key, &route_b).is_none());
        assert!(validated_inert_play(b, &second_key, &route_b).is_some());

        // Closing and reopening the same video creates a fresh key; a delayed
        // click from the closed placeholder is rejected.
        let reopened_key = next_pending_key(&mut counter);
        assert_ne!(reopened_key, first_key);
        let reopened = InertTab::pending(&route_a, reopened_key.clone()).unwrap();
        assert!(validated_inert_play(&reopened, &first_key, &route_a).is_none());
        assert!(validated_inert_play(&reopened, &reopened_key, &route_a).is_some());

        // History entries validate their stored inert metadata against the route.
        assert!(validate_history_inert(Some(reopened.clone()), &route_a).is_some());
        assert!(validate_history_inert(Some(reopened), &route_b).is_none());
        assert!(validate_history_inert(None, &route_a).is_none());
    }

    #[::core::prelude::v1::test]
    fn playback_boundary_starts_nothing_before_pending_play_and_only_once_after() {
        use crate::store::VideoOpenMode::{Automatic, Deferred, PausedPage};
        let route = watch("boundary", None, None);
        // Deferred mode creates only an inert placeholder: the caller has no
        // WatchPage/player start to perform (zero engine/stream/load work).
        let mut active_inert = watch_open_inert(&route, Deferred, false, PlaybackIntent::Ordinary, || "pending-boundary".into());
        assert!(active_inert.is_some());
        let starts = 0;
        if let Some(inert) = active_inert.as_ref() {
            if inert.kind == InertKind::PendingOpen {
                assert_eq!(starts, 0);
            }
        }
        // Explicit Play validates and consumes the placeholder exactly once.
        let mut starts = starts;
        if let Some(inert) = active_inert.take() {
            if validated_inert_play(&inert, "pending-boundary", &route).is_some() {
                starts += 1;
            }
        }
        assert_eq!(starts, 1);
        // A repeated delayed Play after consumption has no placeholder left.
        assert!(active_inert.take().is_none());
        assert_eq!(starts, 1);
        // Automatic/paused ordinary opens and explicit continuations apply the
        // ordinary single start path instead of a placeholder.
        assert!(watch_open_inert(&route, Automatic, false, PlaybackIntent::Ordinary, || "pending-boundary".into()).is_none());
        assert!(watch_open_inert(&route, PausedPage, false, PlaybackIntent::Ordinary, || "pending-boundary".into()).is_none());
        assert!(watch_open_inert(&route, Deferred, false, PlaybackIntent::ExplicitPlay, || "pending-boundary".into()).is_none());
    }

    #[::core::prelude::v1::test]
    fn play_dispatch_with_unrelated_active_engine_uses_pending_tabs_own_player() {
        // Independent mode must activate the selected pending tab's player rather
        // than routing Play into the outgoing/active engine; shared mode uses the
        // single global engine.
        let unrelated_active_engine = 7u64;
        let mut selected_tab_player: Option<u64> = None;
        let started = match restored_playback_player(true) {
            RestoredPlaybackPlayer::ActiveTab => *selected_tab_player.get_or_insert(42u64),
            RestoredPlaybackPlayer::Shared => unreachable!("independent mode must use tab player"),
        };
        assert_eq!(started, 42);
        assert_ne!(started, unrelated_active_engine);
        assert_eq!(restored_playback_player(false), RestoredPlaybackPlayer::Shared);
    }

    #[::core::prelude::v1::test]
    fn shared_displaced_tab_restores_queue_raw_zero_and_pause_intent() {
        let item = |id: &str| crate::api::types::VideoItem { id: id.into(), ..Default::default() };
        let route = watch("v1", None, None);
        let paused_at_zero = TabPlayback {
            id: "v1".into(),
            queue: vec![item("v0"), item("v1")],
            queue_pos: Some(1),
            time: Some(0.0),
            paused: true,
            prepared_paused: true,
            restored: None,
        };
        let restore = displaced_tab_restore(&route, Some(&paused_at_zero)).expect("matching tab restores");
        assert_eq!(restore.queue, paused_at_zero.queue);
        assert_eq!(restore.queue_pos, Some(1));
        assert_eq!(restore.start, Some(0.0), "raw zero is preserved, not treated as missing");
        assert!(restore.paused);
        assert!(restore.prepared_paused);
        assert!(restore.restored.is_none());

        let playing_mid = TabPlayback {
            id: "v1".into(),
            queue: Vec::new(),
            queue_pos: None,
            time: Some(12.5),
            paused: false,
            prepared_paused: false,
            restored: None,
        };
        let restore = displaced_tab_restore(&route, Some(&playing_mid)).unwrap();
        assert!(restore.queue.is_empty());
        assert_eq!(restore.queue_pos, None);
        assert_eq!(restore.start, Some(12.5));
        assert!(!restore.paused);
        assert!(!restore.prepared_paused);

        // An unresolved prepared page omits the start so the route timestamp or
        // restored ledger policy is preserved instead of forcing zero.
        let unresolved = TabPlayback { time: None, paused: true, ..playing_mid.clone() };
        let restore = displaced_tab_restore(&route, Some(&unresolved)).unwrap();
        assert_eq!(restore.start, None);
        assert!(restore.paused);
        let mut deep_link = watch("v1", Some("PL1"), Some(37.5));
        apply_displaced_start(&mut deep_link, &restore);
        assert_eq!(deep_link, watch("v1", Some("PL1"), Some(37.5)));
        let mut explicit_zero = watch("v1", Some("PL1"), Some(37.5));
        apply_displaced_start(&mut explicit_zero, &displaced_tab_restore(&route, Some(&paused_at_zero)).unwrap());
        assert_eq!(explicit_zero, watch("v1", Some("PL1"), Some(0.0)));

        assert!(displaced_tab_restore(&route, None).is_none());
        assert!(displaced_tab_restore(&route, Some(&TabPlayback { id: "other".into(), ..playing_mid })).is_none());
        assert!(displaced_tab_restore(&Route::Home, Some(&TabPlayback { id: "v1".into(), ..paused_at_zero })).is_none());
    }

    #[::core::prelude::v1::test]
    fn shared_same_video_tabs_restore_conflicting_state_when_ownership_switches_back() {
        use super::{
            apply_displaced_start, displaced_tab_restore, shared_same_video_owner_changed,
        };
        use crate::ui::pages::watch::{WatchInitAction, watch_resume_init_action};
        let route = watch("v1", None, Some(5.0));
        let tab_a = 10u64;
        let tab_b = 11u64;
        // Tab A was playing mid-video with a restored Replay policy.
        let state_a = TabPlayback {
            id: "v1".into(),
            queue: Vec::new(),
            queue_pos: None,
            time: Some(12.5),
            paused: false,
            prepared_paused: false,
            restored: Some(RestoredLaunchPolicy { restored_start: None, replay_at_end: true }),
        };
        // Tab B is a fresh paused page at a different position with its own policy.
        let state_b = TabPlayback {
            id: "v1".into(),
            queue: Vec::new(),
            queue_pos: None,
            time: Some(48.0),
            paused: true,
            prepared_paused: true,
            restored: Some(RestoredLaunchPolicy { restored_start: Some(48.0), replay_at_end: false }),
        };

        // A -> B: same video ID, but B does not own the shared load, so it must
        // restore B's paused state/position instead of reusing A's.
        assert!(shared_same_video_owner_changed(false, true, Some(tab_a), tab_b));
        let restore_b = displaced_tab_restore(&route, Some(&state_b)).unwrap();
        assert_eq!(restore_b.start, Some(48.0));
        assert!(restore_b.paused);
        assert!(restore_b.prepared_paused);
        assert_eq!(restore_b.restored, state_b.restored);
        let mut route_b = route.clone();
        apply_displaced_start(&mut route_b, &restore_b);
        assert_eq!(route_b, watch("v1", None, Some(48.0)));
        let resumed_b = restore_b.resume();
        assert!(resumed_b.prepared_paused);
        assert_eq!(resumed_b.restored, state_b.restored);
        assert_eq!(
            watch_resume_init_action(true, true, true, true),
            WatchInitAction::Resume,
            "same-video ownership transfer reloads saved state"
        );

        // B -> A: switching back must restore A's playing position and its own
        // Replay policy rather than leaving B's paused state in the shared engine.
        assert!(shared_same_video_owner_changed(false, true, Some(tab_b), tab_a));
        let restore_a = displaced_tab_restore(&route, Some(&state_a)).unwrap();
        assert_eq!(restore_a.start, Some(12.5));
        assert!(!restore_a.paused);
        assert!(!restore_a.prepared_paused);
        assert_eq!(restore_a.restored, state_a.restored);
        assert_ne!(restore_a.restored, restore_b.restored);
        let mut route_a = route.clone();
        apply_displaced_start(&mut route_a, &restore_a);
        assert_eq!(route_a, watch("v1", None, Some(12.5)));
        let resumed_a = restore_a.resume();
        assert!(!resumed_a.prepared_paused);
        assert_eq!(resumed_a.restored, state_a.restored);
        assert_eq!(
            watch_resume_init_action(true, false, true, true),
            WatchInitAction::Resume
        );

        // Once the destination owns the shared load (or in independent mode), no
        // ownership transfer restore is needed.
        assert!(!shared_same_video_owner_changed(false, true, Some(tab_b), tab_b));
        assert!(!shared_same_video_owner_changed(true, true, Some(tab_a), tab_b));
        assert!(!shared_same_video_owner_changed(false, false, Some(tab_a), tab_b));
    }

    #[::core::prelude::v1::test]
    fn displaced_tab_restore_carries_restored_launch_policy_and_prepared_origin() {
        let policy = RestoredLaunchPolicy { restored_start: None, replay_at_end: true };
        let near_end = TabPlayback {
            id: "v1".into(),
            queue: Vec::new(),
            queue_pos: None,
            time: Some(30.0),
            paused: true,
            prepared_paused: true,
            restored: Some(policy.clone()),
        };
        let route = watch("v1", None, None);
        let restore = displaced_tab_restore(&route, Some(&near_end)).unwrap();
        assert_eq!(restore.start, Some(30.0));
        assert_eq!(restore.restored, Some(policy));
        let resumed = restore.resume();
        assert!(resumed.prepared_paused);
        assert_eq!(resumed.restored, restore.restored);

        // A stale-long raw restored offset displaced before metadata resolution
        // travels with its prepared position so the reload can re-clamp it.
        let pending = TabPlayback {
            id: "v1".into(),
            queue: Vec::new(),
            queue_pos: None,
            time: Some(123.0),
            paused: true,
            prepared_paused: true,
            restored: Some(RestoredLaunchPolicy { restored_start: Some(123.0), replay_at_end: false }),
        };
        let restore = displaced_tab_restore(&route, Some(&pending)).unwrap();
        assert_eq!(restore.start, Some(123.0));
        assert_eq!(restore.restored, pending.restored);
        let resumed = restore.resume();
        assert!(resumed.prepared_paused);
        assert_eq!(resumed.restored, pending.restored);

        // Ordinary already-played paused tabs carry prepared_paused=false so
        // paused seeks persist after reactivation.
        let ordinary_paused = TabPlayback {
            id: "v1".into(),
            queue: Vec::new(),
            queue_pos: None,
            time: Some(42.0),
            paused: true,
            prepared_paused: false,
            restored: None,
        };
        let resumed = displaced_tab_restore(&route, Some(&ordinary_paused)).unwrap().resume();
        assert!(!resumed.prepared_paused);
        assert!(resumed.restored.is_none());

        // Explicit zero survives the restored-policy round trip.
        let zero = TabPlayback { time: Some(0.0), restored: near_end.restored.clone(), ..near_end };
        let restore = displaced_tab_restore(&route, Some(&zero)).unwrap();
        assert_eq!(restore.start, Some(0.0));
        assert_eq!(restore.restored.as_ref().map(|p| p.replay_at_end), Some(true));
    }

    #[::core::prelude::v1::test]
    fn notification_background_tabs_stay_lightweight_in_paused_page_mode() {
        use crate::store::VideoOpenMode::{Automatic, Deferred, PausedPage};
        let video = watch("notifyvid01", Some("PL1"), Some(42.0));
        let short = Route::Shorts(Some("notifyshor1".into()));
        for route in [&video, &short] {
            // Paused-page mode never creates a placeholder for a notification
            // background tab; it stays unbuilt and #157's no-switch rule holds.
            assert!(new_tab_pending_inert(route, PausedPage, false, true, || "k".into()).is_none());
            // Automatic behaves the same as before (#157).
            assert!(new_tab_pending_inert(route, Automatic, false, true, || "k".into()).is_none());
            // Deferred keeps its existing placeholder behavior (including the
            // notification-background Shorts special case from #148/#157).
            let deferred = new_tab_pending_inert(route, Deferred, false, true, || "k".into());
            assert!(deferred.is_some(), "{route:?}");
            // Pending restore keeps the inert guard for arriving links/tabs.
            assert!(new_tab_pending_inert(route, PausedPage, true, true, || "k".into()).is_some());
        }
        // Non-notification backgrounds in paused mode also stay unbuilt lightweight tabs.
        assert!(new_tab_pending_inert(&video, PausedPage, false, false, || "k".into()).is_none());
    }

    #[::core::prelude::v1::test]
    fn inactive_placeholders_stay_inert_until_activated_in_paused_page_mode() {
        use crate::store::VideoOpenMode::{Automatic, Deferred, PausedPage};
        let video = watch("restoredvid", Some("PL1"), None);
        let short = Route::Shorts(Some("shortvid".into()));
        // Restored descriptors are lightweight until selected/activated.
        let descriptor = crate::session::SessionTab {
            key: "restored-key".into(),
            video_id: "restoredvid".into(),
            playlist: Some("PL1".into()),
            playlist_title: Some("Saved playlist".into()),
            title: Some("Saved".into()),
            pinned: false,
        };
        let tab = Tab::restored(9, &descriptor);
        assert!(tab.page.is_none());
        assert!(tab.player.is_none());
        assert!(tab.inert.as_ref().is_some_and(|i| i.kind == InertKind::Restored));

        // Paused-page mode materializes the selected Watch placeholder with its
        // separate restored ledger path; pending guards wait for the prompt.
        assert_eq!(inert_activation(PausedPage, false, &video, InertKind::Restored), InertActivation::MaterializeRestoredPaused);
        assert_eq!(inert_activation(PausedPage, false, &video, InertKind::PendingOpen), InertActivation::MaterializePaused);
        assert_eq!(inert_activation(PausedPage, true, &video, InertKind::Restored), InertActivation::KeepPlaceholder);
        assert_eq!(inert_activation(PausedPage, true, &video, InertKind::PendingOpen), InertActivation::KeepPlaceholder);
        // Automatic keeps #150 restored placeholders; deferred always keeps them.
        for mode in [Automatic, Deferred] {
            for kind in [InertKind::Restored, InertKind::PendingOpen] {
                assert_eq!(inert_activation(mode, false, &video, kind), InertActivation::KeepPlaceholder);
            }
        }
        assert_eq!(inert_activation(PausedPage, false, &short, InertKind::PendingOpen), InertActivation::KeepPlaceholder);
    }

    #[::core::prelude::v1::test]
    fn history_rebuilds_follow_modes_and_materialize_placeholders() {
        use crate::store::VideoOpenMode::{Automatic, Deferred, PausedPage};
        use HistoryTargetAction::{ConvertToPlaceholder, Keep, KeepInert, MaterializeInert, RebuildPaused, RebuildPlay};
        let video = watch("histvid0001", Some("PL1"), Some(12.0));
        assert_eq!(history_entry_action(&video, None, false, false, Automatic, false), RebuildPlay);
        assert_eq!(history_entry_action(&video, None, false, false, PausedPage, false), RebuildPaused);
        assert_eq!(history_entry_action(&video, None, false, false, Deferred, false), ConvertToPlaceholder);
        // Restore prompt unresolved keeps the inert guard regardless of mode.
        assert_eq!(history_entry_action(&video, None, false, false, Automatic, true), ConvertToPlaceholder);
        assert_eq!(history_entry_action(&video, None, false, false, PausedPage, true), ConvertToPlaceholder);
        // Same video already playing preserves its page/state.
        assert_eq!(history_entry_action(&video, None, false, true, PausedPage, false), Keep);
        // Invalid inert metadata on a non-watch page rebuilds normally.
        assert_eq!(history_entry_action(&Route::Home, None, true, false, PausedPage, false), RebuildPlay);
        // Valid placeholders: deferred/automatic keep them; paused materializes Watch ones.
        assert_eq!(history_entry_action(&video, Some(InertKind::PendingOpen), true, false, Deferred, false), KeepInert);
        assert_eq!(history_entry_action(&video, Some(InertKind::Restored), true, false, Automatic, false), KeepInert);
        assert_eq!(
            history_entry_action(&video, Some(InertKind::Restored), true, false, PausedPage, false),
            MaterializeInert(InertKind::Restored)
        );
        assert_eq!(
            history_entry_action(&video, Some(InertKind::PendingOpen), true, false, PausedPage, false),
            MaterializeInert(InertKind::PendingOpen)
        );
        assert_eq!(history_entry_action(&video, Some(InertKind::Restored), true, false, PausedPage, true), KeepInert);
        assert_eq!(history_entry_action(&Route::Shorts(Some("short".into())), Some(InertKind::PendingOpen), true, false, PausedPage, false), KeepInert);
    }

    #[::core::prelude::v1::test]
    fn first_activation_and_displaced_restore_pause_policy() {
        use crate::store::VideoOpenMode::{Automatic, Deferred, PausedPage};
        let video = watch("videoid1234", Some("PL1"), Some(42.0));
        // First activation of an unbuilt Watch tab prepares paused only in paused mode.
        assert!(activation_prepares_paused(PausedPage, &video, None, false, true));
        assert!(!activation_prepares_paused(Automatic, &video, None, false, true));
        assert!(!activation_prepares_paused(Deferred, &video, None, false, true));
        // Reusing an already loaded page never prepares again.
        assert!(!activation_prepares_paused(PausedPage, &video, None, false, false));
        // A stale shared/independent rebuild follows the saved pause state; an
        // evicted paused tab reloads paused, a playing tab reloads playing.
        assert!(activation_prepares_paused(Automatic, &video, Some(true), true, false));
        assert!(!activation_prepares_paused(PausedPage, &video, Some(false), true, false));
        assert!(activation_prepares_paused(PausedPage, &video, None, true, false));
        // Shorts and non-Watch routes never become paused watch pages.
        assert!(!activation_prepares_paused(PausedPage, &Route::Shorts(None), None, true, true));
    }

    #[::core::prelude::v1::test]
    fn explicit_play_on_duplicate_video_ids_releases_or_restarts_the_shared_engine() {
        assert_eq!(same_video_play_action(false, false, true), SameVideoPlayAction::Unpause);
        assert_eq!(same_video_play_action(false, false, false), SameVideoPlayAction::KeepPlaying);
        assert_eq!(same_video_play_action(true, false, true), SameVideoPlayAction::Restart);
        assert_eq!(same_video_play_action(false, true, true), SameVideoPlayAction::Restart);
    }

    #[::core::prelude::v1::test]
    fn pending_destination_stops_only_the_outgoing_load_it_would_replace() {
        let old = watch("old", None, None);
        let stops = |old_route: &Route,
                     old_was_inert: bool,
                     destination_pending: bool,
                     keep_playing: bool,
                     matches_old: bool,
                     explicit_miniplayer: bool,
                     pip: bool,
                     music: bool,
                     preserve_background: bool| {
            stops_outgoing_for_pending(
                old_route,
                old_was_inert,
                destination_pending,
                keep_playing,
                matches_old,
                explicit_miniplayer,
                pip,
                music,
                preserve_background,
            )
        };
        assert!(stops(&old, false, true, false, true, false, false, false, false));
        assert!(!stops(&old, true, true, false, true, false, false, false, false));
        assert!(!stops(&old, false, false, false, true, false, false, false, false));
        assert!(!stops(&old, false, true, true, true, false, false, false, false));
        assert!(!stops(&old, false, true, false, false, false, false, false, false));
        assert!(!stops(&old, false, true, false, true, true, false, false, false));
        assert!(!stops(&old, false, true, false, true, false, true, false, false));
        assert!(!stops(&old, false, true, false, true, false, false, true, false));
        assert!(!stops(&old, false, true, false, true, false, false, false, true));
        assert!(!stops(&Route::Home, false, true, false, true, false, false, false, false));
    }
}

#[cfg(test)]
mod miniplayer_tests {
    use super::{Route, stop_on_leave_needed, stops_closed_tab, stops_instead_of_miniplayer};

    #[test]
    fn leaving_a_video_stops_only_when_the_miniplayer_is_off() {
        let watch = Route::Watch { id: "video".into(), playlist: None, start: None };
        let shorts = Route::Shorts(None);
        assert!(!stops_instead_of_miniplayer(true, &watch, &Route::Home));
        assert!(stops_instead_of_miniplayer(false, &watch, &Route::Home));
        assert!(!stops_instead_of_miniplayer(false, &watch, &watch));
        assert!(!stops_instead_of_miniplayer(false, &watch, &shorts));
        assert!(!stops_instead_of_miniplayer(false, &Route::Home, &Route::Home));
    }

    #[test]
    fn explicit_miniplayer_pip_and_music_keep_playing() {
        let watch = Route::Watch { id: "video".into(), playlist: None, start: None };
        assert!(stop_on_leave_needed(false, false, false, false, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(false, true, false, false, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(false, false, true, false, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(false, false, false, true, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(true, false, false, false, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(false, false, false, false, &watch, &watch));
    }

    #[test]
    fn closing_a_background_video_tab_stops_only_the_shared_video() {
        let watch = Route::Watch { id: "video".into(), playlist: None, start: None };
        assert!(stops_closed_tab(false, &Route::Home, Some("video"), Some("video")));
        assert!(!stops_closed_tab(true, &Route::Home, Some("video"), Some("video")));
        assert!(!stops_closed_tab(false, &watch, Some("video"), Some("video")));
        assert!(!stops_closed_tab(false, &Route::Home, Some("video"), Some("other")));
        assert!(!stops_closed_tab(false, &Route::Home, None, Some("video")));
    }

    #[test]
    fn forward_from_a_video_uses_the_same_stop_rule() {
        let watch = Route::Watch { id: "video".into(), playlist: None, start: None };
        assert!(stop_on_leave_needed(false, false, false, false, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(true, false, false, false, &watch, &Route::Home));
        assert!(!stop_on_leave_needed(false, false, false, false, &Route::Home, &watch));
    }
}

pub fn navigate(route: Route, window: &mut Window, cx: &mut App) {
    // Ctrl+click (Cmd+click) on any card or link opens it in a new tab, like a browser
    if window.modifiers().secondary(cx) {
        open_in_new_tab(route, false, window, cx);
        return;
    }
    navigate_in_current_tab(route, window, cx);
}

pub(crate) fn navigate_external_link(link: &str, window: &mut Window, cx: &mut App) {
    if let Some(route) = route_from_link(link) {
        navigate_in_current_tab(route, window, cx);
    }
}

pub(crate) fn navigate_in_current_tab(route: Route, window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.go(route, window, cx));
    }
}

/// Explicit playback / automatic continuation navigation (autoplay next,
/// player Next/Previous). Never held by play-on-open.
pub(crate) fn navigate_playing(route: Route, window: &mut Window, cx: &mut App) {
    navigate_with_playback_intent(route, PlaybackIntent::ExplicitPlay, window, cx);
}

/// Opens the first item of the queue just installed by playlist Play or Shuffle.
pub(crate) fn navigate_playlist_playing(route: Route, window: &mut Window, cx: &mut App) {
    navigate_with_playback_intent(route, PlaybackIntent::PlaylistPlay, window, cx);
}

pub(crate) fn navigate_following_player(route: Route, window: &mut Window, cx: &mut App) {
    navigate_with_playback_intent(route, PlaybackIntent::FollowPlayer, window, cx);
}

fn navigate_with_playback_intent(route: Route, intent: PlaybackIntent, window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.go_inner(route, false, intent, window, cx));
    }
}

/// Back to the full player of `player` (the mini player's or picture-in-picture's
/// expand): in the tab that plays it, when that is another tab, instead of opening
/// its video again in the current one, which left two tabs with the same video (#584).
pub(crate) fn return_to_player_tab(route: Route, player: &Entity<Player>, window: &mut Window, cx: &mut App) {
    let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) else { return };
    let video = match &route {
        Route::Watch { id, .. } => Some(id.clone()),
        Route::Shorts(id) => id.clone(),
        _ => None,
    };
    app.update(cx, |a, cx| {
        if a.scroll_to_player(cx) {
            return;
        }
        let owns = |t: &Tab| {
            t.player.as_ref() == Some(player)
                || (t.inert.is_none() && video.as_ref().is_some_and(|v| matches!(&t.route, Route::Watch { id, .. } if id == v)))
        };
        let current_owns = a.tabs.get(a.active_tab).and_then(|t| t.player.as_ref()) == Some(player)
            || (a.inert.is_none() && video.as_ref().is_some_and(|v| matches!(&a.route, Route::Watch { id, .. } if id == v)));
        if !current_owns {
            if let Some(i) = (0..a.tabs.len()).find(|&i| i != a.active_tab && owns(&a.tabs[i])) {
                a.switch_tab(i, window, cx);
                if a.route == route || video.as_ref().is_some_and(|v| matches!(&a.route, Route::Watch { id, .. } if id == v)) {
                    return;
                }
            }
        }
        // Returning to an already-playing video (mini player / PiP) is not a new
        // ordinary open, so it must not create a pending placeholder.
        a.go_inner(route, false, PlaybackIntent::FollowPlayer, window, cx);
    });
}

/// Opens a page in a new tab, in the background unless `switch` is set.
/// youtube.com stops a Short when you leave the Shorts page (for anything but a
/// video): it doesn't play on in the mini player.
fn pause_short_on_leave(old: &Route, new: &Route, cx: &mut App) {
    if matches!(old, Route::Shorts(_)) && !matches!(new, Route::Shorts(_) | Route::Watch { .. }) {
        player(cx).update(cx, |p, cx| {
            if p.video.as_ref().is_some_and(|v| v.is_short) && !p.paused {
                p.set_paused(true, cx);
                cx.notify();
            }
        });
    }
}

/// Whether leaving `from` for `to` stops the video instead of keeping it in the
/// mini player (#282).
fn stops_instead_of_miniplayer(miniplayer: bool, from: &Route, to: &Route) -> bool {
    !miniplayer && matches!(from, Route::Watch { .. }) && !matches!(to, Route::Watch { .. } | Route::Shorts(_))
}

/// The explicit Miniplayer action and an open PiP window are requests to keep
/// the video, so automatic navigation must not undo them. Music mode replaces
/// the mini player with its own bar and keeps playing too.
fn stop_on_leave_needed(miniplayer: bool, explicit: bool, pip: bool, music: bool, from: &Route, to: &Route) -> bool {
    !explicit && !pip && !music && stops_instead_of_miniplayer(miniplayer, from, to)
}

/// Closing a tab stops its video only when that tab owns the video the shared
/// player is showing and no video page is on screen (a neighbouring watch tab
/// keeps its own video).
fn stops_closed_tab(miniplayer: bool, active: &Route, closed_video: Option<&str>, playing: Option<&str>) -> bool {
    !miniplayer
        && !matches!(active, Route::Watch { .. } | Route::Shorts(_))
        && closed_video.is_some()
        && closed_video == playing
}

/// Whether the watch page for `video_id` is the page on screen (not one kept in
/// the back history while the video plays in the mini player).
pub(crate) fn showing_watch_page(video_id: &str, cx: &App) -> bool {
    cx.try_global::<AppHandle>()
        .and_then(|h| h.0.upgrade())
        .is_some_and(|app| {
            let app = app.read(cx);
            app.inert.is_none() && matches!(&app.route, Route::Watch { id, .. } if id == video_id)
        })
}

/// Video and channel titles seen this session, by id, for tab labels.
static KNOWN_TITLES: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(Default::default);

pub(crate) fn remember_title(id: &str, title: &str) {
    if id.is_empty() || title.trim().is_empty() {
        return;
    }
    let mut titles = KNOWN_TITLES.lock();
    if titles.get(id).map(String::as_str) != Some(title) {
        titles.insert(id.to_owned(), title.to_owned());
    }
}

fn known_title(id: &str) -> Option<String> {
    KNOWN_TITLES.lock().get(id).cloned()
}

/// Starts moving the mini player from a press on its video, once the pointer has
/// moved (the window-wide drag layer follows the pointer from there). Before, only
/// the title strip under the video could be dragged.
pub(crate) fn begin_mini_drag(start: Point<Pixels>, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            if a.mini_drag.is_none() {
                let (right, bottom, w) = a.mini_geom;
                a.mini_drag = Some(MiniDrag { resize: false, start, right, bottom, w, moved: true, from_video: true });
                cx.notify();
            }
        });
    }
}

pub fn open_in_new_tab(route: Route, switch: bool, window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.new_tab(route, switch, window, cx));
    }
}

pub(crate) fn open_notification_tab(route: Route, switch: bool, window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.new_tab_inner(route, switch, true, window, cx));
    }
}

pub fn play_restored_tab(key: String, window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.play_restored_tab(&key, window, cx));
    }
}

/// Shared explicit Play path for keyboard/media controls on an inert active tab.
pub fn play_active_inert(window: &mut Window, cx: &mut App) -> bool {
    let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) else { return false };
    let key = app.read(cx).inert.as_ref().map(|i| i.key.clone());
    let Some(key) = key else { return false };
    app.update(cx, |a, cx| a.play_restored_tab(&key, window, cx));
    true
}

/// Snapshot the current session before teardown/quit (unless undecided/Incognito).
pub(crate) fn capture_session_for_quit(cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.capture_session_snapshot(cx));
    }
}

pub fn go_back(window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.back(window, cx));
    }
}

/// Leaves the watch page while keeping playback (mini player).
pub fn go_back_keep_playing(window: &mut Window, cx: &mut App) {
    exit_fullscreen(window, cx);
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.leave_to_mini_player(window, cx));
    }
}

pub fn toggle_fullscreen(window: &mut Window, cx: &mut App) {
    window.toggle_fullscreen();
    let ui = cx.global_mut::<UiState>();
    if ui.windowed {
        // windowed fullscreen -> real fullscreen, the layout stays the same
        ui.windowed = false;
    } else {
        ui.fullscreen = !ui.fullscreen;
    }
    cx.refresh_windows();
}

pub fn toggle_theater_mode(cx: &mut App) {
    store::update_settings(|settings| settings.theater_mode = !settings.theater_mode);
    cx.refresh_windows();
}

/// The player fills the whole window (no top bar, sidebar or page) without going
/// to OS fullscreen, like the "Windowed FullScreen" browser extension.
pub fn toggle_windowed_fullscreen(window: &mut Window, cx: &mut App) {
    let ui = cx.global_mut::<UiState>();
    if ui.windowed {
        ui.windowed = false;
        ui.fullscreen = false;
    } else if ui.fullscreen {
        // real fullscreen -> windowed fullscreen
        window.toggle_fullscreen();
        ui.windowed = true;
    } else {
        ui.fullscreen = true;
        ui.windowed = true;
    }
    cx.refresh_windows();
}

/// Leaves either kind of fullscreen.
pub fn exit_fullscreen(window: &mut Window, cx: &mut App) {
    let ui = cx.global_mut::<UiState>();
    if ui.windowed {
        ui.windowed = false;
        ui.fullscreen = false;
        cx.refresh_windows();
    } else if ui.fullscreen {
        toggle_fullscreen(window, cx);
    }
}

/// Called by the player when the queue advances so the watch page follows.
pub fn sync_watch_route(id: String, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            // Only a real watch page follows queue advances; a pending/restored
            // placeholder must never be replaced or turned into playback.
            if a.inert.is_none() && matches!(a.route, Route::Watch { .. }) {
                a.pending_watch_sync = Some(id);
                cx.notify();
            }
        });
    }
}

pub fn is_current_page(page: EntityId, cx: &App) -> bool {
    cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()).is_some_and(|app| app.read(cx).page.entity_id() == page)
}

pub fn has_autoplay_next(cx: &App) -> bool {
    player(cx).read(cx).autoplay_next.is_some()
}

pub fn play_next(window: &mut Window, cx: &mut App) {
    let p = player(cx);
    let (pos, len) = {
        let pl = p.read(cx);
        (pl.queue_pos, pl.queue.len())
    };
    if let Some(i) = pos.filter(|i| i + 1 < len) {
        p.update(cx, |p, cx| p.play_queue_index(i + 1, cx));
        return;
    }
    if let Some(v) = p.read(cx).autoplay_next.clone() {
        navigate_playing(Route::Watch { id: v.id, playlist: None, start: None }, window, cx);
    }
}

/// The previous queue item, else the video watched before this one, else the
/// start of this one.
pub fn play_previous(window: &mut Window, cx: &mut App) {
    let p = player(cx);
    if let Some(i) = p.read(cx).queue_pos.filter(|i| *i > 0) {
        p.update(cx, |p, cx| p.play_queue_index(i - 1, cx));
        return;
    }
    match p.update(cx, |p, _| p.take_played_before()) {
        Some(v) => navigate_playing(Route::Watch { id: v.id, playlist: None, start: None }, window, cx),
        None => p.update(cx, |p, cx| {
            p.seek_to_start();
            cx.notify();
        }),
    }
}

// ───────────────────────── menus & dialogs ─────────────────────────

#[derive(Clone)]
pub struct MenuItem {
    pub icon: &'static str,
    pub label: SharedString,
    pub action: Arc<dyn Fn(&mut Window, &mut App)>,
    /// an on/off item: the player menu shows a checkbox at the end of the row
    pub checked: Option<bool>,
    /// a line above this item separates menu groups
    pub divider: bool,
    /// opens another menu: drawn with a chevron at the end
    pub submenu: bool,
}

impl MenuItem {
    pub fn new(icon: &'static str, label: impl Into<SharedString>, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { icon, label: label.into(), action: Arc::new(f), checked: None, divider: false, submenu: false }
    }

    pub fn submenu(mut self) -> Self {
        self.submenu = true;
        self
    }

    pub fn checked(mut self, on: bool) -> Self {
        self.checked = Some(on);
        self
    }

    pub fn divider(mut self, on: bool) -> Self {
        self.divider = on;
        self
    }
}

#[derive(Clone)]
pub enum MenuContent {
    Items(Vec<MenuItem>),
    /// the video's right-click menu, drawn like youtube.com's player menu
    Player(Vec<MenuItem>),
    View(AnyView),
}

#[derive(Default)]
pub struct OpenMenu(pub Option<(Point<Pixels>, MenuContent)>);
impl Global for OpenMenu {}

/// The window a menu was opened in: the floating picture-in-picture window draws
/// its own menus, at the pointer, instead of the main window drawing them (#280).
#[derive(Default)]
pub struct MenuWindow(pub Option<AnyWindowHandle>);
impl Global for MenuWindow {}

pub fn open_menu(pos: Point<Pixels>, items: Vec<MenuItem>, window: &mut Window, cx: &mut App) {
    cx.set_global(MenuWindow(Some(window.window_handle())));
    cx.set_global(OpenMenu(Some((pos, MenuContent::Items(items)))));
    cx.refresh_windows();
}

/// Opens the video's right-click menu, styled like youtube.com's player menu.
pub fn open_player_menu(pos: Point<Pixels>, items: Vec<MenuItem>, window: &mut Window, cx: &mut App) {
    cx.set_global(MenuWindow(Some(window.window_handle())));
    cx.set_global(OpenMenu(Some((pos, MenuContent::Player(items)))));
    cx.refresh_windows();
}

/// Whether `window` draws the open menu: the one it was opened in, or the main
/// window when that isn't known.
fn menu_belongs_to(window: &Window, cx: &App) -> bool {
    match cx.try_global::<MenuWindow>().and_then(|m| m.0) {
        Some(owner) => owner == window.window_handle(),
        None => Some(window.window_handle()) != crate::ui::pip::handle(cx),
    }
}

pub enum Dialog {
    SignIn,
    /// signing in to youtube.com in a browser, so watches reach the account
    WebSignIn,
    SaveToPlaylist(VideoItem),
    TextPrompt { title: String, placeholder: String, on_submit: Arc<dyn Fn(String, &mut Window, &mut App)> },
    Confirm { title: String, body: String, confirm: String, on_confirm: Arc<dyn Fn(&mut Window, &mut App)> },
    /// a newer version is on GitHub
    Update,
    /// previous normal-mode video tabs are available at startup
    RestoreSession,
}

/// State of the TV device-code sign-in shown in the sign-in dialog.
#[derive(Default)]
pub struct LoginFlow {
    code: Option<crate::api::auth::DeviceCode>,
    error: Option<String>,
    attempt: u64,
}

/// State of the browser sign-in dialog.
#[derive(Default)]
pub struct WebLoginFlow {
    error: Option<String>,
    browser: Option<String>,
    cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    channel_ready: Arc<std::sync::atomic::AtomicBool>,
    channel_confirmed: Arc<std::sync::atomic::AtomicBool>,
    attempt: u64,
}

pub fn open_web_sign_in(cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.start_web_sign_in(cx));
    }
}

/// Connects the browser session from a cookies.txt file the user picks.
pub fn import_web_cookies(cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Use cookies".into()) });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = rx.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        let res = blocking(move || crate::api::web::import_cookies_txt(&path)).await;
        let _ = cx.update(|cx| {
            if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                app.update(cx, |a, cx| {
                    if matches!(a.dialog, Some(Dialog::WebSignIn)) {
                        if let Some(c) = a.web_login.cancel.take() {
                            c.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        a.dialog = None;
                    }
                    cx.notify();
                });
            }
            match res {
                Ok(name) => {
                    toast(cx, tf!("Connected as {0}. What you watch now shows in your YouTube history.", name));
                    super::history::refresh_current(cx, false);
                    super::notifications::sync_badge(cx, false);
                }
                Err(e) => toast(cx, crate::ui::friendly_error(&format!("{e:#}"))),
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

pub fn disconnect_web(cx: &mut App) {
    crate::api::web::disconnect();
    super::history::refresh_current(cx, false);
    super::notifications::sync_badge(cx, false);
    toast(cx, t("Browser sign-in disconnected"));
    cx.refresh_windows();
}

pub fn open_sign_in(_window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.start_sign_in(cx));
    }
}

pub fn sign_out(cx: &mut App) {
    crate::api::auth::sign_out();
    super::history::refresh_current(cx, false);
    toast(cx, t("Signed out"));
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            a.reload_page = true;
            cx.notify();
        });
    }
}

pub fn set_incognito(on: bool, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| a.set_incognito_mode(on, cx));
    }
}

/// The avatar menu, like youtube.com's.
fn open_account_menu(pos: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let acc = crate::api::auth::account().unwrap_or_default();
    let label = match &acc.handle {
        Some(h) => format!("{}  ·  {}", acc.name, h),
        None => acc.name.clone(),
    };
    let handle = acc.handle.clone();
    let items = vec![
        MenuItem::new("circle-user", label, |_, _| {}),
        MenuItem::new("users", t("Switch account"), move |window, cx| open_account_switcher(pos, window, cx)).submenu(),
        MenuItem::new("square-user", t("Your channel"), move |_, cx| {
            let Some(h) = handle.clone() else {
                toast(cx, t("Channel handle unknown"));
                return;
            };
            let url = format!("https://www.youtube.com/{}", if h.starts_with('@') { h } else { format!("@{h}") });
            cx.spawn(async move |cx| {
                let res = blocking(move || innertube::resolve_url(&url)).await;
                let _ = cx.update(|cx| match res {
                    Ok(innertube::ResolvedUrl::Channel(id)) => {
                        if let Some(w) = cx.active_window() {
                            let _ = w.update(cx, |_, window, cx| navigate(Route::Channel(id), window, cx));
                        }
                    }
                    _ => toast(cx, t("Could not open your channel")),
                });
            })
            .detach();
        }),
        MenuItem::new("history", t("History"), |window, cx| navigate(Route::History, window, cx)),
        MenuItem::new("list-video", t("Playlists"), |window, cx| navigate(Route::Library, window, cx)),
        MenuItem::new("download", t("Downloads"), |window, cx| navigate(Route::Downloads, window, cx)),
        MenuItem::new("settings", t("Settings"), |window, cx| navigate(Route::Settings, window, cx)),
        MenuItem::new("refresh-cw", t("Sync subscriptions"), |_, cx| {
            cx.spawn(async move |cx| {
                let res = blocking(crate::api::auth::sync_subscriptions).await;
                let _ = cx.update(|cx| {
                    match res {
                        Ok((0, 0)) => toast(cx, t("Subscriptions are up to date")),
                        Ok((added, 0)) => toast(cx, tf!("Added {0} subscriptions", added)),
                        Ok((added, removed)) => toast(cx, tf!("Added {0} subscriptions, removed {1} from the previous account", added, removed)),
                        Err(e) => toast(cx, crate::ui::friendly_error(&e.to_string())),
                    }
                    cx.refresh_windows();
                });
            })
            .detach();
        }),
        MenuItem::new("incognito", t("Turn on Incognito"), |_, cx| set_incognito(true, cx)),
        MenuItem::new("log-out", t("Sign out"), |_, cx| sign_out(cx)),
    ];
    open_menu(pos, items, window, cx);
}

/// youtube.com's "Switch account" page of the avatar menu: back to the menu,
/// the accounts on this device (the active one ticked), Add account, Sign out.
fn open_account_switcher(pos: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let label = |a: &crate::api::auth::Account| match &a.handle {
        Some(h) if !h.is_empty() => format!("{}  ·  {}", a.name, h),
        _ => a.name.clone(),
    };
    let mut items = vec![MenuItem::new("arrow-left", t("Accounts"), move |window, cx| open_account_menu(pos, window, cx))];
    let mut first = true;
    if let Some(current) = crate::api::auth::account() {
        items.push(MenuItem::new("check", label(&current), |_, _| {}).divider(true));
        first = false;
    }
    for (i, other) in crate::api::auth::other_accounts().iter().enumerate() {
        let item = MenuItem::new("circle-user", label(other), move |_, cx| switch_account(i, cx));
        items.push(if first { item.divider(true) } else { item });
        first = false;
    }
    items.push(MenuItem::new("user-plus", t("Add account"), |window, cx| open_sign_in(window, cx)).divider(true));
    items.push(MenuItem::new("log-out", t("Sign out"), |_, cx| sign_out(cx)));
    open_menu(pos, items, window, cx);
}

fn switch_account(index: usize, cx: &mut App) {
    let Some(acc) = crate::api::auth::switch_to(index) else { return };
    toast(cx, tf!("Switched to {0}", acc.name));
    after_account_change(cx);
}

/// What signing in does, minus the sign-in: the page, history and the local
/// subscription list follow the newly active account.
fn after_account_change(cx: &mut App) {
    super::history::refresh_current(cx, false);
    super::notifications::sync_badge(cx, false);
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            a.reload_page = true;
            cx.notify();
        });
    }
    cx.spawn(async move |cx| {
        let _ = blocking(crate::api::auth::sync_search_history).await;
        let res = blocking(crate::api::auth::sync_subscriptions).await;
        let _ = cx.update(|cx| {
            if res.is_ok() {
                store::kv_set("subs_synced_at", &crate::api::json::now().to_string());
                if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                    app.update(cx, |a, cx| {
                        a.reload_page = true;
                        cx.notify();
                    });
                }
            }
        });
    })
    .detach();
}

pub fn open_save_dialog(v: VideoItem, window: &mut Window, cx: &mut App) {
    if crate::incognito::active() {
        toast(cx, t("Turn off Incognito to save videos to playlists"));
        return;
    }
    open_dialog(Dialog::SaveToPlaylist(v), window, cx);
}

/// The signed-in account's Favorites playlist id, once its playlists have loaded.
pub fn account_favorites_id(cx: &App) -> Option<String> {
    let app = cx.try_global::<AppHandle>()?.0.upgrade()?;
    app.read(cx).yt_playlists.as_deref().and_then(account_favorites).map(|p| p.id.clone())
}

fn account_favorites(playlists: &[PlaylistItem]) -> Option<&PlaylistItem> {
    playlists.iter().find(|p| p.id.starts_with("FL")).or_else(|| {
        playlists.iter().find(|p| !p.id.is_empty() && !matches!(p.id.as_str(), "LL" | "WL") && p.title.trim().eq_ignore_ascii_case("Favorites"))
    })
}

struct FavoriteMembership {
    playlist: String,
    video: String,
    contains: Option<bool>,
    pending: bool,
    request: std::sync::Arc<()>,
}

#[cfg(test)]
mod favorite_playlist_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn account_favorites_prefers_legacy_ids_and_excludes_built_in_lists() {
        let playlist = |id: &str, title: &str| PlaylistItem { id: id.into(), title: title.into(), ..Default::default() };
        let candidates = [playlist("LL", "Favorites"), playlist("PLcustom", "Favorites"), playlist("FLlegacy", "Избранное")];
        assert_eq!(account_favorites(&candidates).unwrap().id, "FLlegacy");
        assert_eq!(account_favorites(&candidates[..2]).unwrap().id, "PLcustom");
        assert!(account_favorites(&candidates[..1]).is_none());
    }
}

pub fn open_dialog(d: Dialog, window: &mut Window, cx: &mut App) {
    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
        app.update(cx, |a, cx| {
            if defer_dialog_for_restore(a.dialog.as_ref(), &d, &mut a.deferred_update_dialog) {
                return;
            }
            a.dialog_input.update(cx, |i, cx| i.set_value("", window, cx));
            if let Dialog::TextPrompt { placeholder, .. } = &d {
                a.dialog_input.update(cx, |input, cx| input.set_placeholder(t(placeholder).to_string(), window, cx));
                let fh = a.dialog_input.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
            }
            a.dialog = Some(d);
            cx.notify();
        });
    }
}

fn defer_dialog_for_restore(active: Option<&Dialog>, requested: &Dialog, deferred_update: &mut bool) -> bool {
    if !matches!(active, Some(Dialog::RestoreSession)) {
        return false;
    }
    // Keep the startup decision visible and show any update once it is answered.
    *deferred_update |= matches!(requested, Dialog::Update);
    true
}

#[cfg(test)]
mod restore_dialog_tests {
    use super::{Dialog, defer_dialog_for_restore};

    #[test]
    fn restore_dialog_takes_precedence_over_update_dialog() {
        let mut deferred_update = false;
        assert!(!defer_dialog_for_restore(None, &Dialog::Update, &mut deferred_update));
        assert!(!deferred_update);
        assert!(defer_dialog_for_restore(Some(&Dialog::RestoreSession), &Dialog::Update, &mut deferred_update));
        assert!(deferred_update);
        assert!(defer_dialog_for_restore(Some(&Dialog::RestoreSession), &Dialog::SignIn, &mut deferred_update));
        assert!(deferred_update);
    }
}

pub fn prompt_text(title: &str, placeholder: &str, window: &mut Window, cx: &mut App, f: impl Fn(String, &mut Window, &mut App) + 'static) {
    open_dialog(
        Dialog::TextPrompt { title: title.into(), placeholder: placeholder.into(), on_submit: Arc::new(f) },
        window,
        cx,
    );
}

pub fn confirm(title: &str, body: &str, confirm: &str, window: &mut Window, cx: &mut App, f: impl Fn(&mut Window, &mut App) + 'static) {
    open_dialog(
        Dialog::Confirm { title: title.into(), body: body.into(), confirm: confirm.into(), on_confirm: Arc::new(f) },
        window,
        cx,
    );
}

// ───────────────────────── AppView ─────────────────────────

/// Why a video route is being opened. Ordinary opens respect the
/// "When opening a video" preference; explicit playback and next-video / Next /
/// Previous / playlist Play All continuation never wait on that preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlaybackIntent {
    Ordinary,
    ExplicitPlay,
    PlaylistPlay,
    /// Reopen the current media and its queue from an existing player view.
    FollowPlayer,
}

/// What an ordinary Watch route open should do under the `#159` preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OrdinaryOpenMode {
    Play,
    PausedPage,
    Placeholder,
}

/// What activating an inert Watch placeholder should do (#159).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InertActivation {
    KeepPlaceholder,
    MaterializePaused,
    MaterializeRestoredPaused,
}

/// What a back/forward Watch history entry should do under the current mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HistoryTargetAction {
    Keep,
    ConvertToPlaceholder,
    RebuildPlay,
    RebuildPaused,
    KeepInert,
    MaterializeInert(InertKind),
}

/// What an inert video placeholder represents. Both kinds are indistinguishable
/// in presentation, but Play keeps their separate semantics: #150 restored
/// descriptors use the shared ledger/clamp/replay rules, while ordinary pending
/// opens use the same resume rules as any ordinary watch navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InertKind {
    Restored,
    PendingOpen,
}

fn ordinary_open_mode(mode: store::VideoOpenMode, intent: PlaybackIntent) -> OrdinaryOpenMode {
    if intent != PlaybackIntent::Ordinary {
        return OrdinaryOpenMode::Play;
    }
    match mode {
        store::VideoOpenMode::Automatic => OrdinaryOpenMode::Play,
        store::VideoOpenMode::PausedPage => OrdinaryOpenMode::PausedPage,
        store::VideoOpenMode::Deferred => OrdinaryOpenMode::Placeholder,
    }
}

fn route_open_mode(route: &Route, mode: store::VideoOpenMode, intent: PlaybackIntent) -> OrdinaryOpenMode {
    if !matches!(route, Route::Watch { .. }) {
        return OrdinaryOpenMode::Play;
    }
    ordinary_open_mode(mode, intent)
}

fn watch_open_inert(
    route: &Route,
    mode: store::VideoOpenMode,
    session_pending: bool,
    intent: PlaybackIntent,
    key: impl FnOnce() -> String,
) -> Option<InertTab> {
    if !matches!(route, Route::Watch { .. }) || intent != PlaybackIntent::Ordinary {
        return None;
    }
    // While the restore prompt is unresolved every mode keeps the #148/#150 inert
    // guard; deferred mode keeps the placeholder after the prompt is answered too.
    if session_pending || mode == store::VideoOpenMode::Deferred {
        InertTab::pending(route, key())
    } else {
        None
    }
}

/// Whether opening a new tab starts as an inert placeholder. Shared with the
/// notification background-tab path so #157 tabs stay unbuilt until activated.
fn new_tab_pending_inert(
    route: &Route,
    mode: store::VideoOpenMode,
    session_pending: bool,
    from_notification: bool,
    key: impl FnOnce() -> String,
) -> Option<InertTab> {
    match route {
        Route::Watch { .. } if session_pending || mode == store::VideoOpenMode::Deferred => {
            InertTab::pending(route, key())
        }
        Route::Shorts(Some(_))
            if from_notification && (session_pending || mode == store::VideoOpenMode::Deferred) =>
        {
            InertTab::pending(route, key())
        }
        _ => None,
    }
}

/// Validates and sanitizes a startup watch deep link before creating its inert
/// pending placeholder. Invalid video ids are rejected and malformed playlist
/// ids are dropped from both the route and its descriptor, matching the #150
/// session-pending startup guards.
fn watch_start_inert(
    start: &Route,
    session_pending: bool,
    mode: store::VideoOpenMode,
) -> Option<(Route, InertTab)> {
    let Route::Watch { id, playlist, start: timestamp } = start else { return None };
    if !(session_pending || mode == store::VideoOpenMode::Deferred)
        || !crate::session::valid_video_id(id)
    {
        return None;
    }
    let playlist = playlist.clone().filter(|p| crate::session::valid_playlist_id(p));
    let route = Route::Watch { id: id.clone(), playlist, start: *timestamp };
    let inert = InertTab::pending(&route, "pending-start-link".into())?;
    Some((route, inert))
}

/// Activation of an inert tab materializes it only in paused-page mode, for a
/// Watch route, and only after a pending restore prompt is resolved. Automatic
/// keeps the existing restored/#150 placeholder behavior; deferred always keeps it.
fn inert_activation(
    mode: store::VideoOpenMode,
    session_pending: bool,
    route: &Route,
    kind: InertKind,
) -> InertActivation {
    if session_pending
        || mode != store::VideoOpenMode::PausedPage
        || !matches!(route, Route::Watch { .. })
    {
        return InertActivation::KeepPlaceholder;
    }
    match kind {
        InertKind::Restored => InertActivation::MaterializeRestoredPaused,
        InertKind::PendingOpen => InertActivation::MaterializePaused,
    }
}

/// Whether activating/reloading a Watch tab should prepare the page paused.
/// Saved displaced/evicted pause intent wins; otherwise only a first activation
/// (missing page/unbuilt tab) or a stale rebuild in paused-page mode prepares paused.
fn activation_prepares_paused(
    mode: store::VideoOpenMode,
    route: &Route,
    saved_paused: Option<bool>,
    rebuilding: bool,
    missing_page: bool,
) -> bool {
    if !matches!(route, Route::Watch { .. }) {
        return false;
    }
    if let Some(paused) = saved_paused {
        return paused;
    }
    mode == store::VideoOpenMode::PausedPage && (rebuilding || missing_page)
}

fn history_entry_action(
    route: &Route,
    inert: Option<InertKind>,
    entry_had_inert: bool,
    cur_playing_matches: bool,
    mode: store::VideoOpenMode,
    session_pending: bool,
) -> HistoryTargetAction {
    let invalid_inert = entry_had_inert && inert.is_none();
    if let Some(kind) = inert {
        if !session_pending && mode == store::VideoOpenMode::PausedPage && matches!(route, Route::Watch { .. }) {
            return HistoryTargetAction::MaterializeInert(kind);
        }
        return HistoryTargetAction::KeepInert;
    }
    if matches!(route, Route::Watch { .. }) && (!cur_playing_matches || invalid_inert) {
        if session_pending || mode == store::VideoOpenMode::Deferred {
            return HistoryTargetAction::ConvertToPlaceholder;
        }
        return match mode {
            store::VideoOpenMode::Automatic => HistoryTargetAction::RebuildPlay,
            store::VideoOpenMode::PausedPage => HistoryTargetAction::RebuildPaused,
            store::VideoOpenMode::Deferred => HistoryTargetAction::ConvertToPlaceholder,
        };
    }
    if invalid_inert {
        HistoryTargetAction::RebuildPlay
    } else {
        HistoryTargetAction::Keep
    }
}

/// Explicit Play on a placeholder whose video is already loaded in the shared
/// engine must release/restart it even when the ID matches another tab's page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SameVideoPlayAction {
    KeepPlaying,
    Unpause,
    Restart,
}

fn same_video_play_action(eof: bool, has_error: bool, paused: bool) -> SameVideoPlayAction {
    if eof || has_error {
        SameVideoPlayAction::Restart
    } else if paused {
        SameVideoPlayAction::Unpause
    } else {
        SameVideoPlayAction::KeepPlaying
    }
}

fn next_pending_key(counter: &mut u64) -> String {
    let key = format!("pending-{}", *counter);
    *counter = (*counter).wrapping_add(1);
    key
}

/// Whether a watched video's natural end should continue to the next video.
/// Continuation is an explicit playback command and never waits on play-on-open.
pub(crate) fn ended_continuation_intent(autoplay_next: bool, has_next: bool) -> Option<PlaybackIntent> {
    (autoplay_next && has_next).then_some(PlaybackIntent::ExplicitPlay)
}

fn validated_inert_play(inert: &InertTab, key: &str, active_route: &Route) -> Option<(InertKind, Route)> {
    inert.accepts_play(key, active_route).then(|| (inert.kind, inert.route()))
}

/// Inert descriptor for a restored, pinned, or ordinary pending video tab. No
/// WatchPage, player engine, stream resolution, or media fetch exists until the
/// shared explicit Play path.
#[derive(Clone)]
pub(crate) struct InertTab {
    pub key: String,
    pub video_id: String,
    pub playlist: Option<String>,
    pub playlist_title: Option<String>,
    pub title: Option<String>,
    pub replay: bool,
    /// Launch timestamp for an ordinary pending open (restored descriptors use
    /// the ledger and intentionally carry no raw start).
    pub start: Option<f64>,
    pub kind: InertKind,
    short: bool,
}

impl InertTab {
    fn from_session(tab: &crate::session::SessionTab) -> Self {
        let action = crate::session::restore_action(
            store::ledger_position(&tab.video_id),
            store::restored_duration_hint(&tab.video_id),
            false,
        );
        Self {
            key: tab.key.clone(),
            video_id: tab.video_id.clone(),
            playlist: tab.playlist.clone(),
            playlist_title: tab.playlist_title.clone(),
            title: tab.title.clone(),
            replay: matches!(action, crate::session::RestoreAction::ReplayAtEnd(_)),
            start: None,
            kind: InertKind::Restored,
            short: false,
        }
    }

    fn pending(route: &Route, key: String) -> Option<Self> {
        let (id, playlist, start, short) = match route {
            Route::Watch { id, playlist, start } => (id, playlist.clone(), *start, false),
            Route::Shorts(Some(id)) => (id, None, None, true),
            _ => return None,
        };
        Some(Self {
            key,
            video_id: id.clone(),
            playlist,
            playlist_title: None,
            title: known_title(id),
            replay: false,
            start,
            kind: InertKind::PendingOpen,
            short,
        })
    }

    fn route(&self) -> Route {
        if self.short {
            return Route::Shorts(Some(self.video_id.clone()));
        }
        Route::Watch {
            id: self.video_id.clone(),
            playlist: self.playlist.clone(),
            start: if self.kind == InertKind::PendingOpen { self.start } else { None },
        }
    }

    fn accepts_play(&self, key: &str, active_route: &Route) -> bool {
        self.key == key && self.route() == *active_route
    }

    fn display_title(&self) -> String {
        self.title.clone().or_else(|| known_title(&self.video_id)).unwrap_or_else(|| t("Video").into())
    }
}

/// Restored descriptor launch state shared by explicit Play and paused-page
/// materialization: ledger position, duration clamp and near-end Replay flag.
fn restored_launch(inert: &InertTab) -> (VideoItem, Option<f64>, bool) {
    let duration_hint = store::restored_duration_hint(&inert.video_id);
    let action = crate::session::restore_action(store::ledger_position(&inert.video_id), duration_hint, false);
    let (start, replay_at_end) = match action {
        crate::session::RestoreAction::Start => (Some(0.0), false),
        crate::session::RestoreAction::Seek(t) => (Some(t), false),
        crate::session::RestoreAction::ReplayAtEnd(t) => (Some(t), true),
    };
    let video = VideoItem {
        id: inert.video_id.clone(),
        title: inert.display_title(),
        thumbnail: innertube::default_thumb(&inert.video_id),
        duration_secs: duration_hint.map(|d| d.ceil() as u64),
        ..Default::default()
    };
    (video, start, replay_at_end)
}

/// A page in a tab's back/forward history, including whether it was an inert
/// pending/restored placeholder so returning to it never infers pending state
/// from the player or starts a video unexpectedly.
#[derive(Clone)]
struct HistoryEntry {
    route: Route,
    page: AnyView,
    inert: Option<InertTab>,
}

fn validate_history_inert(inert: Option<InertTab>, route: &Route) -> Option<InertTab> {
    inert.filter(|i| i.route() == *route)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestoredPlaybackPlayer {
    Shared,
    ActiveTab,
}

/// Shared playback keeps using the one global player; independent playback must
/// activate the active tab's own player before an explicit Play launch.
fn restored_playback_player(independent_tab_playback: bool) -> RestoredPlaybackPlayer {
    if independent_tab_playback { RestoredPlaybackPlayer::ActiveTab } else { RestoredPlaybackPlayer::Shared }
}

#[derive(Debug, PartialEq, Eq)]
enum StartupSessionRestore {
    Prompt,
    Automatic,
}

fn startup_session_restore(has_pending: bool, incognito: bool, always_restore: bool) -> Option<StartupSessionRestore> {
    (has_pending && !incognito).then_some(if always_restore {
        StartupSessionRestore::Automatic
    } else {
        StartupSessionRestore::Prompt
    })
}

#[derive(Clone, Debug, PartialEq)]
struct TabPlayback {
    id: String,
    queue: Vec<crate::api::types::VideoItem>,
    queue_pos: Option<usize>,
    /// Known position, including explicit zero. `None` keeps the tab's route
    /// timestamp or restored ledger position policy on reactivation.
    time: Option<f64>,
    paused: bool,
    /// Still an unplayed prepared paused page: side effects stay dormant until
    /// explicit Play. False for an ordinary already-played paused tab.
    prepared_paused: bool,
    /// Restored descriptor launch policy (raw clamp offset and near-end Replay).
    restored: Option<RestoredLaunchPolicy>,
}

/// What a displaced shared-engine tab must restore when it is shown again.
#[derive(Clone, Debug, PartialEq)]
struct DisplacedRestore {
    queue: Vec<crate::api::types::VideoItem>,
    queue_pos: Option<usize>,
    /// Raw position including zero; passed explicitly so near-start resume
    /// filtering is not reapplied. `None` leaves the route timestamp/ledger alone.
    start: Option<f64>,
    paused: bool,
    prepared_paused: bool,
    restored: Option<RestoredLaunchPolicy>,
}

impl DisplacedRestore {
    fn resume(&self) -> watch::WatchResume {
        watch::WatchResume { prepared_paused: self.prepared_paused, restored: self.restored.clone() }
    }
}

/// Whether a shared-mode destination Watch tab matching the loaded video ID is
/// still owned by a different tab and must restore its own saved state.
fn shared_same_video_owner_changed(
    independent_tab_playback: bool,
    playing_matches: bool,
    shared_load_owner: Option<u64>,
    destination_tab_id: u64,
) -> bool {
    !independent_tab_playback && playing_matches && shared_load_owner != Some(destination_tab_id)
}

fn tab_playback_from_player(pl: &Player, video: &VideoItem) -> TabPlayback {
    TabPlayback {
        id: video.id.clone(),
        queue: pl.queue.clone(),
        queue_pos: pl.queue_pos,
        time: pl.tab_playback_position(),
        paused: pl.paused,
        prepared_paused: pl.tab_prepared_paused(),
        restored: pl.tab_restored_policy(),
    }
}

fn displaced_tab_restore(route: &Route, playback: Option<&TabPlayback>) -> Option<DisplacedRestore> {
    let (Route::Watch { id, .. }, Some(pb)) = (route, playback) else { return None };
    if *id != pb.id {
        return None;
    }
    Some(DisplacedRestore {
        queue: pb.queue.clone(),
        queue_pos: pb.queue_pos,
        start: pb.time.map(|time| time.max(0.0)),
        paused: pb.paused,
        prepared_paused: pb.prepared_paused,
        restored: pb.restored.clone(),
    })
}

/// Applies a displaced tab's saved position to its route. A known raw zero/deep
/// position overrides the route timestamp; an unknown position preserves it.
fn apply_displaced_start(route: &mut Route, restore: &DisplacedRestore) {
    if let (Route::Watch { start, .. }, Some(saved)) = (route, restore.start) {
        *start = Some(saved);
    }
}

/// Whether leaving a watch page for an inert pending destination must stop the
/// outgoing shared load that a normal destination would have replaced. Intentional
/// PiP, music mode, explicit mini-player and independent background tabs stay.
#[allow(clippy::too_many_arguments)]
fn stops_outgoing_for_pending(
    old_route: &Route,
    old_was_inert: bool,
    destination_pending: bool,
    keep_playing: bool,
    active_player_matches_old: bool,
    explicit_miniplayer: bool,
    pip: bool,
    music: bool,
    preserve_background_tab: bool,
) -> bool {
    !keep_playing
        && destination_pending
        && !old_was_inert
        && matches!(old_route, Route::Watch { .. })
        && active_player_matches_old
        && !explicit_miniplayer
        && !pip
        && !music
        && !preserve_background_tab
}

/// A tab that isn't the one shown. The shown tab lives in AppView's own
/// route/page/history fields; switching swaps them with one of these.
#[derive(Clone)]
struct Tab {
    id: u64,
    /// Stable across snapshots/restores so duplicate video IDs stay distinguishable.
    session_key: String,
    route: Route,
    /// built the first time the tab is shown, so a video opened in the
    /// background doesn't start playing on its own
    page: Option<AnyView>,
    history: Vec<HistoryEntry>,
    forward: Vec<HistoryEntry>,
    /// the queue and position of the video this tab was playing when it was
    /// left, so coming back resumes it with its queue (one player is shared)
    playback: Option<TabPlayback>,
    pinned: bool,
    player: Option<Entity<Player>>,
    inert: Option<InertTab>,
    last_active: std::time::Instant,
}

impl Tab {
    fn new(id: u64, route: Route, pinned: bool) -> Self {
        Self {
            id,
            session_key: format!("tab-{id}"),
            route, pinned,
            page: None,
            history: Vec::new(),
            forward: Vec::new(),
            playback: None,
            player: None,
            inert: None,
            last_active: std::time::Instant::now(),
        }
    }

    fn restored(id: u64, tab: &crate::session::SessionTab) -> Self {
        let inert = InertTab::from_session(tab);
        let route = inert.route();
        Self {
            id,
            session_key: tab.key.clone(),
            route,
            pinned: tab.pinned,
            page: None,
            history: Vec::new(),
            forward: Vec::new(),
            playback: None,
            player: None,
            inert: Some(inert),
            last_active: std::time::Instant::now(),
        }
    }

    fn is_pinned_video_route(route: &Route) -> Option<crate::session::SessionTab> {
        let Route::Watch { id, playlist, .. } = route else { return None };
        if !crate::session::valid_video_id(id) {
            return None;
        }
        Some(crate::session::SessionTab {
            key: format!("pin-{id}"),
            video_id: id.clone(),
            playlist: playlist.clone().filter(|p| crate::session::valid_playlist_id(p)),
            playlist_title: None,
            title: known_title(id),
            pinned: true,
        })
    }
}

/// At most this many tabs (descriptors stay lightweight); background playback
/// engines are bounded separately by MAX_BACKGROUND_PLAYERS.
const MAX_TABS: usize = 64;
const MAX_BACKGROUND_PLAYERS: usize = 2;

#[cfg(test)]
mod watch_queue_navigation_tests {
    use super::{AppView, Route, navigate_external_link, navigate_playlist_playing, route_from_link};
    use crate::api::types::VideoItem;
    use crate::player::controller::{Player, player};
    use crate::store;
    use crate::ui::{Pal, pages::watch};
    use gpui_kit::{App, AppContext, Entity, TestAppContext, Window};
    use std::time::Duration;

    fn test_app(window: &mut Window, cx: &mut App) -> Entity<AppView> {
        gpui_kit::init(cx);
        crate::player::preview::init(cx);
        crate::player::controller::init(cx);
        cx.set_global(Pal::new(true, store::settings_snapshot().accent));
        cx.set_global(watch::SkipWatchDetails);
        cx.new(|cx| {
            let mut app = AppView::new_at_route(Route::LocalPlaylist(0), window, cx);
            app.session_writes_allowed = false;
            app
        })
    }

    fn video(id: &str) -> VideoItem {
        VideoItem { id: id.into(), ..Default::default() }
    }

    fn shuffle(ids: &[&str], window: &mut Window, cx: &mut App) -> (Entity<Player>, Route) {
        let playback = player(cx);
        playback.update(cx, |p, cx| {
            p.disable_engine_for_test();
            p.set_playlist_queue(ids.iter().map(|id| video(id)).collect(), 0, None, false, true, cx);
            p.play_paused(video(ids[0]), None, cx);
        });
        let route = Route::Watch { id: ids[0].into(), playlist: None, start: None };
        navigate_playlist_playing(route.clone(), window, cx);
        assert!(!playback.read(cx).paused);
        (playback, route)
    }

    #[gpui_kit::test]
    fn activating_an_advanced_background_watch_follows_its_live_shuffle(cx: &mut TestAppContext) {
        cx.add_empty_window().update(|window, cx| {
            let app = test_app(window, cx);
            let (background, first_route) = shuffle(&["background-a", "background-b", "background-c"], window, cx);
            let tab = app.update(cx, |app, cx| {
                let tab = app.active_tab;
                app.independent_tab_playback = true;
                app.tabs[tab].player = Some(background.clone());
                app.new_tab(Route::LocalPlaylist(1), true, window, cx);
                assert_ne!(player(cx), background);
                tab
            });
            background.update(cx, |p, cx| p.play_queue_index(1, cx));
            assert!(!background.read(cx).paused);
            assert_eq!(app.read(cx).tabs[tab].route, first_route);

            app.update(cx, |app, cx| {
                app.switch_tab_with_mode(tab, store::VideoOpenMode::PausedPage, window, cx);
            });

            let app = app.read(cx);
            assert_eq!(app.route, Route::Watch { id: "background-b".into(), playlist: None, start: None });
            assert_eq!(player(cx), background);
            let p = background.read(cx);
            assert!(p.owns_watch_page(app.page.entity_id()));
            assert_eq!(p.queue_pos, Some(1));
            assert_eq!(p.queue.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["background-a", "background-b", "background-c"]);
            assert!(!p.paused);
            assert!(!p.tab_prepared_paused());
        });
    }

    #[gpui_kit::test]
    fn an_identical_running_instance_link_detaches_the_shuffle_and_its_armed_skip(cx: &mut TestAppContext) {
        const FIRST: &str = "queueTest01";
        const LINK: &str = "https://youtu.be/queueTest01";
        let cx = cx.add_empty_window();
        let (app, playback, route) = cx.update(|window, cx| {
            let app = test_app(window, cx);
            let (playback, route) = shuffle(&[FIRST, "queueTest02"], window, cx);
            assert_eq!(app.read(cx).route, route_from_link(LINK).unwrap());
            playback.update(cx, |p, cx| p.mark_unavailable_for_test(cx));
            (app, playback, route)
        });

        cx.background_executor.advance_clock(Duration::from_secs(2));
        cx.update(|window, cx| {
            assert_eq!(playback.read(cx).queue_pos, Some(0));
            let page = app.read(cx).page.entity_id();
            navigate_external_link(LINK, window, cx);
            assert_eq!(app.read(cx).route, route);
            assert_eq!(app.read(cx).page.entity_id(), page);
            let p = playback.read(cx);
            assert!(p.queue.is_empty());
            assert!(!p.paused);
        });

        cx.background_executor.advance_clock(Duration::from_secs(3));
        cx.update(|_, cx| {
            let p = playback.read(cx);
            assert_eq!(p.video.as_ref().map(|v| v.id.as_str()), Some(FIRST));
            assert_eq!(p.queue_pos, None);
            assert!(p.error.is_some());
        });
    }
}

#[cfg(all(test, windows))]
mod tab_playback_smoke {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    async fn wait_for_playback(playback: &Entity<Player>, at: f64, cx: &mut AsyncApp) -> anyhow::Result<()> {
        for _ in 0..100 {
            let position = cx.update(|cx| playback.read(cx).time);
            if position > at { return Ok(()); }
            cx.background_executor().timer(Duration::from_millis(150)).await;
        }
        anyhow::bail!("The test video did not reach {at}s");
    }

    fn video_off(playback: &Entity<Player>, cx: &App) -> bool {
        playback.read(cx).mpv().and_then(|p| p.get_string("vid")).as_deref() == Some("no")
    }

    #[::core::prelude::v1::test]
    #[ignore = "starts native windows and plays public YouTube videos"]
    fn tabs_keep_playing_and_pip_stays_with_its_tab() {
        assert!(std::env::var_os("STREAMTUBE_DATA_DIR").is_some(), "use a dedicated test profile");
        crate::store::init();
        crate::store::update_settings(|s| {
            s.independent_tab_playback = true;
            s.start_page = "history".into();
            s.volume = 0.;
            s.sponsorblock = false;
            s.check_updates = false;
            s.default_quality = 360;
        });
        let result = Rc::new(RefCell::new(Err(anyhow::anyhow!("test did not finish"))));
        let finished = result.clone();
        gpui_kit::application().with_assets(crate::assets::Assets).run(move |cx| {
            gpui_kit::init(cx);
            crate::ui::apply_theme(None, cx);
            crate::player::preview::init(cx);
            crate::player::controller::init(cx);
            let (window, app) = gpui_kit::open_window(WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(-10000.), px(-10000.)), size(px(720.), px(480.))))),
                show: true, focus: false, ..Default::default()
            }, cx, |window, cx| cx.new(|cx| AppView::new(window, cx))).unwrap();
            let watch = |id: &str| Route::Watch { id: id.to_owned(), playlist: None, start: Some(0.) };
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(watch("dQw4w9WgXcQ"), w, cx))).unwrap();
            let first = player(cx);
            cx.spawn(async move |cx| {
                let result = async {
                    wait_for_playback(&first, 0.5, cx).await?;
                    let (first_time, second) = cx.update(|cx| {
                        let first_time = first.read(cx).time;
                        window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.new_tab(watch("9bZkp7q19f0"), true, w, cx))).unwrap();
                        (first_time, player(cx))
                    });
                    wait_for_playback(&second, 0.5, cx).await?;
                    wait_for_playback(&first, first_time + 0.5, cx).await?;
                    cx.update(|cx| {
                        anyhow::ensure!(first != second, "tabs reused one player");
                        anyhow::ensure!(!video_off(&first, cx), "the background tab lost its picture at once (#707)");
                        Ok(())
                    })?;
                    // The picture is dropped once the tab has been in the background for a minute.
                    let mut dropped = false;
                    for _ in 0..75 {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        dropped = cx.update(|cx| video_off(&first, cx));
                        if dropped { break; }
                    }
                    anyhow::ensure!(dropped, "background player still decodes video");
                    cx.update(|cx| anyhow::Result::<()>::Ok({
                        window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.switch_tab(0, w, cx)))?;
                        crate::ui::pip::open(cx);
                        window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.switch_tab(1, w, cx)))?;
                        anyhow::ensure!(crate::ui::pip::owner(cx).as_ref() == Some(&first), "PiP switched to the active tab");
                        window.update(cx, |_, w, cx| app.update(cx, |app, cx| {
                            app.new_tab(watch("dQw4w9WgXcQ"), true, w, cx);
                            app.new_tab(watch("9bZkp7q19f0"), true, w, cx);
                        }))?;
                        let engines = tab_players(cx).iter().filter(|p| p.read(cx).has_engine()).count();
                        anyhow::ensure!(engines == 3, "expected three live players, got {engines}");
                        anyhow::ensure!(!second.read(cx).has_engine(), "old background player was not released");
                    }))?;
                    Ok(())
                }.await;
                let _ = cx.update(|cx| { *finished.borrow_mut() = result; cx.quit(); });
            }).detach();
        });
        result.borrow_mut().as_mut().unwrap();
    }
}

#[cfg(all(test, windows))]
mod watch_page_live {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    /// Opens the app off screen with a test profile, runs `body`, and returns its result.
    pub(super) fn run_app(size: Size<Pixels>, setup: impl FnOnce(&mut store::Settings), body: impl AsyncFnOnce(AnyWindowHandle, Entity<AppView>, &mut AsyncApp) -> anyhow::Result<()> + 'static) {
        assert!(std::env::var_os("STREAMTUBE_DATA_DIR").is_some(), "use a dedicated test profile");
        crate::store::init();
        crate::store::update_settings(|s| {
            s.volume = 0.;
            s.sponsorblock = false;
            s.check_updates = false;
            s.default_quality = 360;
            setup(s);
        });
        let result = Rc::new(RefCell::new(Err(anyhow::anyhow!("test did not finish"))));
        let finished = result.clone();
        gpui_kit::application().with_assets(crate::assets::Assets).run(move |cx| {
            gpui_kit::init(cx);
            crate::ui::apply_theme(None, cx);
            crate::player::preview::init(cx);
            crate::player::controller::init(cx);
            let (window, app) = gpui_kit::open_window(WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(-10000.), px(-10000.)), size))),
                show: true, focus: false, ..Default::default()
            }, cx, |window, cx| cx.new(|cx| AppView::new(window, cx))).unwrap();
            cx.spawn(async move |cx| {
                let r = body(window, app, cx).await;
                let _ = cx.update(|cx| { *finished.borrow_mut() = r; cx.quit(); });
            }).detach();
        });
        result.borrow_mut().as_mut().unwrap();
    }

    /// #586: a window minimized long enough to stop decoding keeps its last picture,
    /// and video comes back when it is restored.
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and plays a public YouTube video"]
    fn a_restored_window_shows_its_last_picture_while_video_resumes() {
        run_app(size(px(1280.), px(800.)), |s| s.background_play = true, async move |window, app, cx| {
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: None, start: Some(5.) }, w, cx)))?;
            let p = cx.update(|cx| player(cx));
            let mut frames = false;
            for _ in 0..150 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                if cx.update(|cx| p.read(cx).has_frame() && p.read(cx).time > 6.) { frames = true; break; }
            }
            anyhow::ensure!(frames, "no picture before minimizing");
            cx.update(|cx| p.update(cx, |p, cx| p.hide_window_now(true, cx)));
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let (vid, kept, t0) = cx.update(|cx| (p.read(cx).mpv().and_then(|m| m.get_string("vid")), p.read(cx).has_frame(), p.read(cx).time));
            anyhow::ensure!(vid.as_deref() == Some("no"), "video decoding did not stop while hidden: vid={vid:?}");
            anyhow::ensure!(kept, "the last picture was dropped while hidden");
            let before = cx.update(|cx| p.read(cx).mpv().map(|m| m.presented_frames()).unwrap_or(0));
            cx.update(|cx| p.update(cx, |p, cx| p.hide_window_now(false, cx)));
            anyhow::ensure!(cx.update(|cx| p.read(cx).has_frame()), "no picture to show right after restoring");
            for _ in 0..100 {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let (now, time) = cx.update(|cx| (p.read(cx).mpv().map(|m| m.presented_frames()).unwrap_or(0), p.read(cx).time));
                if now > before + 5 && time > t0 {
                    eprintln!("video back after restore: {} new frames", now - before);
                    return Ok(());
                }
            }
            anyhow::bail!("video did not come back after restoring")
        });
    }

    fn expand_from_another_tab(independent: bool) {
        run_app(size(px(1280.), px(800.)), move |s| s.independent_tab_playback = independent, async move |window, app, cx| {
            let watch = Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: None, start: Some(5.) };
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(watch.clone(), w, cx)))?;
            let p = cx.update(|cx| player(cx));
            for _ in 0..100 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                if cx.update(|cx| p.read(cx).time > 5.5) { break; }
            }
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.new_tab(Route::Home, true, w, cx)))?;
            cx.background_executor().timer(Duration::from_millis(500)).await;
            // the mini player's expand
            window.update(cx, |_, w, cx| super::return_to_player_tab(watch.clone(), &p, w, cx))?;
            cx.background_executor().timer(Duration::from_millis(300)).await;
            cx.update(|cx| {
                let a = app.read(cx);
                anyhow::ensure!(a.tabs.len() == 2, "expected two tabs, got {}", a.tabs.len());
                anyhow::ensure!(a.active_tab == 0, "did not go back to the video's tab (active {})", a.active_tab);
                anyhow::ensure!(matches!(&a.route, Route::Watch { id, .. } if id == "dQw4w9WgXcQ"), "the video's tab shows {:?}", a.route);
                anyhow::ensure!(a.tabs[1].route == Route::Home, "the other tab was overwritten with {:?}", a.tabs[1].route);
                Ok(())
            })
        });
    }

    /// #584: expanding the mini player goes back to the tab that plays it.
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and plays a public YouTube video"]
    fn expanding_the_mini_player_returns_to_its_tab() {
        expand_from_another_tab(false);
    }

    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and plays a public YouTube video"]
    fn expanding_the_mini_player_returns_to_its_tab_with_independent_playback() {
        expand_from_another_tab(true);
    }

    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and plays a public YouTube video"]
    fn scrolling_past_the_video_shows_the_mini_player() {
        use crate::ui::slot::{MiniSlot, dismiss_scroll_mini, scroll_mini};
        run_app(size(px(1280.), px(800.)), |s| { s.auto_pip = false; s.scroll_mini_player = true; }, async move |window, app, cx| {
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: None, start: Some(5.) }, w, cx)))?;
            let p = cx.update(|cx| player(cx));
            for _ in 0..100 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                if cx.update(|cx| p.read(cx).time > 5.5) { break; }
            }
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let scroll = async |y: f32, cx: &mut AsyncApp| {
                cx.update(|cx| {
                    let page = app.read(cx).page.clone().downcast::<crate::ui::pages::watch::WatchPage>().unwrap();
                    page.update(cx, |page, cx| { page.scroll_to(px(-y)); cx.notify(); });
                });
                cx.background_executor().timer(Duration::from_millis(600)).await;
                cx.update(|cx| scroll_mini(cx))
            };
            anyhow::ensure!(!scroll(0., cx).await, "shown at the top");
            anyhow::ensure!(!scroll(100., cx).await, "shown while the video is still partly visible");
            anyhow::ensure!(scroll(900., cx).await, "not shown after scrolling past the video");
            anyhow::ensure!(cx.update(|cx| cx.global::<MiniSlot>().0.get()).is_some(), "the mini player was not drawn");
            // expand: scrolls back up instead of reloading the page
            window.update(cx, |_, w, cx| super::return_to_player_tab(Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: None, start: None }, &p, w, cx))?;
            cx.background_executor().timer(Duration::from_millis(600)).await;
            anyhow::ensure!(!cx.update(|cx| scroll_mini(cx)), "expand did not scroll back to the video");
            // close: hidden, still playing, back after the video has been seen again
            anyhow::ensure!(scroll(900., cx).await, "not shown the second time");
            anyhow::ensure!(cx.update(|cx| dismiss_scroll_mini(cx)), "close did nothing");
            anyhow::ensure!(!scroll(950., cx).await, "came back while still scrolled down");
            anyhow::ensure!(cx.update(|cx| !p.read(cx).paused && p.read(cx).video.is_some()), "closing stopped the video");
            anyhow::ensure!(!scroll(0., cx).await);
            anyhow::ensure!(scroll(900., cx).await, "did not come back after closing");
            cx.update(|_| store::update_settings(|s| s.scroll_mini_player = false));
            anyhow::ensure!(!scroll(950., cx).await, "shown with the setting off");
            Ok(())
        });
    }

    fn history_count() -> i64 {
        store::db().lock().query_row("SELECT COUNT(*) FROM history", [], |r| r.get(0)).unwrap_or(-1)
    }

    /// #503: confirming "Clear all watch history" (its action refreshes every page)
    /// clears it without closing the app.
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window"]
    fn clearing_the_watch_history_from_its_dialog_keeps_the_app_running() {
        run_app(size(px(1280.), px(800.)), |_| {}, async move |window, app, cx| {
            store::history_add(&crate::api::types::VideoItem { id: "dQw4w9WgXcQ".into(), title: "test".into(), ..Default::default() });
            anyhow::ensure!(history_count() > 0, "could not add a history entry");
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::History, w, cx)))?;
            cx.background_executor().timer(Duration::from_millis(300)).await;
            window.update(cx, |_, w, cx| {
                super::confirm("Clear watch history?", "", "Clear", w, cx, |_, cx| {
                    store::history_clear();
                    super::refresh_all_pages(cx);
                })
            })?;
            // the button, inside the app view's update, as a click runs it
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.confirm_dialog(w, cx)))?;
            cx.background_executor().timer(Duration::from_millis(300)).await;
            anyhow::ensure!(history_count() == 0, "the watch history is still there");
            Ok(())
        });
    }

    #[cfg(windows)]
    fn hwnd_state(window: &Window) -> Option<(bool, bool)> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn IsWindowVisible(hwnd: isize) -> i32;
            fn IsIconic(hwnd: isize) -> i32;
        }
        let RawWindowHandle::Win32(h) = HasWindowHandle::window_handle(window).ok()?.as_raw() else { return None };
        let hwnd = h.hwnd.get();
        Some(unsafe { (IsWindowVisible(hwnd) != 0, IsIconic(hwnd) != 0) })
    }

    /// #308: the picture-in-picture window stays on screen when the main window is
    /// minimized (as automatic picture-in-picture expects).
    #[::core::prelude::v1::test]
    #[ignore = "starts native windows and plays a public YouTube video"]
    fn picture_in_picture_stays_when_the_main_window_is_minimized() {
        run_app(size(px(1280.), px(800.)), |s| { s.background_play = true; s.auto_pip = false; }, async move |window, app, cx| {
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: None, start: Some(5.) }, w, cx)))?;
            let p = cx.update(|cx| player(cx));
            for _ in 0..100 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                if cx.update(|cx| p.read(cx).time > 5.5) { break; }
            }
            cx.update(|cx| crate::ui::pip::open(cx));
            cx.background_executor().timer(Duration::from_millis(800)).await;
            let pip = cx.update(|cx| crate::ui::pip::handle(cx)).ok_or_else(|| anyhow::anyhow!("no picture-in-picture window"))?;
            window.update(cx, |_, w, _| w.minimize_window())?;
            cx.background_executor().timer(Duration::from_millis(1200)).await;
            let main = window.update(cx, |_, w, _| hwnd_state(w))?;
            let state = pip.update(cx, |_, w, _| hwnd_state(w))?;
            eprintln!("main (visible, minimized) {main:?}, picture-in-picture {state:?}");
            anyhow::ensure!(main.is_some_and(|m| m.1), "the main window did not minimize");
            anyhow::ensure!(state == Some((true, false)), "picture-in-picture went away with the main window: {state:?}");
            Ok(())
        });
    }

    /// #574: a very long query stays inside the search box: the window's buttons
    /// keep their place at the right edge.
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window"]
    fn a_long_search_query_stays_inside_the_search_box() {
        run_app(size(px(1100.), px(700.)), |_| {}, async move |window, app, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let close_right = |cx: &mut AsyncApp| -> anyhow::Result<(Pixels, Pixels)> {
                window.update(cx, |_, w, _| w.refresh())?;
                let viewport = window.update(cx, |_, w, _| w.viewport_size())?;
                let close = CONTROL_RECTS.with(|r| {
                    let r = r.borrow();
                    r.0.iter().chain(r.1.iter()).filter(|(a, _)| *a == WindowControlArea::Close).map(|(_, b)| b.right()).fold(px(0.), |a, b| a.max(b))
                });
                Ok((close, viewport.width))
            };
            let (before, width) = close_right(cx)?;
            let long = "a very long search query that keeps going ".repeat(12);
            window.update(cx, |_, w, cx| app.update(cx, |a, cx| a.search.update(cx, |s, cx| s.set_value(long.clone(), w, cx))))?;
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let (after, _) = close_right(cx)?;
            eprintln!("close button right edge: {before:?} -> {after:?} (window {width:?})");
            anyhow::ensure!(before > px(0.), "no close button found");
            anyhow::ensure!(after <= width + px(1.) && (after - before).abs() < px(1.), "the long query pushed the window buttons from {before:?} to {after:?}");
            Ok(())
        });
    }

    /// #310: at 2x the sound keeps playing (audio track on, not muted, its clock moving).
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and plays a public YouTube video"]
    fn sound_keeps_playing_at_double_speed() {
        run_app(size(px(1280.), px(800.)), |s| s.volume = 40., async move |window, app, cx| {
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: None, start: Some(20.) }, w, cx)))?;
            let p = cx.update(|cx| player(cx));
            for _ in 0..100 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                if cx.update(|cx| p.read(cx).time > 20.5) { break; }
            }
            cx.update(|cx| p.update(cx, |p, _| p.set_speed(2.0)));
            let audio = |cx: &mut AsyncApp| cx.update(|cx| p.read(cx).mpv().map(|m| (m.get_string("aid"), m.get_string("mute"), m.get_f64("audio-pts"), m.get_f64("speed"), m.get_string("current-ao"))));
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            let a = audio(cx).ok_or_else(|| anyhow::anyhow!("no player"))?;
            cx.background_executor().timer(Duration::from_millis(2000)).await;
            let b = audio(cx).ok_or_else(|| anyhow::anyhow!("no player"))?;
            eprintln!("at 2x: {a:?} -> {b:?}");
            anyhow::ensure!(b.3 == Some(2.0), "speed is {:?}", b.3);
            anyhow::ensure!(b.0.as_deref().is_some_and(|aid| aid != "no"), "the audio track was turned off: {:?}", b.0);
            anyhow::ensure!(b.1.as_deref() == Some("no"), "muted at 2x");
            let moved = b.2.zip(a.2).map(|(b, a)| b - a).unwrap_or(0.);
            anyhow::ensure!(moved > 3.0, "the audio clock moved {moved:.2}s in 2s at 2x");
            Ok(())
        });
    }

    /// #505: in one column the comments fold into a card, so scrolling down loads
    /// more of Up Next instead of more comments.
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and opens a public YouTube video"]
    fn a_narrow_watch_page_keeps_up_next_above_the_comments() {
        run_app(size(px(760.), px(800.)), |_| {}, async move |window, app, cx| {
            // the profile may restore a bigger window: make it one column
            window.update(cx, |_, w, _| w.resize(size(px(760.), px(800.))))?;
            cx.background_executor().timer(Duration::from_millis(400)).await;
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::Watch { id: "dQw4w9WgXcQ".into(), playlist: None, start: None }, w, cx)))?;
            let page = |cx: &mut AsyncApp| cx.update(|cx| app.read(cx).page.clone().downcast::<crate::ui::pages::watch::WatchPage>().ok());
            let mut first = None;
            for _ in 0..150 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                let Some(pg) = page(cx) else { continue };
                let st = cx.update(|cx| pg.read(cx).narrow_state());
                if st.2 > 0 && st.3 > 0 { first = Some(st); break; }
            }
            let (narrow, open, comments, related) = first.ok_or_else(|| anyhow::anyhow!("comments and Up Next did not load"))?;
            let viewport = window.update(cx, |_, w, _| w.viewport_size())?;
            anyhow::ensure!(narrow && !open, "expected folded comments in one column, got narrow={narrow} open={open} (window {viewport:?})");
            let pg = page(cx).unwrap();
            for _ in 0..6 {
                cx.update(|cx| pg.read(cx).scroll_to_bottom());
                window.update(cx, |_, w, _| w.refresh())?;
                cx.background_executor().timer(Duration::from_millis(1200)).await;
            }
            let (_, _, comments_after, related_after) = cx.update(|cx| pg.read(cx).narrow_state());
            eprintln!("comments {comments} -> {comments_after}, Up Next {related} -> {related_after}");
            anyhow::ensure!(comments_after == comments, "folded comments kept loading ({comments} -> {comments_after})");
            anyhow::ensure!(related_after > related, "scrolling down did not load more of Up Next ({related} -> {related_after})");
            Ok(())
        });
    }

    /// #529: in the normal (not theater) layout the live chat is as tall as the
    /// player, so its list scrolls and its input stays on screen.
    #[::core::prelude::v1::test]
    #[ignore = "starts a native window and opens a public YouTube live stream"]
    fn live_chat_fits_beside_the_player_and_scrolls() {
        let id = std::env::var("STREAMTUBE_TEST_LIVE").unwrap_or_else(|_| "jfKfPfyJRdk".into());
        run_app(size(px(1400.), px(900.)), |s| s.theater_mode = false, async move |window, app, cx| {
            window.update(cx, |_, w, cx| app.update(cx, |app, cx| app.go(Route::Watch { id: id.clone(), playlist: None, start: None }, w, cx)))?;
            for _ in 0..200 {
                cx.background_executor().timer(Duration::from_millis(150)).await;
                let layout = cx.update(|cx| {
                    let page = app.read(cx).page.clone().downcast::<crate::ui::pages::watch::WatchPage>().ok()?;
                    page.read(cx).chat_layout()
                });
                let Some((bounds, max, n, offset)) = layout else { continue };
                // wait for a scrollable amount of messages and a laid-out frame
                if n < 25 || bounds.size.height <= px(0.) {
                    eprintln!("waiting: {n} messages, list {:?}, can scroll {:?}", bounds.size, max);
                    continue;
                }
                let viewport = cx.update(|cx| window.update(cx, |_, w, _| w.viewport_size()))?;
                let max = size(max.x, max.y);
                eprintln!("chat list {:?}, can scroll {:?}, window {:?}", bounds, max, viewport);
                anyhow::ensure!(bounds.size.height < viewport.height, "the chat list is taller than the window: {:?}", bounds.size.height);
                anyhow::ensure!(max.height > px(0.), "the chat list does not scroll ({n} messages)");
                // like youtube.com: it opens on the newest messages, at the bottom
                cx.background_executor().timer(Duration::from_millis(600)).await;
                let offset = cx.update(|cx| app.read(cx).page.clone().downcast::<crate::ui::pages::watch::WatchPage>().ok().and_then(|p| p.read(cx).chat_layout()).map(|l| (l.1.y, l.3)));
                eprintln!("scroll position {offset:?} (first read {offset_first:?})", offset_first = offset);
                let (max_y, y) = offset.ok_or_else(|| anyhow::anyhow!("chat went away"))?;
                anyhow::ensure!((-y - max_y).abs() < px(40.), "the chat is not at its newest messages: at {:?} of {:?}", -y, max_y);
                return Ok(());
            }
            anyhow::bail!("the live chat did not load")
        });
    }
}

#[derive(Clone)]
struct SidebarData {
    key: u64,
    /// the protected lists only (Watch later, Favorites)
    playlists: Vec<store::LocalPlaylist>,
    subs: Vec<store::Subscription>,
}

// GPUI copies a cached view's hitboxes into frames that reuse it, but not its
// window-control regions. While a video plays only the player redraws and the
// cached `AppView` is reused, so the top bar's drag gaps and caption buttons
// dropped out of the frame: the window couldn't be moved until something
// redrew the page (#286). The top bar records where its regions are, and
// `Shell`, which renders every frame, adds them again over it.
thread_local! {
    static CONTROL_RECTS: std::cell::RefCell<(Vec<(WindowControlArea, Bounds<Pixels>)>, Vec<(WindowControlArea, Bounds<Pixels>)>)> =
        const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
}

/// Fills its parent and records it as a window-control region for `Shell`.
fn control_rect(area: WindowControlArea) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let moved = CONTROL_RECTS.with(|r| {
                let mut r = r.borrow_mut();
                r.0.push((area, bounds));
                // `Shell` drew last frame's regions: draw again when they moved
                let i = r.0.len() - 1;
                r.1.get(i) != Some(&(area, bounds))
            });
            if moved {
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

fn control_overlays() -> Vec<AnyElement> {
    if !cfg!(windows) {
        return Vec::new();
    }
    CONTROL_RECTS.with(|r| {
        let mut r = r.borrow_mut();
        r.1 = r.0.clone();
        r.1.iter()
            .enumerate()
            .map(|(i, (area, b))| {
                div()
                    .id(("win-area", i))
                    .absolute()
                    .left(b.origin.x)
                    .top(b.origin.y)
                    .w(b.size.width)
                    .h(b.size.height)
                    .window_control_area(*area)
                    .into_any_element()
            })
            .collect()
    })
}

/// The window's root. GPUI renders the root view on every frame it draws, and a
/// view that notifies dirties all views above it, so the players live here, beside
/// the (cached) `AppView` instead of inside it: a video frame re-renders this thin
/// view and the player, while the page, sidebar and top bar are reused as drawn.
pub struct Shell {
    app: Entity<AppView>,
}

impl Shell {
    pub fn new(app: Entity<AppView>) -> Self {
        Self { app }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::display::mark_drawn();
        let rem = ui_rem_size();
        if (f32::from(window.rem_size()) - f32::from(rem)).abs() > 0.01 {
            window.set_rem_size(rem);
        }
        let a = self.app.read(cx);
        let music = super::music::state(cx);
        // music mode's "Now playing" shows the cover art unless the video is asked
        // for (fullscreen always shows the video)
        let has_slot = match a.route {
            Route::Watch { .. } => a.inert.is_none() && (!music.on || music.video || cx.global::<UiState>().fullscreen),
            Route::Shorts(_) => true,
            _ => false,
        };
        let has_slot = has_slot && !crate::ui::slot::scroll_mini(cx);
        let clip = cx.global::<crate::ui::slot::PageClip>().0.clone();
        let main = has_slot.then(|| crate::ui::pip::main_surface(&a.main_view, cx).clip(clip.clone()));
        // only over a thumbnail drawn on this page (the slot is cleared when a
        // preview stops or moves to another video)
        let preview = (crate::player::preview::showing(cx).is_some() && cx.global::<crate::player::preview::PreviewSlot>().0.get().is_some()).then(|| {
            let slot = cx.global::<crate::player::preview::PreviewSlot>().0.clone();
            crate::ui::slot::SlotFollower::with_slot(slot, AnyView::from(a.preview_view.clone())).clip(clip.clone())
        });
        // the same conditions as `AppView::render_mini_player` (fullscreen is a watch page)
        // in music mode the bar along the bottom takes the mini player's place
        let mini = (!has_slot && !music.on && AppView::mini_video(player(cx).read(cx)).is_some()).then(|| {
            let slot = cx.global::<crate::ui::slot::MiniSlot>().0.clone();
            crate::ui::slot::SlotFollower::with_slot(slot, a.mini_view.clone())
        });
        div()
            .image_cache(a.images.clone())
            .size_full()
            .relative()
            .child(AnyView::from(self.app.clone()).cached(StyleRefinement::default().size_full()))
            .children(control_overlays())
            .children(main)
            .children(preview)
            .children(mini)
    }
}

pub struct AppView {
    /// every tab in order; the entry at `active_tab` is a placeholder for the
    /// tab shown through the fields below
    tabs: Vec<Tab>,
    active_tab: usize,
    next_tab_id: u64,
    /// Monotonic key for ordinary pending placeholders, so stale Play callbacks
    /// or a reopened tab with the same video never consume a newer request.
    next_inert_key: u64,
    /// Tabs opened in the background from the current tab, so the next one goes
    /// after them, in the order they were opened, like a browser: (tab id, count)
    bg_opened: (u64, usize),
    independent_tab_playback: bool,
    /// Tab whose page currently owns the shared player's load. Switching between
    /// same-video tabs still restores the destination's saved playback state.
    shared_load_owner: Option<u64>,
    pub route: Route,
    /// space is down: released quickly it toggles pause, held it plays at 2x
    space_down: bool,
    page: AnyView,
    pub history: Vec<HistoryEntry>,
    forward: Vec<HistoryEntry>,
    search: Entity<InputState>,
    suggestions: Vec<String>,
    history_suggestions: Vec<String>,
    show_suggestions: bool,
    suggestion_serial: u64,
    sel_suggestion: Option<usize>,
    ignore_search_change: bool,
    /// To notify the changed text is because of "up/down" key, not user input
    mini_view: Entity<PlayerView>,
    /// The player bar in music mode
    music_bar: Entity<super::music::MusicBar>,
    /// Mini player placement: distance from the window's right and bottom edges, and width
    mini_geom: (f32, f32, f32),
    mini_drag: Option<MiniDrag>,
    /// the last press on the mini player's title moved it (so its click doesn't open the video)
    mini_dragged: bool,
    /// the user asked for the mini player explicitly; automatic navigation must
    /// not stop that video while the setting would otherwise do so
    explicit_miniplayer: bool,
    main_view: Entity<PlayerView>,
    player_observer: Subscription,
    preview_view: Entity<crate::player::preview::PreviewView>,
    /// bounded cache for every thumbnail and avatar in this window
    images: Entity<crate::ui::image_cache::LruImageCache>,
    /// sidebar lists read from the database, refreshed when `store::generation` moves
    sidebar_cache: Option<SidebarData>,
    last_bounds_save: std::time::Instant,
    dialog: Option<Dialog>,
    deferred_update_dialog: bool,
    /// the signed-in account's playlists for the Save dialog (None while loading)
    yt_playlists: Option<Vec<PlaylistItem>>,
    yt_playlist_session: Option<std::sync::Arc<()>>,
    favorite_membership: Option<FavoriteMembership>,
    /// the video whose YouTube playlists were checked for it in the Save dialog
    yt_membership_for: Option<String>,
    /// account playlists a video was saved to or removed from in the Save dialog,
    /// by (playlist, video): (saved, request pending)
    yt_saved: std::collections::HashMap<(String, String), (bool, bool)>,
    dialog_input: Entity<InputState>,
    focus: FocusHandle,
    restore_yes_focus: FocusHandle,
    pending_watch_sync: Option<String>,
    login: LoginFlow,
    web_login: WebLoginFlow,
    reload_page: bool,
    rebuild_page: bool,
    /// slide-over sidebar on the watch page
    drawer_open: bool,
    /// sidebar subscriptions list: all channels instead of the first few
    subs_expanded: bool,
    /// downloads dropdown under the topbar button
    dl_panel: bool,
    _subs: Vec<Subscription>,
    had_mini_video: bool,
    /// Active only while the shown tab is an inert restored/pinned video placeholder.
    inert: Option<InertTab>,
    session_generation: u64,
    /// Valid nonempty snapshot awaiting Restore/Start fresh; retained on Decide later.
    session_pending: Option<crate::session::SessionSnapshot>,
    /// False for corrupt/future snapshots so an older reader never overwrites them.
    session_writes_allowed: bool,
}

impl AppView {
    /// Leaves the watch page for the page before it, the video playing on in the
    /// mini player. Earlier watch pages (videos picked from "Up next") are
    /// skipped: going back to one would load that video instead (#321).
    fn leave_to_mini_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.explicit_miniplayer = true;
        while self.history.last().is_some_and(|e| matches!(e.route, Route::Watch { .. } | Route::Shorts(_))) {
            self.history.pop();
        }
        if self.history.is_empty() {
            self.go_inner(Route::Home, true, PlaybackIntent::Ordinary, window, cx);
        } else {
            self.back_inner(true, window, cx);
        }
    }

    /// A video page on screen ends the explicit mini-player session: leaving that
    /// page again follows the setting again.
    fn note_video_page(&mut self) {
        if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
            self.explicit_miniplayer = false;
        }
    }

    /// Remembers the video the active tab was watching, so closing the tab can
    /// stop it when it is still playing in the mini player (#282).
    fn remember_tab_video(&mut self, video_id: &str, cx: &mut Context<Self>) {
        let pl = player(cx).read(cx);
        let playback = pl
            .video
            .as_ref()
            .filter(|v| v.id == video_id)
            .map(|v| tab_playback_from_player(&pl, v));
        self.tabs[self.active_tab].playback = playback;
    }

    /// Stops the video instead of leaving it in the mini player when the user
    /// turned that behavior off (#282). An explicit mini player, an open PiP
    /// window and music mode are left alone.
    fn stop_on_leave(&mut self, from: &Route, to: &Route, cx: &mut Context<Self>) {
        let p = player(cx);
        let pip = crate::ui::pip::owner(cx).as_ref() == Some(&p);
        let music = super::music::on(cx);
        if !stop_on_leave_needed(
            store::settings_snapshot().miniplayer_on_leave,
            self.explicit_miniplayer,
            pip,
            music,
            from,
            to,
        ) {
            return;
        }
        self.stop_shared_video(cx);
    }

    /// Stops the shared player, closing its PiP window first.
    fn stop_shared_video(&mut self, cx: &mut Context<Self>) {
        let p = player(cx);
        self.shared_load_owner = None;
        if p.read(cx).video.is_none() {
            return;
        }
        if crate::ui::pip::owner(cx).as_ref() == Some(&p) {
            if let Some(pip) = crate::ui::pip::handle(cx) {
                let _ = pip.update(cx, |_, window, cx| crate::ui::pip::close(window, cx));
            }
        }
        p.update(cx, |p, cx| p.stop(cx));
        self.explicit_miniplayer = false;
    }

    /// From the scroll mini player, "back to the video" is just a scroll up.
    fn scroll_to_player(&mut self, cx: &mut Context<Self>) -> bool {
        if !crate::ui::slot::scroll_mini(cx) {
            return false;
        }
        let Ok(page) = self.page.clone().downcast::<super::pages::watch::WatchPage>() else { return false };
        page.update(cx, |page, cx| {
            page.scroll_to(px(0.));
            cx.notify();
        });
        true
    }

    fn mini_video(player: &Player) -> Option<&VideoItem> {
        // a finished video leaves the mini player, unless autoplay is about to play
        // the next one in it; a paused Short (left on the Shorts page) isn't shown
        let continues = player.autoplay_next.is_some() && store::settings_snapshot().autoplay_next;
        player.video.as_ref().filter(|v| (!player.eof || continues) && !(v.is_short && player.paused))
    }

    /// When a video ends while another page is open, the next one plays in the mini
    /// player, like youtube.com; the watch page handles it while it's on screen.
    fn autoplay_in_mini_player(&mut self, playback: Entity<Player>, cx: &mut Context<Self>) {
        if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) || player(cx) != playback {
            return;
        }
        if !store::settings_snapshot().autoplay_next {
            return;
        }
        let p = playback.read(cx);
        let (Some(next), Some(finished)) = (p.autoplay_next.clone(), p.video.as_ref().map(|v| v.id.clone())) else { return };
        toast(cx, tf!("Up next: {0}", next.title));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
            let _ = this.update(cx, |this, cx| {
                let p = playback.read(cx);
                let still_ended = player(cx) == playback && p.eof && p.video.as_ref().is_some_and(|v| v.id == finished);
                if still_ended && !matches!(this.route, Route::Watch { .. } | Route::Shorts(_)) {
                    crate::ui::pages::watch::play_in_mini_player(playback.clone(), next, cx);
                }
            });
        })
        .detach();
    }

    fn observe_current_player(player: &Entity<Player>, cx: &mut Context<Self>) -> Subscription {
        let ended = cx.subscribe(player, |this: &mut Self, player, event: &crate::player::controller::PlayerEvent, cx| {
            if matches!(event, crate::player::controller::PlayerEvent::Ended) {
                this.autoplay_in_mini_player(player, cx);
            }
        });
        let observed = cx.observe(player, |this: &mut Self, player, cx| {
            let has_mini_video = Self::mini_video(player.read(cx)).is_some();
            if has_mini_video != this.had_mini_video {
                this.had_mini_video = has_mini_video;
                if !has_mini_video && this.mini_drag.is_some() {
                    this.end_mini_drag(cx);
                    this.mini_dragged = false;
                } else {
                    cx.notify();
                }
            }
        });
        Subscription::join(observed, ended)
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // A YouTube link passed on the command line opens directly.
        let start = route_from_link(&std::env::args().nth(1).unwrap_or_default())
            .unwrap_or_else(|| match store::settings_snapshot().start_page.as_str() {
                "subscriptions" => Route::Subscriptions,
                "history" => Route::History,
                _ => Route::Home,
            });
        Self::new_at_route(start, window, cx)
    }

    pub(crate) fn new_at_route(start: Route, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::idle_inhibit::set_main_window(cx, window);
        cx.set_global(AppHandle(cx.entity().downgrade()));
        let sidebar_open = store::kv_get("sidebar_open").and_then(|s| s.parse().ok()).unwrap_or(true);
        cx.set_global(UiState { sidebar_open, ..Default::default() });
        cx.set_global(OpenMenu::default());
        crate::downloads::load_history(cx);
        cx.set_global(crate::ui::cards::Watched(store::progress_map()));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t("Search or paste a YouTube link")));
        let dialog_input = cx.new(|cx| InputState::new(window, cx));
        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&search, window, |this: &mut Self, state, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } => {
                let q = if let Some(i) = this.sel_suggestion {
                    this.all_suggestions().get(i).cloned().unwrap_or_default()
                } else {
                    state.read(cx).value().to_string()
                };
                this.submit_search(q, window, cx);
            }
            InputEvent::Change => {
                if this.ignore_search_change {
                    this.ignore_search_change = false;
                    return;
                }
                this.sel_suggestion = None;
                let q = state.read(cx).value().to_string();
                this.update_suggestions(q, cx);
            }
            InputEvent::Focus => {
                this.show_suggestions = true;
                let q = state.read(cx).value().to_string();
                this.update_suggestions(q, cx);
            }
            InputEvent::Blur => {
                // delay so clicks on suggestions register
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
                    let _ = this.update(cx, |a, cx| {
                        a.show_suggestions = false;
                        cx.notify();
                    });
                })
                .detach();
            }
        }));
        subs.push(cx.subscribe_in(&dialog_input, window, |this: &mut Self, state, ev: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                let v = state.read(cx).value().to_string();
                if let Some(Dialog::TextPrompt { on_submit, .. }) = this.dialog.take() {
                    if !v.trim().is_empty() {
                        on_submit(v.trim().to_string(), window, cx);
                    }
                }
                cx.notify();
            }
        }));
        let p = player(cx);
        // Only re-render the shell when the mini player's video changes; the player
        // views are drawn outside it (see `Shell`) and re-render themselves per frame.
        let player_observer = Self::observe_current_player(&p, cx);
        // The shell is a cached view: it re-renders when it or a view inside it notifies,
        // and when one of the globals it draws from changes.
        subs.push(cx.observe_global::<Pal>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<UiState>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<OpenMenu>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<Toasts>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<crate::downloads::Downloads>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<crate::updater::Updates>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<crate::ui::pip::PipWindow>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<crate::ui::notifications::NotificationBadge>(|_, cx| cx.notify()));
        subs.push(cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
            // persist placement at most twice a second while the user drags/resizes
            if this.last_bounds_save.elapsed() > std::time::Duration::from_millis(500) {
                this.last_bounds_save = std::time::Instant::now();
                crate::save_window_bounds(window, cx);
            }
        }));
        // "Background play" off: pause when the window is minimized, resume when restored
        // a hold-for-2x can't outlive the window losing focus (the key/button release goes elsewhere)
        subs.push(cx.observe_window_activation(window, |this: &mut Self, window, cx| {
            if window.is_window_active() {
                super::history::refresh_current(cx, false);
            } else {
                this.space_down = false;
                player(cx).update(cx, |p, cx| {
                    p.end_boost();
                    cx.notify();
                });
            }
        }));
        subs.push(window.observe_window_visibility({
            let paused_by_us = std::rc::Rc::new(std::cell::RefCell::new(Vec::<WeakEntity<Player>>::new()));
            move |vis, window, cx| {
                crate::idle_inhibit::set_main_visible(cx, vis.is_visible());
                // automatic picture-in-picture on minimize (deferred: it opens or closes
                // another window); its player keeps playing below
                let minimized = !vis.is_visible() && window_minimized(window);
                let auto_pip = minimized.then(|| crate::ui::pip::auto_pip_player(cx)).flatten();
                if minimized || vis.is_visible() {
                    cx.defer(move |cx| crate::ui::pip::main_window_minimized(minimized, cx));
                }
                // minimized or in the tray, nobody sees the video: stop decoding it (audio
                // and a picture-in-picture window go on). Only when Windows says minimized:
                // elsewhere "not visible" can also mean covered by another window.
                let hidden = cfg!(windows) && !vis.is_visible() && window_minimized(window);
                for player in tab_players(cx) {
                    player.update(cx, |p, cx| p.set_window_hidden(hidden, cx));
                }
                if !vis.is_visible() {
                    if store::settings_snapshot().background_play || !window_minimized(window) {
                        return;
                    }
                    let pip = crate::ui::pip::owner(cx).or(auto_pip);
                    for player in tab_players(cx) {
                        let playback = player.read(cx);
                        if pip.as_ref() == Some(&player) || playback.paused || playback.video.is_none() { continue; }
                        player.update(cx, |p, cx| p.set_paused(true, cx));
                        paused_by_us.borrow_mut().push(player.downgrade());
                    }
                } else {
                    let paused = std::mem::take(&mut *paused_by_us.borrow_mut());
                    for player in paused.into_iter().filter_map(|player| player.upgrade()) {
                        player.update(cx, |p, cx| {
                            if p.video.is_some() { p.set_paused(false, cx); }
                        });
                    }
                }
            }
        }));
        subs.push(cx.observe_window_appearance(window, |_, window, cx| {
            if store::settings_snapshot().theme == "system" {
                apply_theme(Some(window), cx);
            }
        }));
        window.on_window_should_close(cx, |window, cx| {
            crate::save_window_bounds(window, cx);
            if hide_to_tray(window) {
                return false;
            }
            true
        });
        let mini_view = cx.new(|cx| PlayerView::new(p.clone(), true, cx));
        super::music::init(cx);
        let music_bar = cx.new(super::music::MusicBar::new);
        subs.push(cx.observe_global::<super::music::MusicMode>(|_, cx| cx.notify()));
        let main_view = cx.new(|cx| PlayerView::new(p.clone(), false, cx));
        let preview_view = cx.new(crate::player::preview::PreviewView::new);
        let images = crate::ui::image_cache::init(cx);
        // re-render (to add or drop the preview layer) only when a preview starts or ends
        subs.push(cx.subscribe(&crate::player::preview::preview(cx), |this, _, event, cx| {
            if matches!(event, crate::player::preview::PreviewEvent::TargetChanged) {
                // Repaint the cached page once so the hovered thumbnail records its bounds.
                App::notify(cx, this.page.entity_id());
            }
            cx.notify();
        }));
        cx.set_global(crate::ui::slot::PlayerSlot::default());
        cx.set_global(crate::ui::slot::MiniSlot::default());
        cx.set_global(crate::ui::slot::PageClip::default());
        let loaded_session = store::session_snapshot_loaded();
        let session_writes_allowed = loaded_session.writes_allowed();
        let session_pending = loaded_session.offerable().cloned();
        let session_generation = loaded_session.snapshot().map(|s| s.generation).unwrap_or(0);
        let settings = store::settings_snapshot();
        let open_mode = settings.video_open_mode;
        // A startup deep link is staged inert alongside a pending session:
        // no WatchPage/player/media fetch during restoration. With deferred mode,
        // an ordinary startup link is pending until Play while preserving its
        // timestamp in memory; paused-page mode builds the normal page paused.
        let (start, start_inert) = match watch_start_inert(&start, session_pending.is_some(), open_mode) {
            Some((route, inert)) => (route, Some(inert)),
            None => (start, None),
        };
        crate::perf::mark("app shell");
        let page = match &start_inert {
            Some(inert) => Self::inert_page(inert, cx),
            None => build_page_for_open(&start, open_mode, PlaybackIntent::Ordinary, window, cx),
        };
        super::history::refresh_current(cx, false);
        crate::ui::notifications::sync_badge(cx, false);
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(super::history::REFRESH_INTERVAL).await;
            if this.update(cx, |_, cx| super::history::refresh_current(cx, false)).is_err() {
                break;
            }
        }).detach();
        crate::perf::mark("start page");
        crate::updater::check_on_startup(cx);
        #[cfg(windows)]
        if store::started_by_autostart() {
            // started at sign-in: go straight to the notification area
            window.on_next_frame(|window, _| {
                window.on_next_frame(|window, _| { crate::tray::hide_now(window); });
            });
        }
        if let Route::Search(q) = &start {
            let q = q.clone();
            search.update(cx, |st, cx| st.set_value(q, window, cx));
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // keep the local subscription list (sidebar, local feed) in step with the
        // account: immediately when it's empty, otherwise once a day
        if crate::api::auth::signed_in() {
            cx.spawn(async move |_, _| {
                let _ = blocking(crate::api::auth::sync_search_history).await;
            }).detach();
            let last = store::kv_get("subs_synced_at").and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
            if store::subscriptions().is_empty() || crate::api::json::now() - last > 24 * 3600 {
                cx.spawn(async move |this, cx| {
                    let res = blocking(crate::api::auth::sync_subscriptions).await;
                    if res.is_ok() {
                        store::kv_set("subs_synced_at", &crate::api::json::now().to_string());
                    }
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
        }
        let pinned_routes: Vec<Route> = store::kv_get("pinned_tabs")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let mut tabs: Vec<Tab> = Vec::new();
        let independent_tab_playback = store::settings_snapshot().independent_tab_playback;
        let mut next_tab_id = 1u64;
        for r in pinned_routes.into_iter().take(MAX_TABS.saturating_sub(1)) {
            if let Some(session_tab) = Tab::is_pinned_video_route(&r) {
                tabs.push(Tab::restored(next_tab_id, &session_tab));
            } else {
                tabs.push(Tab::new(next_tab_id, r, true));
            }
            next_tab_id += 1;
        }
        let active_tab = tabs.len();
        let mut first = Tab::new(next_tab_id, start.clone(), false);
        if let Some(inert) = start_inert.clone() {
            first.inert = Some(inert);
            first.session_key = "tab-start-link".into();
        } else if independent_tab_playback {
            first.player = Some(p.clone());
        }
        tabs.push(first);
        next_tab_id += 1;
        let startup_restore = startup_session_restore(
            session_pending.is_some(),
            crate::incognito::active(),
            settings.always_restore_previous_session,
        );
        let shared_load_owner = (!independent_tab_playback
            && start_inert.is_none()
            && matches!(start, Route::Watch { .. } | Route::Shorts(_)))
            .then(|| tabs[active_tab].id);
        let mut view = Self {
            tabs,
            active_tab,
            next_tab_id,
            next_inert_key: 1,
            bg_opened: (0, 0),
            independent_tab_playback,
            shared_load_owner,
            had_mini_video: false,
            route: start,
            page,
            history: Vec::new(),
            forward: Vec::new(),
            search,
            suggestions: Vec::new(),
            history_suggestions: Vec::new(),
            show_suggestions: false,
            suggestion_serial: 0,
            sel_suggestion: None,
            ignore_search_change: false,
            mini_view,
            music_bar,
            mini_geom: load_mini_geom(),
            mini_drag: None,
            mini_dragged: false,
            explicit_miniplayer: false,
            main_view,
            player_observer,
            preview_view,
            images,
            sidebar_cache: None,
            last_bounds_save: std::time::Instant::now(),
            dialog: None,
            deferred_update_dialog: false,
            yt_playlists: None,
            yt_playlist_session: None,
            favorite_membership: None,
            yt_membership_for: None,
            yt_saved: Default::default(),
            dialog_input,
            focus,
            restore_yes_focus: cx.focus_handle(),
            pending_watch_sync: None,
            login: LoginFlow::default(),
            web_login: WebLoginFlow::default(),
            reload_page: false,
            rebuild_page: false,
            drawer_open: false,
            subs_expanded: false,
            dl_panel: false,
            space_down: false,
            _subs: subs,
            inert: start_inert,
            session_generation,
            session_pending,
            session_writes_allowed,
        };
        match startup_restore {
            Some(StartupSessionRestore::Prompt) => {
                view.dialog = Some(Dialog::RestoreSession);
                window.focus(&view.restore_yes_focus, cx);
                view.publish_pending_media(cx);
            }
            Some(StartupSessionRestore::Automatic) => view.restore_pending_session(window, cx),
            None => view.publish_pending_media(cx),
        }
        view
    }

    fn fresh_pending_key(&mut self) -> String {
        next_pending_key(&mut self.next_inert_key)
    }

    fn pending_media_meta(inert: &InertTab) -> crate::media_session::PendingMeta {
        crate::media_session::PendingMeta {
            key: inert.key.clone(),
            id: inert.video_id.clone(),
            title: inert.display_title(),
            channel: inert.playlist_title.clone().unwrap_or_default(),
        }
    }

    fn publish_pending_media(&self, cx: &mut Context<Self>) {
        let meta = self.inert.as_ref().map(Self::pending_media_meta);
        crate::media_session::set_pending_selection(meta, cx);
    }

    fn inert_page(inert: &InertTab, cx: &mut Context<Self>) -> AnyView {
        let title = inert.display_title();
        cx.new(|cx| {
            watch::RestoredWatchPage::new(
                inert.key.clone(),
                inert.video_id.clone(),
                title,
                inert.playlist_title.clone(),
                inert.replay,
                inert.kind == InertKind::Restored,
                cx,
            )
        })
        .into()
    }

    fn build_session_snapshot(&mut self, generation: u64, cx: &mut Context<Self>) -> crate::session::SessionSnapshot {
        let mut tabs = Vec::new();
        let mut used = std::collections::HashSet::new();
        let mut active_key = None;
        let count = self.tabs.len();
        for i in 0..count {
            let (route, tab_key, tab_pinned, inert) = if i == self.active_tab {
                (self.route.clone(), self.tabs[i].session_key.clone(), self.tabs[i].pinned, self.inert.clone())
            } else {
                let tab = &self.tabs[i];
                (tab.route.clone(), tab.session_key.clone(), tab.pinned, tab.inert.clone())
            };
            let Route::Watch { id, playlist, .. } = route else { continue };
            if !crate::session::valid_video_id(&id) {
                continue;
            }
            let mut key = tab_key;
            if !used.insert(key.clone()) {
                let base = key.clone();
                let mut n = 2usize;
                loop {
                    let candidate = format!("{base}-{n}");
                    if used.insert(candidate.clone()) {
                        key = candidate;
                        break;
                    }
                    n += 1;
                }
            }
            let mut title = inert.as_ref().and_then(|x| x.title.clone()).or_else(|| known_title(&id));
            if title.is_none() {
                let video_title = if i == self.active_tab {
                    player(cx).read(cx).video.as_ref().filter(|v| v.id == id).map(|v| v.title.clone())
                } else {
                    self.tabs[i]
                        .player
                        .as_ref()
                        .and_then(|p| p.read(cx).video.as_ref().filter(|v| v.id == id).map(|v| v.title.clone()))
                };
                if let Some(t) = video_title.filter(|t| !t.trim().is_empty()) {
                    remember_title(&id, &t);
                    title = Some(t);
                }
            }
            let playlist = playlist.filter(|p| crate::session::valid_playlist_id(p));
            let playlist_title = inert.as_ref().and_then(|x| x.playlist_title.clone());
            if i == self.active_tab {
                active_key = Some(key.clone());
            }
            tabs.push(crate::session::SessionTab {
                key,
                video_id: id,
                playlist,
                playlist_title,
                title,
                pinned: tab_pinned,
            });
        }
        crate::session::sanitize_snapshot(crate::session::SessionSnapshot {
            version: crate::session::SESSION_VERSION,
            generation,
            tabs,
            selected_tab_key: active_key,
        })
    }

    /// Captures the current ordered video descriptors after a compound mutation.
    /// Skipped while undecided (pending snapshot preserved), in Incognito, or when
    /// the stored snapshot is corrupt/future and must not be overwritten.
    fn capture_session_snapshot(&mut self, cx: &mut Context<Self>) {
        if !self.session_writes_allowed || crate::incognito::active() || self.session_pending.is_some() {
            return;
        }
        let generation = self.session_generation.saturating_add(1);
        let snapshot = self.build_session_snapshot(generation, cx);
        self.session_generation = generation;
        let _ = store::session_snapshot_submit(snapshot);
    }

    /// Restore previous session: recreates saved descriptors in order (inert),
    /// preserves pinned non-video tabs, appends tabs opened while undecided, and
    /// selects by stable tab key.
    fn restore_pending_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::incognito::active() {
            return;
        }
        let Some(prior) = self.session_pending.clone() else { return };
        let prior = crate::session::sanitize_snapshot(prior);
        let selected_key = prior.selected_tab_key.clone();
        let mut used: std::collections::HashSet<String> = prior.tabs.iter().map(|t| t.key.clone()).collect();

        // Clone current-run state before replacing self.tabs.
        let count = self.tabs.len();
        let mut pinned_nonvideo: Vec<Tab> = Vec::new();
        let mut staged: Vec<(usize, Tab, crate::session::SessionTab)> = Vec::new();
        for i in 0..count {
            let mut tab = self.tabs[i].clone();
            if i == self.active_tab {
                tab.route = self.route.clone();
                tab.page = Some(self.page.clone());
                tab.history = self.history.clone();
                tab.forward = self.forward.clone();
                tab.inert = self.inert.clone();
            }
            if tab.pinned && !matches!(tab.route, Route::Watch { .. }) {
                pinned_nonvideo.push(tab);
                continue;
            }
            let Route::Watch { id, playlist, .. } = tab.route.clone() else { continue };
            if !crate::session::valid_video_id(&id) {
                continue;
            }
            let mut key = tab.session_key.clone();
            if !used.insert(key.clone()) {
                let base = key.clone();
                let mut n = 2usize;
                loop {
                    let candidate = format!("{base}-new{n}");
                    if used.insert(candidate.clone()) {
                        key = candidate;
                        break;
                    }
                    n += 1;
                }
                tab.session_key = key.clone();
                if let Some(inert) = tab.inert.as_mut() {
                    inert.key = key.clone();
                }
            }
            let title = tab.inert.as_ref().and_then(|x| x.title.clone()).or_else(|| known_title(&id));
            let descriptor = crate::session::SessionTab {
                key,
                video_id: id,
                playlist: playlist.filter(|p| crate::session::valid_playlist_id(p)),
                playlist_title: tab.inert.as_ref().and_then(|x| x.playlist_title.clone()),
                title,
                pinned: tab.pinned,
            };
            staged.push((i, tab, descriptor));
        }

        let mut tabs: Vec<Tab> = pinned_nonvideo;
        let mut selected_index: Option<usize> = None;
        let mut next_tab_id = self.next_tab_id;
        for descriptor in &prior.tabs {
            if tabs.len() >= MAX_TABS {
                break;
            }
            let idx = tabs.len();
            tabs.push(Tab::restored(next_tab_id, descriptor));
            next_tab_id += 1;
            if selected_key.as_deref() == Some(descriptor.key.as_str()) {
                selected_index = Some(idx);
            }
        }
        let first_restored = tabs.iter().position(|t| t.inert.is_some());
        let active_was_staged = staged.iter().position(|(old, _, _)| *old == self.active_tab);
        let pinned_len = tabs.len();
        for (_, mut tab, _descriptor) in staged {
            if tabs.len() >= MAX_TABS {
                break;
            }
            // A staged tab may have been the live shown tab; its page/player stays usable.
            if tab.inert.is_some() {
                // Pinned video descriptors opened during undecided remain inert.
                tab.page = None;
            } else if tab.page.is_none() {
                // Background watch tabs keep their lazy page; when selected they build normally.
                tab.player = None;
            }
            tabs.push(tab);
        }
        let mut selected_home = false;
        match selected_key.as_deref() {
            Some(key) => {
                if selected_index.is_none() {
                    // Repaired invalid key fallback (sanitize normally fixes it first).
                    selected_index = first_restored.or_else(|| {
                        active_was_staged.filter(|offset| pinned_len + *offset < tabs.len()).map(|offset| pinned_len + offset)
                    });
                }
                let _ = key;
            }
            None => {
                // Previously selected route was non-video: keep restored video tabs and
                // fall back predictably to a selected Home tab.
                if tabs.len() < MAX_TABS {
                    let mut home = Tab::new(next_tab_id, Route::Home, false);
                    if self.independent_tab_playback {
                        home.player = Some(player(cx));
                    }
                    next_tab_id += 1;
                    selected_index = Some(tabs.len());
                    tabs.push(home);
                    selected_home = true;
                }
            }
        }
        if tabs.is_empty() {
            let mut home = Tab::new(next_tab_id, Route::Home, false);
            if self.independent_tab_playback {
                home.player = Some(player(cx));
            }
            next_tab_id += 1;
            tabs.push(home);
            selected_index = Some(0);
            selected_home = true;
        }
        if !selected_home && selected_index.is_none() {
            selected_index = Some(0);
        }
        let active_tab = selected_index.unwrap_or(0).min(tabs.len() - 1);
        self.tabs = tabs;
        self.next_tab_id = next_tab_id;
        self.active_tab = active_tab;
        self.bg_opened = (0, 0);
        self.finish_restore_dialog();
        self.session_pending = None;
        let selected = self.tabs[active_tab].clone();
        self.route = selected.route.clone();
        self.history = selected.history;
        self.forward = selected.forward;
        self.inert = selected.inert.clone();
        let mode = store::settings_snapshot().video_open_mode;
        let activation = self
            .inert
            .as_ref()
            .map(|inert| inert_activation(mode, false, &inert.route(), inert.kind))
            .unwrap_or(InertActivation::KeepPlaceholder);
        if activation != InertActivation::KeepPlaceholder {
            let inert = self.inert.take().expect("inert activation has a descriptor");
            if self.independent_tab_playback {
                self.activate_tab_player(active_tab, cx);
            }
            self.materialize_active_inert(&inert, activation, window, cx);
        } else {
            self.page = if let Some(inert) = &self.inert {
                Self::inert_page(inert, cx)
            } else if let Some(page) = selected.page {
                if let Ok(watch) = page.clone().downcast::<watch::WatchPage>() {
                    watch.update(cx, |page, cx| page.ensure_loaded(cx));
                }
                page
            } else if matches!(self.route, Route::Watch { .. }) && mode == store::VideoOpenMode::PausedPage {
                build_page_with_pause(&self.route, true, window, cx)
            } else {
                build_page(&self.route, window, cx)
            };
            if self.independent_tab_playback && self.inert.is_none() {
                if self.tabs[active_tab].player.is_some() {
                    self.activate_tab_player(active_tab, cx);
                }
            }
        }
        if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
            self.explicit_miniplayer = false;
        }
        crate::ui::slot::clear_slot(cx);
        window.set_window_title(&format!("{} - RustTube", self.route.title()));
        window.focus(&self.focus, cx);
        self.publish_pending_media(cx);
        // Record restored + appended staged descriptors (new generation).
        self.capture_session_snapshot(cx);
        cx.notify();
    }

    fn finish_restore_dialog(&mut self) {
        self.dialog = std::mem::take(&mut self.deferred_update_dialog).then_some(Dialog::Update);
    }

    /// Start fresh atomically replaces the prior snapshot, preserving permanent pins
    /// and any current-run video tabs opened while undecided.
    fn start_fresh_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::incognito::active() {
            return;
        }
        let Some(prior) = self.session_pending.clone() else { return };
        if !self.session_writes_allowed {
            return;
        }
        let prior = crate::session::sanitize_snapshot(prior);
        let generation = self.session_generation.max(prior.generation).saturating_add(1);
        // Keep pinned video descriptors as inert owners unless a current tab already
        // owns that video (then that tab becomes the single pinned owner).
        let current_video_ids: std::collections::HashSet<String> = (0..self.tabs.len())
            .filter_map(|i| {
                let route = if i == self.active_tab { &self.route } else { &self.tabs[i].route };
                match route {
                    Route::Watch { id, .. } => Some(id.clone()),
                    _ => None,
                }
            })
            .collect();
        let mut to_insert = Vec::new();
        for descriptor in prior.tabs.iter().filter(|t| t.pinned) {
            if current_video_ids.contains(&descriptor.video_id) {
                for (i, tab) in self.tabs.iter_mut().enumerate() {
                    let route = if i == self.active_tab { &self.route } else { &tab.route };
                    if matches!(route, Route::Watch { id, .. } if id == &descriptor.video_id) {
                        tab.pinned = true;
                        break;
                    }
                }
            } else if !to_insert.iter().any(|t: &crate::session::SessionTab| t.video_id == descriptor.video_id) {
                to_insert.push(descriptor.clone());
            }
        }
        for descriptor in to_insert {
            if self.tabs.len() >= MAX_TABS {
                break;
            }
            self.tabs.insert(0, Tab::restored(self.next_tab_id, &descriptor));
            self.next_tab_id += 1;
            self.active_tab += 1;
        }
        let snapshot = self.build_session_snapshot(generation, cx);
        if !store::session_snapshot_replace(snapshot, std::time::Duration::from_secs(3)) {
            toast(cx, t("Couldn't save the fresh session. It will be retried."));
            cx.notify();
            return;
        }
        self.session_generation = generation;
        self.session_pending = None;
        if matches!(self.dialog, Some(Dialog::RestoreSession)) {
            self.finish_restore_dialog();
        }
        // Active tab may now be inert (pinned restored) or normal.
        let selected = self.tabs[self.active_tab].clone();
        self.route = selected.route.clone();
        self.history = selected.history;
        self.forward = selected.forward;
        self.inert = selected.inert.clone();
        let mode = store::settings_snapshot().video_open_mode;
        let activation = self
            .inert
            .as_ref()
            .map(|inert| inert_activation(mode, false, &inert.route(), inert.kind))
            .unwrap_or(InertActivation::KeepPlaceholder);
        if activation != InertActivation::KeepPlaceholder {
            let inert = self.inert.take().expect("inert activation has a descriptor");
            if self.independent_tab_playback {
                self.activate_tab_player(self.active_tab, cx);
            }
            self.materialize_active_inert(&inert, activation, window, cx);
        } else {
            self.page = if let Some(inert) = &self.inert {
                Self::inert_page(inert, cx)
            } else if let Some(page) = selected.page {
                if let Ok(watch) = page.clone().downcast::<watch::WatchPage>() {
                    watch.update(cx, |page, cx| page.ensure_loaded(cx));
                }
                page
            } else if matches!(self.route, Route::Watch { .. }) && mode == store::VideoOpenMode::PausedPage {
                build_page_with_pause(&self.route, true, window, cx)
            } else {
                build_page(&self.route, window, cx)
            };
        }
        self.shared_load_owner = (!self.independent_tab_playback
            && self.inert.is_none()
            && matches!(self.route, Route::Watch { .. } | Route::Shorts(_)))
            .then(|| self.tabs[self.active_tab].id);
        window.set_window_title(&format!("{} - RustTube", self.route.title()));
        window.focus(&self.focus, cx);
        self.publish_pending_media(cx);
        cx.notify();
    }

    /// Pre-initializes the active player for a restored paused page exactly once.
    /// The following normal page construction sees the same video loaded and
    /// reuses it without a second preparation.
    fn prepare_restored_paused(&mut self, inert: &InertTab, cx: &mut Context<Self>) {
        let (video, start, replay_at_end) = restored_launch(inert);
        let pl = player(cx);
        pl.update(cx, |p, cx| {
            p.reset_queue();
            p.play_restored_paused(video, start, replay_at_end, cx);
        });
    }

    /// Turns the active inert placeholder into a prepared paused page. The caller
    /// has already selected the tab and bound its independent player when needed.
    fn materialize_active_inert(
        &mut self,
        inert: &InertTab,
        activation: InertActivation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let route = match activation {
            InertActivation::MaterializeRestoredPaused => {
                self.prepare_restored_paused(inert, cx);
                Route::Watch { id: inert.video_id.clone(), playlist: inert.playlist.clone(), start: None }
            }
            InertActivation::MaterializePaused => inert.route(),
            InertActivation::KeepPlaceholder => return,
        };
        self.route = route.clone();
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.route = route.clone();
            tab.inert = None;
            tab.playback = None;
        }
        self.inert = None;
        crate::ui::slot::clear_slot(cx);
        self.page = match activation {
            InertActivation::MaterializeRestoredPaused => build_page(&route, window, cx),
            InertActivation::MaterializePaused => build_page_with_pause(&route, true, window, cx),
            InertActivation::KeepPlaceholder => unreachable!(),
        };
        if !self.independent_tab_playback {
            self.shared_load_owner = self.tabs.get(self.active_tab).map(|t| t.id);
        }
        self.note_video_page();
    }

    /// Explicit Play launch path shared by placeholder click, keyboard, and media controls.
    pub(crate) fn play_restored_tab(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.inert.as_ref().is_none_or(|i| i.key != key) {
            let Some(index) = self.tabs.iter().position(|t| t.inert.as_ref().is_some_and(|i| i.key == key)) else { return };
            self.switch_tab(index, window, cx);
        }
        let Some(inert) = self.inert.clone() else { return };
        // Validate the tab and destination before consuming the pending state;
        // a stale click, closed/reopened tab or changed destination is ignored.
        let Some((kind, _)) = validated_inert_play(&inert, key, &self.route) else { return };
        // In independent mode an inert tab has no player/engine yet. Activate the
        // active tab's own player before Play so the video cannot be routed into
        // the outgoing tab's still-active shared/previous engine.
        if restored_playback_player(self.independent_tab_playback) == RestoredPlaybackPlayer::ActiveTab {
            self.activate_tab_player(self.active_tab, cx);
        }
        match kind {
            InertKind::Restored => self.play_restored_inert(inert, window, cx),
            InertKind::PendingOpen => self.play_pending_inert(inert, window, cx),
        }
    }

    fn play_restored_inert(&mut self, inert: InertTab, window: &mut Window, cx: &mut Context<Self>) {
        let (video, start, replay_at_end) = restored_launch(&inert);
        let pl = player(cx);
        pl.update(cx, |p, cx| {
            p.reset_queue();
            p.play_restored(video, start, replay_at_end, cx);
        });
        let route = Route::Watch { id: inert.video_id.clone(), playlist: inert.playlist.clone(), start: None };
        self.route = route.clone();
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.route = route.clone();
            tab.inert = None;
        }
        self.inert = None;
        self.history.clear();
        self.forward.clear();
        crate::ui::slot::clear_slot(cx);
        self.page = build_page(&route, window, cx);
        if !self.independent_tab_playback {
            self.shared_load_owner = self.tabs.get(self.active_tab).map(|t| t.id);
        }
        self.note_video_page();
        window.set_window_title(&format!("{} - RustTube", self.route.title()));
        window.focus(&self.focus, cx);
        self.publish_pending_media(cx);
        self.capture_session_snapshot(cx);
        cx.notify();
    }

    fn play_pending_inert(&mut self, inert: InertTab, window: &mut Window, cx: &mut Context<Self>) {
        // Ordinary Play keeps ordinary resume rules and the launch timestamp:
        // WatchPage::new decides whether to call Player::play or seek the same
        // video, with the original history preserved for Back/Forward.
        let route = inert.route();
        if let Route::Watch { id, start, .. } = &route {
            let pl = player(cx);
            let same_video = pl.read(cx).video.as_ref().is_some_and(|v| v.id == *id);
            if same_video {
                // Duplicate video ID across tabs: explicit Play must release a
                // prepared paused engine, restart an ended/errored one, or keep a
                // playing engine going rather than looking like a no-op.
                let p = pl.read(cx);
                let action = same_video_play_action(p.eof, p.error.is_some(), p.paused);
                let current = p.video.clone();
                pl.update(cx, |p, cx| {
                    match action {
                        SameVideoPlayAction::KeepPlaying => {}
                        SameVideoPlayAction::Unpause => {
                            p.set_paused(false, cx);
                        }
                        SameVideoPlayAction::Restart => {
                            if let Some(video) = current {
                                p.reset_queue();
                                p.play(video, *start, cx);
                            }
                        }
                    }
                    cx.notify();
                });
            }
        }
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.route = route.clone();
            tab.inert = None;
        }
        self.inert = None;
        self.route = route.clone();
        crate::ui::slot::clear_slot(cx);
        self.page = build_page(&route, window, cx);
        if !self.independent_tab_playback {
            self.shared_load_owner = self.tabs.get(self.active_tab).map(|t| t.id);
        }
        self.note_video_page();
        window.set_window_title(&format!("{} - RustTube", self.route.title()));
        window.focus(&self.focus, cx);
        self.publish_pending_media(cx);
        self.capture_session_snapshot(cx);
        cx.notify();
    }

    fn sign_in_pending(&self, attempt: u64) -> bool {
        self.login.attempt == attempt && matches!(self.dialog, Some(Dialog::SignIn))
    }

    fn open_sign_in_browser(&self, cx: &mut Context<Self>) {
        let Some(code) = &self.login.code else { return };
        let url = code.sign_in_url();
        let attempt = self.login.attempt;
        cx.spawn(async move |this, cx| {
            if let Err(error) = blocking(move || open::that_detached(url.as_str())).await {
                let _ = this.update(cx, |this, cx| {
                    if this.sign_in_pending(attempt) {
                        toast(cx, tf!("Could not open link: {0}", crate::ui::friendly_error(&error.to_string())));
                    }
                });
            }
        })
        .detach();
    }

    fn start_sign_in(&mut self, cx: &mut Context<Self>) {
        use crate::api::auth::{self, PollResult};
        use std::time::{Duration, Instant};
        self.login.attempt += 1;
        let attempt = self.login.attempt;
        self.login.code = None;
        self.login.error = None;
        self.dialog = Some(Dialog::SignIn);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let fail = |this: &WeakEntity<Self>, cx: &mut AsyncApp, msg: String| {
                let _ = this.update(cx, |t, cx| {
                    if t.sign_in_pending(attempt) {
                        t.login.error = Some(msg);
                        cx.notify();
                    }
                });
            };
            let dc = match blocking(auth::start_login).await {
                Ok(dc) => dc,
                Err(e) => return fail(&this, cx, crate::ui::friendly_error(&e.to_string())),
            };
            let deadline = Instant::now() + Duration::from_secs(dc.expires_in);
            let mut interval = dc.interval.max(3);
            let started = this
                .update(cx, |t, cx| {
                    if !t.sign_in_pending(attempt) {
                        return false;
                    }
                    t.login.code = Some(dc.clone());
                    t.open_sign_in_browser(cx);
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !started {
                return;
            }
            let mut errors = 0;
            loop {
                cx.background_executor().timer(Duration::from_secs(interval)).await;
                let waiting = this
                    .update(cx, |t, _| t.sign_in_pending(attempt))
                    .unwrap_or(false);
                if !waiting {
                    return;
                }
                if Instant::now() > deadline {
                    return fail(&this, cx, t("The code expired. Try again.").into());
                }
                let d = dc.clone();
                match blocking(move || auth::poll_login(&d)).await {
                    Ok(PollResult::Pending) => errors = 0,
                    Ok(PollResult::SlowDown) => interval += 2,
                    Ok(PollResult::Approved(grant)) => {
                        let activated = this
                            .update(cx, |t, cx| {
                                if !t.sign_in_pending(attempt) {
                                    return false;
                                }
                                let acc = grant.activate();
                                t.dialog = None;
                                t.login.code = None;
                                t.reload_page = true;
                                toast(cx, tf!("Signed in as {0}", acc.name));
                                cx.notify();
                                true
                            })
                            .unwrap_or(false);
                        if !activated {
                            return;
                        }
                        // bring the account's history and subscriptions to this device
                        let _ = cx.update(|cx| super::history::refresh_current(cx, false));
                        let _ = blocking(auth::sync_search_history).await;
                        let res = blocking(auth::sync_subscriptions).await;
                        let _ = this.update(cx, |t, cx| {
                            if let Ok((added, removed)) = res {
                                if added > 0 {
                                    toast(cx, tf!("Added {0} subscriptions from your account", added));
                                }
                                if added > 0 || removed > 0 {
                                    t.reload_page = true;
                                    cx.notify();
                                }
                            }
                        });
                        return;
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        // network hiccups don't end the sign-in; a refusal from Google does
                        errors += 1;
                        let refused = msg.contains("expired") || msg.contains("cancelled") || msg.contains("failed");
                        if !refused && errors < 4 {
                            continue;
                        }
                        return fail(&this, cx, crate::ui::friendly_error(&msg));
                    }
                }
            }
        })
        .detach();
    }

    fn start_web_sign_in(&mut self, cx: &mut Context<Self>) {
        use std::sync::atomic::{AtomicBool, Ordering};
        if let Some(c) = self.web_login.cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        self.web_login.attempt += 1;
        let attempt = self.web_login.attempt;
        let cancel = Arc::new(AtomicBool::new(false));
        self.web_login.cancel = Some(cancel.clone());
        let ready = Arc::new(AtomicBool::new(false));
        self.web_login.channel_ready = ready.clone();
        let confirmed = Arc::new(AtomicBool::new(false));
        self.web_login.channel_confirmed = confirmed.clone();
        self.web_login.error = None;
        self.web_login.browser = crate::api::web::browser_name();
        self.dialog = Some(Dialog::WebSignIn);
        cx.notify();
        // closing the dialog any way at all stops the sign-in and closes the browser
        let watch = cancel.clone();
        let channel_ready = ready.clone();
        cx.spawn(async move |this, cx| {
            let mut showed_channel = false;
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(700)).await;
                if watch.load(Ordering::Relaxed) { return; }
                let changed = !showed_channel && channel_ready.load(Ordering::Relaxed);
                let open = this.update(cx, |t, cx| {
                    let open = t.web_login.attempt == attempt && matches!(t.dialog, Some(Dialog::WebSignIn));
                    if open && changed { cx.notify(); }
                    open
                }).unwrap_or(false);
                if !open {
                    watch.store(true, Ordering::Relaxed);
                    return;
                }
                showed_channel |= changed;
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let c2 = cancel.clone();
            let res = blocking(move || crate::api::web::browser_sign_in(c2, ready, confirmed)).await;
            let _ = this.update(cx, |t, cx| {
                if t.web_login.attempt != attempt {
                    return;
                }
                t.web_login.cancel = None;
                match res {
                    Ok(name) => {
                        if matches!(t.dialog, Some(Dialog::WebSignIn)) {
                            t.dialog = None;
                        }
                        toast(cx, tf!("Connected as {0}. What you watch now shows in your YouTube history.", name));
                        super::history::refresh_current(cx, false);
                        super::notifications::sync_badge(cx, false);
                        cx.refresh_windows();
                    }
                    Err(e) => {
                        if !cancel.load(Ordering::Relaxed) {
                            t.web_login.error = Some(crate::ui::friendly_error(&format!("{e:#}")));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_web_sign_in(&self, cx: &mut Context<Self>) -> AnyElement {
        use std::sync::atomic::Ordering;
        let p = pal(cx);
        let browser = self.web_login.browser.clone().unwrap_or_else(|| "browser".into());
        let mut col = div().flex().flex_col().gap_4().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(icon("history").size_6().text_color(p.text))
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Connect your YouTube history"))),
        );
        let cookies_link = div()
            .id("wsi-cookies")
            .text_xs()
            .text_color(p.link)
            .cursor_pointer()
            .hover(|s| s.underline())
            .child(t("Use a cookies.txt file instead"))
            .on_click(|_, _, cx| import_web_cookies(cx));
        let cancel = pill("wsi-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
            if let Some(c) = this.web_login.cancel.take() {
                c.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            this.dialog = None;
            cx.notify();
        }));
        if let Some(err) = &self.web_login.error {
            col = col.child(div().text_sm().text_color(p.text2).child(err.clone())).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(cookies_link)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(cancel)
                            .child(pill("wsi-retry", Some("refresh-cw"), "Try again", cx).on_click(cx.listener(|this, _, _, cx| this.start_web_sign_in(cx)))),
                    ),
            );
        } else if self.web_login.channel_ready.load(Ordering::Relaxed) {
            let confirmed = self.web_login.channel_confirmed.load(Ordering::Relaxed);
            col = col
                .child(div().text_sm().text_color(p.text2).child(t(
                    "In the browser, open your YouTube profile menu and choose the channel for your watch history, then close the browser window.",
                )))
                .child(div().flex().flex_wrap().justify_end().gap_2().child(cancel).child(
                    pill("wsi-use-channel", None, if confirmed { "Waiting for sign-in…" } else { "Use current YouTube channel" }, cx)
                        .when(!confirmed, |button| button.on_click(cx.listener(|this, _, _, cx| {
                            this.web_login.channel_confirmed.store(true, Ordering::Relaxed);
                            cx.notify();
                        }))),
                ));
        } else {
            col = col
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .text_sm()
                        .text_color(p.text2)
                        .child(tf!("Sign in to YouTube in the {0} window that opened.", browser))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text3)
                                .child(t("Videos you watch in RustTube then show in your YouTube history, and your phone and TV resume them where you stopped. The window uses its own empty profile, which is deleted afterwards.")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text3)
                                .child(t("If Google says the browser or app may not be secure, use a cookies.txt file exported from a browser where you're signed in.")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().flex().items_center().gap_2().child(spinner(cx)).child(div().text_xs().text_color(p.text3).child(t("Waiting for sign-in…"))))
                        .child(cancel),
                )
                .child(cookies_link);
        }
        col.into_any_element()
    }

    fn render_sign_in(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let cancel = pill("si-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
            this.dialog = None;
            cx.notify();
        }));
        let mut col = div().flex().flex_col().gap_4().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(icon("circle-user").size_6().text_color(p.text))
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Sign in to YouTube"))),
        );
        if let Some(err) = &self.login.error {
            col = col.child(div().text_sm().text_color(p.text2).child(err.clone())).child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .child(cancel)
                    .child(pill("si-retry", Some("refresh-cw"), "Try again", cx).on_click(cx.listener(|this, _, _, cx| this.start_sign_in(cx)))),
            );
        } else if let Some(dc) = &self.login.code {
            let code = dc.user_code.clone();
            col = col
                .child(div().text_sm().text_color(p.text2).child(t("Google opened in your browser with this code filled in. Pick your account and allow access.")))
                .child(
                    div()
                        .id("si-code")
                        .flex()
                        .items_center()
                        .justify_center()
                        .py_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(p.border)
                        .bg(p.bg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(p.hover))
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text)
                        .child(code.clone())
                        .on_click(move |_, _, cx| copy_to_clipboard(code.clone(), cx)),
                )
                .child(div().text_xs().text_color(p.text3).child(tf!(
                    "On another device, go to {0} and enter the code",
                    crate::api::auth::DeviceCode::manual_url()
                )))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .child(div().text_xs().text_color(p.text3).child(t("Waiting for approval…")))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(cancel)
                                .child(pill("si-open", Some("external-link"), "Open browser", cx).bg(p.link).text_color(white()).on_click(
                                    cx.listener(|this, _, _, cx| this.open_sign_in_browser(cx)),
                                )),
                        ),
                );
        } else {
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().flex().items_center().gap_3().child(spinner(cx)).child(div().text_sm().text_color(p.text2).child(t("Getting a code…"))))
                    .child(cancel),
            );
        }
        col.into_any_element()
    }

    fn set_incognito_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        if crate::incognito::active() == on {
            return;
        }
        cx.set_global(OpenMenu(None));
        crate::player::preview::stop(cx);
        self.dialog = None;
        self.drawer_open = false;
        self.dl_panel = false;
        self.show_suggestions = false;
        self.sel_suggestion = None;
        self.history_suggestions.clear();
        self.suggestions.clear();
        self.pending_watch_sync = None;
        if let Some(pip) = crate::ui::pip::handle(cx) {
            let _ = pip.update(cx, |_, window, cx| crate::ui::pip::close(window, cx));
        }
        crate::ui::music::set(false, cx);
        // Stop playback before toggling so entering Incognito flushes the normal
        // session's final progress/ping and exiting drops Incognito playback silently.
        let active_player = player(cx);
        let mut players: Vec<Entity<Player>> = vec![active_player];
        for tab in &self.tabs {
            if let Some(p) = &tab.player {
                if !players.contains(p) {
                    players.push(p.clone());
                }
            }
        }
        for p in players {
            p.update(cx, |pl, cx| pl.stop(cx));
        }
        self.shared_load_owner = None;
        crate::incognito::set(on);
        crate::ui::notifications::sync_badge(cx, false);
        self.history.clear();
        self.forward.clear();
        self.yt_playlists = None;
        self.yt_playlist_session = None;
        self.yt_saved.clear();
        self.favorite_membership = None;
        self.sidebar_cache = None;
        for tab in &mut self.tabs {
            tab.page = None;
            tab.history.clear();
            tab.forward.clear();
            tab.playback = None;
            tab.inert = None;
            if matches!(tab.route, Route::Watch { .. } | Route::Shorts(_) | Route::LocalPlaylist(_)) {
                tab.route = Route::Home;
            }
        }
        if matches!(self.route, Route::Watch { .. } | Route::Shorts(_) | Route::LocalPlaylist(_)) {
            self.route = Route::Home;
        }
        self.inert = None;
        self.rebuild_page = true;
        self.publish_pending_media(cx);
        super::history::refresh_current(cx, false);
        toast(cx, t(if on { "Incognito mode is on" } else { "Incognito mode is off" }));
        cx.notify();
        cx.refresh_windows();
    }

    /// The account's avatar, or the "Sign in" button (just its icon when `compact`).
    fn account_button(&mut self, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        if crate::incognito::active() {
            return div()
                .id("account-incognito")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size_9()
                .ml_2()
                .rounded_full()
                .bg(p.chip)
                .border_1()
                .border_color(p.border)
                .cursor_pointer()
                .hover(move |s| s.bg(p.hover))
                .child(icon("incognito").size_5().text_color(p.text))
                .on_click(|ev, window, cx| {
                    let items = vec![
                        MenuItem::new("incognito", t("You're incognito"), |_, _| {}),
                        MenuItem::new("settings", t("Settings"), |window, cx| navigate(Route::Settings, window, cx)),
                        MenuItem::new("incognito", t("Turn off Incognito"), |_, cx| set_incognito(false, cx)),
                    ];
                    open_menu(ev.position(), items, window, cx);
                })
                .into_any_element();
        }
        if !crate::api::auth::signed_in() {
            return div()
                .id("sign-in")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .gap_2()
                .h_9()
                .when(compact, |d| d.w_9())
                .when(!compact, |d| d.px_3())
                .ml_2()
                .rounded_full()
                .border_1()
                .border_color(p.border)
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.link)
                .cursor_pointer()
                .hover(move |s| s.bg(p.hover))
                .child(icon("circle-user").size_5().text_color(p.link))
                .when(!compact, |d| d.child(t("Sign in")))
                .when(compact, |d| d.tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new(t("Sign in")).build(window, cx)))
                .on_click(cx.listener(|this, _, _, cx| this.start_sign_in(cx)))
                .into_any_element();
        }
        let acc = crate::api::auth::account().unwrap_or_default();
        div()
            .id("account")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size_10()
            .ml_1()
            .rounded_full()
            .cursor_pointer()
            .hover(move |s| s.bg(p.hover))
            .child(crate::ui::avatar(acc.avatar.as_deref(), px(30.), &acc.name, cx))
            .on_click(move |ev, window, cx| open_account_menu(ev.position(), window, cx))
            .into_any_element()
    }

    pub fn go(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        self.go_inner(route, false, PlaybackIntent::Ordinary, window, cx);
    }

    /// `keep_playing` is set only by the explicit Miniplayer action, which must
    /// still minimize even when automatic minimization is turned off.
    fn go_inner(
        &mut self,
        route: Route,
        keep_playing: bool,
        intent: PlaybackIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // items without a known channel/video/playlist have nothing to open
        match &route {
            Route::Channel(id) | Route::Playlist(id) | Route::Watch { id, .. } if id.is_empty() => return,
            _ => {}
        }
        cx.set_global(OpenMenu(None));
        crate::player::preview::stop(cx);
        crate::ui::image_cache::on_navigate(cx);
        self.drawer_open = false;
        if route == self.route {
            if let Route::Watch { id, playlist: None, .. } = &route {
                if intent == PlaybackIntent::Ordinary && self.inert.is_none() {
                    let active = player(cx);
                    if active.read(cx).video.as_ref().is_some_and(|video| &video.id == id) {
                        // Shuffle has the same route as a plain link. Reuse the
                        // page and media, but let the standalone open own the queue.
                        active.update(cx, |p, cx| p.detach_watch_queue(cx));
                    }
                }
            }
            // re-navigating to the same place refreshes it (like clicking Home again)
            if !matches!(route, Route::Watch { .. }) {
                crate::ui::slot::clear_slot(cx);
                self.page = build_page(&route, window, cx);
                cx.notify();
            }
            return;
        }
        crate::ui::slot::clear_slot(cx);
        if cx.global::<UiState>().fullscreen && !matches!(route, Route::Watch { .. } | Route::Shorts(_)) {
            exit_fullscreen(window, cx);
        }
        // youtube.com empties the search box when you go back to Home
        if route == Route::Home && !self.search.read(cx).value().is_empty() {
            self.search.update(cx, |s, cx| s.set_value("", window, cx));
        }
        // While a restore prompt is still pending, an arriving link also stays
        // inert until the user decides (#150). Deferred mode keeps the placeholder
        // until Play; paused-page mode prepares the page paused when current.
        let open_mode = store::settings_snapshot().video_open_mode;
        let was_explicit_miniplayer = self.explicit_miniplayer;
        let pending_inert = {
            let next_key = &mut self.next_inert_key;
            watch_open_inert(
                &route,
                open_mode,
                self.session_pending.is_some(),
                intent,
                || next_pending_key(next_key),
            )
        };
        let destination_pending = pending_inert.as_ref().is_some_and(|i| i.kind == InertKind::PendingOpen);
        // Deferred opens build only the inert placeholder: no WatchPage, player,
        // stream resolution or loadfile. Paused-page opens prepare the normal page.
        let page = match &pending_inert {
            Some(inert) => Self::inert_page(inert, cx),
            None => build_page_for_open(&route, open_mode, intent, window, cx),
        };
        let old_route = std::mem::replace(&mut self.route, route);
        let old_page = std::mem::replace(&mut self.page, page);
        let old_inert = std::mem::replace(&mut self.inert, pending_inert.clone());
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.route = self.route.clone();
            tab.inert = pending_inert.clone();
            if pending_inert.is_some() {
                tab.playback = None;
            }
        }
        pause_short_on_leave(&old_route, &self.route, cx);
        if !destination_pending {
            self.note_video_page();
        }
        // Keep the outgoing tab's state before any stop/replacement. A pending
        // destination represents the new video, not the outgoing tab's playback.
        if old_inert.is_none() && !destination_pending {
            if let Route::Watch { id, .. } = &old_route {
                let id = id.clone();
                self.remember_tab_video(&id, cx);
            }
        }
        if !keep_playing && old_inert.is_none() {
            let new_route = self.route.clone();
            self.stop_on_leave(&old_route, &new_route, cx);
        }
        if !keep_playing && destination_pending && old_inert.is_none() {
            let active = player(cx);
            let matches_old = matches!(&old_route, Route::Watch { id, .. } if active.read(cx).video.as_ref().is_some_and(|v| &v.id == id));
            let pip = crate::ui::pip::owner(cx).as_ref() == Some(&active);
            let music = super::music::on(cx);
            if stops_outgoing_for_pending(
                &old_route,
                old_inert.is_some(),
                destination_pending,
                keep_playing,
                matches_old,
                was_explicit_miniplayer,
                pip,
                music,
                false,
            ) {
                self.stop_shared_video(cx);
            }
        }
        // Don't keep stale watch pages in history for the same video
        self.history.push(HistoryEntry { route: old_route, page: old_page, inert: old_inert });
        if self.history.len() > 40 {
            self.history.remove(0);
        }
        self.forward.clear();
        if !self.independent_tab_playback && self.inert.is_none() {
            if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
                self.shared_load_owner = self.tabs.get(self.active_tab).map(|t| t.id);
            } else if player(cx).read(cx).video.is_none() {
                self.shared_load_owner = None;
            }
        }
        // a new page starts a new run of background tabs
        self.bg_opened = (0, 0);
        window.set_window_title(&format!("{} - RustTube", self.route.title()));
        window.focus(&self.focus, cx);
        self.publish_pending_media(cx);
        self.capture_session_snapshot(cx);
        cx.notify();
    }

    // ───── tabs ─────

    pub fn new_tab(&mut self, route: Route, switch: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.new_tab_inner(route, switch, false, window, cx);
    }

    fn new_tab_inner(
        &mut self,
        route: Route,
        switch: bool,
        from_notification: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &route {
            Route::Channel(id) | Route::Playlist(id) | Route::Watch { id, .. } if id.is_empty() => return,
            _ => {}
        }
        cx.set_global(OpenMenu(None));
        // opening any tab (including in the background) leaves the hovered
        // thumbnail's inline preview behind
        crate::player::preview::stop(cx);
        if self.tabs.len() >= MAX_TABS {
            toast(cx, tf!("You can have up to {0} tabs open", MAX_TABS));
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let open_mode = store::settings_snapshot().video_open_mode;
        let pending_inert = {
            let next_key = &mut self.next_inert_key;
            new_tab_pending_inert(
                &route,
                open_mode,
                self.session_pending.is_some(),
                from_notification,
                || next_pending_key(next_key),
            )
        };
        let mut tab = Tab::new(id, route, false);
        tab.inert = pending_inert;
        // right after the current tab, like a browser; tabs opened in the
        // background one after another line up in the order they were opened
        let current = self.tabs.get(self.active_tab).map(|t| t.id).unwrap_or(0);
        let after = if !switch && self.bg_opened.0 == current { self.bg_opened.1 } else { 0 };
        let at = (self.active_tab + 1 + after).min(self.tabs.len());
        self.tabs.insert(at, tab);
        self.bg_opened = if switch { (0, 0) } else { (current, after + 1) };
        if switch {
            self.switch_tab(at, window, cx);
        } else {
            toast(cx, t("Opened in a new tab"));
            self.capture_session_snapshot(cx);
            cx.notify();
        }
    }

    /// The confirm dialog's button. Its action runs once this view is no longer being
    /// updated: actions that refresh the pages (clearing the watch history) update this
    /// view, which GPUI refuses from inside its own update and closed the app (#503).
    fn confirm_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Dialog::Confirm { on_confirm, .. }) = self.dialog.take() {
            window.defer(cx, move |window, cx| on_confirm(window, cx));
        }
        cx.notify();
    }

    pub fn switch_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_tab_with_mode(index, store::settings_snapshot().video_open_mode, window, cx);
    }

    fn switch_tab_with_mode(
        &mut self,
        index: usize,
        open_mode: store::VideoOpenMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.tabs.len() || index == self.active_tab {
            return;
        }
        let old_route = self.route.clone();
        let old_was_inert = self.inert.is_some();
        let was_explicit_miniplayer = self.explicit_miniplayer;
        let next = self.tabs[index].clone();
        let next_id = next.id;
        let activation = next
            .inert
            .as_ref()
            .map(|inert| inert_activation(open_mode, self.session_pending.is_some(), &inert.route(), inert.kind))
            .unwrap_or(InertActivation::KeepPlaceholder);
        let will_materialize = activation != InertActivation::KeepPlaceholder;
        let next_pending = !will_materialize && next.inert.as_ref().is_some_and(|i| i.kind == InertKind::PendingOpen);
        cx.set_global(OpenMenu(None));
        crate::player::preview::stop(cx);
        crate::ui::image_cache::on_navigate(cx);
        self.drawer_open = false;
        // park the shown tab
        let cur = &mut self.tabs[self.active_tab];
        cur.route = self.route.clone();
        cur.page = Some(self.page.clone());
        cur.history = std::mem::take(&mut self.history);
        cur.forward = std::mem::take(&mut self.forward);
        cur.inert = self.inert.take();
        if self.independent_tab_playback {
            player(cx).update(cx, |p, cx| {
                p.end_boost();
                p.set_foreground(false, cx);
            });
            self.space_down = false;
            self.pending_watch_sync = None;
        }
        // Never infer playback state for an inert pending/restored tab from the
        // active engine, even when a duplicate video ID is still loaded there.
        if cur.inert.is_none() {
            if let Route::Watch { id, .. } = &cur.route {
                let id = id.clone();
                let pl = player(cx).read(cx);
                cur.playback = pl
                    .video
                    .as_ref()
                    .filter(|v| v.id == id)
                    .map(|v| tab_playback_from_player(&pl, v));
            }
        }
        // Switching to an inert pending destination in shared mode stops an
        // outgoing watch load that would otherwise have been replaced by it.
        if next_pending {
            let active = player(cx);
            let matches_old = matches!(&old_route, Route::Watch { id, .. } if active.read(cx).video.as_ref().is_some_and(|v| &v.id == id));
            let pip = crate::ui::pip::owner(cx).as_ref() == Some(&active);
            let music = super::music::on(cx);
            if stops_outgoing_for_pending(
                &old_route,
                old_was_inert,
                true,
                false,
                matches_old,
                was_explicit_miniplayer,
                pip,
                music,
                self.independent_tab_playback,
            ) {
                self.stop_shared_video(cx);
            }
        }
        // a tab that left its watch page keeps the video it owned, so closing
        // it can still stop that video
        // and show the other one
        self.active_tab = index;
        if let Some(inert) = next.inert.clone() {
            if !will_materialize {
                // Restored/playlist/pending placeholder: no player allocation or media fetch.
                self.inert = Some(inert.clone());
                self.route = next.route;
                self.history = next.history;
                self.forward = next.forward;
                if inert.kind == InertKind::PendingOpen {
                    self.tabs[index].playback = None;
                }
                self.page = match next.page.clone() {
                    Some(page) => page,
                    None => {
                        let page = Self::inert_page(&inert, cx);
                        self.tabs[index].page = Some(page.clone());
                        page
                    }
                };
                crate::ui::slot::clear_slot(cx);
                window.set_window_title(&format!("{} - RustTube", self.route.title()));
                window.focus(&self.focus, cx);
                self.publish_pending_media(cx);
                self.capture_session_snapshot(cx);
                cx.notify();
                return;
            }
            // Paused-page mode activates the selected restored/pending Watch tab
            // lazily: bind its independent player first, then materialize paused.
            if self.independent_tab_playback {
                self.activate_tab_player(index, cx);
            }
            self.route = next.route.clone();
            self.history = next.history;
            self.forward = next.forward;
            self.materialize_active_inert(&inert, activation, window, cx);
            if cx.global::<UiState>().fullscreen && !matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
                exit_fullscreen(window, cx);
            }
            if !self.independent_tab_playback && !old_was_inert {
                let new_route = self.route.clone();
                self.stop_on_leave(&old_route, &new_route, cx);
            }
            window.set_window_title(&format!("{} - RustTube", self.route.title()));
            window.focus(&self.focus, cx);
            self.publish_pending_media(cx);
            self.capture_session_snapshot(cx);
            cx.notify();
            return;
        }
        self.inert = None;
        if self.independent_tab_playback {
            self.activate_tab_player(index, cx);
        }
        self.route = next.route;
        self.history = next.history;
        self.forward = next.forward;
        // a watch page for another video than the one playing is built again,
        // which starts its video (the same as going back to it); in shared mode
        // the same video also reloads destination state when another tab owns it.
        let playing = player(cx).read(cx).video.as_ref().map(|v| v.id.clone());
        let playing_matches = matches!(&self.route, Route::Watch { id, .. } if playing.as_deref() == Some(id.as_str()));
        let mut stale = matches!(&self.route, Route::Watch { .. }) && !playing_matches;
        if shared_same_video_owner_changed(
            self.independent_tab_playback,
            playing_matches,
            self.shared_load_owner,
            next_id,
        ) {
            stale = true;
        }
        let mut following_player = false;
        if self.independent_tab_playback {
            if let (true, Some(id), Route::Watch { playlist, .. }) = (stale, playing.as_ref(), &self.route) {
                self.route = Route::Watch { id: id.clone(), playlist: playlist.clone(), start: None };
                following_player = true;
            }
            stale |= matches!(&self.route, Route::Shorts(_)) && playing.is_none();
        }
        let mut saved_paused = None;
        let mut resumed = None;
        if stale && !following_player {
            // put back this displaced tab's queue, raw saved position (including
            // zero), pause intent and restored launch policy into the first load
            if let Some(restore) = displaced_tab_restore(&self.route, next.playback.as_ref()) {
                player(cx).update(cx, |p, _| p.replace_queue(restore.queue.clone(), restore.queue_pos));
                apply_displaced_start(&mut self.route, &restore);
                saved_paused = Some(restore.paused);
                resumed = Some(restore.resume());
            }
        }
        let prepare_paused = activation_prepares_paused(
            open_mode,
            &self.route,
            saved_paused,
            stale,
            next.page.is_none(),
        );
        self.page = match next.page {
            Some(p) if !stale => {
                if let Ok(watch_page) = p.clone().downcast::<watch::WatchPage>() {
                    watch_page.update(cx, |page, cx| page.ensure_loaded(cx));
                }
                p
            }
            _ => {
                if following_player {
                    build_page_from_player(&self.route, WatchQueueOpen::FollowPlayer, window, cx)
                } else if stale && resumed.is_some() {
                    build_page_resumed(&self.route.clone(), prepare_paused, resumed, window, cx)
                } else if prepare_paused {
                    build_page_with_pause(&self.route.clone(), true, window, cx)
                } else {
                    build_page(&self.route.clone(), window, cx)
                }
            }
        };
        if matches!(self.route, Route::Shorts(_)) {
            if let Ok(page) = self.page.clone().downcast::<shorts::ShortsPage>() {
                page.update(cx, |page, cx| page.resume(cx));
            }
        }
        if !self.independent_tab_playback && self.inert.is_none() {
            if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
                self.shared_load_owner = Some(next_id);
            } else if player(cx).read(cx).video.is_none() {
                self.shared_load_owner = None;
            }
        }
        crate::ui::slot::clear_slot(cx);
        if cx.global::<UiState>().fullscreen && !matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
            exit_fullscreen(window, cx);
        }
        self.note_video_page();
        // with independent playback the old tab keeps its own player running in
        // the background; the mini player setting only covers the shared player.
        // An inert placeholder never owned the shared engine, so don't stop an
        // unrelated mini-player video when leaving it.
        if !self.independent_tab_playback && !old_was_inert {
            let new_route = self.route.clone();
            self.stop_on_leave(&old_route, &new_route, cx);
        }
        window.set_window_title(&format!("{} - RustTube", self.route.title()));
        window.focus(&self.focus, cx);
        self.publish_pending_media(cx);
        self.capture_session_snapshot(cx);
        cx.notify();
    }

    fn activate_tab_player(&mut self, index: usize, cx: &mut Context<Self>) {
        self.tabs[index].last_active = std::time::Instant::now();
        let selected = self.tabs[index].player.get_or_insert_with(|| new_tab_player(cx)).clone();
        set_active_player(selected.clone(), cx);
        selected.update(cx, |p, cx| p.set_foreground(true, cx));
        self.had_mini_video = Self::mini_video(selected.read(cx)).is_some();
        self.player_observer = Self::observe_current_player(&selected, cx);
        self.main_view = cx.new(|cx| PlayerView::new(selected.clone(), false, cx));
        self.mini_view = cx.new(|cx| PlayerView::new(selected.clone(), true, cx));

        let pip = crate::ui::pip::owner(cx);
        let mut running: Vec<_> = self.tabs.iter().enumerate().filter_map(|(i, tab)| {
            let player = tab.player.as_ref()?;
            (i != index && player.read(cx).has_engine()).then(|| (tab.last_active, i, player.clone()))
        }).collect();
        running.sort_by_key(|(last_active, _, player)| (pip.as_ref() == Some(player), *last_active));
        let excess = running.len().saturating_sub(MAX_BACKGROUND_PLAYERS);
        for (_, i, player) in running.into_iter().take(excess) {
            let playback = player.read(cx);
            if let Some(video) = &playback.video {
                let tab = &mut self.tabs[i];
                if matches!(&tab.route, Route::Watch { id, .. } if id != &video.id) {
                    tab.route = Route::Watch { id: video.id.clone(), playlist: None, start: None };
                }
                tab.playback = Some(tab_playback_from_player(&playback, video));
            }
            player.update(cx, |p, cx| p.release_tab_engine(cx));
        }
    }

    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.bg_opened = (0, 0);
        if self.tabs.len() < 2 || index >= self.tabs.len() || self.tabs[index].pinned {
            return;
        }
        if index == self.active_tab {
            // show the neighbour first, then drop this one
            let to = if index + 1 < self.tabs.len() { index + 1 } else { index - 1 };
            self.switch_tab(to, window, cx);
        }
        let tab = self.tabs.remove(index);
        if self.shared_load_owner == Some(tab.id) {
            self.shared_load_owner = None;
        }
        let closed_video = tab.playback.as_ref().map(|p| p.id.clone());
        let had_own_player = tab.player.is_some();
        if let Some(player) = tab.player {
            if crate::ui::pip::owner(cx).as_ref() == Some(&player) {
                if let Some(pip) = crate::ui::pip::handle(cx) {
                    let _ = pip.update(cx, |_, window, cx| crate::ui::pip::close(window, cx));
                }
            }
            player.update(cx, |p, cx| p.release_tab_engine(cx));
        }
        // A shared player has no player on the tab: when the closed tab owned the
        // video still showing in the mini player, stop that video too.
        if !had_own_player {
            let playing = player(cx).read(cx).video.as_ref().map(|v| v.id.clone());
            if stops_closed_tab(
                store::settings_snapshot().miniplayer_on_leave,
                &self.route,
                closed_video.as_deref(),
                playing.as_deref(),
            ) {
                self.stop_shared_video(cx);
            }
        }
        if index < self.active_tab {
            self.active_tab -= 1;
        }
        self.capture_session_snapshot(cx);
        cx.notify();
    }

    /// Committed tab reorder used by tab UI/acceptance and snapshot capture.
    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) -> bool {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return false;
        }
        let active_id = self.tabs.get(self.active_tab).map(|t| t.id);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        if let Some(id) = active_id {
            self.active_tab = self.tabs.iter().position(|t| t.id == id).unwrap_or(0);
        }
        self.bg_opened = (0, 0);
        self.capture_session_snapshot(cx);
        cx.notify();
        true
    }

    fn cycle_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        if n > 1 {
            let i = (self.active_tab as isize + step).rem_euclid(n) as usize;
            self.switch_tab(i, window, cx);
        }
    }

    /// A short name for a tab's page.
    /// A tab's label. A background tab's video isn't the one playing, and a channel
    /// may not be subscribed: both fall back to the titles seen this session (#386).
    fn tab_label(route: &Route, tab_player: Option<&Entity<Player>>, cx: &App) -> String {
        match route {
            Route::Watch { id, .. } => {
                let playing = |p: &Entity<Player>| {
                    p.read(cx).video.as_ref().filter(|v| &v.id == id && !v.title.is_empty()).map(|v| v.title.clone())
                };
                let title = playing(&player(cx)).or_else(|| tab_player.and_then(playing));
                if let Some(title) = &title {
                    remember_title(id, title);
                }
                title.or_else(|| known_title(id)).unwrap_or_else(|| t("Video").into())
            }
            Route::Channel(id) => store::subscriptions()
                .into_iter()
                .find(|s| &s.channel_id == id)
                .map(|s| s.name)
                .or_else(|| known_title(id))
                .unwrap_or_else(|| t("Channel").into()),
            r => r.title(),
        }
    }

    fn tab_icon(route: &Route) -> &'static str {
        match route {
            Route::Home | Route::Explore(_) => "house",
            Route::Shorts(_) => "zap",
            Route::Subscriptions | Route::Channels => "tv",
            Route::History => "history",
            Route::Notifications => "bell",
            Route::Library | Route::LocalPlaylist(_) | Route::Playlist(_) => "list-video",
            Route::Search(_) => "search",
            Route::Channel(_) => "circle-user",
            Route::Watch { .. } => "play",
            Route::Settings => "settings",
            Route::Downloads => "download",
        }
    }

    /// Only non-video pins live in `kv("pinned_tabs")`; pinned video descriptors
    /// are stored once in the session snapshot so they never duplicate restored tabs.
    fn save_pinned_tabs(&self) {
        let pinned: Vec<Route> = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                if !t.pinned {
                    return None;
                }
                let route = if i == self.active_tab { self.route.clone() } else { t.route.clone() };
                (!matches!(route, Route::Watch { .. })).then_some(route)
            })
            .collect();
        store::kv_set("pinned_tabs", &serde_json::to_string(&pinned).unwrap_or_default());
    }

    fn toggle_pin_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut changed = false;
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.pinned = !tab.pinned;
            changed = true;
        }
        if changed {
            self.save_pinned_tabs();
            self.capture_session_snapshot(cx);
            cx.notify();
        }
    }

    fn tab_bar_visible(&self) -> bool {
        self.tabs.len() >= 2 || store::settings_snapshot().always_show_tab_bar
    }

    fn render_tabs(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.tab_bar_visible() {
            return None;
        }
        let p = pal(cx);
        let mut strip = div()
            .id("tabs")
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(px(TAB_BAR_HEIGHT))
            .px_3()
            .bg(p.bg)
            .border_b_1()
            .border_color(p.border)
            .overflow_x_scroll();
        for i in 0..self.tabs.len() {
            let active = i == self.active_tab;
            let pinned = self.tabs[i].pinned;
            let route = if active { self.route.clone() } else { self.tabs[i].route.clone() };
            let id = self.tabs[i].id;
            let inert_label = if active { self.inert.as_ref() } else { self.tabs[i].inert.as_ref() }.map(InertTab::display_title);
            let label = inert_label.unwrap_or_else(|| Self::tab_label(&route, self.tabs[i].player.as_ref(), cx));
            strip = strip.child(
                div()
                    .id(("tab", id))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(px(30.))
                    .pl_3()
                    .pr_1()
                    .w(if pinned { px(160.) } else { px(200.) })
                    .rounded_lg()
                    .cursor_pointer()
                    .when(active, |d| d.bg(p.surface2))
                    .when(!active, |d| d.hover(|d| d.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(i) = this.tabs.iter().position(|t| t.id == id) {
                            this.switch_tab(i, window, cx);
                        }
                    }))
                    // middle click closes (unless pinned), like a browser tab
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            if let Some(i) = this.tabs.iter().position(|t| t.id == id) {
                                this.close_tab(i, window, cx);
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let can_close = !pinned && this.tabs.len() > 1;
                            let tab_index = this.tabs.iter().position(|t| t.id == id).unwrap_or(0);
                            let mut items = vec![MenuItem::new(
                                "pin",
                                t(if pinned { "Unpin tab" } else { "Pin tab" }),
                                move |_, cx| {
                                    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                                        app.update(cx, |a, cx| {
                                            if let Some(idx) = a.tabs.iter().position(|t| t.id == id) {
                                                a.toggle_pin_tab(idx, cx);
                                            }
                                        });
                                    }
                                },
                            )];
                            if tab_index > 0 {
                                items.push(MenuItem::new("chevron-left", t("Move tab left"), move |_, cx| {
                                    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                                        app.update(cx, |a, cx| {
                                            if let Some(idx) = a.tabs.iter().position(|t| t.id == id).filter(|idx| *idx > 0) {
                                                a.move_tab(idx, idx - 1, cx);
                                            }
                                        });
                                    }
                                }));
                            }
                            if tab_index + 1 < this.tabs.len() {
                                items.push(MenuItem::new("chevron-right", t("Move tab right"), move |_, cx| {
                                    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                                        app.update(cx, |a, cx| {
                                            if let Some(idx) = a.tabs.iter().position(|t| t.id == id).filter(|idx| *idx + 1 < a.tabs.len()) {
                                                a.move_tab(idx, idx + 1, cx);
                                            }
                                        });
                                    }
                                }));
                            }
                            if can_close {
                                items.push(MenuItem::new("x", t("Close tab"), move |window, cx| {
                                    if let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) {
                                        app.update(cx, |a, cx| {
                                            if let Some(idx) = a.tabs.iter().position(|t| t.id == id) {
                                                a.close_tab(idx, window, cx);
                                            }
                                        });
                                    }
                                }));
                            }
                            open_menu(ev.position, items, window, cx);
                        }),
                    )
                    .child(icon(Self::tab_icon(&route)).size_4().text_color(if active { p.accent } else { p.text2 }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_sm()
                            .text_color(if active { p.text } else { p.text2 })
                            .child(label),
                    )
                    .when(pinned, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(22.))
                                .child(icon("pin").size_3p5().text_color(p.accent)),
                        )
                    })
                    .when(!pinned, |d| {
                        d.child(
                            div()
                                .id(("tab-close", id))
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(22.))
                                .rounded_md()
                                .hover(|d| d.bg(p.hover))
                                .child(icon("x").size_3p5().text_color(p.text2))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(i) = this.tabs.iter().position(|t| t.id == id) {
                                        this.close_tab(i, window, cx);
                                    }
                                })),
                        )
                    }),
            );
        }
        strip = strip.child(
            div()
                .id("tab-new")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(30.))
                .rounded_lg()
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .child(icon("plus").size_4().text_color(p.text2))
                .on_click(cx.listener(|this, _, window, cx| this.new_tab(Route::Home, true, window, cx))),
        );
        Some(strip.into_any_element())
    }

    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.back_inner(false, window, cx);
    }

    /// Restores a back/forward entry, preserving pending/restored placeholder
    /// metadata and applying the current opening mode when rebuilding a Watch
    /// page. Returns the entry to push onto the opposite history stack.
    fn restore_history_entry(
        &mut self,
        entry: HistoryEntry,
        keep_playing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> HistoryEntry {
        crate::ui::slot::clear_slot(cx);
        crate::player::preview::stop(cx);
        let mode = store::settings_snapshot().video_open_mode;
        let old_route = self.route.clone();
        let old_inert = self.inert.clone();
        let was_explicit_miniplayer = self.explicit_miniplayer;
        let HistoryEntry { route: dest_route, page: dest_page, inert: raw_inert } = entry;
        let entry_had_inert = raw_inert.is_some();
        let mut dest_inert = validate_history_inert(raw_inert, &dest_route);
        let invalid_inert_metadata = entry_had_inert && dest_inert.is_none();
        let cur_playing = player(cx).read(cx).video.as_ref().map(|v| v.id.clone());
        let cur_matches = matches!(&dest_route, Route::Watch { id, .. } if cur_playing.as_deref() == Some(id.as_str()));
        let action = history_entry_action(
            &dest_route,
            dest_inert.as_ref().map(|i| i.kind),
            entry_had_inert,
            cur_matches,
            mode,
            self.session_pending.is_some(),
        );
        let (mut convert_to_pending, mut rebuild, mut rebuild_paused, mut materialize) =
            (false, false, false, None);
        match action {
            HistoryTargetAction::Keep | HistoryTargetAction::KeepInert => {}
            HistoryTargetAction::ConvertToPlaceholder => convert_to_pending = true,
            HistoryTargetAction::RebuildPlay => rebuild = true,
            HistoryTargetAction::RebuildPaused => {
                rebuild = true;
                rebuild_paused = true;
            }
            HistoryTargetAction::MaterializeInert(kind) => {
                if let Some(inert) = dest_inert.take() {
                    let activation = match kind {
                        InertKind::Restored => InertActivation::MaterializeRestoredPaused,
                        InertKind::PendingOpen => InertActivation::MaterializePaused,
                    };
                    materialize = Some((inert, activation));
                }
            }
        }
        if convert_to_pending {
            let key = self.fresh_pending_key();
            dest_inert = InertTab::pending(&dest_route, key);
            rebuild = false;
        }
        let destination_pending = dest_inert.as_ref().is_some_and(|i| i.kind == InertKind::PendingOpen);
        let cur_r = std::mem::replace(&mut self.route, dest_route);
        let cur_p = std::mem::replace(&mut self.page, dest_page);
        let cur_inert = std::mem::replace(&mut self.inert, dest_inert.clone());
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            tab.route = self.route.clone();
            tab.inert = self.inert.clone();
            if self.inert.is_some() || materialize.is_some() {
                tab.playback = None;
            }
        }
        pause_short_on_leave(&cur_r, &self.route, cx);
        if self.inert.is_none() {
            self.note_video_page();
        }
        if old_inert.is_none() && !destination_pending {
            if let Route::Watch { id, .. } = &old_route {
                let id = id.clone();
                self.remember_tab_video(&id, cx);
            }
        }
        if !keep_playing && old_inert.is_none() {
            let new_route = self.route.clone();
            self.stop_on_leave(&old_route, &new_route, cx);
        }
        if !keep_playing && destination_pending && old_inert.is_none() {
            let active = player(cx);
            let matches_old = matches!(&old_route, Route::Watch { id, .. } if active.read(cx).video.as_ref().is_some_and(|v| &v.id == id));
            let pip = crate::ui::pip::owner(cx).as_ref() == Some(&active);
            let music = super::music::on(cx);
            if stops_outgoing_for_pending(
                &old_route,
                old_inert.is_some(),
                destination_pending,
                keep_playing,
                matches_old,
                was_explicit_miniplayer,
                pip,
                music,
                false,
            ) {
                self.stop_shared_video(cx);
            }
        }
        if let Some((inert, activation)) = materialize {
            self.materialize_active_inert(&inert, activation, window, cx);
        } else if let Some(inert) = self.inert.clone() {
            if convert_to_pending || invalid_inert_metadata {
                self.page = Self::inert_page(&inert, cx);
                self.tabs[self.active_tab].page = Some(self.page.clone());
            }
        } else if rebuild {
            self.page = if rebuild_paused {
                build_page_with_pause(&self.route.clone(), true, window, cx)
            } else {
                build_page(&self.route.clone(), window, cx)
            };
        } else if let Ok(watch_page) = self.page.clone().downcast::<watch::WatchPage>() {
            watch_page.update(cx, |page, cx| page.ensure_loaded(cx));
        }
        if !self.independent_tab_playback && self.inert.is_none() {
            if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
                self.shared_load_owner = self.tabs.get(self.active_tab).map(|t| t.id);
            } else if player(cx).read(cx).video.is_none() {
                self.shared_load_owner = None;
            }
        }
        if cx.global::<UiState>().fullscreen && !matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
            toggle_fullscreen(window, cx);
        }
        window.set_window_title(&format!("{} - RustTube", self.route.title()));
        window.focus(&self.focus, cx);
        self.publish_pending_media(cx);
        self.capture_session_snapshot(cx);
        cx.notify();
        HistoryEntry { route: cur_r, page: cur_p, inert: cur_inert }
    }

    /// `keep_playing` is set only by the explicit Miniplayer action, which must
    /// still minimize even when automatic minimization is turned off.
    fn back_inner(&mut self, keep_playing: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.history.pop() {
            let reverse = self.restore_history_entry(entry, keep_playing, window, cx);
            self.forward.push(reverse);
            // back on History after watching: bring YouTube's list up to date
            if self.route == Route::History {
                super::history::refresh_current(cx, true);
            }
        }
    }

    pub fn forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(entry) = self.forward.pop() {
            let reverse = self.restore_history_entry(entry, false, window, cx);
            self.history.push(reverse);
        }
    }

    fn all_suggestions(&self) -> Vec<String> {
        let mut v = self.history_suggestions.clone();
        for s in &self.suggestions {
            if !v.contains(s) {
                v.push(s.clone());
            }
        }
        v.truncate(14);
        v
    }

    fn update_suggestions(&mut self, q: String, cx: &mut Context<Self>) {
        self.show_suggestions = true;
        self.history_suggestions = if crate::incognito::active() {
            Vec::new()
        } else {
            store::search_history(&q, if q.is_empty() { 10 } else { 4 })
        };
        self.suggestion_serial += 1;
        let serial = self.suggestion_serial;
        if q.trim().is_empty() || q.contains("youtu") {
            self.suggestions.clear();
            cx.notify();
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
            let still = this.update(cx, |a, _| a.suggestion_serial == serial).unwrap_or(false);
            if !still {
                return;
            }
            let res = blocking(move || innertube::suggestions(&q).unwrap_or_default()).await;
            let _ = this.update(cx, |a, cx| {
                if a.suggestion_serial == serial {
                    a.suggestions = res;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn submit_search(&mut self, q: String, window: &mut Window, cx: &mut Context<Self>) {
        let q = q.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.show_suggestions = false;
        self.sel_suggestion = None;
        self.search.update(cx, |s, cx| s.set_value(q.clone(), window, cx));
        window.focus(&self.focus, cx);
        // Direct links
        if let Some(r) = innertube::parse_youtube_url(&q) {
            let route = match r {
                innertube::ResolvedUrl::Video(id) => {
                    let t = q.split(['?', '&']).find_map(|kv| kv.strip_prefix("t=")).and_then(|t| t.trim_end_matches('s').parse::<f64>().ok());
                    let list = q.split(['?', '&']).find_map(|kv| kv.strip_prefix("list=")).map(str::to_string);
                    Route::Watch { id, playlist: list, start: t }
                }
                innertube::ResolvedUrl::Channel(id) => Route::Channel(id),
                innertube::ResolvedUrl::Playlist(id) => Route::Playlist(id),
            };
            self.go(route, window, cx);
            return;
        }
        if q.contains("youtube.com/") || q.starts_with('@') {
            let url = if q.starts_with('@') { format!("https://www.youtube.com/{q}") } else { q.clone() };
            cx.spawn_in(window, async move |this, cx| {
                let r = blocking(move || innertube::resolve_url(&url)).await;
                let _ = this.update_in(cx, |a, window, cx| match r {
                    Ok(innertube::ResolvedUrl::Channel(id)) => a.go(Route::Channel(id), window, cx),
                    Ok(innertube::ResolvedUrl::Playlist(id)) => a.go(Route::Playlist(id), window, cx),
                    Ok(innertube::ResolvedUrl::Video(id)) => a.go(Route::Watch { id, playlist: None, start: None }, window, cx),
                    Err(e) => toast(cx, tf!("Could not open link: {0}", crate::ui::friendly_error(&e.to_string()))),
                });
            })
            .detach();
            return;
        }
        store::search_history_add(&q);
        self.go(Route::Search(q), window, cx);
    }

    /// Reloads the current page (the watch page keeps the player going).
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.set_global(OpenMenu(None));
        crate::player::preview::stop(cx);
        if let Some(inert) = self.inert.clone() {
            // Refreshing an inert restored tab must not bypass explicit Play.
            self.page = Self::inert_page(&inert, cx);
            cx.notify();
            return;
        }
        if let Route::Watch { id, playlist, .. } = self.route.clone() {
            let t = player(cx).read(cx).time;
            self.route = Route::Watch { id, playlist, start: Some(t) };
        }
        self.page = build_page_from_player(&self.route, WatchQueueOpen::FollowPlayer, window, cx);
        cx.notify();
    }

    fn render_dl_button(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let (active, prog) = crate::downloads::summary(cx);
        let open = self.dl_panel;
        let mut btn = div()
            .id("dl")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size_10()
            .rounded_full()
            .cursor_pointer()
            .when(open, |d| d.bg(p.hover))
            .hover(move |s| s.bg(p.hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.dl_panel ^= true;
                cx.notify();
            }));
        if active > 0 {
            btn = btn
                .child(
                    icon("arrow-down-to-line").size_5().text_color(p.accent).with_animation(
                        "dl-bob",
                        Animation::new(std::time::Duration::from_millis(1100)).repeat().with_easing(pulsating_between(0.35, 1.0)),
                        |svg, d| svg.opacity(d),
                    ),
                )
                // progress track under the icon
                .child(
                    div()
                        .absolute()
                        .left(px(9.))
                        .right(px(9.))
                        .bottom(px(5.))
                        .h(px(3.))
                        .rounded_full()
                        .bg(p.border)
                        .child(div().h_full().rounded_full().bg(p.accent).w(relative(prog.clamp(0.04, 1.0)))),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(1.))
                        .right(px(0.))
                        .min_w(px(16.))
                        .h(px(16.))
                        .px(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(p.accent)
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(white())
                        .child(active.to_string())
                        .with_animation(
                            SharedString::from(format!("dl-badge-{active}")),
                            Animation::new(std::time::Duration::from_millis(350)).with_easing(ease_out_quint()),
                            |d, t| d.opacity(t),
                        ),
                );
        } else {
            btn = btn.child(icon("download").text_color(p.text));
        }
        btn.into_any_element()
    }

    fn render_dl_panel(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.dl_panel {
            return None;
        }
        use crate::downloads::{self, JobStatus};
        let p = pal(cx);
        let radius = rems(0.375 * thumbnail_corner_scale());
        let mut jobs = cx.try_global::<downloads::Downloads>().map(|d| d.jobs.lock().clone()).unwrap_or_default();
        jobs.reverse();
        let small_btn = |id: SharedString, ic: &'static str, tip: &'static str| {
            let _ = tip;
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size_7()
                .rounded_full()
                .cursor_pointer()
                .hover(move |s| s.bg(p.hover))
                .child(icon(ic).size_4().text_color(p.text2))
        };
        let mut list = div().id("dlp-list").flex().flex_col().max_h(px(420.)).overflow_y_scroll().py_1();
        if jobs.is_empty() {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .py_8()
                    .child(icon("download").size_8().text_color(p.text3))
                    .child(div().text_sm().text_color(p.text2).child(t("No downloads yet"))),
            );
        }
        for j in jobs.iter().take(50) {
            let id = j.id;
            let title = if j.video.title.is_empty() { j.video.id.clone() } else { j.video.title.clone() };
            let (line, color, running) = match &j.status {
                JobStatus::Queued => (t("Waiting…").to_string(), p.text2, true),
                JobStatus::Running => (format!("{:.0}%{}", j.progress * 100.0, j.detail.split("at").nth(1).map(|s| format!(", {}", s.trim())).unwrap_or_default()), p.text2, true),
                JobStatus::Done(path) => (
                    std::fs::metadata(path).map(|m| tf!("{0} MB, {1}", format_args!("{:.1}", m.len() as f64 / 1e6), j.format)).unwrap_or_else(|_| t("File missing").into()),
                    p.text2,
                    false,
                ),
                JobStatus::Failed(e) => (tf!("Failed: {0}", e), rgb(0xff4e45).into(), false),
                JobStatus::Cancelled => (t("Cancelled").into(), p.text2, false),
            };
            let done_path = if let JobStatus::Done(pth) = &j.status { Some(pth.clone()) } else { None };
            let open_path = done_path.clone();
            let mut row = div()
                .id(SharedString::from(format!("dlp-{id}")))
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .mx_1()
                .rounded_lg()
                .hover(move |s| s.bg(p.hover))
                .when(open_path.is_some(), |d| d.cursor_pointer())
                .on_click(move |_, _, cx| {
                    if let Some(pth) = &open_path {
                        downloads::open_file(pth, cx);
                    }
                })
                .child(
                    div()
                        .flex_none()
                        .w(px(72.))
                        .h(px(40.))
                        .rounded(radius)
                        .overflow_hidden()
                        .bg(p.chip)
                        .child(img(j.video.thumbnail.clone()).size_full().aspect_ratio(72. / 40.).rounded(radius).object_fit(ObjectFit::Cover)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p.text).truncate().child(title))
                        .child(div().text_xs().text_color(color).truncate().child(line))
                        .when(running, |d| {
                            d.child(
                                div()
                                    .mt_1()
                                    .h(px(3.))
                                    .w_full()
                                    .rounded_full()
                                    .bg(p.border)
                                    .child(div().h_full().rounded_full().bg(p.accent).w(relative(j.progress.clamp(0.02, 1.0)))),
                            )
                        }),
                );
            if running {
                row = row.child(small_btn(SharedString::from(format!("dlp-c-{id}")), "x", "Cancel").on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    downloads::cancel(id, cx)
                }));
            } else {
                if let Some(pth) = done_path.clone() {
                    row = row.child(small_btn(SharedString::from(format!("dlp-f-{id}")), "folder-open", t("Show in folder")).on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        reveal_in_folder(&pth, cx);
                    }));
                    row = row.child(small_btn(SharedString::from(format!("dlp-d-{id}")), "trash-2", t("Delete file")).on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        downloads::delete_file(id, cx)
                    }));
                }
                row = row.child(small_btn(SharedString::from(format!("dlp-r-{id}")), "x", t("Remove from list")).on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    downloads::remove(id, cx)
                }));
            }
            list = list.child(row);
        }
        let footer_btn = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px_3()
                .py_1p5()
                .rounded_full()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.link)
                .cursor_pointer()
                .hover(move |s| s.bg(p.hover))
                .child(t(label))
        };
        let has_finished = jobs.iter().any(|j| !matches!(j.status, JobStatus::Running | JobStatus::Queued));
        Some(
            deferred(
                div()
                    .absolute()
                    .inset_0()
                    .child(
                        div().id("dlp-scrim").absolute().inset_0().occlude().on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.dl_panel = false;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        div()
                            .id("dlp")
                            .occlude()
                            .absolute()
                            .top(px(52.))
                            .right(px(150.))
                            .w(px(400.))
                            .rounded_xl()
                            .bg(p.surface2)
                            .border_1()
                            .border_color(p.border)
                            .shadow_2xl()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .px_4()
                                    .pt_3()
                                    .pb_2()
                                    .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Downloads")))
                                    .when(has_finished, |d| {
                                        d.child(footer_btn("dlp-clear", "Clear list").on_click(|_, _, cx| downloads::clear_history(cx)))
                                    }),
                            )
                            .child(list)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .px_2()
                                    .py_2()
                                    .border_t_1()
                                    .border_color(p.border)
                                    .child(footer_btn("dlp-folder", "Open folder").on_click(|_, _, _| {
                                        let d = store::settings_snapshot().download_dir.clone();
                                        let _ = std::fs::create_dir_all(&d);
                                        let _ = open::that(d);
                                    }))
                                    .child(footer_btn("dlp-page", "Open downloads page").on_click(cx.listener(|this, _, window, cx| {
                                        this.dl_panel = false;
                                        this.go(Route::Downloads, window, cx)
                                    }))),
                            ),
                    ),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    // ───── keyboard ─────

    fn capture_modal_keys_and_fullscreen_escape(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.dialog, Some(Dialog::RestoreSession)) {
            cx.stop_propagation();
            if ev.keystroke.key == "enter" && ev.keystroke.modifiers == Default::default() && !ev.is_held {
                self.restore_pending_session(window, cx);
            }
            return;
        }
        if ev.keystroke.key == "escape"
            && cx.global::<UiState>().fullscreen
            && !self.dl_panel
            && self.dialog.is_none()
            && cx.global::<OpenMenu>().0.is_none()
        {
            exit_fullscreen(window, cx);
            cx.stop_propagation();
        }
    }

    fn on_key_up(&mut self, ev: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key != "space" || !std::mem::take(&mut self.space_down) {
            return;
        }
        player(cx).update(cx, |pl, cx| {
            if pl.boost.is_some() {
                pl.end_boost();
            } else {
                pl.toggle_pause_with_feedback(cx);
            }
            cx.notify();
        });
    }

    /// Ctrl + + / -: move interface scale one `UI_SCALE_STEP`; stops at the bounds.
    fn adjust_ui_scale(&mut self, steps: i32, window: &mut Window, cx: &mut Context<Self>) {
        store::update_settings(|s| s.ui_scale = store::ui_scale_step(s.ui_scale, steps));
        crate::ui::apply_theme(Some(window), cx);
        cx.refresh_windows();
    }

    /// Ctrl + 0: reset interface scale to `UI_SCALE_DEFAULT`.
    fn reset_ui_scale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        store::update_settings(|s| s.ui_scale = store::UI_SCALE_DEFAULT);
        crate::ui::apply_theme(Some(window), cx);
        cx.refresh_windows();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let search_focused = self.search.read(cx).focus_handle(cx).is_focused(window);
        let dialog_focused = self.dialog_input.read(cx).focus_handle(cx).is_focused(window);
        let k = shortcut_key(&ev.keystroke.key);
        let m = &ev.keystroke.modifiers;
        if k == "f5" || (m.control && k == "r" && !search_focused && !dialog_focused) {
            self.refresh(window, cx);
            return;
        }
        // tabs: Ctrl+T new, Ctrl+W close, Ctrl+Tab / Ctrl+Shift+Tab next / previous, Ctrl+1..9 pick
        if m.control && !m.alt {
            // Ctrl + + / - / 0: interface scale, no Shift needed; works on any layout
            if !m.platform {
                let typed = ev.keystroke.key_char.as_deref().unwrap_or("");
                if k == "+" || k == "=" || typed == "+" || typed == "=" {
                    self.adjust_ui_scale(1, window, cx);
                    return;
                }
                if k == "-" || typed == "-" {
                    self.adjust_ui_scale(-1, window, cx);
                    return;
                }
                if k == "0" && !m.shift {
                    self.reset_ui_scale(window, cx);
                    return;
                }
            }
            match k {
                "t" if !m.shift => {
                    self.new_tab(Route::Home, true, window, cx);
                    return;
                }
                "w" if !m.shift && self.tabs.len() > 1 => {
                    self.close_tab(self.active_tab, window, cx);
                    return;
                }
                "tab" => {
                    self.cycle_tab(if m.shift { -1 } else { 1 }, window, cx);
                    return;
                }
                "pageup" | "pagedown" if self.tabs.len() > 1 => {
                    if m.shift {
                        let delta = if k == "pageup" { -1isize } else { 1isize };
                        let to = (self.active_tab as isize + delta).clamp(0, self.tabs.len() as isize - 1) as usize;
                        self.move_tab(self.active_tab, to, cx);
                    } else {
                        self.cycle_tab(if k == "pageup" { -1 } else { 1 }, window, cx);
                    }
                    return;
                }
                d if self.tabs.len() > 1 && matches!(d, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9") => {
                    let n: usize = d.parse().unwrap_or(1);
                    // Ctrl+9 is the last tab, as in browsers
                    let i = if n == 9 { self.tabs.len() - 1 } else { (n - 1).min(self.tabs.len() - 1) };
                    self.switch_tab(i, window, cx);
                    return;
                }
                _ => {}
            }
        }
        if k == "escape" && self.dl_panel {
            self.dl_panel = false;
            cx.notify();
            return;
        }
        if k == "escape" {
            if self.dialog.is_some() {
                self.dialog = None;
                cx.notify();
                return;
            }
            if cx.global::<OpenMenu>().0.is_some() {
                cx.set_global(OpenMenu(None));
                cx.notify();
                return;
            }
            // the player's gear menu, like youtube.com: Esc closes it and stays on the video
            if self.main_view.update(cx, |v, cx| v.close_menu(cx)) || self.mini_view.update(cx, |v, cx| v.close_menu(cx)) {
                cx.notify();
                return;
            }
            // an open menu drawer closes before Esc goes back a page
            if self.drawer_open {
                self.drawer_open = false;
                cx.notify();
                return;
            }
            if search_focused {
                self.show_suggestions = false;
                window.focus(&self.focus, cx);
                cx.notify();
                return;
            }
            if !dialog_focused && !self.history.is_empty() {
                self.back(window, cx);
                cx.stop_propagation();
                return;
            }
        }
        if search_focused || dialog_focused {
            if search_focused && (k == "down" || k == "up") {
                let suggestions = self.all_suggestions();
                let n = suggestions.len();
                if n > 0 {
                    let idx = match (self.sel_suggestion, k) {
                        (None, "down") => 0,
                        (None, _) => n - 1,
                        (Some(i), "down") => (i + 1) % n,
                        (Some(i), _) => (i + n - 1) % n,
                    };

                    self.sel_suggestion = Some(idx);
                    if let Some(text) = suggestions.get(idx).cloned() {
                        self.ignore_search_change = true;
                        self.search.update(cx, |s, cx| s.set_value(text, window, cx));
                    }
                    cx.notify();
                }
            }
            return;
        }
        if self.inert.is_some() && !m.control && !m.alt && !m.platform
            && matches!(k, "space" | "enter" | "k")
        {
            if let Some(key) = self.inert.as_ref().map(|i| i.key.clone()) {
                cx.stop_propagation();
                self.play_restored_tab(&key, window, cx);
                return;
            }
        }
        if m.alt && k == "left" {
            self.back(window, cx);
            return;
        }
        if m.alt && k == "right" {
            self.forward(window, cx);
            return;
        }
        if m.control && (k == "l" || k == "k") || k == "/" {
            let fh = self.search.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
            return;
        }
        // Ctrl+Left / Ctrl+Right: previous / next chapter (not while typing)
        if self.inert.is_none() && m.control && !m.shift && (k == "left" || k == "right") && window.focused(cx).map(|f| f == self.focus).unwrap_or(true) {
            let p = player(cx);
            if p.read(cx).video.is_some() {
                p.update(cx, |pl: &mut Player, cx| {
                    if pl.seek_chapter(if k == "right" { 1 } else { -1 }) {
                        cx.notify();
                    }
                });
            }
            return;
        }
        if m.control || m.platform || m.alt {
            return;
        }
        if matches!(self.route, Route::Shorts(_)) {
            if let Some(page) = self.page.clone().downcast::<shorts::ShortsPage>().ok() {
                if k == "down" || k == "up" {
                    page.update(cx, |s, cx| s.step(if k == "down" { 1 } else { -1 }, cx));
                    return;
                }
            }
        }
        // typing in a text field (chat, filters, channel search...) isn't a shortcut
        if window.focused(cx).map(|f| f != self.focus).unwrap_or(false) {
            return;
        }
        // scrolling from the keyboard: PageUp/PageDown everywhere; the arrows,
        // Home/End and Space too on pages without a big player (on the watch page
        // they seek, change the volume and pause)
        let watching = matches!(self.route, Route::Watch { .. } | Route::Shorts(_));
        let scroll_key = matches!(k, "pageup" | "pagedown")
            || (!watching && matches!(k, "up" | "down" | "home" | "end"))
            || (!watching && k == "space" && player(cx).read(cx).video.is_none());
        if scroll_key && crate::ui::widgets::scroll_page_key(k, m.shift, window) {
            return;
        }
        if self.inert.is_some() {
            // An inert placeholder has no playback controls; never steer an
            // unrelated engine that may still be playing in another tab.
            match (k, m.shift) {
                ("f", false) => toggle_fullscreen(window, cx),
                ("t", false) => toggle_theater_mode(cx),
                _ => {}
            }
            return;
        }
        let p = player(cx);
        if p.read(cx).video.is_none() {
            return;
        }
        let step = store::settings_snapshot().seek_step;
        let playback_key = match ev.keystroke.key_char.as_deref() {
            Some(key @ ("-" | "+" | "<" | ">")) => key,
            _ => k,
        };
        let held = ev.is_held;
        if k == "space" {
            self.space_down = true;
        }
        let handled = p.update(cx, |pl: &mut Player, cx| {
            let handled = match (playback_key, m.shift) {
                ("space", _) => {
                    // acted on at release (tap) or while held (2x)
                    if held {
                        pl.start_boost(cx);
                        cx.notify();
                    }
                    true
                }
                ("k", false) => {
                    pl.toggle_pause_with_feedback(cx);
                    true
                }
                ("i", true) => {
                    pl.show_stats = !pl.show_stats;
                    cx.notify();
                    true
                }
                ("j", false) => {
                    pl.seek_by_with_feedback(-10.0, cx);
                    true
                }
                ("l", false) => {
                    pl.seek_by_with_feedback(10.0, cx);
                    true
                }
                ("left" | "right", _) => {
                    pl.seek_by_with_feedback(if k == "left" { -step } else { step }, cx);
                    true
                }
                ("up" | "down", _) => {
                    let delta = if k == "up" { 5.0 } else { -5.0 };
                    pl.set_volume(pl.volume + delta);
                    pl.show_keyboard_feedback(KeyboardFeedback::Volume(pl.volume), cx);
                    true
                }
                ("m", false) => {
                    pl.toggle_mute_with_feedback(cx);
                    true
                }
                ("c", false) => {
                    pl.toggle_captions(cx);
                    true
                }
                (",", false) if pl.paused => {
                    pl.frame_step(false);
                    true
                }
                (".", false) if pl.paused => {
                    pl.frame_step(true);
                    true
                }
                ("," | "." | "=", true) | ("<" | ">" | "-" | "+", _) => {
                    // shown over the video, like youtube.com, not as a toast
                    pl.step_speed_with_feedback(matches!(playback_key, "." | "=" | ">" | "+"), cx);
                    true
                }
                ("home", _) => {
                    pl.seek_to(0.0);
                    true
                }
                ("end", _) => {
                    let d = pl.duration;
                    pl.seek_to(d - 1.0);
                    true
                }
                (d, false) if d.len() == 1 && d.chars().all(|c| c.is_ascii_digit()) => {
                    let n: f64 = d.parse().unwrap();
                    let dur = pl.duration;
                    pl.seek_interactive(dur * n / 10.0);
                    true
                }
                ("a", false) => {
                    let a = !pl.audio_only;
                    pl.set_audio_only(a, cx);
                    true
                }
                // A-B repeat: Shift+A / Shift+B mark the points, Shift+X clears
                ("a", true) => {
                    pl.ab_mark_a(cx);
                    true
                }
                ("b", true) => {
                    pl.ab_mark_b(cx);
                    true
                }
                ("x", true) => {
                    pl.ab_clear(cx);
                    true
                }
                // aspect ratio: Original, Auto, Zoom to fill, Stretch, 21:9...
                ("z", false) => {
                    let next = crate::player::aspect::next_mode(&store::settings_snapshot().aspect_mode);
                    crate::player::view::set_aspect_mode(next, cx);
                    crate::ui::toast(cx, tf!("Aspect ratio: {0}", t(crate::player::aspect::label(next))));
                    true
                }
                _ => false,
            };
            cx.notify();
            handled
        });
        if handled {
            return;
        }
        match (k, m.shift) {
            ("f", false) => toggle_fullscreen(window, cx),
            ("'", _) => toggle_windowed_fullscreen(window, cx),
            ("t", false) => toggle_theater_mode(cx),
            ("i", false) => {
                if matches!(self.route, Route::Watch { .. }) && store::settings_snapshot().pip_always_on_top {
                    // like the player's Miniplayer button: the floating window when chosen
                    exit_fullscreen(window, cx);
                    crate::ui::pip::open(cx);
                } else if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) {
                    exit_fullscreen(window, cx);
                    self.leave_to_mini_player(window, cx);
                } else if let Some(v) = p.read(cx).video.clone() {
                    let route = if v.is_short && !store::settings_snapshot().shorts_in_player {
                        Route::Shorts(Some(v.id))
                    } else {
                        Route::Watch { id: v.id, playlist: None, start: None }
                    };
                    // returns to the video already playing in the mini player
                    self.go_inner(route, false, PlaybackIntent::FollowPlayer, window, cx);
                }
            }
            ("n", true) => play_next(window, cx),
            ("p", true) => play_previous(window, cx),
            _ => {}
        }
    }

    // ───── chrome ─────

    fn render_topbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        localize_placeholder(&self.search, "Search or paste a YouTube link", window, cx);
        let p = pal(cx);
        let can_back = !self.history.is_empty();
        let can_forward = !self.forward.is_empty();
        let suggestions = if self.show_suggestions { self.all_suggestions() } else { Vec::new() };
        let hist: std::collections::HashSet<String> = self.history_suggestions.iter().cloned().collect();
        let sel = self.sel_suggestion;
        let maximized = window.is_maximized();
        // a narrow window drops the extras first, so the search box and the window's own
        // buttons always fit (they used to be pushed off the right edge)
        let width = window.viewport_size().width;
        let rem = window.rem_size();
        let roomy = width >= rem * 62.5;
        let wide = width >= rem * 56.;
        let bar = div()
            .id("topbar")
            .flex()
            .flex_none()
            .items_center()
            .h(rems(3.5))
            .when(cfg!(target_os = "macos"), |d| d.pl(px(78.)))
            .when(!cfg!(target_os = "macos"), |d| d.pl_4())
            .bg(p.bg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon_button("menu", "menu", cx).on_click(cx.listener(|this, _, window, cx| {
                        if this.menu_is_drawer(window) {
                            this.drawer_open ^= true;
                        } else {
                            let ui = cx.global_mut::<UiState>();
                            ui.sidebar_open ^= true;
                            store::kv_set("sidebar_open", &ui.sidebar_open.to_string());
                        }
                        cx.refresh_windows();
                    })))
                    .child(
                        icon_button("back", "arrow-left", cx)
                            .when(!can_back, |d| d.opacity(0.35))
                            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                    )
                    .child(
                        icon_button("forward", "arrow-right", cx)
                            .when(!can_forward, |d| d.opacity(0.35))
                            .on_click(cx.listener(|this, _, window, cx| this.forward(window, cx))),
                    )
                    .when(roomy, |d| d.child(icon_button("refresh", "rotate-cw", cx).on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx)))))
                    // like a browser's home button, after reload: back to the home page
                    .child(
                        icon_button("home", "house", cx)
                            .tooltip(|window, cx| component::tooltip::Tooltip::new(t("Home")).build(window, cx))
                            .on_click(|_, window, cx| navigate(Route::Home, window, cx)),
                    )
                    .when(roomy, |d| {
                        d.child(
                                icon_button("new-tab", "plus", cx)
                                    .on_click(cx.listener(|this, _, window, cx| this.new_tab(Route::Home, true, window, cx))),
                            )
                    })
                    .child(
                        div()
                            .id("logo")
                            .flex()
                            .items_center()
                            .ml_2()
                            .cursor_pointer()
                            .on_click(Self::open_route_click(Route::Home, cx))
                            .on_aux_click(Self::middle_click_new_tab(Route::Home, cx))
                            .child(crate::ui::brand_logo(px(24.), cx)),
                    ),
            )
            // Native caption hit testing must leave the controls clickable.
            .child(drag_gap("drag-l").flex_1().min_w(px(8.)))
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    // YouTube-width search box that gives way on narrow windows
                    .flex_shrink(1.)
                    .min_w(px(160.))
                    .w(px(640.))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .h_10()
                            .items_center()
                            .pl_4()
                            .rounded_l_full()
                            .border_1()
                            .border_color(p.border)
                            .bg(if p.dark { rgb(0x121212).into() } else { p.bg })
                            // a long query scrolls inside the box instead of widening it (#574)
                            .min_w_0()
                            .overflow_hidden()
                            .child(Input::new(&self.search).appearance(false).cleanable(true)),
                    )
                    .child(
                        div()
                            .id("search-btn")
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(rems(4.))
                            .h_10()
                            .rounded_r_full()
                            .border_1()
                            .border_l_0()
                            .border_color(p.border)
                            .bg(p.chip)
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover))
                            .child(icon("search").text_color(p.text))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let q = this.search.read(cx).value().to_string();
                                this.submit_search(q, window, cx);
                            })),
                    )
                    .when(!suggestions.is_empty(), |d| {
                        d.child(
                            deferred(
                                div()
                                    .id("suggestions")
                                    .when(cfg!(target_os = "linux"), |d| d.occlude())
                                    .absolute()
                                    .top(rems(2.75))
                                    .left_0()
                                    .right(rems(4.))
                                    .py_2()
                                    .rounded_xl()
                                    .bg(p.surface2)
                                    .border_1()
                                    .border_color(p.border)
                                    .shadow_lg()
                                    .children(suggestions.into_iter().enumerate().map(|(i, s)| {
                                        let is_hist = hist.contains(&s);
                                        let s2 = s.clone();
                                        let s3 = s.clone();
                                        div()
                                            .id(SharedString::from(format!("sug-{i}")))
                                            .flex()
                                            .items_center()
                                            .gap_3()
                                            .px_4()
                                            .py_1p5()
                                            .cursor_pointer()
                                            .when(sel == Some(i), |d| d.bg(p.hover))
                                            .hover(move |st| st.bg(p.hover))
                                            .child(icon(if is_hist { "history" } else { "search" }).size_4().text_color(p.text2))
                                            // one line, cut with "…", so long queries stay inside the list (#574)
                                            .child(div().flex_1().min_w_0().truncate().text_color(p.text).font_weight(FontWeight::MEDIUM).child(s))
                                            .when(is_hist, |d| {
                                                d.child(
                                                    div()
                                                        .id(SharedString::from(format!("sugx-{i}")))
                                                        .flex_none()
                                                        .text_xs()
                                                        .text_color(p.link)
                                                        .child(t("Remove"))
                                                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            store::search_history_remove(&s3);
                                                            let q = this.search.read(cx).value().to_string();
                                                            this.update_suggestions(q, cx);
                                                        })),
                                                )
                                            })
                                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                                                this.submit_search(s2.clone(), window, cx);
                                            }))
                                    })),
                            )
                            .with_priority(2),
                        )
                    }),
            )
            .child(drag_gap("drag-r").flex_1().min_w(px(8.)))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .child(self.render_dl_button(cx))
                    .child(icon_button("settings", "settings", cx).on_click(cx.listener(|this, _, window, cx| this.go(Route::Settings, window, cx))))
                    .child(self.account_button(!wide, cx))
                    .child(drag_gap("drag-c").w_3())
                    .when(!cfg!(target_os = "macos"), |d| d.child(window_controls(maximized, cx))),
            );
        // On narrow windows the drag gaps shrink to a few pixels, so the controls
        // and search field move the window too.
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        let bar = super::topbar_drag::wrap(bar, self.search.clone(), window, cx);
        #[cfg(target_os = "macos")]
        let bar = bar.child(select_in_search(self.search.clone()));
        bar
    }

    fn sync_account_playlists(&mut self, cx: &mut Context<Self>) {
        let session = auth::session_identity();
        let unchanged = match (&self.yt_playlist_session, &session) {
            (Some(old), Some(new)) => std::sync::Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
        self.yt_playlists = None;
        self.favorite_membership = None;
        self.yt_playlist_session = session.clone();
        let Some(session) = session else { return };
        cx.spawn(async move |this, cx| {
            let list = blocking(auth::my_playlists).await.unwrap_or_default();
            let _ = this.update(cx, |a, cx| {
                if auth::is_current_session(&session) {
                    a.yt_playlists = Some(list);
                    cx.notify();
                }
            });
        }).detach();
    }

    fn sync_favorite_membership(&mut self, cx: &mut Context<Self>) {
        let Some(Dialog::SaveToPlaylist(video)) = &self.dialog else {
            self.favorite_membership = None;
            self.yt_membership_for = None;
            return;
        };
        // tick the YouTube playlists that already hold the video, also when it was
        // added on youtube.com (#336)
        if self.yt_playlists.is_some() && self.yt_membership_for.as_deref() != Some(video.id.as_str()) {
            if let Some(session) = self.yt_playlist_session.clone() {
                let vid = video.id.clone();
                self.yt_membership_for = Some(vid.clone());
                cx.spawn(async move |this, cx| {
                    let (account, video) = (session.clone(), vid.clone());
                    let found = blocking(move || auth::playlists_containing(&account, &video)).await.unwrap_or_default();
                    let _ = this.update(cx, |a, cx| {
                        if !auth::is_current_session(&session) {
                            return;
                        }
                        for (playlist, contains) in found {
                            // a choice made in the dialog meanwhile wins
                            a.yt_saved.entry((playlist, vid.clone())).or_insert((contains, false));
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        let Some(Dialog::SaveToPlaylist(video)) = &self.dialog else { return };
        let Some(playlist) = self.yt_playlists.as_deref().and_then(account_favorites) else { return };
        if self.favorite_membership.as_ref().is_none_or(|favorite| favorite.video != video.id || favorite.playlist != playlist.id) {
            self.update_favorite_membership(None, cx);
        }
    }

    fn update_favorite_membership(&mut self, save: Option<bool>, cx: &mut Context<Self>) {
        let Some(Dialog::SaveToPlaylist(video)) = &self.dialog else { return };
        let Some(playlist) = self.yt_playlists.as_deref().and_then(account_favorites) else { return };
        let Some(session) = self.yt_playlist_session.clone() else { return };
        let (playlist, video) = (playlist.id.clone(), video.id.clone());
        let request = std::sync::Arc::new(());
        self.favorite_membership = Some(FavoriteMembership {
            playlist: playlist.clone(),
            video: video.clone(),
            contains: save.map(|value| !value),
            pending: true,
            request: request.clone(),
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (pid, vid, account) = (playlist.clone(), video.clone(), session.clone());
            let result = blocking(move || match save {
                Some(saved) => auth::set_account_playlist_saved(&account, &pid, &vid, saved).map(|()| saved),
                None => auth::account_playlist_contains(&account, &pid, &vid),
            }).await;
            let _ = this.update(cx, |a, cx| {
                if !auth::is_current_session(&session) { return; }
                let Some(favorite) = a.favorite_membership.as_mut().filter(|f| std::sync::Arc::ptr_eq(&f.request, &request)) else { return; };
                favorite.pending = false;
                match result {
                    Ok(saved) => {
                        favorite.contains = Some(saved);
                        if save.is_some() {
                            toast(cx, t(if saved { "Added to YouTube Favorites" } else { "Removed from YouTube Favorites" }));
                        }
                    }
                    Err(_) if save.is_some() => toast(cx, t("Couldn't update YouTube Favorites")),
                    Err(_) => {}
                }
                cx.notify();
            });
        }).detach();
    }

    /// The sidebar's lists, read from the database only after something was written
    /// (the sidebar is drawn on every shell render).
    fn sidebar_data(&mut self) -> SidebarData {
        let key = store::generation();
        match &self.sidebar_cache {
            Some(c) if c.key == key => c.clone(),
            _ => {
                let d = SidebarData {
                    key,
                    playlists: store::playlists().into_iter().filter(|p| p.protected).collect(),
                    subs: store::subscriptions(),
                };
                self.sidebar_cache = Some(d.clone());
                d
            }
        }
    }

    fn open_route_click(route: Route, cx: &mut Context<Self>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, window, cx| {
            if window.modifiers().secondary(cx) {
                this.new_tab(route.clone(), false, window, cx);
            } else {
                this.go(route.clone(), window, cx);
            }
        })
    }

    fn middle_click_new_tab(route: Route, cx: &mut Context<Self>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, event: &ClickEvent, window, cx| {
            if let ClickEvent::Mouse(click) = event {
                if click.down.button == MouseButton::Middle && click.up.button == MouseButton::Middle {
                    cx.stop_propagation();
                    this.new_tab(route.clone(), false, window, cx);
                }
            }
        })
    }

    fn bind_sidebar_nav(el: Stateful<Div>, route: Route, unsub: Option<(String, String)>, cx: &mut Context<Self>) -> Stateful<Div> {
        let menu_route = route.clone();
        el.on_click(Self::open_route_click(route.clone(), cx))
            .on_aux_click(Self::middle_click_new_tab(route, cx))
            .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let r = menu_route.clone();
                let mut items = vec![MenuItem::new("app-window", t("Open in new tab"), move |window, cx| {
                    open_in_new_tab(r.clone(), false, window, cx);
                })];
                if let Some((cid, name)) = unsub.clone() {
                    items.push(MenuItem::new("user-minus", t("Unsubscribe"), move |_, cx| {
                        store::unsubscribe(&cid);
                        crate::ui::cards::sync_subscription(cid.clone(), false, cx);
                        toast(cx, tf!("Unsubscribed from {0}", name));
                        cx.refresh_windows();
                    }));
                }
                open_menu(ev.position, items, window, cx);
            })
    }

    /// The menu slides over the page, instead of sitting beside it, on watch pages and
    /// in narrow windows.
    fn menu_is_drawer(&self, window: &Window) -> bool {
        matches!(self.route, Route::Watch { .. }) || window.viewport_size().width < px(RAIL_BELOW)
    }

    /// The full menu, or the compact rail of the main destinations.
    fn render_sidebar(&mut self, full: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = pal(cx);
        let route = self.route.clone();
        let s = store::settings_snapshot();
        let badge = crate::ui::notifications::badge_label(cx);
        if !full {
            // compact rail
            let rail = |id: &'static str, ic: &'static str, label: &'static str, r: Route, active: bool, badge: Option<String>, cx: &mut Context<Self>| {
                Self::bind_sidebar_nav(
                    div()
                        .id(id)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1p5()
                        .py_3p5()
                        .w_full()
                        .px_1()
                        .rounded_xl()
                        .cursor_pointer()
                        .when(active, |d| d.bg(p.chip))
                        .hover(move |s| s.bg(p.hover))
                        .child(
                            div()
                                .relative()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(ic).size_5().text_color(if active { p.accent } else { p.text }))
                                .when_some(badge, |d, label| {
                                    d.child(
                                        div()
                                            .absolute()
                                            .top(px(-5.))
                                            .right(px(-10.))
                                            .min_w(px(16.))
                                            .h(px(16.))
                                            .px_1()
                                            .rounded_full()
                                            .bg(p.accent)
                                            .text_color(white())
                                            .text_size(px(9.))
                                            .font_weight(FontWeight::BOLD)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(label),
                                    )
                                }),
                        )
                        .child(div().w_full().truncate().text_center().text_size(px(10.)).text_color(p.text).child(t(label))),
                    r,
                    None,
                    cx,
                )
            };
            return div()
                .flex()
                .flex_col()
                .flex_none()
                .gap_1()
                .w(px(COLLAPSED_SIDEBAR_WIDTH))
                .px_1()
                .pt_1()
                .child(rail("r-home", "house", "Home", Route::Home, route == Route::Home, None, cx))
                .when(!s.hide_shorts, |d| d.child(rail("r-shorts", "zap", "Shorts", Route::Shorts(None), matches!(route, Route::Shorts(_)), None, cx)))
                .child(rail("r-subs", "tv", "Subscriptions", Route::Subscriptions, route == Route::Subscriptions, None, cx))
                .child(rail("r-notifications", "bell", "Notifications", Route::Notifications, route == Route::Notifications, badge.clone(), cx))
                .child(rail("r-you", "circle-user", "You", Route::Library, route == Route::Library, None, cx))
                .child(rail("r-dl", "download", "Downloads", Route::Downloads, route == Route::Downloads, None, cx))
                .into_any_element();
        }
        // one row: icon (or avatar) + label, YouTube-like density
        let row = |id: SharedString, lead: AnyElement, label: String, active: bool| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap_5()
                .px_3()
                .h(rems(2.375))
                .rounded_lg()
                .cursor_pointer()
                .text_sm()
                .text_color(p.text)
                .when(active, |d| d.bg(p.chip).font_weight(FontWeight::MEDIUM))
                .hover(move |s| s.bg(p.hover))
                .child(div().flex().flex_none().items_center().justify_center().size(rems(1.5)).child(lead))
                .child(div().flex_1().min_w_0().truncate().child(label))
        };
        let ic = |name: &str, active: bool| -> AnyElement {
            icon(name).size_5().text_color(if active { p.accent } else { p.text }).into_any_element()
        };
        let entry = |id: &'static str, name: &'static str, label: &str, r: Route, active: bool, cx: &mut Context<Self>| {
            Self::bind_sidebar_nav(row(id.into(), ic(name, active), t(label).to_string(), active), r, None, cx)
        };
        let heading = |title: &str| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .px_3()
                .pt_1()
                .pb_1()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text)
                .child(t(title).to_string())
        };
        let sep = || div().flex_none().mx_3().my_3().h(px(1.)).bg(p.border);

        let mut col = div()
            .id("sidebar")
            .flex()
            .flex_col()
            .flex_none()
            .w(rems(16.))
            .h_full()
            .px_2()
            .pt_1()
            .pb_4()
            .overflow_y_scroll()
            .child(entry("s-home", "house", "Home", Route::Home, route == Route::Home, cx))
            .when(!s.hide_shorts, |d| d.child(entry("s-shorts", "zap", "Shorts", Route::Shorts(None), matches!(route, Route::Shorts(_)), cx)))
            .child(entry("s-subs", "tv", "Subscriptions", Route::Subscriptions, route == Route::Subscriptions, cx))
            .child(Self::bind_sidebar_nav(
                row(
                    "s-notifications".into(),
                    ic("bell", route == Route::Notifications),
                    t("Notifications").to_string(),
                    route == Route::Notifications,
                )
                .when_some(badge.clone(), |d, label| {
                    d.child(
                        div()
                            .flex_none()
                            .px_1p5()
                            .py_0p5()
                            .rounded_full()
                            .bg(p.accent)
                            .text_color(white())
                            .text_size(px(10.))
                            .font_weight(FontWeight::BOLD)
                            .child(label),
                    )
                }),
                Route::Notifications,
                None,
                cx,
            ))
            .child(sep())
            .child(Self::bind_sidebar_nav(
                heading("You").id("s-you").cursor_pointer().rounded_lg().h(rems(2.375)).hover(move |s| s.bg(p.hover)).child(icon("chevron-right").size_4().text_color(p.text)),
                Route::Library,
                None,
                cx,
            ))
            .child(entry("s-hist", "history", "History", Route::History, route == Route::History, cx))
            .child(entry("s-pl", "list-video", "Playlists", Route::Library, route == Route::Library, cx));
        let incognito = crate::incognito::active();
        let SidebarData { playlists, subs, .. } = if incognito {
            SidebarData { key: 0, playlists: Vec::new(), subs: Vec::new() }
        } else {
            self.sidebar_data()
        };
        let account = !incognito && self.yt_playlist_session.is_some();
        let favorites = self.yt_playlists.as_deref().and_then(account_favorites);
        for pl in playlists {
            let watch_later = pl.name == "Watch later";
            let name = if watch_later { "clock" } else { "bookmark" };
            let target = match (watch_later, account, favorites) {
                (true, true, _) => Route::Playlist("WL".into()),
                (false, true, Some(playlist)) if pl.name == "Favorites" => Route::Playlist(playlist.id.clone()),
                _ => Route::LocalPlaylist(pl.id),
            };
            let active = route == target;
            col = col.child(Self::bind_sidebar_nav(
                row(SharedString::from(format!("s-lp-{}", pl.id)), ic(name, active), t(&pl.name).to_string(), active),
                target,
                None,
                cx,
            ));
        }
        if account {
            let liked = Route::Playlist("LL".into());
            let active = route == liked;
            col = col.child(entry("s-account-liked", "thumbs-up", "Liked videos", liked, active, cx));
        }
        col = col.child(entry("s-dl", "download", "Downloads", Route::Downloads, route == Route::Downloads, cx));

        if !subs.is_empty() {
            const SHOWN: usize = 7;
            col = col.child(sep()).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pr_1()
                    .child(heading("Subscriptions"))
                    .child(Self::bind_sidebar_nav(
                        div()
                            .id("s-manage")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_xs()
                            .text_color(p.text2)
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover).text_color(p.text))
                            .child(t("Manage")),
                        Route::Channels,
                        None,
                        cx,
                    )),
            );
            let n = if self.subs_expanded { subs.len() } else { subs.len().min(SHOWN) };
            for sub in subs.iter().take(n) {
                let cid = sub.channel_id.clone();
                let active = route == Route::Channel(cid.clone());
                col = col.child(Self::bind_sidebar_nav(
                    row(SharedString::from(format!("s-sub-{}", sub.channel_id)), avatar(sub.avatar.as_deref(), px(24.), &sub.name, cx), sub.name.clone(), active),
                    Route::Channel(cid.clone()),
                    Some((cid, sub.name.clone())),
                    cx,
                ));
            }
            if subs.len() > SHOWN {
                let expanded = self.subs_expanded;
                col = col.child(
                    row(
                        "s-subs-more".into(),
                        icon(if expanded { "chevron-up" } else { "chevron-down" }).size_5().text_color(p.text).into_any_element(),
                        if expanded { t("Show fewer").into() } else { tf!("Show {0} more", subs.len() - SHOWN) },
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.subs_expanded ^= true;
                        cx.notify();
                    })),
                );
            }
        }
        if !s.hide_explore {
            col = col.child(sep()).child(heading("Explore"));
            let icons = ["music", "gamepad-2", "newspaper", "trophy", "radio", "shirt", "lightbulb"];
            for (i, (name, _)) in innertube::EXPLORE.iter().enumerate() {
                let active = route == Route::Explore(i);
                col = col.child(Self::bind_sidebar_nav(
                    row(SharedString::from(format!("s-ex-{i}")), ic(icons.get(i).copied().unwrap_or("compass"), active), t(name).to_string(), active),
                    Route::Explore(i),
                    None,
                    cx,
                ));
            }
        }
        col = col
            .child(sep())
            .child(entry("s-set", "settings", "Settings", Route::Settings, route == Route::Settings, cx));
        col.into_any_element()
    }

    /// The sidebar as a slide-over (watch pages and narrow windows).
    fn render_drawer(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.drawer_open || !self.menu_is_drawer(window) {
            return None;
        }
        let p = pal(cx);
        let side = self.render_sidebar(true, cx);
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .top(px(56.))
                // like youtube.com, the menu slides in over a fading scrim (the animations
                // run once per opening: a closed drawer drops their state)
                .child(
                    div()
                        .id("drawer-scrim")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.drawer_open = false;
                            cx.notify();
                        }))
                        .with_animation(
                            "drawer-scrim-in",
                            Animation::new(std::time::Duration::from_millis(200)),
                            |d, t| d.bg(hsla(0., 0., 0., 0.45 * t)),
                        ),
                )
                .child(
                    div()
                        .id("drawer")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .bg(p.bg)
                        .border_r_1()
                        .border_color(p.border)
                        .shadow_2xl()
                        .occlude()
                        .child(side)
                        .with_animation(
                            "drawer-slide-in",
                            Animation::new(std::time::Duration::from_millis(220)).with_easing(ease_out_quint()),
                            |d, t| d.left(px(-250. * (1. - t))),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_mini_player(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if crate::ui::pip::owner(cx).as_ref() == Some(&player(cx)) || super::music::on(cx) {
            return None;
        }
        let p = pal(cx);
        let pl = player(cx);
        let video = Self::mini_video(pl.read(cx))?.clone();
        if matches!(self.route, Route::Watch { .. } | Route::Shorts(_)) && !crate::ui::slot::scroll_mini(cx) {
            return None;
        }
        let id = video.id.clone();
        let is_short = video.is_short;
        let (right, bottom, w) = self.mini_geom;
        let h = w * 9.0 / 16.0;
        let start = |resize: bool| {
            cx.listener(move |this: &mut Self, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let (right, bottom, w) = this.mini_geom;
                this.mini_drag = Some(MiniDrag { resize, start: ev.position, right, bottom, w, moved: false, from_video: false });
                cx.notify();
            })
        };
        Some(
            div()
                .absolute()
                .right(px(right))
                .bottom(px(bottom))
                .w(px(w))
                .rounded(crate::player::view::mini_player_radius())
                .overflow_hidden()
                .bg(p.surface2)
                .shadow_2xl()
                .border_1()
                .border_color(p.border)
                // the cards under the mini player must not get its clicks and hovers
                // (a click on the video opened the video beneath it instead)
                .occlude()
                // the video itself is drawn over this slot by `Shell`
                .child(div().w_full().h(px(h)).child(crate::ui::slot::slot_canvas(cx.global::<crate::ui::slot::MiniSlot>().0.clone())))
                .child(
                    div()
                        .id("mini-info")
                        .flex()
                        .flex_col()
                        .px_3()
                        .py_2()
                        // drag to move; a click without dragging opens the video
                        .cursor_grab()
                        .on_mouse_down(MouseButton::Left, start(false))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if std::mem::take(&mut this.mini_dragged) || this.scroll_to_player(cx) {
                                return;
                            }
                            let route = if is_short && !store::settings_snapshot().shorts_in_player {
                                Route::Shorts(Some(id.clone()))
                            } else {
                                Route::Watch { id: id.clone(), playlist: None, start: None }
                            };
                            // this returns to the video already playing in the mini player
                            this.go_inner(route, false, PlaybackIntent::FollowPlayer, window, cx)
                        }))
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p.text).truncate().child(video.title.clone()))
                        .child(div().text_xs().text_color(p.text2).truncate().child(video.channel_name.clone())),
                )
                // resize from the top and left edges (the player is anchored bottom-right);
                // thin strips, so the player's own buttons stay clickable
                .child(deferred(div().id("mini-resize-top").absolute().top_0().left_0().right_0().h(px(6.)).cursor(CursorStyle::ResizeUpDown).on_mouse_down(MouseButton::Left, start(true))))
                .child(deferred(div().id("mini-resize-left").absolute().top_0().left_0().bottom_0().w(px(6.)).cursor(CursorStyle::ResizeLeftRight).on_mouse_down(MouseButton::Left, start(true))))
                .child(deferred(div().id("mini-resize-corner").absolute().top_0().left_0().size(px(12.)).cursor(CursorStyle::ResizeUpLeftDownRight).on_mouse_down(MouseButton::Left, start(true))))
                .into_any_element(),
        )
    }

    /// While the mini player is dragged: a layer over the whole window that follows
    /// the pointer (so nothing underneath reacts) and ends the drag on release.
    fn render_mini_drag(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.mini_drag.as_ref()?;
        Some(
            // deferred: above the mini player's video, which `Shell` draws over this view
            deferred(div()
                .id("mini-drag")
                .absolute()
                .inset_0()
                .occlude()
                .cursor(if self.mini_drag.as_ref().is_some_and(|d| d.resize) { CursorStyle::ResizeUpLeftDownRight } else { CursorStyle::ClosedHand })
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                    let Some(d) = this.mini_drag.as_mut() else { return };
                    if ev.pressed_button != Some(MouseButton::Left) {
                        this.end_mini_drag(cx);
                        return;
                    }
                    let dx: f32 = (ev.position.x - d.start.x).into();
                    let dy: f32 = (ev.position.y - d.start.y).into();
                    if dx.abs() + dy.abs() > 4.0 {
                        d.moved = true;
                    }
                    let vp = window.viewport_size();
                    let (vw, vh): (f32, f32) = (vp.width.into(), vp.height.into());
                    let (right, bottom, w) = if d.resize {
                        // the edge moved furthest decides (the top edge in width units)
                        let delta = if dx.abs() >= (dy * 16.0 / 9.0).abs() { dx } else { dy * 16.0 / 9.0 };
                        let w = (d.w - delta).clamp(MINI_MIN_W, (vw - d.right - 8.0).max(MINI_MIN_W).min(MINI_MAX_W));
                        (d.right, d.bottom, w)
                    } else {
                        (d.right - dx, d.bottom - dy, d.w)
                    };
                    this.mini_geom = clamp_mini((right, bottom, w), vw, vh);
                    cx.notify();
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_mini_drag(cx)))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_mini_drag(cx)))
                )
                .into_any_element(),
        )
    }

    fn end_mini_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = self.mini_drag.take() {
            // the title strip's click after a drag from it isn't a click; a drag from
            // the video ends on the overlay, so no click follows it there
            self.mini_dragged = d.moved && !d.from_video;
            let (r, b, w) = self.mini_geom;
            store::kv_set("mini_geom", &format!("{r:.0},{b:.0},{w:.0}"));
        }
        cx.notify();
    }

    fn render_menu(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        menu_element(window, cx)
    }

    fn render_update(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use crate::updater::Status;
        let p = pal(cx);
        let Some(status) = cx.try_global::<crate::updater::Updates>().map(|u| u.status.clone()) else {
            return div().into_any_element();
        };
        let (rel, progress) = match status {
            Status::Available(r) => (r, None),
            Status::Downloading(r, f) => (r, Some(f)),
            _ => {
                return div().p_5().text_sm().text_color(p.text2).child(t("No update available")).into_any_element();
            }
        };
        // release notes are Markdown; long ones are cut at a line break
        let mut notes = strip_download_section(&rel.notes.replace("\r\n", "\n"));
        if notes.chars().count() > 1400 {
            let cut: String = notes.chars().take(1400).collect();
            notes = cut.rsplit_once('\n').map(|(a, _)| a.to_string()).unwrap_or(cut) + "\n\n…";
        }
        let has_installer = cfg!(windows) && rel.asset.is_some();
        let size = rel.asset.as_ref().map(|a| a.size).filter(|s| *s > 0).map(|s| format!("{:.0} MB", s as f64 / 1_048_576.0));
        let version = rel
            .name
            .trim_start_matches("RustTube")
            .trim_start_matches("Stream Tube")
            .trim()
            .trim_start_matches('v')
            .to_string();
        let accent = crate::ui::app_icon::icon_accent(store::settings_snapshot().accent);
        let [c0, _, c2] = crate::ui::app_icon::accent_stops(accent);
        let mut meta = vec![tf!("You have {0}", crate::updater::current_version())];
        if rel.prerelease {
            meta.push(t("Pre-release").into());
        }
        if let Some(sz) = size {
            meta.push(sz);
        }

        // hero: accent gradient, glowing logo, the new version in big type
        let hero = div()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .pt_8()
            .pb_6()
            .px_6()
            .overflow_hidden()
            .bg(linear_gradient(135., linear_color_stop(rgb(c0), 0.), linear_color_stop(rgb(c2), 1.)))
            // soft light spots
            .child(div().absolute().top(px(-60.)).left(px(-40.)).size(px(180.)).rounded_full().bg(hsla(0., 0., 1., 0.12)))
            .child(div().absolute().bottom(px(-80.)).right(px(-30.)).size(px(220.)).rounded_full().bg(hsla(0., 0., 0., 0.12)))
            .child(
                div()
                    .relative()
                    .size(px(84.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div().absolute().inset_0().rounded_full().bg(hsla(0., 0., 1., 0.25)).with_animation(
                            "upd-glow",
                            Animation::new(std::time::Duration::from_millis(1800)).repeat().with_easing(pulsating_between(0.0, 1.0)),
                            |d, t| d.opacity(0.25 + 0.55 * t),
                        ),
                    )
                    .child(crate::ui::app_icon(px(64.))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .mt_2()
                    .px_3()
                    .py_0p5()
                    .rounded_full()
                    .bg(hsla(0., 0., 1., 0.18))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(white())
                    .child(icon("sparkles").size_3p5().text_color(white()))
                    .child(t("New version")),
            )
            .child(div().text_3xl().font_weight(FontWeight::BOLD).text_color(white()).child(format!("RustTube {version}")))
            .child(div().text_sm().text_color(hsla(0., 0., 1., 0.85)).child(meta.join("  ·  ")));

        let mut body = div().flex().flex_col().gap_4().p_6();
        if !notes.trim().is_empty() {
            body = body.child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text2).child(t("WHAT'S NEW"))).child(
                div()
                    .id("upd-notes")
                    .when(notes.len() > 280, |d| d.h(px(230.)))
                    .flex_none()
                    .overflow_y_scroll()
                    .pr_2()
                    .text_sm()
                    .text_color(p.text)
                    .child(gpui_kit::base::TextView::markdown("upd-notes-md", notes).on_link_click(|url, _, _, _| {
                        open_web(url.as_ref());
                    })),
            );
        }
        if let Some(f) = progress {
            let f = f.clamp(0.0, 1.0);
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_sm()
                            .child(div().text_color(p.text).font_weight(FontWeight::MEDIUM).child(if f >= 0.999 { t("Installing…") } else { t("Downloading…") }))
                            .child(div().text_color(p.text2).child(format!("{:.0}%", f * 100.0))),
                    )
                    .child(
                        div().relative().w_full().h(px(8.)).rounded_full().overflow_hidden().bg(p.hover).child(
                            div()
                                .relative()
                                .h_full()
                                .rounded_full()
                                .w(relative(f.max(0.02)))
                                .bg(linear_gradient(90., linear_color_stop(rgb(c0), 0.), linear_color_stop(rgb(c2), 1.)))
                                .overflow_hidden()
                                // moving shine
                                .child(
                                    div().absolute().top_0().bottom_0().w(px(60.)).bg(linear_gradient(
                                        90.,
                                        linear_color_stop(hsla(0., 0., 1., 0.), 0.),
                                        linear_color_stop(hsla(0., 0., 1., 0.45), 1.),
                                    ))
                                    .with_animation(
                                        "upd-shine",
                                        Animation::new(std::time::Duration::from_millis(1200)).repeat(),
                                        |d, t| d.left(relative(-0.3 + 1.3 * t)),
                                    ),
                                ),
                        ),
                    )
                    .child(div().text_xs().text_color(p.text2).child(t("RustTube restarts by itself when it's done."))),
            );
            return div().flex().flex_col().child(hero).child(body).into_any_element();
        }
        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pt_1()
                .child(
                    div()
                        .flex()
                        .gap_4()
                        .text_sm()
                        .text_color(p.text2)
                        .child(div().id("upd-skip").cursor_pointer().hover(|s| s.text_color(p.text)).child(t("Skip this version")).on_click(cx.listener(|this, _, _, cx| {
                            crate::updater::skip(cx);
                            this.dialog = None;
                            cx.notify();
                        })))
                        .child(div().id("upd-later").cursor_pointer().hover(|s| s.text_color(p.text)).child(t("Later")).on_click(cx.listener(|this, _, _, cx| {
                            this.dialog = None;
                            cx.notify();
                        }))),
                )
                .child(
                    div()
                        .id("upd-go")
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(px(44.))
                        .px_6()
                        .rounded_full()
                        .cursor_pointer()
                        .bg(linear_gradient(90., linear_color_stop(rgb(c0), 0.), linear_color_stop(rgb(c2), 1.)))
                        .shadow_lg()
                        .hover(|s| s.opacity(0.92))
                        .active(|s| s.opacity(0.8))
                        .text_color(white())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(icon(if has_installer { "download" } else { "external-link" }).size_4().text_color(white()))
                        .child(if has_installer { t("Update now") } else { t("Download") })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !has_installer {
                                this.dialog = None;
                            }
                            crate::updater::install(cx);
                            cx.notify();
                        })),
                ),
        );
        div().flex().flex_col().child(hero).child(body).into_any_element()
    }

    fn render_dialog(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if matches!(self.dialog, Some(Dialog::RestoreSession))
            && (self.session_pending.is_none() || crate::incognito::active())
        {
            return None;
        }
        let p = pal(cx);
        let d = self.dialog.as_ref()?;
        let restore = matches!(d, Dialog::RestoreSession);
        let wide = matches!(d, Dialog::SignIn | Dialog::WebSignIn);
        let hero = matches!(d, Dialog::Update);
        let body: AnyElement = match d {
            Dialog::SignIn => self.render_sign_in(cx),
            Dialog::WebSignIn => self.render_web_sign_in(cx),
            Dialog::SaveToPlaylist(v) => {
                let v = v.clone();
                let hide_local = store::settings_snapshot().only_youtube_playlists_in_save && crate::api::auth::signed_in();
                let pls = if hide_local { Vec::new() } else { store::playlists() };
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .pb_2()
                            .child(div().flex_1().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Save video to…")))
                            .child(icon_button("dlg-save-close", "x", cx).on_click(cx.listener(|this, _, _, cx| {
                                this.dialog = None;
                                cx.notify();
                            }))),
                    )
                    .children(pls.into_iter().map(|pl| {
                        let contains = store::playlist_contains(pl.id, &v.id);
                        let v2 = v.clone();
                        div()
                            .id(SharedString::from(format!("dlg-pl-{}", pl.id)))
                            .flex()
                            .items_center()
                            .gap_3()
                            .py_2()
                            .px_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover))
                            .child(icon(if contains { "square-check" } else { "square" }).text_color(p.text))
                            .child(div().flex_1().text_sm().text_color(p.text).child(if pl.protected { t(&pl.name).to_string() } else { pl.name.clone() }))
                            .child(icon(if pl.protected { "lock" } else { "globe-lock" }).size_4().text_color(p.text3))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if store::playlist_contains(pl.id, &v2.id) {
                                    store::playlist_remove(pl.id, &v2.id);
                                    toast(cx, tf!("Removed from {0}", pl.name));
                                } else {
                                    store::playlist_add(pl.id, &v2);
                                    toast(cx, tf!("Saved to playlist “{0}”", pl.name));
                                    this.dialog = None;
                                }
                                cx.notify();
                            }))
                    }))
                    .when(crate::api::auth::signed_in(), |d| {
                        let favorite = self.yt_playlists.as_deref().and_then(account_favorites);
                        let rows: Vec<AnyElement> = match &self.yt_playlists {
                            None => vec![div().py_2().px_2().text_sm().text_color(p.text2).child(t("Loading your YouTube playlists…")).into_any_element()],
                            Some(list) => list
                                .iter()
                                .filter(|pl| pl.id != "LL" && favorite.is_none_or(|favorite| pl.id != favorite.id))
                                .map(|pl| {
                                    let (pid, name, vid) = (pl.id.clone(), pl.title.clone(), v.id.clone());
                                    let state = self.yt_saved.get(&(pid.clone(), vid.clone())).copied();
                                    let (saved, pending) = state.unwrap_or((false, false));
                                    div()
                                        .id(SharedString::from(format!("dlg-yt-{}", pl.id)))
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .py_2()
                                        .px_2()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(p.hover))
                                        .child(icon(if pending { "loader" } else if saved { "square-check" } else { "square" }).text_color(p.text))
                                        .child(div().flex_1().text_sm().text_color(p.text).truncate().child(pl.title.clone()))
                                        .child(icon("list-video").size_4().text_color(p.text3))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if pending {
                                                return;
                                            }
                                            // a second click removes it again, like youtube.com's checkboxes (#268)
                                            let save = !saved;
                                            let key = (pid.clone(), vid.clone());
                                            this.yt_saved.insert(key.clone(), (saved, true));
                                            cx.notify();
                                            let (pid, name, vid) = (pid.clone(), name.clone(), vid.clone());
                                            cx.spawn(async move |this, cx| {
                                                let res = blocking(move || {
                                                    if save {
                                                        crate::api::auth::add_to_playlist(&pid, &vid)
                                                    } else {
                                                        crate::api::auth::remove_many_from_playlist(&pid, &[vid])
                                                    }
                                                })
                                                .await;
                                                let _ = this.update(cx, |this, cx| {
                                                    match res {
                                                        Ok(()) => {
                                                            this.yt_saved.insert(key, (save, false));
                                                            toast(cx, if save { tf!("Saved to playlist “{0}”", name) } else { tf!("Removed from {0}", name) });
                                                            if save && matches!(this.dialog, Some(Dialog::SaveToPlaylist(_))) {
                                                                this.dialog = None;
                                                            }
                                                        }
                                                        Err(_) => {
                                                            this.yt_saved.insert(key, (saved, false));
                                                            toast(cx, t("Couldn't save to that YouTube playlist"));
                                                        }
                                                    }
                                                    cx.notify();
                                                });
                                            })
                                            .detach();
                                        }))
                                        .into_any_element()
                                })
                                .collect(),
                        };
                        d.child(div().pt_3().pb_1().px_2().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text2).child(t("Your YouTube playlists")))
                            .when_some(self.favorite_membership.as_ref().filter(|f| f.video == v.id), |d, favorite| {
                                let pending = favorite.pending;
                                let contains = favorite.contains;
                                d.child(div()
                                    .id("dlg-account-favorites")
                                    .flex().items_center().gap_3().py_2().px_2().rounded_md()
                                    .child(icon(match (pending, contains) {
                                        (true, _) => "loader",
                                        (false, Some(true)) => "square-check",
                                        (false, Some(false)) => "square",
                                        (false, None) => "refresh-cw",
                                    }).text_color(p.text))
                                    .child(div().flex_1().text_sm().text_color(p.text).child(t("Favorites")))
                                    .when(!pending, |row| row.cursor_pointer().hover(move |s| s.bg(p.hover)).on_click(
                                        cx.listener(move |a, _, _, cx| a.update_favorite_membership(contains.map(|saved| !saved), cx)),
                                    )))
                            })
                            .children(rows)
                    })
                    .child(
                        div()
                            .id("dlg-new")
                            .flex()
                            .items_center()
                            .gap_3()
                            .mt_2()
                            .py_2()
                            .px_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover))
                            .child(icon("plus").text_color(p.text))
                            .child(div().text_sm().text_color(p.text).child(t("Create new playlist")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let v3 = v.clone();
                                this.dialog = None;
                                cx.notify();
                                let v4 = v3.clone();
                                // window.defer, not defer_in: prompt_text updates this same
                                // AppView, which defer_in would still be holding (a crash)
                                window.defer(cx, move |window, cx| {
                                    prompt_text("New playlist", "Playlist name", window, cx, move |name, _, cx| {
                                        let id = store::playlist_create(&name);
                                        store::playlist_add(id, &v4);
                                        toast(cx, tf!("Saved to playlist “{0}”", name));
                                    });
                                });
                            })),
                    )
                    .into_any_element()
            }
            Dialog::TextPrompt { title, .. } => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t(title).to_string()))
                .child(div().border_b_1().border_color(p.text2).pb_1().child(Input::new(&self.dialog_input).appearance(false)))
                .child(
                    div().flex().justify_end().gap_2().child(pill("dlg-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
                        this.dialog = None;
                        cx.notify();
                    }))).child(
                        pill("dlg-ok", None, "Create", cx).bg(p.link).text_color(white()).on_click(cx.listener(|this, _, window, cx| {
                            let v = this.dialog_input.read(cx).value().to_string();
                            if let Some(Dialog::TextPrompt { on_submit, .. }) = this.dialog.take() {
                                if !v.trim().is_empty() {
                                    on_submit(v.trim().to_string(), window, cx);
                                }
                            }
                            cx.notify();
                        })),
                    ),
                )
                .into_any_element(),
            Dialog::Update => self.render_update(cx),
            Dialog::RestoreSession => {
                let checked = store::settings_snapshot().always_restore_previous_session;
                div()
                    .id("session-restore-dialog")
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t("Restore previous session?")))
                    .child(
                        div()
                            .id("session-always-restore")
                            .flex()
                            .items_start()
                            .gap_2()
                            .cursor_pointer()
                            .text_sm()
                            .text_color(p.text2)
                            .hover(|s| s.text_color(p.text))
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size_4()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(p.text2)
                                    .when(checked, |d| d.bg(p.link).child(icon("check").size_3().text_color(white()))),
                            )
                            .child(div().min_w_0().child(t("Always restore previous session if available")))
                            .on_click(cx.listener(|_, _, _, cx| {
                                store::update_settings(|s| {
                                    s.always_restore_previous_session = !s.always_restore_previous_session;
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap_2()
                            .child(
                                pill("session-start-fresh", None, "No", cx)
                                    .on_click(cx.listener(|this, _, window, cx| this.start_fresh_session(window, cx))),
                            )
                            .child(
                                pill("session-restore", None, "Yes", cx)
                                    .track_focus(&self.restore_yes_focus)
                                    .bg(p.link)
                                    .text_color(white())
                                    .border_2()
                                    .border_color(p.link)
                                    .focus(move |s| s.border_color(p.text))
                                    .on_click(cx.listener(|this, _, window, cx| this.restore_pending_session(window, cx))),
                            ),
                    )
                    .into_any_element()
            }
            Dialog::Confirm { title, body, confirm, .. } => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t(title).to_string()))
                .child(div().text_sm().text_color(p.text2).child(t(body).to_string()))
                .child(
                    div().flex().justify_end().gap_2().child(pill("dlg-cancel", None, "Cancel", cx).on_click(cx.listener(|this, _, _, cx| {
                        this.dialog = None;
                        cx.notify();
                    }))).child(
                        pill("dlg-ok", None, confirm.clone(), cx).bg(rgb(0xcc0000)).text_color(white()).on_click(cx.listener(|this, _, window, cx| this.confirm_dialog(window, cx))),
                    ),
                )
                .into_any_element(),
        };
        Some(
            deferred(
                div()
                    .id("dialog-backdrop")
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(hsla(0., 0., 0., 0.5))
                    .when(restore, |d| d.px_4())
                    .occlude()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !matches!(this.dialog, Some(Dialog::RestoreSession)) {
                            this.dialog = None;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .id("dialog")
                            .w(px(if hero { 520. } else if wide { 420. } else { 380. }))
                            .max_h(px(if hero { 640. } else { 520. }))
                            .when(restore, |d| d.max_w_full().p_5())
                            .when(!hero && !restore, |d| d.overflow_y_scroll().p_5())
                            .when(hero, |d| d.overflow_hidden())
                            .rounded(px(if hero { 20. } else { 12. }))
                            .bg(p.surface2)
                            .shadow_2xl()
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(body)
                            // open: fade in while rising a little
                            .with_animation(
                                "dialog-in",
                                Animation::new(std::time::Duration::from_millis(220)).with_easing(ease_out_quint()),
                                |d, t| d.opacity(t).mt(px((1. - t) * 18.)),
                            ),
                    ),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }

    fn render_toasts(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let toasts = cx.try_global::<Toasts>().map(|t| t.items.clone()).unwrap_or_default();
        div()
            .absolute()
            .left_4()
            .bottom_4()
            .flex()
            .flex_col()
            .gap_2()
            .children(toasts.into_iter().map(|t| {
                let anim_id = SharedString::from(format!("toast-in-{}", t.id));
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .px_4()
                    .py_3()
                    .rounded_lg()
                    .bg(rgb(0x323232))
                    .text_sm()
                    .text_color(white())
                    .shadow_lg()
                    .child(t.text.clone())
                    .when_some(t.action.clone(), |d, (label, f)| {
                        let id = t.id;
                        d.child(
                            div()
                                .id(SharedString::from(format!("toast-{id}")))
                                .text_color(rgb(0x3ea6ff))
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .child(label)
                                .on_click(move |_, window, cx| {
                                    f(window, cx);
                                    cx.default_global::<Toasts>().items.retain(|x| x.id != id);
                                    cx.refresh_windows();
                                }),
                        )
                    })
                    .children(t.extra.clone().into_iter().enumerate().map(|(i, (label, f))| {
                        let id = t.id;
                        div()
                            .id(SharedString::from(format!("toast-{id}-{i}")))
                            .text_color(rgb(0x3ea6ff))
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .child(label)
                            .on_click(move |_, window, cx| {
                                f(window, cx);
                                cx.default_global::<Toasts>().items.retain(|x| x.id != id);
                                cx.refresh_windows();
                            })
                    }))
                .with_animation(
                    anim_id,
                    Animation::new(std::time::Duration::from_millis(240)).with_easing(ease_out_quint()),
                    |d, t| d.opacity(t).ml(px((1. - t) * -24.)),
                )
            }))
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::add(&crate::perf::APP_RENDERS, 1);
        crate::ui::notifications::sync_badge(cx, false);
        CONTROL_RECTS.with(|r| r.borrow_mut().0.clear());
        // once per expiry: the browser session stopped counting towards the YouTube history (#519)
        {
            static TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            let expired = crate::api::web::expired();
            if expired && !TOLD.swap(true, std::sync::atomic::Ordering::SeqCst) {
                cx.defer(|cx| {
                    toast_with_action(
                        cx,
                        t("Your browser session expired, so videos you watch don't reach your YouTube history"),
                        Some((t("Connect").into(), Arc::new(|_, cx| open_web_sign_in(cx)))),
                    )
                });
            } else if !expired {
                TOLD.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        }
        {
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| crate::perf::mark("first frame"));
        }
        if std::mem::take(&mut self.rebuild_page) {
            crate::ui::slot::clear_slot(cx);
            self.page = build_page(&self.route, window, cx);
            window.set_window_title(&format!("{} - RustTube", self.route.title()));
        } else if std::mem::take(&mut self.reload_page) {
            // account changed: feeds that depend on it are rebuilt (the watch page keeps playing)
            if matches!(self.route, Route::Home | Route::Subscriptions | Route::Channels) {
                self.page = build_page(&self.route, window, cx);
            }
        }
        self.sync_account_playlists(cx);
        self.sync_favorite_membership(cx);
        if let Some(id) = self.pending_watch_sync.take() {
            if self.inert.is_none() {
                if let Route::Watch { id: cur, playlist, .. } = &self.route {
                    if *cur != id {
                        let r = Route::Watch { id, playlist: playlist.clone(), start: None };
                        let page = build_page_from_player(&r, WatchQueueOpen::FollowPlayer, window, cx);
                        let old = std::mem::replace(&mut self.route, r);
                        let old_page = std::mem::replace(&mut self.page, page);
                        self.history.push(HistoryEntry { route: old, page: old_page, inert: None });
                        self.capture_session_snapshot(cx);
                    }
                }
            }
        }
        let p = pal(cx);
        let is_watch = matches!(self.route, Route::Watch { .. });
        let is_shorts = matches!(self.route, Route::Shorts(_));
        // only on a change: writing a global notifies its observers, this view among them
        let vp = window.viewport_size();
        let tab_bar_open = self.tab_bar_visible();
        if !self.menu_is_drawer(window) {
            // widened past the breakpoint: the menu sits beside the page again
            self.drawer_open = false;
        }
        let drawer_open = self.drawer_open;
        let ui = *cx.global::<UiState>();
        if ui.viewport != vp || ui.shorts != is_shorts || ui.tab_bar_open != tab_bar_open || ui.drawer_open != drawer_open {
            let ui = cx.global_mut::<UiState>();
            ui.viewport = vp;
            ui.shorts = is_shorts;
            ui.tab_bar_open = tab_bar_open;
            ui.drawer_open = drawer_open;
        }
        let fullscreen = ui.fullscreen && (is_watch || is_shorts);
        let mut root = div()
            .image_cache(self.images.clone())
            .id("app-root")
            .track_focus(&self.focus)
            .key_context("StreamTube")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(p.bg)
            .text_color(p.text)
            .font_family(".SystemUIFont")
            .capture_key_down(cx.listener(Self::capture_modal_keys_and_fullscreen_escape))
            .on_key_down(cx.listener(Self::on_key))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, window, cx| this.back(window, cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, window, cx| this.forward(window, cx)),
            );
        if !is_shorts {
            crate::player::shorts_preload::clear();
        }
        let page_id = self.page.entity_id();
        let clip = cx.global::<crate::ui::slot::PageClip>().0.clone();
        let page_area = div()
            .relative()
            .overflow_hidden()
            // the players drawn over this area (by `Shell`) are clipped to it
            .child(canvas(move |b, _, _| clip.set(Some(b)), |_, _, _, _| {}).absolute().size_full())
            // Measure inside the page's px_6 gutters before the cached page lays out its cards.
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let width = bounds.size.width;
                        if cx.global::<UiState>().content_width != width {
                            cx.global_mut::<UiState>().content_width = width;
                            cx.notify(page_id);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .left_6()
                .right_6()
                .top_0()
                .h_0(),
            )
            .child(
                // each newly shown page fades in; the animation stops after 160 ms
                div()
                    .size_full()
                    .child(self.page.clone().cached(StyleRefinement::default().size_full()))
                    .with_animation(
                        SharedString::from(format!("page-in-{}", self.page.entity_id())),
                        Animation::new(std::time::Duration::from_millis(160)).with_easing(ease_out_quint()),
                        |d, t| d.opacity(0.35 + 0.65 * t),
                    ),
            )
            // youtube.com's thin bar across the top while a page opens: it runs to the
            // end and fades, once for each page shown (back and forward too)
            .child({
                let accent = pal(cx).accent;
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .h(px(3.))
                    .bg(accent)
                    .with_animation(
                        SharedString::from(format!("page-bar-{}", self.page.entity_id())),
                        Animation::new(std::time::Duration::from_millis(650)),
                        |d, t| {
                            let grow = ease_out_quint()((t / 0.7).min(1.0));
                            d.w(relative(grow)).opacity(if t < 0.7 { 1.0 } else { 1.0 - (t - 0.7) / 0.3 })
                        },
                    )
            });
        if fullscreen {
            root = root.child(page_area.size_full());
        } else {
            let sidebar = if is_watch || vp.width < px(NO_SIDEBAR_BELOW) {
                // on watch pages and very narrow windows the menu is only the drawer (like YouTube)
                None
            } else {
                Some(self.render_sidebar(ui.sidebar_open && vp.width >= px(RAIL_BELOW), cx))
            };
            let incognito_banner = crate::incognito::active().then(|| {
                div()
                    .id("incognito-banner")
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .h(px(30.))
                    .px_4()
                    .bg(p.surface2)
                    .border_b_1()
                    .border_color(p.border)
                    .text_xs()
                    .text_color(p.text2)
                    .child(icon("incognito").size_4().text_color(p.text))
                    .child(div().font_weight(FontWeight::MEDIUM).text_color(p.text).child(t("You're incognito")))
                    .child(
                        div()
                            .id("incognito-banner-off")
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.link)
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover))
                            .child(t("Turn off"))
                            .on_click(|_, _, cx| set_incognito(false, cx)),
                    )
            });
            root = root.child(self.render_topbar(window, cx)).children(self.render_tabs(cx)).children(incognito_banner).child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .children(sidebar)
                    .child(page_area.flex_1().min_w_0().h_full()),
            );
            // Shorts keep their own player
            if super::music::on(cx) && !is_shorts {
                root = root.child(self.music_bar.clone());
            }
            {
                // a smaller window keeps the mini player on screen
                let vp = window.viewport_size();
                self.mini_geom = clamp_mini(self.mini_geom, vp.width.into(), vp.height.into());
            }
            root = root.children(self.render_mini_player(cx)).children(self.render_mini_drag(cx));
            // deferred: drawn above the player, which `Shell` draws over this view
            root = root.children(self.render_drawer(window, cx).map(deferred));
        }
        root = root.children(self.render_dl_panel(cx));
        root = root.children(self.render_menu(window, cx)).children(self.render_dialog(cx)).child(deferred(self.render_toasts(cx)).with_priority(5));
        root
    }
}

/// Maximizes, or restores a maximized window.
pub fn toggle_maximize(window: &mut Window) {
    if cfg!(target_os = "linux") || !window.is_maximized() {
        window.zoom_window();
        return;
    }
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ShowWindowAsync(hwnd: isize, cmd: i32) -> i32;
        }
        if let Ok(h) = HasWindowHandle::window_handle(&*window) {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                const SW_RESTORE: i32 = 9;
                unsafe { ShowWindowAsync(w.hwnd.get(), SW_RESTORE) };
            }
        }
    }
}

/// Release notes without their "Download" section (the app installs the update itself).
fn strip_download_section(notes: &str) -> String {
    let mut out = Vec::new();
    let mut skipping = false;
    for line in notes.lines() {
        if line.starts_with("## ") {
            skipping = line.trim_start_matches('#').trim().eq_ignore_ascii_case("download");
        }
        if !skipping {
            out.push(line);
        }
    }
    out.join("\n").trim().to_string()
}

fn hide_to_tray(window: &Window) -> bool {
    #[cfg(windows)]
    { crate::tray::hide(window) }
    #[cfg(not(windows))]
    { let _ = window; false }
}

/// Brings a minimized window back (leaves maximized/normal windows as they are).
pub fn restore_window(window: &mut Window) {
    #[cfg(windows)]
    if crate::tray::restore(window) {
        return;
    }
    if !window_minimized(window) {
        return;
    }
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ShowWindowAsync(hwnd: isize, cmd: i32) -> i32;
        }
        if let Ok(h) = HasWindowHandle::window_handle(&*window) {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                const SW_RESTORE: i32 = 9;
                unsafe { ShowWindowAsync(w.hwnd.get(), SW_RESTORE) };
            }
        }
    }
}

/// Empty top-bar space that moves the window (with snap and double-click maximize).
fn drag_gap(id: &'static str) -> Stateful<Div> {
    let gap = div()
        .id(id)
        .relative()
        .h(rems(3.5))
        .window_control_area(WindowControlArea::Drag)
        .child(control_rect(WindowControlArea::Drag));
    #[cfg(target_os = "linux")]
    let gap = gap.on_mouse_down(MouseButton::Left, |event, window, cx| {
        if event.click_count == 2 {
            toggle_maximize(window);
            cx.stop_propagation();
        }
    });
    gap
}

/// macOS moves the window on a drag anywhere in its title bar strip, and the search
/// field reaches into it: selecting part of the text moved the window instead. The
/// window stays put while the pointer is over a field with text; as on Linux, an
/// empty field still moves it.
#[cfg(target_os = "macos")]
fn select_in_search(search: Entity<InputState>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            window.on_mouse_event(move |event: &MouseMoveEvent, _, window, cx| {
                // a press keeps what it started as
                if event.pressed_button.is_some() {
                    return;
                }
                let input = search.read(cx);
                let over_text = input.input_bounds().contains(&event.position) && input.text().len() > 0;
                set_window_movable(window, !over_text);
            });
        },
    )
    .absolute()
}

#[cfg(target_os = "macos")]
fn set_window_movable(window: &Window, movable: bool) {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return };
    // SAFETY: the NSView belongs to this live window, on the main thread.
    unsafe {
        let view: &AnyObject = handle.ns_view.cast().as_ref();
        let ns_window: Option<Retained<AnyObject>> = msg_send![view, window];
        let Some(ns_window) = ns_window else { return };
        let is_movable: bool = msg_send![&*ns_window, isMovable];
        if is_movable != movable {
            let _: () = msg_send![&*ns_window, setMovable: movable];
        }
    }
}

/// Minimize / maximize / close, drawn in the top bar. The OS handles the clicks
/// (WindowControlArea), so Snap Layouts on the maximize button work as usual.
fn window_controls(maximized: bool, cx: &App) -> impl IntoElement {
    let p = pal(cx);
    let btn = |id: &'static str, icon_name: &'static str, area: WindowControlArea, close: bool| {
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(rems(2.875))
            .h(rems(3.5))
            .relative()
            .text_color(p.text)
            .window_control_area(area)
            .child(control_rect(area))
            .when(close, |d| d.hover(|s| s.bg(rgb(0xc42b1c)).text_color(white())))
            .when(!close, move |d| d.hover(move |s| s.bg(p.hover)))
            .child(icon(icon_name).size_4().text_color(p.text))
            // Handle the click ourselves too: Windows only routes it to the caption button
            // when its hit test caught up with the cursor, which isn't always the case.
            // Stopping propagation keeps Windows from acting on it a second time.
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                match area {
                    WindowControlArea::Min => {
                        if !hide_to_tray(window) {
                            window.minimize_window();
                        }
                    }
                    WindowControlArea::Max => toggle_maximize(window),
                    WindowControlArea::Close => {
                        crate::save_window_bounds(window, cx);
                        if !hide_to_tray(window) {
                            window.remove_window();
                        }
                    }
                    WindowControlArea::Drag => {}
                }
            })
    };
    div()
        .flex()
        .h_full()
        .self_start()
        .child(btn("win-min", "minus", WindowControlArea::Min, false))
        .child(btn("win-max", if maximized { "copy" } else { "square" }, WindowControlArea::Max, false))
        .child(btn("win-close", "x", WindowControlArea::Close, true))
}

fn build_page_with_pause(route: &Route, initially_paused: bool, window: &mut Window, cx: &mut App) -> AnyView {
    build_page_resumed(route, initially_paused, None, window, cx)
}

fn build_page_resumed(
    route: &Route,
    initially_paused: bool,
    resume: Option<watch::WatchResume>,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    match route {
        Route::Watch { id, playlist, start } => cx
            .new(|cx| {
                watch::WatchPage::new_with_resume(id.clone(), playlist.clone(), *start, initially_paused, resume, WatchQueueOpen::Route, window, cx)
            })
            .into(),
        _ => build_page(route, window, cx),
    }
}

fn build_page_from_player(route: &Route, queue_open: WatchQueueOpen, window: &mut Window, cx: &mut App) -> AnyView {
    match route {
        Route::Watch { id, playlist, start } => cx
            .new(|cx| watch::WatchPage::new_with_resume(id.clone(), playlist.clone(), *start, false, None, queue_open, window, cx))
            .into(),
        _ => build_page(route, window, cx),
    }
}

/// Builds an ordinary route open according to the "When opening a video"
/// preference: paused-page mode prepares a normal Watch page paused; automatic
/// and explicit playback build the ordinary playing page. Deferred placeholders
/// are handled by the caller before this.
fn build_page_for_open(
    route: &Route,
    mode: store::VideoOpenMode,
    intent: PlaybackIntent,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    match intent {
        PlaybackIntent::FollowPlayer => build_page_from_player(route, WatchQueueOpen::FollowPlayer, window, cx),
        PlaybackIntent::PlaylistPlay => build_page_from_player(route, WatchQueueOpen::PlaylistPlay, window, cx),
        _ if route_open_mode(route, mode, intent) == OrdinaryOpenMode::PausedPage => {
            build_page_with_pause(route, true, window, cx)
        }
        _ => build_page(route, window, cx),
    }
}

fn build_page(route: &Route, window: &mut Window, cx: &mut App) -> AnyView {
    match route {
        Route::Home => cx.new(|cx| home::HomePage::new(0, window, cx)).into(),
        Route::Explore(i) => cx.new(|cx| home::HomePage::new(i + 1, window, cx)).into(),
        Route::Shorts(id) => cx.new(|cx| shorts::ShortsPage::new(id.clone(), window, cx)).into(),
        Route::Subscriptions => cx.new(|cx| subscriptions::FeedPage::new(window, cx)).into(),
        Route::Channels => cx.new(|cx| subscriptions::ChannelsPage::new(window, cx)).into(),
        Route::History => cx.new(|cx| library::HistoryPage::new(window, cx)).into(),
        Route::Notifications => cx.new(|cx| notifications::NotificationsPage::new(window, cx)).into(),
        Route::Library => cx.new(|cx| library::LibraryPage::new(window, cx)).into(),
        Route::LocalPlaylist(id) => cx.new(|cx| playlist::PlaylistPage::local(*id, window, cx)).into(),
        Route::Playlist(id) => cx.new(|cx| playlist::PlaylistPage::remote(id.clone(), window, cx)).into(),
        Route::Search(q) => cx.new(|cx| search::SearchPage::new(q.clone(), window, cx)).into(),
        Route::Channel(id) => cx.new(|cx| channel::ChannelPage::new(id.clone(), window, cx)).into(),
        Route::Watch { id, playlist, start } => {
            cx.new(|cx| watch::WatchPage::new(id.clone(), playlist.clone(), *start, window, cx)).into()
        }
        Route::Settings => cx.new(|cx| settings::SettingsPage::new(window, cx)).into(),
        Route::Downloads => cx.new(|cx| downloads::DownloadsPage::new(window, cx)).into(),
    }
}

/// Shows a download in the system file manager.
pub fn reveal_in_folder(path: &str, cx: &mut App) {
    let path = std::path::Path::new(path);
    if !path.exists() {
        toast(cx, t("File not found (moved or deleted)"));
        return;
    }
    if path.is_dir() {
        let _ = open::that(path);
        return;
    }
    #[cfg(windows)]
    {
        // SHOpenFolderAndSelectItems can block and run its own message loop (it shows
        // an error dialog when Explorer can't open the folder). That must not happen on
        // GPUI's thread, so it runs on its own thread with its own COM apartment.
        let path = path.to_path_buf();
        let _ = std::thread::Builder::new().name("reveal-in-folder".into()).spawn(move || {
            if !select_in_explorer(&path) {
                if let Some(folder) = path.parent() {
                    let _ = open::that(folder);
                }
            }
        });
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        if let Some(folder) = path.parent() {
            let _ = open::that(folder);
        }
    }
}

#[cfg(windows)]
fn select_in_explorer(path: &std::path::Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};
    use windows::core::PCWSTR;

    let Ok(path) = std::path::absolute(path) else { return false };
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let item = ILCreateFromPathW(PCWSTR(wide.as_ptr()));
        let ok = !item.is_null() && {
            let result = SHOpenFolderAndSelectItems(item, None, 0);
            ILFree(Some(item));
            result.is_ok()
        };
        if com {
            CoUninitialize();
        }
        ok
    }
}

/// Redraws every built page (current, back and forward history). Pages are cached
/// views, so a settings change (density, corners, columns, accent...) only shows
/// after their entities are notified.
pub fn refresh_all_pages(cx: &mut App) {
    let Some(app) = cx.try_global::<AppHandle>().and_then(|h| h.0.upgrade()) else { return };
    let ids: Vec<EntityId> = {
        let a = app.read(cx);
        [a.page.entity_id(), a.mini_view.entity_id()].into_iter()
            .chain(a.history.iter().map(|e| e.page.entity_id()))
            .chain(a.forward.iter().map(|e| e.page.entity_id()))
            .collect()
    };
    for id in ids {
        cx.notify(id);
    }
    app.update(cx, |_, cx| cx.notify());
    cx.refresh_windows();
}

/// True when the window is minimized (iconic). Elsewhere a hidden window counts as minimized.
fn window_minimized(window: &Window) -> bool {
    #[cfg(windows)]
    {
        if crate::tray::is_hidden(window) {
            return true;
        }
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        #[link(name = "user32")]
        unsafe extern "system" {
            fn IsIconic(hwnd: isize) -> i32;
        }
        if let Ok(h) = HasWindowHandle::window_handle(window) {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                return unsafe { IsIconic(w.hwnd.get()) } != 0;
            }
        }
        false
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        true
    }
}

struct MiniDrag {
    resize: bool,
    start: Point<Pixels>,
    right: f32,
    bottom: f32,
    w: f32,
    moved: bool,
    /// started by dragging the video (`begin_mini_drag`), not the title strip
    from_video: bool,
}

const MINI_MIN_W: f32 = 260.0;
const MINI_MAX_W: f32 = 960.0;

/// Keeps the mini player (right, bottom, width) inside a vw x vh window.
fn clamp_mini((right, bottom, w): (f32, f32, f32), vw: f32, vh: f32) -> (f32, f32, f32) {
    let w = w.clamp(MINI_MIN_W, MINI_MAX_W).min((vw - 16.0).max(MINI_MIN_W));
    // video plus the title strip
    let h = w * 9.0 / 16.0 + 52.0;
    let right = right.clamp(8.0, (vw - w - 8.0).max(8.0));
    let bottom = bottom.clamp(8.0, (vh - h - 8.0).max(8.0));
    (right, bottom, w)
}

fn load_mini_geom() -> (f32, f32, f32) {
    store::kv_get("mini_geom")
        .and_then(|s| {
            let v: Vec<f32> = s.split(',').filter_map(|x| x.parse().ok()).collect();
            (v.len() == 3).then(|| (v[0], v[1], v[2]))
        })
        .map(|(r, b, w)| (r.max(8.0), b.max(8.0), w.clamp(MINI_MIN_W, MINI_MAX_W)))
        .unwrap_or((16.0, 16.0, 400.0))
}

/// youtube.com's player menu: dark and translucent, rounded, 40 px rows with a
/// 24 px icon, and a switch-like checkbox at the end of on/off rows.
/// The open menu, drawn in the window it was opened in. A long menu scrolls
/// rather than running off a small window (the picture-in-picture one).
pub(crate) fn menu_element(window: &Window, cx: &App) -> Option<AnyElement> {
    if !menu_belongs_to(window, cx) {
        return None;
    }
    let p = pal(cx);
    let max_h = (window.viewport_size().height - px(16.)).max(px(80.));
    let (pos, content) = cx.global::<OpenMenu>().0.clone()?;
    if let MenuContent::Player(items) = content {
        return Some(player_menu(pos, items, max_h));
    }
    let body = match content {
        MenuContent::View(view) => view.into_any_element(),
        MenuContent::Player(_) => unreachable!(),
        MenuContent::Items(items) => div()
            .children(items.into_iter().enumerate().flat_map(|(i, it)| {
                let mut elements = Vec::new();
                if it.divider {
                    elements.push(div().mx_2().my_1().h(px(1.)).bg(p.border).into_any_element());
                }
                let act = it.action.clone();
                elements.push(
                    div()
                        .id(SharedString::from(format!("mi-{i}")))
                        .flex()
                        .items_center()
                        .gap_4()
                        .px_4()
                        .h_9()
                        .cursor_pointer()
                        .text_sm()
                        .text_color(p.text)
                        .hover(move |s| s.bg(p.hover))
                        .child(icon(it.icon).size_5().text_color(p.text))
                        .child(div().flex_1().child(it.label.clone()))
                        .when(it.submenu, |d| d.child(icon("chevron-right").size_4().text_color(p.text2)))
                        .on_click(move |_, window, cx| {
                            cx.set_global(OpenMenu(None));
                            act(window, cx);
                            cx.refresh_windows();
                        })
                        .into_any_element(),
                );
                elements
            }))
            .into_any_element(),
    };
    Some(
        deferred(
            anchored().position(pos).snap_to_window_with_margin(px(8.)).child(
                div()
                    .id("ctx-menu")
                    .occlude()
                    .min_w(px(240.))
                    .max_h(max_h)
                    .overflow_y_scroll()
                    .py_2()
                    .rounded_xl()
                    .bg(p.surface2)
                    .border_1()
                    .border_color(p.border)
                    .shadow_xl()
                    .on_mouse_down_out(|_, _, cx| {
                        cx.set_global(OpenMenu(None));
                        cx.refresh_windows();
                    })
                    .child(body),
            ),
        )
        .with_priority(3)
        .into_any_element(),
    )
}

fn player_menu(pos: Point<Pixels>, items: Vec<MenuItem>, max_h: Pixels) -> AnyElement {
    let text = hsla(0., 0., 0.933, 1.);
    let rows = items.into_iter().enumerate().map(move |(i, it)| {
        let act = it.action.clone();
        div()
            .when(it.divider, |d| d.child(div().mx_0().my_1().h(px(1.)).bg(hsla(0., 0., 1., 0.2))))
            .child(
                div()
                    .id(SharedString::from(format!("pm-{i}")))
                    .flex()
                    .items_center()
                    .h(px(40.))
                    .pr(px(15.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(text)
                    .hover(|s| s.bg(hsla(0., 0., 1., 0.1)))
                    .child(div().w(px(44.)).flex_none().flex().justify_center().child(icon(it.icon).size(px(20.)).text_color(text)))
                    .child(div().flex_1().pr_4().child(it.label.clone()))
                    .when_some(it.checked, |d, on| d.child(menu_checkbox(on)))
                    .on_click(move |_, window, cx| {
                        cx.set_global(OpenMenu(None));
                        act(window, cx);
                        cx.refresh_windows();
                    }),
            )
    });
    deferred(
        anchored().position(pos).snap_to_window_with_margin(px(8.)).child(
            div()
                .id("ctx-menu")
                .occlude()
                .w(px(270.))
                .max_h(max_h)
                .overflow_y_scroll()
                .py_2()
                .rounded(px(12.))
                // youtube.com blurs what's behind its 60% black; without a blur, a darker fill keeps it readable
                .bg(hsla(0., 0., 0.08, 0.9))
                .on_mouse_down_out(|_, _, cx| {
                    cx.set_global(OpenMenu(None));
                    cx.refresh_windows();
                })
                .children(rows),
        ),
    )
    .with_priority(3)
    .into_any_element()
}

/// youtube.com's on/off checkbox in its menus: a small pill with a knob.
fn menu_checkbox(on: bool) -> impl IntoElement {
    div()
        .flex_none()
        .w(px(34.))
        .h(px(14.))
        .rounded_full()
        .bg(if on { hsla(0., 0., 1., 0.45) } else { hsla(0., 0., 1., 0.3) })
        .relative()
        .child(
            div()
                .absolute()
                .top(px(-3.))
                .when(on, |d| d.right(px(-2.)))
                .when(!on, |d| d.left(px(-2.)))
                .size(px(18.))
                .rounded_full()
                .bg(if on { hsla(0., 0., 1., 1.) } else { hsla(0., 0., 0.75, 1.) })
                .shadow_sm(),
        )
}
