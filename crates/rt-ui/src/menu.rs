//! The menu a right click on a song opens, with the entries YouTube Music
//! has in its own.

use crate::icons::{Icon, icon};
use crate::theme::{self, Palette};
use crate::view::{ButtonKind, button_style};
use crate::{AuthState, BzvibsApp, ListKind, Message, RightTab, Section};

use iced::widget::{button, column, container, mouse_area, pin, responsive, row, scrollable, text};
use iced::{Alignment, Border, Color, Element, Fill, Point, Shadow, Task, Vector};
use rt_api::{SongLinks, Track};
use rt_player::Cmd;
use std::sync::Mutex;

/// An open menu: whose it is and where it was asked for.
#[derive(Debug, Clone)]
pub struct Menu {
    pub track: Track,
    at: Point,
    /// It shows the playlists to save to instead of its entries.
    playlists: bool,
}

#[derive(Debug, Clone)]
pub enum MenuAction {
    Close,
    StartMix,
    PlayNext,
    AddToQueue,
    ToggleLike,
    ChoosePlaylist,
    /// Save to the playlist with this id and title.
    SaveTo(String, String),
    RemoveFromQueue,
    GoTo(Place),
    CopyLink,
}

/// A page a song leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Album,
    Artist,
}

/// Where the mouse is. A right click does not say, and a message for every
/// move of the mouse would redraw the whole window for each.
static CURSOR: Mutex<Point> = Mutex::new(Point::ORIGIN);

pub(crate) fn note_cursor(
    event: iced::Event,
    _status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    if let iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) = event
        && let Ok(mut cursor) = CURSOR.lock()
    {
        *cursor = position;
    }
    None
}

/// Anything that stands for a track, with the track's menu on it.
pub(crate) fn with_menu(
    content: impl Into<Element<'static, Message>>,
    track: &Track,
) -> Element<'static, Message> {
    mouse_area(content)
        .on_right_press(Message::MenuOpened(track.clone()))
        .into()
}

impl BzvibsApp {
    pub(crate) fn open_menu(&mut self, track: Track) {
        self.menu = Some(Menu {
            track,
            at: CURSOR.lock().map_or(Point::ORIGIN, |cursor| *cursor),
            playlists: false,
        });
    }

    fn waits_its_turn(&self, video_id: &str) -> bool {
        !self.is_playing(video_id) && self.status.queue.iter().any(|t| t.video_id == video_id)
    }

    /// Put a track in the queue, and in the list when that is the queue.
    fn enqueue(&mut self, track: Track, next: bool) {
        if self.status.queue.is_empty() {
            let title = track.title.clone();
            self.start_queue(vec![track], 0, title);
            return;
        }
        if self.is_playing(&track.video_id) {
            self.toast("That one is playing now.");
            return;
        }
        if self.queue_is_this_list() {
            let playing = self.list.tracks.iter().position(|t| {
                let id = t.video_id.as_str();
                self.is_playing(id)
            });
            let playing = playing.map(|i| self.list.tracks[i].video_id.clone());
            self.list
                .insert(track.clone(), playing.as_deref().filter(|_| next));
        }
        self.toast(if next {
            format!("“{}” plays next", track.title)
        } else {
            format!("Added “{}” to the queue", track.title)
        });
        if let Some(player) = &self.player {
            player.send(Cmd::Insert { track, next });
        }
    }

    pub(crate) fn menu_action(&mut self, action: MenuAction) -> Task<Message> {
        let Some(mut menu) = self.menu.take() else {
            return Task::none();
        };
        let track = menu.track.clone();
        match action {
            MenuAction::Close => {}
            MenuAction::StartMix => {
                let Some(api) = self.api.clone() else {
                    return Task::none();
                };
                self.toast(format!("Starting a mix from “{}”…", track.title));
                return Task::perform(
                    async move {
                        let mix = api.related(&track.video_id).await;
                        (track, mix.map_err(|e| e.to_string()))
                    },
                    |(track, mix)| Message::MixLoaded(track, mix),
                );
            }
            MenuAction::PlayNext => self.enqueue(track, true),
            MenuAction::AddToQueue => self.enqueue(track, false),
            MenuAction::ToggleLike => self.toggle_like(track),
            MenuAction::ChoosePlaylist => {
                if self.authed.is_none() {
                    self.toast("Sign in with Google to save to your playlists.");
                    return Task::none();
                }
                menu.playlists = true;
                self.menu = Some(menu);
            }
            MenuAction::SaveTo(id, title) => {
                let Some(client) = self.authed.clone() else {
                    return Task::none();
                };
                return Task::perform(
                    async move { client.add_to_playlist(&id, &track.video_id).await },
                    move |result| Message::SavedToPlaylist(title.clone(), result),
                );
            }
            MenuAction::RemoveFromQueue => {
                if self.queue_is_this_list() {
                    self.list.tracks.retain(|t| t.video_id != track.video_id);
                }
                if let Some(player) = &self.player {
                    player.send(Cmd::Remove(track.video_id));
                }
            }
            MenuAction::GoTo(place) => {
                let Some(reader) = self.reader() else {
                    return Task::none();
                };
                let links = Task::perform(
                    async move { reader.links(&track.video_id).await },
                    move |links| Message::LinksLoaded(place, links),
                );
                return Task::batch([self.set_fullscreen(false), links]);
            }
            MenuAction::CopyLink => {
                self.toast("Link copied");
                return iced::clipboard::write(format!(
                    "https://music.youtube.com/watch?v={}",
                    track.video_id
                ));
            }
        }
        Task::none()
    }

    pub(crate) fn mix_loaded(&mut self, track: Track, mix: Result<Vec<Track>, String>) {
        match mix {
            Ok(mix) => {
                let title = format!("{} mix", track.title);
                let tracks = std::iter::once(track).chain(mix).collect();
                self.start_queue(tracks, 0, title);
                self.tab = RightTab::UpNext;
            }
            Err(e) => {
                eprintln!("[mix] {e}");
                self.toast("Couldn't start that mix.");
            }
        }
    }

    pub(crate) fn go_to(
        &mut self,
        place: Place,
        links: Result<SongLinks, String>,
    ) -> Task<Message> {
        let links = links.unwrap_or_else(|e| {
            eprintln!("[links] {e}");
            SongLinks::default()
        });
        match place {
            Place::Artist => {
                if let Some(artist) = links.artist {
                    self.section = Section::Explore;
                    return self.follow(&artist);
                }
                self.toast("YouTube Music has no artist page for that one.");
            }
            Place::Album => {
                if let (Some(album), Some(reader)) = (links.album, self.reader()) {
                    // Shown, not played: what plays now plays on.
                    self.tab = RightTab::UpNext;
                    let request = self.list.begin(ListKind::Shelf {
                        title: album.title.clone(),
                    });
                    return Task::perform(
                        async move { reader.album(&album.browse_id).await },
                        move |page| Message::ListPageLoaded(request.generation, page),
                    );
                }
                self.toast("YouTube Music has no album for that one.");
            }
        }
        Task::none()
    }
}

const WIDTH: f32 = 230.0;
const ROW: f32 = 32.0;
/// The list of playlists scrolls beyond this.
const TALLEST: f32 = 330.0;

fn entry(
    p: &'static Palette,
    shape: Option<Icon>,
    label: String,
    action: MenuAction,
) -> Element<'static, Message> {
    let label = text(label)
        .size(13)
        .wrapping(iced::widget::text::Wrapping::None);
    let picture = shape.map(|shape| icon(shape, 16.0, p.text_dim));
    let content = row![picture, label]
        .spacing(12)
        .align_y(Alignment::Center)
        .height(Fill);
    button(container(content).clip(true))
        .on_press(Message::Menu(action))
        .width(Fill)
        .height(ROW)
        .padding([0, 12])
        .style(move |_t, status| button::Style {
            text_color: p.text,
            ..button_style(p, ButtonKind::Ghost, status)
        })
        .into()
}

/// The open menu, over everything else.
pub(crate) fn layer(app: &BzvibsApp) -> Option<Element<'static, Message>> {
    let menu = app.menu.as_ref()?;
    let p = theme::at(app.theme_index);
    let mut entries: Vec<(Option<Icon>, String, MenuAction)> = Vec::new();
    if menu.playlists {
        if let AuthState::SignedIn { playlists } = &app.auth {
            // The likes are a playlist too, but are saved to with a like.
            let own = playlists.iter().filter(|list| !is_automatic(&list.id));
            entries.extend(own.map(|list| {
                let save = MenuAction::SaveTo(list.id.clone(), list.title.clone());
                (None, list.title.clone(), save)
            }));
        }
        if entries.is_empty() {
            entries.push((None, "No playlists yet".into(), MenuAction::Close));
        }
    } else {
        let id = &menu.track.video_id;
        let mut add = |shape, label: &str, action| {
            entries.push((Some(shape), label.to_string(), action));
        };
        add(Icon::Mix, "Start mix", MenuAction::StartMix);
        add(Icon::PlayNext, "Play next", MenuAction::PlayNext);
        add(Icon::AddToQueue, "Add to queue", MenuAction::AddToQueue);
        if app.liked_shown(id) {
            let label = "Remove from liked songs";
            add(Icon::HeartFilled, label, MenuAction::ToggleLike);
        } else {
            add(Icon::Heart, "Add to liked songs", MenuAction::ToggleLike);
        }
        add(Icon::Save, "Save to playlist", MenuAction::ChoosePlaylist);
        if app.waits_its_turn(id) {
            let label = "Remove from queue";
            add(Icon::Remove, label, MenuAction::RemoveFromQueue);
        }
        add(Icon::Album, "Go to album", MenuAction::GoTo(Place::Album));
        add(
            Icon::Artist,
            "Go to artist",
            MenuAction::GoTo(Place::Artist),
        );
        add(Icon::Share, "Copy link", MenuAction::CopyLink);
    }
    let at = menu.at;
    let placed = responsive(move |window| {
        let height = (entries.len() as f32 * ROW).min(TALLEST);
        let rows = entries.iter().cloned();
        let rows = column(rows.map(|(shape, label, action)| entry(p, shape, label, action)));
        let card = container(scrollable(rows).height(height))
            .width(WIDTH)
            .padding(6)
            .style(move |_t| container::Style {
                background: Some(p.bg_card_active.into()),
                border: Border {
                    radius: 12.0.into(),
                    color: Color { a: 0.12, ..p.text },
                    width: 1.0,
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.5),
                    offset: Vector::new(0.0, 6.0),
                    blur_radius: 18.0,
                },
                ..container::Style::default()
            });
        // Near an edge it opens to the other side, as far as it must.
        let x = at.x.min(window.width - WIDTH - 8.0).max(0.0);
        let y = at.y.min(window.height - height - 20.0).max(0.0);
        pin(iced::widget::opaque(card)).x(x).y(y).into()
    });
    // A click anywhere else closes it, and does nothing more.
    let close = || Message::Menu(MenuAction::Close);
    let outside = mouse_area(placed).on_press(close()).on_right_press(close());
    Some(iced::widget::opaque(outside))
}

/// Playlists YouTube keeps itself: the likes, and episodes for later.
fn is_automatic(id: &str) -> bool {
    matches!(id.strip_prefix("VL").unwrap_or(id), "LM" | "SE")
}
