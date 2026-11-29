//! Artwork as pure state: which pictures are on show, which are being
//! fetched, and which are next. The fetching itself is the app's job; this
//! only decides, so the limit on requests in flight is testable.

use iced::widget::image::Handle;
use std::collections::{HashMap, HashSet};

/// Requests in flight at once. Artwork is small, but a page holds a
/// hundred pictures and they should not arrive as one burst.
pub const IN_FLIGHT: usize = 6;

#[derive(Debug, Clone, PartialEq)]
pub enum Artwork {
    Loading,
    Ready(Handle),
    /// It could not be fetched or read; never asked for again this run.
    Failed,
}

#[derive(Debug, Default)]
pub struct ArtworkCache {
    entries: HashMap<String, Artwork>,
}

impl ArtworkCache {
    /// The picture for a URL, if it has arrived.
    pub fn get(&self, url: Option<&str>) -> Option<&Handle> {
        match self.entries.get(url?)? {
            Artwork::Ready(handle) => Some(handle),
            _ => None,
        }
    }

    fn in_flight(&self) -> usize {
        self.entries
            .values()
            .filter(|artwork| matches!(artwork, Artwork::Loading))
            .count()
    }

    /// The URLs among `wanted` that are not on show, not being fetched and
    /// not given up on: at most [`IN_FLIGHT`] at once in total. The caller
    /// fetches each and reports back through [`ArtworkCache::arrived`].
    pub fn take(&mut self, wanted: impl IntoIterator<Item = String>) -> Vec<String> {
        let mut fresh = Vec::new();
        let mut seen = HashSet::new();
        for url in wanted {
            // The same picture is often on a page many times over.
            if !seen.insert(url.clone()) {
                continue;
            }
            if self.entries.contains_key(&url) {
                continue;
            }
            if self.in_flight() >= IN_FLIGHT {
                break;
            }
            self.entries.insert(url.clone(), Artwork::Loading);
            fresh.push(url);
        }
        fresh
    }

    /// A picture arrived, or did not.
    pub fn arrived(&mut self, url: &str, result: Result<Handle, String>) {
        match result {
            Ok(handle) => self.entries.insert(url.to_string(), Artwork::Ready(handle)),
            Err(e) => {
                eprintln!("[artwork] {} failed: {e}", Self::describe(url));
                self.entries.insert(url.to_string(), Artwork::Failed)
            }
        };
    }

    /// A URL named only by its host, for the log: the path can name a
    /// video.
    fn describe(url: &str) -> String {
        url.strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .unwrap_or("artwork")
            .split('/')
            .next()
            .unwrap_or("artwork")
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle() -> Handle {
        Handle::from_rgba(1, 1, vec![0, 0, 0, 0])
    }

    fn urls(n: usize) -> Vec<String> {
        (0..n)
            .map(|i| format!("https://i.ytimg.com/vi/{i}/hqdefault.jpg"))
            .collect()
    }

    #[test]
    fn no_more_pictures_are_fetched_at_once_than_the_limit() {
        let mut cache = ArtworkCache::default();
        let first = cache.take(urls(20));
        assert_eq!(first.len(), IN_FLIGHT);
        // While those are out, nothing else is taken.
        assert!(cache.take(urls(20)).is_empty());
        // Two come back: exactly two more go out.
        cache.arrived(&first[0], Ok(handle()));
        cache.arrived(&first[1], Ok(handle()));
        let next = cache.take(urls(20));
        assert_eq!(next.len(), 2);
        // The ones still in flight are not asked for again.
        assert!(next.iter().all(|url| !first.contains(url)));
    }

    #[test]
    fn a_picture_on_show_is_returned_and_never_fetched_again() {
        let mut cache = ArtworkCache::default();
        let url = urls(1).pop().unwrap();
        assert!(cache.get(Some(&url)).is_none());
        let asked = cache.take(vec![url.clone()]);
        assert_eq!(asked, vec![url.clone()]);
        cache.arrived(&url, Ok(handle()));
        assert!(cache.get(Some(&url)).is_some());
        assert!(cache.take(vec![url.clone()]).is_empty());
    }

    #[test]
    fn a_picture_that_failed_is_not_asked_for_again() {
        let mut cache = ArtworkCache::default();
        let url = urls(1).pop().unwrap();
        cache.take(vec![url.clone()]);
        cache.arrived(&url, Err("404".into()));
        assert!(cache.get(Some(&url)).is_none());
        assert!(cache.take(vec![url.clone()]).is_empty());
    }

    #[test]
    fn the_same_picture_asked_for_twice_in_one_pass_is_fetched_once() {
        let mut cache = ArtworkCache::default();
        let url = urls(1).pop().unwrap();
        let asked = cache.take(vec![url.clone(), url.clone(), url]);
        assert_eq!(asked.len(), 1);
    }

    #[test]
    fn a_card_without_artwork_has_nothing_to_show() {
        let cache = ArtworkCache::default();
        assert!(cache.get(None).is_none());
        assert!(cache.get(Some("")).is_none());
    }
}
