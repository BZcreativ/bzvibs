//! Queue ordering as pure logic: play order over a track list, shuffle,
//! repeat, next/prev. No I/O, fully testable.

use rt_api::Track;
use std::collections::{HashMap, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatMode {
    Off,
    All,
    One,
}

impl RepeatMode {
    pub fn next(self) -> Self {
        match self {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvanceOutcome {
    /// Play the track at this index into `order`.
    Play(usize),
    /// Stay on the current track.
    SameTrack,
    /// Queue exhausted.
    Stop,
}

#[derive(Debug, Clone)]
pub struct TrackQueue {
    tracks: Vec<Track>,
    /// Play order as indices into `tracks`.
    order: Vec<usize>,
    /// Cursor into `order`.
    cursor: usize,
    pub repeat: RepeatMode,
    pub shuffle: bool,
}

fn shuffled(n: usize, seed: u64) -> Vec<usize> {
    // Deterministic Fisher-Yates over a seed so tests are reproducible.
    let mut idx: Vec<usize> = (0..n).collect();
    let mut state = seed | 1;
    for i in (1..n).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let j = ((state >> 33) as usize) % (i + 1);
        idx.swap(i, j);
    }
    idx
}

impl TrackQueue {
    pub fn new(tracks: Vec<Track>, start: usize) -> Self {
        let order: Vec<usize> = (0..tracks.len()).collect();
        let cursor = start.min(order.len().saturating_sub(1));
        TrackQueue {
            tracks,
            order,
            cursor,
            repeat: RepeatMode::Off,
            shuffle: false,
        }
    }

    pub fn current(&self) -> Option<&Track> {
        self.order.get(self.cursor).map(|i| &self.tracks[*i])
    }

    pub fn current_video_id(&self) -> Option<String> {
        self.current().map(|t| t.video_id.clone())
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    pub fn queue_index(&self) -> usize {
        self.cursor
    }

    pub fn up_next(&self) -> Option<&Track> {
        match self.repeat {
            RepeatMode::One => self.current(),
            _ => self.order.get(self.cursor + 1).map(|i| &self.tracks[*i]),
        }
    }

    /// The turns after the current one, in play order. Under repeat-one the
    /// current track is all there is to look forward to.
    pub fn upcoming(&self) -> impl Iterator<Item = &Track> {
        let after = if self.repeat == RepeatMode::One {
            &self.order[self.order.len()..]
        } else {
            &self.order[self.cursor + 1..]
        };
        after.iter().map(|&i| &self.tracks[i])
    }

    /// The turn before the current one.
    pub fn previous(&self) -> Option<&Track> {
        let before = self.cursor.checked_sub(1)?;
        self.order.get(before).map(|&i| &self.tracks[i])
    }

    /// The tracks in list order.
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// The play order as indices into [`Self::tracks`].
    pub fn order(&self) -> &[usize] {
        &self.order
    }

    /// Rebuild a queue exactly as a saved session left it. Anything the
    /// session file got wrong — an index out of range, a repeated or missing
    /// entry — is repaired rather than trusted: a hand-edited file must not
    /// panic the engine.
    pub fn restore(
        tracks: Vec<Track>,
        order: Vec<usize>,
        cursor: usize,
        shuffle: bool,
        repeat: RepeatMode,
    ) -> Self {
        let mut seen = vec![false; tracks.len()];
        let mut order: Vec<usize> = order
            .into_iter()
            .filter(|&i| i < seen.len() && !std::mem::replace(&mut seen[i], true))
            .collect();
        order.extend((0..seen.len()).filter(|&i| !seen[i]));
        let cursor = cursor.min(order.len().saturating_sub(1));
        TrackQueue {
            tracks,
            order,
            cursor,
            repeat,
            shuffle,
        }
    }

    /// Swap in an edited copy of the track list — a page appended, a like
    /// toggled — while the current track keeps playing. The play order
    /// follows the edit: survivors keep their turn and tracks new to the
    /// list join after them. A current track that left the list stays in the
    /// queue until it ends, so an edit never cuts playback short.
    pub fn retarget(&mut self, tracks: Vec<Track>) {
        let Some(current) = self.current().cloned() else {
            self.tracks = tracks;
            self.order = (0..self.tracks.len()).collect();
            self.cursor = 0;
            return;
        };
        let mut tracks = tracks;
        // How many of each id the new list still holds from here on.
        let mut ahead: HashMap<&str, usize> = HashMap::new();
        for t in &tracks {
            *ahead.entry(t.video_id.as_str()).or_default() += 1;
        }
        // Where each old list index went, if it survived, and which new
        // indices have no old position of their own.
        let mut at = vec![None; self.tracks.len()];
        let mut fresh = vec![false; tracks.len()];
        let (mut i, mut j) = (0, 0);
        while i < self.tracks.len() && j < tracks.len() {
            let id = tracks[j].video_id.as_str();
            if self.tracks[i].video_id == id {
                at[i] = Some(j);
                i += 1;
            } else if ahead
                .get(self.tracks[i].video_id.as_str())
                .copied()
                .unwrap_or(0)
                > 0
            {
                // A new track stands before an old one that is still ahead.
                fresh[j] = true;
            } else {
                // The old track left the list.
                i += 1;
                continue;
            }
            let left = ahead.get_mut(id).expect("counted above");
            *left -= 1;
            j += 1;
        }
        fresh[j..].fill(true);

        // A current track that left the list is appended and keeps its turn.
        let kept = at[self.order[self.cursor]].is_none();
        let appended = tracks.len();
        if kept {
            tracks.push(current.clone());
        }

        let mut order = Vec::with_capacity(tracks.len());
        let mut follower = None;
        for (pos, &old) in self.order.iter().enumerate() {
            match at[old] {
                Some(j) => order.push(j),
                // Only the current track can have kept no position.
                None if pos == self.cursor => {
                    order.push(appended);
                    follower = self.order.get(pos + 1).and_then(|&next| at[next]);
                }
                None => {}
            }
        }
        order.extend((0..appended).filter(|&k| fresh[k]));
        if !self.shuffle {
            // Linear play follows the list itself, except for that one
            // kept track, which stays in front of whatever followed it.
            order.sort_unstable();
            if kept {
                order.pop();
                let at_follower = follower.and_then(|f| order.iter().position(|&k| k == f));
                order.insert(at_follower.unwrap_or(order.len()), appended);
            }
        }

        self.cursor = order
            .iter()
            .position(|&k| tracks[k].video_id == current.video_id)
            .unwrap_or(self.cursor.min(order.len().saturating_sub(1)));
        self.tracks = tracks;
        self.order = order;
    }

    /// Put a track right after the current one, or last. One already waiting
    /// its turn moves there instead of playing twice; the current track stays
    /// where it is.
    pub fn insert(&mut self, track: Track, next: bool) {
        if self.current().is_some_and(|c| c.video_id == track.video_id) {
            return;
        }
        self.remove(&track.video_id);
        let (index, turn) = match self.order.get(self.cursor) {
            Some(current) if next => (current + 1, self.cursor + 1),
            _ => (self.tracks.len(), self.order.len()),
        };
        for i in &mut self.order {
            *i += usize::from(*i >= index);
        }
        self.tracks.insert(index, track);
        self.order.insert(turn, index);
    }

    /// Take a track out of the queue, unless it is the current one.
    pub fn remove(&mut self, video_id: &str) {
        let Some(turn) = (0..self.order.len()).find(|&turn| {
            turn != self.cursor && self.tracks[self.order[turn]].video_id == video_id
        }) else {
            return;
        };
        let index = self.order.remove(turn);
        self.tracks.remove(index);
        for i in &mut self.order {
            *i -= usize::from(*i > index);
        }
        self.cursor -= usize::from(turn < self.cursor);
    }

    /// Put another recording of the current track in its place.
    pub fn replace_current(&mut self, track: Track) {
        if let Some(&index) = self.order.get(self.cursor) {
            self.tracks[index] = track;
        }
    }

    /// Jump to an absolute position in the current play order (a click on
    /// row `i` of the visible list).
    pub fn jump(&mut self, list_index: usize) -> Option<&Track> {
        let pos = self.order.iter().position(|i| *i == list_index)?;
        self.cursor = pos;
        self.current()
    }

    pub fn advance(&mut self) -> AdvanceOutcome {
        match self.repeat {
            RepeatMode::One => AdvanceOutcome::SameTrack,
            RepeatMode::All if self.cursor + 1 >= self.order.len() => {
                self.cursor = 0;
                AdvanceOutcome::Play(0)
            }
            _ => {
                if self.cursor + 1 < self.order.len() {
                    self.cursor += 1;
                    AdvanceOutcome::Play(self.cursor)
                } else {
                    AdvanceOutcome::Stop
                }
            }
        }
    }

    pub fn go_back(&mut self) -> AdvanceOutcome {
        if self.cursor == 0 {
            return match self.repeat {
                RepeatMode::All if !self.order.is_empty() => {
                    self.cursor = self.order.len() - 1;
                    AdvanceOutcome::Play(self.cursor)
                }
                _ => AdvanceOutcome::SameTrack,
            };
        }
        self.cursor -= 1;
        AdvanceOutcome::Play(self.cursor)
    }

    /// Toggle shuffle, keeping the current track under the cursor.
    pub fn set_shuffle(&mut self, on: bool, seed: u64) {
        if on == self.shuffle || self.order.is_empty() {
            self.shuffle = on;
            return;
        }
        self.shuffle = on;
        let current = self.order[self.cursor];
        let mut order = if on {
            shuffled(self.order.len(), seed)
        } else {
            (0..self.tracks.len()).collect()
        };
        if on {
            // Bring the playing track to the front.
            if let Some(pos) = order.iter().position(|i| *i == current) {
                order.swap(0, pos);
            }
            self.cursor = 0;
        } else {
            self.cursor = current;
        }
        self.order = order;
    }
}

pub fn seed_from(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            video_id: id.into(),
            title: format!("t-{id}"),
            artist: "a".into(),
            album: None,
            duration: "3:00".into(),
            kind: rt_api::TrackKind::Song,
        }
    }

    fn queue(n: usize) -> TrackQueue {
        TrackQueue::new((0..n).map(|i| track(&format!("v{i}"))).collect(), 0)
    }

    fn played(q: &TrackQueue) -> Vec<&str> {
        let turns = q.order().iter();
        turns.map(|&i| q.tracks()[i].video_id.as_str()).collect()
    }

    #[test]
    fn a_track_joins_next_or_last_and_never_twice() {
        let mut q = queue(3);
        q.advance();
        q.insert(track("new"), true);
        assert_eq!(played(&q), ["v0", "v1", "new", "v2"]);
        q.insert(track("end"), false);
        assert_eq!(played(&q), ["v0", "v1", "new", "v2", "end"]);
        // Already waiting, or already played: it moves.
        q.insert(track("end"), true);
        q.insert(track("v0"), true);
        assert_eq!(played(&q), ["v1", "v0", "end", "new", "v2"]);
        // The current track stays put.
        q.insert(track("v1"), false);
        q.remove("v1");
        assert_eq!(q.current().unwrap().video_id, "v1");
        assert_eq!(q.len(), 5);
        // An unshuffled queue still plays in list order.
        assert!(q.order().is_sorted());
    }

    #[test]
    fn a_shuffled_queue_takes_edits_without_losing_a_turn() {
        let mut q = queue(6);
        q.set_shuffle(true, 7);
        q.advance();
        q.insert(track("new"), true);
        assert_eq!(q.up_next().unwrap().video_id, "new");
        let current = q.current().unwrap().video_id.clone();
        let other = q.upcoming().last().unwrap().video_id.clone();
        q.remove(&other);
        assert_eq!(q.current().unwrap().video_id, current);
        let mut turns = q.order().to_vec();
        turns.sort_unstable();
        assert_eq!(turns, (0..q.len()).collect::<Vec<_>>());
        q.replace_current(track("video"));
        assert_eq!(q.current().unwrap().video_id, "video");
        assert_eq!(q.up_next().unwrap().video_id, "new");
    }

    fn ids(q: &TrackQueue) -> Vec<String> {
        q.order
            .iter()
            .map(|i| q.tracks[*i].video_id.clone())
            .collect()
    }

    #[test]
    fn linear_order_and_advance_until_stop() {
        let mut q = queue(3);
        assert_eq!(q.current().unwrap().video_id, "v0");
        assert_eq!(q.advance(), AdvanceOutcome::Play(1));
        assert_eq!(q.advance(), AdvanceOutcome::Play(2));
        assert_eq!(q.advance(), AdvanceOutcome::Stop);
    }

    #[test]
    fn repeat_all_wraps_and_repeat_one_holds() {
        let mut q = queue(2);
        q.repeat = RepeatMode::All;
        assert_eq!(q.advance(), AdvanceOutcome::Play(1));
        assert_eq!(q.advance(), AdvanceOutcome::Play(0));
        q.repeat = RepeatMode::One;
        assert_eq!(q.advance(), AdvanceOutcome::SameTrack);
    }

    #[test]
    fn go_back_stops_at_head_without_repeat() {
        let mut q = queue(3);
        q.advance();
        assert_eq!(q.advance(), AdvanceOutcome::Play(2));
        assert_eq!(q.go_back(), AdvanceOutcome::Play(1));
        assert_eq!(q.go_back(), AdvanceOutcome::Play(0));
        assert_eq!(q.go_back(), AdvanceOutcome::SameTrack);
    }

    #[test]
    fn shuffle_keeps_current_first_and_unshuffle_restores() {
        let mut q = queue(5);
        q.advance();
        q.advance(); // now at v2
        q.set_shuffle(true, seed_from("test"));
        assert_eq!(q.current().unwrap().video_id, "v2");
        assert_eq!(q.order[0], 2);
        // All indices still present exactly once.
        let mut sorted = q.order.clone();
        sorted.sort();
        assert_eq!(sorted, vec![0, 1, 2, 3, 4]);
        q.set_shuffle(false, 0);
        assert_eq!(ids(&q), vec!["v0", "v1", "v2", "v3", "v4"]);
        assert_eq!(q.current().unwrap().video_id, "v2");
    }

    #[test]
    fn jump_positions_by_list_index() {
        let mut q = queue(4);
        let t = q.jump(3).unwrap();
        assert_eq!(t.video_id, "v3");
        assert_eq!(q.cursor, 3);
    }

    #[test]
    fn up_next_follows_repeat_mode() {
        let mut q = queue(3);
        assert_eq!(q.up_next().unwrap().video_id, "v1");
        q.repeat = RepeatMode::One;
        assert_eq!(q.up_next().unwrap().video_id, "v0");
    }

    fn retargeted(q: &mut TrackQueue, ids: &[&str]) {
        q.retarget(ids.iter().map(|id| track(id)).collect());
    }

    #[test]
    fn retarget_appends_new_tracks_after_the_turns_already_queued() {
        let mut q = queue(3);
        q.advance();
        retargeted(&mut q, &["v0", "v1", "v2", "v3", "v4"]);
        assert_eq!(q.len(), 5);
        assert_eq!(q.current().unwrap().video_id, "v1");
        assert_eq!(q.up_next().unwrap().video_id, "v2");
        assert_eq!(ids(&q), vec!["v0", "v1", "v2", "v3", "v4"]);
    }

    #[test]
    fn retarget_keeps_the_current_turn_when_earlier_rows_leave() {
        let mut q = queue(4);
        q.advance();
        q.advance(); // now at v2
        retargeted(&mut q, &["v1", "v2", "v3"]);
        assert_eq!(q.current().unwrap().video_id, "v2");
        assert_eq!(q.up_next().unwrap().video_id, "v3");
        assert_eq!(q.advance(), AdvanceOutcome::Play(2));
    }

    #[test]
    fn retarget_keeps_a_removed_current_playing_in_front_of_its_follower() {
        let mut q = queue(4);
        q.advance(); // now at v1
        retargeted(&mut q, &["v0", "v2", "v3"]);
        // v1 left the list but still plays, and v2 still follows it.
        assert_eq!(q.current().unwrap().video_id, "v1");
        assert_eq!(q.tracks().len(), 4);
        assert_eq!(ids(&q), vec!["v0", "v1", "v2", "v3"]);
        assert_eq!(q.up_next().unwrap().video_id, "v2");
    }

    #[test]
    fn retarget_under_shuffle_keeps_the_shuffled_turns_and_adds_new_ones_last() {
        let mut q = queue(4);
        q.order = vec![2, 0, 1, 3];
        q.cursor = 1; // at v0, then v1
        q.shuffle = true;
        retargeted(&mut q, &["v0", "v1", "v3", "v9"]);
        assert_eq!(ids(&q), vec!["v0", "v1", "v3", "v9"]);
        assert_eq!(q.current().unwrap().video_id, "v0");
        assert_eq!(q.up_next().unwrap().video_id, "v1");
    }

    #[test]
    fn upcoming_follows_the_play_order_and_stops_under_repeat_one() {
        let mut q = queue(4);
        q.order = vec![2, 0, 3, 1];
        q.advance(); // at v0, then v3, then v1
        let after: Vec<String> = q.upcoming().map(|t| t.video_id.clone()).collect();
        assert_eq!(after, vec!["v3", "v1"]);
        // On the last turn there is nothing ahead.
        q.advance();
        q.advance();
        assert_eq!(q.upcoming().count(), 0);
        q.cursor = 1;
        q.repeat = RepeatMode::One;
        assert_eq!(q.upcoming().count(), 0);
    }

    #[test]
    fn retarget_of_a_queue_with_an_empty_list_keeps_the_current_track() {
        let mut q = queue(2);
        retargeted(&mut q, &[]);
        assert_eq!(q.current().unwrap().video_id, "v0");
        assert_eq!(q.up_next(), None);
    }

    #[test]
    fn restore_replays_the_saved_queue_exactly() {
        let tracks = (0..4).map(|i| track(&format!("v{i}"))).collect();
        let q = TrackQueue::restore(tracks, vec![2, 0, 3, 1], 1, true, RepeatMode::All);
        assert_eq!(ids(&q), vec!["v2", "v0", "v3", "v1"]);
        assert_eq!(q.current().unwrap().video_id, "v0");
        assert_eq!(q.up_next().unwrap().video_id, "v3");
        assert!(q.shuffle);
        assert_eq!(q.repeat, RepeatMode::All);
    }

    #[test]
    fn restore_repairs_a_damaged_session_instead_of_trusting_it() {
        let tracks = (0..3).map(|i| track(&format!("v{i}"))).collect();
        // 7 is out of range, 1 repeats, 0 is missing: every track still has
        // exactly one turn.
        let q = TrackQueue::restore(tracks, vec![2, 7, 1, 1], 99, false, RepeatMode::Off);
        assert_eq!(ids(&q), vec!["v2", "v1", "v0"]);
        // A cursor past the end lands on the last turn.
        assert_eq!(q.current().unwrap().video_id, "v0");
    }

    #[test]
    fn restore_of_an_empty_session_is_an_empty_queue() {
        let q = TrackQueue::restore(Vec::new(), Vec::new(), 4, false, RepeatMode::Off);
        assert!(q.is_empty());
        assert_eq!(q.current(), None);
    }
}
