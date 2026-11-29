//! Outbound HTTP for the hosts that are not InnerTube: artwork and timed
//! lyrics. Every request goes through the shared URL guard first (https,
//! allowlisted host, public addresses) and follows no redirects, because the
//! guard approved exactly the URL asked for and nothing after it.

use crate::guard::guard;
use std::time::Duration;

const USER_AGENT: &str = "bzvibs/0.1 (desktop YouTube Music client)";
const TIMEOUT: Duration = Duration::from_secs(12);

/// A thumbnail is a few hundred kilobytes; a lyrics record a few kilobytes.
/// Anything past this is not an answer this client asked for.
const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum HttpError {
    #[error("blocked url: {0}")]
    Guard(#[from] crate::GuardError),
    #[error("lookup took too long: {0}")]
    Join(#[from] tokio::task::JoinError),
    #[error("network: {0}")]
    Reqwest(#[from] reqwest::Error),
    #[error("http status {0}")]
    Status(u16),
    #[error("answer too large: {0} bytes")]
    TooLarge(usize),
    #[error("not json: {0}")]
    Decode(#[from] serde_json::Error),
}

fn client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .build()
}

/// GET `url` and return its bytes. The guard resolves the host, so it runs
/// off the async worker.
pub async fn get_bytes(url: &str) -> Result<Vec<u8>, HttpError> {
    let raw = url.to_string();
    let url = tokio::task::spawn_blocking(move || guard(&raw)).await??;
    let response = client()?
        .get(url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .send()
        .await?;
    // A 3xx is an error here too: `error_for_status` lets redirects through,
    // and this client never follows one.
    let status = response.status();
    if !status.is_success() {
        return Err(HttpError::Status(status.as_u16()));
    }
    let bytes = response.bytes().await?;
    if bytes.len() > MAX_BYTES {
        return Err(HttpError::TooLarge(bytes.len()));
    }
    Ok(bytes.to_vec())
}

/// GET `url` and read its body as JSON.
pub async fn get_json(url: &str) -> Result<serde_json::Value, HttpError> {
    let bytes = get_bytes(url).await?;
    Ok(serde_json::from_slice(&bytes)?)
}
