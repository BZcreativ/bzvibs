//! The right panel's track list as pure state: what it is, which page comes
//! next, and what a like does to it. No UI and no I/O, so it is tested
//! without a window.

use rt_api::{Track, TrackKind, TrackPage};
use rt_config::session::QueueSource;
use std::collections::HashSet;

/// What the panel is showing.
#[derive(Debug, Clone, PartialEq)]
pub enum ListKind {
    /// Results of a search; nothing to page.
    Search { query: String },
    /// A playlist on the account.
    Playlist { id: String, title: String },
    /// The account's liked videos, songs and plain videos alike.
    Liked,
    /// A queue brought back from a saved session; nothing to page.
    Restored { source: Option<QueueSource> },
    /// Tracks started from a feed: a shelf's songs, an album's. Nothing to
    /// page.
    Shelf { title: String },
}

/// True for the ids the library listing uses for the liked-videos playlist.
/// That one has a pinned entry of its own in the sidebar, so it is left out
/// of the plain playlist rows instead of shown twice.
pub fn is_liked_playlist(id: &str) -> bool {
    id == "LM" || id == "VLLM"
}

/// One page request: what to ask for, and what the answer must match.
#[derive(Debug, Clone, PartialEq)]
pub struct PageRequest {
    pub generation: u64,
    /// `None` for the first page.
    pub token: Option<String>,
    pub kind: ListKind,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackList {
    pub kind: Option<ListKind>,
    /// Bumped whenever the list is replaced. A page carries the generation
    /// it was asked for, so one that arrives after the user moved on is
    /// dropped instead of appended to the wrong list.
    pub generation: u64,
    pub tracks: Vec<Track>,
    /// Token for the next page; `None` once the list is exhausted.
    pub more: Option<String>,
    /// True while a page is on its way.
    pub loading: bool,
    /// On the liked list: show songs only and leave the videos out.
    pub songs_only: bool,
}

impl TrackList {
    /// Show a different list, starting with its first page.
    pub fn begin(&mut self, kind: ListKind) -> PageRequest {
        self.generation += 1;
        self.kind = Some(kind.clone());
        self.tracks.clear();
        self.more = None;
        self.loading = true;
        PageRequest {
            generation: self.generation,
            token: None,
            kind,
        }
    }

    /// Install a whole list at once, as search results arrive.
    pub fn set(&mut self, tracks: Vec<Track>) {
        self.tracks = tracks;
        self.more = None;
        self.loading = false;
    }

    /// Ask for the page after the last one. `None` while a page is already
    /// on its way, or once the list is exhausted.
    pub fn next_page(&mut self) -> Option<PageRequest> {
        if self.loading {
            return None;
        }
        let token = self.more.clone()?;
        self.loading = true;
        Some(PageRequest {
            generation: self.generation,
            token: Some(token),
            kind: self.kind.clone()?,
        })
    }

    /// Take in a page that arrived for `generation`. `false` when the user
    /// has moved to another list since it was asked for.
    pub fn page_loaded(&mut self, generation: u64, page: TrackPage) -> bool {
        if generation != self.generation {
            return false;
        }
        self.loading = false;
        self.more = page.more;
        // A track can sit in two pages: liked afresh at the top while its
        // older row is still further down, waiting to load.
        let known: HashSet<String> = self.tracks.iter().map(|t| t.video_id.clone()).collect();
        self.tracks.extend(
            page.tracks
                .into_iter()
                .filter(|t| !known.contains(&t.video_id)),
        );
        true
    }

    /// The page for `generation` failed. The token stays, so the user can
    /// ask again. `false` when the user has already moved on.
    pub fn page_failed(&mut self, generation: u64) -> bool {
        if generation != self.generation {
            return false;
        }
        self.loading = false;
        true
    }

    /// Nothing is on its way any more (the account was signed out).
    pub fn abandon(&mut self) {
        self.loading = false;
    }

    /// Put a track after the one with the id `after`, or last, and nowhere
    /// else.
    pub fn insert(&mut self, track: Track, after: Option<&str>) {
        self.tracks.retain(|t| t.video_id != track.video_id);
        let place = after.and_then(|id| self.tracks.iter().position(|t| t.video_id == id));
        let place = place.map_or(self.tracks.len(), |i| i + 1);
        self.tracks.insert(place, track);
    }

    pub fn is_liked(&self) -> bool {
        matches!(self.kind, Some(ListKind::Liked))
    }

    /// The rows the panel shows. On the liked list in songs-only mode the
    /// videos are held back but kept, so switching back costs no request.
    pub fn is_shown(&self, track: &Track) -> bool {
        !(self.is_liked() && self.songs_only && track.kind == TrackKind::Video)
    }

    /// The rows in view, in order: what clicking a row plays as its queue.
    pub fn queue(&self) -> Vec<Track> {
        self.tracks
            .iter()
            .filter(|t| self.is_shown(t))
            .cloned()
            .collect()
    }

    /// Where row `index` sits in [`Self::queue`]; `None` for a hidden row.
    pub fn queue_index(&self, index: usize) -> Option<usize> {
        let track = self.tracks.get(index)?;
        if !self.is_shown(track) {
            return None;
        }
        Some(
            self.tracks[..=index]
                .iter()
                .filter(|t| self.is_shown(t))
                .count()
                - 1,
        )
    }

    /// Mirror a like into the liked list when that is the list on show: a
    /// fresh like goes to the top, as YouTube files it, and an older row for
    /// the same track further down gives way. An unliked track leaves.
    pub fn set_liked(&mut self, track: &Track, liked: bool) {
        if !self.is_liked() {
            return;
        }
        self.tracks.retain(|t| t.video_id != track.video_id);
        if liked {
            self.tracks.insert(0, track.clone());
        }
    }

    /// Where a queue started from this list came from, for the session.
    pub fn source(&self) -> Option<QueueSource> {
        match &self.kind {
            Some(ListKind::Search { query }) => Some(QueueSource::Search {
                query: query.clone(),
            }),
            Some(ListKind::Playlist { id, .. }) => Some(QueueSource::Playlist { id: id.clone() }),
            Some(ListKind::Liked) => Some(QueueSource::Liked),
            Some(ListKind::Restored { source }) => source.clone(),
            Some(ListKind::Shelf { .. }) | None => None,
        }
    }

    /// One line naming the list, for the panel's header. The liked list's
    /// name stays short: the chips beside it say which view is on.
    pub fn caption(&self) -> String {
        match &self.kind {
            None => "Queue is empty".to_string(),
            Some(ListKind::Search { query }) => format!("Search: “{query}”"),
            Some(ListKind::Playlist { title, .. }) | Some(ListKind::Shelf { title }) => {
                title.clone()
            }
            Some(ListKind::Liked) => "Liked music".to_string(),
            Some(ListKind::Restored { source }) => match source {
                Some(QueueSource::Liked) => "Resumed · Liked music".to_string(),
                Some(QueueSource::Playlist { .. }) => "Resumed · a playlist".to_string(),
                Some(QueueSource::Search { query }) => format!("Resumed · search “{query}”"),
                None => "Resumed queue".to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, kind: TrackKind) -> Track {
        Track {
            video_id: id.into(),
            title: format!("t-{id}"),
            artist: "a".into(),
            album: None,
            duration: "3:00".into(),
            kind,
        }
    }

    fn page(ids: &[&str], more: Option<&str>) -> TrackPage {
        TrackPage {
            tracks: ids.iter().map(|id| track(id, TrackKind::Song)).collect(),
            more: more.map(str::to_string),
            liked_ids: ids.iter().map(|id| id.to_string()).collect(),
            ranks: Vec::new(),
        }
    }

    #[test]
    fn a_page_for_a_list_the_user_left_is_dropped() {
        let mut list = TrackList::default();
        let first = list.begin(ListKind::Liked);
        // The user opens a playlist before the liked page lands.
        let second = list.begin(ListKind::Playlist {
            id: "VL1".into(),
            title: "p".into(),
        });
        assert!(!list.page_loaded(first.generation, page(&["a"], Some("t"))));
        assert!(list.page_loaded(second.generation, page(&["b"], None)));
        assert_eq!(ids(&list), vec!["b"]);
        assert_eq!(list.more, None);
    }

    #[test]
    fn pages_chain_on_the_token_the_last_one_returned() {
        let mut list = TrackList::default();
        let first = list.begin(ListKind::Liked);
        assert_eq!(first.token, None);
        // A second request cannot start while the first is in flight.
        assert_eq!(list.next_page(), None);
        list.page_loaded(first.generation, page(&["a", "b"], Some("t1")));
        let next = list.next_page().expect("there is a next page");
        assert_eq!(next.token.as_deref(), Some("t1"));
        assert_eq!(list.next_page(), None);
        list.page_loaded(next.generation, page(&["c"], None));
        assert_eq!(ids(&list), vec!["a", "b", "c"]);
        // Exhausted: nothing left to ask for.
        assert_eq!(list.next_page(), None);
    }

    #[test]
    fn a_track_in_two_pages_is_listed_once() {
        // Liked afresh at the top while its older row is still down the list.
        let mut list = TrackList::default();
        let first = list.begin(ListKind::Liked);
        list.page_loaded(first.generation, page(&["x", "a"], Some("t")));
        list.set_liked(&track("x", TrackKind::Song), true);
        list.page_loaded(first.generation, page(&["x", "b"], None));
        assert_eq!(ids(&list), vec!["x", "a", "b"]);
    }

    #[test]
    fn a_track_put_in_the_list_is_there_once() {
        let mut list = TrackList::default();
        list.set(
            ["a", "b", "c"]
                .map(|id| track(id, TrackKind::Song))
                .to_vec(),
        );
        list.insert(track("new", TrackKind::Song), Some("a"));
        list.insert(track("a", TrackKind::Song), None);
        list.insert(track("c", TrackKind::Song), Some("new"));
        assert_eq!(ids(&list), ["new", "c", "b", "a"]);
    }

    #[test]
    fn a_failed_page_keeps_its_token_so_the_user_can_retry() {
        let mut list = TrackList::default();
        let first = list.begin(ListKind::Liked);
        list.page_loaded(first.generation, page(&["a"], Some("t")));
        let next = list.next_page().unwrap();
        assert!(list.page_failed(next.generation));
        assert_eq!(list.next_page().unwrap().token.as_deref(), Some("t"));
    }

    #[test]
    fn a_like_on_the_liked_list_goes_to_the_top_and_takes_its_old_row() {
        let mut list = TrackList::default();
        let first = list.begin(ListKind::Liked);
        list.page_loaded(first.generation, page(&["a", "b", "c"], None));
        list.set_liked(&track("c", TrackKind::Song), true);
        assert_eq!(ids(&list), vec!["c", "a", "b"]);
        list.set_liked(&track("c", TrackKind::Song), false);
        assert_eq!(ids(&list), vec!["a", "b"]);
    }

    #[test]
    fn a_like_leaves_other_lists_alone() {
        let mut list = TrackList::default();
        let first = list.begin(ListKind::Playlist {
            id: "VL1".into(),
            title: "p".into(),
        });
        list.page_loaded(first.generation, page(&["a"], None));
        list.set_liked(&track("z", TrackKind::Song), true);
        list.set_liked(&track("a", TrackKind::Song), false);
        assert_eq!(ids(&list), vec!["a"]);
    }

    #[test]
    fn songs_only_hides_videos_but_keeps_them_for_when_it_is_switched_off() {
        let mut list = TrackList::default();
        let first = list.begin(ListKind::Liked);
        let mut mixed = page(&["s1"], None);
        mixed.tracks.push(track("v1", TrackKind::Video));
        mixed.tracks.push(track("s2", TrackKind::Song));
        list.page_loaded(first.generation, mixed);
        list.songs_only = true;
        // The queue is what is in view, and a hidden row has no place in it.
        assert_eq!(queue_ids(&list), vec!["s1", "s2"]);
        assert_eq!(list.queue_index(1), None);
        assert_eq!(list.queue_index(2), Some(1));
        // The caption stays short in both views: it shares its line with
        // the two chips, and a long one squeezed them onto two lines.
        assert_eq!(list.caption(), "Liked music");
        list.songs_only = false;
        assert_eq!(queue_ids(&list), vec!["s1", "v1", "s2"]);
        assert_eq!(list.caption(), "Liked music");
    }

    #[test]
    fn a_search_result_is_a_whole_list_with_no_pages() {
        let mut list = TrackList::default();
        list.begin(ListKind::Search {
            query: "daft punk".into(),
        });
        list.set(vec![track("a", TrackKind::Song)]);
        assert_eq!(list.next_page(), None);
        assert_eq!(list.caption(), "Search: “daft punk”");
        assert_eq!(
            list.source(),
            Some(QueueSource::Search {
                query: "daft punk".into()
            })
        );
    }

    #[test]
    fn the_liked_playlist_is_recognized_in_both_of_its_ids() {
        assert!(is_liked_playlist("VLLM"));
        assert!(is_liked_playlist("LM"));
        assert!(!is_liked_playlist("VLRDPN"));
        assert!(!is_liked_playlist("VLPLE08abc"));
    }

    fn ids(list: &TrackList) -> Vec<String> {
        list.tracks.iter().map(|t| t.video_id.clone()).collect()
    }

    fn queue_ids(list: &TrackList) -> Vec<String> {
        list.queue().iter().map(|t| t.video_id.clone()).collect()
    }
}
