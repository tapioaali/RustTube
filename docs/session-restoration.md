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

At startup a valid nonempty snapshot shows **Restore previous session** and
**Start fresh**. Escape/close/background click is **Decide later**: the prompt
is suppressed for that run, the snapshot stays pending, and a visible Restore
banner remains. Restore recreates inert placeholder descriptors (including the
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
- **#148 play-on-open** is not present on this base. Restored descriptors use
  the dedicated explicit Play path (`play_restored_tab`) regardless of the
  ordinary open policy; #148 should keep that boundary for restored/playlist
  tabs.
