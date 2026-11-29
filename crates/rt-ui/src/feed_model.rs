//! The feed the Home and Explore stages show, as pure state: a stack of
//! pages (the root, and whatever was drilled into from it), each paging on
//! from the last, with the mood strip that filters Home. No UI and no I/O,
//! so it is tested without a window.

use rt_api::{Chip, More, Page, Shelf, Target};
use std::collections::HashMap;

/// Root of the Home stage: (title, browse id).
pub const HOME_ROOT: (&str, &str) = ("Home", "FEmusic_home");
/// Root of the Explore stage.
pub const EXPLORE_ROOT: (&str, &str) = ("Explore", "FEmusic_explore");

/// Explore does not change by the minute: a copy is kept this long.
pub const EXPLORE_FRESH_FOR_SECS: u64 = 30 * 60;

/// Loading the next page starts when the end of the loaded ones is this
/// close, in pixels.
const PAGE_AHEAD_PX: f32 = 320.0;

#[derive(Debug, Clone, PartialEq)]
pub struct FeedPage {
    pub target: Target,
    pub title: String,
    pub shelves: Vec<Shelf>,
    /// The mood strip above the Home feed; empty on other pages.
    pub chips: Vec<Chip>,
    /// The mood in force, as an index into `chips`.
    pub mood: Option<usize>,
    /// What the page hands back for the next one.
    pub more: Option<More>,
    /// True until the page's first answer lands.
    pub loading: bool,
    /// True while the next page is on its way.
    pub loading_more: bool,
}

impl FeedPage {
    fn new(target: Target, title: String) -> Self {
        FeedPage {
            target,
            title,
            shelves: Vec::new(),
            chips: Vec::new(),
            mood: None,
            more: None,
            loading: true,
            loading_more: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.shelves.is_empty()
    }
}

#[derive(Debug, Default)]
pub struct Feed {
    /// The root first, the page on show last.
    pub pages: Vec<FeedPage>,
    /// Why the page on show could not be read.
    pub error: Option<String>,
    generation: u64,
}

impl Feed {
    /// Open the root if it has never been opened, and say whether it needs
    /// reading: (generation of the page on show, needs reading).
    pub fn enter(&mut self, root: (&str, &str)) -> (u64, bool) {
        if self.pages.is_empty() {
            self.generation += 1;
            let title = root.0.to_string();
            self.pages
                .push(FeedPage::new(Target::new(title.clone(), root.1), title));
        }
        let page = self.pages.last().expect("a page was just pushed");
        (self.generation, page.loading && page.is_empty())
    }

    /// The page on show.
    pub fn current(&self) -> Option<&FeedPage> {
        self.pages.last()
    }

    /// Identifies the page on show; changes whenever it does.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// How deep the drill-down is: 1 at the root.
    pub fn depth(&self) -> usize {
        self.pages.len()
    }

    /// Drill into a page. Returns its generation, for the read to be
    /// tagged with.
    pub fn open(&mut self, target: Target) -> u64 {
        self.generation += 1;
        let title = target.title.clone();
        self.pages.push(FeedPage::new(target, title));
        self.error = None;
        self.generation
    }

    /// Leave the page on show. `false` at the root, where there is nothing
    /// behind.
    pub fn back(&mut self) -> bool {
        if self.pages.len() > 1 {
            self.pages.pop();
            self.error = None;
            true
        } else {
            false
        }
    }

    fn page_at(&mut self, generation: u64) -> Option<&mut FeedPage> {
        // Only the page on show can be waiting on a read: an answer for any
        // other generation is for a page the user has already left.
        if self.generation != generation {
            return None;
        }
        self.pages.last_mut()
    }

    /// The page's first answer.
    pub fn loaded(&mut self, generation: u64, result: Result<Page, String>) {
        let Some(page) = self.page_at(generation) else {
            return;
        };
        page.loading = false;
        match result {
            Ok(answer) => {
                page.shelves = answer.shelves;
                page.more = answer.more;
                // The mood strip comes with the default Home only; a
                // mood-filtered page keeps the strip it was chosen from.
                if page.mood.is_none() && !answer.chips.is_empty() {
                    page.chips = answer.chips;
                }
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// Ask for the page after the last one. `None` when none is coming,
    /// none is left, or the page is not the one on show.
    pub fn next_page(&mut self, generation: u64) -> Option<More> {
        let page = self.page_at(generation)?;
        if page.loading || page.loading_more {
            return None;
        }
        let more = page.more.clone()?;
        page.loading_more = true;
        Some(more)
    }

    /// The answer to [`Feed::next_page`].
    pub fn more_loaded(&mut self, generation: u64, result: Result<Page, String>) {
        let Some(page) = self.page_at(generation) else {
            return;
        };
        page.loading_more = false;
        match result {
            // A token that has expired answers with nothing to show: that
            // is the end of the feed.
            Ok(answer) if answer.shelves.is_empty() => page.more = None,
            Ok(answer) => {
                page.shelves.extend(answer.shelves);
                page.more = answer.more;
            }
            // A page that could not be read keeps its token, so the end of
            // the feed is still worth reaching for.
            Err(e) => eprintln!("[feed] next page failed: {e}"),
        }
    }

    /// Choose a mood on the page on show, or go back to the default feed
    /// when the one in force is chosen again. Returns the page's generation
    /// when the page is to be read again.
    pub fn choose_mood(&mut self, chip: usize) -> Option<u64> {
        let page = self.pages.last_mut()?;
        let chosen = page.chips.get(chip)?;
        let back_to_default = page.mood == Some(chip);
        page.mood = if back_to_default { None } else { Some(chip) };
        page.target.params = if back_to_default {
            None
        } else {
            Some(chosen.params.clone())
        };
        page.shelves.clear();
        page.more = None;
        page.loading = true;
        self.generation += 1;
        Some(self.generation)
    }

    /// Read the page on show again from its first shelves.
    pub fn retry(&mut self) -> Option<(Target, u64)> {
        let page = self.pages.last_mut()?;
        page.shelves.clear();
        page.more = None;
        page.loading = true;
        self.error = None;
        self.generation += 1;
        Some((page.target.clone(), self.generation))
    }

    /// Whether the end of the loaded shelves has come close enough to ask
    /// for the next ones.
    pub fn near_end(&self, viewport: f32, content: f32, offset: f32) -> bool {
        content - viewport - offset <= PAGE_AHEAD_PX
    }
}

/// Where a horizontal scroller was last reported: how far in it is, and how
/// wide its view and its content are.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Viewport {
    pub offset: f32,
    pub view: f32,
    pub content: f32,
}

/// The offset to scroll a shelf to on `<` or `>`: most of a view further
/// along, never past either end. A scroller that has never reported (its
/// content fits) is taken to be one card wide.
pub fn page_to(seen: Option<Viewport>, forward: bool) -> f32 {
    let Some(seen) = seen else {
        return 0.0;
    };
    let step = (seen.view * 0.85).max(120.0);
    let target = if forward {
        seen.offset + step
    } else {
        seen.offset - step
    };
    target.clamp(0.0, (seen.content - seen.view).max(0.0))
}

/// What every horizontal scroller on show last reported, by its id.
pub type Viewports = HashMap<String, Viewport>;

/// The scroller id of a shelf, which is the same for the same shelf of the
/// same page and never for another.
pub fn shelf_id(generation: u64, shelf: usize) -> String {
    format!("shelf-{generation}-{shelf}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_api::feed::{Card, CardKind, Layout, Shape};

    fn page(shelves: usize, more: bool) -> Page {
        Page {
            shelves: (0..shelves)
                .map(|i| Shelf {
                    title: format!("shelf {i}"),
                    subtitle: String::new(),
                    avatar: None,
                    more: None,
                    layout: Layout::Carousel,
                    items: vec![Card {
                        kind: CardKind::Playlist,
                        title: "card".into(),
                        subtitle: String::new(),
                        artwork: None,
                        shape: Shape::Square,
                        action: rt_api::feed::Action::None,
                        explicit: false,
                        track: None,
                        rank: None,
                        color: None,
                        release: None,
                    }],
                })
                .collect(),
            chips: Vec::new(),
            more: more.then(|| More {
                token: "tok".into(),
                click: None,
            }),
        }
    }

    fn chip(name: &str) -> Chip {
        Chip {
            title: name.into(),
            params: format!("params-{name}"),
            selected: false,
        }
    }

    #[test]
    fn entering_a_feed_once_reads_it_and_entering_again_does_not() {
        let mut feed = Feed::default();
        let (generation, read) = feed.enter(HOME_ROOT);
        assert!(read);
        feed.loaded(generation, Ok(page(3, false)));
        let (_, read_again) = feed.enter(HOME_ROOT);
        assert!(!read_again);
        assert_eq!(feed.current().unwrap().shelves.len(), 3);
    }

    #[test]
    fn drilling_down_and_back_walks_a_stack() {
        let mut feed = Feed::default();
        let (generation, _) = feed.enter(EXPLORE_ROOT);
        feed.loaded(generation, Ok(page(2, false)));
        let inner = feed.open(Target::new("Charts", "FEmusic_charts"));
        assert!(feed.current().unwrap().loading);
        feed.loaded(inner, Ok(page(3, false)));
        assert_eq!(feed.pages.len(), 2);
        assert_eq!(feed.current().unwrap().title, "Charts");
        assert!(feed.back());
        assert_eq!(feed.current().unwrap().title, "Explore");
        // At the root there is nothing behind.
        assert!(!feed.back());
        assert_eq!(feed.pages.len(), 1);
    }

    #[test]
    fn an_answer_for_a_page_the_user_left_is_dropped() {
        let mut feed = Feed::default();
        let (generation, _) = feed.enter(HOME_ROOT);
        // The user drills into a shelf before Home's answer lands.
        let inner = feed.open(Target::new("Artist", "UCx"));
        feed.loaded(generation, Ok(page(5, false)));
        // Home is still waiting; the artist page is what is on show.
        assert!(feed.pages[0].loading);
        assert!(feed.pages[0].is_empty());
        feed.loaded(inner, Ok(page(1, false)));
        assert_eq!(feed.current().unwrap().shelves.len(), 1);
        assert!(!feed.current().unwrap().loading);
    }

    #[test]
    fn a_failed_read_keeps_the_page_retryable_and_names_why() {
        let mut feed = Feed::default();
        let (generation, _) = feed.enter(EXPLORE_ROOT);
        feed.loaded(generation, Err("network".into()));
        assert_eq!(feed.error.as_deref(), Some("network"));
        // Not still loading: the stage shows the reason and a retry.
        assert!(!feed.current().unwrap().loading);
        assert!(feed.current().unwrap().is_empty());
        let (_, retried) = feed.retry().unwrap();
        assert_eq!(feed.error, None);
        assert!(feed.current().unwrap().loading);
        feed.loaded(retried, Ok(page(1, false)));
        assert_eq!(feed.current().unwrap().shelves.len(), 1);
    }

    #[test]
    fn shelves_are_asked_for_one_page_at_a_time_and_appended_in_order() {
        let mut feed = Feed::default();
        let (generation, _) = feed.enter(HOME_ROOT);
        feed.loaded(generation, Ok(page(2, true)));
        let first = feed.next_page(generation).unwrap();
        assert_eq!(first.token, "tok");
        // Nothing else is asked while a page is on its way.
        assert!(feed.next_page(generation).is_none());
        feed.more_loaded(generation, Ok(page(3, true)));
        assert_eq!(feed.current().unwrap().shelves.len(), 5);
        assert!(feed.current().unwrap().more.is_some());
        // A page that answers with nothing ends the feed.
        feed.next_page(generation).unwrap();
        feed.more_loaded(generation, Ok(page(0, true)));
        assert_eq!(feed.current().unwrap().shelves.len(), 5);
        assert!(feed.current().unwrap().more.is_none());
        assert!(feed.next_page(generation).is_none());
    }

    #[test]
    fn a_page_that_cannot_be_read_keeps_its_place_in_the_feed() {
        let mut feed = Feed::default();
        let (generation, _) = feed.enter(HOME_ROOT);
        feed.loaded(generation, Ok(page(2, true)));
        feed.next_page(generation).unwrap();
        feed.more_loaded(generation, Err("offline".into()));
        // The token stays, so scrolling to the end tries again.
        assert!(feed.current().unwrap().more.is_some());
        assert!(!feed.current().unwrap().loading_more);
        assert!(feed.next_page(generation).is_some());
    }

    #[test]
    fn a_mood_filters_the_feed_and_choosing_it_again_goes_back_to_the_default() {
        let mut feed = Feed::default();
        let (generation, _) = feed.enter(HOME_ROOT);
        let mut answer = page(2, false);
        answer.chips = vec![chip("Relax"), chip("Party")];
        feed.loaded(generation, Ok(answer));
        let relaxed = feed.choose_mood(0).unwrap();
        let filtered = feed.current().unwrap();
        assert_eq!(filtered.mood, Some(0));
        assert_eq!(filtered.target.params.as_deref(), Some("params-Relax"));
        assert!(filtered.loading && filtered.is_empty());
        feed.loaded(relaxed, Ok(page(1, false)));
        // A mood-filtered answer does not replace the strip it was chosen from.
        assert_eq!(feed.current().unwrap().chips.len(), 2);
        // The same chip again: back to the default feed, unfiltered.
        let default = feed.choose_mood(0).unwrap();
        let unfiltered = feed.current().unwrap();
        assert_eq!(unfiltered.mood, None);
        assert_eq!(unfiltered.target.params, None);
        assert_eq!(unfiltered.target.browse_id, "FEmusic_home");
        feed.loaded(default, Ok(page(4, false)));
        assert_eq!(feed.current().unwrap().shelves.len(), 4);
    }

    #[test]
    fn the_end_is_near_only_once_it_really_is() {
        let feed = Feed::default();
        assert!(!feed.near_end(600.0, 5000.0, 0.0));
        assert!(!feed.near_end(600.0, 5000.0, 4000.0));
        assert!(feed.near_end(600.0, 5000.0, 4200.0));
        // Content that fits is all in view.
        assert!(feed.near_end(600.0, 400.0, 0.0));
    }

    #[test]
    fn paging_a_shelf_moves_most_of_a_view_and_stops_at_its_ends() {
        let seen = Viewport {
            offset: 0.0,
            view: 600.0,
            content: 3000.0,
        };
        let after = page_to(Some(seen), true);
        assert!((after - 510.0).abs() < 0.001, "{after}");
        // Back never goes above the start; forward never past the end.
        let back = Viewport {
            offset: 100.0,
            ..seen
        };
        assert_eq!(page_to(Some(back), false), 0.0);
        let forward = Viewport {
            offset: 2300.0,
            ..seen
        };
        assert_eq!(page_to(Some(forward), true), 2400.0);
        // A shelf that fits, or never reported, has nothing to scroll to.
        assert_eq!(page_to(None, true), 0.0);
        assert_eq!(
            page_to(
                Some(Viewport {
                    offset: 0.0,
                    view: 600.0,
                    content: 400.0
                }),
                true
            ),
            0.0
        );
        // A very narrow view still moves a useful amount.
        assert!(
            page_to(
                Some(Viewport {
                    offset: 0.0,
                    view: 100.0,
                    content: 3000.0
                }),
                true
            ) >= 120.0
        );
    }

    #[test]
    fn a_shelf_id_names_one_shelf_of_one_page() {
        assert_eq!(shelf_id(3, 2), "shelf-3-2");
        assert_ne!(shelf_id(3, 2), shelf_id(4, 2));
    }
}
