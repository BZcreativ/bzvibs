//! The lyric pane of the right panel: the lines of the track on show, the
//! one being sung picked out, and the pane kept centred on it unless the
//! user is reading ahead.
//!
//! Style rule as in `view`: closures capture only `p: &'static Palette`
//! (and Copy values), never the app borrow.

use crate::lyrics_sync::{PAD, ROW_HEIGHT};
use crate::theme::{self, Palette};
use crate::view::{ButtonKind, pill_border, text_button};
use crate::{BzvibsApp, Message};
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::Wrapping;
use iced::widget::{Stack, button, column, container, row, scrollable, space, text};
use iced::{
    Alignment, Background, Border, Color, Element, Fill, Length,
    alignment::{Horizontal, Vertical},
};

/// Scroller id of the pane, so it can be scrolled to a line.
pub const LYRICS_SCROLLER: &str = "lyrics";

/// The nudge buttons move the timing by this much.
pub const NUDGE_MS: i64 = 500;

/// The lyrics on show, if a track's have arrived.
fn shown(app: &BzvibsApp) -> Option<&crate::LyricsState> {
    app.lyrics.as_ref()
}

pub fn lyrics_pane(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let Some(state) = shown(app) else {
        return empty(p, "Play something to see lyrics");
    };
    let Some(lyrics) = &state.lyrics else {
        return empty(p, "No lyrics for this track");
    };

    let mut header = row![].spacing(8).align_y(Alignment::Center);
    header = header.push(text(lyrics.source.clone()).size(10).color(p.text_dim));
    if lyrics.is_synced() {
        // The timing can be moved against the audio, half a second at a
        // time, when a track's intro differs from what the lyrics assume.
        for (glyph, delta) in [("−0.5s", -NUDGE_MS), ("+0.5s", NUDGE_MS)] {
            header = header.push(
                button(text(glyph).size(10))
                    .on_press(Message::LyricsNudged(delta))
                    .padding([1, 6])
                    .style(move |_theme, _status| button::Style {
                        background: Some(Background::Color(p.bg_card)),
                        border: pill_border(p.bg_card_active),
                        text_color: p.text_dim,
                        ..button::Style::default()
                    }),
            );
        }
        if lyrics.offset_ms != 0 {
            header = header.push(
                text(format!("{:+.1}s", lyrics.offset_ms as f32 / 1000.0))
                    .size(10)
                    .color(p.accent),
            );
        }
        if app.lyric_scroll.is_held(std::time::Instant::now()) {
            header = header.push(space::horizontal().width(Fill));
            header = header.push(text_button(
                p,
                "Sync".into(),
                ButtonKind::Primary,
                true,
                Message::LyricsResync,
            ));
        }
    } else {
        header = header.push(badge(p, "Unsynced lyrics"));
    }

    let Some(lines) = &lyrics.timed else {
        // Plain text: read at your own pace, nothing to follow.
        let body = scrollable(
            container(
                text(lyrics.plain.clone())
                    .size(13)
                    .color(p.text)
                    .wrapping(Wrapping::Word)
                    .width(Fill)
                    .line_height(1.5),
            )
            .width(Fill)
            .padding([PAD, 4.0]),
        )
        .width(Fill)
        .height(Fill);
        return column![header, body].spacing(8).into();
    };

    let active = app.lyric_line;
    let mut list = column![].width(Fill).padding([PAD, 0.0]);
    for (index, line) in lines.iter().enumerate() {
        list = list.push(lyric_line(p, index, &line.text, active == Some(index)));
    }
    let pane = scrollable(list)
        .id(LYRICS_SCROLLER)
        .width(Fill)
        .height(Fill)
        .direction(Direction::Vertical(
            Scrollbar::new().width(6).scroller_width(6),
        ))
        .on_scroll(|viewport| Message::LyricsScrolled {
            offset: viewport.absolute_offset().y,
            view: viewport.bounds().height,
        });
    column![header, pane].spacing(6).into()
}

fn badge(p: &'static Palette, label: &str) -> Element<'static, Message> {
    container(text(label.to_string()).size(10).color(p.text_dim))
        .padding([1, 8])
        .style(move |_theme| container::Style {
            background: Some(Background::Color(p.bg_card)),
            border: pill_border(p.bg_card_active),
            ..container::Style::default()
        })
        .into()
}

/// One line of the lyrics: a row of a fixed height, so where any line sits
/// is known without measuring. The sung line is larger and in full colour;
/// the rest are dimmed. Pressing a line jumps to it.
fn lyric_line(
    p: &'static Palette,
    index: usize,
    line: &str,
    sung: bool,
) -> Element<'static, Message> {
    let mut row = row![].spacing(8).align_y(Alignment::Center);
    if sung {
        row = row.push(
            text("♪")
                .size(13)
                .color(p.accent)
                .width(Length::Fixed(12.0)),
        );
    } else {
        row = row.push(space::horizontal().width(Length::Fixed(12.0)));
    }
    row = row.push(
        Stack::new()
            .push(
                // Centred in its row, so a short line does not leave all
                // its room underneath.
                container(
                    text(words(line).to_string())
                        .size(if sung { 15 } else { 13 })
                        .color(if sung { p.text } else { p.text_dim })
                        .wrapping(Wrapping::Word)
                        .width(Fill),
                )
                .width(Fill)
                .height(Fill)
                .align_y(Vertical::Center),
            )
            .width(Fill)
            .height(Length::Fixed(ROW_HEIGHT - 8.0))
            .clip(true),
    );
    button(row)
        .on_press(Message::LyricsLinePressed(index))
        .width(Fill)
        .height(ROW_HEIGHT)
        .padding([0, 6])
        .style(move |_theme, status| button::Style {
            background: Some(if sung {
                Background::Color(p.bg_card_active)
            } else if status == button::Status::Hovered {
                Background::Color(p.bg_card)
            } else {
                Background::Color(Color::TRANSPARENT)
            }),
            border: Border {
                radius: 8.0.into(),
                ..Border::default()
            },
            text_color: if sung { p.text } else { p.text_dim },
            ..button::Style::default()
        })
        .into()
}

/// What a row shows. An empty line only marks an instrumental, so it gets a
/// few notes: something to read where the gap is and to light while it plays.
fn words(line: &str) -> std::borrow::Cow<'_, str> {
    if line.trim().is_empty() {
        std::borrow::Cow::Borrowed("♪ ♪ ♪")
    } else {
        std::borrow::Cow::Borrowed(line)
    }
}

fn empty(p: &'static Palette, line: &str) -> Element<'static, Message> {
    container(text(line.to_string()).size(12).color(p.text_dim))
        .width(Fill)
        .height(Fill)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center)
        .into()
}
