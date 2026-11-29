//! Like sync as pure state. A tap flips the heart on screen at once; a short
//! debounce means a burst of taps costs YouTube one request, carrying the
//! final state; and a refused request hands the tap back, so the caller can
//! undo what it showed.

use rt_api::Track;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long a tap waits for further taps before it is sent.
pub const LIKE_DEBOUNCE: Duration = Duration::from_millis(400);

/// One flip of a heart, as the user made it.
#[derive(Debug, Clone, PartialEq)]
pub struct LikeTap {
    pub track: Track,
    /// The state this tap asked for.
    pub liked: bool,
    /// Identifies this tap among every tap ever made.
    pub id: u64,
}

#[derive(Debug, Default)]
pub struct LikeSync {
    /// Taps flipped on screen and not yet confirmed by YouTube, by video id,
    /// with whether the latest one has been sent.
    pending: HashMap<String, (LikeTap, bool)>,
    taps: u64,
    /// When the unsent taps are due.
    due: Option<Instant>,
}

impl LikeSync {
    pub fn new() -> Self {
        Self::default()
    }

    /// The user tapped the heart of `track`, asking for `liked`.
    pub fn tap(&mut self, track: &Track, liked: bool, now: Instant) {
        self.taps += 1;
        let tap = LikeTap {
            track: track.clone(),
            liked,
            id: self.taps,
        };
        self.pending.insert(track.video_id.clone(), (tap, false));
        self.due = Some(now + LIKE_DEBOUNCE);
    }

    /// The state to show for a track: an unconfirmed tap counts, since that
    /// is what the user just asked for.
    pub fn shown_liked(&self, video_id: &str, known_liked: bool) -> bool {
        match self.pending.get(video_id) {
            Some((tap, _)) => tap.liked,
            None => known_liked,
        }
    }

    /// The taps whose debounce has run out, to send now. Each is returned
    /// once; a later tap on the same track starts a new one.
    pub fn due(&mut self, now: Instant) -> Vec<LikeTap> {
        if self.due.is_some_and(|at| at > now) {
            return Vec::new();
        }
        self.due = None;
        self.pending
            .values_mut()
            .filter(|(_, sent)| !*sent)
            .map(|(tap, sent)| {
                *sent = true;
                tap.clone()
            })
            .collect()
    }

    /// YouTube answered tap `id` on this track. Returns the tap when it is
    /// still the latest one on that track, confirmed or refused as the
    /// caller's result says. `None` when a newer tap has superseded it: the
    /// newer state stands, and its own answer will settle it.
    pub fn answered(&mut self, video_id: &str, id: u64) -> Option<LikeTap> {
        if self.pending.get(video_id)?.0.id != id {
            return None;
        }
        self.pending.remove(video_id).map(|(tap, _)| tap)
    }

    /// Whether a track has a tap not yet confirmed.
    pub fn is_pending(&self, video_id: &str) -> bool {
        self.pending.contains_key(video_id)
    }

    /// Forget every unconfirmed tap (the account was signed out).
    pub fn clear(&mut self) {
        self.pending.clear();
        self.due = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_api::TrackKind;

    fn track(id: &str) -> Track {
        Track {
            video_id: id.into(),
            title: format!("t-{id}"),
            artist: "a".into(),
            album: None,
            duration: "3:00".into(),
            kind: TrackKind::Song,
        }
    }

    #[test]
    fn nothing_is_sent_before_the_debounce_runs_out() {
        let mut sync = LikeSync::new();
        let now = Instant::now();
        sync.tap(&track("a"), true, now);
        assert!(sync.due(now).is_empty());
        assert!(
            sync.due(now + LIKE_DEBOUNCE - Duration::from_millis(1))
                .is_empty()
        );
        assert_eq!(sync.due(now + LIKE_DEBOUNCE).len(), 1);
    }

    #[test]
    fn a_burst_of_taps_costs_one_request_carrying_the_final_state() {
        let mut sync = LikeSync::new();
        let now = Instant::now();
        sync.tap(&track("a"), true, now);
        sync.tap(&track("a"), false, now + Duration::from_millis(100));
        sync.tap(&track("a"), true, now + Duration::from_millis(200));
        // The burst pushed the deadline back with every tap.
        assert!(sync.due(now + Duration::from_millis(500)).is_empty());
        let sent = sync.due(now + Duration::from_millis(600));
        assert_eq!(sent.len(), 1);
        assert!(sent[0].liked);
        // Each tap is handed out once.
        assert!(sync.due(now + Duration::from_secs(5)).is_empty());
    }

    #[test]
    fn taps_on_different_tracks_each_get_their_own_request() {
        let mut sync = LikeSync::new();
        let now = Instant::now();
        sync.tap(&track("a"), true, now);
        sync.tap(&track("b"), true, now);
        let mut sent: Vec<String> = sync
            .due(now + LIKE_DEBOUNCE)
            .into_iter()
            .map(|t| t.track.video_id)
            .collect();
        sent.sort();
        assert_eq!(sent, vec!["a", "b"]);
    }

    #[test]
    fn an_unconfirmed_tap_is_what_the_heart_shows() {
        let mut sync = LikeSync::new();
        let now = Instant::now();
        assert!(!sync.shown_liked("a", false));
        sync.tap(&track("a"), true, now);
        assert!(sync.shown_liked("a", false));
        sync.tap(&track("a"), false, now);
        assert!(!sync.shown_liked("a", true));
        // Another track reads its known state.
        assert!(sync.shown_liked("b", true));
    }

    #[test]
    fn an_answer_for_the_latest_tap_settles_it() {
        let mut sync = LikeSync::new();
        let now = Instant::now();
        sync.tap(&track("a"), true, now);
        let sent = sync.due(now + LIKE_DEBOUNCE).remove(0);
        let id = sent.id;
        assert_eq!(sync.answered("a", id), Some(sent));
        assert!(!sync.is_pending("a"));
        assert_eq!(sync.answered("a", id), None);
    }

    #[test]
    fn an_answer_for_a_superseded_tap_changes_nothing() {
        let mut sync = LikeSync::new();
        let now = Instant::now();
        sync.tap(&track("a"), true, now);
        let stale = sync.due(now + LIKE_DEBOUNCE).remove(0);
        // The user flips it again while the first request is out.
        sync.tap(&track("a"), false, now + Duration::from_millis(10));
        assert_eq!(sync.answered("a", stale.id), None);
        assert!(!sync.shown_liked("a", true));
        assert!(sync.is_pending("a"));
    }

    #[test]
    fn a_new_tap_after_sending_is_sent_in_its_turn() {
        let mut sync = LikeSync::new();
        let now = Instant::now();
        sync.tap(&track("a"), true, now);
        assert_eq!(sync.due(now + LIKE_DEBOUNCE).len(), 1);
        sync.tap(&track("a"), false, now + Duration::from_secs(2));
        let again = sync.due(now + Duration::from_secs(2) + LIKE_DEBOUNCE);
        assert_eq!(again.len(), 1);
        assert!(!again[0].liked);
    }

    #[test]
    fn clearing_drops_what_was_pending() {
        let mut sync = LikeSync::new();
        let now = Instant::now();
        sync.tap(&track("a"), true, now);
        sync.clear();
        assert!(!sync.is_pending("a"));
        assert!(sync.due(now + Duration::from_secs(1)).is_empty());
    }
}
