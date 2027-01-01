//! Where a song leads: its artist, its album, and its music video. Read from
//! the same answer YouTube Music builds its own song menu from.

use crate::browse::{RawPost, raw_of};
use crate::feed::{at, runs_text, string_at, target_of};
use crate::{ApiClient, AuthedClient, Destination, Reader, Target, Track, TrackKind};
use serde_json::{Value, json};
use ytmapi_rs::YtMusic;
use ytmapi_rs::auth::AuthToken;
use ytmapi_rs::parse::SearchResultVideo;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SongLinks {
    pub artist: Option<Target>,
    pub album: Option<Target>,
    /// The track has moving pictures of its own, not just its cover.
    pub is_video: bool,
    /// The music video YouTube files with the song. Only an account is told.
    pub video: Option<Track>,
}

fn panel_row(json: &Value) -> Option<&Value> {
    crate::feed::find(json, "playlistPanelRenderer")?
        .get("contents")?
        .get(0)
}

fn is_video(row: &Value) -> bool {
    let kind = [
        "navigationEndpoint",
        "watchEndpoint",
        "watchEndpointMusicSupportedConfigs",
        "watchEndpointMusicConfig",
        "musicVideoType",
    ];
    // "ATV" is a song whose video is its cover.
    string_at(row, &kind).is_some_and(|kind| kind != "MUSIC_VIDEO_TYPE_ATV")
}

fn read_links(json: &Value) -> Option<SongLinks> {
    const ROW: &str = "playlistPanelVideoRenderer";
    let first = panel_row(json)?;
    let pair = first.get("playlistPanelVideoWrapperRenderer");
    let row = match pair {
        Some(pair) => at(pair, &["primaryRenderer", ROW])?,
        None => first.get(ROW)?,
    };
    let byline = at(row, &["longBylineText", "runs"]).and_then(Value::as_array);
    let links: Vec<Target> = byline
        .into_iter()
        .flatten()
        .filter_map(|run| target_of(run.get("navigationEndpoint")?, run.get("text")?.as_str()?))
        .collect();
    let leading_to = |place| {
        links
            .iter()
            .find(|link| link.destination() == place)
            .cloned()
    };
    let video = pair
        .and_then(|pair| pair.get("counterpart")?.get(0))
        .and_then(|other| at(other, &["counterpartRenderer", ROW]))
        .filter(|other| is_video(other))
        .and_then(|other| {
            Some(Track {
                video_id: string_at(other, &["videoId"])?,
                title: runs_text(other.get("title")?),
                artist: string_at(other.pointer("/longBylineText/runs/0")?, &["text"])?,
                album: None,
                duration: runs_text(other.get("lengthText")?),
                kind: TrackKind::Video,
            })
        });
    Some(SongLinks {
        artist: leading_to(Destination::Page),
        album: leading_to(Destination::Album),
        is_video: is_video(row),
        video,
    })
}

async fn links_of<T: AuthToken>(yt: &YtMusic<T>, video_id: &str) -> Result<SongLinks, String> {
    let Value::Object(header) = json!({
        "videoId": video_id,
        "isAudioOnly": true,
        "enablePersistentPlaylistPanel": true,
    }) else {
        unreachable!("an object literal");
    };
    let path = "next".to_string();
    let json = raw_of(yt, RawPost { path, header })
        .await
        .map_err(|e| e.to_string())?;
    read_links(&json).ok_or_else(|| "YouTube's answer had no song in it".to_string())
}

impl Reader {
    pub async fn links(&self, video_id: &str) -> Result<SongLinks, String> {
        match self {
            Reader::Anonymous(c) => links_of(&c.ytm, video_id).await,
            Reader::Account(c) => match &**c {
                AuthedClient::Browser(c) => links_of(c, video_id).await,
                AuthedClient::OAuth(c) => links_of(c, video_id).await,
            },
        }
    }
}

/// Words that mark a video as something other than the song as released.
const OTHER_VERSIONS: [&str; 8] = [
    "cover", "karaoke", "live", "lyric", "remix", "reaction", "tutorial", "8d",
];

/// Whether a search result is the music video of a song: it has the song's
/// name, comes from the song's artist, and is not another version of it.
fn is_video_of(song: &Track, title: &str, channel: &str) -> bool {
    let (title, channel) = (title.to_lowercase(), channel.to_lowercase());
    let name = crate::lyrics::song_title(&song.title).to_lowercase();
    let artist = crate::lyrics::first_artist(&song.artist).to_lowercase();
    // "TheWeekndVEVO" is how a channel spells "The Weeknd".
    let joined: String = artist.split_whitespace().collect();
    let by_artist = channel.contains(&artist) || channel.contains(&joined);
    let asked_for = song.title.to_lowercase();
    !name.is_empty()
        && !artist.is_empty()
        && title.contains(&name)
        && by_artist
        && !OTHER_VERSIONS
            .iter()
            .any(|word| title.contains(word) && !asked_for.contains(word))
}

impl ApiClient {
    /// The music video of a song, by searching for it.
    pub async fn find_video(&self, song: &Track) -> Result<Option<Track>, String> {
        let query = format!("{} {}", song.artist, song.title);
        let found = self.ytm.search_videos(query).await;
        let found = found.map_err(|e| e.to_string())?;
        Ok(found.into_iter().find_map(|result| match result {
            SearchResultVideo::Video {
                title,
                channel_name,
                video_id,
                length,
                ..
            } if is_video_of(song, &title, &channel_name) => Some(Track {
                video_id: ytmapi_rs::common::YoutubeID::get_raw(&video_id).to_string(),
                title,
                artist: channel_name,
                album: None,
                duration: length,
                kind: TrackKind::Video,
            }),
            _ => None,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, kind: &str, byline: Value) -> Value {
        json!({ "playlistPanelVideoRenderer": {
            "videoId": id,
            "title": { "runs": [{ "text": "A song" }] },
            "lengthText": { "runs": [{ "text": "3:34" }] },
            "longBylineText": { "runs": byline },
            "navigationEndpoint": { "watchEndpoint": { "watchEndpointMusicSupportedConfigs": {
                "watchEndpointMusicConfig": { "musicVideoType": kind } } } },
        } })
    }

    fn panel(first: Value) -> Value {
        json!({ "contents": [{ "playlistPanelRenderer": { "contents": [first] } }] })
    }

    fn song() -> Value {
        let link = |text: &str, id: &str| json!({ "text": text, "navigationEndpoint": { "browseEndpoint": { "browseId": id } } });
        let dot = json!({ "text": " • " });
        let byline = json!([
            link("An artist", "UCaaa"),
            dot,
            link("An album", "MPREb_bbb"),
            dot,
            { "text": "1987" }
        ]);
        row("song", "MUSIC_VIDEO_TYPE_ATV", byline)
    }

    #[test]
    fn a_song_leads_to_its_artist_and_album() {
        let links = read_links(&panel(song())).unwrap();
        assert_eq!(links.artist, Some(Target::new("An artist", "UCaaa")));
        assert_eq!(links.album, Some(Target::new("An album", "MPREb_bbb")));
        assert!(!links.is_video);
        assert_eq!(links.video, None);
    }

    #[test]
    fn a_song_filed_with_its_video_leads_to_it() {
        let byline = json!([{ "text": "An artist" }, { "text": "1.8B views" }]);
        let video = row("video", "MUSIC_VIDEO_TYPE_OMV", byline);
        assert!(read_links(&panel(video.clone())).unwrap().is_video);
        let pair = json!({ "playlistPanelVideoWrapperRenderer": {
            "primaryRenderer": song(),
            "counterpart": [{ "counterpartRenderer": video }],
        } });
        let found = read_links(&panel(pair)).unwrap().video.unwrap();
        assert_eq!(found.video_id, "video");
        assert_eq!(found.artist, "An artist");
        assert_eq!(found.duration, "3:34");
        assert_eq!(found.kind, TrackKind::Video);
        assert!(read_links(&json!({})).is_none());
    }

    #[test]
    fn only_the_artists_own_video_of_the_song_will_do() {
        let song = Track {
            video_id: "song".into(),
            title: "Blinding Lights".into(),
            artist: "The Weeknd".into(),
            album: None,
            duration: "3:22".into(),
            kind: TrackKind::Song,
        };
        let fits = |title, channel| is_video_of(&song, title, channel);
        assert!(fits(
            "The Weeknd - Blinding Lights (Official Video)",
            "The Weeknd"
        ));
        assert!(fits("Blinding Lights", "TheWeekndVEVO"));
        assert!(!fits(
            "Blinding Lights (Official Lyric Video)",
            "The Weeknd"
        ));
        assert!(!fits("Blinding Lights (Live)", "The Weeknd"));
        assert!(!fits("Blinding Lights cover", "Somebody"));
        assert!(!fits("Save Your Tears", "The Weeknd"));
    }
}
