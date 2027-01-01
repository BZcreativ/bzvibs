//! Video mode: the music video of what is playing, in time with its sound.

use crate::icons::Icon;
use crate::theme;
use crate::view::{ButtonKind, icon_button, load_stage_text, mode_pills};
use crate::{BzvibsApp, Message};

use iced::futures::SinkExt;
use iced::futures::channel::mpsc;
use iced::futures::executor::block_on;
use iced::widget::{column, container, image, mouse_area, row, space, text};
use iced::{Alignment, Border, Color, ContentFit, Element, Fill, Task};
use rt_api::{ApiClient, Reader, Track, TrackKind};
use rt_player::{Cmd, VideoEvent, Watching};
use std::sync::{Arc, Mutex};

/// What there is to see with a track.
#[derive(Debug, Clone)]
pub enum Footage {
    /// The track is a video itself.
    Own,
    /// The song has a music video, which has its own recording of it.
    Other(Track),
    Missing,
}

enum Picture {
    Finding,
    Showing {
        watching: Watching,
        frame: Option<image::Handle>,
    },
    /// There is none, and why.
    Missing(&'static str),
}

/// The video on show.
pub struct Video {
    /// Counts the videos shown, so that what was sent for one never lands on
    /// another.
    generation: u64,
    video_id: String,
    /// The song it stands in for, to go back to.
    song: Option<Track>,
    /// The player has got to it. Until then the song plays on.
    playing: bool,
    picture: Picture,
}

impl Video {
    pub fn has_frame(&self) -> bool {
        matches!(self.picture, Picture::Showing { frame: Some(_), .. })
    }
}

async fn find_footage(
    reader: Reader,
    api: Option<Arc<ApiClient>>,
    mut track: Track,
) -> Result<Footage, String> {
    if track.kind == TrackKind::Video {
        return Ok(Footage::Own);
    }
    let links = reader.links(&track.video_id).await?;
    if links.is_video {
        return Ok(Footage::Own);
    }
    // The tracks of an album come without the artist's name.
    if let (true, Some(artist)) = (track.artist.is_empty(), links.artist) {
        track.artist = artist.title;
    }
    let found = match (links.video, api) {
        (None, Some(api)) => api.find_video(&track).await?,
        (video, _) => video,
    };
    Ok(found.map_or(Footage::Missing, Footage::Other))
}

impl BzvibsApp {
    /// True for the track playing, and for the song whose video is.
    pub fn is_playing(&self, video_id: &str) -> bool {
        let Some(current) = &self.status.current else {
            return false;
        };
        let stands_in = self.video.as_ref().filter(|v| v.playing);
        let song = stands_in.and_then(|v| v.song.as_ref());
        current.video_id == video_id || song.is_some_and(|song| song.video_id == video_id)
    }

    pub(crate) fn set_video_mode(&mut self, on: bool) -> Task<Message> {
        self.video_mode = on;
        if on {
            return self.follow_video();
        }
        let current = self.status.current.as_ref().map(|t| &t.video_id);
        if let Some(video) = self.video.take()
            && let Some(song) = video.song
            && (current == Some(&video.video_id) || !video.playing)
            && let Some(player) = &self.player
        {
            player.send(Cmd::Swap(song));
        }
        self.set_fullscreen(false)
    }

    /// Keep the video on show the one of the current track.
    pub(crate) fn follow_video(&mut self) -> Task<Message> {
        if !self.video_mode {
            return Task::none();
        }
        let Some(track) = self.status.current.clone() else {
            return Task::none();
        };
        if let Some(video) = &mut self.video {
            if video.video_id == track.video_id {
                video.playing = true;
                return Task::none();
            }
            let song = video.song.as_ref().map(|song| &song.video_id);
            if !video.playing && song == Some(&track.video_id) {
                return Task::none();
            }
        }
        let Some(reader) = self.reader() else {
            return Task::none();
        };
        self.video_generation += 1;
        let generation = self.video_generation;
        self.video = Some(Video {
            generation,
            video_id: track.video_id.clone(),
            song: None,
            playing: true,
            picture: Picture::Finding,
        });
        Task::perform(
            find_footage(reader, self.api.clone(), track),
            move |footage| Message::FootageFound(generation, footage),
        )
    }

    fn video_of(&mut self, generation: u64) -> Option<&mut Video> {
        self.video.as_mut().filter(|v| v.generation == generation)
    }

    pub(crate) fn footage_found(
        &mut self,
        generation: u64,
        footage: Result<Footage, String>,
    ) -> Task<Message> {
        let song = self.status.current.clone();
        let player = self.player.clone();
        let Some(video) = self.video_of(generation) else {
            return Task::none();
        };
        // The track may have changed while this was being looked up; the
        // next tick sees to the new one.
        let song = song.filter(|song| song.video_id == video.video_id);
        let (Some(song), Some(player)) = (song, player) else {
            return Task::none();
        };
        match footage {
            Ok(Footage::Own) => {}
            Ok(Footage::Other(track)) => {
                video.video_id = track.video_id.clone();
                video.song = Some(song);
                video.playing = false;
                player.send(Cmd::Swap(track));
            }
            Ok(Footage::Missing) => {
                video.picture = Picture::Missing("This song has no video");
                return Task::none();
            }
            Err(e) => {
                eprintln!("[video] {e}");
                video.picture = Picture::Missing("Couldn't look for a video");
                return Task::none();
            }
        }
        let (events, arriving) = mpsc::channel(1);
        let events = Mutex::new(events);
        let send = move |event: VideoEvent| {
            let Ok(mut events) = events.lock() else {
                return;
            };
            // A window that is behind skips pictures rather than queue them.
            // Once nobody listens, the thread is about to be told to stop.
            let _ = match event {
                VideoEvent::Frame(_) => events.try_send(event).is_ok(),
                VideoEvent::Failed(_) => block_on(events.send(event)).is_ok(),
            };
        };
        video.picture = Picture::Showing {
            watching: rt_player::watch(video.video_id.clone(), player, send),
            frame: None,
        };
        Task::run(arriving, move |event| {
            Message::VideoArrived(generation, event)
        })
    }

    pub(crate) fn video_arrived(&mut self, generation: u64, event: VideoEvent) {
        let Some(video) = self.video_of(generation) else {
            return;
        };
        match event {
            VideoEvent::Frame(new) => {
                if let Picture::Showing { frame, .. } = &mut video.picture {
                    *frame = Some(image::Handle::from_rgba(new.width, new.height, new.rgba));
                }
            }
            VideoEvent::Failed(e) => {
                eprintln!("[video] {}: {e}", video.video_id);
                video.picture = Picture::Missing("The video would not play");
            }
        }
    }

    /// The video's own sound would not load, so the song plays on.
    pub(crate) fn swap_failed(&mut self, video_id: &str) {
        if let Some(video) = self.video.as_mut().filter(|v| v.video_id == video_id)
            && let Some(song) = video.song.take()
        {
            video.video_id = song.video_id;
            video.playing = true;
            video.picture = Picture::Missing("The video would not play");
        }
    }

    pub(crate) fn set_fullscreen(&mut self, on: bool) -> Task<Message> {
        if on == self.fullscreen {
            return Task::none();
        }
        self.fullscreen = on;
        let mode = if on {
            iced::window::Mode::Fullscreen
        } else {
            iced::window::Mode::Windowed
        };
        iced::window::latest()
            .then(move |id| id.map_or_else(Task::none, |id| iced::window::set_mode(id, mode)))
    }
}

/// The picture, or what there is to say while there is none.
fn screen(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let caption = match app.video.as_ref().map(|video| &video.picture) {
        Some(Picture::Showing {
            frame: Some(frame), ..
        }) => {
            return image(frame.clone())
                .width(Fill)
                .height(Fill)
                .content_fit(ContentFit::Contain)
                .into();
        }
        Some(Picture::Showing { watching, .. }) => {
            format!(
                "Loading the video: {}…",
                load_stage_text(watching.progress())
            )
        }
        Some(Picture::Finding) => "Looking for the video…".to_string(),
        Some(Picture::Missing(why)) => why.to_string(),
        None => "Play a song to see its video".to_string(),
    };
    text(caption).size(14).color(p.text_dim).into()
}

/// The stage in video mode. Full screen it is the picture alone.
pub(crate) fn video_stage(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let radius = if app.fullscreen { 0.0 } else { 14.0 };
    let screen = container(screen(app))
        .center(Fill)
        .style(move |_t| container::Style {
            background: Some(Color::BLACK.into()),
            border: Border {
                radius: radius.into(),
                ..Border::default()
            },
            ..container::Style::default()
        });
    let mut screen = mouse_area(screen).on_double_click(Message::FullscreenToggled);
    if let Some(track) = &app.status.current {
        screen = screen.on_right_press(Message::MenuOpened(track.clone()));
    }
    if app.fullscreen {
        return screen.into();
    }
    let track = app.status.current.as_ref().map(|track| {
        column![
            text(track.title.clone()).size(15).color(p.text),
            text(track.artist.clone()).size(12).color(p.text_dim),
        ]
        .spacing(2)
    });
    let expand = icon_button(
        p,
        Icon::Expand,
        34.0,
        ButtonKind::Ghost,
        Message::FullscreenToggled,
    );
    let header = row![mode_pills(app), track, space::horizontal(), expand]
        .spacing(20)
        .align_y(Alignment::Center);
    column![header, screen]
        .spacing(10)
        .padding([8, 20])
        .width(Fill)
        .height(Fill)
        .into()
}
