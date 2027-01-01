//! The Home and Explore stages: shelves of cards in horizontal scrollers,
//! the mood strip above Home, and the header of whatever was drilled into.
//!
//! Style rule as in `view`: closures capture only `p: &'static Palette`
//! (and Copy values), never the app borrow.

use crate::feed_model::{self, Viewport};
use crate::icons::Icon;
use crate::theme::{self, Palette};
use crate::view::{ButtonKind, icon_button, text_button};
use crate::{BzvibsApp, Message, Section};
use iced::widget::image::Image;
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::text::Wrapping;
use iced::widget::{Stack, button, column, container, row, scrollable, space, text};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Fill, Length,
    alignment::{Horizontal, Vertical},
};
use rt_api::{Action, Card, CardKind, Layout, Shape, Shelf, Trend};

/// Scroller id of the stage's own vertical scroller.
pub const FEED_SCROLLER: &str = "feed";

// Card sizes in logical pixels. A wide card is 16:9; a title gets two lines
// and the line under it one, the rest clipped.
const CARD: f32 = 148.0;
const WIDE: f32 = 236.0;
const WIDE_HEIGHT: f32 = 133.0;
const CIRCLE: f32 = 112.0;
const TITLE_HEIGHT: f32 = 34.0;
const LINE_HEIGHT: f32 = 17.0;
/// Chart songs are laid out four to a column, as the charts are.
const ROWS_PER_COLUMN: usize = 4;
const COLUMN_WIDTH: f32 = 268.0;
const COLUMN_ROW_HEIGHT: f32 = 48.0;
const LIST_ROW_HEIGHT: f32 = 52.0;

fn feed_of(app: &BzvibsApp, section: Section) -> Option<&feed_model::Feed> {
    match section {
        Section::Home => Some(&app.home),
        Section::Explore => Some(&app.explore),
        _ => None,
    }
}

/// The stage: a header when a page was drilled into, the mood strip on
/// Home, then the shelves, in one vertical scroller that brings further
/// shelves in as its end comes near.
pub fn feed_stage(app: &BzvibsApp, section: Section) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let Some(feed) = feed_of(app, section) else {
        return row![].into();
    };
    let Some(page) = feed.current() else {
        // Not opened yet (it is waiting for the account): say so, rather
        // than show nothing.
        return text("Loading…").size(12).color(p.text_dim).into();
    };
    let generation = feed.generation();
    let mut body = column![].width(Fill).spacing(20);

    if feed.depth() > 1 {
        body = body.push(
            row![
                text_button(
                    p,
                    "‹ Back".into(),
                    ButtonKind::Ghost,
                    true,
                    Message::FeedBack,
                ),
                text(page.title.clone()).size(20).color(p.text),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        );
    }
    if section == Section::Home && !page.chips.is_empty() {
        let moods: Vec<String> = page.chips.iter().map(|chip| chip.title.clone()).collect();
        body = body.push(mood_strip(p, moods, page.mood));
    }
    if let Some(error) = &feed.error {
        body = body.push(
            row![
                clipped(
                    format!("Couldn't load this page: {error}"),
                    12.0,
                    p.accent,
                    LINE_HEIGHT * 2.0,
                ),
                text_button(
                    p,
                    "Try again".into(),
                    ButtonKind::Ghost,
                    true,
                    Message::FeedRetry,
                ),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        );
    }
    if page.loading && page.is_empty() && feed.error.is_none() {
        body = body.push(text("Loading…").size(12).color(p.text_dim));
    } else if page.is_empty() && feed.error.is_none() {
        body = body.push(text("Nothing here yet.").size(12).color(p.text_dim));
    }

    let mut shelves = column![].spacing(26);
    for (index, shelf) in page.shelves.iter().enumerate() {
        shelves = shelves.push(shelf_view(app, p, generation, index, shelf));
    }
    if page.loading_more {
        shelves = shelves.push(text("Loading more…").size(11).color(p.text_dim));
    }
    body = body.push(shelves);

    scrollable(body.padding([8.0, 24.0]))
        .id(FEED_SCROLLER)
        .width(Fill)
        .height(Fill)
        .on_scroll(|viewport| Message::FeedScrolled {
            offset: viewport.absolute_offset().y,
            view: viewport.bounds().height,
            content: viewport.content_bounds().height,
        })
        .into()
}

/// The mood strip: one chip per mood, scrolling sideways. The chip in force
/// shows as primary; pressing it again goes back to the default feed.
fn mood_strip(
    p: &'static Palette,
    moods: Vec<String>,
    chosen: Option<usize>,
) -> Element<'static, Message> {
    let mut chips = row![].spacing(8);
    for (index, mood) in moods.into_iter().enumerate() {
        let active = chosen == Some(index);
        chips = chips.push(text_button(
            p,
            mood,
            if active {
                ButtonKind::Primary
            } else {
                ButtonKind::Secondary
            },
            true,
            Message::MoodChosen(index),
        ));
    }
    scrollable(chips.padding([2, 2]))
        .direction(Direction::Horizontal(
            Scrollbar::new().width(4).scroller_width(4),
        ))
        .width(Fill)
        .into()
}

/// A shelf: its header (title, the line under it, **More**, `<` `>`) and its
/// cards in the layout the page asked for.
fn shelf_view(
    app: &BzvibsApp,
    p: &'static Palette,
    generation: u64,
    index: usize,
    shelf: &Shelf,
) -> Element<'static, Message> {
    let mut shelf_column = column![].width(Fill).spacing(10);
    if !shelf.title.is_empty() || shelf.more.is_some() {
        let mut heading = row![].spacing(8).align_y(Alignment::Center);
        if let Some(avatar) = &shelf.avatar {
            heading = heading.push(artwork_box(
                app,
                Some(avatar.as_str()),
                34.0,
                34.0,
                Shape::Circle,
            ));
        }
        if !shelf.title.is_empty() || !shelf.subtitle.is_empty() {
            let mut title_column = column![].spacing(2);
            if !shelf.title.is_empty() {
                title_column = title_column.push(text(shelf.title.clone()).size(15).color(p.text));
            }
            if !shelf.subtitle.is_empty() {
                title_column =
                    title_column.push(text(shelf.subtitle.clone()).size(10).color(p.text_dim));
            }
            heading = heading.push(title_column);
        }
        heading = heading.push(space::horizontal().width(Fill));
        if shelf.more.is_some() {
            heading = heading.push(text_button(
                p,
                "More".into(),
                ButtonKind::Ghost,
                true,
                Message::MorePressed(generation, index),
            ));
        }
        // `<` `>` only make sense for a shelf that scrolls sideways.
        if shelf.layout == Layout::Carousel && shelf.items.len() > 1 {
            let id = feed_model::shelf_id(generation, index);
            for (forward, shape) in [(false, Icon::Back), (true, Icon::Forward)] {
                let paging = id.clone();
                heading = heading.push(icon_button(
                    p,
                    shape,
                    28.0,
                    ButtonKind::Secondary,
                    Message::ShelfPaged {
                        shelf: paging,
                        forward,
                    },
                ));
            }
        }
        shelf_column = shelf_column.push(heading);
    }
    shelf_column = shelf_column.push(shelf_body(app, p, generation, index, shelf));
    shelf_column.into()
}

fn shelf_body(
    app: &BzvibsApp,
    p: &'static Palette,
    generation: u64,
    index: usize,
    shelf: &Shelf,
) -> Element<'static, Message> {
    let id = feed_model::shelf_id(generation, index);
    match shelf.layout {
        Layout::Carousel => {
            // Songs with their chart position go four to a column.
            if shelf.items.iter().any(|card| card.rank.is_some()) {
                let mut columns = row![].spacing(12);
                for (first, rows) in shelf.items.chunks(ROWS_PER_COLUMN).enumerate() {
                    let mut body = column![].spacing(2);
                    for (offset, card) in rows.iter().enumerate() {
                        body = body.push(row_card(
                            app,
                            generation,
                            index,
                            first * ROWS_PER_COLUMN + offset,
                            card,
                            Some(COLUMN_WIDTH),
                            COLUMN_ROW_HEIGHT,
                        ));
                    }
                    columns = columns.push(body.width(Length::Fixed(COLUMN_WIDTH)));
                }
                return scroller(columns, id);
            }
            let mut cards = row![].spacing(12);
            for (card_index, card) in shelf.items.iter().enumerate() {
                cards = cards.push(card_view(app, p, generation, index, card_index, card));
            }
            scroller(cards, id)
        }
        Layout::Grid => {
            // Four big tiles across, as Explore opens with; more means a
            // directory of moods, six to a row.
            let tiles = shelf.items.len();
            let per_row = if tiles <= 4 { tiles.max(1) } else { 6 };
            let mut grid = column![].spacing(10);
            for row_items in shelf.items.chunks(per_row) {
                let mut row_view = row![].spacing(10);
                for card in row_items {
                    row_view = row_view.push(tile_view(p, generation, index, card, tiles > 4));
                }
                grid = grid.push(row_view.width(Fill));
            }
            grid.into()
        }
        Layout::List => {
            let mut rows = column![].spacing(2).width(Fill);
            for (card_index, card) in shelf.items.iter().enumerate() {
                rows = rows.push(row_card(
                    app,
                    generation,
                    index,
                    card_index,
                    card,
                    None,
                    LIST_ROW_HEIGHT,
                ));
            }
            rows.into()
        }
        Layout::Text => match shelf.items.first() {
            Some(text_card) => container(
                text(text_card.title.clone())
                    .size(12)
                    .color(p.text_dim)
                    .wrapping(Wrapping::Word),
            )
            .width(Fill)
            .padding([4, 0])
            .into(),
            None => row![].into(),
        },
    }
}

/// A horizontal scroller that reports where it is, so its `<` `>` know how
/// far to page.
fn scroller(
    content: impl Into<Element<'static, Message>>,
    id: String,
) -> Element<'static, Message> {
    let reporting = id.clone();
    scrollable(
        container(content.into())
            .padding([2, 2])
            .width(Length::Shrink),
    )
    .direction(Direction::Horizontal(
        Scrollbar::new().width(6).scroller_width(6),
    ))
    .id(id)
    .width(Fill)
    .on_scroll(move |viewport| Message::ShelfScrolled {
        shelf: reporting.clone(),
        viewport: Viewport {
            offset: viewport.absolute_offset().x,
            view: viewport.bounds().width,
            content: viewport.content_bounds().width,
        },
    })
    .into()
}

/// A card that is a song or a video has its menu on the right mouse button.
fn with_menu_of(
    card: &Card,
    content: button::Button<'static, Message>,
) -> Element<'static, Message> {
    match &card.track {
        Some(track) => crate::menu::with_menu(content, track),
        None => content.into(),
    }
}

/// The message a card sends when pressed, if it leads anywhere.
fn press(generation: u64, shelf: usize, index: usize, card: &Card) -> Option<Message> {
    matches!(card.action, Action::Play | Action::Browse(_))
        .then_some(Message::CardPressed(generation, shelf, index))
}

/// Text with as many lines as fit in `height`; the rest is cut off, so one
/// long title never pushes its neighbours about.
pub(crate) fn clipped(
    line: String,
    size: f32,
    color: Color,
    height: f32,
) -> Element<'static, Message> {
    Stack::new()
        .push(
            text(line)
                .size(size)
                .color(color)
                .wrapping(Wrapping::Word)
                .width(Fill),
        )
        .width(Fill)
        .height(Length::Fixed(height))
        .clip(true)
        .into()
}

/// A card: the artwork on top, a title and a line under it.
fn card_view(
    app: &BzvibsApp,
    p: &'static Palette,
    generation: u64,
    shelf: usize,
    index: usize,
    card: &Card,
) -> Element<'static, Message> {
    if card.kind == CardKind::Button {
        return tile_view(p, generation, shelf, card, false);
    }
    let (art_width, art_height, width) = match card.shape {
        Shape::Wide => (WIDE, WIDE_HEIGHT, WIDE + 8.0),
        Shape::Circle => (CIRCLE, CIRCLE, CIRCLE + 8.0),
        Shape::Square => (CARD, CARD, CARD + 8.0),
    };
    let round = card.shape == Shape::Circle;
    let card_bg = p.bg_card;
    let mut body = column![]
        .width(Length::Fixed(width))
        .spacing(5)
        .align_x(if round {
            Horizontal::Center
        } else {
            Horizontal::Left
        });
    body = body.push(
        container(artwork_box(
            app,
            card.artwork.as_deref(),
            art_width,
            art_height,
            card.shape,
        ))
        .width(Length::Fill)
        .align_x(Horizontal::Center)
        .style(move |_theme| container::Style {
            background: Some(Background::Color(card_bg)),
            border: Border {
                radius: 10.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        }),
    );
    body = body.push(clipped(card.title.clone(), 12.0, p.text, TITLE_HEIGHT));
    if let Some(release) = &card.release {
        body = body.push(text(release.clone()).size(9).color(p.accent));
    }
    if card.explicit {
        body = body.push(
            container(text("E").size(9).color(p.text))
                .padding([0, 4])
                .style(move |_theme| container::Style {
                    border: Border {
                        radius: 2.0.into(),
                        color: p.text_dim,
                        width: 1.0,
                    },
                    ..container::Style::default()
                }),
        );
    }
    body = body.push(clipped(
        card.subtitle.clone(),
        10.0,
        p.text_dim,
        LINE_HEIGHT,
    ));
    let pressed = button(body)
        .on_press_maybe(press(generation, shelf, index, card))
        .padding(4)
        .style(move |_theme, status| button::Style {
            background: Some(if status == button::Status::Hovered {
                Background::Color(p.bg_card)
            } else {
                Background::Color(Color::TRANSPARENT)
            }),
            border: Border {
                radius: 12.0.into(),
                ..Border::default()
            },
            text_color: p.text,
            ..button::Style::default()
        });
    with_menu_of(card, pressed)
}

/// A labelled, coloured tile: a category, a mood, or one of Explore's four.
fn tile_view(
    p: &'static Palette,
    generation: u64,
    shelf: usize,
    card: &Card,
    small: bool,
) -> Element<'static, Message> {
    let stripe = stripe_color(card.color).unwrap_or(p.accent);
    let height = if small { 56.0 } else { 92.0 };
    let content = row![
        container(space::horizontal())
            .width(5.0)
            .height(height)
            .style(move |_theme| container::Style {
                background: Some(Background::Color(stripe)),
                ..container::Style::default()
            }),
        clipped(
            card.title.clone(),
            if small { 12.0 } else { 14.0 },
            p.text,
            34.0,
        ),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .padding([0, 10]);
    button(content)
        .on_press_maybe(press(generation, shelf, 0, card))
        .width(Fill)
        .height(height)
        .padding(0)
        .style(move |_theme, status| button::Style {
            background: Some(Background::Color(if status == button::Status::Hovered {
                p.bg_card_active
            } else {
                p.bg_card
            })),
            border: Border {
                radius: 10.0.into(),
                color: p.bg_card_active,
                width: 1.0,
            },
            text_color: p.text,
            ..button::Style::default()
        })
        .into()
}

/// A mood's stripe as YouTube files it: a 32-bit colour, alpha first.
/// `None` when the tile came with no colour of its own.
fn stripe_color(argb: Option<u32>) -> Option<Color> {
    let color = argb?;
    Some(Color::from_rgba8(
        ((color >> 16) & 0xFF) as u8,
        ((color >> 8) & 0xFF) as u8,
        (color & 0xFF) as u8,
        ((color >> 24) & 0xFF) as u8 as f32 / 255.0,
    ))
}

/// A compact track row: rank and movement, artwork, title and the line
/// under it. `width` fixed puts it in a column of a carousel; unset lets it
/// fill a list.
fn row_card(
    app: &BzvibsApp,
    generation: u64,
    shelf: usize,
    index: usize,
    card: &Card,
    width: Option<f32>,
    height: f32,
) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let mut content = row![].spacing(8).align_y(Alignment::Center);
    if let Some(rank) = card.rank {
        // Rising, falling, or holding: green up, red down, a grey dot.
        let (trend, color) = match rank.trend {
            Some(Trend::Up) => ("▲", Color::from_rgb8(0x4C, 0xC3, 0x6C)),
            Some(Trend::Down) => ("▼", Color::from_rgb8(0xE5, 0x6B, 0x6B)),
            Some(Trend::Same) | None => ("•", p.text_dim),
        };
        content = content.push(
            column![
                text(rank.position.to_string()).size(12).color(p.text),
                text(trend).size(9).color(color),
            ]
            .spacing(0)
            .width(Length::Fixed(24.0))
            .align_x(Horizontal::Center),
        );
    }
    content = content.push(artwork_box(
        app,
        card.artwork.as_deref(),
        40.0,
        40.0,
        Shape::Square,
    ));
    content = content.push(
        column![
            clipped(card.title.clone(), 12.0, p.text, LINE_HEIGHT),
            clipped(card.subtitle.clone(), 10.0, p.text_dim, LINE_HEIGHT),
        ]
        .spacing(2)
        .width(Fill),
    );
    if card.explicit {
        content = content.push(text("E").size(9).color(p.text_dim));
    }
    let pressed = button(content)
        .on_press_maybe(press(generation, shelf, index, card))
        .width(width.map_or(Fill, Length::Fixed))
        .height(height)
        .padding([4, 8])
        .style(move |_theme, status| button::Style {
            background: Some(if status == button::Status::Hovered {
                Background::Color(p.bg_card_active)
            } else {
                Background::Color(Color::TRANSPARENT)
            }),
            border: Border {
                radius: 8.0.into(),
                ..Border::default()
            },
            text_color: p.text,
            ..button::Style::default()
        });
    with_menu_of(card, pressed)
}

/// The picture for a URL at the size shown, or a plain block while it is
/// on its way (or never coming).
fn artwork_box(
    app: &BzvibsApp,
    url: Option<&str>,
    width: f32,
    height: f32,
    shape: Shape,
) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let corner = if shape == Shape::Circle {
        width / 2.0
    } else {
        8.0
    };
    if let Some(handle) = app.artwork.get(url) {
        return Image::new(handle.clone())
            .width(width)
            .height(height)
            .content_fit(ContentFit::Cover)
            .border_radius(corner)
            .into();
    }
    container(
        text(if shape == Shape::Circle { "♪" } else { "" })
            .size(16)
            .color(p.text_dim),
    )
    .width(width)
    .height(height)
    .align_x(Horizontal::Center)
    .align_y(Vertical::Center)
    .style(move |_theme| container::Style {
        background: Some(Background::Color(p.bg_card_active)),
        border: Border {
            radius: corner.into(),
            ..Border::default()
        },
        ..container::Style::default()
    })
    .into()
}
