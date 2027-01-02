//! Player controller: owns the mpv instance, stream selection, SponsorBlock, queue and progress.
use super::mpv::{Mpv, MpvEvent, PropValue};
use crate::i18n::{t as translate, tf};
use crate::api::services::{self, Segment};
use crate::api::streams;
use crate::api::types::*;
use crate::store;
use crate::ui::{blocking, toast};
use gpui_kit::*;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

struct FrameProgress {
    presented: u64,
    position: f64,
    since: Instant,
    min_advance: f64,
}

impl FrameProgress {
    fn new(presented: u64, position: f64) -> Self {
        Self { presented, position, since: Instant::now(), min_advance: 3.0 }
    }
}

pub enum PlayerEvent {
    Ended,
    Loaded,
    PlaybackReadyChanged,
    /// average colour of the picture changed (ambient mode)
    Ambient,
    QueueChanged,
    Feedback,
}

/// Restored-descriptor launch policy carried across shared displacement and
/// independent-engine eviction (#159).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RestoredLaunchPolicy {
    /// Raw restored offset still awaiting duration resolution/clamping, if any.
    pub(crate) restored_start: Option<f64>,
    /// Near-end playback must hold at Replay instead of auto-advancing.
    pub(crate) replay_at_end: bool,
}

/// What a key (or a click on the video) just did, shown over the video the way
/// youtube.com does (see `view::feedback_layers`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KeyboardFeedback {
    Volume(f64),
    Seek(f64),
    /// the playback speed after a change from the keyboard
    Speed(f64),
    /// playback started or paused: the round icon in the middle that grows and fades
    Play,
    Pause,
    /// muted (true) or unmuted
    Mute(bool),
}

const SEEK_DISK_CACHE_LIMIT: u64 = 128 * 1024 * 1024;
const BACK_CACHE_SIZE: &str = "12MiB";
const SEEK_BACK_CACHE_SIZE: &str = "20MiB";

/// Forward cache: "Read further ahead" keeps about 20 minutes of a 1080p video.
fn cache_bytes(s: &store::Settings) -> &'static str {
    if s.read_ahead { "400MiB" } else { "48MiB" }
}

fn cache_secs(s: &store::Settings) -> &'static str {
    if s.read_ahead { "1200" } else { "40" }
}

/// Selects the first validated writable absolute cache directory.
fn select_cache_dir(candidates: &[PathBuf]) -> Option<PathBuf> {
    for dir in candidates {
        match super::mpv::validate_cache_dir(dir) {
            Ok(()) => return Some(dir.clone()),
            Err(e) => eprintln!("[player] Playback cache directory {} unavailable: {e}", dir.display()),
        }
    }
    None
}

/// Embedded libmpv can have no default cache directory, so provide a validated
/// one under the app data directory with a temporary fallback.
fn playback_cache_dir() -> Option<PathBuf> {
    select_cache_dir(&[
        store::data_dir().join("playback-cache"),
        std::env::temp_dir(),
    ])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiskCacheRequest {
    Enable,
    Disable,
}

#[derive(Clone, Copy, Debug)]
struct PendingDiskCacheSet {
    reply_id: u64,
    request: DiskCacheRequest,
}

/// Tracks whether the current engine can safely use a disk cache and keeps the
/// file-local back-buffer policy in sync with runtime disk-cache changes.
#[derive(Default)]
struct SeekDiskCache {
    ready: bool,
    rejected: bool,
    pending: Vec<PendingDiskCacheSet>,
}

impl SeekDiskCache {
    fn reset_engine(&mut self, ready: bool) {
        self.ready = ready;
        self.rejected = false;
        self.pending.clear();
    }

    fn reset_file(&mut self) {
        self.pending.clear();
    }

    fn set_target_active(
        &mut self,
        active: bool,
        mut set_back_bytes: impl FnMut(&str),
        mut set_cache_on_disk: impl FnMut(bool) -> std::result::Result<u64, String>,
    ) {
        if !self.ready || self.rejected {
            return;
        }
        if active {
            set_back_bytes(SEEK_BACK_CACHE_SIZE);
            match set_cache_on_disk(true) {
                Ok(reply_id) => self.pending.push(PendingDiskCacheSet {
                    reply_id,
                    request: DiskCacheRequest::Enable,
                }),
                Err(error) => {
                    eprintln!("[player] mpv rejected enabling disk caching: {error}");
                    self.rejected = true;
                    set_back_bytes(BACK_CACHE_SIZE);
                }
            }
        } else {
            set_back_bytes(BACK_CACHE_SIZE);
            match set_cache_on_disk(false) {
                Ok(reply_id) => self.pending.push(PendingDiskCacheSet {
                    reply_id,
                    request: DiskCacheRequest::Disable,
                }),
                Err(error) => {
                    eprintln!("[player] mpv rejected disabling disk caching: {error}");
                }
            }
        }
    }

    fn on_set_reply(
        &mut self,
        reply_id: u64,
        error: Option<String>,
        mut set_back_bytes: impl FnMut(&str),
    ) {
        let Some(index) = self.pending.iter().position(|pending| pending.reply_id == reply_id) else {
            return;
        };
        let pending = self.pending.remove(index);
        let Some(error) = error else { return };
        match pending.request {
            DiskCacheRequest::Enable => {
                eprintln!("[player] mpv rejected enabling disk caching: {error}");
                self.rejected = true;
                set_back_bytes(BACK_CACHE_SIZE);
            }
            DiskCacheRequest::Disable => {
                eprintln!("[player] mpv rejected disabling disk caching: {error}");
            }
        }
    }
}

/// Picture presets: (key, label, [brightness, tint hue in degrees, tint strength, unused]).
/// The look is a layer drawn over the picture, not a video filter: it costs no
/// CPU and leaves the video itself (and screenshots) untouched.
pub const PICTURE_PRESETS: &[(&str, &str, [i32; 4])] = &[
    ("normal", "Normal", [0, 0, 0, 0]),
    ("brighter", "Brighter", [30, 0, 0, 0]),
    ("darker", "Darker", [-30, 0, 0, 0]),
    ("warm", "Warm", [0, 30, 20, 0]),
    ("cool", "Cool", [0, 210, 20, 0]),
    ("sepia", "Sepia", [-10, 35, 35, 0]),
];

/// The adjustments in the Picture panel, in the order of `picture_adjust`.
pub const PICTURE_ADJUSTMENTS: [&str; 3] = ["Brightness", "Hue", "Tint strength"];

fn picture_values(preset: &str) -> Option<[i32; 4]> {
    PICTURE_PRESETS.iter().find(|p| p.0 == preset).map(|p| p.2)
}

/// The adjustment values, as the panel shows them.
pub fn picture_all(s: &store::Settings) -> [i32; 3] {
    let a = picture_values(&s.picture_preset).unwrap_or(s.picture_adjust);
    [a[0].clamp(-100, 100), a[1].rem_euclid(360), a[2].clamp(0, 100)]
}

fn picture_preset_for(v: [i32; 4]) -> &'static str {
    PICTURE_PRESETS.iter().find(|p| p.2 == v).map(|p| p.0).unwrap_or("custom")
}

/// The label of the current picture look, for the Picture row in the settings menu.
pub fn picture_label(s: &store::Settings) -> &'static str {
    PICTURE_PRESETS.iter().find(|p| p.0 == s.picture_preset).map(|p| p.1).unwrap_or("Custom")
}

/// The layers drawn over the picture for the current look: a white or black one
/// for the brightness, then a coloured one for the tint. Empty for a normal picture.
pub fn picture_layers(s: &store::Settings) -> Vec<gpui::Hsla> {
    let [b, hue, strength] = picture_all(s);
    let mut layers = Vec::new();
    if b > 0 {
        layers.push(gpui::hsla(0., 0., 1., b as f32 / 100.0 * 0.5));
    } else if b < 0 {
        layers.push(gpui::hsla(0., 0., 0., -b as f32 / 100.0 * 0.75));
    }
    if strength > 0 {
        layers.push(gpui::hsla(hue as f32 / 360.0, 1.0, 0.5, strength as f32 / 100.0 * 0.4));
    }
    layers
}

/// The caption margin (mpv's 720-line scale) while the controls are hidden.
pub const CAPTION_MARGIN: u32 = 40;
const CAPTION_SIDE_MARGIN: u32 = 48;

/// How long a hidden window or background tab keeps decoding: turning video back on
/// makes mpv fetch and buffer again, which also interrupts the sound (#427, #707).
const STOP_VIDEO_AFTER: Duration = Duration::from_secs(60);

pub struct Player {
    /// where captions sit above the bottom edge (see [`Player::set_caption_margin`])
    caption_margin: std::cell::Cell<u32>,
    /// speed to go back to while a press-and-hold plays at 2x
    pub boost: Option<f64>,
    mpv: Option<Arc<Mpv>>,
    force_software_renderer: bool,
    /// Why the GPU renderer fell back to software copy-back, shown in Stats.
    renderer_fallback: Option<String>,
    last_renderer_log: Instant,
    engine_generation: u64,
    foreground: bool,
    /// This player's tab has been in the background for a while, so its video is off.
    tab_parked: bool,
    park_generation: u64,
    in_pip: bool,
    /// the main window is minimized or hidden in the tray (see `set_window_hidden`)
    window_hidden: bool,
    /// Bumped on every minimize/restore, so a pending "stop decoding" timer of an
    /// earlier minimize does nothing.
    hide_generation: u64,
    pub init_error: Option<String>,
    pub video: Option<VideoItem>,
    pub streams: Option<Arc<StreamInfo>>,
    pub loading: bool,
    pub playback_ready: bool,
    pub error: Option<String>,
    pub quality: u32,
    pub audio_only: bool,
    pub time: f64,
    pub duration: f64,
    pub paused: bool,
    pub buffering: bool,
    pub seeking: bool,
    cache_time: f64,
    cache_ranges: Option<Vec<(f64, f64)>>,
    // End of contiguous data from the last seek, and the farthest buffered end to reconnect.
    seek_cache_target: Option<(f64, f64)>,
    seek_disk_bytes: u64,
    seek_disk_cache: SeekDiskCache,
    preloaded_until: f64,
    pub volume: f64,
    pub muted: bool,
    pub rotation: u16,
    pub speed: f64,
    /// Frame rate of the file mpv plays, kept from the `container-fps` event so
    /// the quality readout does not query mpv on every render.
    fps: f64,
    keyboard_feedback: Option<(KeyboardFeedback, Task<()>)>,
    /// counts feedback shown, so each one starts its animation afresh
    feedback_serial: u64,
    pub eof: bool,
    pub frame: Option<Arc<RenderImage>>,
    old_frames: Vec<Arc<RenderImage>>,
    pub video_size: (f64, f64),
    pub segments: Vec<Segment>,
    skipped: SbSkips,
    pub sb_prompt: Option<Segment>,
    muted_by_sb: bool,
    /// when the ambient colour last changed (see `MpvEvent::Frame`)
    ambient_at: std::time::Instant,
    pub caption: Option<usize>,
    pub queue: Vec<VideoItem>,
    pub queue_pos: Option<usize>,
    pub(crate) autoplay_next: Option<VideoItem>,
    /// Videos played before the current one in this session, newest last,
    /// for "previous" when there is no queue to step back through.
    played_before: Vec<VideoItem>,
    /// The video "previous" is going back to, whose `play` isn't remembered.
    going_back: Option<String>,
    queue_serial: u64,
    queue_shuffle: bool,
    queue_scroll_y: Option<(u64, Pixels)>,
    pub chapters: Vec<Chapter>,
    pub heatmap: Vec<(f64, f64, f32)>,
    /// archived annotations of the current video
    pub annotations: Arc<Vec<crate::api::annotations::Annotation>>,
    /// YouTube end-screen cards (#334)
    pub endscreen: Arc<Vec<crate::api::types::EndScreenElement>>,
    /// average colour of recent frames, for the ambient glow
    pub ambient: Option<Rgba>,
    ambient_tick: u32,
    /// black bars found in recent frames, for the "Auto" aspect mode
    pub auto_crop: super::aspect::AutoCrop,
    pub loop_video: bool,
    /// A-B repeat: the start and end of the looped section, in seconds.
    pub ab_a: Option<f64>,
    pub ab_b: Option<f64>,
    pub loop_queue: bool,
    load_serial: u64,
    last_progress_save: f64,
    history_report: Option<crate::api::web::PlaybackReport>,
    pub storyboard: Option<Storyboard>,
    last_prop_notify: std::time::Instant,
    fallback_tried: bool,
    /// times a live stream reached its end and was joined again (#264)
    live_rejoins: u32,
    streams_fetched_at: Option<Instant>,
    paused_since: Option<Instant>,
    stale_recovery_tried: bool,
    frame_progress: Option<FrameProgress>,
    hold_picture: Option<u64>,
    playback_timing: Option<(&'static str, Instant)>,
    recovering_picture: bool,
    pub channel_id: Option<String>,
    pub audio_track: Option<String>,
    /// "Stats for nerds" overlay
    pub show_stats: bool,
    /// Restored near-end playback is held at the clamped end for Replay instead of
    /// auto-advancing to Up next.
    restored_replay_at_end: bool,
    /// Raw restored launch offset awaiting duration resolution/clamping.
    restored_start: Option<f64>,
    /// This load originated from a restored descriptor and carries its launch
    /// policy across shared displacement / independent-engine eviction (#159).
    restored_launch: bool,
    /// This load started paused for a prepared page or restored/evicted tab (#159);
    /// its authoritative position stays in `prepared_position` until playback runs.
    prepared_load: bool,
    /// Launch/resume position of a prepared load, including an explicit zero.
    /// `None` means the route/ledger policy still decides (for example while an
    /// ordinary resume has not resolved yet or a live stream has no position).
    prepared_position: Option<f64>,
    /// The prepared load is still sitting where it was prepared and no explicit
    /// Play has released it. Progress, ledger checkpoints, remote reporting and
    /// SponsorBlock side effects stay dormant while this is true.
    prepared_paused: bool,
    /// Unavailable playlist continuation retained while a prepared paused page
    /// waits for explicit Play, then consumed to schedule the delayed skip.
    unavailable_skip: UnavailableSkipState,
    watch_launch: Option<WatchLaunch>,
    /// Launch offset for the current load's in-flight stream lookup. A same-video
    /// paused takeover or explicit prepared seek updates it so a still-pending
    /// metadata callback resolves the latest authoritative position instead of the
    /// outgoing tab's captured start (#159).
    pending_start: Option<f64>,
    /// Stable identity for local-ledger checkpoint ownership arbitration.
    checkpoint_owner: u64,
    /// Ledger updated_at baseline/reference from this owner's last claim or write;
    /// older/unchanged positions are ignored by paused-resume reconciliation.
    checkpoint_baseline: Option<i64>,
    /// Test-only guard so headless player regressions exercise transport and
    /// timers without loading libmpv or fetching network media.
    #[cfg(test)]
    test_disable_engine: bool,
}

static NEXT_CHECKPOINT_OWNER: AtomicU64 = AtomicU64::new(1);

impl EventEmitter<PlayerEvent> for Player {}

pub struct PlayerHandle {
    active: Entity<Player>,
    tabs: Vec<WeakEntity<Player>>,
}
impl Global for PlayerHandle {}

pub fn player(cx: &App) -> Entity<Player> {
    cx.global::<PlayerHandle>().active.clone()
}

pub fn init(cx: &mut App) {
    let active = cx.new(Player::new);
    cx.set_global(PlayerHandle { tabs: vec![active.downgrade()], active });
}

pub(crate) fn new_tab_player(cx: &mut App) -> Entity<Player> {
    let player = cx.new(Player::new);
    let registry = cx.global_mut::<PlayerHandle>();
    registry.tabs.retain(|tab| tab.upgrade().is_some());
    registry.tabs.push(player.downgrade());
    player
}

pub(crate) fn set_active_player(player: Entity<Player>, cx: &mut App) {
    cx.global_mut::<PlayerHandle>().active = player;
}

pub(crate) fn tab_players(cx: &App) -> Vec<Entity<Player>> {
    cx.global::<PlayerHandle>().tabs.iter().filter_map(WeakEntity::upgrade).collect()
}

/// How many videos back "previous" can go.
const PLAYED_BEFORE_LIMIT: usize = 50;

/// SponsorBlock segments that were already auto-skipped in this playthrough.
/// Seeking back into one must not skip it again: that is how the "Unskip"
/// toast lets the viewer watch what was cut. A loop or a replay starts a new
/// playthrough and re-arms every segment (#607). An A-B repeat deliberately
/// keeps the state: re-arming inside a section the viewer chose to repeat
/// would skip it again on every pass and fight the loop.
#[derive(Default)]
struct SbSkips(HashSet<String>);

impl SbSkips {
    fn begin_playthrough(&mut self) {
        self.0.clear();
    }

    /// Claims the segment for this playthrough, returning whether it should be
    /// skipped now. A segment already claimed stays playable on later seeks.
    fn claim(&mut self, uuid: &str) -> bool {
        self.0.insert(uuid.to_string())
    }
}

pub fn enqueue(v: VideoItem, cx: &mut App) {
    player(cx).update(cx, |p, cx| {
        if p.video.is_none() {
            p.queue.push(v.clone());
            p.queue_pos = Some(p.queue.len() - 1);
            p.play(v, None, cx);
        } else {
            if p.queue.is_empty() {
                if let Some(cur) = p.video.clone() {
                    p.queue.push(cur);
                    p.queue_pos = Some(0);
                }
            }
            p.queue.push(v);
        }
        cx.notify();
    });
}

pub const EQ_PRESETS: &[(&str, &str, &str)] = &[
    ("flat", "Off", ""),
    ("bass", "Bass boost", "equalizer=f=60:width_type=o:w=1.5:g=6,equalizer=f=150:width_type=o:w=1.5:g=4"),
    ("voice", "Voice", "equalizer=f=300:width_type=o:w=1.5:g=-3,equalizer=f=1500:width_type=o:w=2:g=4,equalizer=f=3500:width_type=o:w=1.5:g=3"),
    ("treble", "Treble boost", "equalizer=f=4000:width_type=o:w=1.5:g=4,equalizer=f=10000:width_type=o:w=1.5:g=6"),
    ("warm", "Warm", "equalizer=f=100:width_type=o:w=1.5:g=3,equalizer=f=8000:width_type=o:w=1.5:g=-3"),
];

pub fn eq_label(id: &str) -> &'static str {
    EQ_PRESETS.iter().find(|&&(k, _, _)| k == id).map(|&(_, l, _)| l).unwrap_or("Off")
}

fn eq_filter(id: &str) -> &'static str {
    EQ_PRESETS.iter().find(|&&(k, _, _)| k == id).map(|&(_, _, f)| f).unwrap_or("")
}

/// YouTube reports how far a track sits above its playback reference. The
/// player only turns loud tracks down; quiet ones play untouched, like on
/// youtube.com. Positive `loudness_db` therefore becomes negative gain, and
/// the result is capped so a bad value cannot silence playback.
fn loudness_gain_db(loudness_db: Option<f64>) -> Option<f64> {
    loudness_db.filter(|db| db.is_finite() && *db > 0.0).map(|db| -db.min(24.0))
}

/// mpv `af` chain: the equalizer preset plus optional static loudness gain.
/// The gain goes last so it also tames boosts from the equalizer.
fn audio_filter(eq: &str, normalize: bool, loudness_db: Option<f64>) -> String {
    let eq = eq_filter(eq);
    let volume = normalize
        .then(|| loudness_gain_db(loudness_db))
        .flatten()
        .map(|db| format!("volume={db:.2}dB"));
    match (eq.is_empty(), volume) {
        (true, None) => String::new(),
        (false, None) => eq.to_string(),
        (true, Some(v)) => v,
        (false, Some(v)) => format!("{eq},{v}"),
    }
}

#[cfg(test)]
mod sponsorblock_skip_tests {
    use super::SbSkips;

    #[test]
    fn a_new_playthrough_rearms_segments_that_were_skipped() {
        let mut skips = SbSkips::default();
        assert!(skips.claim("intro"));
        // seeking back into the segment keeps it playable through "Unskip"
        assert!(!skips.claim("intro"));
        skips.begin_playthrough();
        assert!(skips.claim("intro"));
        assert!(!skips.claim("intro"));
    }
}

#[cfg(test)]
mod audio_filter_tests {
    use super::{audio_filter, eq_filter};

    #[test]
    fn builds_the_filter_chain_for_every_combination() {
        assert_eq!(audio_filter("flat", false, Some(7.5)), "");
        assert_eq!(audio_filter("flat", true, Some(7.5)), "volume=-7.50dB");
        assert_eq!(audio_filter("bass", false, Some(7.5)), eq_filter("bass"));
        assert_eq!(audio_filter("bass", true, Some(7.5)), format!("{},volume=-7.50dB", eq_filter("bass")));
        assert_eq!(audio_filter("unknown", true, Some(7.5)), "volume=-7.50dB");
    }

    #[test]
    fn only_loud_tracks_are_turned_down() {
        assert_eq!(audio_filter("flat", true, None), "");
        assert_eq!(audio_filter("flat", true, Some(-3.0)), "");
        assert_eq!(audio_filter("flat", true, Some(0.0)), "");
        assert_eq!(audio_filter("flat", true, Some(f64::NAN)), "");
        assert_eq!(audio_filter("flat", true, Some(40.0)), "volume=-24.00dB");
    }

    #[test]
    fn normalization_is_off_for_new_and_existing_settings() {
        assert!(!crate::store::Settings::default().normalize_volume);
        let old: crate::store::Settings = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert!(!old.normalize_volume);
    }
}

impl Player {
    fn new(cx: &mut Context<Self>) -> Self {
        let s = store::settings_snapshot();
        Self {
            caption_margin: std::cell::Cell::new(CAPTION_MARGIN),
            mpv: None,
            force_software_renderer: false,
            renderer_fallback: None,
            last_renderer_log: std::time::Instant::now(),
            engine_generation: 0,
            foreground: true,
            tab_parked: false,
            park_generation: 0,
            in_pip: false,
            window_hidden: false,
            hide_generation: 0,
            init_error: None,
            video: None,
            streams: None,
            loading: false,
            playback_ready: false,
            error: None,
            quality: s.default_quality,
            audio_only: s.audio_only,
            time: 0.0,
            duration: 0.0,
            paused: true,
            buffering: false,
            seeking: false,
            cache_time: 0.0,
            cache_ranges: None,
            seek_cache_target: None,
            seek_disk_bytes: 0,
            seek_disk_cache: SeekDiskCache::default(),
            preloaded_until: 0.0,
            volume: s.volume,
            muted: false,
            rotation: 0,
            speed: s.default_speed,
            fps: 0.0,
            boost: None,
            keyboard_feedback: None,
            feedback_serial: 0,
            eof: false,
            frame: None,
            old_frames: Vec::new(),
            video_size: (16.0, 9.0),
            segments: Vec::new(),
            skipped: SbSkips::default(),
            sb_prompt: None,
            muted_by_sb: false,
            ambient_at: std::time::Instant::now(),
            caption: None,
            queue: Vec::new(),
            queue_pos: None,
            autoplay_next: None,
            played_before: Vec::new(),
            going_back: None,
            queue_serial: 0,
            queue_shuffle: false,
            queue_scroll_y: None,
            chapters: Vec::new(),
            heatmap: Vec::new(),
            annotations: Arc::new(Vec::new()),
            endscreen: Arc::new(Vec::new()),
            ambient: None,
            ambient_tick: 0,
            auto_crop: Default::default(),
            loop_video: s.loop_video,
            ab_a: None,
            ab_b: None,
            loop_queue: false,
            load_serial: 0,
            history_report: None,
            last_progress_save: 0.0,
            storyboard: None,
            last_prop_notify: std::time::Instant::now(),
            fallback_tried: false,
            live_rejoins: 0,
            streams_fetched_at: None,
            paused_since: None,
            stale_recovery_tried: false,
            frame_progress: None,
            hold_picture: None,
            playback_timing: None,
            recovering_picture: false,
            channel_id: None,
            audio_track: None,
            show_stats: false,
            restored_replay_at_end: false,
            restored_start: None,
            restored_launch: false,
            prepared_load: false,
            prepared_position: None,
            prepared_paused: false,
            unavailable_skip: UnavailableSkipState::default(),
            watch_launch: None,
            pending_start: None,
            checkpoint_owner: NEXT_CHECKPOINT_OWNER.fetch_add(1, AtomicOrdering::Relaxed),
            checkpoint_baseline: None,
            #[cfg(test)]
            test_disable_engine: false,
        }
        .with_cx(cx)
    }

    fn with_cx(self, _cx: &mut Context<Self>) -> Self {
        self
    }

    /// Keep the display awake during video, including temporary buffering.
    fn should_inhibit_idle(&self) -> bool {
        self.mpv.is_some()
            && self.video.is_some()
            && !self.audio_only
            && !self.loading
            && !self.paused
            && !self.eof
            && self.error.is_none()
    }

    fn sync_idle(&self, cx: &mut App) {
        if self.foreground || self.in_pip {
            let playing = self.should_inhibit_idle();
            crate::idle_inhibit::set_playing(
                cx,
                self.foreground.then_some(playing && !self.in_pip),
                self.in_pip.then_some(playing),
            );
        }
    }

    pub(crate) fn set_foreground(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.foreground && !active {
            crate::idle_inhibit::set_playing(cx, Some(false), None);
        }
        self.foreground = active;
        if active {
            // Most recently foregrounded engine owns checkpoints for its video.
            self.claim_checkpoint_owner(true);
        }
        self.park_generation = self.park_generation.wrapping_add(1);
        if active {
            self.tab_parked = false;
        } else if !self.tab_parked {
            let generation = self.park_generation;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(STOP_VIDEO_AFTER).await;
                let _ = this.update(cx, |p, cx| {
                    if p.park_generation == generation {
                        p.tab_parked = true;
                        p.update_video_output(cx);
                    }
                });
            })
            .detach();
        }
        self.update_video_output(cx);
    }

    pub(crate) fn set_in_pip(&mut self, in_pip: bool, cx: &mut Context<Self>) {
        self.in_pip = in_pip;
        if !in_pip {
            // Switch the request back to the main window in the same update.
            crate::idle_inhibit::set_playing(
                cx,
                self.foreground.then_some(self.should_inhibit_idle()),
                Some(false),
            );
        }
        self.update_video_output(cx);
    }

    pub(crate) fn refresh_idle_guard(&self, cx: &mut App) {
        self.sync_idle(cx);
    }

    pub(crate) fn has_engine(&self) -> bool {
        self.mpv.is_some()
    }

    /// The picture is on screen somewhere: decoding and converting frames nobody
    /// sees (a background tab, a minimized or tray-hidden window) only costs CPU and GPU.
    fn video_visible(&self) -> bool {
        (!self.tab_parked && !self.window_hidden) || self.in_pip
    }

    /// Background play with the window minimized or in the tray: audio goes on,
    /// video decoding stops until the window is back.
    /// Decoding stops only after the window has stayed hidden for a while:
    /// turning video back on makes mpv refetch and rebuffer it, so a quick
    /// minimize and restore would otherwise stall on a black picture (#427).
    pub(crate) fn set_window_hidden(&mut self, hidden: bool, cx: &mut Context<Self>) {
        self.hide_generation = self.hide_generation.wrapping_add(1);
        if !hidden {
            if self.window_hidden {
                self.window_hidden = false;
                self.update_video_output(cx);
            }
            return;
        }
        if self.window_hidden {
            return;
        }
        let generation = self.hide_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STOP_VIDEO_AFTER).await;
            let _ = this.update(cx, |p, cx| {
                if p.hide_generation == generation && !p.window_hidden {
                    p.window_hidden = true;
                    p.update_video_output(cx);
                }
            });
        })
        .detach();
    }

    /// Live tests: the window's hidden state without the wait `set_window_hidden` has.
    #[cfg(test)]
    pub(crate) fn hide_window_now(&mut self, hidden: bool, cx: &mut Context<Self>) {
        self.hide_generation = self.hide_generation.wrapping_add(1);
        self.window_hidden = hidden;
        self.update_video_output(cx);
    }

    /// Live tests: whether a picture is ready to paint.
    #[cfg(test)]
    pub(crate) fn has_frame(&self) -> bool {
        self.frame.is_some()
    }

    fn update_video_output(&mut self, cx: &mut Context<Self>) {
        let visible = self.video_visible();
        if let Some(mpv) = &self.mpv {
            mpv.set("vid", if visible && !self.audio_only { "auto" } else { "no" });
        }
        if !visible {
            // A minimized window keeps its last picture: when it comes back, that shows
            // while mpv reopens the video track, instead of a black frame (#586). A
            // background tab lets go of it (there can be several).
            let keep_last = self.foreground && self.window_hidden && !self.audio_only;
            if !keep_last {
                if let Some(frame) = self.frame.take() {
                    cx.drop_image(frame, None);
                }
            }
            for frame in self.old_frames.drain(..) {
                cx.drop_image(frame, None);
            }
            self.frame_progress = None;
        }
        self.sync_idle(cx);
        cx.notify();
    }

    pub(crate) fn release_tab_engine(&mut self, cx: &mut Context<Self>) {
        self.stop(cx);
        self.engine_generation += 1;
        self.seek_disk_cache.reset_engine(false);
        self.mpv = None;
    }

    fn ensure_mpv(&mut self, cx: &mut Context<Self>) -> Option<Arc<Mpv>> {
        #[cfg(test)]
        if self.test_disable_engine {
            return None;
        }
        if let Some(m) = &self.mpv {
            return Some(m.clone());
        }
        let s = store::settings_snapshot();
        let (tx, rx) = futures::channel::mpsc::unbounded::<MpvEvent>();
        let vol = format!("{}", s.volume.round());
        let ua = crate::api::http::BROWSER_UA;
        let hw = store::hwdec_value(&s.hwdec);
        let opts: Vec<(&str, &str)> = vec![
            ("vo", "libmpv"),
            ("vid", if self.video_visible() { "auto" } else { "no" }),
            ("hwdec", hw),
            ("keep-open", "yes"),
            ("idle", "yes"),
            ("ytdl", "no"),
            ("terminal", "no"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("osc", "no"),
            ("cache", "yes"),
            ("demuxer-max-bytes", cache_bytes(&s)),
            ("demuxer-max-back-bytes", BACK_CACHE_SIZE),
            ("demuxer-readahead-secs", cache_secs(&s)),
            ("network-timeout", "20"),
            ("user-agent", ua),
            ("volume", &vol),
            ("volume-max", "150"),
            ("hr-seek", "yes"),
            ("force-seekable", "yes"),
            ("audio-client-name", "RustTube"),
            ("sub-font-size", "42"),
            ("sub-border-size", "2.5"),
            ("sub-auto", "no"),
            ("sub-use-margins", "no"),
            ("osd-level", "0"),
            // software render path: convert colors only, never scale on the CPU
            ("zimg-fast", "yes"),
            ("zimg-scaler", "bilinear"),
            ("zimg-dither", "no"),
            ("zimg-threads", "auto"),
            ("sws-scaler", "fast-bilinear"),
            // libswscale's integer SIMD path converts yuv420p to bgr0 in about a quarter
            // of the CPU time zimg's float pipeline needs (10.7 -> 2.9 ms a frame at
            // 1080p60 on an M-series Mac), with the same colours
            ("sws-allow-zimg", "no"),
            ("sws-fast", "yes"),
            ("video-sync", "audio"),
            ("framedrop", "vo"),
        ];
        let opts: Vec<(&str, &str)> = opts.into_iter().collect();
        let proxy = s.proxy.clone();
        let mut opts_owned: Vec<(String, String)> = opts.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        opts_owned.push((
            "af".into(),
            audio_filter(&s.eq_preset, s.normalize_volume, self.streams.as_ref().and_then(|i| i.loudness_db)),
        ));
        opts_owned.push(("vf".into(), rotation_filter(self.rotation).into()));
        // Embedded libmpv can have no default cache directory. Configure a
        // validated writable absolute one before mpv_initialize and gate later
        // runtime disk-cache requests on whether libmpv accepted it.
        let cache_dir = playback_cache_dir();
        // normal videos reach mpv through the app's local stream proxy, which already
        // uses the user's proxy; mpv itself only fetches live streams directly, and can
        // only use HTTP proxies (127.0.0.1 is excluded through no_proxy, see main)
        if crate::store::mpv_http_proxy(&proxy) {
            opts_owned.push(("http-proxy".into(), proxy));
        }
        if let Ok(f) = std::env::var("STREAMTUBE_MPV_LOG") {
            opts_owned.push(("log-file".into(), f));
        }
        let refs: Vec<(&str, &str)> = opts_owned.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        #[cfg(target_os = "macos")]
        let force_software = if !s.macos_gpu_composition {
            true
        } else if s.hwdec == "no" && !self.force_software_renderer {
            self.renderer_fallback = Some("hardware decoding is disabled".into());
            true
        } else {
            self.force_software_renderer
        };
        #[cfg(not(target_os = "macos"))]
        let force_software = self.force_software_renderer;
        let t_init = std::time::Instant::now();
        self.seek_disk_cache.reset_engine(false);
        let created = Mpv::new_for_app(&refs, cx, force_software, cache_dir.as_deref(), move |ev| {
            let _ = tx.unbounded_send(ev);
        });
        if crate::perf::on() {
            eprintln!("[mpv] engine created in {:?}", t_init.elapsed());
        }
        match created {
            Ok(m) => {
                self.seek_disk_cache.reset_engine(m.disk_cache_ready());
                m.set_analysis_interval(analysis_interval(&s));
                if let Some(reason) = m.renderer_fallback_reason() {
                    self.renderer_fallback = Some(reason);
                }
                self.mpv = Some(m.clone());
                self.engine_generation += 1;
                self.apply_ab_loop();
                let generation = self.engine_generation;
                cx.spawn(async move |this, cx| {
                    use futures::StreamExt;
                    let mut rx = rx;
                    while let Some(ev) = rx.next().await {
                        // coalesce queued events
                        let mut batch = vec![ev];
                        while let Ok(e) = rx.try_recv() {
                            batch.push(e);
                        }
                        let ok = this
                            .update(cx, |p, cx| {
                                if p.engine_generation != generation { return false; }
                                for e in batch {
                                    if p.engine_generation != generation { return false; }
                                    p.handle_event(e, cx);
                                }
                                true
                            })
                            .unwrap_or(false);
                        if !ok {
                            break;
                        }
                    }
                })
                .detach();
                Some(m)
            }
            Err(e) => {
                let error = e.to_string();
                self.init_error = Some(match error.as_str() {
                    #[cfg(windows)]
                    super::mpv::MISSING_WINDOWS_MPV => translate(super::mpv::MISSING_WINDOWS_MPV).to_owned(),
                    _ => tf!("Could not start the video engine (libmpv): {0}", error),
                });
                None
            }
        }
    }

    /// Moves captions up (over the controls) or back down; a no-op when unchanged.
    pub fn set_caption_margin(&self, margin: u32) {
        if self.caption_margin.replace(margin) != margin {
            if let Some(mpv) = &self.mpv {
                mpv.set("sub-margin-y", &margin.to_string());
            }
        }
    }

    pub fn mpv(&self) -> Option<Arc<Mpv>> {
        self.mpv.clone()
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn recover_renderer(&mut self, reason: &str, cx: &mut Context<Self>) {
        eprintln!("[mpv] GPU renderer failed, restarting in software copy-back: {reason}");
        self.renderer_fallback = Some(reason.to_string());
        self.force_software_renderer = true;
        self.engine_generation += 1;
        if let Some(old) = self.mpv.take() {
            let _ = old.command(&["stop"]);
            // Joining the old renderer must not stall the UI.
            std::thread::spawn(move || drop(old));
        }
        if let Some(m) = self.ensure_mpv(cx) {
            // Live controls belong to the player, not to the old mpv engine.
            m.set_f64("volume", self.volume);
            m.set_flag("mute", self.muted || self.muted_by_sb);
            m.set_f64("speed", self.speed);
            if self.video.is_some() {
                let position = if self.prepared_load {
                    self.prepared_position
                } else {
                    Some(self.time)
                };
                self.load_current(position, true, cx);
            }
        }
        toast(
            cx,
            tf!("GPU video renderer unavailable, using software copy-back: {0}", reason),
        );
        cx.notify();
    }

    fn handle_event(&mut self, ev: MpvEvent, cx: &mut Context<Self>) {
        let tracked = matches!(
            &ev,
            MpvEvent::FileLoaded
                | MpvEvent::PlaybackRestart
                | MpvEvent::EndFile { .. }
                | MpvEvent::Prop(..)
                | MpvEvent::Shutdown
        );
        match ev {
            MpvEvent::Frame => {
                #[cfg(any(windows, target_os = "macos"))]
                if self.mpv.as_ref().is_some_and(|m| m.compositor_changed(cx)) {
                    self.recover_renderer("compositor device changed", cx);
                    return;
                }
                #[cfg(target_os = "macos")]
                if self.mpv.as_ref().is_some_and(|m| m.gpu_active()) {
                    let error = self
                        .frame
                        .as_ref()
                        .and_then(|frame| frame.macos_image())
                        .and_then(|image| image.take_render_error())
                        .or_else(|| {
                            self.old_frames.iter().find_map(|frame| {
                                frame.macos_image().and_then(|image| image.take_render_error())
                            })
                        });
                    if let Some(error) = error {
                        self.recover_renderer(&format!("Metal composition failed: {error}"), cx);
                        return;
                    }
                }
                if !self.foreground && !self.in_pip {
                    if let Some(mpv) = &self.mpv { let _ = mpv.take_frame(); }
                    return;
                }
                let t0 = std::time::Instant::now();
                crate::perf::add(&crate::perf::UI_FRAMES, 1);
                let _g = scopeguard(move || crate::perf::add(&crate::perf::UI_HANDLE_US, t0.elapsed().as_micros() as u64));
                if let Some(m) = &self.mpv {
                    if let Some(f) = m.take_frame() {
                        // A seek or reload can redraw an empty surface before
                        // the first decoded picture at the new position arrives.
                        if self.hold_picture == Some(f.picture_serial) {
                            return;
                        }
                        self.hold_picture = None;
                        self.ambient_tick += 1;
                        // Each change re-renders the whole watch page around the glow: follow
                        // the picture's colours about once a second, and only clear changes
                        let settings = store::settings_snapshot();
                        m.set_analysis_interval(analysis_interval(&settings));
                        let has_sample = !f.data.is_empty();
                        let gpu_sample = f.has_gpu_image();
                        let (sample_w, sample_h) = f.sample_size;
                        let ambient_due = self.ambient.is_none() || self.ambient_at.elapsed() >= std::time::Duration::from_millis(900);
                        if has_sample && ambient_due && (gpu_sample || self.ambient_tick % 12 == 1) && settings.ambient_mode {
                            if let Some(c) = average_color(&f.data, sample_w, sample_h) {
                                let changed = self.ambient.map(|o| (o.r - c.r).abs() + (o.g - c.g).abs() + (o.b - c.b).abs() > 0.08).unwrap_or(true);
                                if changed {
                                    self.ambient_at = std::time::Instant::now();
                                    self.ambient = Some(c);
                                    cx.emit(PlayerEvent::Ambient);
                                }
                            }
                        }
                        // a few looks a second are enough to follow the bars
                        if has_sample && (gpu_sample || self.ambient_tick % 10 == 0) && settings.aspect_mode == "auto" {
                            self.auto_crop.feed(super::aspect::detect_bars(&f.data, sample_w, sample_h));
                        }
                        if let Some(img) = f.into_image() {
                            if let Some(old) = self.frame.replace(img) {
                                self.old_frames.push(old);
                            }
                            // drop textures of frames that are no longer displayed
                            while self.old_frames.len() > 1 {
                                let o = self.old_frames.remove(0);
                                cx.drop_image(o, None);
                            }
                            cx.notify();
                        }
                    }
                }
            }
            MpvEvent::FileLoaded => {
                // one read per file: the property event keeps it current afterwards
                self.fps = self.mpv.as_ref().and_then(|m| m.get_f64("container-fps")).unwrap_or(0.0);
                if self.video.as_ref().is_some_and(|v| v.is_short) {
                    self.cache_time = 0.0;
                }
                self.loading = false;
                self.eof = false;
                self.apply_caption();
                cx.emit(PlayerEvent::Loaded);
                cx.notify();
            }
            MpvEvent::PlaybackRestart => {
                self.frame_progress = None;
                self.stale_recovery_tried = false;
                let seek_completed = self.seeking;
                if !self.loading
                    && !self.buffering
                    && self.error.is_none()
                    && self.streams.is_some()
                    && !self.prepared_paused
                    && !(self.prepared_load && self.paused)
                {
                    if let Some((action, started)) = self.playback_timing.take() {
                        eprintln!("[player] {action} to playback restart: {} ms", started.elapsed().as_millis());
                    }
                    self.set_playback_ready(true, cx);
                }
                self.seeking = false;
                if seek_completed && self.playback_ready {
                    self.checkpoint_session_position(true);
                }
                cx.notify();
            }
            MpvEvent::EndFile { eof, error } => {
                if let Some(e) = error {
                    if self.video.is_some() {
                        if self.loading && !self.fallback_tried {
                            self.fallback_to_ytdlp(cx);
                        } else if !self.loading && !self.stale_recovery_tried && self.time > 0.5 {
                            self.recover_stale_streams(cx);
                        } else {
                            self.loading = false;
                            self.error = Some(tf!("Playback error: {0}", e));
                        }
                    }
                }
                if eof {
                    self.on_ended(cx);
                }
                cx.notify();
            }
            MpvEvent::Prop(name, val) => {
                if crate::player::proxy::take_translation_refused() {
                    toast(cx, translate("YouTube isn't translating captions right now, so these are the original ones"));
                }
                // While frames are flowing, the frame event already redraws the player;
                // only redraw for clock/cache updates when no video frames arrive.
                // A hidden window shows no clock either: a couple of updates a second do.
                let quiet = matches!(name, "time-pos" | "demuxer-cache-time" | "demuxer-cache-state")
                    && !self.paused
                    && ((!self.audio_only && self.frame.is_some()) || self.window_hidden)
                    && self.last_prop_notify.elapsed() < std::time::Duration::from_millis(500);
                match (name, val) {
                    ("time-pos", PropValue::Double(t)) => {
                        self.time = t;
                        if t > 0. && self.error.is_none() && !self.loading && !self.buffering && !self.paused && !self.playback_ready {
                            self.set_playback_ready(true, cx);
                        }
                        if crate::perf::on() && self.last_renderer_log.elapsed() >= std::time::Duration::from_secs(2) {
                            self.last_renderer_log = std::time::Instant::now();
                            if let Some(m) = &self.mpv {
                                let hw = m.get_string("hwdec-current").unwrap_or_default();
                                let pf = m.get_string("video-params/pixelformat").unwrap_or_default();
                                let decoder = m.get_f64("decoder-frame-drop-count").unwrap_or(0.0);
                                let vo = m.get_f64("frame-drop-count").unwrap_or(0.0);
                                let extra = m.renderer_diagnostics().unwrap_or_default();
                                eprintln!(
                                    "[renderer] {} decoder={} pixelformat={} decoder_drops={:.0} vo_drops={:.0} mailbox_drops={} pool_skips={} {}",
                                    m.renderer_name(),
                                    hw,
                                    pf,
                                    decoder,
                                    vo,
                                    m.mailbox_drops(),
                                    m.pool_skips(),
                                    extra,
                                );
                            }
                        }
                        if !self.recover_stalled_picture(cx) {
                            self.on_time(cx);
                        }
                    }
                    ("duration", PropValue::Double(d)) => self.duration = d,
                    ("pause", PropValue::Flag(b)) => {
                        // A pause property event from the outgoing file can still be
                        // queued while the next load is starting. The new load's
                        // initial pause was already chosen by play/play_paused.
                        // A stale unpause event must also not release a prepared page
                        // before explicit Play.
                        if !self.loading && !(self.prepared_paused && !b) {
                            self.update_paused(b, cx);
                            self.frame_progress = None;
                        }
                    }
                    ("eof-reached", PropValue::Flag(b)) => {
                        if b {
                            self.on_ended(cx);
                        } else {
                            self.eof = false;
                        }
                    }
                    ("paused-for-cache", PropValue::Flag(b)) => {
                        self.buffering = b;
                        if b {
                            self.frame_progress = None;
                            self.set_playback_ready(false, cx);
                            if !self.loading && !self.stale_recovery_tried {
                                if self.streams_expired() {
                                    self.recover_stale_streams(cx);
                                } else {
                                    self.schedule_buffering_watchdog(cx);
                                }
                            }
                        }
                    }
                    ("seeking", PropValue::Flag(b)) => {
                        self.seeking = b;
                        self.frame_progress = None;
                    }
                    ("demuxer-cache-time", PropValue::Double(c)) => self.cache_time = c,
                    ("demuxer-cache-state", PropValue::Cache { ranges, disk_bytes }) if !self.loading && self.streams.is_some() => {
                        self.seek_disk_bytes = self.seek_disk_bytes.max(disk_bytes);
                        if let Some((from, end)) = self.seek_cache_target {
                            // Follow only the range that actually covers our last seek or
                            // refill point. A separate range ahead may itself be shrinking.
                            let filled = ranges.iter().filter(|&&(a, b)| a <= from && from <= b)
                                .map(|&(_, b)| b).fold(from, f64::max);
                            let target = (filled < end && self.seek_disk_bytes < SEEK_DISK_CACHE_LIMIT)
                                .then_some((filled, end));
                            self.set_seek_cache_target(target);
                        }
                        self.cache_ranges = Some(ranges);
                    }
                    ("speed", PropValue::Double(s)) => self.speed = s,
                    ("volume", PropValue::Double(v)) => self.volume = v,
                    ("container-fps", PropValue::Double(f)) => self.fps = f,
                    ("audio-device-list", PropValue::Str(_)) if self.video.is_some() => self.recover_audio(cx),
                    // a SponsorBlock mute segment isn't the user muting: keep `muted` the
                    // user's own choice, or leaving the segment never unmutes (#322)
                    ("mute", PropValue::Flag(m)) if !self.muted_by_sb => self.muted = m,
                    ("dwidth", PropValue::Double(w)) => self.video_size.0 = w,
                    ("dheight", PropValue::Double(h)) => self.video_size.1 = h,
                    _ => {}
                }
                if !quiet {
                    self.last_prop_notify = std::time::Instant::now();
                    cx.notify();
                }
            }
            MpvEvent::SetPropertyReply { id, error } => {
                let mpv = self.mpv.clone();
                self.seek_disk_cache.on_set_reply(id, error, |value| {
                    if let Some(mpv) = &mpv {
                        mpv.set("file-local-options/demuxer-max-back-bytes", value);
                    }
                });
            }
            #[cfg(any(windows, target_os = "macos"))]
            MpvEvent::RenderFailed(error) => self.recover_renderer(&error, cx),
            MpvEvent::Shutdown => {
                self.seek_disk_cache.reset_engine(false);
                self.mpv = None;
            }
        }
        if tracked {
            self.sync_idle(cx);
        }
    }

    fn on_ended(&mut self, cx: &mut Context<Self>) {
        let Some(video) = &self.video else { return };
        if self.loading || self.error.is_some() || self.eof {
            return;
        }
        let live = video.is_live || self.streams.as_ref().is_some_and(|info| info.is_live);
        let position = self.mpv.as_ref().and_then(|mpv| mpv.get_f64("time-pos")).unwrap_or(self.time);
        // a live stream has no start to loop back to (youtube.com offers no Loop there)
        let looping = self.loop_video && !live;
        if self.prepared_paused {
            // A prepared paused page that reaches its end (for example a restored
            // near-end Replay) holds there without auto-advancing, reporting or
            // releasing playback until explicit Play.
            self.eof = true;
            self.time = position;
            self.sync_idle(cx);
            cx.notify();
            return;
        }
        if live && self.live_rejoins < 5 {
            // A live HLS playlist can stop refreshing mid-stream (the URL
            // expired, a reload failed) and mpv reports the end. Ask YouTube
            // again: still live means join it again, ended means play on.
            self.live_rejoins += 1;
            self.rejoin_live(cx);
            return;
        }
        if !live && premature_eof(position, self.duration) {
            self.time = position;
            self.error = Some("Playback stopped before the end of the video.".into());
            self.save_progress(true);
            return;
        }
        self.eof = true;
        self.time = position;
        if self.restored_replay_at_end {
            // Near-end restoration holds at the clamped end so the user gets Replay
            // instead of automatically advancing to another video.
            self.checkpoint_session_position(true);
            self.sync_idle(cx);
            cx.notify();
            return;
        }
        if looping {
            self.eof = false;
            self.save_progress(true);
            if let Some(report) = &self.history_report {
                report.progress(self.time, true, true);
            }
            self.seek_to_start();
            self.set_paused(false, cx);
            return;
        }
        self.finish_playback_history();
        if let Some(pos) = self.queue_pos {
            if pos + 1 < self.queue.len() {
                self.play_queue_index(pos + 1, cx);
                return;
            }
            if self.loop_queue && !self.queue.is_empty() {
                self.play_queue_index(0, cx);
                return;
            }
        }
        cx.emit(PlayerEvent::Ended);
        self.sync_idle(cx);
    }

    /// A removed or private video doesn't hold up the rest of the queue: its message
    /// shows for a moment, then the next one plays.
    fn skip_unavailable(&mut self, cx: &mut Context<Self>) {
        self.unavailable_skip.failed = true;
        // Record the failed load and entry even when it has no successor or queue
        // position yet: a direct playlist watch link can finish its stream lookup
        // before watch details initializes the queue, and playlist pagination can
        // append a successor while a prepared paused page waits. The successor is
        // resolved against the live queue when the timer fires (#159).
        let candidate = self.video.as_ref().map(|current| {
            let bound = self
                .queue_pos
                .and_then(|pos| self.queue.get(pos))
                .is_some_and(|entry| entry.id == current.id);
            UnavailableSkip {
                serial: self.load_serial,
                queue_serial: self.queue_serial,
                entry: current.id.clone(),
                awaiting_queue: !bound,
            }
        });
        // An unplayed prepared paused page retains the continuation until explicit
        // Play releases the prepared pause; no timer runs before that (#159).
        if let Some(skip) = self.unavailable_skip.on_unavailable(candidate, self.prepared_paused) {
            self.schedule_unavailable_skip(UNAVAILABLE_SKIP_DELAY, skip, cx);
        }
    }

    /// Lets this load's own watch-details playlist response establish the queue
    /// association for an unavailable failure that happened before the queue
    /// existed (#159). Unrelated queue or load replacement leaves the retained
    /// failure stale instead of binding it to the replacement queue.
    pub(crate) fn on_playlist_queue_merged(
        &mut self,
        entry: &str,
        queue_serial_before: u64,
        cx: &mut Context<Self>,
    ) {
        let current_video = self.video.as_ref().map(|v| v.id.clone());
        let queue_entry = self
            .queue_pos
            .and_then(|pos| self.queue.get(pos))
            .map(|v| v.id.clone());
        let Some(skip) = self.unavailable_skip.on_playlist_queue(
            self.load_serial,
            queue_serial_before,
            self.queue_serial,
            entry,
            current_video.as_deref(),
            queue_entry.as_deref(),
            self.prepared_paused,
        ) else {
            return;
        };
        // Explicit Play already released the prepared pause (or this was an
        // ordinary open): schedule the delayed continuation now. While still
        // paused the bound continuation stays pending for explicit Play.
        if self.error.is_some()
            && unavailable_skip_position(
                self.load_serial,
                self.queue_serial,
                self.video.as_ref().map(|v| v.id.as_str()),
                &self.queue,
                self.queue_pos,
                &skip,
                true,
                self.prepared_paused,
            )
            .is_some()
        {
            self.schedule_unavailable_skip(UNAVAILABLE_SKIP_DELAY, skip, cx);
        }
    }

    fn schedule_unavailable_skip(&mut self, delay: Duration, skip: UnavailableSkip, cx: &mut Context<Self>) {
        let launch = self.unavailable_skip.launch;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |p, cx| {
                if p.unavailable_skip.launch != launch {
                    return;
                }
                let successor = unavailable_skip_successor(
                    p.load_serial,
                    p.queue_serial,
                    p.video.as_ref().map(|v| v.id.as_str()),
                    &p.queue,
                    p.queue_pos,
                    &skip,
                    p.error.is_some(),
                    p.prepared_paused,
                );
                if let Some(next) = successor {
                    p.play_queue_index(next, cx);
                }
            });
        })
        .detach();
    }

    /// mpv gives up on sound once the last output device is gone (headphones pulled
    /// out of a PC without speakers). Start it again when a device is back (#507).
    fn recover_audio(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            // a device is listed a little before it can be opened
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let _ = this.update(cx, |p, _| {
                let Some(mpv) = p.mpv.as_ref().filter(|_| p.video.is_some() && !p.loading) else { return };
                if mpv.get_string("current-ao").is_none_or(|ao| ao.is_empty()) {
                    mpv.set("aid", "auto");
                    let _ = mpv.command(&["ao-reload"]);
                }
            });
        })
        .detach();
    }

    pub fn play_queue_index(&mut self, idx: usize, cx: &mut Context<Self>) {
        if let Some(v) = self.queue.get(idx).cloned() {
            self.queue_pos = Some(idx);
            let id = v.id.clone();
            self.play(v, None, cx);
            if self.foreground {
                let source = cx.entity_id();
                cx.defer(move |cx| {
                    if player(cx).entity_id() == source {
                        crate::ui::app::sync_watch_route(id, cx);
                    }
                });
            }
        }
    }

    /// Replaces the queue with playlist items and keeps draining any remaining
    /// continuation pages in the background so playback starts immediately.
    pub fn set_playlist_queue(
        &mut self,
        videos: Vec<VideoItem>,
        start_idx: usize,
        continuation: Option<String>,
        authed: bool,
        shuffle: bool,
        cx: &mut Context<Self>,
    ) {
        self.queue_serial += 1;
        let serial = self.queue_serial;
        self.queue = videos;
        self.queue_pos = Some(start_idx);
        self.queue_shuffle = shuffle;
        self.queue_scroll_y = None;
        cx.emit(PlayerEvent::QueueChanged);
        cx.notify();
        let Some(first) = continuation.filter(|t| !t.is_empty()) else { return };
        cx.spawn(async move |this, cx| {
            let mut pager = crate::api::innertube::PlaylistPager::new(Some(first), crate::api::innertube::MAX_PLAYLIST_PAGES);
            while let Some(tok) = pager.take_next() {
                let Ok((vids, next)) = blocking(move || crate::api::innertube::playlist_continue(&tok, authed)).await else { break };
                pager.advance(next);
                let keep_going = this
                    .update(cx, |p, cx| {
                        if p.queue_serial != serial {
                            return false;
                        }
                        if extend_queue(&mut p.queue, p.queue_pos, vids, p.queue_shuffle, &mut rand::rng()) > 0 {
                            cx.emit(PlayerEvent::QueueChanged);
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// Remembers the video being left for `next`, unless "previous" is going back.
    fn remember_played(&mut self, next: &VideoItem) {
        let going_back = self.going_back.take().is_some_and(|id| id == next.id);
        let Some(current) = self.video.clone() else { return };
        // Shorts are swiped through, not watched one after another
        if going_back || current.id == next.id || current.is_short || next.is_short {
            return;
        }
        self.played_before.retain(|v| v.id != current.id);
        self.played_before.push(current);
        let excess = self.played_before.len().saturating_sub(PLAYED_BEFORE_LIMIT);
        self.played_before.drain(..excess);
    }

    /// The video "previous" goes back to; the `play` that follows isn't remembered.
    pub(crate) fn take_played_before(&mut self) -> Option<VideoItem> {
        let v = self.played_before.pop()?;
        self.going_back = Some(v.id.clone());
        Some(v)
    }

    pub fn replace_queue(&mut self, queue: Vec<VideoItem>, pos: Option<usize>) {
        self.queue_serial += 1;
        self.queue = queue;
        self.queue_pos = pos;
        self.queue_shuffle = false;
        self.queue_scroll_y = None;
    }

    pub fn reset_queue(&mut self) {
        self.replace_queue(Vec::new(), None);
    }

    pub fn on_queue_replaced(&mut self) {
        self.queue_serial += 1;
        self.queue_shuffle = false;
        self.queue_scroll_y = None;
    }

    pub fn clear_queue(&mut self, cx: &mut Context<Self>) {
        self.reset_queue();
        cx.emit(PlayerEvent::QueueChanged);
        cx.notify();
    }

    pub(crate) fn detach_watch_queue(&mut self, cx: &mut Context<Self>) {
        self.unavailable_skip.pending = None;
        if !self.queue.is_empty() {
            // Bump the queue generation so delayed skips and playlist pagination
            // scheduled under its old ownership cannot affect standalone playback.
            self.clear_queue(cx);
        }
    }

    /// Drops watched videos (90% played, see `store::is_watched`) from the
    /// queue, keeping the one that is playing. Returns how many were removed.
    pub fn remove_watched(&mut self, watched: &HashSet<String>, cx: &mut Context<Self>) -> usize {
        let before = self.queue.len();
        self.queue_pos = retain_unwatched(&mut self.queue, self.queue_pos, watched);
        let removed = before - self.queue.len();
        if removed > 0 {
            self.queue_scroll_y = None;
            cx.emit(PlayerEvent::QueueChanged);
            cx.notify();
        }
        removed
    }

    pub fn toggle_loop_queue(&mut self, cx: &mut Context<Self>) {
        self.loop_queue = !self.loop_queue;
        cx.notify();
    }

    pub fn move_queue_item(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.queue.len() || to >= self.queue.len() || from == to {
            return;
        }
        let item = self.queue.remove(from);
        self.queue.insert(to, item);
        self.queue_pos = self.queue_pos.map(|pos| {
            if pos == from {
                to
            } else if from < pos && pos <= to {
                pos - 1
            } else if to <= pos && pos < from {
                pos + 1
            } else {
                pos
            }
        });
        cx.emit(PlayerEvent::QueueChanged);
        cx.notify();
    }

    pub fn shuffle_queue(&mut self, cx: &mut Context<Self>) {
        self.queue_pos = shuffle_from(&mut self.queue, self.queue_pos);
        self.queue_shuffle = true;
        self.queue_scroll_y = None;
        cx.emit(PlayerEvent::QueueChanged);
        cx.notify();
    }

    pub(crate) fn queue_serial(&self) -> u64 {
        self.queue_serial
    }

    pub fn save_queue_scroll(&mut self, y: Pixels) {
        self.queue_scroll_y = Some((self.queue_serial, y));
    }

    pub fn take_queue_scroll(&mut self) -> Option<Pixels> {
        let (serial, y) = self.queue_scroll_y.take()?;
        (serial == self.queue_serial).then_some(y)
    }

    /// A failed video decoder can leave mpv playing the audio indefinitely
    /// without an EndFile event. Compare rendered pictures with the media clock.
    fn recover_stalled_picture(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(mpv), Some(info)) = (&self.mpv, &self.streams) else { return false };
        if !self.video_visible() || self.audio_only || self.loading || self.paused || self.buffering || self.seeking || self.eof || self.error.is_some()
            || info.is_live || (!info.hls_only && info.video.is_empty() && info.muxed.is_empty())
            || (self.duration > 0.0 && self.duration - self.time < 2.0)
        {
            self.frame_progress = None;
            return false;
        }
        let presented = mpv.presented_frames();
        let progress = self.frame_progress.get_or_insert_with(|| FrameProgress::new(presented, self.time));
        if progress.presented != presented || self.time < progress.position {
            *progress = FrameProgress::new(presented, self.time);
            return false;
        }
        let advanced = self.time - progress.position;
        if progress.since.elapsed() < Duration::from_secs(5) || advanced < progress.min_advance {
            return false;
        }
        // Still-image tracks and very low frame rates have legitimate gaps.
        let fps = mpv.get_f64("container-fps").unwrap_or(0.0);
        if fps > 0.0 && advanced < 2.0 / fps {
            progress.min_advance = 2.0 / fps;
            return false;
        }
        if ["current-tracks/video/image", "current-tracks/video/albumart"].iter().any(|p| mpv.get_string(p).as_deref() == Some("yes")) {
            self.frame_progress = None;
            return false;
        }
        self.frame_progress = None;
        if self.recovering_picture {
            self.set_paused(true, cx);
            self.set_playback_ready(false, cx);
            self.error = Some(translate("The video decoder stopped producing frames.").into());
            cx.notify();
        } else {
            self.recovering_picture = true;
            eprintln!("[player] Video frames stalled while playback advanced. Reopening at {:.1}s with software decoding.", self.time);
            self.load_current(Some(self.time), true, cx);
        }
        true
    }

    fn on_time(&mut self, cx: &mut Context<Self>) {
        // A prepared paused page is open, but the viewer has not pressed Play yet:
        // do not advance history/ledger checkpoints, remote reports or SponsorBlock.
        if self.prepared_paused {
            return;
        }
        let t = self.time;
        if !self.loading && !self.paused && !self.buffering && !self.eof {
            if self.live_rejoins > 0 && self.streams_fetched_at.is_some_and(|st| st.elapsed() >= Duration::from_secs(30)) {
                self.live_rejoins = 0;
            }
            if let Some(report) = &mut self.history_report {
                report.start(t, self.duration);
            }
        }
        // progress save (history projection) and wall-clock checkpoint (local ledger)
        if !self.loading && !self.eof {
            self.checkpoint_session_position(false);
        }
        if !self.loading && !self.eof && (t - self.last_progress_save).abs() >= 5.0 {
            self.save_progress(self.paused);
            if let Some(report) = &self.history_report {
                report.progress(t, !self.paused, false);
            }
            if !crate::incognito::active() {
                let id = self.video.as_ref().map(|v| v.id.clone());
                if let Some(id) = id {
                    cx.default_global::<crate::ui::cards::Watched>().0.insert(id, (t, self.duration));
                }
            }
        }
        // SponsorBlock
        let s = store::settings_snapshot();
        if !s.sponsorblock || self.segments.is_empty() {
            // a new video without segments (or SponsorBlock turned off) mid-segment
            self.set_muted_by_sb(false);
            return;
        }
        let mut prompt = None;
        let mut in_mute = false;
        for seg in self.segments.clone() {
            let action = s.sb_actions.get(&seg.category).map(String::as_str).unwrap_or("off");
            if action == "off" || seg.action == "poi" || seg.action == "full" {
                continue;
            }
            let inside = t >= seg.start && t < seg.end - 0.3;
            if !inside {
                continue;
            }
            if seg.action == "mute" {
                in_mute = true;
                continue;
            }
            if seg.end - seg.start < s.sb_min_duration {
                continue;
            }
            match action {
                "skip" if self.skipped.claim(&seg.uuid) => {
                    let back_to = seg.start;
                    self.seek_to(seg.end);
                    let server = s.sponsorblock_server.clone();
                    let uuid = seg.uuid.clone();
                    std::thread::spawn(move || services::sponsor_viewed(&server, &uuid));
                    if s.sb_notify {
                        let weak = cx.entity().downgrade();
                        let mut actions: Vec<(SharedString, Arc<dyn Fn(&mut Window, &mut App)>)> = vec![(
                            translate("Unskip").into(),
                            Arc::new(move |_, cx: &mut App| {
                                if let Some(p) = weak.upgrade() {
                                    p.update(cx, |p, _| p.seek_to(back_to));
                                }
                            }),
                        )];
                        if !s.sb_user_id.is_empty() {
                            for (label, up) in [("Upvote", true), ("Downvote", false)] {
                                let (server, uuid, user) = (s.sponsorblock_server.clone(), seg.uuid.clone(), s.sb_user_id.clone());
                                actions.push((
                                    translate(label).into(),
                                    Arc::new(move |_, cx: &mut App| {
                                        let (server, uuid, user) = (server.clone(), uuid.clone(), user.clone());
                                        cx.spawn(async move |cx| {
                                            let res = crate::ui::blocking(move || services::sponsor_vote(&server, &uuid, &user, up)).await;
                                            let _ = cx.update(|cx| match res {
                                                Ok(()) => toast(cx, translate("Thanks for voting")),
                                                Err(e) => toast(cx, tf!("Vote failed: {0}", e)),
                                            });
                                        })
                                        .detach();
                                    }),
                                ));
                            }
                        }
                        crate::ui::toast_with_actions(cx, tf!("Skipped {0}", translate(services::sponsor_category_name(&seg.category))), actions);
                    }
                }
                "ask" => prompt = Some(seg.clone()),
                _ => {}
            }
        }
        self.set_muted_by_sb(in_mute);
        self.sb_prompt = prompt;
    }

    fn set_muted_by_sb(&mut self, on: bool) {
        if on != self.muted_by_sb {
            self.muted_by_sb = on;
            if let Some(m) = &self.mpv {
                m.set_flag("mute", on || self.muted);
            }
        }
    }

    pub(crate) fn save_progress(&mut self, force: bool) {
        // Opening a paused page records the watch-history entry in `history_add`,
        // but must not write playback progress or the ledger before explicit Play:
        // doing so could replace an existing resume position with 0 or a timestamp.
        if self.prepared_paused {
            return;
        }
        let write = progress_write_allowed(
            self.prepared_paused,
            self.time,
            force,
            self.playback_ready,
            self.last_progress_save,
            self.eof,
            self.prepared_load,
        );
        if write && let Some(v) = &self.video {
            // the periodic save goes to a background thread; a forced one (switching
            // videos, the end, quitting) is written before going on
            store::history_progress_queued(&v.id, self.time, self.duration, force);
            self.last_progress_save = self.time;
        }
        self.checkpoint_session_position(force);
    }

    fn claim_checkpoint_owner(&mut self, foreground: bool) {
        let Some(video_id) = self.video.as_ref().map(|v| v.id.clone()) else {
            self.checkpoint_baseline = None;
            return;
        };
        let token = if foreground {
            crate::session::checkpoint_foreground(&video_id, self.checkpoint_owner)
        } else {
            crate::session::checkpoint_claim_if_unowned(&video_id, self.checkpoint_owner)
        };
        self.checkpoint_baseline = token.and_then(|_| store::ledger_position(&video_id).map(|position| position.updated_at));
    }

    fn release_checkpoint_owner(&mut self) {
        if let Some(video_id) = self.video.as_ref().map(|v| v.id.clone()) {
            crate::session::checkpoint_release(&video_id, self.checkpoint_owner);
        }
        self.checkpoint_baseline = None;
    }

    /// Samples the shared local playback-position ledger. Only a ready (or ended)
    /// matching video owned by this engine can write; placeholders, failed loads
    /// and stale background duplicate engines never overwrite the owner's row.
    fn checkpoint_session_position(&mut self, force: bool) {
        if crate::incognito::active() || !store::settings_snapshot().history_enabled {
            return;
        }
        let Some(video_id) = self.video.as_ref().map(|v| v.id.clone()) else { return };
        if video_id.is_empty() || !self.time.is_finite() || self.time < 0.0 {
            return;
        }
        let trusted = self.playback_ready
            || self.eof
            || (force
                && (self.time > 0.0 || (self.prepared_load && !self.prepared_paused))
                && self.error.is_none());
        if !trusted || (self.loading && !self.eof) {
            return;
        }
        let Some(token) = crate::session::checkpoint_token(&video_id, self.checkpoint_owner) else { return };
        if let Some(updated_at) = store::session_position_queued(&video_id, self.time, self.duration, force, token) {
            self.checkpoint_baseline = Some(updated_at);
        }
    }

    pub fn finish_playback_history(&mut self) {
        let report = self.history_report.take();
        if self.updated_position_while_paused().is_some() {
            // another device moved on while this one was paused: keep its position
            if let Some(report) = report {
                report.abandon();
            }
            return;
        }
        if !self.loading {
            self.save_progress(true);
        }
        if let Some(report) = report {
            report.finish(self.time);
        }
    }

    /// Starts playing a video. Fetches streams, SponsorBlock segments and resumes progress.
    fn set_playback_ready(&mut self, ready: bool, cx: &mut Context<Self>) {
        if ready {
            // Playback has actually started; the live clock is now authoritative.
            self.prepared_load = false;
            self.prepared_position = None;
        }
        if self.playback_ready != ready {
            self.playback_ready = ready;
            if !ready && self.foreground {
                super::shorts_preload::suspend();
            }
            cx.emit(PlayerEvent::PlaybackReadyChanged);
        }
    }

    /// Position a displaced/evicted tab should restore. Prepared paused pages keep
    /// their launch/resume position (including an explicit zero) while unresolved
    /// ones return `None` so the route timestamp or restored ledger policy applies;
    /// ordinary playback keeps its historical raw clock value.
    pub(crate) fn tab_playback_position(&self) -> Option<f64> {
        tab_position_for(self.video.is_some(), self.prepared_load, self.prepared_position, self.time)
    }

    /// Whether a displaced/evicted tab is still an unplayed prepared paused page.
    pub(crate) fn tab_prepared_paused(&self) -> bool {
        self.prepared_paused
    }

    #[cfg(test)]
    pub(crate) fn disable_engine_for_test(&mut self) {
        self.test_disable_engine = true;
    }

    #[cfg(test)]
    pub(crate) fn mark_unavailable_for_test(&mut self, cx: &mut Context<Self>) {
        self.error = Some("Video unavailable".into());
        self.skip_unavailable(cx);
    }

    /// Restored launch policy a displaced/evicted restored tab must carry back.
    pub(crate) fn tab_restored_policy(&self) -> Option<RestoredLaunchPolicy> {
        restored_policy_for(self.restored_launch, self.restored_start, self.restored_replay_at_end)
    }

    /// Explicit Play from a restored/playlist descriptor. `start` is always passed
    /// through so the legacy near-start/end resume filter and history fallback are
    /// never consulted for restored playback. `replay_at_end` holds near-end playback
    /// for Replay rather than auto-advancing.
    pub fn play_restored(&mut self, video: VideoItem, start: Option<f64>, replay_at_end: bool, cx: &mut Context<Self>) {
        let policy = RestoredLaunchPolicy { restored_start: start, replay_at_end };
        self.play_with_options(video, start, false, false, Some(policy), cx);
    }

    /// Restored-tab launch into the prepared paused state (#159): keeps ledger
    /// clamping/near-end Replay semantics while passing `pause=yes` to the first
    /// loadfile and never starting playback.
    pub(crate) fn play_restored_paused(
        &mut self,
        video: VideoItem,
        start: Option<f64>,
        replay_at_end: bool,
        cx: &mut Context<Self>,
    ) {
        let policy = RestoredLaunchPolicy { restored_start: start, replay_at_end };
        self.play_with_options(video, start, true, true, Some(policy), cx);
    }

    /// Ordinary resume of a displaced tab that was paused when it was left, or a
    /// paused-page open (#159): the initial pause is passed into the first loadfile
    /// so the outgoing file is never unpaused and the returned video never starts
    /// and then pauses.
    pub(crate) fn play_paused(&mut self, video: VideoItem, start: Option<f64>, cx: &mut Context<Self>) {
        self.play_with_options(video, start, true, true, None, cx);
    }

    /// Reload a displaced/evicted tab with its carried launch state. An ordinary
    /// already-played paused tab reloads paused without the dormant prepared-page
    /// suppression; a restored tab keeps its raw clamp/Replay policy while the
    /// preserved route position (including explicit zero) stays authoritative.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn play_resumed(
        &mut self,
        video: VideoItem,
        start: Option<f64>,
        initial_pause: bool,
        prepared_paused: bool,
        restored: Option<RestoredLaunchPolicy>,
        cx: &mut Context<Self>,
    ) {
        self.play_with_options(video, start, initial_pause, prepared_paused, restored, cx);
    }

    /// Takes over an already-loaded same-video shared engine for a fresh paused
    /// page (#159). The incoming page gets its own dormant prepared launch state
    /// instead of inheriting the outgoing tab's EOF/Replay and progress policy.
    /// The outgoing tab's remote playback reporter is retired and replaced with a
    /// fresh dormant one so B's takeover pause/seek stay silent until B plays.
    pub(crate) fn prepare_reused_paused_page(&mut self, start: Option<f64>, cx: &mut Context<Self>) {
        let outgoing_report_started = self
            .history_report
            .as_ref()
            .is_some_and(crate::api::web::PlaybackReport::is_started);
        match reused_report_retirement(outgoing_report_started) {
            ReusedReportRetirement::FinalPing => self.finish_playback_history(),
            ReusedReportRetirement::DropDormant => {
                // Drop the unstarted report first so finish_playback_history cannot
                // emit a final ping, while still persisting local progress.
                self.history_report = None;
                self.finish_playback_history();
            }
        }
        let effective_start = reused_paused_position(
            start,
            self.streams.is_some(),
            self.prepared_load,
            self.prepared_position,
            self.time,
        );
        initialize_reused_paused_page(
            &mut self.eof,
            &mut self.prepared_load,
            &mut self.prepared_position,
            &mut self.pending_start,
            &mut self.prepared_paused,
            &mut self.restored_start,
            &mut self.restored_replay_at_end,
            &mut self.restored_launch,
            effective_start,
        );
        self.history_report = self
            .video
            .as_ref()
            .and_then(|v| crate::api::web::PlaybackReport::new(v.id.clone(), self.load_serial));
        if !self.paused {
            self.set_paused(true, cx);
        }
        if let Some(t) = start {
            self.seek_to(t);
        }
        self.sync_idle(cx);
        cx.notify();
    }

    /// A same-video page may reuse the media lookup (even its failure), but its
    /// playlist response and delayed continuation belong to the new watch launch.
    pub(crate) fn claim_watch_page(
        &mut self,
        page: EntityId,
        playlist: Option<&str>,
        local_queue: Option<&[VideoItem]>,
        reused: bool,
        queue_open: WatchQueueOpen,
        cx: &mut Context<Self>,
    ) {
        let Some(video) = self.video.as_ref().map(|video| video.id.clone()) else { return };
        let previous = self.watch_launch.replace(WatchLaunch {
            page,
            video: video.clone(),
            playlist: playlist.map(str::to_owned),
        });
        if !reused
            || previous.as_ref().is_some_and(|old| {
                old.page == page || (queue_open == WatchQueueOpen::FollowPlayer && old.video != video)
            })
        {
            return;
        }
        self.unavailable_skip.launch += 1;
        self.unavailable_skip.pending = None;
        let playlist_changed = previous.as_ref().is_some_and(|old| old.playlist.as_deref() != playlist);
        // A standalone route cannot identify the outgoing queue by playlist ID.
        // Shuffled playlists have no list parameter, and a restored queue may
        // no longer carry its shuffle flag. Keep anonymous queues only when
        // following the player or starting an explicitly installed queue.
        let anonymous_queue = playlist.is_none() && !self.queue.is_empty();
        if queue_open == WatchQueueOpen::Route && (playlist_changed || anonymous_queue) {
            if let Some(items) = local_queue {
                self.replace_queue(items.to_vec(), items.iter().position(|v| v.id == video));
            } else {
                self.reset_queue();
            }
        }
        if self.unavailable_skip.failed && self.error.is_some() {
            // Associate a fresh continuation against the destination's queue,
            // or wait for its own playlist response if the queue is still empty.
            self.skip_unavailable(cx);
        }
        if queue_open == WatchQueueOpen::PlaylistPlay && (self.paused || self.prepared_paused || self.eof) {
            // Playlist Play installed the destination queue before navigation.
            // Release the pause after adopting the failure so any delayed skip
            // belongs to the new queue.
            if self.eof {
                self.toggle_pause(cx);
            } else {
                self.set_paused(false, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn owns_watch_page(&self, page: EntityId) -> bool {
        self.watch_launch.as_ref().is_some_and(|launch| launch.page == page)
    }

    pub fn play(&mut self, video: VideoItem, start: Option<f64>, cx: &mut Context<Self>) {
        self.play_with_options(video, start, false, false, None, cx);
    }

    fn play_with_options(
        &mut self,
        video: VideoItem,
        start: Option<f64>,
        initial_pause: bool,
        prepared_paused: bool,
        restored: Option<RestoredLaunchPolicy>,
        cx: &mut Context<Self>,
    ) {
        self.unavailable_skip.clear();
        let launch = LaunchState::for_load(start, initial_pause, prepared_paused, restored);
        self.restored_replay_at_end = launch.restored_replay_at_end;
        self.restored_start = launch.restored_start;
        self.restored_launch = launch.restored_launch;
        self.pending_start = start;
        self.rotation = rotation_for_video(self.video.as_ref().map(|current| current.id.as_str()), &video.id, self.rotation);
        self.remember_played(&video);
        self.autoplay_next = None;
        self.playback_timing = std::env::var_os("STREAMTUBE_PLAYBACK_TIMING").map(|_| ("open", Instant::now()));
        self.keyboard_feedback = None;
        self.preloaded_until = 0.0;
        self.set_playback_ready(false, cx);
        self.save_progress(true);
        self.finish_playback_history();
        self.release_checkpoint_owner();
        let pause_plan = PausePlan::for_load(initial_pause);
        self.prepared_load = launch.prepared_load;
        self.prepared_paused = launch.prepared_paused;
        self.prepared_position = launch.prepared_position;
        let Some(mpv) = self.ensure_mpv(cx) else {
            self.video = Some(video);
            self.claim_checkpoint_owner(self.foreground);
            if initial_pause {
                self.update_paused(true, cx);
            }
            self.sync_idle(cx);
            cx.notify();
            return;
        };
        self.load_serial += 1;
        self.fallback_tried = false;
        self.live_rejoins = 0;
        self.streams_fetched_at = None;
        self.paused_since = None;
        self.stale_recovery_tried = false;
        self.recovering_picture = false;
        self.frame_progress = None;
        let serial = self.load_serial;
        self.video = Some(video.clone());
        self.claim_checkpoint_owner(self.foreground);
        self.loading = true;
        if pause_plan.unpause_before_stop {
            // a new video starts playing; pausing it while it loads is kept
            mpv.set_flag("pause", false);
            self.update_paused(false, cx);
        } else {
            // A paused return must not clear the outgoing file's pause flag; the
            // new file gets `pause=yes` in its loadfile options as well.
            self.update_paused(true, cx);
        }
        self.error = None;
        self.time = 0.0;
        self.last_progress_save = 0.0;
        self.duration = video.duration_secs.unwrap_or(0) as f64;
        self.eof = false;
        self.ab_a = None;
        self.ab_b = None;
        self.segments.clear();
        self.skipped.begin_playthrough();
        self.sb_prompt = None;
        self.streams = None;
        self.storyboard = None;
        self.chapters.clear();
        self.heatmap.clear();
        self.annotations = Arc::new(Vec::new());
        self.endscreen = Arc::new(Vec::new());
        self.ambient = None;
        self.auto_crop = Default::default();
        self.channel_id = video.channel_id.clone();
        self.audio_track = None;
        if let Some(old) = self.frame.take() {
            cx.drop_image(old, None);
        }
        let _ = mpv.command(&["stop"]);
        if pause_plan.pause_after_stop {
            mpv.set_flag("pause", true);
        }
        self.apply_ab_loop();
        // mpv can still redraw the stopped video's last picture (when the player moves to
        // another page's slot, say): hold it back until the new video's first picture
        self.hold_picture = Some(mpv.presented_frames());
        store::history_add(&video);
        self.history_report = crate::api::web::PlaybackReport::new(video.id.clone(), serial);
        self.sync_idle(cx);
        let s = store::settings_snapshot();
        let id = video.id.clone();
        let refresh = if s.resume_playback && start.is_none() && !video.is_short {
            crate::ui::history::refresh_for_playback(cx)
        } else {
            None
        };
        cx.notify();
        if s.annotations {
            self.load_annotations(cx);
        }
        if s.sponsorblock {
            let segment_id = id.clone();
            cx.spawn(async move |this, cx| {
                let segments = blocking(move || {
                    let categories: Vec<String> = s
                        .sb_actions
                        .iter()
                        .filter(|(_, action)| action.as_str() != "off")
                        .map(|(category, _)| category.clone())
                        .collect();
                    services::sponsor_segments(&segment_id, &s.sponsorblock_server, &categories)
                        .unwrap_or_default()
                })
                .await;
                let _ = this.update(cx, |p, cx| {
                    if p.load_serial == serial {
                        p.segments = segments;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.spawn(async move |this, cx| {
            let streams_id = id.clone();
            let res = blocking(move || streams::get_streams(&streams_id)).await;
            if res.is_ok() {
                if let Some(refresh) = refresh {
                    // Use fresher cross-device progress if it arrives shortly.
                    // A slow history endpoint must not hold up playback.
                    let limit = cx.background_executor().timer(std::time::Duration::from_millis(1200));
                    let _ = futures::future::select(refresh, Box::pin(limit)).await;
                }
            }
            let _ = this.update(cx, |p, cx| {
                if p.load_serial != serial {
                    return;
                }
                match res {
                    Ok(info) => {
                        let info = Arc::new(info);
                        if p.duration <= 0.0 {
                            p.duration = info.length_secs as f64;
                        }
                        if let Some(v) = p.video.as_mut() {
                            if v.channel_id.is_none() && !info.channel_id.is_empty() {
                                v.channel_id = Some(info.channel_id.clone());
                            }
                            if v.title.is_empty() {
                                v.title = info.title.clone();
                            }
                            if v.channel_name.is_empty() {
                                v.channel_name = info.author.clone();
                            }
                        }
                        if p.channel_id.is_none() && !info.channel_id.is_empty() {
                            p.channel_id = Some(info.channel_id.clone());
                        }
                        p.storyboard = info.storyboard.clone();
                        let endscreen = info.endscreen.clone();
                        let is_live_or_short = info.is_live || p.video.as_ref().is_some_and(|v| v.is_short);
                        p.endscreen = Arc::new(endscreen);
                        if p.endscreen.is_empty() && !is_live_or_short {
                            p.load_endscreen(cx);
                        }
                        p.streams = Some(info);
                        p.streams_fetched_at = Some(Instant::now());
                        // default caption
                        let s = store::settings_snapshot();
                        // a live stream starts at the live edge, like youtube.com: never
                        // where an earlier visit left it, which is minutes or hours behind
                        let live = p.streams.as_ref().is_some_and(|i| i.is_live);
                        let stored_resume = (!live && s.resume_playback)
                            .then(|| store::resume_position(&id))
                            .flatten();
                        let initial_resume = metadata_initial_resume(live, p.pending_start, stored_resume);
                        // The real stream duration has now resolved: clamp restored
                        // offsets (including stale-long rows without a stored duration)
                        // and turn near-end results into held Replay.
                        let resolved_duration = p
                            .streams
                            .as_ref()
                            .map(|i| i.length_secs as f64)
                            .filter(|d| d.is_finite() && *d > 0.0)
                            .unwrap_or(p.duration);
                        if !live && p.restored_start.is_some() && resolved_duration.is_finite() && resolved_duration > 0.0 {
                            p.duration = resolved_duration;
                        }
                        let resume = resolve_metadata_resume(
                            live,
                            initial_resume,
                            resolved_duration,
                            &mut p.restored_start,
                            &mut p.restored_replay_at_end,
                            &mut p.restored_launch,
                        );
                        if p.prepared_load {
                            p.prepared_position = if live {
                                None
                            } else {
                                Some(resume.unwrap_or(0.0).max(0.0))
                            };
                            p.pending_start = p.prepared_position;
                        }
                        p.caption = if s.captions_enabled {
                            p.streams.as_ref().and_then(|i| pick_caption(i, &s.captions_lang))
                        } else {
                            None
                        };
                        // speed per channel, or last speed across videos (#440)
                        let speed = p
                            .channel_id
                            .as_deref()
                            .filter(|_| s.remember_speed_per_channel)
                            .and_then(store::channel_speed)
                            .or_else(|| s.last_speed.filter(|_| s.remember_speed))
                            .unwrap_or(s.default_speed);
                        p.speed = speed;
                        p.load_current(resume, true, cx);
                    }
                    Err(e) => {
                        let e = e.to_string();
                        p.loading = false;
                        if streams::is_unavailable(&e) {
                            p.skip_unavailable(cx);
                        }
                        p.error = Some(e);
                    }
                }
                p.sync_idle(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Fetches end-screen cards for the current video (#334).
    fn load_endscreen(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.video.as_ref().map(|v| v.id.clone()) else { return };
        let serial = self.load_serial;
        cx.spawn(async move |this, cx| {
            let list = blocking(move || streams::fetch_endscreen(&id)).await;
            let _ = this.update(cx, |p, cx| {
                if p.load_serial == serial && !list.is_empty() {
                    p.endscreen = Arc::new(list);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Fetches the current video's archived annotations (most videos have none).
    pub fn load_annotations(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.video.as_ref().map(|v| v.id.clone()) else { return };
        let serial = self.load_serial;
        cx.spawn(async move |this, cx| {
            let list = blocking(move || crate::api::annotations::fetch(&id).unwrap_or_default()).await;
            let _ = this.update(cx, |p, cx| {
                if p.load_serial == serial && !list.is_empty() {
                    p.annotations = Arc::new(list);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A live stream stopped: resolve it again and keep playing if it is still on air.
    fn rejoin_live(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.video.as_ref().map(|v| v.id.clone()) else { return };
        streams::invalidate(&id);
        let serial = self.load_serial;
        let resume = (self.duration > 0.0 && self.duration - self.time > 20.0).then_some(self.time);
        self.loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = blocking(move || streams::get_streams(&id)).await;
            let _ = this.update(cx, |p, cx| {
                if p.load_serial != serial {
                    return;
                }
                match res {
                    Ok(info) if info.is_live && info.hls_url.is_some() => {
                        p.streams = Some(Arc::new(info));
                        p.streams_fetched_at = Some(Instant::now());
                        p.load_current(resume, true, cx);
                    }
                    _ => {
                        // the broadcast ended: carry on as a finished video
                        p.loading = false;
                        p.live_rejoins = u32::MAX;
                        p.on_ended(cx);
                    }
                }
                p.sync_idle(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The built-in streams failed to open: fetch them again through yt-dlp.
    fn fallback_to_ytdlp(&mut self, cx: &mut Context<Self>) {
        self.preloaded_until = 0.0;
        self.fallback_tried = true;
        let Some(id) = self.video.as_ref().map(|v| v.id.clone()) else { return };
        streams::invalidate(&id);
        let serial = self.load_serial;
        let resume = retry_start_position(self.prepared_load, self.prepared_position, self.time, 1.0);
        cx.spawn(async move |this, cx| {
            let res = blocking(move || streams::ytdlp_streams(&id)).await;
            let _ = this.update(cx, |p, cx| {
                if p.load_serial != serial {
                    return;
                }
                match res {
                    Ok(info) => {
                        if p.storyboard.is_none() {
                            p.storyboard = info.storyboard.clone();
                        }
                        p.streams = Some(Arc::new(info));
                        p.load_current(resume, true, cx);
                    }
                    Err(e) => {
                        p.loading = false;
                        p.error = Some(tf!("Could not play this video: {0}", e));
                    }
                }
                p.sync_idle(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// (Re)loads current streams into mpv with current quality/audio settings.
    fn load_current(&mut self, start: Option<f64>, keep_pause: bool, cx: &mut Context<Self>) {
        // mpv restores file-local options when the previous file closes.
        self.seek_cache_target = None;
        self.seek_disk_bytes = 0;
        self.seek_disk_cache.reset_file();
        self.cache_ranges = None;
        self.cache_time = 0.0;
        self.preloaded_until = 0.0;
        self.frame_progress = None;
        self.fps = 0.0;
        self.set_playback_ready(false, cx);
        if self.prepared_load {
            if let Some(t) = start {
                self.prepared_position = Some(t.max(0.0));
                self.pending_start = self.prepared_position;
            }
        }
        let (Some(mpv), Some(info)) = (self.mpv.clone(), self.streams.clone()) else { return };
        if let Some(("open", started)) = self.playback_timing {
            eprintln!("[player] open to stream selection: {} ms ({})", started.elapsed().as_millis(), info.source);
        }
        self.hold_picture = Some(mpv.presented_frames());
        let s = store::settings_snapshot();
        // The static loudness offset and per-video rotation belong to this video,
        // so refresh both filter chains before a new file starts.
        mpv.set("af", &audio_filter(&s.eq_preset, s.normalize_volume, info.loudness_db));
        mpv.set("vf", rotation_filter(self.rotation));
        let is_short = self.video.as_ref().is_some_and(|v| v.is_short) && !info.is_live;
        let selection = streams::playback_stream(
            &info,
            self.quality,
            &s.codec_pref,
            self.audio_track.as_deref(),
            self.audio_only,
            self.recovering_picture,
        );
        let mut opening = 0.0;
        let src = match selection {
            Some(streams::PlaybackStream::Hls(url)) if info.hls_only || is_short => {
                let audio = streams::hls_audio_choice(&info, self.audio_track.as_deref());
                let source = super::proxy::playback_hls(url, self.quality, audio.as_deref(), self.recovering_picture);
                if !is_short && !info.is_live && source != url {
                    super::proxy::prefetch_opening(url, self.quality, audio.as_deref(), self.recovering_picture, start.unwrap_or(0.0));
                }
                if is_short && !self.recovering_picture && source != url && start.unwrap_or(0.0) == 0.0 {
                    opening = super::shorts_preload::hls_opening_seconds(
                        url,
                        self.quality,
                        audio.as_deref(),
                    )
                    .unwrap_or(0.0);
                }
                Some(source)
            }
            Some(streams::PlaybackStream::Hls(url)) => {
                // Route live HLS through the local proxy so quality selection, retries,
                // and SOCKS proxies work reliably (#442, #330).
                let audio = streams::hls_audio_choice(&info, self.audio_track.as_deref());
                Some(super::proxy::local_hls(url, self.quality, audio.as_deref()))
            }
            Some(streams::PlaybackStream::Muxed(m)) => {
                // Always through the local proxy: it turns mpv's open-ended Range
                // requests into bounded ones, which googlevideo requires (#319).
                Some(super::proxy::local_url(&m.url, m.content_length, &m.mime))
            }
            Some(streams::PlaybackStream::Adaptive(v, a)) => {
                streams::mpv_source(v, a, info.length_secs)
            }
            None => None,
        };
        let Some(src) = src else {
            self.error = Some(translate("No playable stream found").into());
            self.loading = false;
            self.sync_idle(cx);
            return;
        };
        let opts = loadfile_options(
            self.speed,
            self.recovering_picture,
            info.hls_only,
            info.is_live,
            start,
            keep_pause && self.paused,
            self.video.as_ref().map(|v| v.title.as_str()),
        );
        mpv.set("vid", if self.audio_only || !self.video_visible() { "no" } else { "auto" });
        self.loading = true;
        // mpv 0.38 added an index argument; older libmpv (Ubuntu 22.04's 0.34) takes options third
        let joined = opts.join(",");
        let res = mpv.command(&["loadfile", &src, "replace", "-1", &joined]).or_else(|_| mpv.command(&["loadfile", &src, "replace", &joined]));
        if let Err(e) = res {
            self.loading = false;
            self.error = Some(e.to_string());
        } else {
            self.preloaded_until = opening;
        }
        cx.notify();
    }

    pub fn buffered_ranges(&self) -> Vec<(f64, f64)> {
        let mut ranges = Vec::new();
        if !self.loading {
            if let Some(cached) = &self.cache_ranges {
                ranges.extend_from_slice(cached);
            } else if self.cache_time > self.time {
                ranges.push((self.time, self.cache_time));
            }
        }
        if self.preloaded_until > 0.0 {
            ranges.push((0.0, self.preloaded_until));
        }
        ranges
    }

    /// Applies caption styling settings to mpv (see [`caption_font`] and [`mpv_color`]).
    fn apply_caption_style(&self) {
        let Some(mpv) = &self.mpv else { return };
        let s = store::settings_snapshot();
        mpv.set("sub-font-size", &s.caption_size.clamp(CAPTION_SIZE_MIN, CAPTION_SIZE_MAX).to_string());
        mpv.set("sub-font", caption_font(&s.caption_font));
        mpv.set("sub-bold", "no");
        mpv.set("sub-margin-y", &self.caption_margin.get().to_string());
        self.apply_caption_align(&s.caption_align);
        mpv.set("sub-color", &mpv_color(s.caption_color, s.caption_opacity));
        if s.caption_background {
            mpv.set("sub-border-style", "background-box");
            mpv.set("sub-back-color", &mpv_color(s.caption_bg_color, s.caption_bg_opacity));
            mpv.set("sub-border-size", "2");
            mpv.set("sub-shadow-offset", "0");
        } else {
            mpv.set("sub-border-style", "outline-and-shadow");
            mpv.set("sub-border-color", "#FF000000");
            mpv.set("sub-shadow-color", "#80000000");
            let (border, shadow) = match s.caption_edge.as_str() {
                "outline" => ("2.5", "0"),
                "shadow" => ("0", "2"),
                "none" => ("0", "0"),
                _ => ("2.5", "1"),
            };
            mpv.set("sub-border-size", border);
            mpv.set("sub-shadow-offset", shadow);
        }
    }

    /// Re-applies the caption look after a caption setting changed.
    pub fn restyle_captions(&self) {
        self.apply_caption_style();
    }

    /// Moves the captions to one side (or the middle) right away, without saving.
    pub fn set_caption_align_live(&self, key: &str) {
        self.apply_caption_align(key);
    }

    fn apply_caption_align(&self, key: &str) {
        let Some(mpv) = &self.mpv else { return };
        // mpv's own side margin, read once before it is ever changed
        static MARGIN_X: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let default_margin = MARGIN_X.get_or_init(|| mpv.get_string("sub-margin-x").unwrap_or_else(|| "25".into()));
        let (align, side) = caption_align_x(key);
        mpv.set("sub-align-x", align);
        mpv.set("sub-margin-x", &side.map_or_else(|| default_margin.clone(), |m| m.to_string()));
    }

    pub fn set_caption_size_live(&self, size: u32) {
        if let Some(mpv) = &self.mpv {
            mpv.set("sub-font-size", &size.clamp(CAPTION_SIZE_MIN, CAPTION_SIZE_MAX).to_string());
        }
    }

    /// Re-applies settings that affect the current playback.
    pub fn apply_settings(&mut self, cx: &mut Context<Self>) {
        let s = store::settings_snapshot();
        self.loop_video = s.loop_video;
        if let Some(m) = &self.mpv {
            m.set("hwdec", m.hwdec(&s.hwdec));
            m.set_analysis_interval(analysis_interval(&s));
            m.set(
                "af",
                &audio_filter(&s.eq_preset, s.normalize_volume, self.streams.as_ref().and_then(|i| i.loudness_db)),
            );
        }
        if let Some(m) = &self.mpv {
            // the demuxer reads these when a video opens, so they apply from the next one
            m.set("demuxer-max-bytes", cache_bytes(&s));
            m.set("demuxer-readahead-secs", cache_secs(&s));
        }
        self.apply_caption_style();
        if self.video.is_some() {
            if s.audio_only != self.audio_only {
                self.set_audio_only(s.audio_only, cx);
            }
            let want_caps = s.captions_enabled;
            if want_caps {
                let desired = self.streams.as_ref().and_then(|i| pick_caption(i, &s.captions_lang));
                if desired != self.caption {
                    self.caption = desired;
                    self.apply_caption();
                }
            } else if self.caption.is_some() {
                self.caption = None;
                self.apply_caption();
            }
        }
        cx.notify();
    }

    fn apply_caption(&mut self) {
        self.apply_caption_style();
        let (Some(mpv), Some(info)) = (&self.mpv, &self.streams) else { return };
        let _ = mpv.command(&["sub-remove"]);
        if let Some(c) = self.caption.and_then(|i| info.captions.get(i)) {
            let translated = translated_caption(c, &crate::store::settings_snapshot().caption_translate);
            let c = translated.as_ref().unwrap_or(c);
            let url = if !info.is_live {
                // mpv 0.42+ built with subrandr renders YouTube's styled srv3 captions; others get plain text.
                crate::player::proxy::local_caption(c, mpv.get_string("subrandr-version").is_some())
            } else if crate::store::proxy_setting().is_some() {
                crate::player::proxy::local_pass(&c.url)
            } else {
                c.url.clone()
            };
            let _ = mpv.command(&["sub-add", &url, "select", &c.name, &c.lang]);
        } else {
            mpv.set("sid", "no");
        }
    }

    pub fn set_caption(&mut self, idx: Option<usize>, cx: &mut Context<Self>) {
        self.caption = idx;
        self.apply_caption();
        if let Some(i) = idx {
            if let Some(c) = self.streams.as_ref().and_then(|s| s.captions.get(i)) {
                let lang = caption_pref(&c.lang);
                store::update_settings(|s| {
                    s.captions_enabled = true;
                    s.captions_lang = lang;
                });
            }
        } else {
            store::update_settings(|s| s.captions_enabled = false);
        }
        cx.notify();
    }

    /// Toggles captions on/off (for the `C` shortcut) without overwriting `captions_lang`
    /// so `"original"` stays intact.
    pub fn toggle_captions(&mut self, cx: &mut Context<Self>) {
        if self.caption.is_some() {
            self.caption = None;
            self.apply_caption();
            store::update_settings(|s| s.captions_enabled = false);
        } else {
            let lang = store::settings_snapshot().captions_lang.clone();
            let next = self
                .streams
                .as_ref()
                .and_then(|i| pick_caption(i, &lang).or_else(|| (!i.captions.is_empty()).then_some(0)));
            self.caption = next;
            self.apply_caption();
            if next.is_some() {
                store::update_settings(|s| s.captions_enabled = true);
            }
        }
        cx.notify();
    }

    /// Where "Jump ahead" goes: the next part of the video most viewers skip to.
    pub fn jump_ahead_target(&self) -> Option<f64> {
        let from = self.time + 5.0;
        let later: Vec<&(f64, f64, f32)> = self.heatmap.iter().filter(|m| m.0 > from).collect();
        let max = later.iter().map(|m| m.2).fold(0.0f32, f32::max);
        if max <= 0.0 {
            return None;
        }
        // first local peak that is close to the strongest one ahead
        for (i, m) in later.iter().enumerate() {
            let next = later.get(i + 1).map(|n| n.2).unwrap_or(0.0);
            if m.2 >= max * 0.8 && m.2 >= next {
                return Some(m.0);
            }
        }
        None
    }

    pub fn set_quality(&mut self, q: u32, cx: &mut Context<Self>) {
        if q > 0 && store::settings_snapshot().remember_quality {
            store::update_settings(|s| s.default_quality = q);
        }
        self.quality = q;
        let t = self.prepared_position.unwrap_or(self.time);
        self.load_current(Some(t), true, cx);
    }

    pub fn set_audio_track(&mut self, lang: Option<String>, cx: &mut Context<Self>) {
        if self.audio_track == lang {
            return;
        }
        self.audio_track = lang;
        let t = self.prepared_position.unwrap_or(self.time);
        self.load_current(Some(t), true, cx);
    }

    pub fn set_audio_only(&mut self, on: bool, cx: &mut Context<Self>) {
        self.audio_only = on;
        store::update_settings(|s| s.audio_only = on);
        if let Some(old) = self.frame.take() {
            cx.drop_image(old, None);
        }
        let t = self.prepared_position.unwrap_or(self.time);
        self.load_current(Some(t), true, cx);
    }

    pub fn available_qualities(&self) -> Vec<u32> {
        self.streams
            .as_ref()
            .map(|s| quality_options(s).into_iter().map(|(q, _)| q).collect())
            .unwrap_or_default()
    }

    pub fn audio_tracks(&self) -> Vec<String> {
        let mut t: Vec<String> = self
            .streams
            .as_ref()
            .map(|s| s.audio.iter().filter_map(|a| a.audio_language.clone()).collect())
            .unwrap_or_default();
        t.sort();
        t.dedup();
        t
    }

    pub fn current_height(&self) -> u32 {
        if self.video_size.1 <= 0.0 {
            return 0;
        }
        streams::quality_class(self.video_size.0 as u32, self.video_size.1 as u32)
    }

    /// Frame rate mpv is playing, for the "60fps" quality readout.
    pub fn current_fps(&self) -> f64 {
        self.fps
    }

    /// Highest frame rate offered at a quality class, for the quality menu.
    pub fn quality_fps(&self, q: u32) -> f64 {
        self.streams
            .as_ref()
            .and_then(|s| quality_options(s).into_iter().find(|(class, _)| *class == q).map(|(_, fps)| fps))
            .unwrap_or(0.0)
    }

    /// Playback details for the "Stats for nerds" overlay, read from mpv.
    pub fn stats(&self) -> Vec<(&'static str, String)> {
        let Some(m) = &self.mpv else { return Vec::new() };
        let f = |k: &str| m.get_f64(k);
        let st = |k: &str| m.get_string(k).filter(|s| !s.is_empty());
        let mut out: Vec<(&'static str, String)> = Vec::new();
        if let Some(v) = &self.video {
            let source = self.streams.as_ref().map(|s| s.source).unwrap_or("");
            out.push(("Video ID", if source.is_empty() { v.id.clone() } else { tf!("{0}, via {1}", v.id, source) }));
            if v.is_short {
                let bytes = super::shorts_preload::served_bytes(&v.id);
                out.push((
                    "Read from Shorts preload",
                    tf!("{0} MB", format_args!("{:.2}", bytes as f64 / 1048576.0)),
                ));
            }
        }
        if !self.audio_only {
            let (w, h) = (f("video-params/w").unwrap_or(0.0), f("video-params/h").unwrap_or(0.0));
            let fps = f("container-fps").or_else(|| f("estimated-vf-fps")).unwrap_or(0.0);
            if w > 0.0 {
                out.push(("Resolution", format!("{w:.0}x{h:.0}@{fps:.0}")));
            }
            let dropped = f("frame-drop-count").unwrap_or(0.0) + f("decoder-frame-drop-count").unwrap_or(0.0);
            let shown = f("estimated-frame-number").unwrap_or(0.0);
            out.push(("Frames", tf!("{0} dropped of {1}", format_args!("{:.0}", dropped), format_args!("{:.0}", shown))));
            if let Some(c) = st("video-codec") {
                let pf = st("video-params/hw-pixelformat").or_else(|| st("video-params/pixelformat")).unwrap_or_default();
                out.push(("Video codec", if pf.is_empty() { c } else { format!("{c}, {pf}") }));
            }
            let hw = st("hwdec-current").filter(|s| s != "no").unwrap_or_else(|| translate("off (software)").into());
            out.push(("Hardware decoding", hw));
            out.push(("Video renderer", m.renderer_name().to_string()));
            if let Some(reason) = self.renderer_fallback.clone().or_else(|| m.renderer_fallback_reason()) {
                out.push(("Renderer fallback", reason));
            }
            out.push(("Decoder drops", format!("{:.0}", f("decoder-frame-drop-count").unwrap_or(0.0))));
            out.push(("VO drops", format!("{:.0}", f("frame-drop-count").unwrap_or(0.0))));
            if let Some(diagnostics) = m.renderer_diagnostics() {
                out.push(("GPU pipeline", diagnostics));
            }
            let color = [st("video-params/colormatrix"), st("video-params/primaries"), st("video-params/gamma")].into_iter().flatten().collect::<Vec<_>>();
            if !color.is_empty() {
                out.push(("Color", color.join(" / ")));
            }
        }
        if let Some(c) = st("audio-codec-name").or_else(|| st("audio-codec")) {
            let rate = f("audio-params/samplerate").map(|r| tf!(", {0} kHz", format_args!("{:.1}", r / 1000.0))).unwrap_or_default();
            let ch = f("audio-params/channel-count").map(|c| tf!(", {0} ch", format_args!("{:.0}", c))).unwrap_or_default();
            out.push(("Audio codec", format!("{c}{rate}{ch}")));
        }
        let kbps = |k: &str| f(k).filter(|b| *b > 0.0).map(|b| tf!("{0} kbps", format_args!("{:.0}", b / 1000.0)));
        let rates = [kbps("video-bitrate").map(|v| tf!("video {0}", v)), kbps("audio-bitrate").map(|a| tf!("audio {0}", a))].into_iter().flatten().collect::<Vec<_>>();
        if !rates.is_empty() {
            out.push(("Bitrate", rates.join(", ")));
        }
        if let Some(b) = f("demuxer-cache-duration") {
            out.push(("Buffer health", tf!("{0} s", format_args!("{:.2}", b))));
        }
        if let Some(sp) = f("cache-speed") {
            out.push(("Connection speed", tf!("{0} Kbps", format_args!("{:.0}", sp * 8.0 / 1000.0))));
        }
        if let Some(mb) = m.get_f64("demuxer-cache-state/fw-bytes") {
            out.push(("Buffered data", tf!("{0} MB", format_args!("{:.1}", mb / 1048576.0))));
        }
        out.push(("Volume", format!("{:.0}%{}", self.volume, if self.muted { translate(" (muted)") } else { "" })));
        out.push(("Speed", format!("{:.2}x", self.speed)));
        if let Some(a) = f("avsync") {
            out.push(("A/V sync", tf!("{0} ms", format_args!("{:+.1}", a * 1000.0))));
        }
        out.push(("Position", tf!("{0} / {1} s", format_args!("{:.1}", self.time), format_args!("{:.1}", self.duration))));
        out
    }

    // ───── transport controls ─────

    pub fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        if self.eof {
            self.eof = false;
            self.restored_replay_at_end = false;
            if let Some(video) = &self.video {
                self.history_report = crate::api::web::PlaybackReport::new(video.id.clone(), self.load_serial);
            }
            self.seek_to_start();
            self.set_paused(false, cx);
            return;
        }
        let p = !self.paused;
        self.set_paused(p, cx);
    }

    pub fn set_paused(&mut self, p: bool, cx: &mut Context<Self>) {
        if !p && store::settings_snapshot().resume_playback {
            if let Some(position) = self.updated_position_while_paused() {
                self.seek_to(position);
            }
        }
        if let Some(m) = &self.mpv {
            m.set_flag("pause", p);
        }
        self.update_paused(p, cx);
        self.sync_idle(cx);
    }

    fn updated_position_while_paused(&self) -> Option<f64> {
        if crate::incognito::active()
            || !store::settings_snapshot().history_enabled
            || !self.paused
            || !self.playback_ready
            || self.loading
            || self.eof
            || self.seeking
            || (self.time - self.last_progress_save).abs() >= 0.5
        {
            return None;
        }
        let video_id = &self.video.as_ref()?.id;
        // Only the checkpoint owner may reconcile; a paused background duplicate
        // engine must not jump to another engine's ledger offset.
        crate::session::checkpoint_token(video_id, self.checkpoint_owner)?;
        // Local ledger only: remote history merges must never move a paused player.
        let ledger = store::ledger_position(video_id)?;
        // Ignore the pre-claim baseline / our own pending writes; only a strictly
        // newer external update after ownership/claim triggers a resume seek.
        if let Some(baseline) = self.checkpoint_baseline {
            if ledger.updated_at <= baseline {
                return None;
            }
        }
        let position = ledger.seconds;
        (position.is_finite() && (position - self.last_progress_save).abs() >= 1.0).then_some(position)
    }

    fn update_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        if !paused {
            // Explicit Play (or mpv reporting playback) releases the prepared pause
            // and schedules any unavailable-entry continuation that waited on it.
            self.release_prepared_pause(cx);
        }
        if self.paused == paused {
            return;
        }
        self.paused = paused;
        self.paused_since = paused.then(Instant::now);
        if !self.loading {
            if let Some(report) = &self.history_report {
                if report_update_allowed(self.prepared_paused, report.is_started()) {
                    report.progress(self.time, !paused, true);
                }
            }
        }
        if paused && !self.loading {
            self.save_progress(true);
        }
        if !paused {
            // Preserve an intentional pause transition for restored/evicted tabs.
            self.checkpoint_session_position(true);
        }
        cx.notify();
    }

    fn release_prepared_pause(&mut self, cx: &mut Context<Self>) {
        if !self.prepared_paused {
            return;
        }
        let mut scheduled = None;
        release_unavailable_on_play(
            &mut self.unavailable_skip,
            &mut self.prepared_paused,
            |delay, skip| scheduled = Some((delay, skip)),
        );
        if let Some((delay, skip)) = scheduled
            && unavailable_skip_position(
                self.load_serial,
                self.queue_serial,
                self.video.as_ref().map(|v| v.id.as_str()),
                &self.queue,
                self.queue_pos,
                &skip,
                self.error.is_some(),
                self.prepared_paused,
            )
            .is_some()
        {
            // The entry is still current; the timer resolves its live successor
            // when it fires, so a later pagination append or queue move is honored.
            self.schedule_unavailable_skip(delay, skip, cx);
        }
    }

    pub fn seek_to(&mut self, t: f64) {
        self.seek(t, "absolute+exact");
    }

    /// Replays the current video from the start as a new playthrough, so
    /// SponsorBlock segments may auto-skip again. Plain seeks deliberately do not.
    pub(crate) fn seek_to_start(&mut self) {
        self.skipped.begin_playthrough();
        self.seek_to(0.0);
    }

    pub fn seek_interactive(&mut self, t: f64) {
        // Landing on a keyframe avoids fetching and decoding an extra GOP
        // before showing the picture after a large jump through an HLS VOD.
        let buffered = t >= self.time && t <= self.cache_time;
        let remote_jump = (t - self.time).abs() >= 8.0 && !buffered
            && self.streams.as_ref().is_some_and(|s| s.hls_only || s.is_live);
        self.seek(t, if remote_jump { "absolute+keyframes" } else { "absolute+exact" });
    }

    fn seek(&mut self, t: f64, mode: &str) {
        self.playback_timing = std::env::var_os("STREAMTUBE_PLAYBACK_TIMING").map(|_| ("seek", Instant::now()));
        self.frame_progress = None;
        self.preloaded_until = 0.0;
        let t = clamp_seek(t, self.duration);
        if (t < self.time || self.seek_cache_target.is_some()) && !self.loading
            && self.seek_disk_bytes < SEEK_DISK_CACHE_LIMIT && self.streams.as_ref().is_some_and(|s| !s.is_live)
        {
            let ranges = self.cache_ranges.as_deref().unwrap_or_default();
            let end = ranges.iter().filter(|&&(start, _)| start > t).map(|&(_, end)| end)
                .chain(self.seek_cache_target.map(|(_, end)| end)).fold(t, f64::max);
            self.set_seek_cache_target((t < end).then_some((t, end)));
        }
        self.time = t;
        if self.prepared_load {
            self.prepared_position = Some(t);
            self.pending_start = Some(t);
        }
        // An explicit position change supersedes any still-pending restored launch
        // offset and its near-end Replay intent (#159).
        supersede_restored_on_seek(
            &mut self.restored_start,
            &mut self.restored_replay_at_end,
            &mut self.restored_launch,
        );
        if let Some(report) = &self.history_report
            && report_update_allowed(self.prepared_paused, report.is_started())
        {
            report.seek(t);
        }
        if let Some(m) = &self.mpv {
            self.hold_picture = Some(m.presented_frames());
            let _ = m.command(&["seek", &format!("{t}"), mode]);
        }
    }

    fn set_seek_cache_target(&mut self, target: Option<(f64, f64)>) {
        if self.seek_cache_target.is_some() != target.is_some() {
            if let Some(mpv) = self.mpv.clone() {
                // Write incoming packets to a temporary file while closing the gap.
                // Their headers still use RAM even when the payload is on disk.
                self.seek_disk_cache.set_target_active(
                    target.is_some(),
                    |value| mpv.set("file-local-options/demuxer-max-back-bytes", value),
                    |enable| {
                        mpv.set_tracked(
                            "file-local-options/cache-on-disk",
                            if enable { "yes" } else { "no" },
                        )
                    },
                );
            }
        }
        self.seek_cache_target = target;
    }

    pub fn seek_by(&mut self, d: f64) {
        let t = self.time + d;
        self.seek_interactive(t);
    }

    pub fn keyboard_feedback(&self) -> Option<KeyboardFeedback> {
        self.keyboard_feedback.as_ref().map(|(feedback, _)| *feedback)
    }

    pub fn feedback_serial(&self) -> u64 {
        self.feedback_serial
    }

    pub fn show_keyboard_feedback(&mut self, feedback: KeyboardFeedback, cx: &mut Context<Self>) {
        // seeking again the same way adds up while the last one still shows
        // ("10 seconds"), like youtube.com; anything else starts afresh
        let feedback = match (self.keyboard_feedback(), feedback) {
            (Some(KeyboardFeedback::Seek(before)), KeyboardFeedback::Seek(by)) if before * by > 0.0 => {
                KeyboardFeedback::Seek(before + by)
            }
            (_, feedback) => {
                self.feedback_serial += 1;
                feedback
            }
        };
        let hide_serial = self.feedback_serial;
        let shown = match feedback {
            // youtube.com's bezel animation lasts half a second
            KeyboardFeedback::Play | KeyboardFeedback::Pause | KeyboardFeedback::Mute(_) => 600,
            _ => 900,
        };
        let hide = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(shown)).await;
            let _ = this.update(cx, |player, cx| {
                if player.feedback_serial == hide_serial {
                    player.keyboard_feedback = None;
                    cx.emit(PlayerEvent::Feedback);
                    cx.notify();
                }
            });
        });
        self.keyboard_feedback = Some((feedback, hide));
        cx.emit(PlayerEvent::Feedback);
        cx.notify();
    }

    pub fn clear_keyboard_feedback(&mut self) {
        self.keyboard_feedback = None;
    }

    /// Plays or pauses and shows it over the video (a click or a key).
    pub fn toggle_pause_with_feedback(&mut self, cx: &mut Context<Self>) {
        self.toggle_pause(cx);
        let feedback = if self.paused { KeyboardFeedback::Pause } else { KeyboardFeedback::Play };
        self.show_keyboard_feedback(feedback, cx);
    }

    /// Mutes or unmutes and shows it over the video.
    pub fn toggle_mute_with_feedback(&mut self, cx: &mut Context<Self>) {
        self.toggle_mute();
        self.show_keyboard_feedback(KeyboardFeedback::Mute(self.muted), cx);
    }

    /// Steps the speed from the keyboard and shows the new one over the video.
    pub fn step_speed_with_feedback(&mut self, increase: bool, cx: &mut Context<Self>) {
        self.step_speed(increase);
        self.show_keyboard_feedback(KeyboardFeedback::Speed(self.speed), cx);
    }

    /// Seeks by `by` seconds from the keyboard and shows how far.
    pub fn seek_by_with_feedback(&mut self, by: f64, cx: &mut Context<Self>) {
        let before = self.time;
        self.seek_by(by);
        self.show_keyboard_feedback(KeyboardFeedback::Seek(self.time - before), cx);
    }

    pub fn set_volume(&mut self, v: f64) {
        self.set_volume_live(v);
        self.save_volume();
    }

    pub(crate) fn set_volume_live(&mut self, v: f64) {
        let v = v.clamp(0.0, 150.0);
        self.volume = v;
        let unmute = self.muted && v > 0.0;
        if unmute {
            self.muted = false;
        }
        if let Some(m) = &self.mpv {
            m.set_f64("volume", v);
            if unmute && !self.muted_by_sb {
                m.set_flag("mute", false);
            }
        }
    }

    pub(crate) fn save_volume(&self) {
        let value = self.volume.min(100.0);
        if store::settings_snapshot().volume != value {
            store::update_settings(|s| s.volume = value);
        }
    }

    /// Picks a picture preset from the Picture menu ("custom" keeps the adjustments).
    pub fn set_picture_preset(&mut self, preset: &str) {
        let values = picture_values(preset);
        store::update_settings(|s| {
            s.picture_preset = preset.to_string();
            if let Some(v) = values {
                s.picture_adjust = v;
            }
        });
    }

    /// Nudges one picture adjustment (an index into PICTURE_ADJUSTMENTS).
    pub fn adjust_picture(&mut self, which: usize, delta: i32) {
        store::update_settings(|s| {
            let mut v = picture_all(s);
            v[which] = match which {
                1 => (v[1] + delta).rem_euclid(360),
                2 => (v[2] + delta).clamp(0, 100),
                _ => (v[0] + delta).clamp(-100, 100),
            };
            s.picture_adjust = [v[0], v[1], v[2], 0];
            s.picture_preset = picture_preset_for(s.picture_adjust).to_string();
        });
    }

    pub fn set_eq_preset(&mut self, preset: &str) {
        let s = store::settings_snapshot();
        if let Some(m) = &self.mpv {
            m.set(
                "af",
                &audio_filter(preset, s.normalize_volume, self.streams.as_ref().and_then(|i| i.loudness_db)),
            );
        }
        let p = if EQ_PRESETS.iter().any(|&(k, _, _)| k == preset) { preset } else { "flat" };
        store::update_settings(|s| s.eq_preset = p.to_string());
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        if let Some(m) = &self.mpv {
            m.set_flag("mute", self.muted || self.muted_by_sb);
        }
    }

    /// Press-and-hold: plays at 2x until `end_boost`, without touching the saved speed.
    pub fn start_boost(&mut self, cx: &mut Context<Self>) {
        if self.boost.is_some() || self.video.is_none() {
            return;
        }
        self.boost = Some(self.speed);
        if self.paused {
            self.set_paused(false, cx);
        }
        if let Some(m) = &self.mpv {
            m.set_f64("speed", (self.speed * 2.0).clamp(2.0, 4.0));
        }
    }

    pub fn end_boost(&mut self) {
        if let Some(prev) = self.boost.take() {
            if let Some(m) = &self.mpv {
                m.set_f64("speed", prev);
            }
        }
    }

    pub fn set_speed(&mut self, s: f64) {
        self.set_speed_live(s);
        self.save_speed();
    }

    /// Applies a speed without saving it: the slider calls this on every move.
    pub(super) fn set_speed_live(&mut self, s: f64) {
        let s = (s * 100.0).round() / 100.0;
        let s = s.clamp(0.1, 5.0);
        self.boost = None;
        self.speed = s;
        if let Some(m) = &self.mpv {
            m.set_f64("speed", s);
        }
    }

    /// Remembers the current speed as the last one and for the channel.
    pub(super) fn save_speed(&self) {
        let settings = store::settings_snapshot();
        if settings.remember_speed {
            store::update_settings(|st| st.last_speed = Some(self.speed));
        }
        if settings.remember_speed_per_channel {
            if let Some(c) = &self.channel_id {
                store::set_channel_speed(c, self.speed);
            }
        }
    }

    fn streams_expired(&self) -> bool {
        if self.streams_fetched_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(4 * 3600 + 30 * 60)) {
            return true;
        }
        let Some(info) = &self.streams else { return false };
        let now = crate::api::json::now().max(0) as u64;
        let url_expired = |u: &str| -> bool {
            url::Url::parse(u)
                .ok()
                .and_then(|parsed| {
                    parsed
                        .query_pairs()
                        .find(|(k, _)| k == "expire")
                        .and_then(|(_, v)| v.parse::<u64>().ok())
                })
                .is_some_and(|exp| now + 120 >= exp)
        };
        info.hls_url.as_deref().is_some_and(url_expired)
            || info.video.first().is_some_and(|f| url_expired(&f.url))
            || info.muxed.first().is_some_and(|f| url_expired(&f.url))
    }

    fn schedule_buffering_watchdog(&self, cx: &mut Context<Self>) {
        let serial = self.load_serial;
        let at_time = self.time;
        let long_pause = self.paused_since.is_some_and(|t| t.elapsed() >= Duration::from_secs(10 * 60));
        let delay = if long_pause { Duration::from_secs(6) } else { Duration::from_secs(14) };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |p, cx| {
                if p.load_serial == serial
                    && p.buffering
                    && !p.paused
                    && !p.loading
                    && !p.stale_recovery_tried
                    && (p.time - at_time).abs() < 0.25
                {
                    p.recover_stale_streams(cx);
                }
            });
        })
        .detach();
    }

    /// Refreshes stream URLs and reloads at the current position when playback
    /// stalls after a long pause or an expired googlevideo URL (#448).
    fn recover_stale_streams(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.video.as_ref().map(|v| v.id.clone()) else { return };
        self.stale_recovery_tried = true;
        let is_live = self.streams.as_ref().is_some_and(|s| s.is_live);
        let resume = if is_live {
            if self.prepared_load {
                self.prepared_position
            } else {
                (self.duration > 0.0 && self.duration - self.time > 20.0).then_some(self.time)
            }
        } else {
            retry_start_position(self.prepared_load, self.prepared_position, self.time, 0.5)
        };
        let serial = self.load_serial;
        streams::invalidate(&id);
        self.loading = true;
        self.buffering = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = blocking(move || streams::get_streams(&id)).await;
            let _ = this.update(cx, |p, cx| {
                if p.load_serial != serial {
                    return;
                }
                match res {
                    Ok(info) => {
                        p.streams = Some(Arc::new(info));
                        p.streams_fetched_at = Some(Instant::now());
                        p.load_current(resume, true, cx);
                    }
                    Err(e) => {
                        p.loading = false;
                        p.error = Some(tf!("Could not play this video: {0}", e));
                    }
                }
                p.sync_idle(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn step_speed(&mut self, increase: bool) {
        let steps = self.speed / 0.25;
        let next = if increase { steps.floor() + 1.0 } else { steps.ceil() - 1.0 };
        self.set_speed(next * 0.25);
    }

    pub fn set_rotation(&mut self, degrees: u16) {
        let degrees = degrees % 360;
        if self.rotation == degrees {
            return;
        }
        self.rotation = degrees;
        self.auto_crop = Default::default();
        if let Some(mpv) = &self.mpv {
            mpv.set("vf", rotation_filter(degrees));
            if self.paused && !self.loading && !self.is_live() {
                let _ = mpv.command(&["seek", "0", "relative+exact"]);
            }
            mpv.redraw();
        }
    }

    pub fn set_loop(&mut self, l: bool) {
        self.loop_video = l;
    }

    /// A live stream has no fixed timeline to loop a section of.
    pub fn is_live(&self) -> bool {
        self.streams.as_ref().is_some_and(|s| s.is_live)
            || self.video.as_ref().is_some_and(|v| v.is_live)
    }

    /// The A-B loop, once both points are set: `(start, end)` in seconds.
    pub fn ab_loop(&self) -> Option<(f64, f64)> {
        ab_range(self.ab_a, self.ab_b)
    }

    /// Sets the A point at the current position, or moves it there.
    pub fn ab_mark_a(&mut self, cx: &mut Context<Self>) {
        if self.is_live() {
            toast(cx, translate("A-B repeat is not available on live streams"));
            return;
        }
        let a = clamp_ab_point(self.time, self.duration);
        self.ab_a = Some(a);
        // A moved past B: keep A and ask for B again instead of looping backwards.
        if self.ab_b.is_some_and(|b| ab_range(Some(a), Some(b)).is_none()) {
            self.ab_b = None;
        }
        self.apply_ab_loop();
        let a_label = crate::api::json::format_duration(a as u64);
        if let Some(b) = self.ab_b {
            let b_label = crate::api::json::format_duration(b as u64);
            toast(cx, tf!("Repeating {0} to {1}", a_label, b_label));
        } else {
            toast(cx, tf!("A at {0}. Mark B to repeat.", a_label));
        }
        cx.notify();
    }

    /// Sets the B point at the current position and starts looping.
    pub fn ab_mark_b(&mut self, cx: &mut Context<Self>) {
        if self.is_live() {
            toast(cx, translate("A-B repeat is not available on live streams"));
            return;
        }
        let Some(a) = self.ab_a else {
            toast(cx, translate("Mark A first"));
            return;
        };
        let b = clamp_ab_point(self.time, self.duration);
        if b - a < AB_MIN_LEN {
            toast(cx, translate("B must come after A"));
            return;
        }
        self.ab_b = Some(b);
        self.apply_ab_loop();
        toast(
            cx,
            tf!(
                "Repeating {0} to {1}",
                crate::api::json::format_duration(a as u64),
                crate::api::json::format_duration(b as u64)
            ),
        );
        cx.notify();
    }

    pub fn ab_clear(&mut self, cx: &mut Context<Self>) {
        if self.ab_a.is_none() && self.ab_b.is_none() {
            return;
        }
        self.ab_a = None;
        self.ab_b = None;
        self.apply_ab_loop();
        toast(cx, translate("A-B repeat off"));
        cx.notify();
    }

    /// Pushes the A-B points to mpv; mpv jumps from B back to A itself.
    fn apply_ab_loop(&self) {
        let Some(m) = &self.mpv else { return };
        match (self.ab_a, self.ab_b) {
            (Some(a), Some(b)) if b > a => {
                m.set("ab-loop-a", &format!("{a:.3}"));
                m.set("ab-loop-b", &format!("{b:.3}"));
            }
            (Some(a), _) => {
                m.set("ab-loop-a", &format!("{a:.3}"));
                m.set("ab-loop-b", "no");
            }
            _ => {
                m.set("ab-loop-a", "no");
                m.set("ab-loop-b", "no");
            }
        }
    }

    pub fn frame_step(&mut self, forward: bool) {
        if let Some(m) = &self.mpv {
            let _ = m.command(&[if forward { "frame-step" } else { "frame-back-step" }]);
        }
    }

    pub fn screenshot(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = &self.mpv {
            let dir = dirs::picture_dir().unwrap_or_else(std::env::temp_dir).join("RustTube");
            let _ = std::fs::create_dir_all(&dir);
            let name = format!("{}-{}", self.video.as_ref().map(|v| v.id.as_str()).unwrap_or("frame"), self.time as u64);
            // several shots within one second each keep their own file
            let path = std::iter::once(format!("{name}.png"))
                .chain((2..).map(|n| format!("{name}-{n}.png")))
                .map(|n| dir.join(n))
                .find(|p| !p.exists())
                .unwrap_or_else(|| dir.join(format!("{name}.png")));
            match m.command(&["screenshot-to-file", &path.to_string_lossy(), "video"]) {
                // also on the clipboard, ready to paste into a chat or a document
                Ok(_) => cx
                    .spawn(async move |_, cx| {
                        let file = path.clone();
                        let png = cx.background_executor().spawn(async move { finished_png(&file, std::time::Duration::from_secs(5)) }).await;
                        cx.update(|cx| match png {
                            Some(png) => {
                                cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, png)));
                                toast(cx, tf!("Screenshot saved to {0} and copied", path.display()));
                            }
                            None => toast(cx, tf!("Couldn't save the screenshot: {0}", path.display())),
                        });
                    })
                    .detach(),
                Err(e) => toast(cx, tf!("Couldn't save the screenshot: {0}", e)),
            }
        }
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.playback_timing = None;
        self.keyboard_feedback = None;
        self.preloaded_until = 0.0;
        self.save_progress(true);
        self.set_playback_ready(false, cx);
        self.restored_replay_at_end = false;
        self.restored_start = None;
        self.restored_launch = false;
        self.finish_playback_history();
        self.prepared_load = false;
        self.prepared_position = None;
        self.prepared_paused = false;
        self.unavailable_skip.clear();
        self.watch_launch = None;
        self.pending_start = None;
        self.release_checkpoint_owner();
        self.load_serial += 1;
        if let Some(m) = &self.mpv {
            let _ = m.command(&["stop"]);
        }
        self.ab_a = None;
        self.ab_b = None;
        self.apply_ab_loop();
        self.video = None;
        self.streams = None;
        self.loading = false;
        self.fps = 0.0;
        self.autoplay_next = None;
        self.played_before.clear();
        self.reset_queue();
        if let Some(old) = self.frame.take() {
            cx.drop_image(old, None);
        }
        self.sync_idle(cx);
        cx.notify();
    }

    /// Jumps to the start of the next (`dir` > 0) or previous chapter, as Ctrl+Right
    /// and Ctrl+Left do on YouTube. False when there is no chapter that way.
    pub fn seek_chapter(&mut self, dir: i32) -> bool {
        let starts: Vec<f64> = self.chapters.iter().map(|c| c.start).collect();
        match chapter_target(&starts, self.time, dir) {
            Some(t) => {
                self.seek_to(t);
                true
            }
            None => false,
        }
    }

    pub fn current_chapter(&self) -> Option<&Chapter> {
        self.chapters.iter().rev().find(|c| c.start <= self.time + 0.01)
    }

    pub fn highlight(&self) -> Option<&Segment> {
        self.segments.iter().find(|s| s.action == "poi" || s.category == "poi_highlight")
    }
}

/// Applies changed settings to the running player.
pub fn apply_settings(cx: &mut App) {
    for player in tab_players(cx) {
        player.update(cx, |p, cx| p.apply_settings(cx));
    }
}

struct Guard<F: FnMut()>(F);
impl<F: FnMut()> Drop for Guard<F> {
    fn drop(&mut self) {
        (self.0)()
    }
}
fn scopeguard<F: FnMut()>(f: F) -> Guard<F> {
    Guard(f)
}

fn analysis_interval(settings: &store::Settings) -> u64 {
    if settings.aspect_mode == "auto" { 250 } else if settings.ambient_mode { 1000 } else { 0 }
}

/// Average colour of a BGRA frame from a sparse sample grid, slightly brightened
/// so dark scenes still give a visible glow.
fn average_color(data: &[u8], w: u32, h: u32) -> Option<Rgba> {
    if w < 4 || h < 4 || data.len() < (w * h * 4) as usize {
        return None;
    }
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for gy in 0..12 {
        for gx in 0..16 {
            let x = (w - 1) * gx / 15;
            let y = (h - 1) * gy / 11;
            let i = ((y * w + x) * 4) as usize;
            b += data[i] as u64;
            g += data[i + 1] as u64;
            r += data[i + 2] as u64;
            n += 1;
        }
    }
    let f = |v: u64| ((v as f32 / n as f32) / 255.0 * 1.25).min(1.0);
    Some(Rgba { r: f(r), g: f(g), b: f(b), a: 1.0 })
}

/// Shuffles a queue with the playing item moved to the front, so everything else
/// is still ahead of it. Returns where the playing item is now.
fn shuffle_from<T>(queue: &mut [T], playing: Option<usize>) -> Option<usize> {
    use rand::seq::SliceRandom;
    let playing = playing.filter(|i| *i < queue.len());
    if let Some(i) = playing {
        queue.swap(0, i);
    }
    queue[usize::from(playing.is_some())..].shuffle(&mut rand::rng());
    playing.map(|_| 0)
}

/// The language to remember when a caption track is chosen: the regional one when
/// Settings offers it (Traditional Chinese isn't Simplified), else its base language.
fn caption_pref(track: &str) -> String {
    let code = strip_orig_suffix(track);
    let known = |c: &str| crate::locale::CAPTION_LANGUAGES.iter().find(|(l, _)| l.eq_ignore_ascii_case(c)).map(|(l, _)| l.to_string());
    known(code)
        .or_else(|| match code.to_ascii_lowercase().as_str() {
            "zh-hant" => known("zh-TW"),
            "zh-hans" => known("zh-CN"),
            _ => None,
        })
        .unwrap_or_else(|| code.split('-').next().filter(|b| !b.is_empty()).unwrap_or("en").to_string())
}

fn strip_orig_suffix(code: &str) -> &str {
    code.strip_suffix("-orig").unwrap_or(code)
}

fn lang_matches(track: &str, target: &str) -> bool {
    let track = strip_orig_suffix(track);
    let target = strip_orig_suffix(target);
    if target.is_empty() {
        return false;
    }
    if track.eq_ignore_ascii_case(target) {
        return true;
    }
    if track.len() > target.len()
        && track.get(..target.len()).map(|p| p.eq_ignore_ascii_case(target)).unwrap_or(false)
        && track.as_bytes().get(target.len()) == Some(&b'-')
    {
        return true;
    }
    if let Some((t_base, _)) = target.split_once('-') {
        if track.eq_ignore_ascii_case(t_base) {
            return true;
        }
        if track.len() > t_base.len()
            && track.get(..t_base.len()).map(|p| p.eq_ignore_ascii_case(t_base)).unwrap_or(false)
            && track.as_bytes().get(t_base.len()) == Some(&b'-')
        {
            return true;
        }
    }
    false
}

fn pick_for_lang(captions: &[CaptionTrack], target: &str) -> Option<usize> {
    let target_clean = strip_orig_suffix(target);
    captions
        .iter()
        .position(|c| !c.auto && strip_orig_suffix(&c.lang).eq_ignore_ascii_case(target_clean))
        .or_else(|| captions.iter().position(|c| !c.auto && lang_matches(&c.lang, target)))
        .or_else(|| captions.iter().position(|c| c.auto && strip_orig_suffix(&c.lang).eq_ignore_ascii_case(target_clean)))
        .or_else(|| captions.iter().position(|c| c.auto && lang_matches(&c.lang, target)))
}

fn base_lang(code: &str) -> String {
    strip_orig_suffix(code)
        .split('-')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Strips URLs and handles from text so English links in descriptions don't bias language scoring.
fn clean_for_lang_detect(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(1024));
    for token in text.split_whitespace().take(180) {
        let low = token.to_ascii_lowercase();
        if low.starts_with("http://")
            || low.starts_with("https://")
            || low.starts_with("www.")
            || low.contains(".com")
            || low.contains(".org")
            || low.contains(".net")
            || low.contains("youtu.be")
            || token.starts_with('@')
        {
            continue;
        }
        out.push_str(token);
        out.push(' ');
    }
    out
}

/// Scores how strongly `text` matches a given base ISO language code.
fn score_text_for_lang(text: &str, base: &str) -> i32 {
    let mut score = 0i32;

    let mut hangul = 0i32;
    let mut kana = 0i32;
    let mut cjk = 0i32;
    let mut cyrillic = 0i32;
    let mut uk_chars = 0i32;
    let mut arabic = 0i32;
    let mut persian_chars = 0i32;
    let mut urdu_chars = 0i32;
    let mut greek = 0i32;
    let mut hebrew = 0i32;
    let mut devanagari = 0i32;
    let mut thai = 0i32;
    let mut tr_strong = 0i32;
    let mut tr_soft = 0i32;
    let mut az_chars = 0i32;
    let mut es_chars = 0i32;
    let mut de_chars = 0i32;
    let mut pt_chars = 0i32;
    let mut fr_chars = 0i32;
    let mut pl_chars = 0i32;
    let mut vi_chars = 0i32;

    for ch in text.chars() {
        match ch {
            '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' => hangul += 1,
            '\u{3040}'..='\u{30FF}' => kana += 1,
            '\u{4E00}'..='\u{9FFF}' => cjk += 1,
            '\u{0400}'..='\u{04FF}' => {
                cyrillic += 1;
                if matches!(ch, 'ї' | 'Ї' | 'є' | 'Є' | 'і' | 'І' | 'ґ' | 'Ґ') {
                    uk_chars += 1;
                }
            }
            '\u{0600}'..='\u{06FF}' => {
                arabic += 1;
                if matches!(ch, 'پ' | 'چ' | 'ژ' | 'گ' | 'ی' | 'ک') {
                    persian_chars += 1;
                }
                if matches!(ch, 'ٹ' | 'ڈ' | 'ڑ' | 'ں' | 'ے') {
                    urdu_chars += 1;
                }
            }
            '\u{0370}'..='\u{03FF}' => greek += 1,
            '\u{0590}'..='\u{05FF}' => hebrew += 1,
            '\u{0900}'..='\u{097F}' => devanagari += 1,
            '\u{0E00}'..='\u{0E7F}' => thai += 1,
            'ğ' | 'Ğ' | 'ş' | 'Ş' | 'ı' | 'İ' => tr_strong += 1,
            'ç' | 'Ç' | 'ö' | 'Ö' | 'ü' | 'Ü' => tr_soft += 1,
            'ə' | 'Ə' => az_chars += 1,
            'ñ' | 'Ñ' | '¿' | '¡' => es_chars += 1,
            'ß' => de_chars += 2,
            'ä' | 'Ä' => de_chars += 1,
            'ã' | 'Ã' | 'õ' | 'Õ' => pt_chars += 1,
            'é' | 'è' | 'ê' | 'ë' | 'à' | 'ù' | 'ô' | 'î' | 'œ' => fr_chars += 1,
            'ł' | 'Ł' | 'ś' | 'Ś' | 'ź' | 'Ź' | 'ż' | 'Ż' | 'ć' | 'Ć' | 'ń' | 'Ń' | 'ą' | 'ę' => pl_chars += 1,
            'ă' | 'đ' | 'ơ' | 'ư' | 'ệ' | 'ộ' | 'ữ' | 'ả' | 'ẻ' | 'ổ' | 'ớ' | 'ờ' | 'ứ' | 'ừ' => vi_chars += 1,
            _ => {}
        }
    }

    match base {
        "ko" => return hangul * 4,
        "ja" => return kana * 5 + if kana > 0 { cjk } else { 0 },
        "zh" => return if kana == 0 && hangul == 0 { cjk * 3 } else { 0 },
        "ru" => return if uk_chars == 0 { cyrillic * 3 } else { cyrillic },
        "uk" => return uk_chars * 6 + if uk_chars > 0 { cyrillic } else { 0 },
        "bg" | "sr" | "be" | "mk" | "kk" | "ky" | "mn" => return cyrillic * 2,
        "ar" => return if persian_chars == 0 && urdu_chars == 0 { arabic * 3 } else { arabic },
        "fa" => return persian_chars * 5 + if persian_chars > 0 { arabic } else { 0 },
        "ur" => return urdu_chars * 5 + if urdu_chars > 0 { arabic } else { 0 },
        "el" => return greek * 4,
        "iw" | "he" => return hebrew * 4,
        "hi" | "mr" | "ne" => return devanagari * 4,
        "th" => return thai * 4,
        "az" => score += az_chars * 8 + tr_strong * 2,
        "tr" => score += tr_strong * 5 + tr_soft,
        "es" => score += es_chars * 5,
        "de" => score += de_chars * 4 + tr_soft,
        "pt" => score += pt_chars * 5,
        "fr" => score += fr_chars * 2,
        "pl" => score += pl_chars * 5,
        "vi" => score += vi_chars * 5,
        _ => {}
    }

    let stopwords: &[&str] = match base {
        "tr" => &[
            "ve", "bir", "bu", "için", "icin", "ile", "ama", "değil", "degil", "nasıl", "nasil",
            "nedir", "neden", "gibi", "daha", "çok", "cok", "var", "yok", "ben", "sen", "biz",
            "siz", "olan", "olarak", "çünkü", "cunku", "kadar", "şimdi", "simdi", "yeni", "bölüm",
            "bolum", "izle", "kanal", "her", "şey", "sey", "son", "böyle", "boyle", "şu", "su",
            "benim", "senin", "bizim", "oldu", "olur", "olacak", "yapmak", "yaptım", "yaptim",
        ],
        "en" => &[
            "the", "and", "you", "that", "this", "with", "for", "are", "was", "have", "from",
            "your", "what", "how", "why", "when", "where", "about", "into", "just", "like",
            "more", "will", "can", "all", "not", "but", "they", "their", "our", "out", "who",
            "here", "there", "been", "were", "would", "could", "should", "every",
        ],
        "es" => &[
            "que", "los", "las", "por", "para", "con", "una", "uno", "del", "como", "pero",
            "más", "mas", "muy", "este", "esta", "todo", "porque", "cuando", "sobre", "desde",
            "hasta", "donde", "sin", "sus", "ese", "esa", "esto", "qué", "cómo",
        ],
        "fr" => &[
            "les", "des", "une", "pour", "dans", "avec", "pas", "que", "qui", "sur", "est",
            "sont", "plus", "tout", "mais", "comme", "vous", "nous", "cette", "aussi", "bien",
            "faire", "aux", "être", "avoir", "comment", "pourquoi",
        ],
        "de" => &[
            "der", "die", "das", "und", "ist", "ein", "eine", "mit", "für", "fur", "auf",
            "nicht", "von", "den", "dem", "sich", "des", "wie", "auch", "aber", "oder", "wenn",
            "noch", "nur", "über", "uber", "nach", "wir", "ihr", "warum",
        ],
        "pt" => &[
            "que", "não", "nao", "para", "com", "uma", "por", "mais", "como", "mas", "foi",
            "são", "sao", "isso", "este", "esta", "você", "voce", "dos", "das", "tem", "muito",
            "tudo", "pelo", "pela", "porque", "quando",
        ],
        "it" => &[
            "che", "non", "per", "con", "una", "sono", "della", "delle", "degli", "questo",
            "questa", "come", "più", "piu", "anche", "tutto", "nella", "essere", "stato",
            "molto", "perché", "perche", "dove",
        ],
        "pl" => &[
            "nie", "się", "sie", "jest", "jak", "tak", "ale", "czy", "dla", "przez", "tylko",
            "bardzo", "ten", "tego", "tej", "wszystko", "może", "moze", "dlaczego",
        ],
        "nl" => &[
            "het", "een", "van", "voor", "met", "niet", "dat", "zijn", "naar", "ook", "maar",
            "nog", "wel", "deze", "over", "worden", "mijn", "wat", "waarom",
        ],
        "id" | "ms" => &[
            "yang", "dan", "ini", "untuk", "dengan", "tidak", "dari", "pada", "akan", "bisa",
            "saya", "kamu", "ada", "juga", "dalam", "atau", "tapi", "kenapa", "bagaimana",
        ],
        _ => &[],
    };

    if !stopwords.is_empty() {
        for raw_word in text.split(|c: char| !c.is_alphabetic()) {
            if raw_word.len() < 2 {
                continue;
            }
            let w = raw_word.to_lowercase();
            if stopwords.contains(&w.as_str()) {
                score += 3;
            }
        }
    }
    score
}

/// Infers which of the available caption languages best matches the video's title and description.
/// Only returns a language when the match is clear and unambiguous.
fn infer_caption_lang_from_text(info: &StreamInfo) -> Option<String> {
    let title = clean_for_lang_detect(&info.title);
    let desc = clean_for_lang_detect(&info.description);
    if title.is_empty() && desc.is_empty() {
        return None;
    }

    let mut bases: Vec<String> = Vec::new();
    for c in &info.captions {
        let b = base_lang(&c.lang);
        if !b.is_empty() && !bases.contains(&b) {
            bases.push(b);
        }
    }
    if bases.len() < 2 {
        return None;
    }

    let mut best: Option<(String, i32)> = None;
    let mut second_score = 0i32;

    for b in bases {
        // Weight title higher than description because descriptions often contain boilerplate/credits
        let s = score_text_for_lang(&title, &b) * 2 + score_text_for_lang(&desc, &b);
        match &best {
            None => best = Some((b, s)),
            Some((_, bs)) if s > *bs => {
                second_score = *bs;
                best = Some((b, s));
            }
            Some(_) => {
                if s > second_score {
                    second_score = s;
                }
            }
        }
    }

    let (lang, best_score) = best?;
    if best_score >= 6 && (best_score >= second_score * 2 || best_score >= second_score + 6) {
        Some(lang)
    } else {
        None
    }
}

/// Picks the best caption track index for `pref` (either a language code like `"en"`
/// or `crate::locale::ORIGINAL_CAPTION_LANG` for the video's original language).
pub fn pick_caption(info: &StreamInfo, pref: &str) -> Option<usize> {
    if info.captions.is_empty() {
        return None;
    }
    if pref.eq_ignore_ascii_case(crate::locale::ORIGINAL_CAPTION_LANG) {
        let text_lang = infer_caption_lang_from_text(info);

        // 1. Explicit original audio language from stream metadata
        if let Some(orig) = info.original_language.as_deref() {
            if let Some(i) = pick_for_lang(&info.captions, orig) {
                // Guard against background-music misdetection: if `orig` only matched an auto (ASR)
                // track while the video's title/description clearly matches a MANUAL caption track
                // in a different language, prefer the manual track.
                if info.captions[i].auto {
                    if let Some(tl) = text_lang.as_deref() {
                        if !lang_matches(orig, tl) {
                            if let Some(manual_i) = info
                                .captions
                                .iter()
                                .position(|c| !c.auto && lang_matches(&c.lang, tl))
                            {
                                return Some(manual_i);
                            }
                        }
                    }
                }
                return Some(i);
            }
        }

        // 2. When stream metadata doesn't specify an original language (most single-audio videos),
        // use title/description language matching BEFORE blindly trusting auto-generated ASR
        // (which YouTube often misdetects from background music).
        if let Some(tl) = text_lang.as_deref() {
            if let Some(i) = pick_for_lang(&info.captions, tl) {
                return Some(i);
            }
        }

        // 3. Uploader / YouTube default caption track for the original audio track
        if let Some(i) = info.default_caption_index.filter(|&i| i < info.captions.len()) {
            return Some(i);
        }

        // 4. Auto-generated original ASR track (preferring a manual caption of the same language)
        if let Some(asr) = info
            .captions
            .iter()
            .find(|c| c.auto && c.lang.ends_with("-orig"))
            .or_else(|| info.captions.iter().find(|c| c.auto))
        {
            if let Some(i) = pick_for_lang(&info.captions, &asr.lang) {
                return Some(i);
            }
        }

        return Some(0);
    }
    pick_for_lang(&info.captions, pref)
}

/// The font for a caption font choice. libass looks fonts up by name, and finds
/// the nearest match when one isn't installed.
/// Caption looks offered in Settings and in the player's Subtitles/CC options, as (value, label).
pub const CAPTION_FONTS: &[(&str, &str)] = &[("sans", "Sans-serif"), ("serif", "Serif"), ("mono", "Monospace"), ("casual", "Casual")];
pub const CAPTION_SIZE_MIN: u32 = 22;
pub const CAPTION_SIZE_MAX: u32 = 64;
const CAPTION_SIZE_REFERENCE: u32 = 40;

/// The PNG mpv is writing to `path`, once it is complete: mpv saves screenshots in the background.
fn finished_png(path: &std::path::Path, wait: std::time::Duration) -> Option<Vec<u8>> {
    let until = std::time::Instant::now() + wait;
    loop {
        match std::fs::read(path) {
            Ok(png) if png.ends_with(b"IEND\xaeB`\x82") => return Some(png),
            _ if std::time::Instant::now() >= until => return None,
            _ => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
    }
}

/// Languages offered for YouTube's caption auto-translate, as (code, native name).
pub const TRANSLATE_LANGS: &[(&str, &str)] = &[
    ("en", "English"),
    ("tr", "Türkçe"),
    ("de", "Deutsch"),
    ("fr", "Français"),
    ("es", "Español"),
    ("pt", "Português"),
    ("it", "Italiano"),
    ("nl", "Nederlands"),
    ("pl", "Polski"),
    ("ru", "Русский"),
    ("uk", "Українська"),
    ("az", "Azərbaycan"),
    ("kk", "Қазақ"),
    ("ar", "العربية"),
    ("hi", "हिन्दी"),
    ("id", "Indonesia"),
    ("vi", "Tiếng Việt"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("zh-Hans", "中文（简体）"),
    ("zh-Hant", "中文（繁體）"),
];

/// The translate language matching the app's interface language.
pub fn interface_translate_lang() -> &'static str {
    let code = crate::i18n::language().code();
    let code = match code {
        "zh-CN" => "zh-Hans",
        "zh-TW" => "zh-Hant",
        c => c.split('-').next().unwrap_or(c),
    };
    TRANSLATE_LANGS.iter().find(|(c, _)| *c == code).map_or("en", |(c, _)| c)
}

/// The native name of a translate language, or its code.
pub fn translate_lang_name(code: &str) -> &str {
    TRANSLATE_LANGS.iter().find(|(c, _)| *c == code).map_or(code, |(_, n)| n)
}

/// The caption track YouTube translates into `lang` on request (its timedtext
/// URLs take `tlang`). None when off, or when the track is already in `lang`.
fn translated_caption(c: &crate::api::types::CaptionTrack, lang: &str) -> Option<crate::api::types::CaptionTrack> {
    if lang.is_empty() || strip_orig_suffix(&c.lang).eq_ignore_ascii_case(lang) {
        return None;
    }
    let with = |url: &str| with_tlang(url, lang);
    Some(crate::api::types::CaptionTrack {
        url: with(&c.url),
        json3_url: c.json3_url.as_deref().map(with),
        srv3_url: c.srv3_url.as_deref().map(with),
        lang: lang.to_string(),
        name: format!("{} → {}", c.name, translate_lang_name(lang)),
        auto: c.auto,
    })
}

/// `url` with its `tlang` parameter set to `lang`.
fn with_tlang(url: &str, lang: &str) -> String {
    let (base, query) = url.split_once('?').unwrap_or((url, ""));
    let mut parts: Vec<&str> = query.split('&').filter(|p| !p.is_empty() && !p.starts_with("tlang=")).collect();
    let tl = format!("tlang={lang}");
    parts.push(&tl);
    format!("{base}?{}", parts.join("&"))
}

pub fn caption_size_at(frac: f32) -> u32 {
    let frac = frac.clamp(0.0, 1.0);
    if frac <= 0.5 {
        let span = (CAPTION_SIZE_REFERENCE - CAPTION_SIZE_MIN) as f32;
        CAPTION_SIZE_MIN + (frac * 2.0 * span).round() as u32
    } else {
        let span = (CAPTION_SIZE_MAX - CAPTION_SIZE_REFERENCE) as f32;
        CAPTION_SIZE_REFERENCE + ((frac - 0.5) * 2.0 * span).round() as u32
    }
}

pub fn caption_size_frac(size: u32) -> f32 {
    let size = size.clamp(CAPTION_SIZE_MIN, CAPTION_SIZE_MAX);
    if size <= CAPTION_SIZE_REFERENCE {
        (size - CAPTION_SIZE_MIN) as f32 / (2.0 * (CAPTION_SIZE_REFERENCE - CAPTION_SIZE_MIN) as f32)
    } else {
        0.5 + (size - CAPTION_SIZE_REFERENCE) as f32 / (2.0 * (CAPTION_SIZE_MAX - CAPTION_SIZE_REFERENCE) as f32)
    }
}

pub fn caption_size_percent(size: u32) -> u32 {
    let size = size.clamp(CAPTION_SIZE_MIN, CAPTION_SIZE_MAX);
    (size as f32 * 100.0 / CAPTION_SIZE_REFERENCE as f32).round() as u32
}
pub const CAPTION_COLORS: &[(u32, &str)] = &[
    (0xFFFFFF, "White"),
    (0xFFFF00, "Yellow"),
    (0x00FF00, "Green"),
    (0x00FFFF, "Cyan"),
    (0x0000FF, "Blue"),
    (0xFF00FF, "Magenta"),
    (0xFF0000, "Red"),
    (0x000000, "Black"),
];
pub const CAPTION_OPACITIES: &[(u32, &str)] = &[(25, "25%"), (50, "50%"), (75, "75%"), (100, "100%")];
pub const CAPTION_EDGES: &[(&str, &str)] = &[("outline-shadow", "Outline and shadow"), ("outline", "Outline"), ("shadow", "Drop shadow"), ("none", "None")];
pub const CAPTION_ALIGNS: &[(&str, &str)] = &[("left", "Left"), ("center", "Center"), ("right", "Right")];

/// The three places of the alignment slider: its left third, middle third and right third.
pub fn caption_align_at(frac: f32) -> &'static str {
    let frac = frac.clamp(0.0, 1.0);
    if frac < 1.0 / 3.0 {
        "left"
    } else if frac > 2.0 / 3.0 {
        "right"
    } else {
        "center"
    }
}

/// Where the slider's knob sits for a saved alignment (unknown values read as the middle).
pub fn caption_align_frac(key: &str) -> f32 {
    match key {
        "left" => 0.0,
        "right" => 1.0,
        _ => 0.5,
    }
}

fn caption_align_x(key: &str) -> (&'static str, Option<u32>) {
    match key {
        "left" => ("left", Some(CAPTION_SIDE_MARGIN)),
        "right" => ("right", Some(CAPTION_SIDE_MARGIN)),
        _ => ("center", None),
    }
}

pub fn caption_font(key: &str) -> &'static str {
    if cfg!(windows) {
        match key {
            "serif" => "Georgia",
            "mono" => "Consolas",
            "casual" => "Comic Sans MS",
            _ => "Segoe UI",
        }
    } else {
        match key {
            "serif" => "DejaVu Serif",
            "mono" => "DejaVu Sans Mono",
            "casual" => "Comic Neue",
            _ => "DejaVu Sans",
        }
    }
}

/// 0xRRGGBB plus an opacity in percent, as mpv's "#AARRGGBB".
pub fn mpv_color(rgb: u32, opacity: u32) -> String {
    let a = (opacity.min(100) * 255 + 50) / 100;
    format!("#{a:02X}{:06X}", rgb & 0xFFFFFF)
}

fn mpv_media_title_option(title: &str) -> String {
    // mpv's %length% quoting takes a byte count and keeps punctuation literal.
    format!("force-media-title=%{}%{title}", title.len())
}

/// Command ordering around the outgoing file's stop for the first load of a video.
/// Paused opens leave the outgoing pause state untouched until after `stop`, then
/// set it before `loadfile` (which also carries `pause=yes`); playing opens clear
/// it before `stop`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PausePlan {
    unpause_before_stop: bool,
    pause_after_stop: bool,
}

impl PausePlan {
    fn for_load(initial_pause: bool) -> Self {
        if initial_pause {
            Self { unpause_before_stop: false, pause_after_stop: true }
        } else {
            Self { unpause_before_stop: true, pause_after_stop: false }
        }
    }
}

/// Start position to retry/recover a prepared load with: preserve the prepared
/// position (including explicit zero) instead of deriving it from a clock that
/// may not have moved yet.
fn retry_start_position(prepared_load: bool, prepared_position: Option<f64>, time: f64, threshold: f64) -> Option<f64> {
    if prepared_load {
        prepared_position
    } else {
        (time > threshold).then_some(time)
    }
}

/// Position a displaced/evicted tab should save. A prepared paused load uses its
/// launch/resume position and stays `None` while unresolved so the route
/// timestamp or ledger policy still decides; ordinary playback keeps its clock.
fn tab_position_for(has_video: bool, prepared_load: bool, prepared_position: Option<f64>, time: f64) -> Option<f64> {
    if !has_video {
        return None;
    }
    if prepared_load {
        prepared_position
    } else {
        Some(time)
    }
}

/// Launch/prepared state derived for a new load (#159). Kept pure so displacement,
/// eviction, metadata-resolution and progress-dormancy policy are regression-testable.
#[derive(Clone, Debug, PartialEq)]
struct LaunchState {
    prepared_load: bool,
    prepared_position: Option<f64>,
    prepared_paused: bool,
    restored_start: Option<f64>,
    restored_replay_at_end: bool,
    restored_launch: bool,
}

impl LaunchState {
    fn for_load(
        start: Option<f64>,
        initial_pause: bool,
        prepared_paused: bool,
        restored: Option<RestoredLaunchPolicy>,
    ) -> Self {
        Self {
            prepared_load: initial_pause,
            prepared_position: if initial_pause { start } else { None },
            prepared_paused: initial_pause && prepared_paused,
            restored_launch: restored.is_some(),
            restored_start: restored.as_ref().and_then(|p| p.restored_start),
            restored_replay_at_end: restored.as_ref().is_some_and(|p| p.replay_at_end),
        }
    }

    #[cfg(test)]
    fn restored_policy(&self) -> Option<RestoredLaunchPolicy> {
        restored_policy_for(self.restored_launch, self.restored_start, self.restored_replay_at_end)
    }
}

fn restored_policy_for(
    restored_launch: bool,
    restored_start: Option<f64>,
    replay_at_end: bool,
) -> Option<RestoredLaunchPolicy> {
    restored_launch.then_some(RestoredLaunchPolicy { restored_start, replay_at_end })
}

/// Effective prepared position for a fresh same-video paused takeover (#159). An
/// explicit takeover timestamp wins; otherwise once the shared engine has
/// resolved its media, inherit its effective position (prepared launch offset or
/// loaded clock) so displacement/return does not lose it. A still-unresolved
/// lookup stays `None` so route timestamp or restored ledger policy decides.
fn reused_paused_position(
    start: Option<f64>,
    media_resolved: bool,
    prepared_load: bool,
    prepared_position: Option<f64>,
    time: f64,
) -> Option<f64> {
    if start.is_some() {
        return start;
    }
    if !media_resolved {
        return None;
    }
    if prepared_load {
        prepared_position.or(Some(time))
    } else {
        Some(time)
    }
}

/// Initializes launch state for a fresh paused page taking over an already-loaded
/// same-video shared engine (#159). It starts with its own dormant prepared state
/// and clears the outgoing tab's inherited EOF/Replay and progress policy.
#[allow(clippy::too_many_arguments)]
fn initialize_reused_paused_page(
    eof: &mut bool,
    prepared_load: &mut bool,
    prepared_position: &mut Option<f64>,
    pending_start: &mut Option<f64>,
    prepared_paused: &mut bool,
    restored_start: &mut Option<f64>,
    restored_replay_at_end: &mut bool,
    restored_launch: &mut bool,
    start: Option<f64>,
) {
    let launch = LaunchState::for_load(start, true, true, None);
    *eof = false;
    *prepared_load = launch.prepared_load;
    *prepared_position = launch.prepared_position;
    *pending_start = start;
    *prepared_paused = launch.prepared_paused;
    *restored_start = launch.restored_start;
    *restored_replay_at_end = launch.restored_replay_at_end;
    *restored_launch = launch.restored_launch;
}

/// An explicit seek supersedes a still-pending restored launch offset and its
/// near-end Replay intent so displacement/eviction cannot resurrect them (#159).
fn supersede_restored_on_seek(
    restored_start: &mut Option<f64>,
    restored_replay_at_end: &mut bool,
    restored_launch: &mut bool,
) {
    *restored_start = None;
    *restored_replay_at_end = false;
    *restored_launch = false;
}

/// Whether a progress save may write history/ledger data. Unplayed prepared pages
/// stay dormant until explicit Play, while an ordinary already-played paused tab
/// reloaded after displacement/eviction must persist paused seeks (including zero).
fn progress_write_allowed(
    prepared_paused: bool,
    time: f64,
    force: bool,
    playback_ready: bool,
    last_progress_save: f64,
    eof: bool,
    prepared_load: bool,
) -> bool {
    if prepared_paused {
        return false;
    }
    time > 0.0 || (force && (playback_ready || last_progress_save > 0.0 || eof || prepared_load))
}

/// Whether remote playback reporting may emit a pause or seek update. An unplayed
/// prepared paused page stays dormant even if a stale report is attached (#159).
fn report_update_allowed(prepared_paused: bool, report_started: bool) -> bool {
    report_started && !prepared_paused
}

/// How a fresh same-video paused takeover retires the outgoing tab's remote
/// playback reporter (#159).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReusedReportRetirement {
    /// The outgoing tab had already started reporting: finish it with a final ping.
    FinalPing,
    /// The outgoing report never started: drop it silently.
    DropDormant,
}

fn reused_report_retirement(outgoing_started: bool) -> ReusedReportRetirement {
    if outgoing_started {
        ReusedReportRetirement::FinalPing
    } else {
        ReusedReportRetirement::DropDormant
    }
}

const UNAVAILABLE_SKIP_DELAY: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WatchQueueOpen {
    Route,
    FollowPlayer,
    PlaylistPlay,
}

struct WatchLaunch {
    page: EntityId,
    video: String,
    playlist: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UnavailableSkip {
    /// The failed load (stream lookup) identity.
    serial: u64,
    /// The queue generation binding the failed entry; replacing the queue
    /// invalidates the continuation, while appending or moving entries does not.
    /// While `awaiting_queue` is true this is the generation observed at failure,
    /// rejecting unrelated queue replacement before the playlist response binds.
    queue_serial: u64,
    /// The failed queue entry's video identity.
    entry: String,
    /// The stream lookup failed before this load's playlist response initialized
    /// its queue position. That own response may establish the association once.
    awaiting_queue: bool,
}

/// Tracks an unavailable playlist entry's delayed queue continuation (#159).
/// An unplayed prepared paused page holds the continuation until explicit Play,
/// so nothing advances or even schedules a timer prematurely.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct UnavailableSkipState {
    pending: Option<UnavailableSkip>,
    // The failed media can outlive a logical watch launch in shared-player mode.
    failed: bool,
    launch: u64,
}

impl UnavailableSkipState {
    /// Records the unavailable entry. Returns a continuation to schedule now
    /// when playback intent already exists, or `None` when the prepared pause
    /// keeps it pending for explicit Play or the failed load still awaits its
    /// own playlist response to establish the queue association.
    fn on_unavailable(&mut self, skip: Option<UnavailableSkip>, prepared_paused: bool) -> Option<UnavailableSkip> {
        self.pending = None;
        let skip = skip?;
        if prepared_paused || skip.awaiting_queue {
            self.pending = Some(skip);
            None
        } else {
            Some(skip)
        }
    }

    /// Establishes the queue association for a failure recorded before queue
    /// initialization, accepting only this load's own playlist response when the
    /// load, failed entry and pre-response queue generation still match (#159).
    /// Returns the bound continuation when playback intent already exists, or
    /// leaves it pending for explicit Play; stale identities are invalidated.
    #[allow(clippy::too_many_arguments)]
    fn on_playlist_queue(
        &mut self,
        load_serial: u64,
        queue_serial_before: u64,
        queue_serial_after: u64,
        entry: &str,
        current_video: Option<&str>,
        queue_entry: Option<&str>,
        prepared_paused: bool,
    ) -> Option<UnavailableSkip> {
        let skip = self.pending.as_mut()?;
        if !skip.awaiting_queue {
            return None;
        }
        let bound = skip.serial == load_serial
            && skip.queue_serial == queue_serial_before
            && skip.entry == entry
            && current_video == Some(entry)
            && queue_entry == Some(entry);
        if !bound {
            self.pending = None;
            return None;
        }
        skip.queue_serial = queue_serial_after;
        skip.awaiting_queue = false;
        if prepared_paused { None } else { self.pending.take() }
    }

    /// Releases the retained continuation on explicit Play so the delayed timer
    /// is scheduled exactly once. An unbound failure stays retained until its
    /// own playlist response can establish the queue association.
    fn on_explicit_play(&mut self) -> Option<UnavailableSkip> {
        if self.pending.as_ref().is_some_and(|skip| skip.awaiting_queue) {
            return None;
        }
        self.pending.take()
    }

    fn clear(&mut self) {
        self.pending = None;
        self.failed = false;
    }

    #[cfg(test)]
    fn pending(&self) -> Option<&UnavailableSkip> {
        self.pending.as_ref()
    }
}

/// Consumes a prepared-pause release on explicit Play, returning ownership of any
/// retained unavailable-entry continuation to the scheduler callback. Shared by
/// the real player and the regression test so scheduling cannot be bypassed.
fn release_unavailable_on_play(
    state: &mut UnavailableSkipState,
    prepared_paused: &mut bool,
    schedule: impl FnOnce(Duration, UnavailableSkip),
) -> bool {
    if !*prepared_paused {
        return false;
    }
    *prepared_paused = false;
    match state.on_explicit_play() {
        Some(skip) => {
            schedule(UNAVAILABLE_SKIP_DELAY, skip);
            true
        }
        None => false,
    }
}

/// Resolves the live queue position of the failed entry for a pending
/// unavailable-video continuation. The continuation is invalidated if the load,
/// queue generation or queue entry has been replaced, or if the prepared pause
/// has not yet been released (#159).
#[allow(clippy::too_many_arguments)]
fn unavailable_skip_position(
    load_serial: u64,
    queue_serial: u64,
    current_video: Option<&str>,
    queue: &[VideoItem],
    queue_pos: Option<usize>,
    skip: &UnavailableSkip,
    has_error: bool,
    prepared_paused: bool,
) -> Option<usize> {
    if load_serial != skip.serial
        || skip.awaiting_queue
        || queue_serial != skip.queue_serial
        || !has_error
        || prepared_paused
        || current_video != Some(skip.entry.as_str())
    {
        return None;
    }
    let pos = queue_pos?;
    (queue.get(pos).is_some_and(|v| v.id == skip.entry)).then_some(pos)
}

/// The queue index to play next for a delayed unavailable-entry continuation,
/// or `None` when the continuation is stale or the failed entry has no successor
/// in the live queue yet (#159).
#[allow(clippy::too_many_arguments)]
fn unavailable_skip_successor(
    load_serial: u64,
    queue_serial: u64,
    current_video: Option<&str>,
    queue: &[VideoItem],
    queue_pos: Option<usize>,
    skip: &UnavailableSkip,
    has_error: bool,
    prepared_paused: bool,
) -> Option<usize> {
    let pos = unavailable_skip_position(
        load_serial,
        queue_serial,
        current_video,
        queue,
        queue_pos,
        skip,
        has_error,
        prepared_paused,
    )?;
    let next = pos + 1;
    (next < queue.len()).then_some(next)
}

/// Options passed to mpv's `loadfile`. `paused` is the initial pause state of
/// this load, including paused tab returns, so a paused load never starts playing.
fn loadfile_options(
    speed: f64,
    recovering_picture: bool,
    hls_only: bool,
    is_live: bool,
    start: Option<f64>,
    paused: bool,
    title: Option<&str>,
) -> Vec<String> {
    let mut opts = vec![format!("speed={speed}")];
    if recovering_picture {
        opts.push("hwdec=no".into());
    } else if hls_only && !is_live {
        // The proxy already selects one HLS rendition. Limit how much of its
        // opening segments libavformat reads before it can start or resume.
        opts.push("demuxer-lavf-analyzeduration=0.8".into());
    }
    // Bound network readahead so previously buffered ranges survive a seek,
    // while keeping a steady live buffer and reconnect resilience (#442).
    if is_live {
        opts.push("cache-secs=30".into());
        opts.push("demuxer-lavf-o=reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_delay_max=5".into());
    } else {
        opts.push("cache-secs=40".into());
    }
    if let Some(t) = start.filter(|t| *t > 0.0) {
        opts.push(format!("start={t}"));
    }
    opts.push(if paused { "pause=yes".into() } else { "pause=no".into() });
    if let Some(title) = title {
        opts.push(mpv_media_title_option(title));
    }
    opts
}

fn premature_eof(position: f64, duration: f64) -> bool {
    // libmpv can report EOF for truncated streams. Allow for the last frame's timestamp.
    position.is_finite()
        && position >= 0.0
        && duration.is_finite()
        && duration > 0.0
        && duration - position > (duration * 0.02).clamp(1.0, 2.0)
}

/// Formats the quality menu can offer: adaptive video when the response has
/// it, otherwise the muxed ones (yt-dlp or a response with no video-only
/// tracks). Mixed lists stay on the adaptive formats, which is what playback
/// picks whenever they exist.
fn quality_formats(info: &StreamInfo) -> &[StreamFormat] {
    if info.video.is_empty() { &info.muxed } else { &info.video }
}

/// One (class, highest frame rate) entry per resolution, best first.
fn quality_options(info: &StreamInfo) -> Vec<(u32, f64)> {
    let mut options: Vec<(u32, f64)> = Vec::new();
    for f in quality_formats(info).iter().filter(|f| f.height > 0) {
        let class = streams::fmt_class(f);
        match options.iter_mut().find(|(q, _)| *q == class) {
            Some((_, fps)) => *fps = fps.max(f.fps as f64),
            None => options.push((class, f.fps as f64)),
        }
    }
    options.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    options
}

#[cfg(test)]
mod quality_options_tests {
    use super::{quality_formats, quality_options};
    use crate::api::types::{StreamFormat, StreamInfo};

    fn fmt(height: u32, fps: u32) -> StreamFormat {
        StreamFormat { height, width: height * 16 / 9, fps, ..Default::default() }
    }

    #[test]
    fn adaptive_formats_fill_the_menu_and_win_over_muxed() {
        let info = StreamInfo {
            video: vec![fmt(1080, 60), fmt(720, 30), fmt(1080, 30)],
            muxed: vec![fmt(360, 30)],
            ..Default::default()
        };
        assert_eq!(quality_formats(&info).len(), 3);
        assert_eq!(quality_formats(&info)[0].height, 1080);
        assert_eq!(quality_options(&info), vec![(1080, 60.0), (720, 30.0)]);
    }

    #[test]
    fn muxed_formats_fill_the_menu_without_adaptive_video() {
        let info = StreamInfo { muxed: vec![fmt(720, 30), fmt(1080, 60), fmt(1080, 30)], ..Default::default() };
        assert_eq!(quality_formats(&info).len(), 3);
        assert_eq!(quality_formats(&info)[0].height, 720);
        assert_eq!(quality_options(&info), vec![(1080, 60.0), (720, 30.0)]);
    }

    #[test]
    fn an_empty_response_offers_nothing() {
        assert!(quality_options(&StreamInfo::default()).is_empty());
    }
}

#[cfg(test)]
mod ab_repeat_tests {
    #[::core::prelude::v1::test]
    fn clamps_points_to_the_video() {
        assert_eq!(super::clamp_ab_point(-1.0, 60.0), 0.0);
        assert_eq!(super::clamp_ab_point(75.0, 60.0), 60.0);
        assert_eq!(super::clamp_ab_point(12.0, 0.0), 12.0);
        assert_eq!(super::clamp_ab_point(-2.0, 0.0), 0.0);
    }

    #[::core::prelude::v1::test]
    fn needs_both_points_and_a_usable_section() {
        assert_eq!(super::ab_range(None, Some(4.0)), None);
        assert_eq!(super::ab_range(Some(2.0), None), None);
        assert_eq!(super::ab_range(Some(2.0), Some(2.2)), None);
        assert_eq!(super::ab_range(Some(2.0), Some(1.0)), None);
        assert_eq!(super::ab_range(Some(2.0), Some(2.5)), Some((2.0, 2.5)));
    }
}

fn rotation_for_video(current_id: Option<&str>, next_id: &str, rotation: u16) -> u16 {
    if current_id == Some(next_id) { rotation } else { 0 }
}

/// mpv `vf` chain for per-video rotation.
///
/// Stream Tube renders through libmpv's software render API (`"sw"`), whose
/// `libswscale` path does not apply VO-level `video-rotate`. Rotating in `vf`
/// transforms the decoded frame before rendering, updates `dwidth`/`dheight`
/// for aspect layout, and keeps subtitles upright.
fn rotation_filter(degrees: u16) -> &'static str {
    match degrees % 360 {
        90 => "transpose=1",
        180 => "hflip,vflip",
        270 => "transpose=2",
        _ => "",
    }
}

#[cfg(test)]
mod rotation_tests {
    use super::{rotation_filter, rotation_for_video};

    #[test]
    fn rotation_belongs_to_the_current_video() {
        assert_eq!(rotation_for_video(Some("a"), "a", 270), 270);
        assert_eq!(rotation_for_video(Some("a"), "b", 270), 0);
        assert_eq!(rotation_for_video(None, "b", 270), 0);
    }

    #[test]
    fn rotation_maps_to_mpv_video_filters() {
        assert_eq!(rotation_filter(0), "");
        assert_eq!(rotation_filter(90), "transpose=1");
        assert_eq!(rotation_filter(180), "hflip,vflip");
        assert_eq!(rotation_filter(270), "transpose=2");
        assert_eq!(rotation_filter(360), "");
    }
}

#[cfg(test)]
mod playback_end_tests {
    #[::core::prelude::v1::test]
    fn distinguishes_truncated_playback_from_a_normal_end() {
        assert!(super::premature_eof(3.76, 12.0));
        assert!(!super::premature_eof(11.96, 12.0));
        assert!(!super::premature_eof(0.0, 0.0));
        assert!(!super::premature_eof(0.0, 0.3));
    }
}

#[cfg(test)]
mod media_title_tests {
    #[::core::prelude::v1::test]
    fn quotes_title_using_utf8_byte_length() {
        assert_eq!(
            super::mpv_media_title_option("[É], 日本語"),
            "force-media-title=%15%[É], 日本語"
        );
    }
}

#[cfg(test)]
mod loadfile_option_tests {
    use super::{PausePlan, loadfile_options, retry_start_position, tab_position_for};

    #[::core::prelude::v1::test]
    fn paused_first_load_passes_pause_yes_and_playing_load_passes_pause_no() {
        let paused = loadfile_options(1.0, false, false, false, Some(0.0), true, Some("Title"));
        assert!(paused.iter().any(|o| o == "pause=yes"), "{paused:?}");
        assert!(!paused.iter().any(|o| o == "pause=no"), "{paused:?}");
        assert!(paused.iter().any(|o| o == "speed=1"), "{paused:?}");
        // explicit raw zero is not emitted as a start option, but pause stays in the load itself
        assert!(!paused.iter().any(|o| o.starts_with("start=")), "{paused:?}");
        assert!(paused.iter().any(|o| o == "force-media-title=%5%Title"), "{paused:?}");

        let playing = loadfile_options(1.0, false, false, false, Some(12.5), false, None);
        assert!(playing.iter().any(|o| o == "pause=no"), "{playing:?}");
        assert!(playing.iter().any(|o| o == "start=12.5"), "{playing:?}");
        assert!(!playing.iter().any(|o| o == "pause=yes"), "{playing:?}");
    }

    #[::core::prelude::v1::test]
    fn command_order_keeps_paused_loads_paused_and_playing_loads_unpaused() {
        let paused = PausePlan::for_load(true);
        assert!(!paused.unpause_before_stop, "paused open must not unpause the outgoing file first");
        assert!(paused.pause_after_stop, "paused pause flag is set after stop and before loadfile");

        let playing = PausePlan::for_load(false);
        assert!(playing.unpause_before_stop);
        assert!(!playing.pause_after_stop);
    }

    #[::core::prelude::v1::test]
    fn retry_preserves_prepared_pause_and_position() {
        // While a paused prepare is still loading/retrying, the start position is
        // the chosen resume/deep-link position, including explicit zero.
        let retry = retry_start_position(true, Some(42.0), 0.0, 1.0);
        assert_eq!(retry, Some(42.0));
        assert_eq!(retry_start_position(true, Some(0.0), 0.0, 1.0), Some(0.0));
        assert_eq!(retry_start_position(true, None, 30.0, 1.0), None);
        // Ordinary playback keeps the existing threshold behavior.
        assert_eq!(retry_start_position(false, Some(99.0), 12.5, 1.0), Some(12.5));
        assert_eq!(retry_start_position(false, None, 0.5, 1.0), None);
        // The loadfile retry itself carries pause=yes and the preserved start.
        let opts = loadfile_options(1.0, false, false, false, retry, true, None);
        assert!(opts.iter().any(|o| o == "pause=yes"), "{opts:?}");
        assert!(opts.iter().any(|o| o == "start=42"), "{opts:?}");
        // An explicit Play pressed while loading clears self.paused, so the same
        // retry path passes pause=no once the viewer asks for playback.
        let playing = loadfile_options(1.0, false, false, false, retry, false, None);
        assert!(playing.iter().any(|o| o == "pause=no"), "{playing:?}");
    }

    #[::core::prelude::v1::test]
    fn displaced_tab_positions_keep_prepared_zero_and_unresolved_policy() {
        assert_eq!(tab_position_for(false, true, Some(10.0), 0.0), None);
        // Prepared page still resolving ordinary resume: leave the route/ledger policy.
        assert_eq!(tab_position_for(true, true, None, 0.0), None);
        // Prepared page with explicit zero/deep-link keeps that raw value.
        assert_eq!(tab_position_for(true, true, Some(0.0), 0.0), Some(0.0));
        assert_eq!(tab_position_for(true, true, Some(37.5), 0.0), Some(37.5));
        // Ordinary playback keeps its historical raw clock including zero.
        assert_eq!(tab_position_for(true, false, None, 0.0), Some(0.0));
    }
}

#[cfg(test)]
mod caption_tests {
    use crate::api::types::{CaptionTrack, StreamInfo};

    #[::core::prelude::v1::test]
    fn colors() {
        assert_eq!(super::mpv_color(0xFFFF00, 100), "#FFFFFF00");
        assert_eq!(super::mpv_color(0x000000, 75), "#BF000000");
        assert_eq!(super::mpv_color(0x123456, 0), "#00123456");
    }

    #[::core::prelude::v1::test]
    fn original_uses_stream_language_and_prefers_manual() {
        let info = StreamInfo {
            original_language: Some("ja".into()),
            captions: vec![
                CaptionTrack { lang: "en".into(), name: "English".into(), auto: false, ..Default::default() },
                CaptionTrack { lang: "ja".into(), name: "Japanese (auto-generated)".into(), auto: true, ..Default::default() },
                CaptionTrack { lang: "ja".into(), name: "Japanese".into(), auto: false, ..Default::default() },
            ],
            ..Default::default()
        };
        assert_eq!(super::pick_caption(&info, "original"), Some(2));
    }

    #[::core::prelude::v1::test]
    fn original_prefers_spoken_over_music_asr() {
        // Turkish video where background English song caused English ASR
        let info = StreamInfo {
            title: "Ev Genci Nedir? Gençler Neden Çalışmıyor?".into(),
            description: "Bu bölümde yeni neslin sorunlarını konuşuyoruz. https://instagram.com/test".into(),
            captions: vec![
                CaptionTrack { lang: "en".into(), name: "English (auto-generated)".into(), auto: true, ..Default::default() },
                CaptionTrack { lang: "tr".into(), name: "Turkish".into(), auto: false, ..Default::default() },
            ],
            ..Default::default()
        };
        assert_eq!(super::pick_caption(&info, "original"), Some(1));

        // English video with Turkish fan translation still picks English ASR
        let en_info = StreamInfo {
            title: "How Rockets Work and Why They Don't Fall".into(),
            description: "In this video we explain how orbital mechanics work for beginners.".into(),
            captions: vec![
                CaptionTrack { lang: "en".into(), name: "English (auto-generated)".into(), auto: true, ..Default::default() },
                CaptionTrack { lang: "tr".into(), name: "Turkish".into(), auto: false, ..Default::default() },
            ],
            ..Default::default()
        };
        assert_eq!(super::pick_caption(&en_info, "original"), Some(0));
    }
}

fn clamp_seek(t: f64, duration: f64) -> f64 {
    if duration > 0.0 {
        t.clamp(0.0, (duration - 0.1).max(0.0))
    } else {
        t.max(0.0)
    }
}

/// Initial resume offset for a resolved metadata callback. Uses the engine's
/// latest launch start (updated by a same-video paused takeover or explicit
/// prepared seek) rather than a value captured when an outgoing tab started the
/// lookup (#159).
fn metadata_initial_resume(live: bool, pending_start: Option<f64>, stored_resume: Option<f64>) -> Option<f64> {
    if live {
        None
    } else {
        pending_start.or(stored_resume)
    }
}

/// Applies resolved stream metadata to a load's restored/prepared launch state.
/// A live stream discards restored policy; a pending raw restored offset is
/// clamped against the real duration (possibly becoming held Replay); otherwise
/// the ordinary resume computed from the route/history stays in effect.
fn resolve_metadata_resume(
    live: bool,
    initial_resume: Option<f64>,
    resolved_duration: f64,
    restored_start: &mut Option<f64>,
    restored_replay_at_end: &mut bool,
    restored_launch: &mut bool,
) -> Option<f64> {
    if live {
        *restored_start = None;
        *restored_replay_at_end = false;
        *restored_launch = false;
        return None;
    }
    if let Some(raw_start) = *restored_start {
        let (clamped, replay) = resolve_restored_start(Some(raw_start), resolved_duration, *restored_replay_at_end);
        // Keep the raw offset pending while the resolved duration is unusable so
        // displacement/eviction before metadata resolves can still clamp it later.
        if resolved_duration.is_finite() && resolved_duration > 0.0 {
            *restored_start = None;
            *restored_replay_at_end = replay;
        }
        return clamped;
    }
    initial_resume
}

/// Re-evaluates a restored launch offset against the real resolved duration.
/// Missing/zero duration preserves the originally requested offset/replay flag;
/// a known short duration clamps stale-long offsets to the end and reports Replay.
fn resolve_restored_start(raw_start: Option<f64>, resolved_duration: f64, replay_at_end: bool) -> (Option<f64>, bool) {
    let Some(raw) = raw_start else { return (None, replay_at_end) };
    if !resolved_duration.is_finite() || resolved_duration <= 0.0 {
        return (Some(raw), replay_at_end);
    }
    let position = crate::session::LocalPosition { seconds: raw, duration: None, updated_at: 0 };
    match crate::session::restore_action(Some(position), Some(resolved_duration), false) {
        crate::session::RestoreAction::Start => (Some(0.0), false),
        crate::session::RestoreAction::Seek(t) => (Some(t), false),
        crate::session::RestoreAction::ReplayAtEnd(t) => (Some(t), true),
    }
}

/// Shortest section A-B repeat accepts: a shorter one would retrigger the seek
/// constantly and sound like a stutter.
const AB_MIN_LEN: f64 = 0.5;

/// Keeps an A-B point inside the video, or at a non-negative time while the
/// duration isn't known yet (live streams and the first moments of a load).
fn clamp_ab_point(t: f64, duration: f64) -> f64 {
    if duration > 0.0 {
        t.clamp(0.0, duration)
    } else {
        t.max(0.0)
    }
}

fn ab_range(a: Option<f64>, b: Option<f64>) -> Option<(f64, f64)> {
    match (a, b) {
        (Some(a), Some(b)) if b - a >= AB_MIN_LEN => Some((a, b)),
        _ => None,
    }
}

/// Where a chapter jump from `now` lands: the next chapter's start (`dir` > 0), or
/// the previous chapter's start (in the first chapter, its own start).
fn chapter_target(starts: &[f64], now: f64, dir: i32) -> Option<f64> {
    let now = now + 0.01;
    if dir > 0 {
        return starts.iter().copied().find(|&s| s > now);
    }
    let cur = starts.iter().rposition(|&s| s <= now)?;
    Some(starts[cur.saturating_sub(1)])
}

#[cfg(test)]
mod chapter_tests {
    use super::chapter_target;

    #[::core::prelude::v1::test]
    fn jumps() {
        let c = [0.0, 60.0, 120.0];
        assert_eq!(chapter_target(&c, 30.0, 1), Some(60.0));
        assert_eq!(chapter_target(&c, 60.0, 1), Some(120.0));
        assert_eq!(chapter_target(&c, 130.0, 1), None);
        assert_eq!(chapter_target(&c, 90.0, -1), Some(0.0));
        assert_eq!(chapter_target(&c, 60.0, -1), Some(0.0));
        assert_eq!(chapter_target(&c, 10.0, -1), Some(0.0));
        assert_eq!(chapter_target(&[], 10.0, 1), None);
    }
}

#[cfg(test)]
mod seek_tests {
    use super::clamp_seek;

    #[::core::prelude::v1::test]
    fn stays_inside_the_video_and_does_not_panic_when_it_is_very_short() {
        assert_eq!(clamp_seek(30.0, 120.0), 30.0);
        assert_eq!(clamp_seek(120.0, 120.0), 119.9);
        assert_eq!(clamp_seek(-1.0, 120.0), 0.0);
        assert_eq!(clamp_seek(5.0, 0.0), 5.0);
        assert_eq!(clamp_seek(0.05, 0.05), 0.0);
        assert_eq!(clamp_seek(0.1, 0.1), 0.0);
    }
}

/// Appends unseen playlist videos to the queue. When `shuffle` is set, the
/// upcoming tail after the playing video is shuffled so newly loaded pages are
/// mixed into playback without moving the current or already-played tracks.
fn extend_queue(
    queue: &mut Vec<VideoItem>,
    pos: Option<usize>,
    incoming: Vec<VideoItem>,
    shuffle: bool,
    rng: &mut impl rand::Rng,
) -> usize {
    let added = crate::api::innertube::append_unique_videos(queue, incoming);
    if added > 0 && shuffle {
        use rand::seq::SliceRandom;
        let after = pos.map_or(0, |i| i + 1).min(queue.len());
        queue[after..].shuffle(rng);
    }
    added
}

/// Removes watched videos while keeping the playing one, and returns its new index.
/// Works on IDs, so it also cleans up a shuffled queue where watched videos are scattered.
fn retain_unwatched(queue: &mut Vec<VideoItem>, pos: Option<usize>, watched: &HashSet<String>) -> Option<usize> {
    let current = pos.and_then(|i| queue.get(i)).map(|v| v.id.clone());
    queue.retain(|v| current.as_deref() == Some(v.id.as_str()) || !watched.contains(&v.id));
    current.and_then(|id| queue.iter().position(|v| v.id == id))
}

#[cfg(test)]
mod queue_watched_tests {
    use super::*;

    fn vids(ids: &[&str]) -> Vec<VideoItem> {
        ids.iter().map(|id| VideoItem { id: (*id).to_string(), ..Default::default() }).collect()
    }

    fn watched(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    #[::core::prelude::v1::test]
    fn removes_watched_videos_and_moves_the_position() {
        let mut q = vids(&["a", "b", "c", "d"]);
        assert_eq!(retain_unwatched(&mut q, Some(2), &watched(&["a", "c"])), Some(1));
        assert_eq!(q.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["b", "c", "d"]);
    }

    #[::core::prelude::v1::test]
    fn removes_scattered_watched_videos_after_shuffle() {
        let mut q = vids(&["a", "b", "c", "d", "e"]);
        assert_eq!(retain_unwatched(&mut q, Some(3), &watched(&["b", "e"])), Some(2));
        assert_eq!(q.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["a", "c", "d"]);
    }

    #[::core::prelude::v1::test]
    fn keeps_the_playing_video_even_when_it_is_watched() {
        let mut q = vids(&["a", "b", "c"]);
        assert_eq!(retain_unwatched(&mut q, Some(1), &watched(&["b"])), Some(1));
        assert_eq!(q.len(), 3);
        let mut q = vids(&["a", "b", "c"]);
        assert_eq!(retain_unwatched(&mut q, Some(1), &watched(&["a", "b", "c"])), Some(0));
        assert_eq!(q.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["b"]);
    }

    #[::core::prelude::v1::test]
    fn without_a_current_video_only_unwatched_items_stay() {
        let mut q = vids(&["a", "b", "c"]);
        assert_eq!(retain_unwatched(&mut q, None, &watched(&["a", "c"])), None);
        assert_eq!(q.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(), ["b"]);
    }
}

#[cfg(test)]
mod queue_extend_tests {
    use super::*;

    fn vids(range: std::ops::Range<u32>) -> Vec<VideoItem> {
        range.map(|i| VideoItem { id: format!("v{i}"), ..Default::default() }).collect()
    }

    #[::core::prelude::v1::test]
    fn extends_in_order_past_200_and_deduplicates() {
        let mut q = vids(0..100);
        let mut rng = rand::rng();
        assert_eq!(extend_queue(&mut q, Some(0), vids(90..200), false, &mut rng), 100);
        assert_eq!(extend_queue(&mut q, Some(50), vids(200..320), false, &mut rng), 120);
        assert_eq!(q.len(), 320);
        assert_eq!(q[199].id, "v199");
        assert_eq!(q[200].id, "v200");
        assert_eq!(q[319].id, "v319");
    }

    #[::core::prelude::v1::test]
    fn shuffled_extension_keeps_played_prefix_and_includes_all_new_items() {
        let mut q = vids(0..100);
        let mut rng = rand::rng();
        let added = extend_queue(&mut q, Some(2), vids(100..250), true, &mut rng);
        assert_eq!(added, 150);
        assert_eq!(q.len(), 250);
        // current track and already-played prefix stay fixed
        assert_eq!((q[0].id.as_str(), q[1].id.as_str(), q[2].id.as_str()), ("v0", "v1", "v2"));
        let unique: std::collections::HashSet<&str> = q.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(unique.len(), 250);
    }
}

#[cfg(test)]
mod caption_size_tests {
    use super::{CAPTION_SIZE_MAX, CAPTION_SIZE_MIN, caption_size_at, caption_size_frac, caption_size_percent};

    #[test]
    fn the_ends_of_the_slider_are_the_limits() {
        assert_eq!(caption_size_at(0.0), CAPTION_SIZE_MIN);
        assert_eq!(caption_size_at(1.0), CAPTION_SIZE_MAX);
        assert_eq!(caption_size_at(-3.0), CAPTION_SIZE_MIN);
        assert_eq!(caption_size_at(7.0), CAPTION_SIZE_MAX);
    }

    #[test]
    fn the_smallest_size_is_a_quarter_below_the_old_small() {
        assert!((CAPTION_SIZE_MIN as f32 - 30.0 * 0.75).abs() <= 0.5);
        assert_eq!(CAPTION_SIZE_MAX, 64);
    }

    #[test]
    fn every_size_survives_a_round_trip() {
        for size in CAPTION_SIZE_MIN..=CAPTION_SIZE_MAX {
            assert_eq!(caption_size_at(caption_size_frac(size)), size);
        }
    }

    #[test]
    fn the_old_presets_stay_inside_the_range() {
        for size in [30, 40, 52, 64] {
            assert_eq!(caption_size_at(caption_size_frac(size)), size);
        }
    }

    #[test]
    fn saved_sizes_outside_the_range_are_clamped() {
        assert_eq!(caption_size_frac(5), 0.0);
        assert_eq!(caption_size_frac(500), 1.0);
    }

    #[test]
    fn the_default_size_reads_as_a_hundred_percent() {
        assert_eq!(caption_size_percent(40), 100);
        assert_eq!(caption_size_percent(CAPTION_SIZE_MAX), 160);
    }
}

#[cfg(test)]
mod caption_align_tests {
    use super::{CAPTION_ALIGNS, CAPTION_SIDE_MARGIN, caption_align_at, caption_align_frac, caption_align_x};
    use crate::store::Settings;

    #[test]
    fn the_sides_get_a_margin_and_the_middle_keeps_the_default() {
        assert_eq!(caption_align_x("left"), ("left", Some(CAPTION_SIDE_MARGIN)));
        assert_eq!(caption_align_x("right"), ("right", Some(CAPTION_SIDE_MARGIN)));
        assert_eq!(caption_align_x("center"), ("center", None));
    }

    #[test]
    fn unknown_values_fall_back_to_the_middle() {
        assert_eq!(caption_align_x(""), ("center", None));
        assert_eq!(caption_align_x("top"), ("center", None));
    }

    #[test]
    fn every_listed_position_maps_to_itself() {
        for (key, _) in CAPTION_ALIGNS {
            assert_eq!(caption_align_x(key).0, *key);
        }
    }

    #[test]
    fn the_slider_has_three_equal_places() {
        assert_eq!(caption_align_at(0.0), "left");
        assert_eq!(caption_align_at(0.3), "left");
        assert_eq!(caption_align_at(0.5), "center");
        assert_eq!(caption_align_at(0.7), "right");
        assert_eq!(caption_align_at(1.0), "right");
        assert_eq!(caption_align_at(-2.0), "left");
        assert_eq!(caption_align_at(9.0), "right");
    }

    #[test]
    fn the_knob_snaps_to_the_place_it_is_in() {
        for (key, _) in CAPTION_ALIGNS {
            assert_eq!(caption_align_at(caption_align_frac(key)), *key);
        }
        assert_eq!(caption_align_frac("top"), 0.5);
    }

    #[test]
    fn captions_start_centered_and_old_settings_files_read_as_centered() {
        assert_eq!(Settings::default().caption_align, "center");
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.caption_align, "center");
    }
}

#[cfg(test)]
mod queue_and_caption_tests {
    use super::{caption_pref, shuffle_from};

    #[test]
    fn shuffling_leaves_every_other_video_ahead_of_the_playing_one() {
        for playing in 0..6 {
            let mut q: Vec<u32> = (0..6).collect();
            assert_eq!(shuffle_from(&mut q, Some(playing)), Some(0));
            assert_eq!(q[0] as usize, playing);
            q.sort();
            assert_eq!(q, (0..6).collect::<Vec<_>>());
        }
        assert_eq!(shuffle_from(&mut Vec::<u32>::new(), Some(3)), None);
        assert_eq!(shuffle_from(&mut [1, 2], None), None);
    }

    #[test]
    fn a_chosen_caption_track_keeps_its_region() {
        assert_eq!(caption_pref("zh-TW"), "zh-TW");
        assert_eq!(caption_pref("zh-Hant"), "zh-TW");
        assert_eq!(caption_pref("pt-pt"), "pt-PT");
        assert_eq!(caption_pref("en-orig"), "en");
        assert_eq!(caption_pref("en-nP7-2PuUl7o"), "en");
        assert_eq!(caption_pref("pt-BR"), "pt");
    }
}

#[cfg(test)]
mod paused_page_restore_tests {
    use super::{
        LaunchState, RestoredLaunchPolicy, ReusedReportRetirement, UNAVAILABLE_SKIP_DELAY,
        UnavailableSkip, UnavailableSkipState, initialize_reused_paused_page,
        metadata_initial_resume, progress_write_allowed, release_unavailable_on_play,
        report_update_allowed, resolve_metadata_resume, reused_paused_position,
        reused_report_retirement, supersede_restored_on_seek, tab_position_for,
        unavailable_skip_position, unavailable_skip_successor,
    };
    use crate::api::types::VideoItem;

    #[test]
    fn near_end_restored_paused_policy_survives_reactivation_and_blocks_autoplay_advance() {
        // Restored near-end paused page prepared its Replay hold and raw policy.
        let initial = LaunchState::for_load(
            Some(30.0),
            true,
            true,
            Some(RestoredLaunchPolicy { restored_start: Some(30.0), replay_at_end: true }),
        );
        assert!(initial.prepared_paused);
        assert!(initial.restored_replay_at_end);
        let carried = initial.restored_policy().expect("restored launch policy is captured");
        assert_eq!(carried, RestoredLaunchPolicy { restored_start: Some(30.0), replay_at_end: true });

        // Switching away/eviction and returning restores through the saved policy,
        // preserving the prepared position and held-Replay flag instead of play_paused.
        let returned = LaunchState::for_load(Some(30.0), true, true, Some(carried));
        assert_eq!(returned.prepared_position, Some(30.0));
        assert!(returned.restored_replay_at_end);
        assert!(returned.prepared_paused);

        // Explicit Play releases the prepared-pause dormancy but the restored
        // near-end Replay policy must still hold instead of auto-advancing to Up next.
        let mut after_play = returned.clone();
        after_play.prepared_paused = false;
        assert!(
            after_play.restored_replay_at_end,
            "autoplay-next must not advance a restored near-end page held for Replay"
        );
    }

    #[test]
    fn stale_long_restored_offset_is_reclamped_after_displacement_and_metadata_resolution() {
        // Ledger row has no duration, so the restored paused page launches at raw 123s.
        let initial = LaunchState::for_load(
            Some(123.0),
            true,
            true,
            Some(RestoredLaunchPolicy { restored_start: Some(123.0), replay_at_end: false }),
        );
        assert_eq!(initial.prepared_position, Some(123.0));
        let carried = initial.restored_policy().unwrap();

        // Displaced before metadata resolves, then returned with the carried policy.
        let mut returned = LaunchState::for_load(Some(123.0), true, true, Some(carried));
        let mut restored_start = returned.restored_start;
        let mut replay_at_end = returned.restored_replay_at_end;
        let mut restored_launch = returned.restored_launch;
        let resume = resolve_metadata_resume(
            false,
            Some(123.0),
            30.0,
            &mut restored_start,
            &mut replay_at_end,
            &mut restored_launch,
        );
        assert_eq!(resume, Some(30.0), "stale-long offset clamps to the real duration");
        assert_eq!((restored_start, replay_at_end), (None, true), "clamped end becomes held Replay");
        returned.prepared_position = Some(resume.unwrap().max(0.0));
        returned.restored_start = restored_start;
        returned.restored_replay_at_end = replay_at_end;
        returned.restored_launch = restored_launch;
        assert_eq!(returned.prepared_position, Some(30.0));
        assert_eq!(
            returned.restored_policy(),
            Some(RestoredLaunchPolicy { restored_start: None, replay_at_end: true })
        );
    }

    #[test]
    fn unknown_duration_keeps_restored_offset_pending_across_displacement_until_known_duration_clamps() {
        // The ledger row has no duration yet, so the first metadata pass leaves
        // the raw restored offset pending instead of consuming it unchanged.
        let initial = LaunchState::for_load(
            Some(123.0),
            true,
            true,
            Some(RestoredLaunchPolicy { restored_start: Some(123.0), replay_at_end: false }),
        );
        let mut first = initial.clone();
        let mut restored_start = first.restored_start;
        let mut replay_at_end = first.restored_replay_at_end;
        let mut restored_launch = first.restored_launch;
        let resume = resolve_metadata_resume(
            false,
            Some(123.0),
            0.0,
            &mut restored_start,
            &mut replay_at_end,
            &mut restored_launch,
        );
        assert_eq!(resume, Some(123.0), "unknown duration returns the raw offset");
        assert_eq!(restored_start, Some(123.0), "unknown duration must not consume the pending offset");
        assert!(!replay_at_end, "unknown duration preserves the existing Replay flag");
        first.prepared_position = Some(resume.unwrap().max(0.0));
        first.restored_start = restored_start;
        first.restored_replay_at_end = replay_at_end;
        first.restored_launch = restored_launch;

        // Displaced/evicted after that first load, the carried policy still holds
        // the raw offset awaiting a real duration.
        let carried = first.restored_policy().expect("raw restored offset stays pending");
        assert_eq!(carried, RestoredLaunchPolicy { restored_start: Some(123.0), replay_at_end: false });

        // Returning after metadata is available with a shorter duration clamps
        // the stale offset and turns it into the held-Replay policy.
        let mut returned = LaunchState::for_load(Some(123.0), true, true, Some(carried));
        let mut restored_start = returned.restored_start;
        let mut replay_at_end = returned.restored_replay_at_end;
        let mut restored_launch = returned.restored_launch;
        let resume = resolve_metadata_resume(
            false,
            Some(123.0),
            30.0,
            &mut restored_start,
            &mut replay_at_end,
            &mut restored_launch,
        );
        assert_eq!(resume, Some(30.0));
        assert_eq!((restored_start, replay_at_end), (None, true));
        returned.prepared_position = Some(resume.unwrap().max(0.0));
        returned.restored_start = restored_start;
        returned.restored_replay_at_end = replay_at_end;
        returned.restored_launch = restored_launch;
        assert_eq!(
            returned.restored_policy(),
            Some(RestoredLaunchPolicy { restored_start: None, replay_at_end: true })
        );
    }

    #[test]
    fn ordinary_paused_reload_persists_seeks_while_fresh_prepared_page_stays_dormant() {
        // A fresh unplayed paused page suppresses progress/ledger writes even after seek.
        let fresh = LaunchState::for_load(Some(42.0), true, true, None);
        assert!(fresh.prepared_paused);
        assert!(!progress_write_allowed(
            fresh.prepared_paused,
            42.0,
            true,
            false,
            0.0,
            false,
            fresh.prepared_load,
        ));

        // An ordinary already-played paused tab reloaded after displacement/eviction
        // is no longer a dormant prepared page; a paused seek persists on quit/close.
        let resumed = LaunchState::for_load(Some(42.0), true, false, None);
        assert!(!resumed.prepared_paused);
        assert!(resumed.prepared_load);
        assert!(progress_write_allowed(
            resumed.prepared_paused,
            42.0,
            true,
            false,
            0.0,
            false,
            resumed.prepared_load,
        ));
        // Explicit-zero paused seek on that ordinary tab is also persisted.
        assert!(progress_write_allowed(
            resumed.prepared_paused,
            0.0,
            true,
            false,
            0.0,
            false,
            resumed.prepared_load,
        ));
    }

    #[test]
    fn restored_policy_preserves_explicit_zero_prepared_position() {
        let zero = LaunchState::for_load(
            Some(0.0),
            true,
            true,
            Some(RestoredLaunchPolicy { restored_start: Some(0.0), replay_at_end: false }),
        );
        assert_eq!(zero.prepared_position, Some(0.0));
        assert_eq!(
            zero.restored_policy(),
            Some(RestoredLaunchPolicy { restored_start: Some(0.0), replay_at_end: false })
        );
    }

    #[test]
    fn fresh_same_video_paused_page_does_not_inherit_previous_tabs_replay_or_progress_policy() {
        use crate::ui::pages::watch::{WatchInitAction, watch_resume_init_action};

        let take_over = |a: &LaunchState, mut eof: bool, start: Option<f64>| {
            let mut b = a.clone();
            let mut pending_start = None;
            initialize_reused_paused_page(
                &mut eof,
                &mut b.prepared_load,
                &mut b.prepared_position,
                &mut pending_start,
                &mut b.prepared_paused,
                &mut b.restored_start,
                &mut b.restored_replay_at_end,
                &mut b.restored_launch,
                start,
            );
            (b, eof)
        };
        let mid = Some(48.0);

        // Tab B starts with NO saved state: only its fresh paused route timestamp
        // selects EnsurePausedAndSeek even though shared tab A owns the video.
        assert_eq!(
            watch_resume_init_action(true, true, true, false),
            WatchInitAction::EnsurePausedAndSeek
        );
        assert_eq!(watch_resume_init_action(true, true, false, false), WatchInitAction::EnsurePaused);

        // Tab A was held at Replay: its EOF branch and restored near-end policy
        // must not leak into fresh paused tab B.
        let a_replay = LaunchState::for_load(
            Some(30.0),
            true,
            false,
            Some(RestoredLaunchPolicy { restored_start: None, replay_at_end: true }),
        );
        assert!(a_replay.restored_replay_at_end);
        let (b, b_eof) = take_over(&a_replay, true, mid);
        assert!(!b_eof, "fresh paused B must not inherit A's EOF Replay branch");
        assert!(!b.restored_replay_at_end, "fresh paused B must not inherit A's held Replay policy");
        assert_eq!(b.restored_policy(), None);
        assert_eq!(b.prepared_position, mid);
        assert!(b.prepared_load);
        assert!(b.prepared_paused);
        // Before first Play, B stays dormant even at its mid-video timestamp.
        assert!(!progress_write_allowed(
            b.prepared_paused,
            48.0,
            true,
            false,
            0.0,
            false,
            b.prepared_load,
        ));
        // Explicit Play (but no EOF Replay branch) starts at B's timestamp.
        let mut after_play = b.clone();
        after_play.prepared_paused = false;
        assert_eq!(after_play.prepared_position, mid);
        assert!(!after_play.restored_replay_at_end);
        assert!(progress_write_allowed(
            after_play.prepared_paused,
            48.0,
            true,
            false,
            0.0,
            false,
            after_play.prepared_load,
        ));

        // Tab A was ordinary playback without prepared_paused: fresh paused B
        // must enable its own progress-dormant prepared policy.
        let a_ordinary = LaunchState::for_load(None, false, false, None);
        assert!(!a_ordinary.prepared_load);
        assert!(!a_ordinary.prepared_paused);
        let (b, b_eof) = take_over(&a_ordinary, false, mid);
        assert!(!b_eof);
        assert!(b.prepared_load);
        assert!(b.prepared_paused);
        assert_eq!(b.prepared_position, mid);
        assert_eq!(b.restored_policy(), None);
        assert!(!progress_write_allowed(
            b.prepared_paused,
            48.0,
            true,
            true,
            0.0,
            false,
            b.prepared_load,
        ));
        // Switching away/back saves B's own state, not A's policy.
        let saved_policy = b.restored_policy();
        let saved_position = if b.prepared_load { b.prepared_position } else { Some(48.0) };
        assert_eq!(saved_policy, None);
        assert_eq!(saved_position, mid);
        let reloaded = LaunchState::for_load(saved_position, true, true, saved_policy);
        assert!(reloaded.prepared_paused);
        assert_eq!(reloaded.prepared_position, mid);
        assert_eq!(reloaded.restored_policy(), None);
    }

    #[test]
    fn explicit_seek_supersedes_pending_restored_offset_and_replay_intent_across_displacement() {
        // First metadata pass has no usable duration, leaving the raw restored
        // offset and its Replay intent pending.
        let mut initial = LaunchState::for_load(
            Some(123.0),
            true,
            true,
            Some(RestoredLaunchPolicy { restored_start: Some(123.0), replay_at_end: true }),
        );
        let resume = resolve_metadata_resume(
            false,
            Some(123.0),
            0.0,
            &mut initial.restored_start,
            &mut initial.restored_replay_at_end,
            &mut initial.restored_launch,
        );
        assert_eq!(resume, Some(123.0));
        initial.prepared_position = Some(resume.unwrap().max(0.0));
        assert_eq!(initial.restored_start, Some(123.0));
        assert!(initial.restored_replay_at_end);
        assert_eq!(
            initial.restored_policy(),
            Some(RestoredLaunchPolicy { restored_start: Some(123.0), replay_at_end: true })
        );

        // A later explicit seek updates prepared_position and supersedes the stale
        // raw offset and Replay intent, as Player::seek does.
        let seeked = 18.0;
        initial.prepared_position = Some(seeked);
        supersede_restored_on_seek(
            &mut initial.restored_start,
            &mut initial.restored_replay_at_end,
            &mut initial.restored_launch,
        );
        assert_eq!(initial.restored_start, None);
        assert!(!initial.restored_replay_at_end);
        assert_eq!(initial.restored_policy(), None);

        // Displacement/eviction carries the seeked prepared position and no policy.
        let carried = initial.restored_policy();
        let carried_start = if initial.prepared_load { initial.prepared_position } else { None };
        assert_eq!(carried_start, Some(seeked));
        assert_eq!(carried, None);

        // Reload with a now-known shorter duration: the stale 123s offset would
        // clamp to 30s and become held Replay, but the explicit seek wins with no
        // Replay intent.
        let mut returned = LaunchState::for_load(carried_start, true, true, carried);
        let resume = resolve_metadata_resume(
            false,
            carried_start,
            30.0,
            &mut returned.restored_start,
            &mut returned.restored_replay_at_end,
            &mut returned.restored_launch,
        );
        assert_eq!(resume, Some(seeked));
        assert_eq!((returned.restored_start, returned.restored_replay_at_end), (None, false));
        assert_eq!(returned.restored_policy(), None);
        returned.prepared_position = Some(resume.unwrap().max(0.0));
        assert_eq!(returned.prepared_position, Some(seeked));
    }

    fn videos(ids: &[&str]) -> Vec<VideoItem> {
        ids.iter().map(|id| VideoItem { id: (*id).to_string(), ..Default::default() }).collect()
    }

    #[test]
    fn unavailable_paused_playlist_entry_schedules_delayed_advance_only_after_play() {
        // Playlist: an unavailable entry alone in the live queue, then a successor
        // arrives from playlist pagination while the prepared paused page waits.
        let serial = 7u64;
        let queue_serial = 3u64;
        let mut queue = videos(&["unavailable"]);
        let mut queue_pos = Some(0usize);
        let mut state = UnavailableSkipState::default();
        let mut prepared_paused = true;
        let mut scheduled: Vec<(std::time::Duration, UnavailableSkip)> = Vec::new();
        let skip = UnavailableSkip { serial, queue_serial, entry: "unavailable".into(), awaiting_queue: false };

        // The unavailable lookup completes on an unplayed prepared paused page:
        // the error stays visible and the continuation is retained even with no
        // successor yet, without scheduling any timer.
        assert_eq!(state.on_unavailable(Some(skip.clone()), prepared_paused), None);
        assert_eq!(state.pending(), Some(&skip));
        assert!(scheduled.is_empty());
        assert_eq!(queue_pos, Some(0));
        assert_eq!(unavailable_skip_successor(
            serial,
            queue_serial,
            queue.get(queue_pos.unwrap()).map(|v| v.id.as_str()),
            &queue,
            queue_pos,
            &skip,
            true,
            prepared_paused,
        ), None, "no successor exists yet");

        // Pagination appends the successor after the failure and before Play.
        queue.push(VideoItem { id: "playable".into(), ..Default::default() });
        assert_eq!(unavailable_skip_successor(
            serial,
            queue_serial,
            Some("unavailable"),
            &queue,
            queue_pos,
            &skip,
            true,
            prepared_paused,
        ), None, "still withheld until explicit Play");

        // Explicit Play releases the prepared pause and actually schedules the
        // delayed continuation (once) instead of silently clearing the pause.
        assert!(release_unavailable_on_play(&mut state, &mut prepared_paused, |delay, skip| {
            scheduled.push((delay, skip));
        }));
        assert!(!prepared_paused);
        assert_eq!(state.pending(), None);
        assert_eq!(scheduled, vec![(UNAVAILABLE_SKIP_DELAY, skip.clone())]);
        assert!(!release_unavailable_on_play(&mut state, &mut prepared_paused, |delay, skip| {
            scheduled.push((delay, skip));
        }));

        // The queue stays on the unavailable entry until the scheduled timer
        // fires; when it does, the live successor is resolved and played.
        let (delay, due_skip) = scheduled[0].clone();
        assert_eq!(delay, UNAVAILABLE_SKIP_DELAY);
        assert_eq!(queue_pos, Some(0));
        let next = unavailable_skip_successor(
            serial,
            queue_serial,
            Some("unavailable"),
            &queue,
            queue_pos,
            &due_skip,
            true,
            prepared_paused,
        )
        .expect("late-appended successor is resolved");
        queue_pos = Some(next);
        assert_eq!(queue[queue_pos.unwrap()].id, "playable");

        // Queue edits move the failed entry; the continuation resolves the live
        // successor instead of rejecting the old numeric index.
        let queue = videos(&["first", "unavailable", "second"]);
        let moved_pos = Some(1usize);
        assert_eq!(unavailable_skip_successor(
            serial,
            queue_serial,
            Some("unavailable"),
            &queue,
            moved_pos,
            &due_skip,
            true,
            false,
        ), Some(2));

        // Replacing the failed entry, the queue or the load invalidates it.
        let replaced_queue = videos(&["first", "replacement", "second"]);
        assert_eq!(unavailable_skip_position(
            serial,
            queue_serial,
            Some("unavailable"),
            &replaced_queue,
            moved_pos,
            &due_skip,
            true,
            false,
        ), None, "queue entry at the current position was replaced");
        assert_eq!(unavailable_skip_successor(
            serial,
            queue_serial + 1,
            Some("unavailable"),
            &queue,
            moved_pos,
            &due_skip,
            true,
            false,
        ), None, "queue generation was replaced");
        assert_eq!(unavailable_skip_successor(
            serial + 1,
            queue_serial,
            Some("unavailable"),
            &queue,
            moved_pos,
            &due_skip,
            true,
            false,
        ), None, "load was replaced");
        assert_eq!(unavailable_skip_successor(
            serial,
            queue_serial,
            Some("unavailable"),
            &queue,
            moved_pos,
            &due_skip,
            false,
            false,
        ), None, "error no longer present");

        // Without a prepared pause the continuation schedules immediately.
        let immediate = state.on_unavailable(Some(skip.clone()), false);
        assert_eq!(immediate, Some(skip.clone()));
        assert_eq!(state.pending(), None);

        // A new load clears a retained continuation before it can fire.
        assert_eq!(state.on_unavailable(Some(skip), true), None);
        state.clear();
        assert_eq!(state.pending(), None);
    }

    #[test]
    fn unavailable_entry_before_playlist_queue_binds_only_its_own_playlist_response() {
        let serial = 9u64;
        let queue_serial = 4u64;
        let awaiting = UnavailableSkip {
            serial,
            queue_serial,
            entry: "failed".into(),
            awaiting_queue: true,
        };
        let mut state = UnavailableSkipState::default();
        let mut prepared_paused = true;

        // Failure before queue initialization is retained even with no queue entry.
        assert_eq!(state.on_unavailable(Some(awaiting.clone()), prepared_paused), None);
        assert_eq!(state.pending(), Some(&awaiting));
        let queue = videos(&["failed", "next"]);
        assert_eq!(unavailable_skip_position(
            serial,
            queue_serial,
            Some("failed"),
            &queue,
            Some(0),
            &awaiting,
            true,
            false,
        ), None, "unbound failure has no queue association yet");
        assert_eq!(unavailable_skip_successor(
            serial,
            queue_serial,
            Some("failed"),
            &queue,
            Some(0),
            &awaiting,
            true,
            false,
        ), None, "unbound failure cannot resolve a successor yet");

        // Explicit Play cannot release an unbound continuation before its own
        // playlist response establishes the queue association.
        let mut scheduled = Vec::new();
        assert!(!release_unavailable_on_play(&mut state, &mut prepared_paused, |delay, skip| {
            scheduled.push((delay, skip));
        }));
        assert!(scheduled.is_empty());
        assert!(!prepared_paused);
        assert_eq!(state.pending(), Some(&awaiting));

        // An unrelated queue generation or load replacement cannot bind it.
        let mut wrong_queue = state.clone();
        assert_eq!(wrong_queue.on_playlist_queue(
            serial,
            queue_serial + 1,
            queue_serial + 2,
            "failed",
            Some("failed"),
            Some("failed"),
            false,
        ), None);
        assert_eq!(wrong_queue.pending(), None);
        let mut wrong_load = state.clone();
        assert_eq!(wrong_load.on_playlist_queue(
            serial + 1,
            queue_serial,
            queue_serial + 1,
            "failed",
            Some("failed"),
            Some("failed"),
            false,
        ), None);
        assert_eq!(wrong_load.pending(), None);

        // The failed load's own playlist response establishes the association and,
        // since Play already released the pause, returns the bound continuation.
        let bound = state.on_playlist_queue(
            serial,
            queue_serial,
            queue_serial + 1,
            "failed",
            Some("failed"),
            Some("failed"),
            false,
        ).expect("own playlist response binds the continuation");
        assert!(!bound.awaiting_queue);
        assert_eq!(bound.queue_serial, queue_serial + 1);
        assert_eq!(state.pending(), None);
        assert_eq!(unavailable_skip_successor(
            serial,
            queue_serial + 1,
            Some("failed"),
            &queue,
            Some(0),
            &bound,
            true,
            false,
        ), Some(1));

        // While still paused, the same response keeps the bound continuation
        // pending for explicit Play instead of scheduling early.
        let mut paused_state = UnavailableSkipState::default();
        let mut still_paused = true;
        assert_eq!(paused_state.on_unavailable(Some(awaiting), still_paused), None);
        assert_eq!(paused_state.on_playlist_queue(
            serial,
            queue_serial,
            queue_serial + 1,
            "failed",
            Some("failed"),
            Some("failed"),
            still_paused,
        ), None);
        let pending = paused_state.pending().expect("bound continuation stays pending").clone();
        assert!(!pending.awaiting_queue);
        assert_eq!(pending.queue_serial, queue_serial + 1);
        let mut scheduled = Vec::new();
        assert!(release_unavailable_on_play(&mut paused_state, &mut still_paused, |delay, skip| {
            scheduled.push((delay, skip));
        }));
        assert_eq!(scheduled, vec![(UNAVAILABLE_SKIP_DELAY, pending)]);
    }

    #[test]
    fn same_video_takeover_without_timestamp_keeps_loaded_position_across_displacement() {
        // Tab A is already playing the shared video at 48s with resolved media.
        // Tab B takes over without a timestamp: the effective loaded clock is
        // captured so B's tab snapshot and displacement return keep 48s.
        let effective = reused_paused_position(None, true, false, None, 48.0);
        assert_eq!(effective, Some(48.0));
        let mut b = LaunchState::for_load(None, true, true, None);
        let mut eof = false;
        let mut pending_start = None;
        initialize_reused_paused_page(
            &mut eof,
            &mut b.prepared_load,
            &mut b.prepared_position,
            &mut pending_start,
            &mut b.prepared_paused,
            &mut b.restored_start,
            &mut b.restored_replay_at_end,
            &mut b.restored_launch,
            effective,
        );
        assert!(b.prepared_load);
        assert!(b.prepared_paused);
        assert_eq!(b.prepared_position, Some(48.0));
        assert_eq!(pending_start, Some(48.0));
        assert_eq!(tab_position_for(true, true, b.prepared_position, 48.0), Some(48.0));

        // Displacement snapshots B at 48s and a resume-disabled reload with no
        // route timestamp carries that explicit position instead of falling to 0.
        let saved = tab_position_for(true, true, b.prepared_position, 48.0).unwrap();
        let mut returned = LaunchState::for_load(Some(saved), true, true, None);
        let resume = resolve_metadata_resume(
            false,
            metadata_initial_resume(false, Some(saved), None),
            120.0,
            &mut returned.restored_start,
            &mut returned.restored_replay_at_end,
            &mut returned.restored_launch,
        );
        returned.prepared_position = Some(resume.unwrap_or(0.0).max(0.0));
        assert_eq!(returned.prepared_position, Some(48.0));

        // A prepared paused A carries its prepared launch position (including zero).
        assert_eq!(reused_paused_position(None, true, true, Some(37.5), 0.0), Some(37.5));
        assert_eq!(reused_paused_position(None, true, true, Some(0.0), 0.0), Some(0.0));
        assert_eq!(reused_paused_position(None, true, true, None, 48.0), Some(48.0));
        // Resolved media at explicit zero preserves zero.
        assert_eq!(reused_paused_position(None, true, false, None, 0.0), Some(0.0));
        // An explicit takeover timestamp wins over the loaded clock.
        assert_eq!(reused_paused_position(Some(12.0), true, false, None, 48.0), Some(12.0));
        // While the stream lookup is still unresolved, the position stays unset
        // so route timestamp / restored ledger policy still decides.
        assert_eq!(reused_paused_position(None, false, false, None, 0.0), None);
        assert_eq!(reused_paused_position(None, false, true, None, 0.0), None);
        assert_eq!(tab_position_for(true, true, None, 0.0), None);
    }

    #[test]
    fn same_video_takeover_before_metadata_callback_keeps_new_tab_timestamp() {
        // Tab A starts loading the same video at 12s; its stream lookup is pending.
        let a = LaunchState::for_load(Some(12.0), true, true, None);
        let mut pending_start = Some(12.0);

        // Tab B opens the same video paused at 48s while A's lookup is still in
        // flight: takeover resets launch state and records B's authoritative start.
        let mut b = a.clone();
        let mut eof = false;
        initialize_reused_paused_page(
            &mut eof,
            &mut b.prepared_load,
            &mut b.prepared_position,
            &mut pending_start,
            &mut b.prepared_paused,
            &mut b.restored_start,
            &mut b.restored_replay_at_end,
            &mut b.restored_launch,
            Some(48.0),
        );
        // prepare_reused_paused_page's explicit seek keeps pending_start at the
        // authoritative takeover timestamp.
        assert_eq!(pending_start, Some(48.0));

        // A's still-current metadata callback must resolve the latest authoritative
        // start (48s), not A's captured 12s (nor the stored 5s resume).
        let initial_resume = metadata_initial_resume(false, pending_start, Some(5.0));
        assert_eq!(initial_resume, Some(48.0));
        let resume = resolve_metadata_resume(
            false,
            initial_resume,
            120.0,
            &mut b.restored_start,
            &mut b.restored_replay_at_end,
            &mut b.restored_launch,
        );
        b.prepared_position = Some(resume.unwrap().max(0.0));
        assert_eq!(b.prepared_position, Some(48.0), "B prepares at its own timestamp");
        pending_start = b.prepared_position;
        assert_eq!(pending_start, Some(48.0));

        // The same helper still preserves A's original start when no takeover
        // happened, and falls back to stored resume when the route has no start.
        assert_eq!(metadata_initial_resume(false, Some(12.0), Some(5.0)), Some(12.0));
        assert_eq!(metadata_initial_resume(false, None, Some(5.0)), Some(5.0));
        assert_eq!(metadata_initial_resume(false, None, None), None);
        assert_eq!(metadata_initial_resume(true, Some(48.0), Some(5.0)), None);
    }

    #[test]
    fn same_video_takeover_retires_outgoing_reporter_and_keeps_new_dormant() {
        // Tab A had already started reporting before fresh paused tab B takes over
        // the same shared engine.
        assert_eq!(reused_report_retirement(true), ReusedReportRetirement::FinalPing);
        assert_eq!(reused_report_retirement(false), ReusedReportRetirement::DropDormant);

        let mut b = LaunchState::for_load(Some(48.0), true, true, None);
        assert!(b.prepared_paused);
        // Takeover attaches a fresh PlaybackReport whose `started` state is false.
        let incoming_report_started = false;
        assert!(!report_update_allowed(b.prepared_paused, incoming_report_started));
        // Even a stale active report could not send takeover pause/seek while the
        // page is still an unplayed prepared paused page.
        assert!(!report_update_allowed(b.prepared_paused, true));

        // B meanwhile issues pause/seek during takeover; both stay suppressed.
        assert!(!report_update_allowed(b.prepared_paused, incoming_report_started));
        assert!(!report_update_allowed(b.prepared_paused, incoming_report_started));

        // Explicit Play releases prepared_paused, but the new reporter still only
        // starts emitting once playback observes time and starts it.
        b.prepared_paused = false;
        assert!(!report_update_allowed(b.prepared_paused, incoming_report_started));
        assert!(report_update_allowed(b.prepared_paused, true));
    }
}

#[cfg(test)]
mod paused_page_transport_tests {
    use super::{Player, UNAVAILABLE_SKIP_DELAY, WatchQueueOpen, extend_queue};
    use crate::api::types::VideoItem;
    use crate::ui::pages::watch::{SkipWatchDetails, WatchPage, merge_owned_playlist_window};
    use gpui_kit::{AppContext, Entity, TestAppContext};
    use std::time::Duration;

    fn video(id: &str) -> VideoItem {
        VideoItem { id: id.to_string(), ..Default::default() }
    }

    fn prepared_unavailable(cx: &mut TestAppContext, ids: &[&str], pos: usize) -> Entity<Player> {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_string()).collect();
        cx.update(|cx| {
            let player = cx.new(Player::new);
            let queue: Vec<VideoItem> = ids.iter().map(|id| video(id)).collect();
            let current = queue[pos].id.clone();
            player.update(cx, |p, cx| {
                p.foreground = false;
                p.test_disable_engine = true;
                p.queue_serial = 11;
                p.load_serial = 5;
                p.queue = queue;
                p.queue_pos = Some(pos);
                p.video = Some(video(&current));
                p.paused = true;
                p.prepared_load = true;
                p.prepared_paused = true;
                p.error = None;
                p.skip_unavailable(cx);
                p.error = Some("Video unavailable".to_string());
            });
            player
        })
    }

    fn state(player: &Entity<Player>, cx: &mut TestAppContext) -> (Option<usize>, Option<String>, bool, bool) {
        cx.update(|cx| {
            let p = player.read(cx);
            (p.queue_pos, p.video.as_ref().map(|v| v.id.clone()), p.error.is_some(), p.prepared_paused)
        })
    }

    fn simulated_playlist_queue_merge(player: &Entity<Player>, current: &str, window: &[VideoItem], cx: &mut TestAppContext) {
        cx.update(|cx| {
            player.update(cx, |p, cx| {
                let queue_serial_before = p.queue_serial;
                if crate::ui::pages::watch::merge_playlist_window(&mut p.queue, &mut p.queue_pos, window, current) {
                    p.on_queue_replaced();
                }
                p.on_playlist_queue_merged(current, queue_serial_before, cx);
            });
        });
    }

    #[gpui_kit::test]
    fn explicit_play_advances_real_queue_to_late_appended_successor(cx: &mut TestAppContext) {
        let player = prepared_unavailable(cx, &["failed-late"], 0);
        cx.update(|cx| assert!(player.read(cx).unavailable_skip.pending().is_some()));
        // Advancing fake time before explicit Play must not schedule or run a skip.
        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY);
        assert_eq!(state(&player, cx), (Some(0), Some("failed-late".into()), true, true));

        // Production transport Play releases the prepared pause while the queue
        // still has no successor, so Play cannot capture one ahead of time.
        cx.update(|cx| player.update(cx, |p, cx| p.toggle_pause(cx)));
        assert!(!state(&player, cx).3, "Play released the prepared pause");

        // Playlist pagination appends the successor after scheduling, before the
        // delayed timer deadline.
        cx.update(|cx| {
            player.update(cx, |p, cx| {
                let added = extend_queue(&mut p.queue, p.queue_pos, vec![video("late-next")], false, &mut rand::rng());
                assert_eq!(added, 1);
                cx.notify();
            });
        });

        // The timer is delayed: one second later the queue has not advanced.
        cx.background_executor.advance_clock(Duration::from_secs(1));
        assert_eq!(state(&player, cx), (Some(0), Some("failed-late".into()), true, false));
        // At the delayed deadline the production timer callback advances the real
        // queue to the live successor.
        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY - Duration::from_secs(1));
        let (pos, current, _, prepared_paused) = state(&player, cx);
        assert_eq!(pos, Some(1));
        assert_eq!(current.as_deref(), Some("late-next"));
        assert!(!prepared_paused);
        cx.update(|cx| {
            let p = player.read(cx);
            assert!(p.unavailable_skip.pending().is_none());
            assert_eq!(p.queue_pos, Some(1));
            assert_eq!(p.video.as_ref().map(|v| v.id.as_str()), Some("late-next"));
        });
    }

    #[gpui_kit::test]
    fn delayed_advance_resolves_live_successor_after_queue_move(cx: &mut TestAppContext) {
        let player = prepared_unavailable(cx, &["failed-move", "first", "second"], 0);

        cx.update(|cx| player.update(cx, |p, cx| p.toggle_pause(cx)));
        // Queue edit moves the failed entry after Play scheduled the timer but
        // before the deadline, so the timer resolves the moved entry's successor.
        cx.update(|cx| player.update(cx, |p, cx| p.move_queue_item(0, 1, cx)));
        assert_eq!(state(&player, cx).0, Some(1));

        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY);
        let (pos, current, _, _) = state(&player, cx);
        assert_eq!(pos, Some(2), "timer follows the moved entry's live successor");
        assert_eq!(current.as_deref(), Some("second"));
    }

    #[gpui_kit::test]
    fn stream_failure_before_playlist_queue_advances_after_play(cx: &mut TestAppContext) {
        // Direct watch?v=...&list=... open in paused-page mode: the stream lookup
        // fails before watch details has initialized the playlist queue.
        let player = cx.update(|cx| {
            let player = cx.new(Player::new);
            player.update(cx, |p, cx| {
                p.foreground = false;
                p.test_disable_engine = true;
                p.queue_serial = 3;
                p.load_serial = 5;
                p.queue = Vec::new();
                p.queue_pos = None;
                p.video = Some(video("failed-before-queue"));
                p.paused = true;
                p.prepared_load = true;
                p.prepared_paused = true;
                p.error = None;
                p.skip_unavailable(cx);
                p.error = Some("Video unavailable".to_string());
            });
            player
        });
        cx.update(|cx| assert!(player.read(cx).unavailable_skip.pending().is_some()));
        // Nothing can schedule or advance while the queue does not exist.
        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY);
        assert_eq!(state(&player, cx), (None, Some("failed-before-queue".into()), true, true));

        // Watch details then returns the playlist window containing the failed
        // video and its successor, establishing the queue association.
        simulated_playlist_queue_merge(
            &player,
            "failed-before-queue",
            &[video("failed-before-queue"), video("after-playlist-init")],
            cx,
        );
        assert_eq!(state(&player, cx), (Some(0), Some("failed-before-queue".into()), true, true));
        cx.update(|cx| {
            let p = player.read(cx);
            let pending = p.unavailable_skip.pending().expect("retained until explicit Play");
            assert!(!pending.awaiting_queue);
            assert_eq!(pending.queue_serial, p.queue_serial);
        });
        // Still withheld before explicit Play.
        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY);
        assert_eq!(state(&player, cx), (Some(0), Some("failed-before-queue".into()), true, true));

        // Explicit Play releases the continuation and schedules the delayed skip.
        cx.update(|cx| player.update(cx, |p, cx| p.toggle_pause(cx)));
        assert!(!state(&player, cx).3, "Play released the prepared pause");
        cx.background_executor.advance_clock(Duration::from_secs(1));
        assert_eq!(state(&player, cx), (Some(0), Some("failed-before-queue".into()), true, false));
        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY - Duration::from_secs(1));
        let (pos, current, _, _) = state(&player, cx);
        assert_eq!(pos, Some(1));
        assert_eq!(current.as_deref(), Some("after-playlist-init"));
    }

    #[gpui_kit::test]
    fn unrelated_queue_replacement_invalidates_pre_queue_continuation(cx: &mut TestAppContext) {
        let player = cx.update(|cx| {
            let player = cx.new(Player::new);
            player.update(cx, |p, cx| {
                p.foreground = false;
                p.test_disable_engine = true;
                p.queue_serial = 3;
                p.load_serial = 5;
                p.queue = Vec::new();
                p.queue_pos = None;
                p.video = Some(video("failed-before-replace"));
                p.paused = true;
                p.prepared_load = true;
                p.prepared_paused = true;
                p.error = None;
                p.skip_unavailable(cx);
                p.error = Some("Video unavailable".to_string());
            });
            player
        });
        // An unrelated replacement happens before the failed load's playlist
        // response; its later merge must not bind to the replacement queue.
        cx.update(|cx| player.update(cx, |p, _| {
            p.replace_queue(vec![video("unrelated"), video("other")], Some(0));
        }));
        simulated_playlist_queue_merge(
            &player,
            "failed-before-replace",
            &[video("failed-before-replace"), video("must-not-advance")],
            cx,
        );
        cx.update(|cx| assert!(player.read(cx).unavailable_skip.pending().is_none()));
        cx.update(|cx| player.update(cx, |p, cx| p.toggle_pause(cx)));
        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY);
        let (_, current, _, _) = state(&player, cx);
        assert_eq!(current.as_deref(), Some("failed-before-replace"));
    }

    #[gpui_kit::test]
    fn same_video_takeover_adopts_failure_only_for_the_destination_playlist(cx: &mut TestAppContext) {
        let failed = "failed-shared";
        let (player, source, destination) = cx.update(|cx| {
            let player = cx.new(Player::new);
            let source = cx.new(|_| ());
            let destination = cx.new(|_| ());
            player.update(cx, |p, cx| {
                p.foreground = false;
                p.test_disable_engine = true;
                p.video = Some(video(failed));
                p.paused = true;
                p.prepared_paused = true;
                p.claim_watch_page(source.entity_id(), Some("playlist-a"), None, false, WatchQueueOpen::Route, cx);
                p.skip_unavailable(cx);
                p.error = Some("Video unavailable".into());
                assert!(p.unavailable_skip.pending().unwrap().awaiting_queue);

                let load = p.load_serial;
                p.prepare_reused_paused_page(None, cx);
                p.claim_watch_page(destination.entity_id(), Some("playlist-b"), None, true, WatchQueueOpen::Route, cx);
                assert_eq!(p.load_serial, load, "the failed media load is reused");
                merge_owned_playlist_window(p, source.entity_id(), &[video(failed), video("next-a")], failed, cx);
                assert!(p.queue.is_empty(), "the outgoing response cannot replace the destination queue");
                assert!(p.unavailable_skip.pending().unwrap().awaiting_queue);
            });
            (player, source, destination)
        });

        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY);
        assert_eq!(state(&player, cx), (None, Some(failed.into()), true, true));
        cx.update(|cx| {
            player.update(cx, |p, cx| {
                merge_owned_playlist_window(p, destination.entity_id(), &[video(failed), video("next-b")], failed, cx);
                assert!(!p.unavailable_skip.pending().unwrap().awaiting_queue);
                p.toggle_pause(cx);
                merge_owned_playlist_window(p, source.entity_id(), &[video(failed), video("next-a")], failed, cx);
                assert_eq!(p.queue.len(), 2);
            });
        });
        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY);
        assert_eq!(state(&player, cx).1.as_deref(), Some("next-b"));
    }

    #[gpui_kit::test]
    fn same_video_takeover_restarts_armed_delay_even_with_the_same_queue(cx: &mut TestAppContext) {
        let failed = "failed-armed-shared";
        let player = prepared_unavailable(cx, &[failed, "shared-next"], 0);
        let (source, destination) = cx.update(|cx| {
            let source = cx.new(|_| ());
            let destination = cx.new(|_| ());
            player.update(cx, |p, cx| {
                p.claim_watch_page(source.entity_id(), Some("same-playlist"), None, false, WatchQueueOpen::Route, cx);
                p.toggle_pause(cx);
            });
            (source, destination)
        });
        let elapsed = Duration::from_secs(2);
        cx.background_executor.advance_clock(elapsed);

        cx.update(|cx| {
            player.update(cx, |p, cx| {
                assert!(p.owns_watch_page(source.entity_id()));
                let load = p.load_serial;
                let queue = p.queue_serial;
                p.prepare_reused_paused_page(None, cx);
                p.claim_watch_page(destination.entity_id(), Some("same-playlist"), None, true, WatchQueueOpen::Route, cx);
                assert_eq!((p.load_serial, p.queue_serial), (load, queue), "only logical ownership changed");
                assert!(p.prepared_paused);
                p.toggle_pause(cx);
            });
        });
        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY - elapsed);
        assert_eq!(state(&player, cx), (Some(0), Some(failed.into()), true, false), "source deadline is stale");
        cx.background_executor.advance_clock(elapsed);
        assert_eq!(state(&player, cx).1.as_deref(), Some("shared-next"), "destination gets its own full delay");
    }

    #[gpui_kit::test]
    fn same_video_takeover_keeps_a_queue_installed_by_play_all(cx: &mut TestAppContext) {
        let failed = "failed-play-all";
        let player = prepared_unavailable(cx, &[failed, "source-next"], 0);
        cx.update(|cx| {
            let source = cx.new(|_| ());
            let destination = cx.new(|_| ());
            player.update(cx, |p, cx| {
                p.claim_watch_page(source.entity_id(), Some("playlist-a"), None, false, WatchQueueOpen::Route, cx);
                p.set_playlist_queue(vec![video(failed), video("destination-next")], 0, None, false, false, cx);
                let queue = p.queue_serial;
                p.claim_watch_page(destination.entity_id(), Some("playlist-b"), None, true, WatchQueueOpen::PlaylistPlay, cx);
                assert_eq!(p.queue_serial, queue);
                assert_eq!(p.queue[1].id, "destination-next");
                assert!(!p.prepared_paused);
            });
        });
        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY);
        assert_eq!(state(&player, cx).1.as_deref(), Some("destination-next"));
    }

    #[gpui_kit::test]
    fn standalone_watch_takeover_cannot_skip_into_the_outgoing_shuffle(cx: &mut TestAppContext) {
        let failed = "failed-shuffled";
        let player = cx.update(|cx| {
            gpui_kit::init(cx);
            super::init(cx);
            crate::ui::music::init(cx);
            cx.set_global(SkipWatchDetails);
            let player = super::player(cx);
            player.update(cx, |p, cx| {
                p.foreground = false;
                p.test_disable_engine = true;
                p.set_playlist_queue(vec![video(failed), video("shuffled-next")], 0, None, false, true, cx);
                p.play_paused(video(failed), None, cx);
            });
            player
        });
        let cx_window = cx.add_empty_window();
        cx_window.update(|window, cx| {
            let shuffled = cx.new(|cx| {
                WatchPage::new_with_resume(failed.into(), None, None, false, None, WatchQueueOpen::PlaylistPlay, window, cx)
            });
            player.update(cx, |p, cx| {
                assert!(p.owns_watch_page(shuffled.entity_id()));
                assert!(p.queue_shuffle);
                p.error = Some("Video unavailable".into());
                p.skip_unavailable(cx);
            });
            // A rebuild that follows the player keeps the shuffled queue.
            let rebuilt = cx.new(|cx| {
                WatchPage::new_with_resume(failed.into(), None, None, false, None, WatchQueueOpen::FollowPlayer, window, cx)
            });
            assert!(player.read(cx).owns_watch_page(rebuilt.entity_id()));
            assert!(player.read(cx).queue_shuffle);
            assert_eq!(player.read(cx).queue.len(), 2);

            let standalone = cx.new(|cx| {
                WatchPage::new_with_resume(failed.into(), None, None, true, None, WatchQueueOpen::Route, window, cx)
            });
            player.update(cx, |p, cx| {
                assert!(p.owns_watch_page(standalone.entity_id()));
                assert!(p.prepared_paused);
                assert!(p.queue.is_empty());
                p.toggle_pause(cx);
            });
        });
        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY);
        assert_eq!(state(&player, cx), (None, Some(failed.into()), true, false));
    }

    #[gpui_kit::test]
    fn replacing_the_failed_entry_invalidates_the_continuation(cx: &mut TestAppContext) {
        let player = prepared_unavailable(cx, &["failed-replace", "next"], 0);

        // Replacing the queue/entry invalidates the retained continuation.
        cx.update(|cx| player.update(cx, |p, _| {
            p.replace_queue(vec![video("replacement"), video("after")], Some(0));
        }));

        cx.update(|cx| player.update(cx, |p, cx| p.toggle_pause(cx)));
        cx.background_executor.advance_clock(UNAVAILABLE_SKIP_DELAY);
        let (pos, current, has_error, prepared_paused) = state(&player, cx);
        assert_eq!(pos, Some(0));
        assert_eq!(current.as_deref(), Some("failed-replace"));
        assert!(has_error);
        assert!(!prepared_paused);
    }
}

#[cfg(test)]
mod restored_start_tests {
    use super::resolve_restored_start;

    #[test]
    fn short_resolved_duration_clamps_stale_long_restored_offset_to_replay() {
        // Ledger row had no duration: the stale 123s offset must not launch past
        // the end of a 30s video; it clamps to the end for held Replay.
        assert_eq!(resolve_restored_start(Some(123.0), 30.0, false), (Some(30.0), true));
        assert_eq!(resolve_restored_start(Some(29.2), 30.0, false), (Some(30.0), true));
        assert_eq!(resolve_restored_start(Some(12.0), 30.0, false), (Some(12.0), false));
        // Unknown duration preserves the requested offset/flag until metadata arrives.
        assert_eq!(resolve_restored_start(Some(123.0), 0.0, false), (Some(123.0), false));
        assert_eq!(resolve_restored_start(Some(50.0), 0.0, true), (Some(50.0), true));
        // Near-end restoration with real duration stays held Replay at the real end.
        assert_eq!(resolve_restored_start(Some(50.0), 60.0, true), (Some(50.0), false));
    }
}

#[cfg(test)]
mod screenshot_tests {
    use super::finished_png;
    use std::time::Duration;

    #[test]
    fn a_screenshot_is_read_only_once_it_is_complete() {
        let path = std::env::temp_dir().join(format!("streamtube-shot-{}.png", std::process::id()));
        std::fs::write(&path, b"\x89PNG half").unwrap();
        assert_eq!(finished_png(&path, Duration::from_millis(60)), None);
        let writer = path.clone();
        let done = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            std::fs::write(writer, b"\x89PNG whole IEND\xaeB`\x82").unwrap();
        });
        assert!(finished_png(&path, Duration::from_secs(5)).is_some());
        done.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod caption_translate_tests {
    use super::with_tlang;

    #[test]
    fn tlang_is_added_or_replaced() {
        assert_eq!(with_tlang("https://x/api/timedtext?v=a&lang=en&fmt=vtt", "tr"), "https://x/api/timedtext?v=a&lang=en&fmt=vtt&tlang=tr");
        assert_eq!(with_tlang("https://x/api/timedtext?v=a&tlang=de&fmt=vtt", "tr"), "https://x/api/timedtext?v=a&fmt=vtt&tlang=tr");
        assert_eq!(with_tlang("https://x/api/timedtext", "tr"), "https://x/api/timedtext?tlang=tr");
    }
}

#[cfg(test)]
mod playback_cache_dir_tests {
    use super::{PathBuf, select_cache_dir};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rusttube-cache-dir-select-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn falls_back_to_a_writable_absolute_directory() {
        let base = scratch("fallback");
        std::fs::create_dir_all(&base).unwrap();
        let invalid = base.join("blocked");
        std::fs::write(&invalid, b"not a directory").unwrap();
        let valid = base.join("playback-cache");
        assert_eq!(select_cache_dir(&[invalid, valid.clone()]), Some(valid.clone()));
        assert!(valid.is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn returns_none_when_no_directory_is_usable() {
        let base = scratch("none");
        std::fs::create_dir_all(&base).unwrap();
        let first = base.join("first");
        let second = base.join("second");
        std::fs::write(&first, b"file").unwrap();
        std::fs::write(&second, b"file").unwrap();
        assert_eq!(select_cache_dir(&[first, second]), None);
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod seek_disk_cache_tests {
    use super::{
        BACK_CACHE_SIZE, DiskCacheRequest, SEEK_BACK_CACHE_SIZE, SeekDiskCache,
    };

    #[test]
    fn disk_cache_requests_are_gated_without_a_cache_directory() {
        let mut cache = SeekDiskCache::default();
        cache.reset_engine(false);
        let mut back = Vec::new();
        let mut disk = Vec::new();
        cache.set_target_active(
            true,
            |value| back.push(value.to_string()),
            |enable| {
                disk.push(enable);
                Ok(1)
            },
        );
        cache.set_target_active(
            false,
            |value| back.push(value.to_string()),
            |enable| {
                disk.push(enable);
                Ok(2)
            },
        );
        assert!(back.is_empty(), "{back:?}");
        assert!(disk.is_empty(), "{disk:?}");
        assert!(cache.pending.is_empty());
    }

    #[test]
    fn enables_and_disables_with_the_seek_back_buffer_policy() {
        let mut cache = SeekDiskCache::default();
        cache.reset_engine(true);
        let mut back = Vec::new();
        let mut disk = Vec::new();
        cache.set_target_active(
            true,
            |value| back.push(value.to_string()),
            |enable| {
                disk.push(enable);
                Ok(10)
            },
        );
        assert_eq!(back, [SEEK_BACK_CACHE_SIZE]);
        assert_eq!(disk, [true]);
        assert_eq!(cache.pending.len(), 1);
        assert_eq!(cache.pending[0].reply_id, 10);
        assert_eq!(cache.pending[0].request, DiskCacheRequest::Enable);

        cache.set_target_active(
            false,
            |value| back.push(value.to_string()),
            |enable| {
                disk.push(enable);
                Ok(11)
            },
        );
        assert_eq!(back, [SEEK_BACK_CACHE_SIZE, BACK_CACHE_SIZE]);
        assert_eq!(disk, [true, false]);
        assert_eq!(cache.pending[1].reply_id, 11);
        assert_eq!(cache.pending[1].request, DiskCacheRequest::Disable);
    }

    #[test]
    fn rejected_submission_restores_the_memory_back_buffer() {
        let mut cache = SeekDiskCache::default();
        cache.reset_engine(true);
        let mut back = Vec::new();
        cache.set_target_active(
            true,
            |value| back.push(value.to_string()),
            |_enable| Err("property not found".into()),
        );
        assert_eq!(back, [SEEK_BACK_CACHE_SIZE, BACK_CACHE_SIZE]);
        assert!(cache.rejected);
        assert!(cache.pending.is_empty());

        let mut later_back = Vec::new();
        let mut later_disk = Vec::new();
        cache.set_target_active(
            true,
            |value| later_back.push(value.to_string()),
            |enable| {
                later_disk.push(enable);
                Ok(1)
            },
        );
        cache.set_target_active(
            false,
            |value| later_back.push(value.to_string()),
            |enable| {
                later_disk.push(enable);
                Ok(2)
            },
        );
        assert!(later_back.is_empty(), "{later_back:?}");
        assert!(later_disk.is_empty(), "{later_disk:?}");
    }

    #[test]
    fn rejected_enable_reply_restores_the_memory_back_buffer() {
        let mut cache = SeekDiskCache::default();
        cache.reset_engine(true);
        let mut disk = Vec::new();
        cache.set_target_active(
            true,
            |_value| {},
            |enable| {
                disk.push(enable);
                Ok(7)
            },
        );
        assert_eq!(disk, [true]);
        let mut back = Vec::new();
        cache.on_set_reply(7, Some("file-local option rejected".into()), |value| {
            back.push(value.to_string());
        });
        assert_eq!(back, [BACK_CACHE_SIZE]);
        assert!(cache.rejected);
        assert!(cache.pending.is_empty());
    }

    #[test]
    fn successful_or_stale_replies_keep_the_policy() {
        let mut cache = SeekDiskCache::default();
        cache.reset_engine(true);
        cache.set_target_active(true, |_value| {}, |_enable| Ok(9));
        let mut back = Vec::new();
        cache.on_set_reply(9, None, |value| back.push(value.to_string()));
        assert!(back.is_empty());
        assert!(!cache.rejected);
        assert!(cache.pending.is_empty());

        let mut stale_back = Vec::new();
        cache.on_set_reply(12345, Some("stale".into()), |value| {
            stale_back.push(value.to_string());
        });
        assert!(stale_back.is_empty());
        assert!(!cache.rejected);
    }

    #[test]
    fn resetting_for_a_new_file_ignores_old_replies() {
        let mut cache = SeekDiskCache::default();
        cache.reset_engine(true);
        cache.set_target_active(true, |_value| {}, |_enable| Ok(12));
        cache.reset_file();
        let mut back = Vec::new();
        cache.on_set_reply(12, Some("old file".into()), |value| {
            back.push(value.to_string());
        });
        assert!(back.is_empty());
        assert!(!cache.rejected);
    }
}
