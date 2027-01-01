//! One purpose-built subprocess runner: runs yt-dlp with a fixed
//! command line and feeds it a single URL over stdin (batch-file mode).
//! The injection property this module defends: no attacker-controlled
//! string is ever part of the argument vector or the program name. The
//! binary is resolved by the OS from PATH (or the working directory on
//! Windows). The one runtime-varying argument, `--cookies <path>`, is a
//! file path this app itself wrote into its own data directory (see
//! [`rt_api`]'s resolver cookie file) — never free text from a user or
//! the network.

use std::time::Duration;

// `-J` (dump-json) instead of `-g`: the JSON carries the format's
// http_headers, which googlevideo URLs bound to a non-browser client (for
// example c=VISIONOS) require on replay. A bare URL with the wrong UA
// answers 403.
const FIXED_ARGV: [&str; 4] = ["--no-warnings", "-J", "--batch-file", "-"];

/// Which of a video's streams to ask for: a yt-dlp format, always one of
/// these literals.
pub const AUDIO: &str = "140";
/// H.264, which Windows decodes itself, at a size that is a quick download.
pub const VIDEO: &str = "bestvideo[vcodec^=avc1][height<=480][protocol=https]";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Past this a resolve is stuck, not slow (measured p50: 6.7 s).
const TIMEOUT: Duration = Duration::from_secs(60);

async fn within<T>(
    limit: Duration,
    work: impl Future<Output = std::io::Result<T>>,
) -> std::io::Result<T> {
    tokio::time::timeout(limit, work)
        .await
        .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()))
}

/// Run the resolver and return its captured output. `url_line` goes to the
/// child's stdin only. `cookie_path`, when given, authenticates the
/// resolve (a bot-check answer without cookies is a wall).
pub async fn run_with_stdin_line(
    url_line: &str,
    format: &'static str,
    cookie_path: Option<&std::path::Path>,
) -> std::io::Result<std::process::Output> {
    let mut command = tokio::process::Command::new("yt-dlp");
    // yt-dlp is a console program: without this, Windows opens a console
    // window for it on every resolve.
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    let mut child = command
        .args(["-f", format])
        .args(FIXED_ARGV)
        .args(
            cookie_path
                .iter()
                .flat_map(|p| ["--cookies".as_ref(), p.as_os_str()]),
        )
        // yt-dlp is Python: over a pipe it encodes stderr with the locale
        // charset (cp1252 on Windows), turning the ’ in yt-dlp messages
        // into bytes that are invalid UTF-8 for our lossy read. A fixed,
        // literal env pin (like the argv above, nothing attacker-varying)
        // keeps the captured stderr valid UTF-8.
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        // A timed-out or cancelled resolve must not leave yt-dlp running.
        .kill_on_drop(true)
        .spawn()?;
    within(TIMEOUT, async move {
        if let Some(stdin) = child.stdin.as_mut() {
            use tokio::io::AsyncWriteExt;
            stdin.write_all(url_line.as_bytes()).await?;
            stdin.shutdown().await?;
        }
        child.wait_with_output().await
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_resolver_that_never_answers_times_out() {
        let stuck = std::future::pending::<std::io::Result<()>>();
        let err = within(Duration::from_millis(10), stuck).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }
}
