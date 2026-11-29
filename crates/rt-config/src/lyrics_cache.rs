//! The lyrics cache: one file per video under the config dir, holding the
//! lines with their timing and the nudge set for that track. A replay reads
//! its lyrics from here, at once and offline, instead of asking again.
//!
//! The files are untrusted input like anything else on disk: one that is
//! corrupt, or names a video with characters that cannot be in a name, is
//! ignored rather than trusted.

use rt_api::Lyrics;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum LyricsCacheError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("bad lyrics file {path}: {reason}")]
    BadFile { path: PathBuf, reason: String },
    #[error("not a video id: {0}")]
    NotAVideoId(String),
}

/// A video id is eleven letters, digits, hyphens and underscores; a name
/// with anything else in it is not a video id, and never a file to open.
fn is_video_id(video_id: &str) -> bool {
    (4..=64).contains(&video_id.len())
        && video_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn lyrics_dir() -> PathBuf {
    super::config_dir().join("lyrics")
}

/// The cached lyrics of a video, if there are any.
pub fn load_lyrics(video_id: &str) -> Option<Lyrics> {
    load_lyrics_from(&lyrics_dir(), video_id)
}

pub fn load_lyrics_from(dir: &Path, video_id: &str) -> Option<Lyrics> {
    if !is_video_id(video_id) {
        return None;
    }
    let path = dir.join(format!("{video_id}.json"));
    let text = std::fs::read_to_string(&path).ok()?;
    match serde_json::from_str::<Lyrics>(&text) {
        Ok(lyrics) => Some(repaired(lyrics)),
        Err(e) => {
            eprintln!("ignoring bad lyrics cache {}: {e}", path.display());
            None
        }
    }
}

/// Keep the cache usable: lines sorted (the active-line lookup is a binary
/// search over sorted lines), and nothing in it that is not lyrics.
fn repaired(mut lyrics: Lyrics) -> Lyrics {
    if let Some(lines) = lyrics.timed.as_mut() {
        lines.sort_by_key(|line| line.start_ms);
        if lines.is_empty() {
            lyrics.timed = None;
        }
    }
    lyrics
}

/// Cache the lyrics of a video. Timed or not, whatever was found: the
/// point is not asking again for a track that was already looked up.
pub fn store_lyrics(video_id: &str, lyrics: &Lyrics) -> Result<(), LyricsCacheError> {
    store_lyrics_to(&lyrics_dir(), video_id, lyrics)
}

pub fn store_lyrics_to(
    dir: &Path,
    video_id: &str,
    lyrics: &Lyrics,
) -> Result<(), LyricsCacheError> {
    if !is_video_id(video_id) {
        return Err(LyricsCacheError::NotAVideoId(video_id.to_string()));
    }
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{video_id}.json"));
    let json = serde_json::to_string(&lyrics).map_err(|e| LyricsCacheError::BadFile {
        path: path.clone(),
        reason: e.to_string(),
    })?;
    std::fs::write(&path, json)?;
    Ok(())
}

/// Forget every cached lyric.
pub fn clear_lyrics() -> Result<(), LyricsCacheError> {
    clear_lyrics_in(&lyrics_dir())
}

pub fn clear_lyrics_in(dir: &Path) -> Result<(), LyricsCacheError> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_api::LyricLine;

    fn with_temp_dir(f: impl FnOnce(&Path)) {
        let dir = std::env::temp_dir().join(format!(
            "rt-lyrics-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        f(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn timed() -> Lyrics {
        Lyrics::timed(
            vec![
                LyricLine {
                    start_ms: 20_000,
                    text: "second".into(),
                },
                LyricLine {
                    start_ms: 10_000,
                    text: "first".into(),
                },
            ],
            "Test".to_string(),
        )
    }

    #[test]
    fn timed_lyrics_round_trip_with_their_nudge() {
        with_temp_dir(|dir| {
            let mut lyrics = timed();
            lyrics.offset_ms = 500;
            store_lyrics_to(dir, "dQw4w9WgXcQ", &lyrics).unwrap();
            let loaded = load_lyrics_from(dir, "dQw4w9WgXcQ").unwrap();
            assert_eq!(loaded.offset_ms, 500);
            assert!(loaded.is_synced());
            assert_eq!(loaded.source, "Test");
        });
    }

    #[test]
    fn plain_lyrics_round_trip_too() {
        with_temp_dir(|dir| {
            let lyrics = Lyrics::plain("words\nmore words".into(), "YouTube".into());
            store_lyrics_to(dir, "kJQP7kiw5Fk", &lyrics).unwrap();
            let loaded = load_lyrics_from(dir, "kJQP7kiw5Fk").unwrap();
            assert!(!loaded.is_synced());
            assert_eq!(loaded.plain, "words\nmore words");
        });
    }

    #[test]
    fn lines_that_are_out_of_order_are_sorted_on_load() {
        // The active line is found by binary search, which needs sorted
        // lines; a file written by anything else cannot be assumed to be.
        with_temp_dir(|dir| {
            store_lyrics_to(dir, "aaaaaaaaaaa", &timed()).unwrap();
            let path = dir.join("aaaaaaaaaaa.json");
            let mut value: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            value["timed"].as_array_mut().unwrap().reverse();
            std::fs::write(&path, value.to_string()).unwrap();
            let loaded = load_lyrics_from(dir, "aaaaaaaaaaa").unwrap();
            let starts: Vec<u64> = loaded.timed.unwrap().iter().map(|l| l.start_ms).collect();
            assert_eq!(starts, vec![10_000, 20_000]);
        });
    }

    #[test]
    fn a_missing_or_corrupt_file_is_none_not_a_crash() {
        with_temp_dir(|dir| {
            assert!(load_lyrics_from(dir, "dQw4w9WgXcQ").is_none());
            std::fs::write(dir.join("dQw4w9WgXcQ.json"), "{ broken").unwrap();
            assert!(load_lyrics_from(dir, "dQw4w9WgXcQ").is_none());
        });
    }

    #[test]
    fn a_video_id_that_is_not_one_never_becomes_a_file_name() {
        // No path separators, no dots, nothing that walks out of the dir.
        with_temp_dir(|dir| {
            for id in ["..", "../x", "a/b", "a\\b", "x.json", "", "a b", "é"] {
                assert!(store_lyrics_to(dir, id, &timed()).is_err(), "{id:?}");
                assert!(load_lyrics_from(dir, id).is_none(), "{id:?}");
            }
            assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0);
        });
    }

    #[test]
    fn an_empty_timed_list_reads_as_plain() {
        with_temp_dir(|dir| {
            std::fs::write(
                dir.join("aaaaaaaaaaa.json"),
                r#"{"timed":[],"plain":"","source":"x","offset_ms":0}"#,
            )
            .unwrap();
            assert!(!load_lyrics_from(dir, "aaaaaaaaaaa").unwrap().is_synced());
        });
    }

    #[test]
    fn clearing_removes_the_cache_and_clearing_again_is_fine() {
        with_temp_dir(|dir| {
            store_lyrics_to(dir, "dQw4w9WgXcQ", &timed()).unwrap();
            clear_lyrics_in(dir).unwrap();
            assert!(load_lyrics_from(dir, "dQw4w9WgXcQ").is_none());
            clear_lyrics_in(dir).unwrap();
        });
    }
}
