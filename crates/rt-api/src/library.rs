//! Signed-in library reads and writes beyond the playlist briefs: lists that
//! page, and like sync.
//!
//! One like per video: liking a song here lands in YouTube's Liked videos and
//! YouTube Music's Liked music alike, and removing the like removes it from
//! both.

use crate::browse::Browse;
use crate::{ApiError, AuthedClient, Track, TrackKind, TrackPage};
use std::borrow::Cow;
use ytmapi_rs::YtMusic;
use ytmapi_rs::auth::AuthToken;
use ytmapi_rs::common::{LikeStatus, PlaylistID, VideoID, YoutubeID as _};
use ytmapi_rs::continuations::ParseFromContinuable;
use ytmapi_rs::json::Json;
use ytmapi_rs::parse::{PlaylistItem, ProcessedResult};
use ytmapi_rs::query::GetContinuationsQuery;
use ytmapi_rs::query::playlist::GetPlaylistTracksQuery;

/// Browse id of the "Liked Music" auto playlist: every video the account has
/// liked, songs and plain videos alike, newest first. YouTube's own `LL` list
/// is not served to this client (`LL` answers 400 and `VLLL` comes back with
/// no list, live 2026-11-27); the auto playlist is where it keeps them.
const LIKED_BROWSE_ID: &str = "VLLM";

/// Read one fetched page with ytmapi's own parsers. `first` selects the
/// first-page parser; later pages go through the continuation parser, which
/// wants a continuation query to name the list. The request already carried
/// the real token, so that query's placeholder is never sent.
fn parse_page<Q, T>(json: Json, query: &Q, first: bool) -> Result<(T, Option<String>), ApiError>
where
    T: Default + ParseFromContinuable<Q>,
{
    let json = link_columns(json);
    // The source string only feeds ytmapi's error messages.
    let source = serde_json::to_string(&json).unwrap_or_default();
    let has_shelf = source.contains("ShelfRenderer");
    let parsed = if first {
        T::parse_from_continuable(ProcessedResult {
            query,
            source,
            json,
        })
    } else {
        let continuation = GetContinuationsQuery::new_mock_unchecked(query);
        T::parse_continuation(ProcessedResult {
            query: &continuation,
            source,
            json,
        })
    };
    match parsed {
        Ok((page, more)) => Ok((page, more.map(|t| t.get_raw().to_string()))),
        // An empty liked list or playlist answers with a header and no shelf
        // at all, and a spent continuation token answers with nothing. Both
        // are the end of the list, not a parse failure.
        Err(_) if !has_shelf => Ok((T::default(), None)),
        Err(e) => Err(e.into()),
    }
}

/// Give every list column that names a channel or an album without a page an
/// empty link to one. ytmapi refuses the whole list over a single row that
/// lacks it, and nothing here reads it.
fn link_columns(json: Json) -> Json {
    fn walk(value: &mut serde_json::Value) {
        const NAME: &str = "/musicResponsiveListItemFlexColumnRenderer/text/runs/0";
        if let Some(serde_json::Value::Object(name)) = value.pointer_mut(NAME) {
            name.entry("navigationEndpoint")
                .or_insert_with(|| serde_json::json!({ "browseEndpoint": { "browseId": "" } }));
        }
        match value {
            serde_json::Value::Object(map) => map.values_mut().for_each(walk),
            serde_json::Value::Array(items) => items.iter_mut().for_each(walk),
            _ => {}
        }
    }
    let Ok(mut value) = serde_json::to_value(&json) else {
        return json;
    };
    walk(&mut value);
    serde_json::from_value(value).unwrap_or(json)
}

fn artist_line(names: impl Iterator<Item = String>) -> String {
    names.collect::<Vec<_>>().join(", ")
}

async fn fetch<T: AuthToken>(
    yt: &YtMusic<T>,
    browse_id: &str,
    token: Option<&str>,
) -> Result<Json, ApiError> {
    Ok(yt
        .json_query(Browse {
            browse_id,
            params: None,
            continuation: token.map(|token| crate::browse::Continuation { token, click: None }),
        })
        .await?)
}

/// One page of a playlist, mix or chart, by its browse id as the feed
/// names it. Chart pages carry a rank column that ytmapi's row parser
/// leaves out, so it is read from the same answer alongside.
pub(crate) async fn playlist_page_in<T: AuthToken>(
    yt: &YtMusic<T>,
    browse_id: &str,
    token: Option<&str>,
) -> Result<TrackPage, ApiError> {
    let json = fetch(yt, browse_id, token).await?;
    let ranks = serde_json::to_value(&json)
        .ok()
        .map(|value| crate::feed::ranks(&value))
        .unwrap_or_default();
    // The query names the list for ytmapi's page parsers; its id plays no
    // part in parsing.
    let query = GetPlaylistTracksQuery::new(PlaylistID::from_raw(browse_id.to_string()));
    let (items, more) = parse_page::<_, Vec<PlaylistItem>>(json, &query, token.is_none())?;
    let mut page = track_page(items, more);
    page.ranks = ranks;
    Ok(page)
}

/// Map one parsed page of playlist rows onto the owned model.
fn track_page(items: Vec<PlaylistItem>, more: Option<String>) -> TrackPage {
    let mut page = TrackPage {
        more,
        ..TrackPage::default()
    };
    // Episodes and uploads have no stream the resolver can reach.
    for item in items {
        let (track, liked) = match item {
            PlaylistItem::Song(s) => (
                Track {
                    video_id: s.video_id.get_raw().to_string(),
                    title: s.title,
                    artist: artist_line(s.artists.into_iter().map(|a| a.name)),
                    album: (!s.album.name.is_empty()).then_some(s.album.name),
                    duration: s.duration,
                    kind: TrackKind::Song,
                },
                s.like_status == LikeStatus::Liked,
            ),
            PlaylistItem::Video(v) => (
                Track {
                    video_id: v.video_id.get_raw().to_string(),
                    title: v.title,
                    artist: v.channel_name,
                    album: None,
                    duration: v.duration,
                    kind: TrackKind::Video,
                },
                v.like_status == LikeStatus::Liked,
            ),
            _ => continue,
        };
        if liked {
            page.liked_ids.push(track.video_id.clone());
        }
        page.tracks.push(track);
    }
    page
}

/// Playlist ids arrive two ways: browse ids from the library listing already
/// start with `VL`, ids from anywhere else do not. The browse call needs the
/// prefixed form.
pub fn playlist_browse_id(playlist_id: &str) -> Cow<'_, str> {
    if playlist_id.starts_with("VL") {
        Cow::Borrowed(playlist_id)
    } else {
        Cow::Owned(format!("VL{playlist_id}"))
    }
}

impl AuthedClient {
    /// One page of the account's liked videos, newest first: the first page,
    /// or the one after `token` (the previous page's `more`).
    pub async fn liked_page(&self, token: Option<&str>) -> Result<TrackPage, String> {
        match self {
            AuthedClient::Browser(c) => playlist_page_in(c, LIKED_BROWSE_ID, token).await,
            AuthedClient::OAuth(c) => playlist_page_in(c, LIKED_BROWSE_ID, token).await,
        }
        .map_err(|e| e.to_string())
    }

    /// One page of a playlist's tracks: the first, or the one after `token`.
    pub async fn playlist_page(
        &self,
        playlist_id: &str,
        token: Option<&str>,
    ) -> Result<TrackPage, String> {
        let browse_id = playlist_browse_id(playlist_id);
        match self {
            AuthedClient::Browser(c) => playlist_page_in(c, &browse_id, token).await,
            AuthedClient::OAuth(c) => playlist_page_in(c, &browse_id, token).await,
        }
        .map_err(|e| e.to_string())
    }

    /// Add (`liked`) or remove the video's like on the account. Removing a
    /// like takes the track out of Liked videos and Liked music alike.
    pub async fn set_liked(&self, video_id: &str, liked: bool) -> Result<(), String> {
        let id = VideoID::from_raw(video_id.to_string());
        let rating = if liked {
            LikeStatus::Liked
        } else {
            LikeStatus::Indifferent
        };
        match self {
            AuthedClient::Browser(c) => c.rate_song(id, rating).await,
            AuthedClient::OAuth(c) => c.rate_song(id, rating).await,
        }
        .map_err(|e| e.to_string())
    }

    /// Add a video to one of the account's playlists.
    pub async fn add_to_playlist(&self, playlist_id: &str, video_id: &str) -> Result<(), String> {
        // The library names a list by its page; an edit wants the list's own id.
        let list = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
        let list = PlaylistID::from_raw(list.to_string());
        let videos = [VideoID::from_raw(video_id.to_string())];
        match self {
            AuthedClient::Browser(c) => c.add_video_items_to_playlist(list, videos).await,
            AuthedClient::OAuth(c) => c.add_video_items_to_playlist(list, videos).await,
        }
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    /// The raw JSON of a `browse` call: any page, with an optional view
    /// (`params`: a mood) and continuation. Diagnostics only (`bzvibs
    /// probe`); product code reads pages through typed methods.
    pub async fn browse_json(
        &self,
        browse_id: &str,
        params: Option<&str>,
        continuation: Option<(&str, Option<&str>)>,
    ) -> Result<String, String> {
        let request = Browse {
            browse_id,
            params,
            continuation: continuation
                .map(|(token, click)| crate::browse::Continuation { token, click }),
        };
        let json = match self {
            AuthedClient::Browser(c) => crate::browse::browse_of(c, request).await,
            AuthedClient::OAuth(c) => crate::browse::browse_of(c, request).await,
        }
        .map_err(|e| e.to_string())?;
        serde_json::to_string(&json).map_err(|e| e.to_string())
    }

    /// The raw JSON of any other InnerTube POST, by path and body.
    /// Diagnostics only (`bzvibs probe raw`).
    pub async fn raw_json(
        &self,
        path: &str,
        header: serde_json::Map<String, serde_json::Value>,
    ) -> Result<String, String> {
        let request = crate::browse::RawPost {
            path: path.to_string(),
            header,
        };
        let json = match self {
            AuthedClient::Browser(c) => crate::browse::raw_of(c, request).await,
            AuthedClient::OAuth(c) => crate::browse::raw_of(c, request).await,
        }
        .map_err(|e| e.to_string())?;
        serde_json::to_string(&json).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Page fixtures were captured from live responses on 2026-11-27, trimmed
    // to a few rows, and scrubbed: every title, artist, id and token is
    // synthetic. Only the structure is real, and the structure is what
    // ytmapi's parsers read.
    const FIRST: &str = include_str!("../tests/fixtures/liked_first.json");
    const MORE: &str = include_str!("../tests/fixtures/liked_more.json");
    const LAST: &str = include_str!("../tests/fixtures/liked_last.json");
    const EMPTY: &str = include_str!("../tests/fixtures/liked_empty.json");

    fn page_of(source: &str, first: bool) -> TrackPage {
        let json: Json = serde_json::from_str(source).expect("fixture is json");
        let query = GetPlaylistTracksQuery::new(PlaylistID::from_raw("LM"));
        let (items, more) =
            parse_page::<_, Vec<PlaylistItem>>(json, &query, first).expect("fixture parses");
        track_page(items, more)
    }

    #[test]
    fn playlist_ids_from_the_library_are_already_browse_ids() {
        // The library listing hands back browse ids; anything else is bare.
        assert_eq!(playlist_browse_id("VLPLE08abc"), "VLPLE08abc");
        assert_eq!(playlist_browse_id("PLE08abc"), "VLPLE08abc");
        assert_eq!(playlist_browse_id("OLAK5uy_abc"), "VLOLAK5uy_abc");
    }

    #[test]
    fn first_page_drops_unplayable_rows_and_hands_back_the_next_token() {
        // The fixture holds a song, a video, a greyed-out row and a row titled
        // "Song deleted". Only the two playable rows come through.
        let page = page_of(FIRST, true);
        assert_eq!(page.tracks.len(), 2);
        assert_eq!(page.more.as_deref(), Some("fixture_token_92"));
    }

    #[test]
    fn rows_carry_their_classification_and_columns() {
        let page = page_of(FIRST, true);
        let (song, video) = (&page.tracks[0], &page.tracks[1]);
        assert_eq!(song.kind, TrackKind::Song);
        assert_eq!(song.title, "Fixture song title");
        assert_eq!(song.artist, "Fixture song artist");
        assert_eq!(song.album.as_deref(), Some("Fixture song album"));
        // A plain video is filed under its channel, with no album.
        assert_eq!(video.kind, TrackKind::Video);
        assert_eq!(video.artist, "Fixture video channel");
        assert_eq!(video.album, None);
        // Every row of the liked list is liked, and says so.
        assert_eq!(
            page.liked_ids,
            [song.video_id.clone(), video.video_id.clone()]
        );
    }

    #[test]
    fn rows_naming_a_channel_or_album_without_a_page_do_not_lose_the_list() {
        fn unlink(value: &mut serde_json::Value) {
            match value {
                serde_json::Value::Object(map) => {
                    if map.get("text").is_some_and(serde_json::Value::is_string) {
                        map.remove("navigationEndpoint");
                    }
                    map.values_mut().for_each(unlink);
                }
                serde_json::Value::Array(items) => items.iter_mut().for_each(unlink),
                _ => {}
            }
        }
        let mut source = serde_json::from_str(FIRST).expect("fixture is json");
        unlink(&mut source);
        let page = page_of(&source.to_string(), true);
        assert_eq!(page.tracks.len(), 2);
        assert_eq!(page.tracks[1].artist, "Fixture video channel");
    }

    #[test]
    fn a_continuation_page_yields_its_own_token_and_the_last_one_ends_the_list() {
        let first = page_of(FIRST, true);
        let more = page_of(MORE, false);
        assert_eq!(more.tracks.len(), 2);
        assert_ne!(more.more, first.more, "each page carries a different token");
        let last = page_of(LAST, false);
        assert_eq!(last.tracks.len(), 1);
        assert_eq!(last.more, None);
    }

    #[test]
    fn an_empty_liked_list_is_an_empty_page_not_an_error() {
        assert_eq!(page_of(EMPTY, true), TrackPage::default());
    }
}
