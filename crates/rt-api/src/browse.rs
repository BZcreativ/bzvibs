//! Raw InnerTube requests for the pages ytmapi-rs does not type: the Home
//! feed, Explore, the charts, moods, and any page a shelf's **More** leads
//! to. The request is built here; the answer comes back as plain JSON for
//! this crate's own readers.

use crate::ApiError;
use std::borrow::Cow;
use ytmapi_rs::YtMusic;
use ytmapi_rs::auth::AuthToken;
use ytmapi_rs::parse::{ParseFrom, ProcessedResult};
use ytmapi_rs::query::{PostMethod, PostQuery, Query};

/// One raw `browse` call. Owning the request is what lets a page load on
/// demand: the continuation token is plain data the caller holds between
/// clicks, instead of a borrowed stream replayed from page one.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Browse<'a> {
    pub browse_id: &'a str,
    /// Selects a view of a page: a mood on Home.
    pub params: Option<&'a str>,
    /// Where the previous page left off, for every page after the first.
    pub continuation: Option<Continuation<'a>>,
}

/// What a page hands back for the one after it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Continuation<'a> {
    pub token: &'a str,
    /// The click-tracking value that rode along with the token. Some pages
    /// (Home) answer a continuation sent without it with an empty shell.
    pub click: Option<&'a str>,
}

/// Output marker for a [`Browse`]: the answer is read by this crate, which
/// only needs a query type to send the request through.
#[derive(Debug)]
pub(crate) struct RawJson;

impl<A: AuthToken> Query<A> for Browse<'_> {
    type Output = RawJson;
    type Method = PostMethod;
}

impl PostQuery for Browse<'_> {
    fn header(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut header = serde_json::Map::new();
        header.insert("browseId".to_string(), serde_json::json!(self.browse_id));
        if let Some(params) = self.params {
            header.insert("params".to_string(), serde_json::json!(params));
        }
        header
    }

    fn params(&self) -> Vec<(&str, Cow<'_, str>)> {
        // The same wire shape as ytmapi's own GetContinuationsQuery, plus
        // the click-tracking value where the page sent one.
        let Some(continuation) = self.continuation else {
            return Vec::new();
        };
        let mut params = vec![
            ("ctoken", Cow::Borrowed(continuation.token)),
            ("continuation", Cow::Borrowed(continuation.token)),
        ];
        if let Some(click) = continuation.click {
            params.push(("itct", Cow::Borrowed(click)));
        }
        params
    }

    fn path(&self) -> &str {
        "browse"
    }
}

impl ParseFrom<Browse<'_>> for RawJson {
    fn parse_from(_: ProcessedResult<Browse<'_>>) -> ytmapi_rs::Result<Self> {
        Ok(RawJson)
    }
}

/// Send a [`Browse`] and return the answer as JSON. The token's own check
/// turns an InnerTube error object into an `Err` first.
pub(crate) async fn browse_of<T: AuthToken>(
    yt: &YtMusic<T>,
    request: Browse<'_>,
) -> Result<serde_json::Value, ApiError> {
    let json = yt.json_query(request).await?;
    serde_json::to_value(json).map_err(|e| ApiError::Other(e.to_string()))
}

/// Any other InnerTube POST, by path and body, for the diagnostics probe.
/// Production code reads pages through typed methods instead.
#[derive(Debug, Clone)]
pub(crate) struct RawPost {
    pub path: String,
    pub header: serde_json::Map<String, serde_json::Value>,
}

impl<A: AuthToken> Query<A> for RawPost {
    type Output = RawJson;
    type Method = PostMethod;
}

impl PostQuery for RawPost {
    fn header(&self) -> serde_json::Map<String, serde_json::Value> {
        self.header.clone()
    }

    fn params(&self) -> Vec<(&str, Cow<'_, str>)> {
        Vec::new()
    }

    fn path(&self) -> &str {
        &self.path
    }
}

impl ParseFrom<RawPost> for RawJson {
    fn parse_from(_: ProcessedResult<RawPost>) -> ytmapi_rs::Result<Self> {
        Ok(RawJson)
    }
}

pub(crate) async fn raw_of<T: AuthToken>(
    yt: &YtMusic<T>,
    request: RawPost,
) -> Result<serde_json::Value, ApiError> {
    let json = yt.json_query(request).await?;
    serde_json::to_value(json).map_err(|e| ApiError::Other(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_page_request_carries_the_browse_id_and_its_view() {
        let first = Browse {
            browse_id: "FEmusic_home",
            params: Some("ggNC"),
            continuation: None,
        };
        let header = serde_json::to_value(first.header()).unwrap();
        assert_eq!(header["browseId"], "FEmusic_home");
        assert_eq!(header["params"], "ggNC");
        assert!(first.params().is_empty());
    }

    #[test]
    fn a_continuation_carries_the_token_where_youtube_reads_it() {
        // The same wire shape as ytmapi's own GetContinuationsQuery: the
        // token as both ctoken and continuation.
        let plain = Browse {
            browse_id: "VLLM",
            params: None,
            continuation: Some(Continuation {
                token: "tok",
                click: None,
            }),
        };
        assert_eq!(
            plain.params(),
            vec![
                ("ctoken", Cow::Borrowed("tok")),
                ("continuation", Cow::Borrowed("tok"))
            ]
        );
        // With a click-tracking value, it rides along as itct.
        let tracked = Browse {
            params: None,
            continuation: Some(Continuation {
                token: "tok",
                click: Some("click"),
            }),
            ..plain
        };
        assert_eq!(
            tracked.params(),
            vec![
                ("ctoken", Cow::Borrowed("tok")),
                ("continuation", Cow::Borrowed("tok")),
                ("itct", Cow::Borrowed("click"))
            ]
        );
    }
}
