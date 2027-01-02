# Session restoration and local playback positions (#150)

Normal-mode video tabs and the shared local playback-position ledger live in
`rusttube.db`:

- `session_snapshot`: one row holding a versioned JSON snapshot
  (`version`, `generation`, ordered `tabs`, `selected_tab_key`). Tabs contain a
  stable key, validated video ID, optional safe playlist context/title, bounded
  title and pin flag. Raw URLs, launch `start` values, player state, credentials
  and tokens are never stored. Preferences remain in `Settings`.
- `playback_positions`: one row per canonical video ID (`position`, optional
  `duration`, `updated_at`). Missing means unknown; zero is valid. The legacy
  `history.progress` column remains a history projection; remote history merges
  never write this ledger. Clearing watch history also clears the ledger.

All session writes go through the ordered, coalescing writer in `src/session.rs`
on a dedicated SQLite connection with `PRAGMA synchronous=FULL`. Structural
snapshots commit with 250 ms minimum spacing and a 1 s maximum latency from the
first dirty edit; periodic playback checkpoints are sampled at most once per
5 wall-clock seconds, with prompt forced samples on seek completion, pause,
end, close, engine eviction and quit. Replace/discard/flush operations use
acknowledged barriers, and a generation floor prevents stale queued snapshots
from resurrecting discarded state. Corrupt and future-version snapshots are not
offered and are not overwritten by an older reader.

Local-ledger checkpoints (and clearing the ledger with watch history) are gated
by the existing `history_enabled` setting and Incognito, matching the history
projection: with history disabled or Incognito active no checkpoints are
written, and restored descriptors fall back to starting at the beginning.
Duplicate engines for one video ID arbitrate checkpoint ownership in memory: the
most recently foregrounded or explicitly played engine owns writes, a stale
background token is rejected both when queued and when the writer commits, and
paused-resume reconciliation only accepts a newer external ledger update for the
current owner. Restored offsets without duration metadata also use the history
row's duration only as a clamp hint and are re-clamped when the real stream
duration resolves.

At startup a valid nonempty snapshot shows **Restore previous session?** with
**Yes** focused by default (Enter confirms) and **No** to start fresh.
Escape and backdrop clicks leave the prompt open. **Always restore previous
session if available** is off by default and can be changed in the prompt or
Settings. It applies to future starts; when enabled, restoration skips the
prompt. Incognito suppresses both prompting and automatic restoration.
Restore recreates inert placeholder descriptors (including the
selected tab by stable key), appends tabs opened while undecided, and never
creates a `WatchPage`, player engine or media fetch until explicit Play. Start
fresh atomically replaces the snapshot while retaining permanent pins. The UI
supports at least 30 descriptors (`MAX_TABS = 64`); background playback engines
remain separately bounded.

## Integration boundaries

- **#146 playlist-as-tabs** is not implemented on this base. `src/session.rs`
  exposes reusable snapshot validation, `SessionWriter`, position-ledger and
  `restore_action` APIs for it. There is no playlist edit call path in startup
  or refresh. Playlist-mode acceptance remains blocked until #146 is integrated;
  a future reconciliation must verify session identity/playlist generation,
  preserve server order and duplicates, treat failures as failures rather than
  empty playlists, and keep manual opens from mutating membership.
- **#148 play-on-open** originally added the binary
  `Settings::play_videos_automatically_when_opened` preference. Deferred opens
  create inert pending placeholders (thumbnail, Play control, retained video
  ID/playlist/launch timestamp) without constructing a `WatchPage`, resolving
  streams or loading mpv until explicit Play. Pending state is tab/history
  metadata, not inferred from `Player.video`. Pending Play paths keep the
  dedicated restored ledger/clamp/replay rules (`play_restored_tab`) and
  ordinary pending resume rules; next-video, queue, Next/Previous and explicit
  playlist playback remain explicit continuations and are not intercepted.
- **#159 paused-page loading** replaces the binary preference with
  `Settings::video_open_mode`: `automatic` (play immediately, the default for a
  missing preference), `paused-page` (load the normal watch page, metadata,
  description, recommendations and lazy comments with a usable paused player and
  prepared media where supported), or `deferred` (the #148 thumbnail-only
  placeholder). Loading migrates the legacy boolean without changing current
  behavior: `true -> automatic`, `false -> deferred`; paused-page is opt-in. The
  new enum value wins over a conflicting legacy boolean, malformed neighboring
  fields are still salvaged one by one, and serialization writes only
  `video_open_mode`. Both the JSON settings file and legacy database settings go
  through `settings_from_value`. `autoplay_next` remains independent.
  Ordinary foreground/startup Watch opens obey the mode. In paused-page mode,
  background, playlist, restored and notification tabs stay lightweight until
  first activated (notification background video/Shorts tabs still never switch
  or activate, #157). Activating a restored/pending Watch placeholder after the
  restore prompt is resolved materializes only that tab paused, preserving
  playlist context, deep-link timestamps, restored ledger position/clamp and
  near-end Replay semantics; inactive placeholders remain inert. Shared
  displacement and independent engine eviction/restore carry pause intent, the
  restored launch policy (raw offset awaiting metadata clamp and near-end Replay
  hold), whether the tab is still an unplayed prepared page, and the explicit
  prepared position (including raw zero; unresolved positions keep the route
  timestamp/ledger policy) without double preparation. Restored tabs reload
  through the restored-paused path so stale-long offsets still clamp and held
  Replay survives return and Play; ordinary already-played paused tabs reload as
  ordinary paused playback so deliberate paused seeks persist on quit/close.
  Shared-player ownership is tracked per tab, so switching between tabs that show
  the same video ID restores the destination's own position, pause state,
  prepared-origin state and restored Replay policy instead of reusing the
  outgoing tab's engine state. A fresh paused same-video tab taking over the
  shared engine initializes its own dormant prepared launch state, clearing the
  previous tab's EOF/Replay and progress policy, retires the outgoing tab's
  remote playback report (finishing an already-started report) and attaches a
  fresh reporter that stays dormant through takeover pause/seek until the new
  page plays. A timestamp-less takeover of an already-resolved shared engine
  captures its effective position (prepared launch offset or loaded clock) so a
  later displacement/return keeps that paused position; only a still-unresolved
  lookup leaves the position unset for route/ledger policy. A metadata lookup
  still pending from the outgoing tab resolves the
  latest authoritative takeover/seek position instead of the outgoing tab's
  captured start. Restored offsets whose first
  metadata lookup still has an unusable duration remain pending across
  displacement/eviction so a later known duration can still clamp them and hold
  Replay, but an explicit seek supersedes any still-pending restored offset and
  Replay intent so stale restored policy cannot override the seek on reload.
  Explicit Play, playlist Play All/Shuffle and ended/queue continuations still
  play normally. Prepared loads pass `pause=yes` into the first `loadfile`, keep
  the pause through retry/fallback/stale-stream/renderer recovery and ignore
  stale unpause events until explicit Play. Pending media-session metadata is
  cleared when a paused page takes over the selected tab. Hover stream prefetch
  remains automatic-only; autoplay-next prefetch warming waits for actual
  ready, unpaused, non-buffering playback in paused-page mode, counts only active
  playback time toward the eight-second delay, cancels on error/eof/unload or a
  cached/inactive page, and rechecks active playback after the delay. The timer
  is armed by active playback transitions and does not run while waiting for
  Play, paused, or buffering. The watch page still computes and honors the
  candidate at end. An unavailable playlist entry on an
  unplayed prepared paused page keeps its error visible, retains the pending
  queue continuation even when no successor exists yet, and does not schedule or
  run the delayed next-entry timer while the prepared pause remains unreleased;
  explicit Play consumes that retained state and schedules the usual delayed
  continuation. A lookup that fails before a playlist watch link has initialized
  its queue still retains the failed load and entry identity; that load's own
  playlist response can establish the queue association once, while unrelated
  queue or load replacement invalidates it. A same-video shared-player takeover
  invalidates the outgoing launch's pending continuation and timer. If the
  destination adopts the failed media, it establishes its own continuation
  against its playlist. The continuation identifies the failed load and queue
  entry instead of storing a numeric queue index: when it
  fires it resolves the current entry position and successor from the live
  queue, so a playlist page appended after the failure or a queue move after
  Play but before the timer deadline is honored, while replacing the load,
  queue generation or entry invalidates it. History side effects are deliberate: preparing a paused page
  records/refreshes the watch-history metadata entry, but progress/ledger writes,
  remote playback reports and SponsorBlock actions stay dormant until explicit
  Play, so an existing resume position cannot be overwritten during preparation.
