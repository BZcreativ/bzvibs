//! The application shell: navigation, panels, playback bar, and the wiring
//! to search and playback (PR-7).

pub mod artwork;
pub mod checkpoint;
pub mod eq_faders;
pub mod feed_model;
pub mod feed_view;
pub mod fonts;
pub mod icons;
pub mod likes;
pub mod list;
pub mod lyrics_sync;
pub mod lyrics_view;
pub mod menu;
pub mod shortcuts;
pub mod state;
pub mod theme;
pub mod video;
pub mod view;
pub mod visualizer;

pub use artwork::ArtworkCache;
pub use checkpoint::{Checkpoint, Playback, Signature, position_step};
pub use feed_model::{
    EXPLORE_FRESH_FOR_SECS, Feed, FeedPage, Viewport, Viewports, page_to, shelf_id,
};
pub use likes::LikeSync;
pub use list::{ListKind, PageRequest, TrackList};
pub use lyrics_sync::{LyricScroll, PAD as LYRICS_PAD, ROW_HEIGHT as LYRIC_ROW_HEIGHT};
pub use state::{RightTab, Section, Transport, TransportEvent, transport_step};

use crate::feed_view::FEED_SCROLLER;
use crate::lyrics_view::LYRICS_SCROLLER;
use iced::widget::scrollable::AbsoluteOffset;
use iced::{Element, Task};
use rt_api::feed::Action;
use rt_api::{ApiClient, Destination, More, Page, PlaylistBrief, Reader, Target, Track, TrackPage};
use rt_config::session::{QueueSource, Repeat as SavedRepeat, Session};
use rt_config::ui_prefs::{EqPrefs, UiPrefs};
use rt_player::{Cmd, Notice, PlayerHandle, RestoredQueue, Status};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest side a picture is kept at, in pixels: a card is half that,
/// so it stays sharp on a high-density screen and a page of a hundred
/// pictures stays small in memory.
const ARTWORK_SIDE: u32 = 256;

/// The first page of a stage's feed: (title, browse id).
fn feed_root(section: Section) -> Option<(&'static str, &'static str)> {
    match section {
        Section::Home => Some(feed_model::HOME_ROOT),
        Section::Explore => Some(feed_model::EXPLORE_ROOT),
        _ => None,
    }
}

/// Fetch a picture and read it into pixels.
async fn load_artwork(
    url: String,
) -> (
    String,
    std::result::Result<iced::widget::image::Handle, String>,
) {
    let loaded = async {
        let bytes = rt_api::http::get_bytes(&url)
            .await
            .map_err(|e| e.to_string())?;
        decode_artwork(&bytes)
    }
    .await;
    (url, loaded)
}

fn decode_artwork(bytes: &[u8]) -> std::result::Result<iced::widget::image::Handle, String> {
    let picture = image::load_from_memory(bytes)
        .map_err(|e| e.to_string())?
        .to_rgba8();
    let (width, height) = (picture.width(), picture.height());
    let picture = if width.max(height) > ARTWORK_SIDE {
        let scale = f64::from(ARTWORK_SIDE) / f64::from(width.max(height));
        let fit = |side: u32| (f64::from(side) * scale).round().max(1.0) as u32;
        image::imageops::resize(
            &picture,
            fit(width),
            fit(height),
            image::imageops::FilterType::Triangle,
        )
    } else {
        picture
    };
    Ok(iced::widget::image::Handle::from_rgba(
        picture.width(),
        picture.height(),
        picture.into_raw(),
    ))
}

/// Sign in with whichever credential is stored: the browser cookie (the
/// primary path) before the OAuth token.
async fn restore_sign_in()
-> std::result::Result<(Arc<rt_api::AuthedClient>, Vec<PlaylistBrief>), String> {
    let client = if let Some(cookie) = rt_api::load_browser_cookie() {
        rt_api::AuthedClient::from_browser_cookie(&cookie).await?
    } else {
        let token = rt_api::load_token()
            .map_err(|e| format!("credential store: {e}"))?
            .ok_or("no stored sign-in")?;
        rt_api::AuthedClient::new(token).map_err(|e| e.to_string())?
    };
    let playlists = client.playlists().await.map_err(|e| e.to_string())?;
    Ok((Arc::new(client), playlists))
}

/// Re-exported so the binary crate needs no direct iced dependency.
pub use iced::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeat {
    Off,
    All,
    One,
}

impl Repeat {
    pub fn next(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }

    fn to_player(self) -> rt_player::RepeatMode {
        match self {
            Repeat::Off => rt_player::RepeatMode::Off,
            Repeat::All => rt_player::RepeatMode::All,
            Repeat::One => rt_player::RepeatMode::One,
        }
    }

    fn saved(self) -> SavedRepeat {
        match self {
            Repeat::Off => SavedRepeat::Off,
            Repeat::All => SavedRepeat::All,
            Repeat::One => SavedRepeat::One,
        }
    }
}

impl From<SavedRepeat> for Repeat {
    fn from(repeat: SavedRepeat) -> Self {
        match repeat {
            SavedRepeat::Off => Repeat::Off,
            SavedRepeat::All => Repeat::All,
            SavedRepeat::One => Repeat::One,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Message {
    NavSelected(Section),
    TabSelected(RightTab),
    SearchQueryChanged(String),
    SearchSubmitted,
    /// Results of the search started on `generation` of the list.
    SearchDone(u64, std::result::Result<Vec<Track>, String>),
    TrackClicked(usize),
    PlaylistClicked(String),
    /// Open the account's liked videos.
    LikedClicked,
    /// A page of the signed-in list arrived, tagged with the generation of
    /// the list it was asked for.
    ListPageLoaded(u64, std::result::Result<TrackPage, String>),
    /// The first page of likes, fetched once at sign-in to prime the hearts.
    LikedSeedLoaded(std::result::Result<TrackPage, String>),
    LoadMorePressed,
    /// The list scrolled: how far down, and how tall the view and its
    /// content are.
    ListScrolled {
        offset_y: f32,
        viewport: f32,
        content: f32,
    },
    /// On the liked list: songs only (true) or songs and videos.
    LikedSongsOnlyToggled(bool),
    /// Flip the like of a row of the list, or of the current track when
    /// `None`.
    LikeToggled(Option<usize>),
    /// YouTube answered a like tap: the video, the tap, the outcome.
    LikeSaved(String, u64, std::result::Result<(), String>),
    /// The session file was written.
    SessionSaved(std::result::Result<(), String>),
    /// The window was asked to close. It closes once the session is saved.
    CloseRequested(iced::window::Id),
    // ---- Home and Explore feeds ----
    /// The first shelves of a page arrived: which stage, which page.
    FeedLoaded(Section, u64, std::result::Result<Page, String>),
    /// The shelves after those.
    FeedMoreLoaded(Section, u64, std::result::Result<Page, String>),
    /// The stage's scroller moved: how far down, and how tall the view and
    /// its content are.
    FeedScrolled {
        offset: f32,
        view: f32,
        content: f32,
    },
    /// A mood chip on the Home strip.
    MoodChosen(usize),
    /// A shelf's `<` or `>`.
    ShelfPaged {
        shelf: String,
        forward: bool,
    },
    /// A shelf's scroller said where it is.
    ShelfScrolled {
        shelf: String,
        viewport: Viewport,
    },
    /// A card of a shelf was pressed: page, shelf, card.
    CardPressed(u64, usize, usize),
    /// A shelf's **More**: page, shelf.
    MorePressed(u64, usize),
    FeedBack,
    FeedRetry,
    /// An album's tracks arrived: the stage that asked, the album, the tracks.
    AlbumLoaded(Section, Target, std::result::Result<TrackPage, String>),
    ArtworkArrived(
        String,
        std::result::Result<iced::widget::image::Handle, String>,
    ),
    // ---- lyrics ----
    LyricsFound(String, Option<rt_api::Lyrics>),
    /// The lyric pane said where it is.
    LyricsScrolled {
        offset: f32,
        view: f32,
    },
    /// Bring the sung line back to the middle after reading ahead.
    LyricsResync,
    /// Jump to a line of the lyrics.
    LyricsLinePressed(usize),
    /// Move the timing of this track's lyrics, in milliseconds.
    LyricsNudged(i64),
    AuthStartPressed,
    AuthSessionArrived(std::result::Result<Arc<rt_api::SignInSession>, String>),
    AuthCompleted(std::result::Result<(Arc<rt_api::AuthedClient>, Vec<PlaylistBrief>), String>),
    AuthDisconnectPressed,
    /// Try the stored sign-in again.
    AuthRetryPressed,
    /// The stored sign-in was used, or could not be.
    SignInRestored(std::result::Result<(Arc<rt_api::AuthedClient>, Vec<PlaylistBrief>), String>),
    /// The account's playlists, read again after one was created.
    PlaylistsRefreshed(std::result::Result<Vec<PlaylistBrief>, String>),
    /// Run the starter-mix search for a sidebar playlist / mood tile.
    MoodSearch(String),
    /// Select one of the right-panel filter chips.
    ChipSelected(usize),
    NewPlaylistModal(bool),
    NewPlaylistNameChanged(String),
    NewPlaylistSubmitted,
    NewPlaylistCreated(std::result::Result<String, String>),
    KeyPressed(iced::keyboard::Key, iced::keyboard::Modifiers),
    BrowserCookieChanged(String),
    BrowserSignInPressed,
    BrowserSignInDone(std::result::Result<(Arc<rt_api::AuthedClient>, Vec<PlaylistBrief>), String>),
    /// One-click flow: the login browser launched (or failed to).
    BrowserLoginLaunched(std::result::Result<Arc<rt_api::browser_login::LoginBrowser>, String>),
    /// One-click flow: the harvested cookie header (or why it never came).
    BrowserLoginCookie(std::result::Result<String, String>),
    /// User gave up on the one-click window.
    BrowserLoginCancelled,
    /// Show the manual paste / OAuth cards under the one-click card.
    BrowserAdvancedToggled,
    OauthInsteadPressed,
    AuthSetupCancel,
    HelpToggled,
    ErrorDismissed,
    OauthIdChanged(String),
    OauthSecretChanged(String),
    OauthSetupCancel,
    OauthSetupSave,
    Tick,
    PlayPressed,
    NextPressed,
    PrevPressed,
    ShuffleToggled,
    RepeatCycled,
    VolumeChanged(f32),
    SeekChanged(f32),
    SeekReleased,
    MuteToggled,
    RelatedLoaded(String, std::result::Result<Vec<Track>, String>),
    RelatedClicked(usize),
    RelatedRetryPressed,
    /// A right click on something that stands for a track.
    MenuOpened(Track),
    Menu(menu::MenuAction),
    /// The songs that go with a track, to play after it.
    MixLoaded(Track, std::result::Result<Vec<Track>, String>),
    /// Where a track leads, asked for to go to one of them.
    LinksLoaded(menu::Place, std::result::Result<rt_api::SongLinks, String>),
    /// A track was added to the playlist with this title, or was not.
    SavedToPlaylist(String, std::result::Result<(), String>),
    VideoModeSet(bool),
    FullscreenToggled,
    /// What there is to see with the track the video with this number is for.
    FootageFound(u64, std::result::Result<video::Footage, String>),
    VideoArrived(u64, rt_player::VideoEvent),
    StylesLoaded(std::result::Result<Page, String>),
    StyleSelected(Style),
    ThemeCycled,
    EqGainChanged(usize, f32),
    EqBuiltinSelected(usize),
    EqUserSelected(usize),
    EqBypassToggled,
    EqNameChanged(String),
    EqSavePressed,
    EqResetPressed,
    EqRenamePressed,
    EqDeletePressed,
    EqUserPresetsLoaded(Vec<rt_config::Preset>),
    PrefsFontChanged(rt_config::ui_prefs::FontChoice),
    PrefsTextSizeChanged(rt_config::ui_prefs::TextSize),
    PrefsAutoResumeChanged(bool),
    Noop,
}

/// A kind of music YouTube Music has a page for: "Jazz", "Workout".
#[derive(Debug, Clone, PartialEq)]
pub struct Style(Target);

impl std::fmt::Display for Style {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.title)
    }
}

/// Where YouTube Music lists its styles.
const STYLES_PAGE: &str = "FEmusic_moods_and_genres";

/// The styles on that page: it lists moods first and genres last, and the
/// genres are what most people look for.
fn styles_in(page: Page) -> Vec<Style> {
    let shelves = page.shelves.into_iter().rev();
    shelves
        .flat_map(|shelf| shelf.items)
        .filter_map(|card| match card.action {
            Action::Browse(target) => Some(Style(target)),
            _ => None,
        })
        .collect()
}

/// The style a search names, in full or by one of its parts: "hip-hop" is
/// "Rap & hip-hop".
fn style_named<'a>(styles: &'a [Style], query: &str) -> Option<&'a Style> {
    let query = query.trim().to_lowercase();
    styles.iter().find(|style| {
        let title = style.0.title.to_lowercase();
        title == query || title.split(" & ").any(|part| part == query)
    })
}

/// The songs that go with a track.
#[derive(Debug)]
pub enum Related {
    Loading,
    Ready(Vec<Track>),
    Failed,
}

/// A message that shows itself for a few seconds and leaves.
#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub ticks_left: u32,
}

/// How long a toast stays up, in ticks of the UI loop (20 per second).
const TOAST_TICKS: u32 = 80;
const MAX_TOASTS: usize = 3;

/// How long the seek bar rests at one place before playback follows it.
const SEEK_REST: Duration = Duration::from_millis(200);

/// When playback gets this close to the end of the loaded pages, the next
/// page is fetched, so a long list does not run out from under the queue.
const PAGE_AHEAD_TRACKS: usize = 5;

/// Scrolling within this many pixels of the end of a list loads its next page.
const PAGE_AHEAD_PX: f32 = 240.0;

/// UI-side EQ state. The engine holds the live truth; this mirrors what the
/// sliders show and remembers gains while bypassed.
#[derive(Debug, Clone)]
pub struct EqUiState {
    pub enabled: bool,
    pub gains_db: [f32; 8],
    pub preset_name: String,
    pub user_presets: Vec<rt_config::Preset>,
    pub save_name: String,
}

impl From<&EqPrefs> for EqUiState {
    fn from(saved: &EqPrefs) -> Self {
        EqUiState {
            enabled: saved.enabled,
            gains_db: saved.gains_db.map(|gain| gain.clamp(-12.0, 12.0)),
            preset_name: saved.preset_name.clone(),
            user_presets: Vec::new(),
            save_name: String::new(),
        }
    }
}

/// The lyrics of the track on show, keyed by the video they belong to.
/// `lyrics` is `None` once it is known the track has none.
#[derive(Debug, Clone)]
pub struct LyricsState {
    pub video_id: String,
    pub lyrics: Option<rt_api::Lyrics>,
}

/// Google account sign-in state for the sidebar.
#[derive(Debug, Clone, PartialEq)]
pub enum AuthState {
    SignedOut,
    /// Google answered with a code; the user must visit the URL.
    AwaitingUser {
        user_code: String,
        verification_url: String,
    },
    SignedIn {
        playlists: Vec<PlaylistBrief>,
    },
    /// A stored sign-in that could not be used this time; it is kept, and
    /// tried again when asked.
    Unreachable,
}

pub struct BzvibsApp {
    pub section: Section,
    pub tab: RightTab,
    pub search_query: String,
    pub status: Status,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub volume: f32,
    /// Where the seek bar is being dragged to, and since when it rests there.
    pub seek_to: Option<(f32, Instant)>,
    pub theme_index: usize,
    pub prefs: UiPrefs,
    /// The preferences as last written, so only a change is saved.
    prefs_saved: UiPrefs,
    pub eq: EqUiState,
    pub lyrics: Option<LyricsState>,
    lyrics_loading_for: Option<String>,
    /// Smoothed visualizer bands (peak-hold decay), driven by the tap.
    pub spectrum: Vec<f32>,
    spectrum_analyzer: rt_audio::SpectrumAnalyzer,
    pub auth: AuthState,
    /// Right-panel filter chip index; 0 is All.
    pub active_chip: usize,
    /// `Some(name)` while the New playlist dialog is open.
    pub new_playlist: Option<String>,
    /// True while the `?` shortcut overlay is open.
    pub help_open: bool,
    /// Volume before mute, restored on unmute.
    mute_level: f32,
    auth_session: Option<Arc<rt_api::SignInSession>>,
    /// True between clicking Sign in and Google answering with a code.
    pub auth_loading: bool,
    /// The browser part of a sign-in is done; the account is being reached.
    pub auth_connecting: bool,
    /// OAuth client setup card: `Some((id, secret))` while it is open.
    pub auth_setup: Option<(String, String)>,
    /// Cookie paste card: `Some(text)` while it is open (advanced path).
    pub browser_cookie: Option<String>,
    /// The one-click sign-in card is open.
    pub auth_open: bool,
    /// Advanced options (manual paste / OAuth) shown under the card.
    pub auth_advanced: bool,
    /// Live one-click login browser while waiting for the user.
    pub login_browser: Option<Arc<rt_api::browser_login::LoginBrowser>>,
    pub authed: Option<Arc<rt_api::AuthedClient>>,
    pub player: Option<PlayerHandle>,
    pub api: Option<Arc<ApiClient>>,
    /// The right panel's list: search results, a playlist, or the likes.
    pub list: TrackList,
    /// The styles to pick from; empty until they are read.
    pub styles: Vec<Style>,
    /// What goes with the current track, and which track that is.
    pub related: Option<(String, Related)>,
    /// The right-click menu, while it is open.
    pub menu: Option<menu::Menu>,
    /// Show videos instead of the feed.
    pub video_mode: bool,
    pub video: Option<video::Video>,
    video_generation: u64,
    pub fullscreen: bool,
    /// How many ticks the title in the top bar has been on show, and whose
    /// it is. It stands still while the song does.
    title_ticks: (String, u32),
    /// The generation of the list the playing queue was started from. While
    /// it matches the list's, an edit to the list is the same edit to the
    /// queue.
    pub queue_generation: Option<u64>,
    /// Where that queue came from, for the saved session.
    queue_source: Option<QueueSource>,
    /// Every video id the account is known to like.
    pub liked_ids: HashSet<String>,
    like_sync: LikeSync,
    /// True once this run asked for the first page of likes.
    liked_seeded: bool,
    /// Video ids the engine could not load this run.
    pub unavailable: HashSet<String>,
    pub toasts: Vec<Toast>,
    /// The engine notice last shown; notices are counted, so each shows once.
    last_notice: u64,
    /// Errors raised by the UI itself (search, sign-in, prefs…). Kept
    /// apart from the engine's status because the tick copy of that
    /// status used to wipe them within one frame.
    pub ui_error: Option<String>,
    /// The engine's error_seq last seen; a new number is a new error.
    last_error_seq: u64,
    /// True once this engine error has been dismissed, so its retries do
    /// not re-raise the banner.
    engine_error_dismissed: bool,
    /// Ticks since launch: drives the indeterminate loading pulse.
    tick_no: u64,
    checkpoint: Checkpoint,
    /// Where the track being restored should stand, until the engine has it.
    pending_resume: Option<(String, f64)>,
    session_warned: bool,
    /// A launch that starts a track by `RT_PLAY` is a look at the app, not a
    /// sitting at it: it never writes over the saved session.
    probe_launch: bool,
    /// The Home feed and the Explore page: a stack of pages each, the one
    /// on show last.
    pub home: Feed,
    pub explore: Feed,
    /// When Explore was last read; a copy is kept for half an hour.
    explore_read_at: Option<Instant>,
    /// What each shelf's scroller on show last said about itself.
    pub viewports: Viewports,
    /// Every picture on show, being fetched, or given up on.
    pub artwork: ArtworkCache,
    /// The lyric pane's scrolling: which line is followed and whether the
    /// user is reading ahead.
    pub lyric_scroll: LyricScroll,
    /// The line of the lyrics being sung, worked out each tick.
    pub lyric_line: Option<usize>,
}

impl Default for BzvibsApp {
    fn default() -> Self {
        let prefs = rt_config::ui_prefs::load();
        let mut app = BzvibsApp {
            section: match std::env::var("RT_SECTION").as_deref() {
                Ok("equalizer") => Section::Equalizer,
                Ok("explore") => Section::Explore,
                Ok("library") => Section::Library,
                _ => Section::Home,
            },
            tab: RightTab::UpNext,
            search_query: String::new(),
            status: Status::default(),
            shuffle: false,
            repeat: Repeat::Off,
            volume: 1.0,
            seek_to: None,
            related: None,
            menu: None,
            video_mode: std::env::var_os("RT_VIDEO").is_some(),
            video: None,
            video_generation: 0,
            fullscreen: false,
            title_ticks: Default::default(),
            styles: Vec::new(),
            theme_index: std::env::var("RT_THEME")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(prefs.theme)
                % theme::THEMES.len(),
            eq: EqUiState::from(&prefs.eq),
            prefs_saved: prefs.clone(),
            prefs,
            lyrics: None,
            lyrics_loading_for: None,
            spectrum: vec![0.0; rt_audio::BAND_COUNT],
            spectrum_analyzer: rt_audio::SpectrumAnalyzer::new(),
            auth: AuthState::SignedOut,
            auth_loading: false,
            auth_connecting: false,
            auth_setup: None,
            browser_cookie: None,
            auth_open: false,
            auth_advanced: false,
            login_browser: None,
            active_chip: 0,
            new_playlist: None,
            help_open: false,
            mute_level: 1.0,
            auth_session: None,
            authed: None,
            player: PlayerHandle::spawn().ok(),
            api: ApiClient::new().ok().map(Arc::new),
            list: TrackList::default(),
            queue_generation: None,
            queue_source: None,
            liked_ids: HashSet::new(),
            like_sync: LikeSync::new(),
            liked_seeded: false,
            unavailable: HashSet::new(),
            toasts: Vec::new(),
            last_notice: 0,
            ui_error: None,
            last_error_seq: 0,
            engine_error_dismissed: false,
            tick_no: 0,
            checkpoint: Checkpoint::new(),
            pending_resume: None,
            session_warned: false,
            probe_launch: std::env::var_os("RT_PLAY").is_some(),
            home: Feed::default(),
            explore: Feed::default(),
            explore_read_at: None,
            viewports: Viewports::new(),
            artwork: ArtworkCache::default(),
            lyric_scroll: LyricScroll::default(),
            lyric_line: None,
        };
        app.prefs_saved = app.current_prefs();
        app
    }
}

/// What the stage loads on first open, so the app never greets an empty
/// queue. Chips in the right panel map onto moods later; the default is
/// deliberately broad.
pub const DEFAULT_QUERY: &str = "today's hits";

/// Widget id for the search field, so Ctrl+K can focus it.
pub const SEARCH_INPUT_ID: &str = "rt-search";

/// Right-panel filter chips, index 0 is the unfiltered queue.
pub const CHIPS: [&str; 5] = ["All", "Chill", "Focus", "Sleep", "Familiar"];

/// Centre-stage mood tiles for Explore: (label, search query).
pub const MOODS: [(&str, &str); 6] = [
    ("Chill", "chill music"),
    ("Focus", "focus music"),
    ("Sleep", "sleep music"),
    ("Workout", "workout music"),
    ("Party", "party music"),
    ("Relax", "relaxing music"),
];

/// Sidebar starter mixes shown before sign-in: (label, search query).
pub const STARTER_MIXES: [(&str, &str); 4] = [
    ("Focus Flow", "focus music"),
    ("Late Night", "late night music"),
    ("Chill Vibes", "chill music"),
    ("Ambient", "ambient music"),
];

impl BzvibsApp {
    pub fn new() -> Self {
        BzvibsApp::default()
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toasts.push(Toast {
            text: text.into(),
            ticks_left: TOAST_TICKS,
        });
        let extra = self.toasts.len().saturating_sub(MAX_TOASTS);
        self.toasts.drain(..extra);
    }

    /// True while the playing queue is the list on show, so a change to the
    /// list (a page, a like, the songs-only filter) is a change to the queue.
    pub fn queue_is_this_list(&self) -> bool {
        self.queue_generation == Some(self.list.generation)
    }

    fn sync_queue(&self) {
        if self.queue_is_this_list()
            && let Some(player) = &self.player
        {
            player.send(Cmd::SyncQueue(self.list.queue()));
        }
    }

    /// Fetch a page of a playlist, which needs no account, or of the likes.
    fn fetch_page(&mut self, request: PageRequest) -> Task<Message> {
        let generation = request.generation;
        let loaded = move |page| Message::ListPageLoaded(generation, page);
        let token = request.token;
        match (request.kind, self.reader(), self.authed.clone()) {
            (ListKind::Playlist { id, .. }, Some(reader), _) => Task::perform(
                async move {
                    let id = rt_api::library::playlist_browse_id(&id);
                    reader.list(&id, token.as_deref()).await
                },
                loaded,
            ),
            (ListKind::Liked, _, Some(client)) => Task::perform(
                async move { client.liked_page(token.as_deref()).await },
                loaded,
            ),
            _ => {
                self.list.abandon();
                Task::none()
            }
        }
    }

    fn open_list(&mut self, kind: ListKind) -> Task<Message> {
        let request = self.list.begin(kind);
        self.fetch_page(request)
    }

    fn load_next_page(&mut self) -> Task<Message> {
        self.list
            .next_page()
            .map_or_else(Task::none, |request| self.fetch_page(request))
    }

    // ---- Home and Explore feeds ----

    /// Whichever client can read pages: the signed-in one when there is one
    /// (Home is personalised), otherwise the anonymous one.
    fn reader(&self) -> Option<Reader> {
        Reader::pick(self.api.clone(), self.authed.clone())
    }

    fn feed_of(&mut self, section: Section) -> Option<&mut Feed> {
        match section {
            Section::Home => Some(&mut self.home),
            Section::Explore => Some(&mut self.explore),
            _ => None,
        }
    }

    /// Read a page of a feed: its first shelves, or the ones after `more`.
    fn read_feed(
        &self,
        section: Section,
        target: Target,
        generation: u64,
        more: Option<More>,
    ) -> Task<Message> {
        let first = more.is_none();
        let Some(reader) = self.reader() else {
            return Task::done(Message::FeedLoaded(
                section,
                generation,
                Err("this build has no way to reach YouTube Music".to_string()),
            ));
        };
        Task::perform(
            async move {
                let answer = reader.feed(&target, more.as_ref()).await;
                (generation, answer)
            },
            move |(generation, answer)| {
                if first {
                    Message::FeedLoaded(section, generation, answer)
                } else {
                    Message::FeedMoreLoaded(section, generation, answer)
                }
            },
        )
    }

    /// Open a stage: read its feed the first time, and read Explore again
    /// once its copy has gone stale.
    fn enter_feed(&mut self, section: Section) -> Task<Message> {
        let stale = section == Section::Explore
            && self
                .explore_read_at
                .is_none_or(|at| at.elapsed().as_secs() >= EXPLORE_FRESH_FOR_SECS);
        let Some(feed) = self.feed_of(section) else {
            return Task::none();
        };
        if stale && !feed.pages.is_empty() {
            let Some((target, generation)) = feed.retry() else {
                return Task::none();
            };
            return self.read_feed(section, target, generation, None);
        }
        let Some(root) = feed_root(section) else {
            return Task::none();
        };
        let (generation, read) = feed.enter(root);
        if !read {
            return Task::none();
        }
        let target = feed
            .current()
            .map(|page| page.target.clone())
            .unwrap_or_else(|| Target::new(root.0, root.1));
        self.read_feed(section, target, generation, None)
    }

    /// Follow a link into YouTube Music. A playlist, the likes or an album
    /// opens in the list panel; anything else is a page of shelves, drilled
    /// into on the stage it was pressed on.
    fn follow(&mut self, target: &Target) -> Task<Message> {
        match target.destination() {
            Destination::Liked => self.open_list(ListKind::Liked),
            Destination::Playlist => self.open_list(ListKind::Playlist {
                id: target.browse_id.clone(),
                title: target.title.clone(),
            }),
            Destination::Album => {
                let Some(reader) = self.reader() else {
                    return Task::none();
                };
                let section = self.section;
                let target = target.clone();
                Task::perform(
                    async move {
                        let tracks = reader.album(&target.browse_id).await;
                        (target, tracks)
                    },
                    move |(target, tracks)| Message::AlbumLoaded(section, target, tracks),
                )
            }
            Destination::Page => {
                let section = self.section;
                let Some(feed) = self.feed_of(section) else {
                    return Task::none();
                };
                // Drilling in from a stage whose own page is not open yet
                // still leaves somewhere to go back to. That page is read
                // when the user goes back to it, not now: only the page on
                // show takes an answer.
                if feed.pages.is_empty()
                    && let Some(root) = feed_root(section)
                {
                    feed.enter(root);
                }
                let generation = feed.open(target.clone());
                self.viewports.clear();
                self.read_feed(section, target.clone(), generation, None)
            }
        }
    }

    /// Open a style's page on the Explore stage.
    fn open_style(&mut self, style: &Style) -> Task<Message> {
        self.section = Section::Explore;
        self.follow(&style.0)
    }

    /// Start a queue and show it in the list panel.
    fn start_queue(&mut self, tracks: Vec<Track>, start: usize, title: String) {
        if tracks.is_empty() {
            return;
        }
        let start = start.min(tracks.len() - 1);
        self.list.begin(ListKind::Shelf { title });
        self.list.set(tracks.clone());
        self.queue_generation = Some(self.list.generation);
        self.queue_source = None;
        if let Some(player) = &self.player {
            player.send(Cmd::PlayQueue(tracks, start));
        }
    }

    /// A card of a shelf was pressed: it plays, with the rest of its shelf
    /// after it; or it leads to a playlist, an album or a page of shelves.
    fn press_card(&mut self, generation: u64, shelf: usize, index: usize) -> Task<Message> {
        let section = self.section;
        let Some(feed) = self.feed_of(section) else {
            return Task::none();
        };
        // A card of a page the user has already left does nothing.
        if feed.generation() != generation {
            return Task::none();
        }
        let Some(shelf) = feed.current().and_then(|page| page.shelves.get(shelf)) else {
            return Task::none();
        };
        let Some(card) = shelf.items.get(index) else {
            return Task::none();
        };
        let action = card.action.clone();
        let shelf_title = shelf.title.clone();
        let queue: Vec<Track> = shelf
            .items
            .iter()
            .filter_map(|item| item.track.clone())
            .collect();
        let pressed = card.track.as_ref().map(|track| track.video_id.clone());
        match action {
            Action::None => Task::none(),
            Action::Play => {
                let start = queue
                    .iter()
                    .position(|track| Some(&track.video_id) == pressed.as_ref())
                    .unwrap_or(0);
                self.start_queue(queue, start, shelf_title);
                Task::none()
            }
            Action::Browse(target) => self.follow(&target),
        }
    }

    /// Ask a scroller to go to an offset: across, down, or either alone.
    fn scroll_to(id: &str, x: Option<f32>, y: Option<f32>) -> Task<Message> {
        iced::widget::operation::scroll_to(
            iced::widget::Id::from(id.to_string()),
            AbsoluteOffset { x, y },
        )
    }

    /// How many timed lines the lyrics on show have.
    fn lyric_lines(&self) -> usize {
        self.lyrics
            .as_ref()
            .and_then(|state| state.lyrics.as_ref())
            .and_then(|lyrics| lyrics.timed.as_ref())
            .map_or(0, |lines| lines.len())
    }

    /// The state a heart shows: an unconfirmed tap counts, since that is
    /// what the user just asked for.
    pub fn liked_shown(&self, video_id: &str) -> bool {
        self.like_sync
            .shown_liked(video_id, self.liked_ids.contains(video_id))
    }

    /// Put the account's like state for a track on screen, everywhere it
    /// shows: the hearts, and the liked list when that is the list on show.
    fn apply_like(&mut self, track: &Track, liked: bool) {
        if liked {
            self.liked_ids.insert(track.video_id.clone());
        } else {
            self.liked_ids.remove(&track.video_id);
        }
        self.list.set_liked(track, liked);
        self.sync_queue();
        self.store_liked_ids();
    }

    fn window_title(&self) -> String {
        match &self.status.current {
            Some(track) => format!("{} · bzvibs", song_line(track)),
            None => "bzvibs".into(),
        }
    }

    fn glide_title(&mut self) -> Task<Message> {
        let Some(track) = &self.status.current else {
            return Task::none();
        };
        let (shown, ticks) = &mut self.title_ticks;
        if *shown != track.video_id {
            (*shown, *ticks) = (track.video_id.clone(), 0);
        } else if self.status.transport == rt_player::TransportState::Playing {
            *ticks = ticks.wrapping_add(1);
        } else {
            return Task::none();
        }
        let x = glide(*ticks, song_line(track).chars().count() as u32);
        let at = iced::widget::scrollable::RelativeOffset { x, y: 0.0 };
        iced::widget::operation::snap_to(TITLE_ID, at)
    }

    fn toggle_like(&mut self, track: Track) {
        if self.authed.is_none() {
            self.toast("Sign in with Google to like tracks.");
            return;
        }
        let shown = self.liked_shown(&track.video_id);
        // Optimistic: the heart flips now; YouTube hears about it once the
        // taps settle (see Tick).
        self.apply_like(&track, !shown);
        self.like_sync.tap(&track, !shown, Instant::now());
    }

    fn store_liked_ids(&mut self) {
        if let Err(e) = rt_config::session::store_liked_ids(&self.liked_ids) {
            eprintln!("[likes] cache save failed: {e}");
        }
    }

    fn forget_likes(&mut self) {
        self.liked_ids.clear();
        self.like_sync.clear();
        self.liked_seeded = false;
    }

    fn signed_in(
        &mut self,
        client: Arc<rt_api::AuthedClient>,
        playlists: Vec<PlaylistBrief>,
    ) -> Task<Message> {
        self.auth_loading = false;
        self.auth_connecting = false;
        self.browser_cookie = None;
        self.auth_open = false;
        self.auth_advanced = false;
        self.auth_session = None;
        self.authed = Some(client.clone());
        self.auth = AuthState::SignedIn { playlists };
        self.ui_error = None;
        // Prime the hearts once a run, and only when nothing is cached: the
        // liked pages say which tracks are liked for free.
        let mut tasks = Vec::new();
        if self.liked_ids.is_empty() && !self.liked_seeded {
            self.liked_seeded = true;
            tasks.push(Task::perform(
                async move { client.liked_page(None).await },
                Message::LikedSeedLoaded,
            ));
        }
        // Home is personalised: what was read without an account is not
        // this account's Home. Either stage on show is read now, if it was
        // waiting for the account; Explore, which is the same for
        // everyone, only when it has never been read.
        self.home = Feed::default();
        if matches!(self.section, Section::Home | Section::Explore) {
            tasks.push(self.enter_feed(self.section));
        }
        Task::batch(tasks)
    }

    /// Use the stored sign-in, showing the account as signed in meanwhile.
    fn reconnect(&mut self) -> Task<Message> {
        self.auth = AuthState::SignedIn {
            playlists: Vec::new(),
        };
        Task::perform(restore_sign_in(), Message::SignInRestored)
    }

    fn signed_out(&mut self) -> Task<Message> {
        self.auth = AuthState::SignedOut;
        self.authed = None;
        self.auth_session = None;
        self.forget_likes();
        rt_config::session::clear_liked_ids();
        // The account's Home is not the anonymous one either.
        self.home = Feed::default();
        self.enter_feed(self.section)
    }

    fn current_prefs(&self) -> UiPrefs {
        UiPrefs {
            theme: self.theme_index,
            eq: EqPrefs {
                enabled: self.eq.enabled,
                gains_db: self.eq.gains_db,
                preset_name: self.eq.preset_name.clone(),
            },
            ..self.prefs.clone()
        }
    }

    /// Save the preferences if they changed since the last save.
    fn save_prefs(&mut self) {
        let prefs = self.current_prefs();
        if prefs == self.prefs_saved {
            return;
        }
        if let Err(e) = rt_config::ui_prefs::store(&prefs) {
            self.ui_error = Some(format!("prefs save: {e}"));
        }
        self.prefs_saved = prefs;
    }

    fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        // Remember the last audible level: it is what unmute and the saved
        // session bring back.
        if self.volume > 0.0 {
            self.mute_level = self.volume;
        }
        if let Some(p) = &self.player {
            p.send(Cmd::SetVolume((self.volume * 1000.0) as u32));
        }
    }

    /// Move playback to where the seek bar was dragged.
    fn seek(&mut self) {
        if let Some((frac, _)) = self.seek_to.take()
            && let Some(p) = &self.player
        {
            p.send(Cmd::Seek(frac));
        }
    }

    fn toggle_mute(&mut self) {
        if self.volume > 0.0 {
            self.mute_level = self.volume;
            self.set_volume(0.0);
        } else {
            let back = if self.mute_level > 0.0 {
                self.mute_level
            } else {
                1.0
            };
            self.set_volume(back);
        }
    }

    /// Where the current track stands, for the session. A track still on its
    /// way in stands where the session it was restored from left it; any
    /// other starts from the top.
    fn session_position(&self) -> f64 {
        use rt_player::TransportState::*;
        match &self.status.transport {
            Playing | Paused => self.status.position_secs,
            Loading(_) => self
                .pending_resume
                .as_ref()
                .filter(|(id, _)| {
                    self.status
                        .current
                        .as_ref()
                        .is_some_and(|t| &t.video_id == id)
                })
                .map_or(0.0, |(_, at)| *at),
            Stopped => 0.0,
        }
    }

    fn session(&self) -> Session {
        Session {
            tracks: self.status.queue.to_vec(),
            order: self.status.order.to_vec(),
            cursor: self.status.queue_index,
            shuffle: self.shuffle,
            repeat: self.repeat.saved(),
            position_secs: self.session_position(),
            volume: if self.volume > 0.0 {
                self.volume
            } else {
                self.mute_level
            },
            muted: self.volume == 0.0,
            source: self.queue_source.clone(),
            updated_at: 0,
        }
        .with_now()
    }

    fn signature(&self) -> Signature {
        use rt_player::TransportState::*;
        Signature {
            video_id: self.status.current.as_ref().map(|t| t.video_id.clone()),
            transport: match self.status.transport {
                Stopped => Playback::Stopped,
                Loading(_) => Playback::Loading,
                Playing => Playback::Playing,
                Paused => Playback::Paused,
            },
            queue_len: self.status.queue_len,
            queue_index: self.status.queue_index,
            shuffle: self.shuffle,
            repeat: self.repeat.to_player(),
            volume: (self.volume.to_bits(), self.mute_level.to_bits()),
            position_step: position_step(self.session_position()),
        }
    }

    /// Put the last session back: the player bar shows its track and queue,
    /// paused where it stood, and the panel lists the queue. `false` when
    /// there was nothing to restore, so the caller fills the stage instead.
    fn restore_session(&mut self) -> bool {
        let Some(session) = rt_config::session::load_session() else {
            return false;
        };
        let Some(standing) = session.current() else {
            return false;
        };
        self.volume = if session.muted { 0.0 } else { session.volume };
        self.mute_level = session.volume;
        self.shuffle = session.shuffle;
        self.repeat = session.repeat.into();
        let source = session.source.clone();
        let request = self.list.begin(ListKind::Restored {
            source: source.clone(),
        });
        self.list.set(session.tracks.clone());
        self.queue_generation = Some(request.generation);
        self.queue_source = source;
        self.pending_resume = Some((standing.video_id.clone(), session.position_secs));
        self.checkpoint.reset();
        let repeat = self.repeat.to_player();
        let volume = (self.volume * 1000.0) as u32;
        let auto_resume = self.prefs.auto_resume;
        if let Some(player) = &self.player {
            player.send(Cmd::SetVolume(volume));
            player.send(Cmd::RestoreQueue(RestoredQueue {
                tracks: session.tracks,
                order: session.order,
                cursor: session.cursor,
                shuffle: session.shuffle,
                repeat,
                position_secs: session.position_secs,
            }));
            if auto_resume {
                player.send(Cmd::Resume);
            }
        }
        true
    }

    /// Connect with a cookie the user already proved (one-click harvest
    /// or validated paste): build the session, persist the credential,
    /// load playlists. Shared by both entry points so they cannot drift.
    fn connect_with_cookie(&self, cookie: String) -> Task<Message> {
        let stored = cookie.clone();
        Task::perform(
            async move {
                let client = rt_api::AuthedClient::from_browser_cookie(&cookie).await?;
                // Persist only after the credential proved usable.
                if let Err(e) = rt_api::store_browser_cookie(&stored) {
                    eprintln!("[auth] cookie store failed: {e}");
                }
                let client = Arc::new(client);
                let playlists = client.playlists().await.map_err(|e| e.to_string())?;
                Ok((client, playlists))
            },
            Message::BrowserSignInDone,
        )
    }

    /// Boot with content already loading. A saved session puts the player
    /// bar back as it was left; without one, the default query fills the
    /// stage and the queue without a keystroke. A stored Google session, if
    /// any, restores the signed-in state.
    pub fn boot() -> (BzvibsApp, Task<Message>) {
        let mut app = BzvibsApp::new();
        app.push_eq();
        app.liked_ids = rt_config::session::load_liked_ids();
        let mut tasks = Vec::new();
        if !app.restore_session() {
            app.search_query = DEFAULT_QUERY.to_string();
            tasks.push(app.update(Message::SearchSubmitted));
        }
        tasks.push(Task::perform(
            async { rt_config::list_user() },
            Message::EqUserPresetsLoaded,
        ));
        // The stage on show reads its feed. With a stored sign-in it waits
        // for the account, so Home is personalised from its first moment.
        let stored_session = rt_api::load_browser_cookie().is_some()
            || match rt_api::load_token() {
                Ok(token) => token.is_some(),
                Err(e) => {
                    app.ui_error = Some(format!("credential store: {e}"));
                    false
                }
            };
        if matches!(app.section, Section::Home | Section::Explore) && !stored_session {
            tasks.push(app.enter_feed(app.section));
        }
        // Launch-time hooks, like RT_SECTION, so a run can be set up for a
        // look without touching the mouse: open a page of the feed, select
        // a right-panel tab, and start one track playing, muted.
        if let Ok(open) = std::env::var("RT_OPEN") {
            let (browse_id, params) = open
                .split_once(':')
                .map_or((open.as_str(), None), |(id, params)| {
                    (id, Some(params.to_string()))
                });
            if !browse_id.is_empty() {
                let mut target = Target::new(browse_id.to_string(), browse_id.to_string());
                target.params = params;
                tasks.push(app.follow(&target));
            }
        }
        if let Ok(tab) = std::env::var("RT_TAB") {
            app.tab = match tab.as_str() {
                "lyrics" => RightTab::Lyrics,
                "related" => RightTab::Related,
                _ => RightTab::UpNext,
            };
        }
        if let Ok(play) = std::env::var("RT_PLAY")
            && let [video_id, title, artist, duration] = play.split('|').collect::<Vec<_>>()[..]
        {
            app.volume = 0.0;
            app.mute_level = 1.0;
            app.start_queue(
                vec![Track {
                    video_id: video_id.into(),
                    title: title.into(),
                    artist: artist.into(),
                    album: None,
                    duration: duration.into(),
                    kind: rt_api::TrackKind::Song,
                }],
                0,
                "RT_PLAY".into(),
            );
            if let Some(player) = &app.player {
                player.send(Cmd::SetVolume(0));
            }
        }
        if stored_session {
            tasks.push(app.reconnect());
        }
        (app, Task::batch(tasks))
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::NavSelected(s) => {
                self.section = s;
                return self.enter_feed(s);
            }
            Message::TabSelected(t) => {
                self.tab = t;
                // Opening the lyric pane brings the sung line to the
                // middle, wherever the pane was left.
                if t == RightTab::Lyrics {
                    let active = self.lyric_line;
                    let lines = self.lyric_lines();
                    self.lyric_scroll.resync(active, lines, Instant::now());
                }
            }
            Message::SearchQueryChanged(q) => {
                self.search_query = q;
            }
            Message::SearchSubmitted => {
                let query = self.search_query.clone();
                if query.trim().is_empty() {
                    return Task::none();
                }
                let Some(api) = self.api.clone() else {
                    return Task::none();
                };
                let request = self.list.begin(ListKind::Search {
                    query: query.clone(),
                });
                // A song search for "jazz" finds hours-long mixes with the
                // word in their title; the style's own page has the music.
                let page = style_named(&self.styles, &query)
                    .cloned()
                    .map_or_else(Task::none, |style| self.open_style(&style));
                let songs = Task::perform(
                    async move { api.search_songs(&query).await.map_err(|e| e.to_string()) },
                    move |result| Message::SearchDone(request.generation, result),
                );
                return Task::batch([page, songs]);
            }
            Message::SearchDone(generation, Ok(tracks)) => {
                // Results land in the queue panel; the section stays where
                // the user is (and the boot search must not stomp an
                // RT_SECTION override). A search the user has left behind
                // is dropped.
                if generation == self.list.generation {
                    self.list.set(tracks);
                }
            }
            Message::SearchDone(generation, Err(e)) => {
                if self.list.page_failed(generation) {
                    self.ui_error = Some(format!("search: {e}"));
                }
            }
            Message::PlaylistClicked(id) => {
                // The library listing already carries the browse form of
                // the id; either is accepted.
                let title = match &self.auth {
                    AuthState::SignedIn { playlists } => playlists
                        .iter()
                        .find(|pl| pl.id == id)
                        .map_or_else(|| "Playlist".to_string(), |pl| pl.title.clone()),
                    _ => "Playlist".to_string(),
                };
                return self.open_list(ListKind::Playlist { id, title });
            }
            Message::LikedClicked => return self.open_list(ListKind::Liked),
            Message::ListPageLoaded(generation, result) => match result {
                Ok(page) => {
                    let liked: Vec<String> = page
                        .liked_ids
                        .iter()
                        .filter(|id| self.liked_ids.insert((*id).clone()))
                        .cloned()
                        .collect();
                    if !liked.is_empty() {
                        self.store_liked_ids();
                    }
                    if self.list.page_loaded(generation, page) {
                        self.sync_queue();
                    }
                }
                Err(e) => {
                    if self.list.page_failed(generation) {
                        self.ui_error = Some(format!("playlist: {e}"));
                    }
                }
            },
            Message::LikedSeedLoaded(Ok(page)) => {
                self.liked_ids.extend(page.liked_ids);
                self.store_liked_ids();
            }
            Message::LikedSeedLoaded(Err(e)) => {
                // The hearts just read the cache until the list is opened.
                eprintln!("[likes] could not prime the liked state: {e}");
            }
            Message::LoadMorePressed => return self.load_next_page(),
            Message::ListScrolled {
                offset_y,
                viewport,
                content,
            } => {
                let below = content - viewport - offset_y;
                if below <= PAGE_AHEAD_PX {
                    return self.load_next_page();
                }
            }
            Message::LikedSongsOnlyToggled(songs_only) => {
                self.list.songs_only = songs_only;
                // The queue is what is in view: a video hidden now leaves it.
                self.sync_queue();
            }
            Message::LikeToggled(index) => {
                let track = match index {
                    Some(i) => self.list.tracks.get(i).cloned(),
                    None => self.status.current.clone(),
                };
                if let Some(track) = track {
                    self.toggle_like(track);
                }
            }
            Message::LikeSaved(video_id, tap, result) => {
                // An answer for a tap a newer tap has superseded changes
                // nothing: the newer state stands, and its own answer settles it.
                let Some(tap) = self.like_sync.answered(&video_id, tap) else {
                    return Task::none();
                };
                if let Err(e) = result {
                    eprintln!("[likes] {} → {}: {e}", tap.track.video_id, tap.liked);
                    self.apply_like(&tap.track, !tap.liked);
                    self.toast("Couldn't save that like — undone.");
                }
            }
            Message::SessionSaved(result) => {
                self.checkpoint.finished();
                if let Err(e) = result {
                    eprintln!("[session] save failed: {e}");
                    if !self.session_warned {
                        self.session_warned = true;
                        self.toast("Couldn't save your playback session.");
                    }
                }
            }
            Message::CloseRequested(id) => {
                // The last checkpoint may be seconds old: write where the
                // track really stands before the window goes.
                self.save_prefs();
                if self.probe_launch {
                    // The track an RT_PLAY launch started is no one's session.
                } else if self.status.queue.is_empty() {
                    rt_config::session::clear_session();
                } else if let Err(e) = rt_config::session::store_session(&self.session()) {
                    eprintln!("[session] save on close failed: {e}");
                }
                if let Some(p) = &self.player {
                    p.send(Cmd::Shutdown);
                }
                return iced::window::close(id);
            }
            // ---- Home and Explore feeds ----
            Message::FeedLoaded(section, generation, result) => {
                if section == Section::Explore && result.is_ok() {
                    self.explore_read_at = Some(Instant::now());
                }
                if let Some(feed) = self.feed_of(section) {
                    feed.loaded(generation, result);
                }
            }
            Message::FeedMoreLoaded(section, generation, result) => {
                if let Some(feed) = self.feed_of(section) {
                    feed.more_loaded(generation, result);
                }
            }
            Message::FeedScrolled {
                offset,
                view,
                content,
            } => {
                // The end of the loaded shelves is close: bring in the next
                // ones, one page at a time.
                let section = self.section;
                let Some(feed) = self.feed_of(section) else {
                    return Task::none();
                };
                if !feed.near_end(view, content, offset) {
                    return Task::none();
                }
                let generation = feed.generation();
                let Some(more) = feed.next_page(generation) else {
                    return Task::none();
                };
                let Some(target) = feed.current().map(|page| page.target.clone()) else {
                    return Task::none();
                };
                return self.read_feed(section, target, generation, Some(more));
            }
            Message::MoodChosen(chip) => {
                let section = self.section;
                let Some(feed) = self.feed_of(section) else {
                    return Task::none();
                };
                let Some(generation) = feed.choose_mood(chip) else {
                    return Task::none();
                };
                let Some(target) = feed.current().map(|page| page.target.clone()) else {
                    return Task::none();
                };
                self.viewports.clear();
                return self.read_feed(section, target, generation, None);
            }
            Message::ShelfPaged { shelf, forward } => {
                let target = page_to(self.viewports.get(&shelf).copied(), forward);
                return Self::scroll_to(&shelf, Some(target), None);
            }
            Message::ShelfScrolled { shelf, viewport } => {
                self.viewports.insert(shelf, viewport);
            }
            Message::CardPressed(generation, shelf, index) => {
                return self.press_card(generation, shelf, index);
            }
            Message::MorePressed(generation, shelf) => {
                let section = self.section;
                let Some(feed) = self.feed_of(section) else {
                    return Task::none();
                };
                if feed.generation() != generation {
                    return Task::none();
                }
                let more = feed
                    .current()
                    .and_then(|page| page.shelves.get(shelf))
                    .and_then(|shelf| shelf.more.clone());
                let Some(more) = more else {
                    return Task::none();
                };
                return self.follow(&more);
            }
            Message::FeedBack => {
                let section = self.section;
                let again = {
                    let Some(feed) = self.feed_of(section) else {
                        return Task::none();
                    };
                    if !feed.back() {
                        return Task::none();
                    }
                    // The page come back to may still be waiting for its
                    // first shelves: an answer for it was dropped while it
                    // was not on show, so ask again.
                    match feed.current() {
                        Some(page) if page.loading && page.is_empty() => feed.retry(),
                        _ => None,
                    }
                };
                self.viewports.clear();
                let mut tasks = vec![Self::scroll_to(FEED_SCROLLER, None, Some(0.0))];
                if let Some((target, generation)) = again {
                    tasks.push(self.read_feed(section, target, generation, None));
                }
                return Task::batch(tasks);
            }
            Message::FeedRetry => {
                let section = self.section;
                let Some(feed) = self.feed_of(section) else {
                    return Task::none();
                };
                let Some((target, generation)) = feed.retry() else {
                    return Task::none();
                };
                return self.read_feed(section, target, generation, None);
            }
            Message::AlbumLoaded(_section, target, result) => match result {
                // An album plays from its first track, and shows in the
                // list panel.
                Ok(tracks) if !tracks.tracks.is_empty() => {
                    self.start_queue(tracks.tracks, 0, target.title);
                }
                Ok(_) => self.toast(format!("“{}” has nothing to play", target.title)),
                Err(e) => self.toast(format!("Couldn't open “{}”: {e}", target.title)),
            },
            Message::ArtworkArrived(url, result) => self.artwork.arrived(&url, result),
            // ---- lyrics ----
            Message::LyricsFound(video_id, found) => {
                self.lyrics_loading_for = None;
                if let Some(lyrics) = &found
                    && let Err(e) = rt_config::lyrics_cache::store_lyrics(&video_id, lyrics)
                {
                    eprintln!("[lyrics] cache save failed: {e}");
                }
                self.lyrics = Some(LyricsState {
                    video_id,
                    lyrics: found,
                });
                self.lyric_scroll.reset();
                self.lyric_line = None;
            }
            Message::LyricsScrolled { offset, view } => {
                self.lyric_scroll.scrolled(offset, view, Instant::now());
            }
            Message::LyricsResync => {
                let active = self.lyric_line;
                let lines = self.lyric_lines();
                self.lyric_scroll.resync(active, lines, Instant::now());
            }
            Message::LyricsLinePressed(index) => {
                // Jump to where the line is sung — its stamp, moved by any
                // nudge this track has.
                let Some(start) = self
                    .lyrics
                    .as_ref()
                    .and_then(|state| state.lyrics.as_ref())
                    .and_then(|lyrics| lyrics.starts_at_ms(index))
                else {
                    return Task::none();
                };
                let total = self.status.duration_secs.max(0.001);
                let fraction = (start as f64 / 1000.0 / total).clamp(0.0, 1.0) as f32;
                if let Some(p) = &self.player {
                    p.send(Cmd::Seek(fraction));
                }
            }
            Message::LyricsNudged(delta) => {
                // This track's timing runs early or late against the audio:
                // move it, and remember it for next time.
                let Some(state) = self.lyrics.as_mut() else {
                    return Task::none();
                };
                let Some(lyrics) = state.lyrics.as_mut() else {
                    return Task::none();
                };
                lyrics.offset_ms += delta;
                if let Err(e) = rt_config::lyrics_cache::store_lyrics(&state.video_id, lyrics) {
                    eprintln!("[lyrics] cache save failed: {e}");
                }
            }
            Message::AuthStartPressed => {
                if !matches!(self.auth, AuthState::SignedOut) || self.auth_loading {
                    return Task::none();
                }
                // One click: open the login browser; the user signs into
                // Google inside it and the app picks the session up by
                // itself. Manual paste and OAuth live behind Advanced.
                self.auth_open = true;
                self.auth_advanced = false;
                self.auth_setup = None;
                self.browser_cookie = None;
                self.ui_error = None;
                self.auth_loading = true;
                return Task::perform(
                    async move { rt_api::browser_login::open_login_browser().map(Arc::new) },
                    Message::BrowserLoginLaunched,
                );
            }
            Message::BrowserLoginLaunched(Ok(browser)) => {
                self.login_browser = Some(browser.clone());
                let waiting = browser;
                return Task::perform(
                    async move {
                        waiting
                            .wait_for_cookie(std::time::Duration::from_secs(300))
                            .await
                    },
                    Message::BrowserLoginCookie,
                );
            }
            Message::BrowserLoginLaunched(Err(e)) => {
                eprintln!("[auth] login browser failed: {e}");
                self.auth_loading = false;
                self.ui_error = Some(e);
            }
            Message::BrowserLoginCookie(Ok(cookie)) => {
                // The wait loop only returns once SAPISID is in the jar,
                // so the session is real; connect with it exactly like
                // the manual paste path does.
                self.login_browser = None;
                self.auth_connecting = true;
                return self.connect_with_cookie(cookie);
            }
            Message::BrowserLoginCookie(Err(e)) => {
                eprintln!("[auth] one-click sign-in failed: {e}");
                self.login_browser = None;
                self.auth_loading = false;
                self.ui_error = Some(e);
            }
            Message::BrowserLoginCancelled => {
                if let Some(browser) = self.login_browser.take() {
                    browser.cancel();
                }
                self.auth_loading = false;
            }
            Message::BrowserAdvancedToggled => {
                self.auth_advanced = !self.auth_advanced;
                if self.auth_advanced && self.browser_cookie.is_none() {
                    self.browser_cookie = Some(String::new());
                }
            }
            Message::BrowserCookieChanged(v) => {
                self.browser_cookie = Some(v);
            }
            Message::OauthInsteadPressed => {
                self.browser_cookie = None;
                self.auth_setup = Some((String::new(), String::new()));
            }
            Message::AuthSetupCancel => {
                self.auth_setup = None;
                self.browser_cookie = None;
                self.auth_open = false;
                self.auth_advanced = false;
                if let Some(browser) = self.login_browser.take() {
                    browser.cancel();
                }
                self.auth_loading = false;
            }
            Message::BrowserSignInPressed => {
                let raw = self.browser_cookie.clone().unwrap_or_default();
                let Some(cookie) = rt_api::extract_cookie(&raw) else {
                    self.ui_error = Some("paste the cookie header first".to_string());
                    return Task::none();
                };
                if let Err(e) = rt_api::validate_cookie(&cookie) {
                    self.ui_error = Some(e);
                    return Task::none();
                }
                self.auth_loading = true;
                self.ui_error = None;
                return self.connect_with_cookie(cookie);
            }
            Message::BrowserSignInDone(Ok((client, playlists))) => {
                return self.signed_in(client, playlists);
            }
            Message::BrowserSignInDone(Err(e)) => {
                eprintln!("[auth] browser sign-in failed: {e}");
                self.auth_loading = false;
                self.auth_connecting = false;
                self.ui_error = Some(format!("sign-in: {e}"));
            }
            Message::OauthIdChanged(v) => {
                if let Some((id, _)) = &mut self.auth_setup {
                    *id = v;
                }
            }
            Message::OauthSecretChanged(v) => {
                if let Some((_, secret)) = &mut self.auth_setup {
                    *secret = v;
                }
            }
            Message::OauthSetupCancel => self.auth_setup = None,
            Message::OauthSetupSave => {
                let Some((id, secret)) = self.auth_setup.clone() else {
                    return Task::none();
                };
                if id.trim().is_empty() || secret.trim().is_empty() {
                    self.status.error =
                        Some("client id and client secret are both required".to_string());
                    return Task::none();
                }
                match rt_api::store_client_credentials(&id, &secret) {
                    Ok(()) => {
                        let id = id.trim().to_string();
                        let secret = secret.trim().to_string();
                        self.auth_setup = None;
                        self.auth_loading = true;
                        self.ui_error = None;
                        return Task::perform(
                            async move { rt_api::begin_sign_in(id, secret).await.map(Arc::new) },
                            Message::AuthSessionArrived,
                        );
                    }
                    Err(e) => {
                        self.ui_error = Some(format!("credential store: {e}"));
                    }
                }
            }
            Message::AuthSessionArrived(Ok(session)) => {
                self.auth_loading = false;
                self.auth = AuthState::AwaitingUser {
                    user_code: session.user_code.clone(),
                    verification_url: session.verification_url.clone(),
                };
                self.auth_session = Some(session.clone());
                return Task::perform(
                    async move {
                        let token = session.wait_for_authorization().await?;
                        if let Err(e) = rt_api::store_token(&token) {
                            eprintln!("[auth] token store failed: {e}");
                        }
                        let client = rt_api::AuthedClient::new(token).map_err(|e| e.to_string())?;
                        let client = Arc::new(client);
                        let playlists = client.playlists().await.map_err(|e| e.to_string())?;
                        Ok((client, playlists))
                    },
                    Message::AuthCompleted,
                );
            }
            Message::AuthSessionArrived(Err(e)) => {
                // Visible in every section via the global banner, and on the
                // console for capture.
                eprintln!("[auth] sign-in start failed: {e}");
                self.auth_loading = false;
                self.ui_error = Some(e);
            }
            Message::AuthCompleted(Ok((client, playlists))) => {
                return self.signed_in(client, playlists);
            }
            Message::AuthCompleted(Err(e)) => {
                eprintln!("[auth] sign-in failed: {e}");
                self.auth_loading = false;
                self.ui_error = Some(format!("sign-in: {e}"));
                return self.signed_out();
            }
            Message::AuthRetryPressed => {
                self.ui_error = None;
                return self.reconnect();
            }
            Message::SignInRestored(Ok((client, playlists))) => {
                return self.signed_in(client, playlists);
            }
            Message::SignInRestored(Err(e)) => {
                eprintln!("[auth] stored sign-in failed: {e}");
                self.auth = AuthState::Unreachable;
                self.ui_error = Some(format!("sign-in: {e}"));
                // The stage waited for the account; show it without one.
                return self.enter_feed(self.section);
            }
            Message::AuthDisconnectPressed => {
                if let Err(e) = rt_api::clear_token() {
                    self.ui_error = Some(format!("disconnect: {e}"));
                }
                // Drop whichever credential was in use.
                rt_api::clear_browser_cookie();
                return self.signed_out();
            }
            Message::MoodSearch(query) => {
                // Sidebar starter mixes and Explore mood tiles are real
                // searches, not placeholders.
                self.search_query = query;
                return self.update(Message::SearchSubmitted);
            }
            Message::ChipSelected(i) => {
                self.active_chip = i;
                let mood = CHIPS.get(i).copied().unwrap_or("All");
                let query = if mood == "All" {
                    DEFAULT_QUERY.to_string()
                } else {
                    format!("{mood} music")
                };
                self.search_query = query;
                return self.update(Message::SearchSubmitted);
            }
            Message::NewPlaylistModal(open) => {
                self.new_playlist = open.then(String::new);
            }
            Message::NewPlaylistNameChanged(name) => {
                self.new_playlist = Some(name);
            }
            Message::NewPlaylistSubmitted => {
                let name = self
                    .new_playlist
                    .take()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if name.is_empty() {
                    self.ui_error = Some("playlist name cannot be empty".to_string());
                    return Task::none();
                }
                let Some(client) = self.authed.clone() else {
                    self.ui_error = Some("sign in with Google to create playlists".to_string());
                    return Task::none();
                };
                return Task::perform(
                    async move { client.create_playlist(&name).await },
                    Message::NewPlaylistCreated,
                );
            }
            Message::NewPlaylistCreated(Ok(_id)) => {
                // Refresh the sidebar from the account so the new list shows.
                if let Some(client) = self.authed.clone() {
                    return Task::perform(
                        async move { client.playlists().await.map_err(|e| e.to_string()) },
                        Message::PlaylistsRefreshed,
                    );
                }
            }
            Message::PlaylistsRefreshed(Ok(playlists)) => {
                if self.authed.is_some() {
                    self.auth = AuthState::SignedIn { playlists };
                }
            }
            Message::PlaylistsRefreshed(Err(e)) => {
                self.ui_error = Some(format!(
                    "playlist created, but the list did not refresh: {e}"
                ));
            }
            Message::NewPlaylistCreated(Err(e)) => {
                self.ui_error = Some(format!("create playlist: {e}"));
            }
            Message::KeyPressed(key, modifiers) => {
                use iced::keyboard::{Key, key::Named};
                use shortcuts::Shortcut;
                if key == Key::Named(Named::Escape) {
                    if self.menu.take().is_some() {
                        return Task::none();
                    }
                    return self.set_fullscreen(false);
                }
                let Some(action) = shortcuts::resolve(&key, modifiers) else {
                    return Task::none();
                };
                match action {
                    Shortcut::PlayPause => {
                        if let Some(p) = &self.player {
                            p.send(Cmd::Toggle);
                        }
                    }
                    Shortcut::SeekBack | Shortcut::SeekForward => {
                        let dur = self.status.duration_secs.max(1.0);
                        let delta = if action == Shortcut::SeekForward {
                            5.0
                        } else {
                            -5.0
                        };
                        let target = (self.status.position_secs + delta).clamp(0.0, dur);
                        if let Some(p) = &self.player {
                            p.send(Cmd::Seek((target / dur) as f32));
                        }
                    }
                    Shortcut::VolumeUp | Shortcut::VolumeDown => {
                        let step = if action == Shortcut::VolumeUp {
                            0.05
                        } else {
                            -0.05
                        };
                        self.set_volume(self.volume + step);
                    }
                    Shortcut::Mute => self.toggle_mute(),
                    Shortcut::FocusSearch => {
                        return iced::widget::operation::focus(SEARCH_INPUT_ID.to_string());
                    }
                    Shortcut::Home => {
                        return self.update(Message::NavSelected(Section::Home));
                    }
                    Shortcut::Explore => {
                        return self.update(Message::NavSelected(Section::Explore));
                    }
                    Shortcut::Library => {
                        return self.update(Message::NavSelected(Section::Library));
                    }
                    Shortcut::Equalizer => {
                        return self.update(Message::NavSelected(Section::Equalizer));
                    }
                    Shortcut::Like => {
                        // Same path as the heart in the player bar.
                        return self.update(Message::LikeToggled(None));
                    }
                    Shortcut::Help => self.help_open = !self.help_open,
                }
            }
            Message::HelpToggled => self.help_open = !self.help_open,
            // Dismiss covers both error sources: this engine error's
            // retries stay quiet (its seq is already seen), and a UI
            // error is simply gone.
            Message::ErrorDismissed => {
                self.engine_error_dismissed = true;
                self.ui_error = None;
                self.ui_error = None;
            }
            Message::TrackClicked(i) => {
                let Some(track) = self.list.tracks.get(i) else {
                    return Task::none();
                };
                if self.unavailable.contains(&track.video_id) {
                    self.toast("That track would not play.");
                    return Task::none();
                }
                // The queue is the list in view, starting at the row clicked.
                let Some(start) = self.list.queue_index(i) else {
                    return Task::none();
                };
                if let Some(player) = &self.player {
                    player.send(Cmd::PlayQueue(self.list.queue(), start));
                }
                self.queue_generation = Some(self.list.generation);
                self.queue_source = self.list.source();
            }
            Message::Tick => {
                let mut tasks: Vec<Task<Message>> = Vec::new();
                self.tick_no = self.tick_no.wrapping_add(1);
                // A drag that rests seeks too, as does one made with the
                // arrow keys, which has no release.
                if self
                    .seek_to
                    .is_some_and(|(_, at)| at.elapsed() >= SEEK_REST)
                {
                    self.seek();
                }
                // Once a second, so dragging a fader is not a write per step.
                if self.tick_no.is_multiple_of(20) {
                    self.save_prefs();
                }
                if let Some(player) = &self.player {
                    let st = player.status();
                    // A fresh engine error number is a new error: it
                    // un-dismisses. Retries of the one already dismissed
                    // carry the same number and stay quiet.
                    if st.error_seq != self.last_error_seq {
                        self.last_error_seq = st.error_seq;
                        self.engine_error_dismissed = false;
                    }
                    self.status = st;
                    if self.engine_error_dismissed {
                        self.status.error = None;
                    }
                }
                // Something the engine did on its own: show it once.
                if let Some((seq, notice)) = self.status.notice.clone()
                    && seq != self.last_notice
                {
                    self.last_notice = seq;
                    match notice {
                        Notice::Skipped {
                            video_id,
                            title,
                            reason,
                        } => {
                            eprintln!("[player] skipped {video_id}: {reason}");
                            self.unavailable.insert(video_id);
                            self.toast(format!("Skipped “{title}” — it would not play."));
                        }
                        Notice::SwapFailed { video_id, reason } => {
                            eprintln!("[video] {video_id} has no sound: {reason}");
                            self.swap_failed(&video_id);
                        }
                    }
                }
                tasks.push(self.follow_video());
                tasks.push(self.glide_title());
                // Once the restored track is in (or gave way to another),
                // there is no pending position left to stand at.
                if self.pending_resume.as_ref().is_some_and(|(id, _)| {
                    self.status.current.as_ref().map(|t| &t.video_id) != Some(id)
                }) {
                    self.pending_resume = None;
                }
                // Visualizer: drain the tap, analyze, smooth with decay so
                // bars fall gracefully instead of flickering.
                {
                    let mut buf = vec![0.0f32; rt_audio::ANALYSIS_LEN];
                    let n = self
                        .player
                        .as_ref()
                        .map(|p| p.drain_tap(&mut buf))
                        .unwrap_or(0);
                    let playing = self.status.transport == rt_player::TransportState::Playing;
                    if n > 0 && playing {
                        let rate = self
                            .player
                            .as_ref()
                            .map(|p| p.device_rate())
                            .unwrap_or(44_100);
                        let mut bands = [0.0f32; rt_audio::BAND_COUNT];
                        self.spectrum_analyzer.analyze(&buf[..n], rate, &mut bands);
                        for (s, b) in self.spectrum.iter_mut().zip(bands) {
                            *s = (*s * 0.72).max(b);
                        }
                    } else {
                        for s in self.spectrum.iter_mut() {
                            *s *= 0.72;
                        }
                    }
                }
                // The styles, at launch and every half minute until they
                // are here.
                if self.styles.is_empty()
                    && self.tick_no % 600 == 1
                    && let Some(api) = self.api.clone()
                {
                    let page = Target::new("Styles", STYLES_PAGE);
                    tasks.push(Task::perform(
                        async move { api.feed(&page, None).await },
                        Message::StylesLoaded,
                    ));
                }
                // What goes with the current track, once someone looks.
                if self.tab == RightTab::Related
                    && let Some(track) = &self.status.current
                    && self.related.as_ref().map(|(id, _)| id) != Some(&track.video_id)
                    && let Some(api) = self.api.clone()
                {
                    let id = track.video_id.clone();
                    self.related = Some((id.clone(), Related::Loading));
                    tasks.push(Task::perform(
                        async move {
                            let related = api.related(&id).await.map_err(|e| e.to_string());
                            (id, related)
                        },
                        |(id, related)| Message::RelatedLoaded(id, related),
                    ));
                }
                // Lyrics for whatever is playing, once per track: from the
                // cache when it has them, otherwise from whichever source
                // does (timed from the library, the words from YouTube).
                let now = Instant::now();
                if let Some(track) = self.status.current.clone()
                    && self.lyrics.as_ref().map(|l| &l.video_id) != Some(&track.video_id)
                    && self.lyrics_loading_for.as_ref() != Some(&track.video_id)
                {
                    self.lyrics_loading_for = Some(track.video_id.clone());
                    self.lyric_line = None;
                    self.lyric_scroll.reset();
                    let video_id = track.video_id.clone();
                    match (
                        rt_config::lyrics_cache::load_lyrics(&video_id),
                        self.api.clone(),
                    ) {
                        (Some(cached), _) => {
                            self.lyrics_loading_for = None;
                            self.lyrics = Some(LyricsState {
                                video_id,
                                lyrics: Some(cached),
                            });
                        }
                        (None, Some(api)) => tasks.push(Task::perform(
                            async move {
                                let found =
                                    rt_api::lyrics::find(Some(api), &video_id, &track).await;
                                (video_id, found)
                            },
                            |(video_id, found)| Message::LyricsFound(video_id, found),
                        )),
                        (None, None) => {
                            // Nothing to ask: say so, rather than "loading".
                            self.lyrics_loading_for = None;
                            self.lyrics = Some(LyricsState {
                                video_id,
                                lyrics: None,
                            });
                        }
                    }
                }
                // The line being sung, followed by the pane unless the user
                // is reading ahead.
                let sung = self
                    .lyrics
                    .as_ref()
                    .filter(|state| {
                        Some(&state.video_id) == self.status.current.as_ref().map(|t| &t.video_id)
                    })
                    .and_then(|state| state.lyrics.as_ref())
                    .and_then(|lyrics| {
                        lyrics.active_line((self.status.position_secs * 1000.0) as i64)
                    });
                self.lyric_line = sung;
                if self.tab == RightTab::Lyrics {
                    self.lyric_scroll.follow(sung, self.lyric_lines(), now);
                    if let Some(y) = self.lyric_scroll.step(now) {
                        tasks.push(Self::scroll_to(LYRICS_SCROLLER, None, Some(y)));
                    }
                }
                // Artwork for the shelves on show, a few pictures at a time.
                let feed = match self.section {
                    Section::Home => Some(&self.home),
                    Section::Explore => Some(&self.explore),
                    _ => None,
                };
                let mut wanted = Vec::new();
                for shelf in feed
                    .and_then(|feed| feed.current())
                    .map(|page| &page.shelves)
                    .into_iter()
                    .flatten()
                {
                    wanted.extend(shelf.avatar.iter().cloned());
                    wanted.extend(shelf.items.iter().filter_map(|card| card.artwork.clone()));
                }
                for url in self.artwork.take(wanted) {
                    tasks.push(Task::perform(load_artwork(url), |(url, result)| {
                        Message::ArtworkArrived(url, result)
                    }));
                }
                // Likes whose taps have settled go to YouTube, one request
                // each whatever the burst was.
                for tap in self.like_sync.due(now) {
                    let Some(client) = self.authed.clone() else {
                        break;
                    };
                    let video_id = tap.track.video_id.clone();
                    let id = tap.id;
                    tasks.push(Task::perform(
                        async move {
                            (
                                video_id,
                                id,
                                client.set_liked(&tap.track.video_id, tap.liked).await,
                            )
                        },
                        |(video_id, id, result)| Message::LikeSaved(video_id, id, result),
                    ));
                }
                // Page ahead, but only while this list is actually playing:
                // never let the queue reach the end of the loaded pages. A
                // list that merely sits there, paused, fetches nothing it
                // was not asked for.
                let playing = matches!(
                    self.status.transport,
                    rt_player::TransportState::Playing | rt_player::TransportState::Loading(_)
                );
                if playing
                    && self.queue_is_this_list()
                    && self.status.queue_len > 0
                    && self.status.queue_index + PAGE_AHEAD_TRACKS >= self.status.queue_len
                    && let Some(request) = self.list.next_page()
                {
                    tasks.push(self.fetch_page(request));
                }
                // Session checkpoint: whenever something a reopen should
                // notice changed, and every few seconds while playing.
                let signature = self.signature();
                if !self.probe_launch
                    && !self.status.queue.is_empty()
                    && self.checkpoint.due(&signature, now)
                {
                    let session = self.session();
                    self.checkpoint.started(&signature, now);
                    tasks.push(Task::perform(
                        async move {
                            rt_config::session::store_session(&session).map_err(|e| e.to_string())
                        },
                        Message::SessionSaved,
                    ));
                }
                self.toasts.retain_mut(|toast| {
                    toast.ticks_left = toast.ticks_left.saturating_sub(1);
                    toast.ticks_left > 0
                });
                return Task::batch(tasks);
            }
            Message::PlayPressed => {
                if let Some(p) = &self.player {
                    p.send(Cmd::Toggle);
                }
            }
            Message::NextPressed => {
                if let Some(p) = &self.player {
                    p.send(Cmd::Next);
                }
            }
            Message::PrevPressed => {
                if let Some(p) = &self.player {
                    p.send(Cmd::Prev);
                }
            }
            Message::ShuffleToggled => {
                self.shuffle = !self.shuffle;
                if let Some(p) = &self.player {
                    p.send(Cmd::SetShuffle(self.shuffle));
                }
            }
            Message::RepeatCycled => {
                self.repeat = self.repeat.next();
                if let Some(p) = &self.player {
                    p.send(Cmd::SetRepeat(self.repeat.to_player()));
                }
            }
            Message::VolumeChanged(v) => self.set_volume(v),
            Message::SeekChanged(f) => self.seek_to = Some((f, Instant::now())),
            Message::SeekReleased => self.seek(),
            Message::MuteToggled => self.toggle_mute(),
            Message::RelatedLoaded(video_id, result) => {
                if let Some((id, related)) = &mut self.related
                    && *id == video_id
                {
                    *related = result.map_or_else(
                        |e| {
                            eprintln!("[related] {e}");
                            Related::Failed
                        },
                        Related::Ready,
                    );
                }
            }
            Message::RelatedClicked(i) => {
                if let Some((_, Related::Ready(tracks))) = &self.related {
                    self.start_queue(tracks.clone(), i, "Related songs".to_string());
                }
            }
            Message::RelatedRetryPressed => self.related = None,
            Message::MenuOpened(track) => self.open_menu(track),
            Message::Menu(action) => return self.menu_action(action),
            Message::MixLoaded(track, mix) => self.mix_loaded(track, mix),
            Message::LinksLoaded(place, links) => return self.go_to(place, links),
            Message::SavedToPlaylist(title, Ok(())) => self.toast(format!("Saved to “{title}”")),
            Message::SavedToPlaylist(title, Err(e)) => {
                eprintln!("[playlist] save failed: {e}");
                self.toast(format!("Couldn't save to “{title}”."));
            }
            Message::VideoModeSet(on) => return self.set_video_mode(on),
            Message::FullscreenToggled => return self.set_fullscreen(!self.fullscreen),
            Message::FootageFound(number, footage) => return self.footage_found(number, footage),
            Message::VideoArrived(number, event) => self.video_arrived(number, event),
            Message::StylesLoaded(Ok(page)) => self.styles = styles_in(page),
            Message::StylesLoaded(Err(e)) => eprintln!("[styles] {e}"),
            Message::StyleSelected(style) => return self.open_style(&style),
            Message::ThemeCycled => {
                self.theme_index = (self.theme_index + 1) % theme::THEMES.len();
            }
            Message::PrefsFontChanged(f) => {
                self.prefs.font = f;
                self.save_prefs();
            }
            Message::PrefsTextSizeChanged(s) => {
                self.prefs.text_size = s;
                self.save_prefs();
            }
            Message::PrefsAutoResumeChanged(on) => {
                self.prefs.auto_resume = on;
                self.save_prefs();
            }
            Message::EqGainChanged(i, v) => {
                if i < 8 {
                    self.eq.gains_db[i] = v.clamp(-12.0, 12.0);
                    self.eq.preset_name = "Custom".into();
                    self.push_eq();
                }
            }
            Message::EqBuiltinSelected(i) => {
                let presets = rt_config::builtin_presets();
                if let Some(preset) = presets.get(i) {
                    self.eq.gains_db = preset.gains;
                    self.eq.preset_name = preset.name.clone();
                    self.push_eq();
                }
            }
            Message::EqUserSelected(i) => {
                if let Some(preset) = self.eq.user_presets.get(i) {
                    self.eq.gains_db = preset.gains;
                    self.eq.preset_name = preset.name.clone();
                    self.push_eq();
                }
            }
            Message::EqBypassToggled => {
                self.eq.enabled = !self.eq.enabled;
                self.push_eq();
            }
            Message::EqNameChanged(s) => self.eq.save_name = s,
            Message::EqUserPresetsLoaded(ps) => self.eq.user_presets = ps,
            Message::EqSavePressed => {
                let name = if self.eq.save_name.trim().is_empty() {
                    "Custom".to_string()
                } else {
                    self.eq.save_name.trim().to_string()
                };
                let preset = rt_config::Preset {
                    name,
                    gains: self.eq.gains_db,
                };
                match rt_config::save(&preset) {
                    Ok(_) => {
                        self.eq.preset_name = preset.name.clone();
                        self.eq.user_presets = rt_config::list_user();
                    }
                    Err(e) => self.ui_error = Some(format!("preset save: {e}")),
                }
            }
            Message::EqResetPressed => {
                self.eq.gains_db = [0.0; 8];
                self.eq.preset_name = "Flat".into();
                self.push_eq();
            }
            Message::EqRenamePressed => {
                let new = if self.eq.save_name.trim().is_empty() {
                    "Custom".to_string()
                } else {
                    self.eq.save_name.trim().to_string()
                };
                let old = self.eq.preset_name.clone();
                let is_user_preset = self.eq.user_presets.iter().any(|p| p.name == old);
                if is_user_preset {
                    match rt_config::rename_in(&rt_config::presets_dir(), &old, &new) {
                        Ok(p) => {
                            self.eq.preset_name = p.name.clone();
                            self.eq.user_presets = rt_config::list_user();
                        }
                        Err(e) => self.ui_error = Some(format!("preset rename: {e}")),
                    }
                } else {
                    self.ui_error = Some("only your own presets can be renamed".to_string());
                }
            }
            Message::EqDeletePressed => {
                let old = self.eq.preset_name.clone();
                let is_user_preset = self.eq.user_presets.iter().any(|p| p.name == old);
                if is_user_preset {
                    if let Err(e) = rt_config::delete_from(&rt_config::presets_dir(), &old) {
                        self.ui_error = Some(format!("preset delete: {e}"));
                    }
                    self.eq.user_presets = rt_config::list_user();
                    if self.eq.preset_name == old {
                        self.eq.preset_name = "Flat".into();
                    }
                } else {
                    self.ui_error = Some("only your own presets can be deleted".to_string());
                }
            }
            Message::Noop => {}
        }
        Task::none()
    }

    /// Mirror the UI EQ state into the engine: gains when enabled, flat
    /// when bypassed. Lock-free on the engine side.
    fn push_eq(&self) {
        if let Some(handle) = self.player.as_ref().and_then(|p| p.eq()) {
            handle.set_gains_db(if self.eq.enabled {
                self.eq.gains_db
            } else {
                [0.0; 8]
            });
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        view::view(self)
    }

    pub fn subscription(&self) -> iced::Subscription<Message> {
        // 20 fps: smooth visualizer decay without hammering the UI.
        let tick = iced::time::every(Duration::from_millis(50)).map(|_| Message::Tick);
        let keys = iced::keyboard::listen().filter_map(|event| match event {
            iced::keyboard::Event::KeyPressed {
                modified_key,
                modifiers,
                repeat,
                ..
            } => {
                // Key repeat would retrigger seeks/volume dozens of
                // times per second; take the first press only.
                (!repeat).then_some(Message::KeyPressed(modified_key, modifiers))
            }
            _ => None,
        });
        // The window only closes once the session is saved (the app opts
        // out of closing on request in `run`).
        let closes = iced::window::close_requests().map(Message::CloseRequested);
        let cursor = iced::event::listen_with(menu::note_cursor);
        iced::Subscription::batch([tick, keys, closes, cursor])
    }
}

const LOGO_PNG: &[u8] = include_bytes!("../../../assets/logo.png");

/// The logo as a picture, read once: a new handle each frame would be a new
/// upload each frame.
fn logo() -> iced::widget::image::Handle {
    static LOGO: std::sync::LazyLock<iced::widget::image::Handle> =
        std::sync::LazyLock::new(|| iced::widget::image::Handle::from_bytes(LOGO_PNG));
    LOGO.clone()
}

/// The title in the top bar.
pub(crate) const TITLE_ID: &str = "now-playing-title";

/// A track in one line.
pub(crate) fn song_line(track: &Track) -> String {
    if track.artist.is_empty() {
        track.title.clone()
    } else {
        format!("{} – {}", track.title, track.artist)
    }
}

/// How far along a long title is, from 0 at its start to 1 at its end: it
/// rests at either end, and takes its time by its length in between.
fn glide(ticks: u32, letters: u32) -> f32 {
    const REST: u32 = 60;
    let way = letters.max(1) * 3;
    let at = ticks % (2 * (REST + way));
    let there = at.saturating_sub(REST).min(way);
    let back = at.saturating_sub(2 * REST + way);
    (there - back) as f32 / way as f32
}

#[cfg(test)]
mod glide_tests {
    #[test]
    fn a_title_rests_at_both_ends_and_glides_between() {
        let at = |ticks| super::glide(ticks, 20);
        assert_eq!((at(0), at(60)), (0.0, 0.0));
        assert_eq!(at(90), 0.5);
        assert_eq!((at(120), at(180)), (1.0, 1.0));
        assert_eq!(at(210), 0.5);
        assert_eq!(at(240), 0.0);
    }
}

/// Open the bzvibs window. Blocks until the window closes.
pub fn run() -> Result {
    let prefs = rt_config::ui_prefs::load();
    let font = fonts::resolved_font(prefs.font);
    iced::application(BzvibsApp::boot, BzvibsApp::update, BzvibsApp::view)
        .title(BzvibsApp::window_title)
        // Inter is bundled; register it so Font::with_name("Inter") resolves.
        .font(fonts::INTER_TTF)
        // The stored font choice applies to every text in the app.
        .default_font(font)
        .window(iced::window::Settings {
            size: iced::Size::new(1280.0, 800.0),
            // Start maximized: the shell is Fill-based and adapts to whatever
            // surface the OS hands out on this multi-DPI display set.
            maximized: true,
            resizable: true,
            icon: iced::window::icon::from_file_data(LOGO_PNG, None).ok(),
            // A close request is caught first, so the session is saved with
            // the track's final position; see Message::CloseRequested.
            exit_on_close_request: false,
            ..Default::default()
        })
        // Global interface scaling from the text-size setting: text,
        // padding, and controls scale together. Reads live state, so
        // changing the size applies immediately.
        .scale_factor(|state: &BzvibsApp| state.prefs.text_size.scale())
        .subscription(BzvibsApp::subscription)
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_style_is_found_by_its_name_or_a_part_of_it() {
        let styles = ["Jazz", "Rap & hip-hop", "UK rap"].map(|t| Style(Target::new(t, "id")));
        let named = |query| style_named(&styles, query).map(Style::to_string);
        assert_eq!(named(" jazz "), Some("Jazz".to_string()));
        assert_eq!(named("Hip-Hop"), Some("Rap & hip-hop".to_string()));
        assert_eq!(named("jazz music"), None);
        assert_eq!(named(""), None);
    }
}
