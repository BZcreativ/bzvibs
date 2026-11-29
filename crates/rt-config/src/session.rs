//! Playback session memory: what was playing, the queue around it, and how
//! far into it, saved as one JSON file under the config dir so the next
//! launch can put the player bar back the way it was left.
//!
//! The file is untrusted input like any other on disk: a corrupt or
//! hand-edited session never fails the boot, it just restores less.

use rt_api::Track;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Repeat {
    Off,
    All,
    One,
}

/// Where the queue came from, so a restored queue can say what it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueueSource {
    /// A search; the query is kept for the caption.
    Search { query: String },
    /// A playlist on the account.
    Playlist { id: String },
    /// The account's liked videos.
    Liked,
}

/// Everything needed to put the player back: the queue in list order, the
/// play order over it, which turn is current, and where that track stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub tracks: Vec<Track>,
    /// Play order as indices into `tracks`.
    pub order: Vec<usize>,
    /// Position in `order` of the current track.
    pub cursor: usize,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// Seconds into the current track.
    pub position_secs: f64,
    /// Volume before mute, 0 to 1.
    pub volume: f32,
    pub muted: bool,
    /// Missing from sessions saved before sources were recorded.
    #[serde(default)]
    pub source: Option<QueueSource>,
    /// Unix seconds, set by whoever saves.
    #[serde(default)]
    pub updated_at: u64,
}

impl Session {
    /// The current track: the one the cursor stands on.
    pub fn current(&self) -> Option<&Track> {
        let index = *self.order.get(self.cursor)?;
        self.tracks.get(index)
    }

    /// The same session with values a hand-edited or damaged file may have
    /// got wrong brought back in range: a non-finite or negative position,
    /// a volume outside 0 to 1. Indices are left to the engine's restore,
    /// which repairs them against the tracks.
    pub fn repaired(self) -> Self {
        let in_range = |v: f64, lo: f64, hi: f64| {
            if v.is_finite() { v.clamp(lo, hi) } else { lo }
        };
        Session {
            position_secs: in_range(self.position_secs, 0.0, f64::MAX),
            volume: in_range(f64::from(self.volume), 0.0, 1.0) as f32,
            ..self
        }
    }

    pub fn with_now(mut self) -> Self {
        self.updated_at = now_secs();
        self
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("bad session file {path}: {reason}")]
    BadFile { path: PathBuf, reason: String },
}

pub fn session_file() -> PathBuf {
    super::config_dir().join("session.json")
}

/// The session the last run saved, or `None` when there is none or the file
/// cannot be read. A bad file is reported on the console and ignored.
pub fn load_session() -> Option<Session> {
    load_session_from(&session_file())
}

pub fn load_session_from(path: &Path) -> Option<Session> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<Session>(&text) {
        Ok(session) => Some(session.repaired()),
        Err(e) => {
            eprintln!("ignoring bad session {}: {e}", path.display());
            None
        }
    }
}

/// Save the session. The write lands on a temp file first and is renamed
/// over the old one, so a crash mid-write cannot leave a half session.
pub fn store_session(session: &Session) -> Result<(), SessionError> {
    store_session_to(&session_file(), session)
}

pub fn store_session_to(path: &Path, session: &Session) -> Result<(), SessionError> {
    // Never write what a repaired load would only have to undo again.
    let json =
        serde_json::to_string(&session.clone().repaired()).map_err(|e| SessionError::BadFile {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;
    write_atomically(path, &json)
}

/// Replace `path`'s contents with `json`, or leave it untouched: the write
/// lands on a temp file first and is renamed over the old one, so a crash
/// mid-write cannot leave half a file behind.
fn write_atomically(path: &Path, json: &str) -> Result<(), SessionError> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // The temp name carries this process's id, so two copies of the app
    // never write through the same file.
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&temp, json)?;
    match std::fs::rename(&temp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&temp);
            Err(e.into())
        }
    }
}

/// Forget the saved session. Missing is not an error.
pub fn clear_session() {
    clear_session_from(&session_file());
}

pub fn clear_session_from(path: &Path) {
    let _ = std::fs::remove_file(path);
}

// ---------- liked-state cache ----------

/// The liked-state cache: every video id the app has seen the account like.
/// Hearts read from here rather than asking YouTube track by track.
pub fn liked_ids_file() -> PathBuf {
    super::config_dir().join("liked-ids.json")
}

/// The cached liked ids; empty when there is no cache or it cannot be read.
pub fn load_liked_ids() -> HashSet<String> {
    load_liked_ids_from(&liked_ids_file())
}

pub fn load_liked_ids_from(path: &Path) -> HashSet<String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<HashSet<String>>(&text).ok())
        .unwrap_or_default()
}

pub fn store_liked_ids(ids: &HashSet<String>) -> Result<(), SessionError> {
    store_liked_ids_to(&liked_ids_file(), ids)
}

pub fn store_liked_ids_to(path: &Path, ids: &HashSet<String>) -> Result<(), SessionError> {
    // Sorted, so saving the same set twice writes the same file.
    let mut ids: Vec<&String> = ids.iter().collect();
    ids.sort();
    let json = serde_json::to_string(&ids).map_err(|e| SessionError::BadFile {
        path: path.to_path_buf(),
        reason: e.to_string(),
    })?;
    write_atomically(path, &json)
}

/// Forget the cached liked ids (the account was signed out, so the hearts
/// of another account must not start from them). Missing is not an error.
pub fn clear_liked_ids() {
    let _ = std::fs::remove_file(liked_ids_file());
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_api::TrackKind;
    use std::sync::atomic::{AtomicU32, Ordering};

    // Tests pass explicit paths (unique per test) so parallel tests never
    // share the real config dir or a mutated environment.
    fn with_temp_file(f: impl FnOnce(&Path)) {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rt-session-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        f(&dir.join("bzvibs").join("session.json"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn track(id: &str) -> Track {
        Track {
            video_id: id.into(),
            title: format!("t-{id}"),
            artist: "a".into(),
            album: None,
            duration: "3:00".into(),
            kind: TrackKind::Song,
        }
    }

    fn sample() -> Session {
        Session {
            tracks: vec![track("v0"), track("v1"), track("v2")],
            order: vec![2, 0, 1],
            cursor: 1,
            shuffle: true,
            repeat: Repeat::All,
            position_secs: 61.5,
            volume: 0.8,
            muted: false,
            source: Some(QueueSource::Liked),
            updated_at: 1_795_000_000,
        }
    }

    #[test]
    fn session_round_trips_through_a_file() {
        with_temp_file(|file| {
            store_session_to(file, &sample()).unwrap();
            assert_eq!(load_session_from(file), Some(sample()));
        });
    }

    #[test]
    fn the_current_track_is_the_one_the_cursor_stands_on() {
        // Play order v2, v0, v1; the cursor is on the second turn.
        assert_eq!(sample().current().unwrap().video_id, "v0");
    }

    #[test]
    fn a_missing_session_file_is_none_not_a_crash() {
        with_temp_file(|file| {
            assert_eq!(load_session_from(file), None);
        });
    }

    #[test]
    fn a_corrupt_session_file_is_ignored_not_a_crash() {
        with_temp_file(|file| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "{ broken").unwrap();
            assert_eq!(load_session_from(file), None);
        });
    }

    #[test]
    fn out_of_range_position_and_volume_are_brought_back_on_load() {
        with_temp_file(|file| {
            let mut session = sample();
            session.position_secs = -4.0;
            session.volume = 7.0;
            store_session_to(file, &session).unwrap();
            let loaded = load_session_from(file).unwrap();
            assert_eq!(loaded.position_secs, 0.0);
            assert_eq!(loaded.volume, 1.0);
        });
    }

    #[test]
    fn saving_twice_leaves_one_file_and_the_second_session() {
        with_temp_file(|file| {
            store_session_to(file, &sample()).unwrap();
            let dir = file.parent().unwrap();
            let mut later = sample();
            later.position_secs = 12.0;
            store_session_to(file, &later).unwrap();
            // The temp file is renamed away, not left beside the session.
            let files: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(files.len(), 1);
            assert_eq!(load_session_from(file).unwrap().position_secs, 12.0);
        });
    }

    #[test]
    fn a_failed_save_takes_nothing_with_it() {
        // Saving over a path that is a directory cannot work; the error must
        // surface and no temp file may survive.
        with_temp_file(|file| {
            std::fs::create_dir_all(file).unwrap();
            assert!(store_session_to(file, &sample()).is_err());
            let dir = file.parent().unwrap();
            let leftovers: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .filter(|e| {
                    e.as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .ends_with(".tmp")
                })
                .collect();
            assert!(leftovers.is_empty());
        });
    }

    #[test]
    fn a_session_saved_before_sources_records_them_still_loads() {
        with_temp_file(|file| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let legacy = r#"{
                "tracks": [], "order": [], "cursor": 0, "shuffle": false,
                "repeat": "Off", "position_secs": 3.0, "volume": 1.0, "muted": false
            }"#;
            std::fs::write(file, legacy).unwrap();
            let loaded = load_session_from(file).expect("legacy session loads");
            assert_eq!(loaded.source, None);
            assert_eq!(loaded.updated_at, 0);
        });
    }

    #[test]
    fn clearing_a_session_removes_it_and_clearing_again_is_fine() {
        // Through the explicit path: the no-argument form would touch the
        // operator's real session.
        with_temp_file(|file| {
            store_session_to(file, &sample()).unwrap();
            clear_session_from(file);
            assert_eq!(load_session_from(file), None);
            clear_session_from(file);
        });
    }

    #[test]
    fn liked_ids_round_trip_and_save_stably() {
        with_temp_file(|file| {
            let ids = HashSet::from(["b".to_string(), "a".to_string()]);
            store_liked_ids_to(file, &ids).unwrap();
            assert_eq!(load_liked_ids_from(file), ids);
            // The file is sorted, so the same set always reads the same.
            let text = std::fs::read_to_string(file).unwrap();
            assert_eq!(text, r#"["a","b"]"#);
        });
    }

    #[test]
    fn a_missing_or_corrupt_liked_cache_loads_empty_not_a_crash() {
        with_temp_file(|file| {
            assert!(load_liked_ids_from(file).is_empty());
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "{ not a list").unwrap();
            assert!(load_liked_ids_from(file).is_empty());
        });
    }
}
