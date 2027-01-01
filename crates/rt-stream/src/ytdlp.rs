//! Stream resolution. Native InnerTube extraction is attestation-gated
//! today (the poToken wall, measured 2026-11-18), so the primary resolver
//! runs yt-dlp as a subprocess, the design the maintained youtui player
//! also falls back on. The subprocess mechanics live in [`crate::proc`]:
//! fixed literal command line, URL over stdin. A native implementation can
//! slot in behind the trait when the ecosystem recovers.

use crate::id::VideoId;
use crate::proc;
use rt_api::guard;

/// A resolved, guarded, directly fetchable stream URL plus the request
/// headers yt-dlp itself would send. googlevideo binds some URLs (notably
/// the VISIONOS client) to a specific User-Agent; replaying the resolver's
/// headers is what keeps those fetches from returning 403.
#[derive(Debug, Clone)]
pub struct ResolvedStream {
    pub url: url::Url,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    #[error("yt-dlp not runnable: {0}")]
    NotRunnable(String),
    #[error("yt-dlp failed: {0}")]
    YtDlp(String),
    #[error("yt-dlp produced no url")]
    EmptyOutput,
    #[error("resolved url rejected: {0}")]
    Guard(#[from] rt_api::GuardError),
}

/// The stderr a user should see. Batch-file mode (`--batch-file -`) makes
/// yt-dlp announce its stdin housekeeping on every run ("Reading URLs from
/// STDIN - EOF (Ctrl+Z) to end:"), which used to ride along with the
/// actual diagnosis into the error banner. The `ERROR:` lines are the
/// diagnosis; keep those when present, otherwise whatever output remains.
fn user_facing_stderr(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("Reading URLs from STDIN"))
        .collect();
    let errors: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| l.starts_with("ERROR:"))
        .collect();
    if errors.is_empty() {
        lines.join("\n")
    } else {
        errors.join("\n")
    }
}

// One implementation today, never used as a dyn object. Desugared with a
// Send bound so futures can cross into the UI runtime in PR-7.
pub trait StreamResolver {
    fn resolve(
        &self,
        id: &VideoId,
    ) -> impl std::future::Future<Output = Result<ResolvedStream, ResolveError>> + Send;
}

/// Resolves itag 140 (audio-only m4a, decodable by symphonia), or the
/// picture alone as H.264, via yt-dlp.
/// The binary is found through PATH (or the working directory on Windows).
///
/// `use_session` offers the signed-in session (see rt-api's resolver
/// cookie file) as the **fallback**: the resolve runs
/// anonymously first, because presenting a cookie switches yt-dlp onto
/// the cookie-capable web-family clients, which for some accounts are
/// currently SABR-walled — YouTube answers them with formats that carry
/// no direct URL at all (yt-dlp issue 12482, observed live 2026-12-06).
/// The anonymous default clients still serve itag 140; when they meet
/// the bot-check wall instead ("Sign in to confirm you're not a bot"),
/// the session is exactly what can answer it, so the resolve is retried
/// with the cookie.
#[derive(Debug, Clone, Default)]
pub struct YtDlpResolver {
    pub use_session: bool,
    /// Resolve the picture, without sound, instead of the audio.
    pub video: bool,
}

impl YtDlpResolver {
    /// Cheap availability probe: an empty batch still runs the binary, so
    /// a spawn error means yt-dlp is missing while any output means present.
    pub async fn is_available(&self) -> bool {
        proc::run_with_stdin_line("", proc::AUDIO, None)
            .await
            .is_ok()
    }
}

/// Parse the resolver's output: a `--dump-json` line (preferred: carries
/// the format URL and its http_headers) or a bare URL line (fallback).
/// No guard here: the guard runs once, in `resolve`, so a fixture test of
/// parsing never touches the network.
fn parse_resolved(stdout: &str) -> Result<(url::Url, Vec<(String, String)>), ResolveError> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err(ResolveError::EmptyOutput);
    }
    // yt-dlp -J prints one JSON object for one URL; accept a multi-line
    // pretty form too by parsing the whole capture first.
    let json_text = if trimmed.starts_with('{') {
        Some(trimmed)
    } else {
        trimmed.lines().find(|l| l.trim().starts_with('{'))
    };

    if let Some(text) = json_text
        && let Ok(json) = serde_json::from_str::<serde_json::Value>(text)
    {
        // Prefer the format yt-dlp chose; fall back to `url`.
        let wanted = json.get("format_id").and_then(|v| v.as_str());
        let wanted = wanted.unwrap_or(proc::AUDIO);
        let formats = json
            .get("formats")
            .and_then(|f| f.as_array())
            .cloned()
            .unwrap_or_default();
        let chosen = formats
            .iter()
            .find(|f| f.get("format_id").and_then(|v| v.as_str()) == Some(wanted))
            .or_else(|| formats.iter().find(|f| f.get("url").is_some()))
            .cloned();
        let (url_str, headers) = match chosen {
            Some(f) => (
                f.get("url").and_then(|v| v.as_str()).map(str::to_string),
                f.get("http_headers")
                    .and_then(|h| h.as_object())
                    .map(|m| {
                        m.iter()
                            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
            ),
            None => (
                json.get("url").and_then(|v| v.as_str()).map(str::to_string),
                Vec::new(),
            ),
        };
        let url_str = url_str.ok_or(ResolveError::EmptyOutput)?;
        let url = url::Url::parse(&url_str)
            .map_err(|_| ResolveError::YtDlp(format!("unparseable url: {url_str:?}")))?;
        return Ok((url, headers));
    }

    // Bare URL fallback: the first non-empty line.
    let line = trimmed
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(trimmed)
        .trim();
    let url = url::Url::parse(line)
        .map_err(|_| ResolveError::YtDlp(format!("unparseable output: {line:?}")))?;
    Ok((url, Vec::new()))
}

/// Parse and guard a successful resolver run into a fetchable stream.
fn into_resolved(output: &std::process::Output) -> Result<ResolvedStream, ResolveError> {
    let (raw, headers) = parse_resolved(&String::from_utf8_lossy(&output.stdout))?;
    let guarded = guard(raw.as_str())?;
    Ok(ResolvedStream {
        url: guarded,
        headers,
    })
}

fn run_error(e: std::io::Error) -> ResolveError {
    if e.kind() == std::io::ErrorKind::TimedOut {
        ResolveError::YtDlp("timed out waiting for the process".to_string())
    } else {
        ResolveError::NotRunnable(e.to_string())
    }
}

/// The wall text that a signed-in session exists to answer.
fn is_bot_wall(stderr: &str) -> bool {
    stderr.to_ascii_lowercase().contains("sign in to confirm")
}

impl StreamResolver for YtDlpResolver {
    async fn resolve(&self, id: &VideoId) -> Result<ResolvedStream, ResolveError> {
        // Anonymous first (see the struct's docs): the cookie-capable
        // clients are SABR-walled for some accounts, the anonymous
        // defaults are not.
        let format = if self.video { proc::VIDEO } else { proc::AUDIO };
        let output = proc::run_with_stdin_line(&id.watch_url(), format, None)
            .await
            .map_err(run_error)?;
        if !output.status.success() {
            let stderr = user_facing_stderr(&String::from_utf8_lossy(&output.stderr));
            // The bot wall is the one failure the session can clear:
            // retry once, authenticated, before this track is given up.
            if self.use_session
                && is_bot_wall(&stderr)
                && let Some(cookie) = rt_api::oauth::resolver_cookie_file()
            {
                let cookie = Some(cookie.path());
                let authed = proc::run_with_stdin_line(&id.watch_url(), format, cookie)
                    .await
                    .map_err(run_error)?;
                if !authed.status.success() {
                    return Err(ResolveError::YtDlp(user_facing_stderr(
                        &String::from_utf8_lossy(&authed.stderr),
                    )));
                }
                return into_resolved(&authed);
            }
            return Err(ResolveError::YtDlp(stderr));
        }
        into_resolved(&output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_first_url_line_from_fixture_output() {
        let fixture = "\nhttps://rr3---sn-jvhh4pcgx-ajts.googlevideo.com/videoplayback?itag=140&clen=3459077\n";
        let (url, headers) = parse_resolved(fixture).unwrap();
        assert_eq!(
            url.host_str(),
            Some("rr3---sn-jvhh4pcgx-ajts.googlevideo.com")
        );
        assert!(headers.is_empty(), "bare URL carries no headers");
    }

    #[test]
    fn dump_json_yields_itag_140_url_and_its_headers() {
        // Trimmed shape of yt-dlp -J output: two formats, only 140 is m4a
        // audio. The VISIONOS UA is the header that matters for googlevideo.
        let fixture = r#"{"id":"PY2j2S_mybo","formats":[
            {"format_id":"251","url":"https://cdn.example/webm","http_headers":{"User-Agent":"audio-ua"}},
            {"format_id":"140","url":"https://rr3---sn-x.googlevideo.com/videoplayback?itag=140","http_headers":{"User-Agent":"com.google.ios.youtube/19.29.1","Accept":"*/*"}}
        ]}"#;
        let (url, headers) = parse_resolved(fixture).unwrap();
        assert_eq!(url.host_str(), Some("rr3---sn-x.googlevideo.com"));
        assert_eq!(
            url.query_pairs()
                .find(|(k, _)| k == "itag")
                .map(|(_, v)| v.to_string()),
            Some("140".into())
        );
        assert!(
            headers
                .iter()
                .any(|(k, v)| k == "User-Agent" && v.contains("google.ios")),
            "the format's UA must be replayed: {headers:?}"
        );
    }

    #[test]
    fn dump_json_without_formats_falls_back_to_top_level_url() {
        let fixture = r#"{"url":"https://rr1---sn-y.googlevideo.com/videoplayback?itag=140"}"#;
        let (url, headers) = parse_resolved(fixture).unwrap();
        assert_eq!(url.host_str(), Some("rr1---sn-y.googlevideo.com"));
        assert!(headers.is_empty());
    }

    #[test]
    fn empty_output_is_its_own_error() {
        assert!(matches!(
            parse_resolved("   \n"),
            Err(ResolveError::EmptyOutput)
        ));
    }

    #[test]
    fn stdin_housekeeping_is_stripped_from_stderr() {
        // What yt-dlp actually writes on a bot-check failure in batch mode.
        let stderr = "Reading URLs from STDIN - EOF (Ctrl+Z) to end:\r\n\
                      ERROR: [youtube] 0am_BfODDvc: Sign in to confirm you\u{2019}re not a bot.\r\n";
        assert_eq!(
            user_facing_stderr(stderr),
            "ERROR: [youtube] 0am_BfODDvc: Sign in to confirm you\u{2019}re not a bot."
        );
    }

    #[test]
    fn stderr_without_error_lines_keeps_the_rest() {
        let stderr = "Reading URLs from STDIN - EOF (Ctrl+Z) to end:\nno such option: -z\n";
        assert_eq!(user_facing_stderr(stderr), "no such option: -z");
    }

    #[test]
    fn multiple_error_lines_all_survive() {
        let stderr = "Reading URLs from STDIN - EOF (Ctrl+Z) to end:\n\
                      ERROR: [youtube] a: gone\n\
                      ERROR: [youtube] b: gone\n";
        assert_eq!(
            user_facing_stderr(stderr),
            "ERROR: [youtube] a: gone\nERROR: [youtube] b: gone"
        );
    }

    #[test]
    fn only_the_bot_wall_qualifies_for_the_authenticated_retry() {
        // The wall itself, in the wording the anonymous run produces.
        assert!(is_bot_wall(
            "ERROR: [youtube] 0am_BfODDvc: Sign in to confirm you\u{2019}re not a bot."
        ));
        // An age check is also answered by a session, and shares the shape.
        assert!(is_bot_wall(
            "ERROR: [youtube] a: Sign in to confirm your age"
        ));
        // Dead videos and resolver trouble are not: re-running them with
        // the session would only double the failure latency.
        assert!(!is_bot_wall(
            "ERROR: [youtube] a: This video is not available"
        ));
        assert!(!is_bot_wall(
            "ERROR: [youtube] a: Requested format is not available."
        ));
        assert!(!is_bot_wall(
            "yt-dlp failed: timed out waiting for the process"
        ));
    }
}
