//! The resolve cache: one file per video under the config dir, holding the
//! resolved stream URL with the headers that must be replayed for it. A
//! replay — and a track standing where the session left off — starts its
//! fetch at once instead of paying the several-second resolver round-trip
//! again.
//!
//! googlevideo URLs carry their own expiry (a few hours); a cached resolve
//! past [`RESOLVE_TTL_MS`] is never served, and a fetch that finds a URL
//! gone early simply re-resolves, as it already does.
//!
//! The files are untrusted input like anything else on disk: one that is
//! corrupt, or names a video with characters that cannot be in a name, is
//! ignored rather than trusted.

pub const RESOLVE_TTL_MS: u64 = 5 * 60 * 60 * 1000;

/// A resolved stream as the cache stores it: the guarded URL and the
/// headers yt-dlp said to replay with it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CachedResolve {
    pub url: String,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    pub resolved_at_ms: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum ResolveCacheError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("bad resolve file {path}: {reason}")]
    BadFile {
        path: std::path::PathBuf,
        reason: String,
    },
    #[error("not a video id: {0}")]
    NotAVideoId(String),
}

pub fn resolve_dir() -> std::path::PathBuf {
    super::config_dir().join("resolve")
}

/// A video id is letters, digits, hyphens and underscores; a name with
/// anything else in it is not a video id, and never a file to open.
fn is_video_id(video_id: &str) -> bool {
    (4..=64).contains(&video_id.len())
        && video_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The cached resolve of a video, if one is still fresh at `now_ms`.
pub fn load_resolve(video_id: &str, now_ms: u64) -> Option<CachedResolve> {
    load_resolve_from(&resolve_dir(), video_id, now_ms)
}

pub fn load_resolve_from(
    dir: &std::path::Path,
    video_id: &str,
    now_ms: u64,
) -> Option<CachedResolve> {
    if !is_video_id(video_id) {
        return None;
    }
    let path = dir.join(format!("{video_id}.json"));
    let text = std::fs::read_to_string(&path).ok()?;
    let entry: CachedResolve = match serde_json::from_str(&text) {
        Ok(entry) => entry,
        Err(e) => {
            eprintln!("ignoring bad resolve cache {}: {e}", path.display());
            return None;
        }
    };
    // At exactly the TTL the URL is past its word: expired.
    (now_ms.saturating_sub(entry.resolved_at_ms) < RESOLVE_TTL_MS).then_some(entry)
}

/// Cache a resolved stream for a video.
pub fn store_resolve(video_id: &str, resolved: &CachedResolve) -> Result<(), ResolveCacheError> {
    store_resolve_to(&resolve_dir(), video_id, resolved)
}

pub fn store_resolve_to(
    dir: &std::path::Path,
    video_id: &str,
    resolved: &CachedResolve,
) -> Result<(), ResolveCacheError> {
    if !is_video_id(video_id) {
        return Err(ResolveCacheError::NotAVideoId(video_id.to_string()));
    }
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{video_id}.json"));
    let json = serde_json::to_string(resolved).map_err(|e| ResolveCacheError::BadFile {
        path: path.clone(),
        reason: e.to_string(),
    })?;
    std::fs::write(&path, json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_temp_dir(f: impl FnOnce(&std::path::Path)) {
        let dir = std::env::temp_dir().join(format!(
            "rt-resolve-test-{}-{}",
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

    fn cached() -> CachedResolve {
        CachedResolve {
            url: "https://rr3---sn-x.googlevideo.com/videoplayback?itag=140&clen=3459077".into(),
            headers: vec![("User-Agent".into(), "com.google.ios.youtube/19.29.1".into())],
            resolved_at_ms: 1_000_000_000,
        }
    }

    #[test]
    fn a_cached_resolve_round_trips_with_its_headers() {
        with_temp_dir(|dir| {
            store_resolve_to(dir, "dQw4w9WgXcQ", &cached()).unwrap();
            let loaded = load_resolve_from(dir, "dQw4w9WgXcQ", 1_000_000_000).unwrap();
            assert_eq!(loaded, cached());
        });
    }

    #[test]
    fn a_resolve_within_ttl_is_served() {
        with_temp_dir(|dir| {
            store_resolve_to(dir, "dQw4w9WgXcQ", &cached()).unwrap();
            let just_before = 1_000_000_000 + RESOLVE_TTL_MS - 1;
            assert!(load_resolve_from(dir, "dQw4w9WgXcQ", just_before).is_some());
        });
    }

    #[test]
    fn an_expired_resolve_is_not_served() {
        with_temp_dir(|dir| {
            store_resolve_to(dir, "dQw4w9WgXcQ", &cached()).unwrap();
            let at_expiry = 1_000_000_000 + RESOLVE_TTL_MS;
            assert!(load_resolve_from(dir, "dQw4w9WgXcQ", at_expiry).is_none());
            let long_after = 1_000_000_000 + 10 * RESOLVE_TTL_MS;
            assert!(load_resolve_from(dir, "dQw4w9WgXcQ", long_after).is_none());
        });
    }

    #[test]
    fn an_older_entry_is_replaced_by_a_fresh_one() {
        with_temp_dir(|dir| {
            store_resolve_to(dir, "dQw4w9WgXcQ", &cached()).unwrap();
            let mut newer = cached();
            newer.resolved_at_ms += 60_000;
            newer.url = "https://rr1---sn-y.googlevideo.com/videoplayback?itag=140".into();
            store_resolve_to(dir, "dQw4w9WgXcQ", &newer).unwrap();
            assert_eq!(
                load_resolve_from(dir, "dQw4w9WgXcQ", newer.resolved_at_ms).unwrap(),
                newer
            );
        });
    }

    #[test]
    fn a_missing_or_corrupt_file_is_none_not_a_crash() {
        with_temp_dir(|dir| {
            assert!(load_resolve_from(dir, "dQw4w9WgXcQ", 0).is_none());
            std::fs::write(dir.join("dQw4w9WgXcQ.json"), "{ broken").unwrap();
            assert!(load_resolve_from(dir, "dQw4w9WgXcQ", 1_000_000_000).is_none());
        });
    }

    #[test]
    fn a_video_id_that_is_not_one_never_becomes_a_file_name() {
        with_temp_dir(|dir| {
            for id in ["..", "../x", "a/b", "a\\b", "x.json", "", "a b", "é"] {
                assert!(store_resolve_to(dir, id, &cached()).is_err(), "{id:?}");
                assert!(load_resolve_from(dir, id, 0).is_none(), "{id:?}");
            }
            assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0);
        });
    }
}
