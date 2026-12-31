//! What the system media controls show and send, for Linux MPRIS (`mpris`),
//! macOS Now Playing (`now_playing`), and Windows SMTC (`media_controls`): a
//! snapshot of the active player, the commands sent back, and following the active
//! player tab.
use crate::player::controller::{Player, PlayerHandle, player};
use gpui_kit::{App, Global};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

/// The published position is corrected when the player's clock drifts this far
/// from what the system extrapolates (a seek, a stall).
const DRIFT: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Command {
    Play,
    Pause,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Toggle,
    Stop,
    Next,
    Previous,
    /// To a position in seconds.
    Seek(f64),
    /// By an offset in seconds.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    SeekBy(f64),
    /// Bring the window to the front.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Raise,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum State {
    Playing,
    Paused,
    Stopped,
}

/// Metadata of the selected inert/pending video tab. It is published as paused
/// with no duration/seek/next capability without claiming any engine playback.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PendingMeta {
    pub key: String,
    pub id: String,
    pub title: String,
    pub channel: String,
}

impl PendingMeta {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            id: self.id.clone(),
            title: self.title.clone(),
            channel: self.channel.clone(),
            duration: 0.0,
            rate: 0.0,
            speed: 1.0,
            state: State::Paused,
            live: false,
            can_next: false,
            can_previous: false,
        }
    }
}

/// Currently selected pending/restored placeholder, if any. A global so the
/// media-session followers republish when the selected tab changes.
#[derive(Clone, Default)]
pub(crate) struct PendingSelection(pub Option<PendingMeta>);
impl Global for PendingSelection {}

pub(crate) fn set_pending_selection(meta: Option<PendingMeta>, cx: &mut App) {
    if cx.try_global::<PendingSelection>().is_none_or(|current| current.0 != meta) {
        cx.set_global(PendingSelection(meta));
    }
}

fn pending_selection(cx: &App) -> Option<PendingMeta> {
    cx.try_global::<PendingSelection>().and_then(|selection| selection.0.clone())
}

fn current_snapshot(cx: &App) -> (Option<Snapshot>, f64) {
    if let Some(meta) = pending_selection(cx) {
        let snapshot = meta.snapshot();
        return (Some(snapshot), 0.0);
    }
    let p = player(cx).read(cx);
    (Snapshot::of(p), p.time)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Snapshot {
    pub id: String,
    pub title: String,
    pub channel: String,
    /// Seconds; 0 for live streams and while unknown.
    pub duration: f64,
    /// How fast the position moves: the speed while playing, 0 otherwise.
    pub rate: f64,
    /// The playback speed, also while paused.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub speed: f64,
    pub state: State,
    pub live: bool,
    pub can_next: bool,
    pub can_previous: bool,
}

impl Snapshot {
    pub fn of(p: &Player) -> Option<Snapshot> {
        let video = p.video.as_ref()?;
        let state = if p.eof {
            State::Stopped
        } else if p.paused || p.error.is_some() {
            State::Paused
        } else {
            State::Playing
        };
        // while loading or buffering the clock stands still, and so should the widget
        let moving = state == State::Playing && !p.loading && !p.buffering && !p.seeking;
        let live = video.is_live || p.streams.as_ref().is_some_and(|s| s.is_live);
        Some(Snapshot {
            id: video.id.clone(),
            title: video.title.clone(),
            channel: video.channel_name.clone(),
            duration: if live { 0.0 } else { p.duration.max(0.0).round() },
            rate: if moving { p.speed } else { 0.0 },
            speed: p.speed,
            state,
            live,
            // as the player's own buttons: the next queue item, else YouTube's "Up next"
            can_next: p.queue_pos.is_some_and(|i| i + 1 < p.queue.len()) || p.autoplay_next.is_some(),
            // the previous queue item, else the video watched before, else the start
            can_previous: true,
        })
    }

    pub fn can_seek(&self) -> bool {
        !self.live && self.duration > 0.0
    }
}

/// The 16:9 thumbnail, without the letterbox bars of the default one.
pub(crate) fn thumbnail_url(id: &str) -> String {
    format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg")
}

/// Where the published position was last set, to extrapolate it the way the
/// system does and notice when the player's clock jumps away from it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Clock {
    anchor: Option<(f64, Instant)>,
}

impl Clock {
    pub fn set(&mut self, time: f64) {
        self.anchor = Some((time, Instant::now()));
    }

    /// The position the system shows now.
    pub fn position(&self, rate: f64) -> f64 {
        self.anchor.map_or(0.0, |(at, when)| at + when.elapsed().as_secs_f64() * rate)
    }

    /// Whether the player's clock is no longer where the system thinks it is.
    pub fn drifted(&self, rate: f64, time: f64) -> bool {
        self.anchor.is_none() || (self.position(rate) - time).abs() > DRIFT
    }
}

/// Calls `on_change` with the selected pending placeholder's metadata or the
/// active player's snapshot and position whenever either changes, following the
/// active tab.
pub(crate) fn follow(cx: &mut App, on_change: impl FnMut(Option<Snapshot>, f64, &mut App) + 'static) {
    let on_change: OnChange = Rc::new(RefCell::new(on_change));
    if cx.try_global::<PendingSelection>().is_none() {
        cx.set_global(PendingSelection(None));
    }
    emit(&on_change, cx);
    let active = player(cx);
    let observer = {
        let on_change = on_change.clone();
        cx.observe(&active, move |_, cx| emit(&on_change, cx))
    };
    let mut binding = (active.entity_id(), observer);
    let pending_change = on_change.clone();
    cx.observe_global::<PendingSelection>(move |cx| emit(&pending_change, cx)).detach();
    cx.observe_global::<PlayerHandle>(move |cx| {
        let active = player(cx);
        if binding.0 != active.entity_id() {
            let observer_change = on_change.clone();
            binding = (
                active.entity_id(),
                cx.observe(&active, move |_, cx| emit(&observer_change, cx)),
            );
            emit(&on_change, cx);
        }
    })
    .detach();
}

type OnChange = Rc<RefCell<dyn FnMut(Option<Snapshot>, f64, &mut App)>>;

fn emit(on_change: &OnChange, cx: &mut App) {
    let (snapshot, time) = current_snapshot(cx);
    (on_change.borrow_mut())(snapshot, time, cx);
}

/// Carries out a command from the system's media controls on the active player,
/// the same way the player's own buttons and shortcuts do.
pub(crate) fn apply(command: Command, cx: &mut App) {
    // A selected pending/restored placeholder owns media Play/Play-Pause even
    // when an unrelated engine still has a video loaded (independent tabs or a
    // shared mini player). It has no seek/next/pause capability to advertise.
    if let Some(meta) = pending_selection(cx) {
        let pip = crate::ui::pip::handle(cx);
        let main = cx.windows().into_iter().find(|w| Some(*w) != pip);
        match command {
            Command::Play | Command::Toggle => {
                let key = meta.key.clone();
                if let Some(main) = main {
                    let _ = main.update(cx, |_, window, cx| {
                        crate::ui::app::play_restored_tab(key, window, cx);
                    });
                }
            }
            Command::Raise => {
                if let Some(main) = main {
                    let _ = main.update(cx, |_, window, _| {
                        crate::ui::app::restore_window(window);
                        window.activate_window();
                    });
                }
            }
            _ => {}
        }
        return;
    }
    if player(cx).read(cx).video.is_none() {
        if matches!(command, Command::Play | Command::Toggle) {
            let pip = crate::ui::pip::handle(cx);
            if let Some(main) = cx.windows().into_iter().find(|w| Some(*w) != pip) {
                let _ = main.update(cx, |_, window, cx| {
                    crate::ui::app::play_active_inert(window, cx);
                });
            }
        }
        return;
    }
    if let Command::Next | Command::Previous | Command::Raise = command {
        // moving through "Up next" opens the watch page, which needs the main window
        let pip = crate::ui::pip::handle(cx);
        let Some(main) = cx.windows().into_iter().find(|w| Some(*w) != pip) else { return };
        let _ = main.update(cx, |_, window, cx| match command {
            Command::Next => crate::ui::app::play_next(window, cx),
            Command::Previous => crate::ui::app::play_previous(window, cx),
            _ => {
                crate::ui::app::restore_window(window);
                window.activate_window();
            }
        });
        return;
    }
    player(cx).update(cx, |p, cx| {
        match command {
            Command::Play if p.eof || p.paused => p.toggle_pause(cx),
            Command::Pause | Command::Stop if !p.paused => p.set_paused(true, cx),
            Command::Toggle => p.toggle_pause(cx),
            Command::Seek(t) => p.seek_to(t),
            Command::SeekBy(by) => {
                let t = p.time + by;
                p.seek_to(t);
            }
            _ => return,
        }
        cx.notify();
    });
}

#[cfg(test)]
mod pending_tests {
    use super::{PendingMeta, Snapshot, State};

    #[::core::prelude::v1::test]
    fn pending_metadata_advertises_paused_unseekable_without_playback() {
        let meta = PendingMeta {
            key: "pending-1".into(),
            id: "dQw4w9WgXcQ".into(),
            title: "Saved title".into(),
            channel: "PL123".into(),
        };
        let snapshot: Snapshot = meta.snapshot();
        assert_eq!(snapshot.id, "dQw4w9WgXcQ");
        assert_eq!(snapshot.title, "Saved title");
        assert_eq!(snapshot.channel, "PL123");
        assert_eq!(snapshot.state, State::Paused);
        assert_eq!(snapshot.rate, 0.0, "the clock does not move");
        assert_eq!(snapshot.duration, 0.0);
        assert!(!snapshot.can_seek(), "pending tabs have no seek capability");
        assert!(!snapshot.can_next);
        assert!(!snapshot.can_previous);
    }
}
