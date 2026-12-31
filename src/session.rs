//! Crash-safe normal-tab session snapshots and the shared local playback-position ledger.
//!
//! The snapshot contains only validated video descriptors (never raw URLs, tokens or
//! player state). Preferences stay in `Settings`. One ordered, coalescing writer owns
//! all session writes on a dedicated connection with `synchronous=FULL`.
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

pub const SESSION_VERSION: u32 = 1;
/// Upper bound for descriptors read from or written to a snapshot. The UI keeps
/// at least 30 ordinary video tabs; background playback engines remain separately bounded.
pub const MAX_SESSION_TABS: usize = 200;
pub const WRITER_MIN_COMMIT: Duration = Duration::from_millis(250);
pub const WRITER_MAX_LATENCY: Duration = Duration::from_millis(1000);
pub const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(5);
const SNAPSHOT_ROW: i64 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTab {
    pub key: String,
    pub video_id: String,
    #[serde(default)]
    pub playlist: Option<String>,
    #[serde(default)]
    pub playlist_title: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub version: u32,
    pub generation: u64,
    pub tabs: Vec<SessionTab>,
    pub selected_tab_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LoadedSnapshot {
    Missing,
    Valid(SessionSnapshot),
    Corrupt(String),
    Unsupported(u32),
}

impl LoadedSnapshot {
    pub fn snapshot(&self) -> Option<&SessionSnapshot> {
        match self {
            LoadedSnapshot::Valid(s) => Some(s),
            _ => None,
        }
    }

    /// A valid, nonempty snapshot is the only state that should offer restoration.
    pub fn offerable(&self) -> Option<&SessionSnapshot> {
        self.snapshot().filter(|s| !s.tabs.is_empty())
    }

    pub fn writes_allowed(&self) -> bool {
        !matches!(self, LoadedSnapshot::Unsupported(_) | LoadedSnapshot::Corrupt(_))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocalPosition {
    pub seconds: f64,
    pub duration: Option<f64>,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RestoreAction {
    Start,
    Seek(f64),
    /// The saved offset was at the end of a known-duration video. Offer Replay at
    /// the clamped end instead of auto-advancing.
    ReplayAtEnd(f64),
}

pub fn valid_video_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

pub fn valid_playlist_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
}

pub fn clean_text(raw: &str, max_chars: usize) -> Option<String> {
    let mut out = String::new();
    let mut last_space = false;
    for ch in raw.chars() {
        if out.chars().count() >= max_chars {
            break;
        }
        let ch = if ch.is_control() { ' ' } else { ch };
        if ch.is_whitespace() {
            if !last_space && !out.is_empty() {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    let out = out.trim().to_string();
    (!out.is_empty()).then_some(out)
}

fn clean_key(raw: &str) -> Option<String> {
    let raw = raw.trim();
    (!raw.is_empty()
        && raw.len() <= 160
        && raw.chars().all(|c| !c.is_control() && !c.is_whitespace()))
    .then(|| raw.to_string())
}

pub fn canonical_watch_url(video_id: &str) -> Option<String> {
    valid_video_id(video_id).then(|| format!("https://www.youtube.com/watch?v={video_id}"))
}

fn clean_tab(tab: &SessionTab, fallback_index: usize) -> Option<SessionTab> {
    if !valid_video_id(&tab.video_id) {
        return None;
    }
    let key = clean_key(&tab.key).unwrap_or_else(|| format!("tab-{fallback_index}-{}", tab.video_id));
    let playlist = tab
        .playlist
        .as_deref()
        .map(str::trim)
        .filter(|p| valid_playlist_id(p))
        .map(str::to_string);
    let playlist_title = tab.playlist_title.as_deref().and_then(|t| clean_text(t, 200));
    let title = tab.title.as_deref().and_then(|t| clean_text(t, 300));
    Some(SessionTab {
        key,
        video_id: tab.video_id.clone(),
        playlist,
        playlist_title,
        title,
        pinned: tab.pinned,
    })
}

/// Validates and repairs a snapshot deterministically: invalid entries are dropped,
/// duplicate keys are renamed, selection falls back to the first remaining tab.
pub fn sanitize_snapshot(mut snapshot: SessionSnapshot) -> SessionSnapshot {
    snapshot.version = SESSION_VERSION;
    let mut tabs = Vec::new();
    let mut keys = HashSet::new();
    let mut pinned_videos = HashSet::new();
    for (i, tab) in snapshot.tabs.iter().enumerate() {
        let Some(mut tab) = clean_tab(tab, i) else { continue };
        if tabs.len() >= MAX_SESSION_TABS {
            break;
        }
        if !keys.insert(tab.key.clone()) {
            let mut n = 2usize;
            loop {
                let candidate = format!("{}-{n}", tab.key);
                if keys.insert(candidate.clone()) {
                    tab.key = candidate;
                    break;
                }
                n += 1;
            }
        }
        if tab.pinned && !pinned_videos.insert(tab.video_id.clone()) {
            tab.pinned = false;
        }
        tabs.push(tab);
    }
    // `None` is the intentional non-video-selected / Home fallback. An invalid
    // explicit selection is repaired deterministically to the first remaining tab.
    let selected = match snapshot.selected_tab_key.as_deref() {
        None => None,
        Some(raw) => clean_key(raw)
            .filter(|key| keys.contains(key))
            .or_else(|| tabs.first().map(|t| t.key.clone())),
    };
    SessionSnapshot {
        version: SESSION_VERSION,
        generation: snapshot.generation,
        tabs,
        selected_tab_key: selected,
    }
}

pub fn parse_snapshot(raw: &str) -> LoadedSnapshot {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return LoadedSnapshot::Corrupt("invalid snapshot JSON".into());
    };
    validate_snapshot_value(value)
}

pub fn validate_snapshot_value(value: Value) -> LoadedSnapshot {
    let Some(obj) = value.as_object() else {
        return LoadedSnapshot::Corrupt("snapshot is not an object".into());
    };
    let Some(version) = obj.get("version").and_then(Value::as_u64) else {
        return LoadedSnapshot::Corrupt("snapshot has no version".into());
    };
    if version > SESSION_VERSION as u64 {
        return LoadedSnapshot::Unsupported(version as u32);
    }
    if version != SESSION_VERSION as u64 {
        return LoadedSnapshot::Corrupt(format!("unsupported snapshot version {version}"));
    }
    let generation = obj.get("generation").and_then(Value::as_u64).unwrap_or(0);
    let selected_tab_key = obj
        .get("selected_tab_key")
        .and_then(Value::as_str)
        .map(str::to_string);
    let Some(tabs_value) = obj.get("tabs").and_then(Value::as_array) else {
        return LoadedSnapshot::Corrupt("snapshot tabs are missing".into());
    };
    let mut tabs = Vec::new();
    for (i, item) in tabs_value.iter().enumerate() {
        let Some(o) = item.as_object() else { continue };
        let Some(video_id) = o.get("video_id").and_then(Value::as_str) else { continue };
        if !valid_video_id(video_id) {
            continue;
        }
        let key = o
            .get("key")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("tab-{i}-{video_id}"));
        let playlist = o
            .get("playlist")
            .and_then(Value::as_str)
            .filter(|p| valid_playlist_id(p))
            .map(str::to_string);
        let playlist_title = o.get("playlist_title").and_then(Value::as_str).and_then(|t| clean_text(t, 200));
        let title = o.get("title").and_then(Value::as_str).and_then(|t| clean_text(t, 300));
        let pinned = o.get("pinned").and_then(Value::as_bool).unwrap_or(false);
        tabs.push(SessionTab {
            key,
            video_id: video_id.to_string(),
            playlist,
            playlist_title,
            title,
            pinned,
        });
    }
    LoadedSnapshot::Valid(sanitize_snapshot(SessionSnapshot {
        version: SESSION_VERSION,
        generation,
        tabs,
        selected_tab_key,
    }))
}

pub fn load_snapshot_from(conn: &Connection) -> LoadedSnapshot {
    let raw: Option<String> = match conn
        .query_row("SELECT json FROM session_snapshot WHERE id=?1", [SNAPSHOT_ROW], |r| r.get(0))
    {
        Ok(raw) => Some(raw),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => return LoadedSnapshot::Corrupt(format!("could not read snapshot: {e}")),
    };
    match raw {
        Some(raw) => parse_snapshot(&raw),
        None => LoadedSnapshot::Missing,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteOutcome {
    Written,
    DroppedStale,
}

#[derive(Debug)]
pub enum SnapshotWriteError {
    Unsupported(u32),
    Unreadable,
    Stale,
    Other(String),
}

impl std::fmt::Display for SnapshotWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SnapshotWriteError::Unsupported(v) => write!(f, "snapshot version {v} is newer than this app"),
            SnapshotWriteError::Unreadable => write!(f, "existing snapshot is unreadable"),
            SnapshotWriteError::Stale => write!(f, "snapshot generation is stale"),
            SnapshotWriteError::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SnapshotWriteError {}

fn check_existing_snapshot(tx: &rusqlite::Transaction<'_>, incoming_generation: u64) -> std::result::Result<(), SnapshotWriteError> {
    let existing: Option<String> = tx
        .query_row("SELECT json FROM session_snapshot WHERE id=?1", [SNAPSHOT_ROW], |r| r.get(0))
        .optional()
        .map_err(|e| SnapshotWriteError::Other(e.to_string()))?;
    let Some(raw) = existing else { return Ok(()) };
    match parse_snapshot(&raw) {
        LoadedSnapshot::Unsupported(v) => Err(SnapshotWriteError::Unsupported(v)),
        LoadedSnapshot::Corrupt(_) => Err(SnapshotWriteError::Unreadable),
        LoadedSnapshot::Valid(existing) if existing.generation > incoming_generation => Err(SnapshotWriteError::Stale),
        _ => Ok(()),
    }
}

fn write_snapshot_tx(tx: &rusqlite::Transaction<'_>, snapshot: &SessionSnapshot) -> std::result::Result<(), SnapshotWriteError> {
    check_existing_snapshot(tx, snapshot.generation)?;
    let normalized = sanitize_snapshot(snapshot.clone());
    let json = serde_json::to_string(&normalized).map_err(|e| SnapshotWriteError::Other(e.to_string()))?;
    let now = chrono::Utc::now().timestamp_millis();
    tx.execute(
        "INSERT INTO session_snapshot(id, generation, json, updated_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET generation=excluded.generation, json=excluded.json, updated_at=excluded.updated_at",
        params![SNAPSHOT_ROW, normalized.generation as i64, json, now],
    )
    .map_err(|e| SnapshotWriteError::Other(e.to_string()))?;
    Ok(())
}

/// Direct transactional snapshot write (used by migrations/tests; the app uses the writer).
pub fn write_snapshot_to(conn: &mut Connection, snapshot: &SessionSnapshot) -> std::result::Result<(), SnapshotWriteError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| SnapshotWriteError::Other(e.to_string()))?;
    write_snapshot_tx(&tx, snapshot)?;
    tx.commit().map_err(|e| SnapshotWriteError::Other(e.to_string()))?;
    Ok(())
}

pub fn empty_snapshot(generation: u64) -> SessionSnapshot {
    SessionSnapshot { version: SESSION_VERSION, generation, tabs: Vec::new(), selected_tab_key: None }
}

pub fn load_position_from(conn: &Connection, video_id: &str) -> Option<LocalPosition> {
    if !valid_video_id(video_id) {
        return None;
    }
    conn.query_row(
        "SELECT position, duration, updated_at FROM playback_positions WHERE video_id=?1",
        [video_id],
        |r| {
            Ok(LocalPosition {
                seconds: r.get::<_, f64>(0)?,
                duration: r.get::<_, Option<f64>>(1)?,
                updated_at: r.get::<_, i64>(2)?,
            })
        },
    )
    .optional()
    .ok()
    .flatten()
    .map(|pos| LocalPosition {
        seconds: if pos.seconds.is_finite() && pos.seconds >= 0.0 { pos.seconds } else { 0.0 },
        duration: pos.duration.filter(|d| d.is_finite() && *d > 0.0),
        updated_at: pos.updated_at,
    })
}

pub fn write_position_to(
    conn: &mut Connection,
    video_id: &str,
    seconds: f64,
    duration: Option<f64>,
    updated_at: i64,
) -> Result<bool> {
    if !valid_video_id(video_id) || !seconds.is_finite() || seconds < 0.0 {
        return Ok(false);
    }
    let duration = duration.filter(|d| d.is_finite() && *d > 0.0);
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO playback_positions(video_id, position, duration, updated_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(video_id) DO UPDATE SET position=excluded.position,
             duration=COALESCE(excluded.duration, playback_positions.duration),
             updated_at=excluded.updated_at",
        params![video_id, seconds, duration, updated_at],
    )?;
    tx.commit()?;
    Ok(true)
}

pub fn clear_positions_to(conn: &mut Connection) -> Result<()> {
    conn.execute("DELETE FROM playback_positions", [])?;
    Ok(())
}

/// Prunes very old ledger rows. Closing a tab or removing a playlist item does not
/// delete a position; only explicit history clearing does.
pub fn prune_positions_to(conn: &mut Connection, now_ms: i64, max_age_days: i64, max_rows: usize) -> Result<usize> {
    let cutoff = now_ms.saturating_sub(max_age_days.max(1) * 24 * 60 * 60 * 1000);
    let age_removed = conn.execute("DELETE FROM playback_positions WHERE updated_at < ?1", [cutoff])?;
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM playback_positions", [], |r| r.get(0))?;
    let mut extra = 0;
    if count > max_rows as i64 {
        let remove = count - max_rows as i64;
        extra = conn.execute(
            "DELETE FROM playback_positions WHERE video_id IN (
                SELECT video_id FROM playback_positions ORDER BY updated_at ASC, video_id ASC LIMIT ?1
            )",
            [remove],
        )?;
    }
    Ok(age_removed + extra)
}

/// Chooses the restored offset from the local ledger. Unlike the legacy resume path,
/// near-start offsets are valid and near-end offsets are clamped and reported as Replay.
pub fn restore_action(position: Option<LocalPosition>, duration_hint: Option<f64>, live: bool) -> RestoreAction {
    if live {
        return RestoreAction::Start;
    }
    let Some(position) = position else { return RestoreAction::Start };
    if !position.seconds.is_finite() || position.seconds < 0.0 {
        return RestoreAction::Start;
    }
    let trusted_duration = position
        .duration
        .filter(|d| d.is_finite() && *d > 0.0)
        .or_else(|| duration_hint.filter(|d| d.is_finite() && *d > 0.0));
    let clamped = trusted_duration.map(|d| position.seconds.clamp(0.0, d)).unwrap_or(position.seconds);
    if let Some(d) = trusted_duration {
        if d > 0.0 && clamped > 0.0 && clamped >= d - 1.0 {
            return RestoreAction::ReplayAtEnd(d);
        }
    }
    RestoreAction::Seek(clamped)
}

/// Identifies one foreground/control ownership claim for a video's checkpoints.
/// A later claim (another tab/engine foregrounded for the same video) invalidates
/// older tokens so stale background samples cannot overwrite the ledger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckpointToken {
    owner: u64,
    epoch: u64,
}

/// Checkpoint ownership per video. The most recently foregrounded or explicitly
/// controlled engine owns writes; another engine may only claim a video that
/// currently has no owner (for example a background player with a unique video).
#[derive(Default)]
pub struct CheckpointOwners {
    current: HashMap<String, CheckpointToken>,
    next_epoch: u64,
}

impl CheckpointOwners {
    pub fn foreground(&mut self, video_id: &str, owner: u64) -> Option<CheckpointToken> {
        if !valid_video_id(video_id) {
            return None;
        }
        self.next_epoch = self.next_epoch.wrapping_add(1).max(1);
        let token = CheckpointToken { owner, epoch: self.next_epoch };
        self.current.insert(video_id.to_string(), token);
        Some(token)
    }

    pub fn claim_if_unowned(&mut self, video_id: &str, owner: u64) -> Option<CheckpointToken> {
        if !valid_video_id(video_id) {
            return None;
        }
        if let Some(token) = self.current.get(video_id).copied() {
            return (token.owner == owner).then_some(token);
        }
        self.foreground(video_id, owner)
    }

    pub fn release(&mut self, video_id: &str, owner: u64) {
        if self.current.get(video_id).is_some_and(|token| token.owner == owner) {
            self.current.remove(video_id);
        }
    }

    pub fn token(&self, video_id: &str, owner: u64) -> Option<CheckpointToken> {
        self.current.get(video_id).copied().filter(|token| token.owner == owner)
    }

    pub fn is_active(&self, video_id: &str, token: CheckpointToken) -> bool {
        self.current.get(video_id) == Some(&token)
    }

    /// True only when another engine has taken ownership of the video. A released
    /// (stopped/closed/quit) owner leaves no entry, so its final queued checkpoint
    /// may still commit unless a newer owner supersedes it first.
    pub fn is_superseded(&self, video_id: &str, token: CheckpointToken) -> bool {
        self.current.get(video_id).is_some_and(|current| *current != token)
    }
}

static CHECKPOINT_OWNERS: OnceLock<Mutex<CheckpointOwners>> = OnceLock::new();

fn checkpoint_owners() -> std::sync::MutexGuard<'static, CheckpointOwners> {
    CHECKPOINT_OWNERS
        .get_or_init(|| Mutex::new(CheckpointOwners::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub fn checkpoint_foreground(video_id: &str, owner: u64) -> Option<CheckpointToken> {
    checkpoint_owners().foreground(video_id, owner)
}

pub fn checkpoint_claim_if_unowned(video_id: &str, owner: u64) -> Option<CheckpointToken> {
    checkpoint_owners().claim_if_unowned(video_id, owner)
}

pub fn checkpoint_release(video_id: &str, owner: u64) {
    checkpoint_owners().release(video_id, owner);
}

pub fn checkpoint_token(video_id: &str, owner: u64) -> Option<CheckpointToken> {
    checkpoint_owners().token(video_id, owner)
}

pub fn checkpoint_token_active(video_id: &str, token: CheckpointToken) -> bool {
    checkpoint_owners().is_active(video_id, token)
}

pub fn checkpoint_token_superseded(video_id: &str, token: CheckpointToken) -> bool {
    checkpoint_owners().is_superseded(video_id, token)
}

/// Wall-clock throttle for periodic playback checkpoints. Force samples (pause,
/// seek completion, end, close, eviction, quit) bypass the interval.
#[derive(Default)]
pub struct CheckpointThrottle {
    last: HashMap<String, Instant>,
}

impl CheckpointThrottle {
    pub fn allow(&mut self, video_id: &str, now: Instant, force: bool, interval: Duration) -> bool {
        if force {
            self.last.insert(video_id.to_string(), now);
            return true;
        }
        match self.last.get(video_id) {
            Some(last) if now.saturating_duration_since(*last) < interval => false,
            _ => {
                self.last.insert(video_id.to_string(), now);
                true
            }
        }
    }
}

/// Restore plan: restored descriptors keep their server order; newly opened tabs
/// staged while undecided are appended after them. Selection uses stable tab keys.
pub fn restore_plan(snapshot: &SessionSnapshot, staged: &[SessionTab]) -> (Vec<SessionTab>, Option<usize>) {
    let snapshot = sanitize_snapshot(snapshot.clone());
    let mut tabs = snapshot.tabs;
    let mut keys: HashSet<String> = tabs.iter().map(|t| t.key.clone()).collect();
    for tab in staged {
        let Some(mut tab) = clean_tab(tab, tabs.len()) else { continue };
        if !keys.insert(tab.key.clone()) {
            let base = tab.key.clone();
            let mut n = 2usize;
            loop {
                let candidate = format!("{base}-new{n}");
                if keys.insert(candidate.clone()) {
                    tab.key = candidate;
                    break;
                }
                n += 1;
            }
        }
        tabs.push(tab);
    }
    let selected = snapshot
        .selected_tab_key
        .as_deref()
        .and_then(|key| tabs.iter().position(|t| t.key == key));
    (tabs, selected)
}

/// Builds the Start fresh snapshot: permanent pinned video tabs are retained and
/// current-run ordinary video tabs replace the old unpinned membership.
pub fn start_fresh_snapshot(
    prior: &SessionSnapshot,
    _first_owner: &[(String, SessionTab)],
    current_run: &[SessionTab],
    active_key: Option<&str>,
    generation: u64,
) -> SessionSnapshot {
    let mut tabs: Vec<SessionTab> = Vec::new();
    let mut by_video: HashMap<String, usize> = HashMap::new();
    let mut keys = HashSet::new();
    // first_owner contains non-video pins only as their original slots; pinned video
    // tabs are represented by the snapshot tabs flagged pinned.
    for tab in prior.tabs.iter().filter(|t| t.pinned) {
        let Some(tab) = clean_tab(tab, tabs.len()) else { continue };
        if let Some(&idx) = by_video.get(&tab.video_id) {
            tabs[idx].pinned = true;
            continue;
        }
        let mut tab = tab;
        if !keys.insert(tab.key.clone()) {
            let mut n = 2usize;
            loop {
                let candidate = format!("{}-pin{n}", tab.key);
                if keys.insert(candidate.clone()) {
                    tab.key = candidate;
                    break;
                }
                n += 1;
            }
        }
        by_video.insert(tab.video_id.clone(), tabs.len());
        tabs.push(tab);
    }
    for tab in current_run {
        let Some(mut tab) = clean_tab(tab, tabs.len()) else { continue };
        if let Some(&idx) = by_video.get(&tab.video_id) {
            if tab.pinned {
                tabs[idx].pinned = true;
            }
            // One owner per video: never create a duplicate pinned/restored tab.
            continue;
        }
        if !keys.insert(tab.key.clone()) {
            let base = tab.key.clone();
            let mut n = 2usize;
            loop {
                let candidate = format!("{base}-new{n}");
                if keys.insert(candidate.clone()) {
                    tab.key = candidate;
                    break;
                }
                n += 1;
            }
        }
        by_video.insert(tab.video_id.clone(), tabs.len());
        tabs.push(tab);
    }
    let selected = active_key
        .filter(|key| tabs.iter().any(|t| t.key == *key))
        .map(str::to_string);
    sanitize_snapshot(SessionSnapshot { version: SESSION_VERSION, generation, tabs, selected_tab_key: selected })
}

/// Migrates legacy `kv("pinned_tabs")` video routes into stable pinned snapshot
/// records, preserving non-video pins in `kv`. Runs inside one transaction; repeated
/// calls are safe and leave future/corrupt snapshots untouched.
pub fn migrate_legacy_pinned_tabs(conn: &mut Connection) -> Result<()> {
    if conn
        .query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_snapshot'", [], |_| Ok(()))
        .optional()?
        .is_none()
    {
        return Ok(());
    }
    let raw_kv: Option<String> = conn
        .query_row("SELECT value FROM kv WHERE key='pinned_tabs'", [], |r| r.get(0))
        .optional()?;
    let Some(raw_kv) = raw_kv else { return Ok(()) };
    let Ok(encoded) = serde_json::from_str::<String>(&raw_kv) else { return Ok(()) };
    let Ok(routes) = serde_json::from_str::<Vec<Value>>(&encoded) else { return Ok(()) };
    let mut non_video = Vec::new();
    let mut video_pins: Vec<(String, Option<String>)> = Vec::new();
    for route in routes {
        let mut handled = false;
        if let Some(obj) = route.as_object() {
            if let Some(watch) = obj.get("Watch").and_then(Value::as_object) {
                handled = true;
                if let Some(id) = watch.get("id").and_then(Value::as_str).filter(|id| valid_video_id(id)) {
                    let playlist = watch
                        .get("playlist")
                        .and_then(Value::as_str)
                        .filter(|p| valid_playlist_id(p))
                        .map(str::to_string);
                    video_pins.push((id.to_string(), playlist));
                }
            }
        }
        if !handled {
            non_video.push(route);
        }
    }
    if video_pins.is_empty() {
        return Ok(());
    }
    let existing = load_snapshot_from(conn);
    let base = match &existing {
        LoadedSnapshot::Unsupported(_) | LoadedSnapshot::Corrupt(_) => return Ok(()),
        LoadedSnapshot::Valid(s) => s.clone(),
        LoadedSnapshot::Missing => SessionSnapshot {
            version: SESSION_VERSION,
            generation: 0,
            tabs: Vec::new(),
            selected_tab_key: None,
        },
    };
    let mut snapshot = sanitize_snapshot(base);
    let mut changed = false;
    let mut keys: HashSet<String> = snapshot.tabs.iter().map(|t| t.key.clone()).collect();
    for (video_id, playlist) in video_pins.into_iter().rev() {
        if let Some(existing) = snapshot.tabs.iter_mut().find(|t| t.video_id == video_id) {
            if !existing.pinned {
                existing.pinned = true;
                changed = true;
            }
            continue;
        }
        let base_key = format!("pin-{video_id}");
        let mut key = base_key.clone();
        let mut n = 2usize;
        while !keys.insert(key.clone()) {
            key = format!("{base_key}-{n}");
            n += 1;
        }
        snapshot.tabs.insert(0, SessionTab {
            key,
            video_id,
            playlist,
            playlist_title: None,
            title: None,
            pinned: true,
        });
        changed = true;
    }
    if snapshot.selected_tab_key.is_none() {
        snapshot.selected_tab_key = snapshot.tabs.first().map(|t| t.key.clone());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if changed || existing == LoadedSnapshot::Missing {
        snapshot.generation = snapshot.generation.saturating_add(1).max(1);
        write_snapshot_tx(&tx, &snapshot).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    }
    if non_video.is_empty() {
        tx.execute("DELETE FROM kv WHERE key='pinned_tabs'", [])?;
    } else {
        let routes_json = serde_json::to_string(&Value::Array(non_video))?;
        let stored = serde_json::to_string(&routes_json)?;
        tx.execute(
            "INSERT INTO kv(key, value) VALUES ('pinned_tabs', ?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [stored],
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[derive(Default)]
pub struct WriterStats {
    pub snapshot_commits: AtomicU64,
    pub position_batches: AtomicU64,
    pub position_rows: AtomicU64,
}

impl WriterStats {
    pub fn snapshot_commits(&self) -> u64 {
        self.snapshot_commits.load(Ordering::Relaxed)
    }
    pub fn position_batches(&self) -> u64 {
        self.position_batches.load(Ordering::Relaxed)
    }
    pub fn position_rows(&self) -> u64 {
        self.position_rows.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WriterConfig {
    pub min_commit: Duration,
    pub max_latency: Duration,
    pub retry_delay: Duration,
}

impl Default for WriterConfig {
    fn default() -> Self {
        Self { min_commit: WRITER_MIN_COMMIT, max_latency: WRITER_MAX_LATENCY, retry_delay: Duration::from_millis(200) }
    }
}

struct PendingPosition {
    seconds: f64,
    duration: Option<f64>,
    updated_at: i64,
    token: Option<CheckpointToken>,
}

#[derive(Default)]
struct WriterState {
    snapshot: Option<SessionSnapshot>,
    snapshot_first: Option<Instant>,
    positions: BTreeMap<String, PendingPosition>,
    positions_first: Option<Instant>,
    last_commit: Option<Instant>,
    retry_after: Option<Instant>,
    floor_generation: u64,
}

fn next_due(first: Option<Instant>, last_commit: Option<Instant>, config: WriterConfig) -> Option<Instant> {
    let first = first?;
    let allowed = match last_commit {
        Some(last) => (last + config.min_commit).max(first),
        None => first,
    };
    Some(allowed.min(first + config.max_latency))
}

fn combined_due(state: &WriterState, config: WriterConfig) -> Option<Instant> {
    let a = next_due(state.snapshot_first, state.last_commit, config);
    let b = next_due(state.positions_first, state.last_commit, config);
    let due = match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }?;
    Some(match state.retry_after {
        Some(retry) => due.max(retry),
        None => due,
    })
}

enum CommitOutcome {
    Clean,
    Stale,
    SnapshotError(SnapshotWriteError),
    Io(String),
}

fn commit_state(conn: &mut Connection, state: &mut WriterState, stats: &WriterStats) -> CommitOutcome {
    let snapshot = state.snapshot.clone();
    let positions = std::mem::take(&mut state.positions);
    let had_positions = !positions.is_empty();
    let mut wrote_snapshot = false;
    if let Some(snap) = snapshot {
        if snap.generation < state.floor_generation {
            state.snapshot = None;
            state.snapshot_first = None;
        } else {
            let result = (|| -> std::result::Result<(), SnapshotWriteError> {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| SnapshotWriteError::Other(e.to_string()))?;
                write_snapshot_tx(&tx, &snap)?;
                tx.commit().map_err(|e| SnapshotWriteError::Other(e.to_string()))?;
                Ok(())
            })();
            match result {
                Ok(()) => {
                    wrote_snapshot = true;
                    state.snapshot = None;
                    state.snapshot_first = None;
                }
                Err(SnapshotWriteError::Stale) => {
                    state.snapshot = None;
                    state.snapshot_first = None;
                    // Stale snapshots must never overwrite a newer generation.
                    if positions.is_empty() {
                        state.retry_after = None;
                        return CommitOutcome::Stale;
                    }
                }
                Err(e @ (SnapshotWriteError::Unsupported(_) | SnapshotWriteError::Unreadable)) => {
                    state.snapshot = None;
                    state.snapshot_first = None;
                    // Still commit independent ledger positions.
                    let position_result = commit_positions(conn, &positions, stats);
                    state.retry_after = None;
                    match position_result {
                        Ok(()) => {
                            if had_positions {
                                state.positions_first = None;
                                state.last_commit = Some(Instant::now());
                            }
                        }
                        Err(err) => {
                            state.positions = positions;
                            state.retry_after = Some(Instant::now() + WRITER_RETRY_IO);
                            return CommitOutcome::Io(err);
                        }
                    }
                    return CommitOutcome::SnapshotError(e);
                }
                Err(SnapshotWriteError::Other(e)) => {
                    state.snapshot = Some(snap);
                    state.positions = positions;
                    state.retry_after = Some(Instant::now() + WRITER_RETRY_IO);
                    return CommitOutcome::Io(e);
                }
            }
        }
    }
    let position_outcome = if had_positions {
        match commit_positions(conn, &positions, stats) {
            Ok(()) => true,
            Err(e) => {
                state.positions = positions;
                if state.positions_first.is_none() {
                    state.positions_first = Some(Instant::now());
                }
                state.retry_after = Some(Instant::now() + WRITER_RETRY_IO);
                if wrote_snapshot {
                    state.last_commit = Some(Instant::now());
                    stats.snapshot_commits.fetch_add(1, Ordering::Relaxed);
                }
                return CommitOutcome::Io(e);
            }
        }
    } else {
        false
    };
    if !had_positions {
        state.positions_first = None;
    } else if position_outcome {
        state.positions_first = None;
    }
    if wrote_snapshot {
        stats.snapshot_commits.fetch_add(1, Ordering::Relaxed);
    }
    if wrote_snapshot || had_positions {
        state.last_commit = Some(Instant::now());
        state.retry_after = None;
    }
    CommitOutcome::Clean
}

const WRITER_RETRY_IO: Duration = Duration::from_millis(150);

fn commit_positions(conn: &mut Connection, positions: &BTreeMap<String, PendingPosition>, stats: &WriterStats) -> std::result::Result<(), String> {
    if positions.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
    let mut rows = 0u64;
    for (video_id, pos) in positions {
        if !valid_video_id(video_id) || !pos.seconds.is_finite() || pos.seconds < 0.0 {
            continue;
        }
        if let Some(token) = pos.token {
            if checkpoint_token_superseded(video_id, token) {
                // Ownership moved to another engine while this checkpoint was queued;
                // never let a stale background sample overwrite the new owner's ledger.
                // A released/stopped owner's final sample is still allowed to commit.
                continue;
            }
        }
        let duration = pos.duration.filter(|d| d.is_finite() && *d > 0.0);
        tx.execute(
            "INSERT INTO playback_positions(video_id, position, duration, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(video_id) DO UPDATE SET position=excluded.position,
                 duration=COALESCE(excluded.duration, playback_positions.duration),
                 updated_at=excluded.updated_at",
            params![video_id, pos.seconds, duration, pos.updated_at],
        )
        .map_err(|e| e.to_string())?;
        rows += 1;
    }
    tx.commit().map_err(|e| e.to_string())?;
    if rows > 0 {
        stats.position_batches.fetch_add(1, Ordering::Relaxed);
        stats.position_rows.fetch_add(rows, Ordering::Relaxed);
    }
    Ok(())
}

enum WriterMsg {
    Snapshot(SessionSnapshot),
    Position { video_id: String, seconds: f64, duration: Option<f64>, updated_at: i64, token: Option<CheckpointToken> },
    ClearPositions(mpsc::Sender<bool>),
    Replace { snapshot: SessionSnapshot, reply: mpsc::Sender<bool> },
    Flush(mpsc::Sender<bool>),
}

fn open_writer_connection(path: &std::path::Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_millis(4000))?;
    conn.execute_batch(&format!(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; {}",
        crate::store::TABLES
    ))?;
    let sync: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
    if sync != 2 {
        anyhow::bail!("session writer connection is not synchronous=FULL");
    }
    Ok(conn)
}

fn writer_loop(path: PathBuf, config: WriterConfig, rx: mpsc::Receiver<WriterMsg>, stats: Arc<WriterStats>) {
    let mut conn = match open_writer_connection(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("rusttube: session writer could not open the database: {e}");
            return;
        }
    };
    let mut state = WriterState::default();
    loop {
        let now = Instant::now();
        let due = combined_due(&state, config);
        let msg = match due {
            Some(due) if due <= now => None,
            Some(due) => match rx.recv_timeout(due.saturating_duration_since(now)) {
                Ok(msg) => Some(msg),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => break,
            },
        };
        if let Some(msg) = msg {
            match msg {
                WriterMsg::Snapshot(snapshot) => {
                    if snapshot.generation >= state.floor_generation {
                        if state.snapshot_first.is_none() {
                            state.snapshot_first = Some(Instant::now());
                        }
                        state.snapshot = Some(snapshot);
                    }
                }
                WriterMsg::Position { video_id, seconds, duration, updated_at, token } => {
                    if !valid_video_id(&video_id) || !seconds.is_finite() || seconds < 0.0 {
                        continue;
                    }
                    if state.positions_first.is_none() {
                        state.positions_first = Some(Instant::now());
                    }
                    state.positions.insert(video_id, PendingPosition { seconds, duration, updated_at, token });
                }
                WriterMsg::ClearPositions(reply) => {
                    state.positions.clear();
                    state.positions_first = None;
                    let ok = clear_positions_to(&mut conn).is_ok();
                    let _ = reply.send(ok);
                }
                WriterMsg::Replace { snapshot, reply } => {
                    state.floor_generation = state.floor_generation.max(snapshot.generation);
                    state.snapshot = Some(snapshot);
                    state.snapshot_first = Some(Instant::now());
                    state.retry_after = None;
                    let outcome = commit_state(&mut conn, &mut state, &stats);
                    let ok = matches!(outcome, CommitOutcome::Clean | CommitOutcome::Stale);
                    let _ = reply.send(ok);
                }
                WriterMsg::Flush(reply) => {
                    let has_pending = state.snapshot.is_some() || !state.positions.is_empty();
                    let ok = if has_pending {
                        state.retry_after = None;
                        matches!(commit_state(&mut conn, &mut state, &stats), CommitOutcome::Clean | CommitOutcome::Stale)
                    } else {
                        true
                    };
                    let _ = reply.send(ok);
                }
            }
        }
        let now = Instant::now();
        if let Some(due) = combined_due(&state, config) {
            if due <= now {
                let outcome = commit_state(&mut conn, &mut state, &stats);
                if let CommitOutcome::Io(e) = outcome {
                    eprintln!("rusttube: session save failed; will retry: {e}");
                }
            }
        }
    }
    // Best effort final drain while the process still owns the sender.
    while let Ok(msg) = rx.try_recv() {
        match msg {
            WriterMsg::Snapshot(snapshot) => {
                if snapshot.generation >= state.floor_generation {
                    state.snapshot = Some(snapshot);
                    state.snapshot_first.get_or_insert_with(Instant::now);
                }
            }
            WriterMsg::Position { video_id, seconds, duration, updated_at, token } => {
                if valid_video_id(&video_id) && seconds.is_finite() && seconds >= 0.0 {
                    state.positions.insert(video_id, PendingPosition { seconds, duration, updated_at, token });
                    state.positions_first.get_or_insert_with(Instant::now);
                }
            }
            WriterMsg::ClearPositions(reply) => {
                state.positions.clear();
                let _ = reply.send(clear_positions_to(&mut conn).is_ok());
            }
            WriterMsg::Replace { snapshot, reply } => {
                state.floor_generation = state.floor_generation.max(snapshot.generation);
                state.snapshot = Some(snapshot);
                state.snapshot_first = Some(Instant::now());
                let outcome = commit_state(&mut conn, &mut state, &stats);
                let _ = reply.send(matches!(outcome, CommitOutcome::Clean | CommitOutcome::Stale));
            }
            WriterMsg::Flush(reply) => {
                let outcome = commit_state(&mut conn, &mut state, &stats);
                let _ = reply.send(matches!(outcome, CommitOutcome::Clean | CommitOutcome::Stale));
            }
        }
    }
    let _ = commit_state(&mut conn, &mut state, &stats);
}

pub struct SessionWriter {
    tx: mpsc::Sender<WriterMsg>,
    path: PathBuf,
    stats: Arc<WriterStats>,
}

impl SessionWriter {
    pub fn start(path: PathBuf, config: WriterConfig) -> Self {
        Self::start_with_stats(path, config, Arc::new(WriterStats::default()))
    }

    pub fn start_with_stats(path: PathBuf, config: WriterConfig, stats: Arc<WriterStats>) -> Self {
        let (tx, rx) = mpsc::channel();
        let p = path.clone();
        let thread_stats = stats.clone();
        std::thread::Builder::new()
            .name("session-writer".into())
            .spawn(move || writer_loop(p, config, rx, thread_stats))
            .expect("spawn session writer");
        Self { tx, path, stats }
    }

    pub fn stats(&self) -> &Arc<WriterStats> {
        &self.stats
    }

    pub fn submit_snapshot(&self, snapshot: SessionSnapshot) -> bool {
        if self.tx.send(WriterMsg::Snapshot(snapshot.clone())).is_ok() {
            return true;
        }
        self.fallback_snapshot(&snapshot)
    }

    pub fn submit_position(&self, video_id: &str, seconds: f64, duration: Option<f64>, updated_at: i64) -> bool {
        self.submit_position_with_token(video_id, seconds, duration, updated_at, None)
    }

    pub fn submit_owned_position(
        &self,
        video_id: &str,
        seconds: f64,
        duration: Option<f64>,
        updated_at: i64,
        token: CheckpointToken,
    ) -> bool {
        self.submit_position_with_token(video_id, seconds, duration, updated_at, Some(token))
    }

    fn submit_position_with_token(
        &self,
        video_id: &str,
        seconds: f64,
        duration: Option<f64>,
        updated_at: i64,
        token: Option<CheckpointToken>,
    ) -> bool {
        if self
            .tx
            .send(WriterMsg::Position {
                video_id: video_id.to_string(),
                seconds,
                duration,
                updated_at,
                token,
            })
            .is_ok()
        {
            return true;
        }
        self.fallback_position(video_id, seconds, duration, updated_at, token)
    }

    fn fallback_snapshot(&self, snapshot: &SessionSnapshot) -> bool {
        let Ok(mut conn) = open_writer_connection(&self.path) else { return false };
        write_snapshot_to(&mut conn, snapshot).is_ok()
    }

    fn fallback_position(
        &self,
        video_id: &str,
        seconds: f64,
        duration: Option<f64>,
        updated_at: i64,
        token: Option<CheckpointToken>,
    ) -> bool {
        if let Some(token) = token {
            if checkpoint_token_superseded(video_id, token) {
                return true;
            }
        }
        let Ok(mut conn) = open_writer_connection(&self.path) else { return false };
        write_position_to(&mut conn, video_id, seconds, duration, updated_at).unwrap_or(false)
    }

    pub fn replace_snapshot(&self, snapshot: SessionSnapshot, timeout: Duration) -> bool {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(WriterMsg::Replace { snapshot, reply: tx }).is_err() {
            return false;
        }
        rx.recv_timeout(timeout).unwrap_or(false)
    }

    /// Atomically consumes/replaces the prior snapshot with an empty snapshot carrying
    /// a newer generation. Stale queued snapshots below that generation are ignored.
    pub fn discard_snapshot(&self, generation: u64, timeout: Duration) -> bool {
        self.replace_snapshot(empty_snapshot(generation), timeout)
    }

    pub fn clear_positions(&self, timeout: Duration) -> bool {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(WriterMsg::ClearPositions(tx)).is_err() {
            return false;
        }
        rx.recv_timeout(timeout).unwrap_or(false)
    }

    pub fn flush(&self, timeout: Duration) -> bool {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(WriterMsg::Flush(tx)).is_err() {
            return false;
        }
        rx.recv_timeout(timeout).unwrap_or(false)
    }
}

static GLOBAL_WRITER: OnceLock<SessionWriter> = OnceLock::new();

pub fn global_writer() -> &'static SessionWriter {
    GLOBAL_WRITER.get_or_init(|| {
        let path = crate::store::data_dir().join("rusttube.db");
        SessionWriter::start(path, WriterConfig::default())
    })
}

pub fn flush_global_writer(timeout: Duration) -> bool {
    match GLOBAL_WRITER.get() {
        Some(w) => w.flush(timeout),
        None => true,
    }
}

pub fn clear_global_positions(timeout: Duration) -> bool {
    match GLOBAL_WRITER.get() {
        Some(w) => w.clear_positions(timeout),
        None => true,
    }
}

static CHECKPOINT_THROTTLE: OnceLock<Mutex<CheckpointThrottle>> = OnceLock::new();

pub fn checkpoint_allowed(video_id: &str, force: bool) -> bool {
    let throttle = CHECKPOINT_THROTTLE.get_or_init(|| Mutex::new(CheckpointThrottle::default()));
    throttle.lock().unwrap_or_else(|e| e.into_inner()).allow(video_id, Instant::now(), force, CHECKPOINT_INTERVAL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

    fn memory_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::store::TABLES).unwrap();
        conn
    }

    fn tab(key: &str, id: &str, pinned: bool) -> SessionTab {
        SessionTab {
            key: key.into(),
            video_id: id.into(),
            playlist: None,
            playlist_title: None,
            title: Some(format!("Video {id}")),
            pinned,
        }
    }

    fn snap(generation: u64, tabs: Vec<SessionTab>, selected: Option<&str>) -> SessionSnapshot {
        SessionSnapshot {
            version: SESSION_VERSION,
            generation,
            tabs,
            selected_tab_key: selected.map(str::to_string),
        }
    }

    #[test]
    fn missing_and_valid_snapshots_round_trip_and_empty_is_not_offerable() {
        let mut conn = memory_conn();
        assert_eq!(load_snapshot_from(&conn), LoadedSnapshot::Missing);

        let empty = snap(1, vec![], None);
        write_snapshot_to(&mut conn, &empty).unwrap();
        let loaded = load_snapshot_from(&conn);
        assert_eq!(loaded, LoadedSnapshot::Valid(empty));
        assert!(loaded.offerable().is_none());

        let one = snap(2, vec![tab("a", "dQw4w9WgXcQ", false)], Some("a"));
        write_snapshot_to(&mut conn, &one).unwrap();
        let loaded = load_snapshot_from(&conn);
        assert_eq!(loaded.offerable(), Some(&one));
    }

    #[test]
    fn validation_drops_invalid_entries_repairs_duplicates_and_selection() {
        let raw = serde_json::json!({
            "version": 1,
            "generation": 7,
            "tabs": [
                {"key": "a", "video_id": "valid-id_1", "title": "  One\nline  ", "playlist": "PL1", "pinned": true},
                {"key": "bad", "video_id": "has space!"},
                {"key": "a", "video_id": "second_valid", "title": "x".repeat(500), "playlist": "https://evil"},
                {"key": "c", "video_id": "third_valid", "title": "ok\u{0}"}
            ],
            "selected_tab_key": "missing"
        });
        let loaded = validate_snapshot_value(raw);
        let LoadedSnapshot::Valid(s) = loaded else { panic!("expected valid") };
        assert_eq!(s.tabs.len(), 3);
        assert_eq!(s.tabs[0].key, "a");
        assert_eq!(s.tabs[0].title.as_deref(), Some("One line"));
        assert_eq!(s.tabs[0].playlist.as_deref(), Some("PL1"));
        assert!(s.tabs[0].pinned);
        assert_eq!(s.tabs[1].key, "a-2");
        assert!(s.tabs[1].title.as_ref().unwrap().chars().count() <= 300);
        assert_eq!(s.tabs[1].playlist, None);
        assert_eq!(s.selected_tab_key.as_deref(), Some("a"));
        assert_eq!(s.tabs[2].title.as_deref(), Some("ok"));
    }

    #[test]
    fn corrupt_and_future_snapshots_are_not_overwritten() {
        let mut conn = memory_conn();
        conn.execute(
            "INSERT INTO session_snapshot(id, generation, json, updated_at) VALUES (1, 3, ?1, 0)",
            ["not json"],
        )
        .unwrap();
        assert!(matches!(load_snapshot_from(&conn), LoadedSnapshot::Corrupt(_)));
        let err = write_snapshot_to(&mut conn, &snap(4, vec![tab("a", "abc", false)], Some("a"))).unwrap_err();
        assert!(matches!(err, SnapshotWriteError::Unreadable));
        let raw: String = conn.query_row("SELECT json FROM session_snapshot WHERE id=1", [], |r| r.get(0)).unwrap();
        assert_eq!(raw, "not json");

        conn.execute("UPDATE session_snapshot SET json=?1, generation=10 WHERE id=1", [
            serde_json::json!({"version": 99, "generation": 10, "tabs": []}).to_string(),
        ])
        .unwrap();
        assert_eq!(load_snapshot_from(&conn), LoadedSnapshot::Unsupported(99));
        let err = write_snapshot_to(&mut conn, &snap(11, vec![tab("a", "abc", false)], Some("a"))).unwrap_err();
        assert!(matches!(err, SnapshotWriteError::Unsupported(99)));
    }

    #[test]
    fn future_snapshot_with_version_field_is_detected_before_tab_parsing() {
        let loaded = parse_snapshot(r#"{"version":2,"generation":1,"tabs":"garbage"}"#);
        assert_eq!(loaded, LoadedSnapshot::Unsupported(2));
    }

    #[test]
    fn absent_and_zero_positions_are_distinct_and_restore_clamps() {
        let mut conn = memory_conn();
        assert_eq!(load_position_from(&conn, "vid"), None);
        write_position_to(&mut conn, "vid", 0.0, Some(600.0), 10).unwrap();
        let zero = load_position_from(&conn, "vid").unwrap();
        assert_eq!(zero.seconds, 0.0);
        assert_eq!(zero.duration, Some(600.0));

        assert_eq!(restore_action(None, Some(600.0), false), RestoreAction::Start);
        assert_eq!(restore_action(Some(zero), Some(600.0), false), RestoreAction::Seek(0.0));

        // No legacy near-start filter: 3 seconds restores raw.
        let early = LocalPosition { seconds: 3.0, duration: Some(600.0), updated_at: 1 };
        assert_eq!(restore_action(Some(early), Some(600.0), false), RestoreAction::Seek(3.0));

        let far = LocalPosition { seconds: 250.0, duration: Some(600.0), updated_at: 1 };
        assert_eq!(restore_action(Some(far), None, false), RestoreAction::Seek(250.0));

        let past_end = LocalPosition { seconds: 900.0, duration: Some(600.0), updated_at: 1 };
        assert_eq!(restore_action(Some(past_end), None, false), RestoreAction::ReplayAtEnd(600.0));

        let near_end = LocalPosition { seconds: 599.5, duration: Some(600.0), updated_at: 1 };
        assert_eq!(restore_action(Some(near_end), None, false), RestoreAction::ReplayAtEnd(600.0));

        let unknown = LocalPosition { seconds: 123.0, duration: None, updated_at: 1 };
        assert_eq!(restore_action(Some(unknown.clone()), None, false), RestoreAction::Seek(123.0));
        assert_eq!(restore_action(Some(unknown.clone()), Some(50.0), false), RestoreAction::ReplayAtEnd(50.0));
        assert_eq!(restore_action(Some(unknown), Some(50.0), true), RestoreAction::Start);
    }

    #[test]
    fn history_projection_does_not_write_or_overwrite_the_ledger() {
        let mut conn = memory_conn();
        write_position_to(&mut conn, "vid", 42.0, Some(600.0), 1).unwrap();
        // Simulate a remote history row update (the existing merge path only touches history).
        conn.execute(
            "INSERT INTO history(video_id, json, watched_at, progress, duration) VALUES ('vid', '{}', 1, 300, 600)
             ON CONFLICT(video_id) DO UPDATE SET progress=300",
            [],
        )
        .unwrap();
        assert_eq!(load_position_from(&conn, "vid").unwrap().seconds, 42.0);
        clear_positions_to(&mut conn).unwrap();
        assert_eq!(load_position_from(&conn, "vid"), None);
    }

    #[test]
    fn position_validation_rejects_bad_ids_and_numbers() {
        let mut conn = memory_conn();
        assert!(!write_position_to(&mut conn, "", 1.0, None, 1).unwrap());
        assert!(!write_position_to(&mut conn, "bad id", 1.0, None, 1).unwrap());
        assert!(!write_position_to(&mut conn, "ok", f64::NAN, None, 1).unwrap());
        assert!(!write_position_to(&mut conn, "ok", -1.0, None, 1).unwrap());
        assert!(write_position_to(&mut conn, "ok", 1.0, Some(f64::INFINITY), 1).unwrap());
        assert_eq!(load_position_from(&conn, "ok").unwrap().duration, None);
    }

    #[test]
    fn checkpoint_throttle_is_wall_clock_and_force_bypasses() {
        let mut throttle = CheckpointThrottle::default();
        let t0 = Instant::now();
        assert!(throttle.allow("v", t0, false, Duration::from_secs(5)));
        assert!(!throttle.allow("v", t0 + Duration::from_secs(4), false, Duration::from_secs(5)));
        assert!(throttle.allow("v", t0 + Duration::from_secs(5), false, Duration::from_secs(5)));
        assert!(throttle.allow("v", t0 + Duration::from_millis(5100), true, Duration::from_secs(5)));
    }

    #[test]
    fn duplicate_engine_checkpoint_ownership_follows_latest_foreground() {
        let mut owners = CheckpointOwners::default();
        let first = owners.foreground("videoA", 1).unwrap();
        assert!(owners.is_active("videoA", first));
        assert_eq!(owners.token("videoA", 1), Some(first));
        assert_eq!(owners.token("videoA", 2), None);

        // A background/unowned engine cannot steal an already-owned video.
        assert_eq!(owners.claim_if_unowned("videoA", 2), None);
        assert!(owners.is_active("videoA", first));

        // Foregrounding the duplicate engine transfers ownership and invalidates
        // the old token so stale background checkpoints are rejected.
        let second = owners.foreground("videoA", 2).unwrap();
        assert!(owners.is_active("videoA", second));
        assert!(!owners.is_active("videoA", first));
        assert_eq!(owners.token("videoA", 1), None);
        assert_eq!(owners.token("videoA", 2), Some(second));

        // An unowned video can be claimed by a background engine, but release of a
        // non-owner never clears the current owner.
        let other = owners.claim_if_unowned("videoB", 3).unwrap();
        assert!(owners.is_active("videoB", other));
        owners.release("videoB", 2);
        assert!(owners.is_active("videoB", other));
        owners.release("videoB", 3);
        assert!(!owners.is_active("videoB", other));
        assert!(!owners.is_superseded("videoB", other));
        assert_eq!(owners.claim_if_unowned("videoB", 2).map(|t| t.owner), Some(2));
    }

    #[test]
    fn writer_drops_stale_owned_checkpoint_after_ownership_transfer() {
        let dir = std::env::temp_dir().join(format!("rt-session-owner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rusttube.db");
        let video = format!("owned{}", std::process::id());
        let config = WriterConfig {
            min_commit: Duration::from_millis(250),
            max_latency: Duration::from_millis(800),
            retry_delay: Duration::from_millis(20),
        };
        let writer = SessionWriter::start(path.clone(), config);
        let token_a = checkpoint_foreground(&video, 101).unwrap();
        assert!(writer.submit_owned_position(&video, 100.0, Some(600.0), 1, token_a));
        // Another duplicated engine foregrounds the same video before A's queued
        // sample commits; A's token is now stale and must not overwrite the ledger.
        let token_b = checkpoint_foreground(&video, 202).unwrap();
        assert!(!checkpoint_token_active(&video, token_a));
        assert!(checkpoint_token_active(&video, token_b));
        assert!(writer.flush(Duration::from_secs(2)));
        let conn = Connection::open(&path).unwrap();
        assert_eq!(load_position_from(&conn, &video), None);
        drop(conn);

        assert!(writer.submit_owned_position(&video, 20.0, Some(30.0), 2, token_b));
        assert!(writer.flush(Duration::from_secs(2)));
        let conn = Connection::open(&path).unwrap();
        let saved = load_position_from(&conn, &video).unwrap();
        assert_eq!(saved.seconds, 20.0);
        assert_eq!(saved.duration, Some(30.0));
        drop(conn);

        // A stopped/closed/quit owner releases after queuing its final forced
        // checkpoint; that sample must still commit unless another owner supersedes it.
        checkpoint_release(&video, 202);
        let token_final = checkpoint_foreground(&video, 303).unwrap();
        assert!(writer.submit_owned_position(&video, 30.0, Some(30.0), 3, token_final));
        checkpoint_release(&video, 303);
        assert!(writer.flush(Duration::from_secs(2)));
        let conn = Connection::open(&path).unwrap();
        assert_eq!(load_position_from(&conn, &video).unwrap().seconds, 30.0);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_plan_appends_staged_tabs_and_selects_by_key_not_video_id() {
        let snapshot = snap(
            5,
            vec![tab("first", "same", false), tab("second", "same", false), tab("third", "other", false)],
            Some("second"),
        );
        let staged = vec![tab("first", "newvid", false), tab("staged", "stagedvid", false)];
        let (tabs, selected) = restore_plan(&snapshot, &staged);
        assert_eq!(tabs.iter().map(|t| t.video_id.as_str()).collect::<Vec<_>>(), vec!["same", "same", "other", "newvid", "stagedvid"]);
        assert_eq!(selected, Some(1));
        assert_ne!(tabs[0].key, tabs[3].key);

        // Duplicate video IDs stay distinct for ordering/selection.
        let selected_snapshot = snap(5, vec![tab("x", "dup", false), tab("y", "dup", false)], Some("y"));
        let (_, selected) = restore_plan(&selected_snapshot, &[]);
        assert_eq!(selected, Some(1));
    }

    #[test]
    fn non_video_selection_falls_back_to_home_instead_of_guessing_a_tab() {
        let snapshot_with_none = snap(3, vec![tab("a", "abc", false), tab("b", "def", false)], None);
        let (tabs, selected) = restore_plan(&snapshot_with_none, &[]);
        assert_eq!(tabs.len(), 2);
        assert_eq!(selected, None);
        let loaded = validate_snapshot_value(serde_json::to_value(&snapshot_with_none).unwrap());
        let LoadedSnapshot::Valid(loaded) = loaded else { panic!() };
        assert_eq!(loaded.selected_tab_key, None);
        let fresh = start_fresh_snapshot(&snapshot_with_none, &[], &[tab("cur", "curvid", false)], None, 4);
        assert_eq!(fresh.selected_tab_key, None);
        assert_eq!(fresh.generation, 4);
    }

    #[test]
    fn thirty_plus_descriptors_are_preserved() {
        let tabs: Vec<SessionTab> = (0..45).map(|i| tab(&format!("k{i}"), &format!("vid{i:03}"), false)).collect();
        let s = snap(1, tabs, Some("k30"));
        let loaded = validate_snapshot_value(serde_json::to_value(&s).unwrap());
        let LoadedSnapshot::Valid(loaded) = loaded else { panic!() };
        assert_eq!(loaded.tabs.len(), 45);
        assert_eq!(loaded.selected_tab_key.as_deref(), Some("k30"));
    }

    #[test]
    fn start_fresh_preserves_pinned_owner_and_replaces_unpinned_membership() {
        let prior = snap(
            9,
            vec![tab("pin", "pinvid", true), tab("old", "oldvid", false), tab("dup", "pinvid", false)],
            Some("old"),
        );
        let current = vec![tab("cur", "curvid", false), tab("pin", "pinvid", false)];
        let fresh = start_fresh_snapshot(&prior, &[], &current, Some("cur"), 10);
        assert_eq!(fresh.generation, 10);
        assert_eq!(fresh.tabs.iter().map(|t| t.video_id.as_str()).collect::<Vec<_>>(), vec!["pinvid", "curvid"]);
        assert!(fresh.tabs[0].pinned);
        assert_eq!(fresh.tabs[0].key, "pin");
        assert_eq!(fresh.selected_tab_key.as_deref(), Some("cur"));
    }

    #[test]
    fn legacy_pinned_video_routes_migrate_once_and_keep_non_video_pins() {
        let mut conn = memory_conn();
        let routes = serde_json::json!([
            {"Watch": {"id": "dQw4w9WgXcQ", "playlist": "PL1", "start": 42.0}},
            {"History": null},
            {"Watch": {"id": "bad id", "playlist": null, "start": null}},
            {"Settings": null}
        ]);
        let routes_json = serde_json::to_string(&routes).unwrap();
        conn.execute("INSERT INTO kv(key, value) VALUES ('pinned_tabs', ?1)", [serde_json::to_string(&routes_json).unwrap()]).unwrap();

        migrate_legacy_pinned_tabs(&mut conn).unwrap();
        let LoadedSnapshot::Valid(s) = load_snapshot_from(&conn) else { panic!() };
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.tabs[0].video_id, "dQw4w9WgXcQ");
        assert!(s.tabs[0].pinned);
        assert_eq!(s.tabs[0].playlist.as_deref(), Some("PL1"));
        let kv_raw: String = conn.query_row("SELECT value FROM kv WHERE key='pinned_tabs'", [], |r| r.get(0)).unwrap();
        let decoded: String = serde_json::from_str(&kv_raw).unwrap();
        let remaining: Vec<Value> = serde_json::from_str(&decoded).unwrap();
        assert_eq!(remaining.len(), 2);
        assert!(remaining.iter().all(|r| !r.as_object().unwrap().contains_key("Watch")));

        // Existing restored occurrence gets pinned instead of opening a duplicate.
        let mut conn2 = memory_conn();
        write_snapshot_to(&mut conn2, &snap(4, vec![tab("restored", "abc", false)], Some("restored"))).unwrap();
        let routes2 = serde_json::json!([{"Watch": {"id": "abc"}}]);
        let routes2_json = serde_json::to_string(&routes2).unwrap();
        conn2.execute("INSERT INTO kv(key, value) VALUES ('pinned_tabs', ?1)", [serde_json::to_string(&routes2_json).unwrap()]).unwrap();
        migrate_legacy_pinned_tabs(&mut conn2).unwrap();
        migrate_legacy_pinned_tabs(&mut conn2).unwrap();
        let LoadedSnapshot::Valid(s2) = load_snapshot_from(&conn2) else { panic!() };
        assert_eq!(s2.tabs.len(), 1);
        assert!(s2.tabs[0].pinned);
        assert!(conn2.query_row("SELECT 1 FROM kv WHERE key='pinned_tabs'", [], |_| Ok(())).optional().unwrap().is_none());
    }

    #[test]
    fn duplicate_pinned_video_keeps_one_owner() {
        let loaded = sanitize_snapshot(snap(
            1,
            vec![tab("a", "same", true), tab("b", "same", true), tab("c", "other", true)],
            Some("a"),
        ));
        assert!(loaded.tabs[0].pinned);
        assert!(!loaded.tabs[1].pinned);
        assert!(loaded.tabs[2].pinned);
    }

    #[test]
    fn legacy_pin_migration_leaves_future_snapshot_untouched() {
        let mut conn = memory_conn();
        conn.execute(
            "INSERT INTO session_snapshot(id,generation,json,updated_at) VALUES (1,7,'{}',0)",
            [],
        )
        .unwrap();
        let routes = serde_json::json!([{"Watch": {"id": "abc"}}]);
        let j = serde_json::to_string(&routes).unwrap();
        conn.execute("INSERT INTO kv(key, value) VALUES ('pinned_tabs', ?1)", [serde_json::to_string(&j).unwrap()]).unwrap();
        migrate_legacy_pinned_tabs(&mut conn).unwrap();
        let raw: String = conn.query_row("SELECT json FROM session_snapshot WHERE id=1", [], |r| r.get(0)).unwrap();
        assert_eq!(raw, "{}");
        assert!(conn.query_row("SELECT 1 FROM kv WHERE key='pinned_tabs'", [], |_| Ok(())).optional().unwrap().is_some());
    }

    #[test]
    fn writer_coalesces_rapid_snapshots_and_positions_and_honours_barriers() {
        let dir = std::env::temp_dir().join(format!("rt-session-writer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rusttube.db");
        {
            let mut c = open_writer_connection(&path).unwrap();
            write_snapshot_to(&mut c, &snap(1, vec![tab("init", "initvid", false)], Some("init"))).unwrap();
        }
        let config = WriterConfig {
            min_commit: Duration::from_millis(60),
            max_latency: Duration::from_millis(240),
            retry_delay: Duration::from_millis(20),
        };
        let stats = Arc::new(WriterStats::default());
        let writer = SessionWriter::start_with_stats(path.clone(), config, stats.clone());
        // Serialize one commit so the next burst is inside the minimum spacing window.
        assert!(writer.submit_snapshot(snap(2, vec![tab("a", "vig", false)], Some("a"))));
        assert!(writer.flush(Duration::from_secs(2)));
        let before = writer.stats().snapshot_commits();
        for i in 3..=12u64 {
            assert!(writer.submit_snapshot(snap(i, vec![tab(&format!("k{i}"), &format!("vid{i:02}"), false)], Some(&format!("k{i}")))));
        }
        for i in 0..10 {
            assert!(writer.submit_position(&format!("pos{i}"), i as f64, Some(100.0), 10 + i));
        }
        assert!(writer.flush(Duration::from_secs(2)));
        let commits = writer.stats().snapshot_commits() - before;
        assert_eq!(commits, 1, "burst should coalesce into one snapshot commit");
        assert!(writer.stats().position_batches() >= 1);

        let conn = Connection::open(&path).unwrap();
        let LoadedSnapshot::Valid(saved) = load_snapshot_from(&conn) else { panic!() };
        assert_eq!(saved.generation, 12);
        assert_eq!(saved.tabs[0].video_id, "vid12");
        for i in 0..10 {
            assert_eq!(load_position_from(&conn, &format!("pos{i}")).unwrap().seconds, i as f64);
        }
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discard_barrier_blocks_stale_queued_snapshots_from_resurrecting() {
        let dir = std::env::temp_dir().join(format!("rt-session-discard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rusttube.db");
        {
            let mut c = open_writer_connection(&path).unwrap();
            write_snapshot_to(&mut c, &snap(1, vec![tab("old", "oldvid", false)], Some("old"))).unwrap();
        }
        let config = WriterConfig {
            min_commit: Duration::from_millis(80),
            max_latency: Duration::from_millis(300),
            retry_delay: Duration::from_millis(20),
        };
        let writer = SessionWriter::start(path.clone(), config);
        // Queue an older snapshot, then discard with a newer generation before it commits.
        assert!(writer.submit_snapshot(snap(5, vec![tab("queued", "queuedvid", false)], Some("queued"))));
        assert!(writer.discard_snapshot(6, Duration::from_secs(2)));
        // A stale snapshot arriving after the discard is ignored by generation floor.
        assert!(writer.submit_snapshot(snap(5, vec![tab("late", "latevid", false)], Some("late"))));
        assert!(writer.flush(Duration::from_secs(2)));

        let conn = Connection::open(&path).unwrap();
        let LoadedSnapshot::Valid(saved) = load_snapshot_from(&conn) else { panic!() };
        assert_eq!(saved.generation, 6);
        assert!(saved.tabs.is_empty());
        assert_eq!(saved.selected_tab_key, None);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writer_refuses_to_overwrite_future_snapshot_on_replace() {
        let dir = std::env::temp_dir().join(format!("rt-session-future-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rusttube.db");
        {
            let c = open_writer_connection(&path).unwrap();
            c.execute(
                "INSERT INTO session_snapshot(id,generation,json,updated_at) VALUES (1,50,?1,0)",
                [serde_json::json!({"version": 9, "generation": 50, "tabs": []}).to_string()],
            )
            .unwrap();
        }
        let writer = SessionWriter::start(path.clone(), WriterConfig::default());
        assert!(!writer.discard_snapshot(60, Duration::from_secs(2)));
        let conn = Connection::open(&path).unwrap();
        let raw: String = conn.query_row("SELECT json FROM session_snapshot WHERE id=1", [], |r| r.get(0)).unwrap();
        assert!(raw.contains("\"version\":9"));
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writer_clear_positions_drops_pending_samples() {
        let dir = std::env::temp_dir().join(format!("rt-session-clear-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rusttube.db");
        {
            let mut c = open_writer_connection(&path).unwrap();
            write_position_to(&mut c, "vid", 42.0, Some(600.0), 1).unwrap();
        }
        let writer = SessionWriter::start(
            path.clone(),
            WriterConfig { min_commit: Duration::from_millis(80), max_latency: Duration::from_millis(300), retry_delay: Duration::from_millis(20) },
        );
        assert!(writer.submit_position("pending", 10.0, None, 2));
        assert!(writer.clear_positions(Duration::from_secs(2)));
        assert!(writer.flush(Duration::from_secs(2)));
        let conn = Connection::open(&path).unwrap();
        assert_eq!(load_position_from(&conn, "pending"), None);
        assert_eq!(load_position_from(&conn, "vid"), None);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pruning_is_age_and_size_bounded_while_retaining_recent_positions() {
        let mut conn = memory_conn();
        for i in 0..6 {
            write_position_to(&mut conn, &format!("vid{i}"), i as f64, None, i as i64).unwrap();
        }
        let removed = prune_positions_to(&mut conn, 100, 30, 3).unwrap();
        assert_eq!(removed, 3);
        assert!(load_position_from(&conn, "vid0").is_none());
        assert!(load_position_from(&conn, "vid5").is_some());
        let removed = prune_positions_to(&mut conn, 1000 * 24 * 60 * 60 * 100, 30, 100).unwrap();
        assert_eq!(removed, 3);
    }

    #[test]
    fn writer_failure_retains_pending_data_for_retry() {
        // Use a read-only directory path so the writer cannot open at first; then verify
        // a normal writer on a valid path eventually commits after transient lock release.
        let dir = std::env::temp_dir().join(format!("rt-session-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rusttube.db");
        {
            let mut c = open_writer_connection(&path).unwrap();
            write_snapshot_to(&mut c, &snap(1, vec![tab("a", "a1", false)], Some("a"))).unwrap();
        }
        // Hold an exclusive lock briefly so the first commit attempt fails, then release.
        let lock_path = path.clone();
        let locked = Arc::new(AtomicBool::new(true));
        let locked2 = locked.clone();
        let holder = std::thread::spawn(move || {
            let c = Connection::open(&lock_path).unwrap();
            c.busy_timeout(Duration::from_millis(50)).unwrap();
            c.execute_batch("BEGIN IMMEDIATE").unwrap();
            while locked2.load(AtomicOrdering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            c.execute_batch("ROLLBACK").unwrap();
        });
        std::thread::sleep(Duration::from_millis(30));
        let writer = SessionWriter::start(
            path.clone(),
            WriterConfig { min_commit: Duration::from_millis(20), max_latency: Duration::from_millis(60), retry_delay: Duration::from_millis(20) },
        );
        assert!(writer.submit_snapshot(snap(2, vec![tab("b", "b1", false)], Some("b"))));
        std::thread::sleep(Duration::from_millis(120));
        // Timed-out barrier reports failure while dirty data is retained.
        let _ = writer.flush(Duration::from_millis(10));
        locked.store(false, AtomicOrdering::Relaxed);
        holder.join().unwrap();
        // A later barrier succeeds and the retained snapshot is not lost.
        let mut ok = false;
        for _ in 0..40 {
            if writer.flush(Duration::from_millis(200)) {
                ok = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(ok, "writer did not recover after lock release");
        let conn = Connection::open(&path).unwrap();
        let LoadedSnapshot::Valid(saved) = load_snapshot_from(&conn) else { panic!() };
        assert_eq!(saved.tabs[0].video_id, "b1");
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
