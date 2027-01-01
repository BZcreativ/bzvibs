//! The browsable pages ytmapi-rs does not type: Home, Explore, the charts,
//! moods, artists, and whatever a shelf's **More** leads to. Raw `browse`
//! answers are read here into an owned model the UI can show as it is.

use crate::browse::{Browse, Continuation};
use crate::{ApiClient, AuthedClient, Track, TrackKind, TrackPage};
use serde_json::Value;
use std::sync::Arc;
use ytmapi_rs::YtMusic;
use ytmapi_rs::auth::AuthToken;

/// Browse id of the Home feed.
pub const HOME: &str = "FEmusic_home";
/// Browse id of the Explore page.
pub const EXPLORE: &str = "FEmusic_explore";

/// Where a link into YouTube Music leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub title: String,
    pub browse_id: String,
    /// Selects a view of the page: a mood, a category.
    pub params: Option<String>,
}

/// What a target leads to, told from its id alone, so a view can be chosen
/// before anything is fetched. YouTube prefixes list and album ids; every
/// other page is a page of shelves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    /// The account's liked videos.
    Liked,
    /// A playlist or mix: a list of tracks.
    Playlist,
    /// An album: a list of tracks that plays at once.
    Album,
    /// Shelves of cards: an artist, a mood, a category.
    Page,
}

impl Target {
    pub fn new(title: impl Into<String>, browse_id: impl Into<String>) -> Self {
        Target {
            title: title.into(),
            browse_id: browse_id.into(),
            params: None,
        }
    }

    pub fn destination(&self) -> Destination {
        let id = self.browse_id.as_str();
        if id == "VLLM" {
            Destination::Liked
        } else if id.starts_with("MPRE") {
            Destination::Album
        } else if id.starts_with("FEmusic") || id.starts_with("UC") || id.starts_with("MPED") {
            Destination::Page
        } else {
            Destination::Playlist
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    Playlist,
    Album,
    Artist,
    Song,
    Video,
    /// A podcast episode: listed, but there is no stream to play.
    Episode,
    /// A labelled tile with a colour: a category or a mood.
    Button,
}

impl CardKind {
    /// Cards that start playing when pressed.
    pub fn is_playable(self) -> bool {
        matches!(self, CardKind::Song | CardKind::Video)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Square,
    Circle,
    /// 16:9, for videos.
    Wide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trend {
    Up,
    Down,
    Same,
}

/// Where a track sits in a chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rank {
    pub position: usize,
    pub trend: Option<Trend>,
}

/// A rank by video, for lists read through ytmapi's own row parser (which
/// leaves the rank column out).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranked {
    pub video_id: String,
    pub rank: Rank,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Leads to another page: a playlist, an album, an artist, a category.
    Browse(Target),
    /// Starts this card playing, with the rest of its shelf after it.
    Play,
    /// Nothing to do (an episode).
    None,
}

/// A card: artwork on top, a title and a line under it.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub kind: CardKind,
    pub title: String,
    pub subtitle: String,
    /// https URL of the artwork, the size this app shows.
    pub artwork: Option<String>,
    pub shape: Shape,
    pub action: Action,
    pub explicit: bool,
    /// The playable track, for songs and videos.
    pub track: Option<Track>,
    pub rank: Option<Rank>,
    /// A mood button's stripe, ARGB.
    pub color: Option<u32>,
    /// For a release: whether YouTube files it as an album, a single or an
    /// EP.
    pub release: Option<String>,
}

impl Card {
    fn new(kind: CardKind, title: String, shape: Shape, action: Action) -> Self {
        Card {
            kind,
            title,
            subtitle: String::new(),
            artwork: None,
            shape,
            action,
            explicit: false,
            track: None,
            rank: None,
            color: None,
            release: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// A row of cards, scrolled sideways.
    Carousel,
    /// Cards laid out in rows, wrapping.
    Grid,
    /// Compact track rows, in columns.
    List,
    /// A block of text: an artist's about.
    Text,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shelf {
    pub title: String,
    /// The line under the title, where the page has one.
    pub subtitle: String,
    /// An avatar beside the title ("Listen again" shows the account's).
    pub avatar: Option<String>,
    /// Where **More** leads.
    pub more: Option<Target>,
    pub layout: Layout,
    pub items: Vec<Card>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    pub title: String,
    pub params: String,
    pub selected: bool,
}

/// What a page hands back for the one after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct More {
    pub token: String,
    /// The click-tracking value that rode along with the token.
    pub click: Option<String>,
}

/// One browse answer, read: the shelves of a page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub shelves: Vec<Shelf>,
    /// The mood strip above the Home feed; empty on other pages.
    pub chips: Vec<Chip>,
    pub more: Option<More>,
}

// ---------- reading a page ----------

pub(crate) fn at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(value, |node, key| node.get(*key))
}

fn text_at(value: &Value, path: &[&str]) -> Option<String> {
    at(value, path).map(runs_text)
}

pub(crate) fn string_at(value: &Value, path: &[&str]) -> Option<String> {
    at(value, path).and_then(Value::as_str).map(str::to_string)
}

/// The text runs of a `{ runs: [{ text }] }` or `{ simpleText }` node.
fn runs(value: &Value) -> Vec<String> {
    if let Some(simple) = value.get("simpleText").and_then(Value::as_str) {
        return vec![simple.to_string()];
    }
    value
        .get("runs")
        .and_then(Value::as_array)
        .map(|runs| {
            runs.iter()
                .filter_map(|run| run.get("text").and_then(Value::as_str))
                .filter(|text| !text.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn runs_text(value: &Value) -> String {
    runs(value).join("")
}

/// Walk the tree and return the first value under `key`.
pub(crate) fn find<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => {
            if let Some(found) = map.get(key) {
                return Some(found);
            }
            map.values().find_map(|child| find(child, key))
        }
        Value::Array(items) => items.iter().find_map(|child| find(child, key)),
        _ => None,
    }
}

/// Whether the string appears anywhere in the tree, as a value.
fn contains(value: &Value, needle: &str) -> bool {
    match value {
        Value::String(text) => text == needle,
        Value::Array(items) => items.iter().any(|child| contains(child, needle)),
        Value::Object(map) => map.values().any(|child| contains(child, needle)),
        _ => false,
    }
}

fn array<'a>(value: &'a Value, path: &[&str]) -> &'a [Value] {
    at(value, path)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The thumbnail nearest to `want` pixels on its long side: the smallest
/// that is not smaller, or the largest there is.
fn artwork(thumbnails: &[Value], want: u32) -> Option<String> {
    let side = |thumb: &Value| {
        thumb
            .get("width")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .max(thumb.get("height").and_then(Value::as_u64).unwrap_or(0)) as u32
    };
    let mut candidates: Vec<(&Value, u32)> = thumbnails
        .iter()
        .filter(|thumb| {
            thumb
                .get("url")
                .and_then(Value::as_str)
                .is_some_and(|u| u.starts_with("https://"))
        })
        .map(|thumb| (thumb, side(thumb)))
        .collect();
    candidates.sort_by_key(|(_, side)| *side);
    candidates
        .iter()
        .find(|(_, side)| *side >= want)
        .or_else(|| candidates.last())
        .and_then(|(thumb, _)| thumb.get("url"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn artwork_at(value: &Value, path: &[&str], want: u32) -> Option<String> {
    artwork(array(value, path), want)
}

/// Side of the artwork a card shows, in device-independent pixels.
const CARD_ART: u32 = 200;
const WIDE_ART: u32 = 320;
const ROW_ART: u32 = 100;

/// A browse endpoint as a link. `title` names the page it leads to.
pub(crate) fn target_of(endpoint: &Value, title: &str) -> Option<Target> {
    let browse = endpoint.get("browseEndpoint")?;
    Some(Target {
        title: title.to_string(),
        browse_id: browse.get("browseId")?.as_str()?.to_string(),
        params: browse
            .get("params")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

/// The browse endpoint inside a navigation endpoint, where a link's page
/// type lives.
fn browse_of(endpoint: &Value) -> &Value {
    endpoint.get("browseEndpoint").unwrap_or(&Value::Null)
}

/// What a browse id leads to, by the page type YouTube names when it names
/// one and by the id's prefix when it does not.
fn kind_of(browse: &Value, browse_id: &str) -> CardKind {
    let page_type = string_at(
        browse,
        &[
            "browseEndpointContextSupportedConfigs",
            "browseEndpointContextMusicConfig",
            "pageType",
        ],
    )
    .unwrap_or_default();
    if page_type.contains("ARTIST") || browse_id.starts_with("UC") {
        CardKind::Artist
    } else if page_type.contains("ALBUM") || browse_id.starts_with("MPRE") {
        CardKind::Album
    } else if page_type.contains("PODCAST") || browse_id.starts_with("MPED") {
        CardKind::Episode
    } else {
        CardKind::Playlist
    }
}

fn trend_of(icon: Option<&str>) -> Option<Trend> {
    match icon {
        Some("ARROW_DROP_UP") => Some(Trend::Up),
        Some("ARROW_DROP_DOWN") => Some(Trend::Down),
        Some("ARROW_CHART_NEUTRAL") => Some(Trend::Same),
        _ => None,
    }
}

/// A card: artwork on top, a title and a line under it.
fn two_row(item: &Value) -> Option<Card> {
    let title = text_at(item, &["title"])?;
    if title.is_empty() {
        return None;
    }
    let mut subtitle = text_at(item, &["subtitle"]).unwrap_or_default();
    let wide = string_at(item, &["aspectRatio"]).is_some_and(|ratio| ratio.contains("16_9"));
    let artwork = artwork_at(
        item,
        &[
            "thumbnailRenderer",
            "musicThumbnailRenderer",
            "thumbnail",
            "thumbnails",
        ],
        if wide { WIDE_ART } else { CARD_ART },
    );
    let endpoint = item.get("navigationEndpoint");
    let mut card = if let Some(watch) = endpoint.and_then(|e| e.get("watchEndpoint")) {
        // A video: pressing it plays it.
        let video_id = watch.get("videoId")?.as_str()?.to_string();
        let song =
            find(item, "musicVideoType").and_then(Value::as_str) == Some("MUSIC_VIDEO_TYPE_ATV");
        let mut card = Card::new(
            if song {
                CardKind::Song
            } else {
                CardKind::Video
            },
            title.clone(),
            if wide { Shape::Wide } else { Shape::Square },
            Action::Play,
        );
        card.track = Some(Track {
            video_id,
            title,
            artist: runs(item.get("subtitle").unwrap_or(&Value::Null))
                .first()
                .cloned()
                .unwrap_or_default(),
            album: None,
            duration: String::new(),
            kind: if song {
                TrackKind::Song
            } else {
                TrackKind::Video
            },
        });
        card
    } else if let Some(target) = endpoint.and_then(|e| target_of(e, &title)) {
        let kind = kind_of(
            browse_of(endpoint.unwrap_or(&Value::Null)),
            &target.browse_id,
        );
        let shape = match kind {
            CardKind::Artist => Shape::Circle,
            _ if wide => Shape::Wide,
            _ => Shape::Square,
        };
        let mut card = Card::new(kind, title, shape, Action::Browse(target));
        if card.kind == CardKind::Episode {
            card.action = Action::None;
        }
        if card.kind == CardKind::Album {
            // The line under a release opens with its type ("Album • Name").
            // The type becomes the card's tag and comes off the line, so
            // it is not said twice.
            let mut words = runs(item.get("subtitle").unwrap_or(&Value::Null));
            let is_type = words
                .first()
                .is_some_and(|word| matches!(word.as_str(), "Album" | "Single" | "EP"));
            if is_type {
                card.release = words.first().cloned();
                words.remove(0);
                // Whatever stood between the type and the rest (" • ").
                if words
                    .first()
                    .is_some_and(|separator| !separator.chars().any(char::is_alphanumeric))
                {
                    words.remove(0);
                }
                subtitle = words.join("");
            }
        }
        card
    } else {
        // Linked only from its title, or not at all (an album heard of only
        // by name): shown, and pressing it does nothing.
        Card::new(CardKind::Album, title, Shape::Square, Action::None)
    };
    card.subtitle = subtitle;
    card.artwork = artwork;
    card.explicit = contains(item, "MUSIC_EXPLICIT_BADGE");
    Some(card)
}

/// A compact track row: a song, a video, or an artist with its rank.
fn row(item: &Value) -> Option<Card> {
    // Rows YouTube has greyed out, and the placeholder for a deleted one,
    // have no stream to play.
    let greyed = string_at(item, &["musicItemRendererDisplayPolicy"])
        .is_some_and(|policy| policy.ends_with("GREY_OUT"));
    let columns = item.get("flexColumns")?.as_array()?;
    let column = |index: usize| {
        columns
            .get(index)
            .and_then(|column| {
                at(
                    column,
                    &["musicResponsiveListItemFlexColumnRenderer", "text"],
                )
            })
            .map(runs)
            .unwrap_or_default()
    };
    let title = column(0).first()?.clone();
    if greyed || title == "Song deleted" {
        return None;
    }
    let artwork = artwork_at(
        item,
        &[
            "thumbnail",
            "musicThumbnailRenderer",
            "thumbnail",
            "thumbnails",
        ],
        ROW_ART,
    );
    let rank = at(
        item,
        &["customIndexColumn", "musicCustomIndexColumnRenderer"],
    )
    .and_then(|index| {
        let position =
            text_at(index, &["text"]).and_then(|text| text.trim().parse::<usize>().ok())?;
        Some(Rank {
            position,
            trend: trend_of(string_at(index, &["icon", "iconType"]).as_deref()),
        })
    });
    let subtitle = column(1);
    let explicit = contains(item, "MUSIC_EXPLICIT_BADGE");
    let mut card = if let Some(video_id) = find(item, "videoId").and_then(Value::as_str) {
        let song =
            find(item, "musicVideoType").and_then(Value::as_str) == Some("MUSIC_VIDEO_TYPE_ATV");
        let duration = text_at(
            item,
            &[
                "fixedColumns",
                "0",
                "musicResponsiveListItemFixedColumnRenderer",
                "text",
            ],
        )
        .unwrap_or_default();
        let mut card = Card::new(
            if song {
                CardKind::Song
            } else {
                CardKind::Video
            },
            title,
            Shape::Square,
            Action::Play,
        );
        card.track = Some(Track {
            video_id: video_id.to_string(),
            title: card.title.clone(),
            artist: subtitle.first().cloned().unwrap_or_default(),
            album: column(2).first().cloned(),
            duration,
            kind: if song {
                TrackKind::Song
            } else {
                TrackKind::Video
            },
        });
        card
    } else {
        let target = item
            .get("navigationEndpoint")
            .and_then(|endpoint| target_of(endpoint, &title))?;
        Card::new(
            kind_of(
                browse_of(item.get("navigationEndpoint").unwrap_or(&Value::Null)),
                &target.browse_id,
            ),
            title,
            Shape::Square,
            Action::Browse(target),
        )
    };
    card.subtitle = subtitle.join("");
    card.artwork = artwork;
    card.rank = rank;
    card.explicit = explicit;
    Some(card)
}

/// A labelled tile with a colour: a category, a mood, one of Explore's four.
fn button(item: &Value) -> Option<Card> {
    let text = text_at(item, &["buttonText"])?;
    let target = target_of(item.get("clickCommand")?, &text)?;
    let mut card = Card::new(
        CardKind::Button,
        text,
        Shape::Square,
        Action::Browse(target),
    );
    card.color = at(item, &["solid", "leftStripeColor"])
        .and_then(Value::as_u64)
        .map(|color| color as u32);
    Some(card)
}

fn item_card(item: &Value) -> Option<Card> {
    let (kind, body) = item.as_object()?.into_iter().next()?;
    match kind.as_str() {
        "musicTwoRowItemRenderer" => two_row(body),
        "musicResponsiveListItemRenderer" => row(body),
        "musicNavigationButtonRenderer" => button(body),
        "musicMultiRowListItemRenderer" => {
            let mut card = Card::new(
                CardKind::Episode,
                text_at(body, &["title"])?,
                Shape::Wide,
                Action::None,
            );
            card.subtitle = runs(body.get("subtitle").unwrap_or(&Value::Null)).join(" ");
            card.artwork = artwork_at(
                body,
                &[
                    "thumbnail",
                    "musicThumbnailRenderer",
                    "thumbnail",
                    "thumbnails",
                ],
                WIDE_ART,
            );
            Some(card)
        }
        _ => None,
    }
}

fn target_of_button(header: &Value, title: &str) -> Option<Target> {
    target_of(
        at(
            header,
            &["moreContentButton", "buttonRenderer", "navigationEndpoint"],
        )?,
        title,
    )
}

fn shelf(entry: &Value) -> Option<Shelf> {
    let (kind, body) = entry.as_object()?.into_iter().next()?;
    match kind.as_str() {
        "musicCarouselShelfRenderer" => {
            let header = at(body, &["header", "musicCarouselShelfBasicHeaderRenderer"]);
            let title = header
                .and_then(|h| text_at(h, &["title"]))
                .unwrap_or_default();
            let items: Vec<Card> = array(body, &["contents"])
                .iter()
                .filter_map(item_card)
                .collect();
            if items.is_empty() {
                return None;
            }
            // A shelf of nothing but tiles (moods) wraps instead of
            // scrolling: there can be fifty of them.
            let layout = if items.iter().all(|card| card.kind == CardKind::Button) {
                Layout::Grid
            } else {
                Layout::Carousel
            };
            Some(Shelf {
                subtitle: header
                    .and_then(|h| text_at(h, &["strapline"]))
                    .unwrap_or_default(),
                avatar: header.and_then(|h| {
                    artwork_at(
                        h,
                        &[
                            "thumbnail",
                            "musicThumbnailRenderer",
                            "thumbnail",
                            "thumbnails",
                        ],
                        ROW_ART,
                    )
                }),
                more: header
                    .and_then(|h| target_of_button(h, &title))
                    .or_else(|| {
                        header
                            .and_then(|h| at(h, &["title", "runs", "0", "navigationEndpoint"]))
                            .and_then(|endpoint| target_of(endpoint, &title))
                    }),
                title,
                layout,
                items,
            })
        }
        "gridRenderer" => {
            let items: Vec<Card> = array(body, &["items"])
                .iter()
                .filter_map(item_card)
                .collect();
            (!items.is_empty()).then_some(Shelf {
                title: String::new(),
                subtitle: String::new(),
                avatar: None,
                more: None,
                layout: Layout::Grid,
                items,
            })
        }
        "musicShelfRenderer" => {
            // Track rows sit under `contents` or, on the charts, `content`.
            let items: Vec<Card> = array(body, &["contents"])
                .iter()
                .chain(array(body, &["content"]))
                .filter_map(item_card)
                .collect();
            if items.is_empty() {
                return None;
            }
            let title = text_at(body, &["title"]).unwrap_or_default();
            Some(Shelf {
                subtitle: String::new(),
                avatar: None,
                more: target_of_button(body, &title).or_else(|| {
                    at(body, &["bottomEndpoint"]).and_then(|endpoint| target_of(endpoint, &title))
                }),
                title,
                layout: Layout::List,
                items,
            })
        }
        "musicDescriptionShelfRenderer" => {
            let text = text_at(body, &["description"])?;
            Some(Shelf {
                title: text_at(body, &["header"]).unwrap_or_default(),
                subtitle: String::new(),
                avatar: None,
                more: None,
                layout: Layout::Text,
                // The one "card" carries the text itself.
                items: vec![Card::new(
                    CardKind::Button,
                    text,
                    Shape::Square,
                    Action::None,
                )],
            })
        }
        _ => None,
    }
}

fn chip(item: &Value) -> Option<Chip> {
    let title = text_at(item, &["text"])?;
    Some(Chip {
        params: string_at(item, &["navigationEndpoint", "browseEndpoint", "params"])?,
        selected: item
            .get("isSelected")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        title,
    })
}

fn more_of(value: &Value) -> Option<More> {
    let next = value.get("nextContinuationData")?;
    Some(More {
        token: next.get("continuation")?.as_str()?.to_string(),
        click: next
            .get("clickTrackingParams")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

/// Read the first page of a feed: its shelves, the mood strip above the
/// Home feed, and what it hands back for the next page.
pub fn read_page(json: &Value) -> Page {
    let list = find(json, "sectionListRenderer");
    Page {
        shelves: list
            .map(|list| {
                array(list, &["contents"])
                    .iter()
                    .filter_map(shelf)
                    .collect()
            })
            .unwrap_or_default(),
        chips: list
            .and_then(|list| at(list, &["header", "chipCloudRenderer", "chips"]))
            .map(|chips| {
                chips
                    .as_array()
                    .map(|chips| {
                        chips
                            .iter()
                            .filter_map(|item| item.get("chipCloudChipRenderer").and_then(chip))
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .unwrap_or_default(),
        more: list
            .and_then(|list| array(list, &["continuations"]).first())
            .and_then(more_of),
    }
}

/// Read the page after the first. A token that has expired answers with
/// nothing to show, which is the end of the feed rather than an error.
pub fn read_continuation(json: &Value) -> Page {
    let continued = at(json, &["continuationContents", "sectionListContinuation"]);
    Page {
        shelves: continued
            .map(|continued| {
                array(continued, &["contents"])
                    .iter()
                    .filter_map(shelf)
                    .collect()
            })
            .unwrap_or_default(),
        chips: Vec::new(),
        more: continued
            .and_then(|continued| array(continued, &["continuations"]).first())
            .and_then(more_of),
    }
}

/// The ranks of the rows in a list page, by video, for lists read through
/// ytmapi's own row parser.
pub fn ranks(json: &Value) -> Vec<Ranked> {
    fn walk(value: &Value, out: &mut Vec<Ranked>) {
        match value {
            Value::Object(map) => {
                if let Some(body) = map.get("musicResponsiveListItemRenderer") {
                    let rank = at(
                        body,
                        &["customIndexColumn", "musicCustomIndexColumnRenderer"],
                    )
                    .and_then(|index| {
                        let position = text_at(index, &["text"])
                            .and_then(|text| text.trim().parse::<usize>().ok())?;
                        Some(Rank {
                            position,
                            trend: trend_of(string_at(index, &["icon", "iconType"]).as_deref()),
                        })
                    });
                    if let (Some(rank), Some(video_id)) =
                        (rank, find(body, "videoId").and_then(Value::as_str))
                    {
                        out.push(Ranked {
                            video_id: video_id.to_string(),
                            rank,
                        });
                    }
                }
                map.values().for_each(|child| walk(child, out));
            }
            Value::Array(items) => items.iter().for_each(|child| walk(child, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(json, &mut out);
    out
}

// ---------- fetching pages ----------

async fn feed_of<T: AuthToken>(
    yt: &YtMusic<T>,
    target: &Target,
    more: Option<&More>,
) -> Result<Page, String> {
    let json = crate::browse::browse_of(
        yt,
        Browse {
            browse_id: &target.browse_id,
            params: target.params.as_deref(),
            continuation: more.map(|more| Continuation {
                token: &more.token,
                click: more.click.as_deref(),
            }),
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(match more {
        None => read_page(&json),
        Some(_) => read_continuation(&json),
    })
}

async fn list_of<T: AuthToken>(
    yt: &YtMusic<T>,
    browse_id: &str,
    token: Option<&str>,
) -> Result<TrackPage, String> {
    crate::library::playlist_page_in(yt, browse_id, token)
        .await
        .map_err(|e| e.to_string())
}

/// An album: the tracks of its page, which are listed as a shelf of rows.
async fn album_of<T: AuthToken>(yt: &YtMusic<T>, browse_id: &str) -> Result<TrackPage, String> {
    let json = crate::browse::browse_of(
        yt,
        Browse {
            browse_id,
            params: None,
            continuation: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    let shelves = read_page(&json);
    let mut page = TrackPage::default();
    for shelf in shelves
        .shelves
        .iter()
        .filter(|shelf| shelf.layout == Layout::List)
    {
        for card in &shelf.items {
            let Some(track) = &card.track else { continue };
            if let Some(rank) = card.rank {
                page.ranks.push(Ranked {
                    video_id: track.video_id.clone(),
                    rank,
                });
            }
            page.tracks.push(track.clone());
        }
    }
    if page.tracks.is_empty() {
        // An album laid out as a playlist page.
        return list_of(yt, browse_id, None).await;
    }
    Ok(page)
}

impl ApiClient {
    /// A page of a feed: the first, or the one after `more`.
    pub async fn feed(&self, target: &Target, more: Option<&More>) -> Result<Page, String> {
        feed_of(&self.ytm, target, more).await
    }

    /// One page of a playlist's or mix's tracks.
    pub async fn list(&self, browse_id: &str, token: Option<&str>) -> Result<TrackPage, String> {
        list_of(&self.ytm, browse_id, token).await
    }

    /// An album's tracks.
    pub async fn album(&self, browse_id: &str) -> Result<TrackPage, String> {
        album_of(&self.ytm, browse_id).await
    }
}

impl AuthedClient {
    /// A page of a feed: the first, or the one after `more`.
    pub async fn feed(&self, target: &Target, more: Option<&More>) -> Result<Page, String> {
        match self {
            AuthedClient::Browser(c) => feed_of(c, target, more).await,
            AuthedClient::OAuth(c) => feed_of(c, target, more).await,
        }
    }

    /// One page of a playlist's or mix's tracks.
    pub async fn list(&self, browse_id: &str, token: Option<&str>) -> Result<TrackPage, String> {
        match self {
            AuthedClient::Browser(c) => list_of(c, browse_id, token).await,
            AuthedClient::OAuth(c) => list_of(c, browse_id, token).await,
        }
    }

    /// An album's tracks.
    pub async fn album(&self, browse_id: &str) -> Result<TrackPage, String> {
        match self {
            AuthedClient::Browser(c) => album_of(c, browse_id).await,
            AuthedClient::OAuth(c) => album_of(c, browse_id).await,
        }
    }
}

/// Whichever client can read pages: the signed-in one when there is one
/// (Home is personalised), otherwise the anonymous one.
#[derive(Clone)]
pub enum Reader {
    Anonymous(Arc<ApiClient>),
    Account(Arc<AuthedClient>),
}

impl Reader {
    /// The client to read pages with, signed in if possible.
    pub fn pick(
        anonymous: Option<Arc<ApiClient>>,
        account: Option<Arc<AuthedClient>>,
    ) -> Option<Reader> {
        account
            .map(Reader::Account)
            .or_else(|| anonymous.map(Reader::Anonymous))
    }

    pub async fn feed(&self, target: &Target, more: Option<&More>) -> Result<Page, String> {
        match self {
            Reader::Anonymous(c) => c.feed(target, more).await,
            Reader::Account(c) => c.feed(target, more).await,
        }
    }

    pub async fn list(&self, browse_id: &str, token: Option<&str>) -> Result<TrackPage, String> {
        match self {
            Reader::Anonymous(c) => c.list(browse_id, token).await,
            Reader::Account(c) => c.list(browse_id, token).await,
        }
    }

    pub async fn album(&self, browse_id: &str) -> Result<TrackPage, String> {
        match self {
            Reader::Anonymous(c) => c.album(browse_id).await,
            Reader::Account(c) => c.album(browse_id).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Page fixtures were captured from live responses on 2026-11-28, cut
    // down to a few real items each, and scrubbed: every title, name and
    // token is synthetic, ids keep only the prefix that says what they are.
    // The structure is real, and the structure is what the reader reads.
    const HOME: &str = include_str!("../tests/fixtures/home.json");
    const HOME_MORE: &str = include_str!("../tests/fixtures/home_more.json");
    const EXPLORE: &str = include_str!("../tests/fixtures/explore.json");
    const CHARTS: &str = include_str!("../tests/fixtures/charts.json");
    const ARTIST: &str = include_str!("../tests/fixtures/artist.json");
    const CHART_ROWS: &str = include_str!("../tests/fixtures/chart_rows.json");

    fn json(text: &str) -> Value {
        serde_json::from_str(text).expect("fixture is json")
    }

    fn kinds(cards: &[Card]) -> Vec<CardKind> {
        let mut seen = Vec::new();
        for card in cards {
            if !seen.contains(&card.kind) {
                seen.push(card.kind);
            }
        }
        seen
    }

    fn assert_cards_read_sensibly(cards: &[Card]) {
        for card in cards {
            if let Some(artwork) = &card.artwork {
                assert!(artwork.starts_with("https://"), "{:?}", card.kind);
            }
            match &card.action {
                Action::Play => {
                    assert!(card.kind.is_playable(), "{:?}", card.kind);
                    assert!(card.track.is_some(), "{}", card.title);
                }
                Action::Browse(target) => {
                    assert!(!target.browse_id.is_empty());
                    assert!(!target.title.is_empty());
                    match card.kind {
                        CardKind::Playlist => {
                            assert_eq!(target.destination(), Destination::Playlist)
                        }
                        CardKind::Album => assert_eq!(target.destination(), Destination::Album),
                        CardKind::Artist | CardKind::Button => {
                            assert_eq!(target.destination(), Destination::Page)
                        }
                        other => panic!("{other:?} should not lead anywhere"),
                    }
                }
                Action::None => {}
            }
        }
    }

    #[test]
    fn home_reads_its_mood_strip_its_shelves_and_the_next_page() {
        let page = read_page(&json(HOME));
        assert_eq!(page.chips.len(), 3);
        for chip in &page.chips {
            assert!(!chip.title.is_empty());
            assert!(!chip.params.is_empty());
            assert!(!chip.selected);
        }
        assert_eq!(page.shelves.len(), 2);
        let listen_again = &page.shelves[0];
        assert_eq!(listen_again.layout, Layout::Carousel);
        // "Listen again" names the account beside its title, and offers more.
        assert!(listen_again.avatar.is_some());
        assert!(!listen_again.subtitle.is_empty());
        assert_eq!(
            listen_again.more.as_ref().map(|more| more.title.as_str()),
            Some(listen_again.title.as_str())
        );
        assert_cards_read_sensibly(&listen_again.items);
        // The feed continues.
        let more = page.more.expect("Home hands back a continuation");
        assert!(!more.token.is_empty());
    }

    #[test]
    fn a_card_is_classified_by_the_link_it_leads_to() {
        let page = read_page(&json(HOME));
        let cards: Vec<Card> = page
            .shelves
            .iter()
            .flat_map(|shelf| shelf.items.clone())
            .collect();
        let found = kinds(&cards);
        for kind in [CardKind::Playlist, CardKind::Album, CardKind::Video] {
            assert!(
                found.contains(&kind),
                "no {kind:?} card on the Home fixture"
            );
        }
        for card in &cards {
            match card.kind {
                // Round for an artist, wide for a video, square for the rest.
                CardKind::Artist => assert_eq!(card.shape, Shape::Circle),
                CardKind::Video => assert_eq!(card.shape, Shape::Wide),
                _ => assert_eq!(card.shape, Shape::Square),
            }
            if card.kind == CardKind::Album {
                // An album says whether it is an album, a single or an EP,
                // or nothing when YouTube did not say.
                assert!(matches!(
                    card.release.as_deref(),
                    None | Some("Album") | Some("Single") | Some("EP")
                ));
            }
        }
        assert_cards_read_sensibly(&cards);
    }

    #[test]
    fn the_page_after_the_first_adds_shelves_and_a_spent_token_ends_the_feed() {
        let next = read_continuation(&json(HOME_MORE));
        assert!(!next.shelves.is_empty());
        assert!(next.chips.is_empty());
        assert!(next.more.is_some());
        for shelf in &next.shelves {
            assert_cards_read_sensibly(&shelf.items);
        }
        // A continuation token that has expired answers with an empty shell
        // of the page, which is the end of the feed, not an error.
        let spent = r#"{"contents":{"singleColumnBrowseResultsRenderer":{"tabs":[{"tabRenderer":{
            "endpoint":{"browseEndpoint":{"browseId":"FEmusic_home"}},"selected":true}}]}}}"#;
        assert_eq!(read_continuation(&json(spent)), Page::default());
        assert_eq!(read_continuation(&json("{}")), Page::default());
    }

    #[test]
    fn explore_opens_with_four_tiles_then_carousels_and_a_ranked_list() {
        let page = read_page(&json(EXPLORE));
        let tiles = &page.shelves[0];
        assert_eq!(tiles.layout, Layout::Grid);
        assert_eq!(tiles.items.len(), 4);
        assert!(tiles.items.iter().all(|card| card.kind == CardKind::Button));
        assert_cards_read_sensibly(&tiles.items);

        let songs = page
            .shelves
            .iter()
            .find(|shelf| {
                shelf
                    .items
                    .iter()
                    .any(|card| card.kind == CardKind::Song && card.rank.is_some())
            })
            .expect("a ranked song shelf");
        assert_eq!(songs.layout, Layout::Carousel);
        assert!(songs.more.is_some());
        let first = songs.items.iter().find(|card| card.rank.is_some()).unwrap();
        assert_eq!(first.rank.unwrap().position, 1);
        assert!(
            first.rank.unwrap().trend.is_some(),
            "each song says which way it moved"
        );

        let releases = page
            .shelves
            .iter()
            .find(|shelf| shelf.items.iter().all(|card| card.kind == CardKind::Album))
            .expect("a shelf of new releases");
        assert!(releases.more.is_some());
        assert!(releases.items.iter().all(|card| card.artwork.is_some()));

        // Moods are coloured tiles.
        let moods = page
            .shelves
            .iter()
            .find(|shelf| {
                shelf.layout == Layout::Grid && shelf.items.iter().all(|card| card.color.is_some())
            })
            .expect("a grid of coloured tiles");
        assert!(moods.items.len() >= 4);
        // Nothing to page: Explore comes in one answer.
        assert!(page.more.is_none());
    }

    #[test]
    fn the_charts_page_leads_to_ranked_lists_and_ranks_its_artists() {
        let page = read_page(&json(CHARTS));
        assert_eq!(page.shelves.len(), 3);
        for shelf in &page.shelves[..2] {
            assert!(
                shelf
                    .items
                    .iter()
                    .all(|card| card.kind == CardKind::Playlist)
            );
            assert_cards_read_sensibly(&shelf.items);
        }
        let artists = &page.shelves[2];
        assert!(
            artists
                .items
                .iter()
                .all(|card| card.kind == CardKind::Artist)
        );
        let positions: Vec<usize> = artists
            .items
            .iter()
            .filter_map(|card| card.rank.map(|rank| rank.position))
            .collect();
        assert_eq!(positions, (1..=positions.len()).collect::<Vec<_>>());
        assert!(
            artists
                .items
                .iter()
                .all(|card| card.rank.unwrap().trend.is_some())
        );
    }

    #[test]
    fn an_artist_page_starts_with_their_tracks() {
        let page = read_page(&json(ARTIST));
        let tracks = &page.shelves[0];
        assert_eq!(tracks.layout, Layout::List);
        assert!(!tracks.items.is_empty());
        assert!(tracks.items.iter().all(|card| {
            card.kind.is_playable() && card.action == Action::Play && card.track.is_some()
        }));
        assert!(
            page.shelves
                .iter()
                .any(|shelf| shelf.layout == Layout::Text)
        );
    }

    #[test]
    fn chart_rows_carry_their_rank_and_their_movement() {
        let ranks = ranks(&json(CHART_ROWS));
        let positions: Vec<usize> = ranks.iter().map(|ranked| ranked.rank.position).collect();
        assert_eq!(positions, vec![1, 2, 3, 4]);
        assert!(
            ranks
                .iter()
                .all(|ranked| { !ranked.video_id.is_empty() && ranked.rank.trend.is_some() })
        );
    }

    #[test]
    fn a_link_is_classified_by_its_id() {
        for (id, want) in [
            ("VLLM", Destination::Liked),
            ("MPREb_x", Destination::Album),
            ("VLPL_x", Destination::Playlist),
            ("VLRDCLAK_x", Destination::Playlist),
            ("RDAMVM_x", Destination::Playlist),
            ("OLAK5uy_x", Destination::Playlist),
            ("UC_x", Destination::Page),
            ("MPED_x", Destination::Page),
            ("FEmusic_charts", Destination::Page),
        ] {
            assert_eq!(Target::new("t", id).destination(), want, "{id}");
        }
    }

    #[test]
    fn a_release_card_says_its_type_and_whether_it_is_explicit() {
        // Regression: the page type lives on the browse endpoint inside the
        // navigation endpoint, not on the navigation endpoint itself. Read
        // from the wrong one, every release came out a playlist.
        let card = json(
            r#"{"musicTwoRowItemRenderer":{
                "title":{"runs":[{"text":"Release"}]},
                "subtitle":{"runs":[{"text":"Single"},{"text":" • "},{"text":"Someone"}]},
                "aspectRatio":"MUSIC_TWO_ROW_ITEM_THUMBNAIL_ASPECT_RATIO_SQUARE",
                "navigationEndpoint":{"browseEndpoint":{
                    "browseEndpointContextSupportedConfigs":{"browseEndpointContextMusicConfig":{
                        "pageType":"MUSIC_PAGE_TYPE_ALBUM"}},
                    "browseId":"MPREb_release"}},
                "subtitleBadges":[{"musicInlineBadgeRenderer":{
                    "icon":{"iconType":"MUSIC_EXPLICIT_BADGE"}}}]}}"#,
        );
        let card = two_row(&card["musicTwoRowItemRenderer"]).unwrap();
        assert_eq!(card.kind, CardKind::Album);
        assert_eq!(card.release.as_deref(), Some("Single"));
        assert!(card.explicit);
        // The type is the card's tag, and comes off the line under it.
        assert_eq!(card.subtitle, "Someone");
    }

    #[test]
    fn a_release_whose_line_has_no_type_keeps_it_whole() {
        let card = json(
            r#"{"musicTwoRowItemRenderer":{"title":{"runs":[{"text":"Older"}]},
                "subtitle":{"runs":[{"text":"Someone"},{"text":" • "},{"text":"2019"}]},
                "navigationEndpoint":{"browseEndpoint":{"browseId":"MPREb_older"}}}}"#,
        );
        let card = two_row(&card["musicTwoRowItemRenderer"]).unwrap();
        assert_eq!(card.kind, CardKind::Album);
        assert_eq!(card.release, None);
        assert_eq!(card.subtitle, "Someone • 2019");
    }

    #[test]
    fn an_artist_card_is_round_and_leads_to_their_page() {
        let card = json(
            r#"{"musicTwoRowItemRenderer":{"title":{"runs":[{"text":"Name"}]},
                "subtitle":{"runs":[{"text":"1.2M subscribers"}]},
                "navigationEndpoint":{"browseEndpoint":{
                    "browseEndpointContextSupportedConfigs":{"browseEndpointContextMusicConfig":{
                        "pageType":"MUSIC_PAGE_TYPE_ARTIST"}},
                    "browseId":"UCartist"}}}}"#,
        );
        let card = two_row(&card["musicTwoRowItemRenderer"]).unwrap();
        assert_eq!(card.kind, CardKind::Artist);
        assert_eq!(card.shape, Shape::Circle);
        assert_eq!(card.subtitle, "1.2M subscribers");
        match &card.action {
            Action::Browse(target) => assert_eq!(target.destination(), Destination::Page),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_podcast_show_is_an_episode_however_its_id_begins() {
        let card = json(
            r#"{"musicTwoRowItemRenderer":{"title":{"runs":[{"text":"Show"}]},
                "navigationEndpoint":{"browseEndpoint":{
                    "browseEndpointContextSupportedConfigs":{"browseEndpointContextMusicConfig":{
                        "pageType":"MUSIC_PAGE_TYPE_PODCAST_SHOW_DETAIL_PAGE"}},
                    "browseId":"MPSP_show"}}}}"#,
        );
        let card = two_row(&card["musicTwoRowItemRenderer"]).unwrap();
        assert_eq!(card.kind, CardKind::Episode);
        assert_eq!(card.action, Action::None);
    }

    #[test]
    fn a_video_card_plays_and_takes_its_shelf_with_it() {
        let card = json(
            r#"{"musicTwoRowItemRenderer":{
                "title":{"runs":[{"text":"A video"}]},
                "subtitle":{"runs":[{"text":"Channel"}]},
                "aspectRatio":"MUSIC_TWO_ROW_ITEM_THUMBNAIL_ASPECT_RATIO_RECTANGLE_16_9",
                "thumbnailRenderer":{"musicThumbnailRenderer":{"thumbnail":{"thumbnails":[
                    {"height":360,"width":640,"url":"https://i.ytimg.com/vi/a/hqdefault.jpg"},
                    {"height":720,"width":1280,"url":"https://i.ytimg.com/vi/a/hq720.jpg"}]}}},
                "navigationEndpoint":{"watchEndpoint":{"videoId":"aaaaaaaaaaa"}},
                "overlay":{"musicItemThumbnailOverlayRenderer":{"content":{"musicPlayButtonRenderer":{
                    "playNavigationEndpoint":{"watchEndpoint":{
                        "watchEndpointMusicSupportedConfigs":{"watchEndpointMusicConfig":{
                            "musicVideoType":"MUSIC_VIDEO_TYPE_UGC"}}}}}}}}}}"#,
        );
        let card = two_row(&card["musicTwoRowItemRenderer"]).unwrap();
        assert_eq!(card.kind, CardKind::Video);
        assert_eq!(card.shape, Shape::Wide);
        assert_eq!(card.action, Action::Play);
        let track = card.track.unwrap();
        assert_eq!(track.video_id, "aaaaaaaaaaa");
        assert_eq!(track.artist, "Channel");
        // The artwork nearest the size a wide card shows, not the largest.
        assert_eq!(
            card.artwork.as_deref(),
            Some("https://i.ytimg.com/vi/a/hqdefault.jpg")
        );
    }

    #[test]
    fn a_greyed_out_row_has_no_stream_and_is_left_out() {
        let mut item = json(
            r#"{"flexColumns":[{"musicResponsiveListItemFlexColumnRenderer":{
                "text":{"runs":[{"text":"Gone"}]}}}],
                "musicItemRendererDisplayPolicy":"MUSIC_ITEM_RENDERER_DISPLAY_POLICY_GREY_OUT"}"#,
        );
        assert!(row(&item).is_none());
        item.as_object_mut()
            .unwrap()
            .remove("musicItemRendererDisplayPolicy");
        // Untimed, unlinked and unplayable: still nothing to show for it.
        assert!(row(&item).is_none());
    }

    #[test]
    fn an_expired_or_empty_answer_reads_as_no_shelves() {
        assert_eq!(read_page(&json("{}")), Page::default());
        assert_eq!(read_page(&json(r#"{"contents":{}}"#)), Page::default());
    }
}
