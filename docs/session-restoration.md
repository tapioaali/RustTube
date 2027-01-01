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
- **#148 play-on-open** adds `Settings::play_videos_automatically_when_opened`
  (default on). When off, ordinary video opens create inert pending placeholders
  (thumbnail, Play control, retained video ID/playlist/launch timestamp) without
  constructing a `WatchPage`, resolving streams or loading mpv until explicit
  Play. Pending state is tab/history metadata, not inferred from `Player.video`.
  Restored descriptors keep the dedicated explicit Play path
  (`play_restored_tab`, ledger/clamp/replay rules) regardless of the ordinary
  open policy; next-video, queue, Next/Previous and explicit playlist playback
  remain explicit continuations and are not intercepted.
