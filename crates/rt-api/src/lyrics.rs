//! Lyrics, timed when a source has timing for them.
//!
//! YouTube Music's lyrics page carries plain text only, for this client and
//! for every other client context tried (checked on 35 tracks, 2026-11-28),
//! so the timing comes from LRCLIB, an open lyrics library that needs no
//! key. YouTube stays the source for the words when LRCLIB has nothing: its
//! text comes from the rights holders, and it is there for tracks nobody
//! has filed with LRCLIB.

use crate::ApiClient;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

const LRCLIB_SEARCH: &str = "https://lrclib.net/api/search";
const LRCLIB: &str = "LRCLIB";

/// A recording's length on YouTube and in LRCLIB can differ by a second or
/// two of padding. Further apart than this, it is another recording — a
/// live take, a radio edit — and its timing would not fit.
const DURATION_TOLERANCE_SECS: u64 = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricLine {
    /// When the line starts.
    pub start_ms: u64,
    /// The words. Empty for a line that only marks an instrumental gap.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lyrics {
    /// The lines with their timing, when a source has it.
    pub timed: Option<Vec<LyricLine>>,
    /// The whole text, for when there is no timing.
    pub plain: String,
    pub source: String,
    /// A nudge for this track, when its timing runs early or late against
    /// the audio: positive shows every line that much later, for audio that
    /// runs behind the stamps.
    pub offset_ms: i64,
}

impl Lyrics {
    pub fn plain(text: String, source: String) -> Self {
        Lyrics {
            timed: None,
            plain: text,
            source,
            offset_ms: 0,
        }
    }

    pub fn timed(lines: Vec<LyricLine>, source: String) -> Self {
        let plain = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        Lyrics {
            timed: Some(lines),
            plain,
            source,
            offset_ms: 0,
        }
    }

    pub fn is_synced(&self) -> bool {
        self.timed.is_some()
    }

    /// The line being sung `position_ms` into the track: the last one that
    /// has started. Lines are sorted by time, so this is a binary search,
    /// and a seek lands on the right line as fast as playback does.
    pub fn active_line(&self, position_ms: i64) -> Option<usize> {
        let lines = self.timed.as_ref()?;
        let position = position_ms
            .checked_sub(self.offset_ms)
            .filter(|ms| *ms >= 0)? as u64;
        // Not a binary search for the stamp: with two lines on one stamp it
        // may answer with either. This is the last line that has started.
        lines
            .partition_point(|line| line.start_ms <= position)
            .checked_sub(1)
    }

    /// Where the track must stand for `index` to be the line being sung:
    /// its stamp moved by the nudge, and never before the start. Pressing a
    /// line seeks here.
    pub fn starts_at_ms(&self, index: usize) -> Option<u64> {
        let line = self.timed.as_ref()?.get(index)?;
        Some((line.start_ms as i64).saturating_add(self.offset_ms).max(0) as u64)
    }
}

/// `[mm:ss.xx]`, `[mm:ss.xxx]` or `[mm:ss:ff]` as milliseconds.
fn stamp(text: &str) -> Option<u64> {
    let (minutes, rest) = text.split_once(':')?;
    if minutes.is_empty() || !minutes.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (seconds, fraction) = rest
        .split_once(['.', ':'])
        .map_or((rest, ""), |(seconds, fraction)| (seconds, fraction));
    if seconds.is_empty() || !seconds.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // A fraction is a decimal share of a second, however many digits it
    // has: ".5" is half, ".25" a quarter, ".1234" 123 ms.
    let digits = fraction.len().min(3) as u32;
    let value: u64 = fraction
        .bytes()
        .take(3)
        .fold(0, |value, digit| value * 10 + u64::from(digit - b'0'));
    Some(
        minutes.parse::<u64>().ok()? * 60_000
            + seconds.parse::<u64>().ok()? * 1_000
            + value * 10u64.pow(3 - digits),
    )
}

/// The words of an LRC line once its stamps are off. A word-timed line
/// repeats a stamp in angle brackets before each word; those go too.
fn words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut timed = false;
    for character in text.chars() {
        match character {
            '<' => timed = true,
            '>' => timed = false,
            _ if !timed => out.push(character),
            _ => {}
        }
    }
    out.trim().to_string()
}

/// The timed lines of an LRC text, sorted by time. `None` when the text
/// carries no timing at all. A line may carry several stamps (a chorus
/// repeated); each gets its own line. Lines with no words mark instrumental
/// gaps and are kept, so a gap is not shown as the line before it still
/// being sung. Metadata tags such as `[ar:Artist]` are not stamps.
pub fn parse_lrc(lrc: &str) -> Option<Vec<LyricLine>> {
    let mut lines = Vec::new();
    for line in lrc.lines() {
        let mut rest = line;
        let mut starts = Vec::new();
        while let Some(after) = rest.strip_prefix('[') {
            let Some((inside, tail)) = after.split_once(']') else {
                break;
            };
            match stamp(inside.trim()) {
                Some(start_ms) => {
                    starts.push(start_ms);
                    rest = tail;
                }
                None => break,
            }
        }
        if starts.is_empty() {
            continue;
        }
        let text = words(rest);
        lines.extend(starts.into_iter().map(|start_ms| LyricLine {
            start_ms,
            text: text.clone(),
        }));
    }
    if lines.is_empty() {
        return None;
    }
    lines.sort_by_key(|line| line.start_ms);
    Some(lines)
}

/// A track length as the lists write it (`3:33`, `1:02:03`), in seconds.
pub fn duration_secs(duration: &str) -> Option<u64> {
    let mut total = 0u64;
    for part in duration.trim().split(':') {
        total = total * 60 + part.parse::<u64>().ok()?;
    }
    Some(total)
}

/// The first name of an artist line ("A, B" on lists, "A & B" on uploads).
pub(crate) fn first_artist(artist: &str) -> &str {
    artist
        .split([',', '&'])
        .find(|name| !name.trim().is_empty())
        .unwrap_or(artist)
        .trim()
}

/// The words of a YouTube title with the video's label taken off, for
/// asking a lyrics library that files songs by their names.
pub(crate) fn song_title(title: &str) -> &str {
    let cut = title.find(" (").into_iter().chain(title.find(" [")).min();
    let cut = cut.unwrap_or(title.len());
    title[..cut].trim()
}

fn words_of(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// A length in seconds as the library writes it, which is a whole number
/// in float form ("200.0").
fn seconds_of(value: Option<&Value>) -> Option<u64> {
    value
        .and_then(Value::as_f64)
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .map(|seconds| seconds.round() as u64)
}

/// Pick the recording among the library's answers: the one whose length
/// matches the track, preferring timed text and the plainest title.
fn pick(candidates: &[Value], duration: Option<u64>, title: &str) -> Option<Lyrics> {
    let want = title.to_lowercase();
    let closeness = |candidate: &Value| {
        let name = candidate
            .get("trackName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_lowercase();
        match name {
            n if n == want => 0,
            n if n.starts_with(&want) || n.contains(&want) => 1,
            _ => 2,
        }
    };
    let fits = |candidate: &Value| {
        // Without a length to go by, the first answer is taken as given.
        let Some(duration) = duration else {
            return true;
        };
        candidate.get("duration").is_some_and(|length| {
            seconds_of(Some(length))
                .is_some_and(|length| length.abs_diff(duration) <= DURATION_TOLERANCE_SECS)
        })
    };
    let mut in_range: Vec<&Value> = candidates
        .iter()
        .filter(|candidate| fits(candidate))
        .collect();
    in_range.sort_by_key(|candidate| closeness(candidate));
    let synced = in_range.iter().find_map(|candidate| {
        Lyrics::timed(
            parse_lrc(words_of(candidate.get("syncedLyrics"))?)?,
            LRCLIB.to_string(),
        )
        .into()
    });
    synced.or_else(|| {
        in_range.iter().find_map(|candidate| {
            Some(Lyrics::plain(
                words_of(candidate.get("plainLyrics"))?.to_string(),
                LRCLIB.to_string(),
            ))
        })
    })
}

/// Ask the library for a recording by artist and title. `None` when it
/// could not be asked at all.
async fn search(artist: &str, title: &str) -> Option<Vec<Value>> {
    let url = url::Url::parse_with_params(
        LRCLIB_SEARCH,
        [("artist_name", first_artist(artist)), ("track_name", title)],
    )
    .ok()?;
    // The library answers 404, not an empty list, when it has nothing.
    match crate::http::get_json(url.as_str()).await {
        Ok(Value::Array(candidates)) => Some(candidates),
        Ok(_) => Some(Vec::new()),
        Err(e) => {
            eprintln!("[lyrics] library lookup failed: {e}");
            None
        }
    }
}

/// The library's lyrics for a track, when it has any: timed when it files
/// timing for this recording, otherwise its untimed words.
pub async fn from_lrclib(artist: &str, title: &str, duration: Option<u64>) -> Option<Lyrics> {
    if let Some(candidates) = search(artist, title).await
        && let Some(found) = pick(&candidates, duration, song_title(title))
    {
        return Some(found);
    }
    // Asked with the video's label on the title ("Song (Official Video)"):
    // ask again with it taken off before giving up.
    let bare = song_title(title);
    if bare == title {
        return None;
    }
    search(artist, bare)
        .await
        .and_then(|candidates| pick(&candidates, duration, bare))
}

/// The words from YouTube Music's own lyrics page, when the track has one.
pub async fn from_youtube(api: Option<&ApiClient>, video_id: &str) -> Option<Lyrics> {
    let found = api?.lyrics_for(video_id).await.ok()?;
    let source = found
        .source
        .strip_prefix("Source: ")
        .unwrap_or(&found.source)
        .trim()
        .to_string();
    let plain = found.lyrics.trim().to_string();
    (!plain.is_empty()).then(|| Lyrics::plain(plain, source))
}

/// The lyrics for a track, from whichever source has them: timed from the
/// library when it files timing for this recording; otherwise the words
/// from YouTube; otherwise the library's untimed words.
pub async fn find(
    api: Option<Arc<ApiClient>>,
    video_id: &str,
    track: &crate::Track,
) -> Option<Lyrics> {
    let duration = duration_secs(&track.duration).filter(|secs| *secs > 0);
    let library = from_lrclib(&track.artist, &track.title, duration).await;
    if library.as_ref().is_some_and(Lyrics::is_synced) {
        return library;
    }
    match from_youtube(api.as_deref(), video_id).await {
        Some(plain) => Some(plain),
        None => library,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<LyricLine> {
        parse_lrc(text).expect("the text carries timing")
    }

    #[test]
    fn lrc_stamps_read_as_milliseconds_whatever_their_precision() {
        // Two-digit centiseconds, three-digit milliseconds, a colon fraction.
        let parsed = lines("[00:12.34]a\n[01:02.345]b\n[02:03:45]c");
        assert_eq!(
            parsed.iter().map(|line| line.start_ms).collect::<Vec<_>>(),
            vec![12_340, 62_345, 123_450]
        );
    }

    #[test]
    fn a_line_with_several_stamps_repeats_and_the_lines_end_up_sorted() {
        let parsed = lines("[01:00.00]chorus\n[00:10.00]first\n[00:30.00][02:00.00]chorus");
        let starts: Vec<(u64, &str)> = parsed
            .iter()
            .map(|line| (line.start_ms, line.text.as_str()))
            .collect();
        assert_eq!(
            starts,
            vec![
                (10_000, "first"),
                (30_000, "chorus"),
                (60_000, "chorus"),
                (120_000, "chorus"),
            ]
        );
    }

    #[test]
    fn word_timing_and_metadata_tags_are_not_lines() {
        // A word-timed line keeps its words and loses the marks; `[ar:…]`
        // and friends are not stamps.
        let parsed = lines("[ar:Someone]\n[00:05.00]<00:05.00>Hello <00:05.50>world\n[by:Whoever]");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].start_ms, 5_000);
        assert_eq!(parsed[0].text, "Hello world");
    }

    #[test]
    fn text_without_timing_is_not_timed() {
        assert_eq!(parse_lrc("just words\nmore words"), None);
        assert_eq!(parse_lrc(""), None);
    }

    #[test]
    fn an_empty_line_marks_a_gap_and_is_kept() {
        let parsed = lines("[00:01.00]sung\n[00:05.00]\n[00:09.00]sung again");
        assert_eq!(parsed[1].start_ms, 5_000);
        assert!(parsed[1].text.is_empty());
    }

    #[test]
    fn the_active_line_is_the_last_one_that_has_started() {
        let lyrics = Lyrics::timed(
            lines("[00:10.00]one\n[00:20.00]two\n[00:30.00]three"),
            "test".to_string(),
        );
        // Before the first line nothing is being sung.
        assert_eq!(lyrics.active_line(0), None);
        assert_eq!(lyrics.active_line(9_999), None);
        // On a line's own stamp, between lines, and after the last one.
        assert_eq!(lyrics.active_line(10_000), Some(0));
        assert_eq!(lyrics.active_line(19_999), Some(0));
        assert_eq!(lyrics.active_line(20_000), Some(1));
        assert_eq!(lyrics.active_line(45_000), Some(2));
        assert_eq!(lyrics.active_line(-5), None);
        // Plain lyrics have no line to single out.
        assert_eq!(
            Lyrics::plain("x".into(), "test".into()).active_line(5_000),
            None
        );
    }

    #[test]
    fn a_nudge_moves_the_timing_against_the_audio() {
        let mut lyrics = Lyrics::timed(lines("[00:10.00]one\n[00:20.00]two"), "test".to_string());
        // The audio has half a second more intro than the lyrics assume, so
        // the highlight must run half a second behind: the first line
        // lights up at 10.5 s of audio, not at 10.0.
        lyrics.offset_ms = 500;
        assert_eq!(lyrics.active_line(10_200), None);
        assert_eq!(lyrics.active_line(10_600), Some(0));
        // Ahead of the audio: the second line is sung before its stamp.
        lyrics.offset_ms = -1_000;
        assert_eq!(lyrics.active_line(19_500), Some(1));
    }

    #[test]
    fn pressing_a_line_lands_where_it_is_sung_nudged_or_not() {
        let mut lyrics = Lyrics::timed(lines("[00:10.00]one\n[00:20.00]two"), "test".to_string());
        assert_eq!(lyrics.starts_at_ms(1), Some(20_000));
        assert_eq!(lyrics.starts_at_ms(2), None);
        // The same half second of extra intro: the second line is sung at
        // 20.5 s of audio, and a press on it must land there.
        lyrics.offset_ms = 500;
        assert_eq!(lyrics.starts_at_ms(1), Some(20_500));
        assert_eq!(lyrics.active_line(20_500), Some(1));
        // A nudge past the start of the track still seeks to the start.
        lyrics.offset_ms = -60_000;
        assert_eq!(lyrics.starts_at_ms(0), Some(0));
        assert_eq!(lyrics.starts_at_ms(1), Some(0));
    }

    #[test]
    fn two_lines_on_one_stamp_light_the_latter_once_both_have_started() {
        // Regression: a binary search for the stamp may answer with either
        // of two equal stamps; "the last line that has started" may not.
        let lyrics = Lyrics::timed(
            lines("[00:07.50]first\n[00:07.50]second\n[00:09.00]third"),
            "test".to_string(),
        );
        assert_eq!(lyrics.active_line(7_400), None);
        assert_eq!(lyrics.active_line(7_500), Some(1));
        assert_eq!(lyrics.active_line(8_999), Some(1));
    }

    #[test]
    fn a_binary_search_agrees_with_a_scan_at_every_point() {
        // Regression for the seek path: the active line is found by binary
        // search; it must agree with reading every line, whatever the
        // position, including two lines on the same stamp.
        let lyrics = Lyrics::timed(
            lines("[00:00.00]a\n[00:07.50]b\n[00:07.50]c\n[01:00.00]d\n[02:22.22]e"),
            "test".to_string(),
        );
        let positions: [i64; 10] = [
            0, 1, 7_499, 7_500, 7_501, 59_999, 60_000, 142_220, 142_221, 999_999,
        ];
        for position in positions {
            let scanned = lyrics
                .timed
                .as_ref()
                .unwrap()
                .iter()
                .rposition(|line| line.start_ms as i64 <= position);
            assert_eq!(lyrics.active_line(position), scanned, "at {position} ms");
        }
    }

    #[test]
    fn lengths_read_as_the_lists_write_them() {
        assert_eq!(duration_secs("3:33"), Some(213));
        assert_eq!(duration_secs("1:02:03"), Some(3_723));
        assert_eq!(duration_secs("0:10"), Some(10));
        assert_eq!(duration_secs("soon"), None);
        assert_eq!(duration_secs(""), None);
    }

    #[test]
    fn a_library_answer_is_chosen_by_length_not_by_rank() {
        // Regression: the library writes lengths as floats ("200.0"), and a
        // reader that took whole numbers only rejected every answer.
        let candidates = serde_json::json!([
            {"trackName": "Lights (Live)", "duration": 263.0, "syncedLyrics": "[00:01.00]live"},
            {"trackName": "Lights", "duration": 200.0,
             "syncedLyrics": "[00:13.48]first\n[00:16.03]second", "plainLyrics": "first\nsecond"},
            {"trackName": "Lights", "duration": 200.0, "plainLyrics": "only words"}
        ]);
        let chosen = pick(candidates.as_array().unwrap(), Some(202), "Lights").unwrap();
        assert!(chosen.is_synced());
        assert_eq!(chosen.source, "LRCLIB");
        assert_eq!(chosen.timed.unwrap().len(), 2);
        // Nothing near the track's length: another recording, not this one.
        assert!(pick(candidates.as_array().unwrap(), Some(400), "Lights").is_none());
        // Without a length to go by, the nearest title is taken as given.
        assert!(
            pick(candidates.as_array().unwrap(), None, "Lights")
                .unwrap()
                .is_synced()
        );
    }

    #[test]
    fn untimed_words_are_taken_when_the_library_has_nothing_timed() {
        let candidates = serde_json::json!([
            {"trackName": "Song", "duration": 180.0, "plainLyrics": "words\nmore words"}
        ]);
        let chosen = pick(candidates.as_array().unwrap(), Some(180), "Song").unwrap();
        assert!(!chosen.is_synced());
        assert_eq!(chosen.plain, "words\nmore words");
        // Timed text that does not parse is no timing at all.
        let broken = serde_json::json!([
            {"trackName": "Song", "duration": 180.0, "syncedLyrics": "[not a stamp]words"}
        ]);
        assert!(pick(broken.as_array().unwrap(), Some(180), "Song").is_none());
    }

    #[test]
    fn a_video_title_loses_its_label_before_asking_the_library() {
        assert_eq!(song_title("Song (Official Video)"), "Song");
        assert_eq!(song_title("Song [Audio]"), "Song");
        assert_eq!(song_title("Song (Live) (Bonus)"), "Song");
        assert_eq!(song_title("A (Maybe) Song"), "A");
        assert_eq!(song_title("Plain"), "Plain");
    }

    #[test]
    fn the_first_artist_is_asked_for() {
        assert_eq!(first_artist("A, B"), "A");
        assert_eq!(first_artist("A & B"), "A");
        assert_eq!(first_artist("A"), "A");
        assert_eq!(first_artist(" & B"), "B");
    }
}
