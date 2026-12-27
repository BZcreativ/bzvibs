//! Fetching bytes for an already-guarded stream URL. Redirects are
//! followed by hand, one hop at a time, each hop guarded anew — the
//! first URL was checked, and so is every one the CDN sends the request
//! to (googlevideo load-balances by 302 between its rrN nodes, so a
//! valid stream may legitimately answer with a redirect).

use crate::ytdlp::ResolvedStream;
use std::io;
use std::net::{IpAddr, ToSocketAddrs};
use std::time::Duration;
use url::Url;

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("unexpected status {0}")]
    Status(u16),
    #[error("stream ended after {0} bytes, expected {1}")]
    Truncated(u64, u64),
    #[error("no Content-Range on the size probe (status {0})")]
    NoLength(u16),
    #[error("redirect ({0}) without a Location header")]
    NoLocation(u16),
    #[error("unreadable Location header: {0}")]
    BadLocation(String),
    #[error("redirect refused: {0}")]
    Redirect(#[from] rt_api::GuardError),
    #[error("too many redirects")]
    TooManyRedirects,
}

/// How long the CDN may take to connect, and to send its next bytes.
const STALL: Duration = Duration::from_secs(10);

fn client(stall: Duration) -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(stall)
        .read_timeout(stall)
        // Redirects are followed by hand below, one guarded hop at a time.
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

const UA: &str = "Mozilla/5.0";
const CHUNK: u64 = 512 * 1024;
/// A CDN may hand the request to another node; a hop is followed after the
/// guard clears it, at most this many times.
const MAX_HOPS: usize = 5;

/// Build a request carrying the resolver's headers (they are what the CDN
/// expects; a URL resolved for a non-browser client answers 403 to a plain
/// browser UA) plus this module's own Range header.
fn request_to(
    client: &reqwest::Client,
    url: &Url,
    headers: &[(String, String)],
    range: Option<String>,
) -> reqwest::RequestBuilder {
    let mut rb = client.get(url.clone());
    if headers.is_empty() {
        rb = rb.header("User-Agent", UA);
    } else {
        for (k, v) in headers {
            // Range is ours to set; skip anything the resolver sent for it.
            if !k.eq_ignore_ascii_case("range") {
                rb = rb.header(k, v);
            }
        }
    }
    if let Some(r) = range {
        rb = rb.header("Range", r);
    }
    rb
}

/// The next URL of a redirect: the `Location` resolved against the URL just
/// requested, then guarded like any first request — https, an allowed host,
/// public addresses. The injected resolver keeps this testable.
fn hop_with(
    location: &str,
    from: &Url,
    resolve: impl Fn(&str) -> io::Result<Vec<IpAddr>>,
) -> Result<Url, FetchError> {
    let next = from
        .join(location)
        .map_err(|_| FetchError::BadLocation(location.to_string()))?;
    rt_api::guard_with(next.as_str(), resolve).map_err(FetchError::Redirect)
}

fn hop(location: &str, from: &Url) -> Result<Url, FetchError> {
    hop_with(location, from, |host| {
        (host, 443u16)
            .to_socket_addrs()
            .map(|it| it.map(|a| a.ip()).collect())
    })
}

/// Send one request, following redirects hop by hop; every hop is guarded
/// before it is asked for. The reply is returned whatever its status.
async fn send(
    client: &reqwest::Client,
    url: &Url,
    headers: &[(String, String)],
    range: Option<String>,
) -> Result<reqwest::Response, FetchError> {
    let mut current = url.clone();
    for _ in 0..=MAX_HOPS {
        let resp = request_to(client, &current, headers, range.clone())
            .send()
            .await?;
        if !resp.status().is_redirection() {
            return Ok(resp);
        }
        let status = resp.status().as_u16();
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or(FetchError::NoLocation(status))?
            .to_string();
        let next = tokio::task::spawn_blocking(move || hop(&location, &current))
            .await
            .map_err(|e| FetchError::BadLocation(format!("hop check: {e}")))??;
        current = next;
    }
    Err(FetchError::TooManyRedirects)
}

/// Fetch the whole stream into memory. itag-140 tracks are ~2 MB per
/// minute, so whole-track fetch matches the decode-everything pipeline.
///
/// Fetched as ranged chunks: the CDN honors ranged reads reliably while
/// unbounded full-body reads can stall (measured 2026-11-18), and chunked
/// downloads are also what the youtui player uses. A status that points at
/// the URL itself (a stale 403, a 5xx) comes back at once — retrying it on
/// the same URL is pointless; the caller re-resolves. Connection errors are
/// worth retries here.
/// Downloads the whole track. `on_progress` reports `(bytes_done, total)`
/// right after the length probe and again after every chunk that lands; a
/// total of 0 means the size stayed unknown, and the callback still
/// carries the bytes fetched so far.
pub async fn fetch_full(
    resolved: &ResolvedStream,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<Vec<u8>, FetchError> {
    let client = client(STALL)?;

    // Probe the total size with a one-byte range; Content-Range carries
    // "bytes 0-0/<total>".
    let probe = send(
        &client,
        &resolved.url,
        &resolved.headers,
        Some("bytes=0-0".into()),
    )
    .await?;
    if !probe.status().is_success() {
        return Err(FetchError::Status(probe.status().as_u16()));
    }
    let total: u64 = probe
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit('/').next())
        .and_then(|s| s.trim().parse().ok())
        .ok_or_else(|| FetchError::NoLength(probe.status().as_u16()))?;
    on_progress(0, total);

    let mut out = Vec::with_capacity(total as usize);
    let mut pos = 0u64;
    while pos < total {
        let end = (pos + CHUNK - 1).min(total - 1);
        let range = format!("bytes={pos}-{end}");
        let mut chunk: Option<Vec<u8>> = None;
        let mut last_err: Option<reqwest::Error> = None;
        for attempt in 0..3u32 {
            match send(
                &client,
                &resolved.url,
                &resolved.headers,
                Some(range.clone()),
            )
            .await
            {
                Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                    Ok(b) => {
                        chunk = Some(b.to_vec());
                        break;
                    }
                    Err(e) => last_err = Some(e),
                },
                // A 3xx never reaches here (send follows it); 4xx and 5xx
                // point at the URL, so retrying the same one is pointless.
                Ok(resp) => return Err(FetchError::Status(resp.status().as_u16())),
                // Connection-level: worth a retry on the same URL.
                Err(FetchError::Http(e)) => last_err = Some(e),
                Err(e) => return Err(e),
            }
            tokio::time::sleep(Duration::from_millis(300 * u64::from(attempt + 1))).await;
        }
        let bytes = chunk.ok_or_else(|| {
            last_err
                .map(FetchError::Http)
                .unwrap_or(FetchError::Truncated(pos, total))
        })?;
        let want = (end - pos + 1) as usize;
        if bytes.len() != want {
            return Err(FetchError::Truncated(pos + bytes.len() as u64, total));
        }
        out.extend_from_slice(&bytes);
        on_progress((pos + bytes.len() as u64).min(total), total);
        pos = end + 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The system resolver, replaced so the tests never touch DNS.
    fn resolves_to(addrs: &[IpAddr]) -> impl Fn(&str) -> io::Result<Vec<IpAddr>> + '_ {
        move |_host| Ok(addrs.to_vec())
    }

    fn base() -> Url {
        Url::parse("https://rr3---sn-aigl6ner.googlevideo.com/videoplayback?old=1").unwrap()
    }

    #[tokio::test]
    async fn a_server_that_goes_silent_is_an_error_not_a_hang() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", silent.local_addr().unwrap());
        let sent = client(Duration::from_millis(100))
            .unwrap()
            .get(url)
            .send()
            .await;
        assert!(sent.unwrap_err().is_timeout());
    }

    #[test]
    fn a_relative_location_joins_the_url_just_requested() {
        let next = hop_with(
            "videoplayback?hop=2",
            &base(),
            resolves_to(&["1.1.1.1".parse().unwrap()]),
        )
        .unwrap();
        assert_eq!(
            next.host_str().unwrap(),
            "rr3---sn-aigl6ner.googlevideo.com"
        );
        assert_eq!(next.query(), Some("hop=2"));
    }

    #[test]
    fn an_absolute_location_is_taken_whole() {
        let next = hop_with(
            "https://rr7---sn-jvhh4pcgx-ajts.googlevideo.com/videoplayback?hop=9",
            &base(),
            resolves_to(&["1.1.1.1".parse().unwrap()]),
        )
        .unwrap();
        assert_eq!(
            next.host_str().unwrap(),
            "rr7---sn-jvhh4pcgx-ajts.googlevideo.com"
        );
        assert_eq!(next.query(), Some("hop=9"));
    }

    #[test]
    fn a_plain_http_hop_is_refused_before_any_resolution() {
        // The resolver would panic: the scheme check must fire first.
        let result = hop_with(
            "http://rr3---sn-aigl6ner.googlevideo.com/x",
            &base(),
            |_| panic!("resolver must not run for a blocked scheme"),
        );
        assert!(matches!(result, Err(FetchError::Redirect(_))));
    }

    #[test]
    fn a_foreign_host_is_refused_before_any_resolution() {
        let result = hop_with("https://evil.example.com/x", &base(), |_| {
            panic!("resolver must not run for a blocked host")
        });
        assert!(matches!(result, Err(FetchError::Redirect(_))));
    }

    #[test]
    fn a_hop_to_a_private_address_is_refused() {
        let result = hop_with(
            "https://rr3---sn-aigl6ner.googlevideo.com/x",
            &base(),
            resolves_to(&["192.168.1.5".parse().unwrap()]),
        );
        assert!(matches!(result, Err(FetchError::Redirect(_))));
    }

    #[test]
    fn a_location_is_joined_not_rejected() {
        // The url crate accepts a stray "%" (it stays literal in the path),
        // so a CDN sending one still yields a guarded, well-formed hop.
        let next = hop_with("%", &base(), resolves_to(&["1.1.1.1".parse().unwrap()])).unwrap();
        assert_eq!(
            next.host_str().unwrap(),
            "rr3---sn-aigl6ner.googlevideo.com"
        );
    }
}
