//! Owned domain types crossing the API boundary. The UI never sees
//! ytmapi-rs types.

use ytmapi_rs::common::YoutubeID as _;
use ytmapi_rs::parse::{SearchResultSong, WatchPlaylistTrack};

/// What kind of video a track is, by YouTube Music's own classification.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TrackKind {
    /// A catalog track filed under an artist and an album.
    #[default]
    Song,
    /// Any other video: a user upload, an official music video, a stream.
    Video,
}

/// Serializable so the whole queue can be stored with a playback session.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration: String,
    #[serde(default)]
    pub kind: TrackKind,
}

/// One page of a paginated track list. Rows YouTube has greyed out or deleted
/// never reach a page: the parser drops them, so a list never stalls on a
/// track that cannot play.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackPage {
    pub tracks: Vec<Track>,
    /// Opaque continuation token for the next page; `None` once the list is
    /// exhausted. Treated as plain data: the UI holds it between clicks.
    pub more: Option<String>,
    /// Video ids in this page the account has liked. A free seed for the
    /// liked-state cache, since the liked list itself loads page by page.
    pub liked_ids: Vec<String>,
    /// Chart positions of the rows, where the list is a chart.
    pub ranks: Vec<crate::feed::Ranked>,
}

impl From<SearchResultSong> for Track {
    fn from(s: SearchResultSong) -> Self {
        Track {
            video_id: s.video_id.get_raw().to_string(),
            title: s.title,
            artist: s.artist,
            album: s.album.map(|a| a.name),
            duration: s.duration,
            kind: TrackKind::Song,
        }
    }
}

impl From<WatchPlaylistTrack> for Track {
    fn from(t: WatchPlaylistTrack) -> Self {
        Track {
            video_id: t.video_id.get_raw().to_string(),
            title: t.title,
            artist: t.author,
            album: None,
            duration: t.duration,
            kind: TrackKind::Song,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // SearchResultSong is #[non_exhaustive], so it cannot be constructed with
    // a struct expression outside its crate. Deserializing a fixture JSON is
    // the boundary this test actually wants: raw API shape in, Track out.
    const FIXTURE: &str = r#"{
        "title": "Never Gonna Give You Up",
        "artist": "Rick Astley",
        "album": { "name": "Whenever You Need Somebody", "id": "MPREb_fX4Yw8ZbmnM" },
        "duration": "3:34",
        "plays": "1.4B",
        "explicit": "NotExplicit",
        "video_id": "lYBUbBu4W08",
        "thumbnails": [
            { "width": 48, "height": 48, "url": "https://i.ytimg.com/vi/lYBUbBu4W08/s48.jpg" }
        ]
    }"#;

    #[test]
    fn fixture_json_parses_into_track_fields() {
        let song: SearchResultSong = serde_json::from_str(FIXTURE).expect("fixture parses");
        let t = Track::from(song);
        assert_eq!(t.video_id, "lYBUbBu4W08");
        assert_eq!(t.title, "Never Gonna Give You Up");
        assert_eq!(t.artist, "Rick Astley");
        assert_eq!(t.album.as_deref(), Some("Whenever You Need Somebody"));
        assert_eq!(t.duration, "3:34");
    }

    #[test]
    fn fixture_without_album_maps_to_none() {
        let song: SearchResultSong = serde_json::from_str(
            r#"{
                "title": "t", "artist": "a", "album": null, "duration": "1:00",
                "plays": "0", "explicit": "NotExplicit", "video_id": "dQw4w9WgXcQ",
                "thumbnails": []
            }"#,
        )
        .expect("fixture parses");
        assert!(Track::from(song).album.is_none());
    }

    #[test]
    fn a_radio_row_maps_its_author_to_the_artist() {
        let row: WatchPlaylistTrack = serde_json::from_str(
            r#"{
                "title": "Take On Me", "author": "a-ha", "duration": "4:04",
                "thumbnails": [], "video_id": "djV11Xbc914"
            }"#,
        )
        .expect("fixture parses");
        let track = Track::from(row);
        assert_eq!(track.video_id, "djV11Xbc914");
        assert_eq!(track.artist, "a-ha");
        assert_eq!(track.duration, "4:04");
    }

    #[test]
    fn track_round_trips_through_json() {
        // The session store writes the queue as JSON; every field must
        // survive, including the song/video classification.
        let track = Track {
            video_id: "dQw4w9WgXcQ".into(),
            title: "Never Gonna Give You Up".into(),
            artist: "Rick Astley".into(),
            album: Some("Whenever You Need Somebody".into()),
            duration: "3:34".into(),
            kind: TrackKind::Video,
        };
        let json = serde_json::to_string(&track).expect("serializes");
        assert_eq!(serde_json::from_str::<Track>(&json).expect("parses"), track);
    }

    #[test]
    fn track_without_kind_defaults_to_song() {
        // Robustness for a session file written before the classification
        // existed.
        let json = r#"{
            "video_id": "dQw4w9WgXcQ", "title": "t", "artist": "a",
            "album": null, "duration": "1:00"
        }"#;
        let track: Track = serde_json::from_str(json).expect("parses");
        assert_eq!(track.kind, TrackKind::Song);
    }
}
