//! The bzvibs shell per the concept boards: one skeleton, three theme
//! palettes. Left sidebar (brand, nav, playlists), centered search pill,
//! Song/Video mode pills above the visualizer stage, right panel with
//! up-next chips and queue rows, bottom transport bar with a round play
//! button and thin accent sliders.
//!
//! Style rule: closures capture only `p: &'static Palette` (and Copy
//! booleans), never the app borrow, so widgets stay 'static.

use crate::list::ListKind;
use crate::theme::{self, Palette};
use crate::{AuthState, BzvibsApp, Message, Related, RightTab, Section};

use iced::widget::slider::{Handle, HandleShape, Rail};
use iced::widget::text::Wrapping;
use iced::widget::{
    Stack, button, checkbox, column, container, pick_list, progress_bar, row, scrollable, slider,
    space, text, text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Fill, Length};
use rt_player::{LoadProgress, LoadStage, TransportState};

fn luminance(c: Color) -> f32 {
    0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
}

/// Text color that stays readable on the accent (volt's lime needs dark).
fn on_accent(p: &Palette) -> Color {
    if luminance(p.accent) > 0.62 {
        p.bg_base
    } else {
        Color::WHITE
    }
}

/// The load stage as words, in the playback bar and the stage caption
/// alike: "resolving", "fetching 42%", "fetching", "decoding".
fn load_stage_text(progress: LoadProgress) -> String {
    match progress.stage {
        LoadStage::Resolving => "resolving".to_string(),
        LoadStage::Fetching => match progress.frac {
            Some(f) => format!("fetching {}%", (f * 100.0).round() as u32),
            None => "fetching".to_string(),
        },
        LoadStage::Decoding => "decoding".to_string(),
    }
}

/// Triangle wave 0→1→0 over ~1.2 s, driven by the 20 fps tick, so an
/// unknown-progress load (resolving, decoding, no total) visibly moves.
fn pulse(tick_no: u64) -> f32 {
    let phase = (tick_no % 24) as f32 / 24.0;
    1.0 - (phase * 2.0 - 1.0).abs()
}

fn accent_gradient(p: &Palette) -> Background {
    Background::Gradient(
        iced::gradient::Linear::new(std::f32::consts::FRAC_PI_4)
            .add_stop(0.0, p.accent)
            .add_stop(1.0, p.accent_soft)
            .into(),
    )
}

pub(crate) fn pill_border(color: Color) -> Border {
    Border {
        radius: 999.0.into(),
        color,
        width: 1.0,
    }
}

// ---------- shared button design system ----------
// Four kinds, one geometry: primary (accent gradient, strong actions),
// secondary (card fill, visible actions), ghost (transparent, tertiary),
// destructive-adjacent actions use secondary with dim text. All get hover
// brightening and consistent padding; disabled is dim text on transparent.

const BTN_PAD: [f32; 2] = [6.0, 14.0];

pub(crate) fn text_button(
    p: &'static Palette,
    label: String,
    kind: ButtonKind,
    enabled: bool,
    msg: Message,
) -> button::Button<'static, Message> {
    button(text(label).size(12))
        .on_press_maybe(enabled.then_some(msg))
        .padding(BTN_PAD)
        .style(move |_t, status| {
            let hovered = status == button::Status::Hovered;
            let disabled = !enabled;
            let (bg, fg) = match kind {
                ButtonKind::Primary => (
                    if disabled {
                        p.bg_card
                    } else if hovered {
                        p.accent_soft
                    } else {
                        p.accent
                    },
                    on_accent(p),
                ),
                ButtonKind::Secondary => {
                    if disabled {
                        (p.bg_card, p.text_dim)
                    } else if hovered {
                        (p.bg_card_active, p.text)
                    } else {
                        (p.bg_card, p.text)
                    }
                }
                ButtonKind::Ghost => {
                    if disabled {
                        (Color::TRANSPARENT, p.text_dim)
                    } else if hovered {
                        (p.bg_card, p.text)
                    } else {
                        (Color::TRANSPARENT, p.text_dim)
                    }
                }
            };
            button::Style {
                background: Some(Background::Color(bg)),
                border: match kind {
                    ButtonKind::Primary => Border {
                        radius: 999.0.into(),
                        ..Border::default()
                    },
                    ButtonKind::Secondary | ButtonKind::Ghost => pill_border(if disabled {
                        p.bg_card
                    } else {
                        p.bg_card_active
                    }),
                },
                text_color: fg,
                ..button::Style::default()
            }
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    Primary,
    Secondary,
    Ghost,
}

// ---------- sidebar ----------

fn sidebar(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let brand = row![
        text("▮▮▮")
            .size(14)
            .color(p.accent)
            .font(iced::Font::MONOSPACE),
        text("bzvibs").size(20).color(p.text),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let nav = ["Home", "Explore", "Library", "Equalizer", "Settings"];
    let sections = [
        Section::Home,
        Section::Explore,
        Section::Library,
        Section::Equalizer,
        Section::Settings,
    ];
    let mut nav_col = column![].spacing(4);
    for (label, section) in nav.iter().zip(sections) {
        let active = app.section == section;
        let msg = Message::NavSelected(section);
        let pill = button(text(label.to_string()).size(14))
            .on_press(msg)
            .width(Fill)
            .padding([6, 12])
            .style(move |_t, _s| button::Style {
                background: Some(if active {
                    accent_gradient(p)
                } else {
                    Background::Color(Color::TRANSPARENT)
                }),
                border: Border {
                    radius: 12.0.into(),
                    ..Border::default()
                },
                text_color: if active { on_accent(p) } else { p.text_dim },
                ..button::Style::default()
            });
        nav_col = nav_col.push(pill);
    }

    let new_playlist = text_button(
        p,
        "+ New playlist".into(),
        ButtonKind::Secondary,
        true,
        Message::NewPlaylistModal(true),
    )
    .width(Fill);

    // Google account section per the concept brief: prominent sign-in pill
    // when signed out; account state, your playlists, and disconnect when
    // signed in.
    let mut auth_col = column![].spacing(4).padding([4, 0]);
    match &app.auth {
        AuthState::SignedOut => {
            let sign_in = button(text("Sign in with Google").size(13))
                .on_press(Message::AuthStartPressed)
                .padding([8, 12])
                .width(Fill)
                .style(move |_t, _s| button::Style {
                    background: Some(accent_gradient(p)),
                    border: Border {
                        radius: 12.0.into(),
                        ..Border::default()
                    },
                    text_color: on_accent(p),
                    ..button::Style::default()
                });
            auth_col = auth_col.push(sign_in);
        }
        AuthState::AwaitingUser {
            user_code,
            verification_url,
        } => {
            auth_col = auth_col.push(
                column![
                    text("Open in your browser:").size(10).color(p.text_dim),
                    text(verification_url.clone()).size(10).color(p.text),
                    text("and enter this code:").size(10).color(p.text_dim),
                    text(user_code.clone()).size(16).color(p.accent),
                    text("waiting for you to finish…")
                        .size(10)
                        .color(p.text_dim),
                ]
                .spacing(2),
            );
        }
        AuthState::Unreachable => {
            auth_col = auth_col.push(
                column![
                    text("Couldn't connect to your account")
                        .size(11)
                        .color(p.text_dim),
                    row![
                        text_button(
                            p,
                            "Retry".into(),
                            ButtonKind::Primary,
                            true,
                            Message::AuthRetryPressed,
                        ),
                        text_button(
                            p,
                            "Disconnect".into(),
                            ButtonKind::Ghost,
                            true,
                            Message::AuthDisconnectPressed,
                        ),
                    ]
                    .spacing(6),
                ]
                .spacing(6),
            );
        }
        AuthState::SignedIn { playlists } => {
            auth_col = auth_col.push(text("● Signed in").size(11).color(p.accent));
            let mut list = column![].spacing(4);
            // Liked music is pinned above the playlists, whatever the
            // library listing calls it (and whether it lists it at all).
            let liked_active = app.list.is_liked();
            let liked = button(
                row![
                    text("♥")
                        .size(12)
                        .color(if liked_active { on_accent(p) } else { p.accent }),
                    text("Liked music").size(11),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::LikedClicked)
            .width(Fill)
            .padding([3, 8])
            .style(sidebar_row_style(p, liked_active));
            list = list.push(liked);
            let owned: Vec<_> = playlists
                .iter()
                .filter(|pl| !crate::list::is_liked_playlist(&pl.id))
                .collect();
            if owned.is_empty() {
                // Honest copy: sign-in already verified the session, so
                // empty really means empty — not "still loading".
                list = list.push(text("  no playlists yet").size(11).color(p.text_dim));
            }
            for pl in owned {
                let id = pl.id.clone();
                let title = pl.title.clone();
                let count = pl.track_count.clone();
                let pl_btn = button(
                    column![text(title).size(11), text(count).size(9).color(p.text_dim),]
                        .spacing(0),
                )
                .on_press(Message::PlaylistClicked(id))
                .width(Fill)
                .padding([3, 8])
                .style(sidebar_row_style(p, false));
                list = list.push(pl_btn);
            }
            // The auth column flexes to the sidebar's leftover height so
            // only the playlist rows scroll; "● Signed in" above and
            // Disconnect below stay pinned.
            auth_col = auth_col
                .height(Fill)
                .push(scrollable(list).width(Fill).height(Fill));
            let disconnect = button(text("Disconnect".to_string()).size(11))
                .on_press(Message::AuthDisconnectPressed)
                .padding([4, 10])
                .style(move |_t, _s| button::Style {
                    border: pill_border(p.text_dim),
                    text_color: p.text_dim,
                    ..button::Style::default()
                });
            auth_col = auth_col.push(disconnect);
        }
    }

    let mut playlists = column![text("Playlists").size(11).color(p.text_dim)].spacing(2);
    if !matches!(app.auth, AuthState::SignedIn { .. }) {
        // Before sign-in these are real starter mixes: each runs its search
        // and loads the queue, so the sidebar is never inert.
        for (label, query) in crate::STARTER_MIXES {
            let q = query.to_string();
            let b = button(text(format!("  {label}")).size(12))
                .on_press(Message::MoodSearch(q))
                .width(Fill)
                .padding([2, 6])
                .style(sidebar_row_style(p, false));
            playlists = playlists.push(b);
        }
    }

    column![brand, nav_col, auth_col, new_playlist, playlists]
        .spacing(10)
        .padding(16)
        .width(Fill)
        .height(Fill)
        .into()
}

/// A sidebar row: a playlist, a starter mix, or the pinned Liked music entry
/// when `active` is set.
fn sidebar_row_style(
    p: &'static Palette,
    active: bool,
) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_theme, status| button::Style {
        background: Some(if active {
            accent_gradient(p)
        } else if status == button::Status::Hovered {
            Background::Color(p.bg_card)
        } else {
            Background::Color(Color::TRANSPARENT)
        }),
        border: Border {
            radius: 8.0.into(),
            ..Border::default()
        },
        text_color: if active { on_accent(p) } else { p.text },
        ..button::Style::default()
    }
}

/// Resolve a palette back to its &'static slot for move closures.
fn palette_of(p: &Palette) -> &'static Palette {
    theme::at(
        theme::THEMES
            .iter()
            .position(|x| x.name == p.name)
            .unwrap_or(0),
    )
}

// ---------- top bar ----------

fn topbar(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let query = app.search_query.clone();
    let search = text_input("Search songs, albums, artists, podcasts…", &query)
        .id(crate::SEARCH_INPUT_ID.to_string())
        .on_input(Message::SearchQueryChanged)
        .on_submit(Message::SearchSubmitted)
        .size(13)
        .padding([8, 16])
        .style(move |_t, _s| text_input::Style {
            background: Color::from_rgba(0.0, 0.0, 0.0, 0.35).into(),
            border: pill_border(p.bg_card_active),
            icon: p.text_dim,
            placeholder: p.text_dim,
            value: p.text,
            selection: p.accent,
        });

    let theme_label = format!("◑ {}", p.name);
    let theme_button = button(text(theme_label).size(12))
        .on_press(Message::ThemeCycled)
        .padding([6, 12])
        .style(move |_t, _s| button::Style {
            border: pill_border(p.bg_card_active),
            text_color: p.text_dim,
            ..button::Style::default()
        });

    let style = pick_list(
        app.styles.clone(),
        None::<crate::Style>,
        Message::StyleSelected,
    )
    .placeholder("Browse by style")
    .text_size(12)
    .padding([7, 14]);

    row![search, style, theme_button]
        .spacing(8)
        .padding([8, 16])
        .width(Fill)
        .align_y(Alignment::Center)
        .into()
}

// ---------- center stage ----------

fn mode_pills(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let song = button(text("Song").size(12))
        .padding([5, 16])
        .style(move |_t, _s| button::Style {
            background: Some(accent_gradient(p)),
            border: Border {
                radius: 999.0.into(),
                ..Border::default()
            },
            text_color: on_accent(p),
            ..button::Style::default()
        });
    let video = button(text("Video").size(12))
        .padding([5, 16])
        .style(move |_t, _s| button::Style {
            border: pill_border(p.bg_card_active),
            text_color: p.text_dim,
            ..button::Style::default()
        });
    // Honest disabled affordance: no press handler, caption explains why.
    row![
        song,
        video,
        text("video mode is a later milestone")
            .size(10)
            .color(p.text_dim),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}

/// The spectrum ring in a card. `side` is the ring's size in logical
/// pixels: the ring is drawn to whatever it is given.
fn visualizer_card(app: &BzvibsApp, side: f32) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let transport = app.status.transport.clone();
    let loading = matches!(transport, TransportState::Loading(_));
    let active = transport == TransportState::Playing;

    // Caption line under the ring.
    let caption = match &transport {
        TransportState::Loading(what) => match app.status.load_progress {
            Some(prog) => format!("loading {what} — {}…", load_stage_text(prog)),
            None => format!("loading {what}…"),
        },
        TransportState::Playing => String::new(),
        TransportState::Paused => "paused".to_string(),
        TransportState::Stopped => "search to fill this stage".to_string(),
    };

    let ring = crate::visualizer::SpectrumRing::new(app.spectrum.clone(), p, active).view();

    let mut inner = column![].spacing(8).align_x(Alignment::Center);
    if loading && side > 200.0 {
        inner = inner.push(
            text("bzvibs")
                .size(20)
                .color(p.text_dim)
                .font(iced::Font::MONOSPACE),
        );
    }
    inner = inner.push(container(ring).width(side).height(side));
    if !caption.is_empty() && side > 200.0 {
        inner = inner.push(text(caption).size(11).color(p.text_dim));
    }

    container(inner)
        .width(side + 40.0)
        .height(side + 40.0)
        .align_x(iced::alignment::Horizontal::Center)
        .align_y(iced::alignment::Vertical::Center)
        .style(move |_t| container::Style {
            background: Some(Background::Gradient(
                iced::gradient::Linear::new(std::f32::consts::FRAC_PI_2)
                    .add_stop(0.0, p.bg_card)
                    .add_stop(1.0, p.bg_base)
                    .into(),
            )),
            border: Border {
                radius: 24.0.into(),
                color: p.accent,
                width: 1.0,
            },
            ..container::Style::default()
        })
        .into()
}

// ---------- settings stage ----------

fn settings_stage(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);

    let heading = text("Settings").size(24).color(p.text);

    // Appearance: theme cycler.
    let theme_label = format!("◑ {}", p.name);
    let appearance = column![
        text("Appearance").size(15).color(p.text),
        button(text(theme_label).size(12))
            .on_press(Message::ThemeCycled)
            .padding([6, 14])
            .style(move |_t, _s| button::Style {
                background: Some(Background::Color(p.bg_card)),
                border: pill_border(p.bg_card_active),
                text_color: p.text,
                ..button::Style::default()
            }),
    ]
    .spacing(6);

    // Typography: font family and interface text size pick lists.
    let font_row = row![
        text("Font")
            .size(13)
            .color(p.text_dim)
            .width(Length::Fixed(140.0)),
        pick_list(
            rt_config::ui_prefs::FontChoice::all(),
            Some(app.prefs.font),
            Message::PrefsFontChanged,
        )
        .width(Length::Fixed(180.0))
        .text_size(12),
        text("applies after restart").size(10).color(p.text_dim),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let size_row = row![
        text("Interface size")
            .size(13)
            .color(p.text_dim)
            .width(Length::Fixed(140.0)),
        pick_list(
            rt_config::ui_prefs::TextSize::all(),
            Some(app.prefs.text_size),
            Message::PrefsTextSizeChanged,
        )
        .width(Length::Fixed(180.0))
        .text_size(12),
        text(format!("scale ×{:.2}", app.prefs.text_size.scale()))
            .size(10)
            .color(p.text_dim),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let typography = column![
        text("Typography").size(15).color(p.text),
        font_row,
        size_row,
        text("The size setting scales the whole interface immediately; the font switch needs a restart.")
            .size(10)
            .color(p.text_dim),
    ]
    .spacing(8);

    let checked = |status: checkbox::Status| {
        matches!(
            status,
            checkbox::Status::Active { is_checked: true }
                | checkbox::Status::Hovered { is_checked: true }
        )
    };
    // Playback: whether the restored session starts by itself.
    let playback = column![
        text("Playback").size(15).color(p.text),
        checkbox(app.prefs.auto_resume)
            .label("Resume playback when the app opens")
            .on_toggle(Message::PrefsAutoResumeChanged)
            .spacing(8)
            .text_size(13)
            .style(move |_theme, status| checkbox::Style {
                background: Background::Color(if checked(status) {
                    p.accent
                } else {
                    p.bg_card
                }),
                icon_color: on_accent(p),
                border: Border {
                    radius: 4.0.into(),
                    color: p.bg_card_active,
                    width: 1.0,
                },
                text_color: Some(p.text),
            }),
        text("Either way the last track and its queue come back. Off leaves them paused where you left, one click away; on starts playing by itself.")
            .size(10)
            .color(p.text_dim),
    ]
    .spacing(8);

    column![heading, appearance, typography, playback]
        .spacing(18)
        .padding(24)
        .width(Fill)
        .into()
}

// ---------- library stage ----------

fn library_stage(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    match &app.auth {
        AuthState::SignedIn { playlists } => {
            let mut list = column![].spacing(6);
            // Liked music first, pinned. The listing may name the liked
            // playlist too, so that entry is skipped here.
            list = list.push(library_row(
                p,
                "Liked music".to_string(),
                "every video you liked, songs and videos alike".to_string(),
                Message::LikedClicked,
                app.list.is_liked(),
            ));
            let owned: Vec<_> = playlists
                .iter()
                .filter(|pl| !crate::list::is_liked_playlist(&pl.id))
                .collect();
            if owned.is_empty() {
                list = list.push(text("no playlists yet").size(12).color(p.text_dim));
            }
            for pl in owned {
                list = list.push(library_row(
                    p,
                    pl.title.clone(),
                    pl.track_count.clone(),
                    Message::PlaylistClicked(pl.id.clone()),
                    false,
                ));
            }
            column![
                text("Library").size(24).color(p.text),
                text("Your liked music and saved playlists")
                    .size(11)
                    .color(p.text_dim),
                scrollable(list).height(Fill),
            ]
            .spacing(14)
            .padding(24)
            .into()
        }
        AuthState::Unreachable => column![
            text("Library").size(24).color(p.text),
            text("Couldn't connect to your account. Your sign-in is kept.")
                .size(12)
                .color(p.text_dim),
            text_button(
                p,
                "Retry".into(),
                ButtonKind::Primary,
                true,
                Message::AuthRetryPressed,
            ),
        ]
        .spacing(14)
        .padding(24)
        .into(),
        _ => {
            // The sign-in cards themselves mount in `stage`, so they show
            // on every section; this arm keeps the prompt and the button.
            column![
                text("Library").size(24).color(p.text),
                text("Sign in to see your saved playlists and liked music.")
                    .size(12)
                    .color(p.text_dim),
                text_button(
                    p,
                    if app.auth_loading {
                        "Starting sign-in…".to_string()
                    } else {
                        "Sign in with Google".to_string()
                    },
                    ButtonKind::Primary,
                    !app.auth_loading,
                    Message::AuthStartPressed,
                ),
            ]
            .spacing(14)
            .padding(24)
            .into()
        }
    }
}

/// One wide row on the Library stage: a playlist, or the pinned Liked music
/// entry when `active` is set.
fn library_row(
    p: &'static Palette,
    title: String,
    detail: String,
    msg: Message,
    active: bool,
) -> Element<'static, Message> {
    button(
        row![
            text(title).size(13),
            text(detail)
                .size(10)
                .color(if active { on_accent(p) } else { p.text_dim }),
        ]
        .spacing(10),
    )
    .on_press(msg)
    .width(Fill)
    .padding([8, 12])
    .style(move |_t, status| button::Style {
        background: Some(if active {
            Background::Color(p.accent)
        } else if status == button::Status::Hovered {
            Background::Color(p.bg_card_active)
        } else {
            Background::Color(p.bg_card)
        }),
        border: Border {
            radius: 10.0.into(),
            ..Border::default()
        },
        text_color: if active { on_accent(p) } else { p.text },
        ..button::Style::default()
    })
    .into()
}

/// The one sign-in flow a user should ever need: click, a browser window
/// opens on music.youtube.com, sign into Google there like on any
/// website, and the app harvests the session and connects by itself.
/// Manual cookie paste and OAuth hide behind Advanced for edge cases.
fn google_login_card(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);

    let status: Element<'static, Message> = if app.login_browser.is_some() {
        text(
            "The sign-in window is open. Sign in with your Google account inside it, \
             then close that window — bzvibs connects by itself from there. \
             Nothing to copy.",
        )
        .size(12)
        .color(p.accent)
        .into()
    } else if app.auth_loading {
        text("Opening the sign-in window…")
            .size(12)
            .color(p.text_dim)
            .into()
    } else {
        text(
            "Click below: your browser opens, you sign in with your Google \
             account as usual and close the window — bzvibs connects \
             automatically.",
        )
        .size(12)
        .color(p.text_dim)
        .into()
    };

    let mut actions = row![].spacing(8);
    if app.login_browser.is_some() {
        actions = actions.push(text_button(
            p,
            "Cancel".into(),
            ButtonKind::Ghost,
            true,
            Message::BrowserLoginCancelled,
        ));
    } else {
        actions = actions.push(text_button(
            p,
            "Sign in with Google".into(),
            ButtonKind::Primary,
            !app.auth_loading,
            Message::AuthStartPressed,
        ));
        actions = actions.push(text_button(
            p,
            if app.auth_advanced {
                "Hide advanced".to_string()
            } else {
                "Advanced options".to_string()
            },
            ButtonKind::Ghost,
            true,
            Message::BrowserAdvancedToggled,
        ));
    }

    let card = column![
        text("Sign in with Google").size(16).color(p.text),
        status,
        actions,
    ]
    .spacing(10)
    .padding(18);

    container(card)
        .width(Length::Fixed(520.0))
        .style(move |_t| container::Style {
            background: Some(Background::Color(p.bg_card)),
            border: Border {
                radius: 14.0.into(),
                color: p.accent,
                width: 1.0,
            },
            ..container::Style::default()
        })
        .into()
}

/// Advanced path: paste the browser session's cookie header by hand.
fn browser_cookie_card(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let value = app.browser_cookie.clone().unwrap_or_default();

    let input = text_input("cookie: YSC=…; SAPISID=…; __Secure-3PAPISID=…", &value)
        .on_input(Message::BrowserCookieChanged)
        .on_submit(Message::BrowserSignInPressed)
        .size(11)
        .padding([6, 10])
        .style(move |_t, _s| text_input::Style {
            background: Color::from_rgba(0.0, 0.0, 0.0, 0.4).into(),
            border: pill_border(p.bg_card_active),
            icon: p.text_dim,
            placeholder: p.text_dim,
            value: p.text,
            selection: p.accent,
        });

    let step = |n: &'static str, body: &'static str| {
        text(format!("{n} {body}")).size(10).color(p.text_dim)
    };

    let card = column![
        text("Sign in with your browser session").size(16).color(p.text),
        step("1.", "Open music.youtube.com in your browser and sign in."),
        step("2.", "Press F12 → Network → click any request."),
        step("3.", "Find the 'cookie' request header and copy its value."),
        step("4.", "Paste it here and press Sign in."),
        text("No Google Cloud project is needed. The cookie is stored in the Windows credential store and can be removed with Disconnect.")
            .size(10)
            .color(p.accent),
        input,
        row![
            text_button(
                p,
                if app.auth_loading {
                    "Signing in…".to_string()
                } else {
                    "Sign in".to_string()
                },
                ButtonKind::Primary,
                !app.auth_loading,
                Message::BrowserSignInPressed,
            ),
            text_button(
                p,
                "Use OAuth instead".into(),
                ButtonKind::Ghost,
                true,
                Message::OauthInsteadPressed,
            ),
            text_button(
                p,
                "Cancel".into(),
                ButtonKind::Ghost,
                true,
                Message::AuthSetupCancel,
            ),
        ]
        .spacing(8),
    ]
    .spacing(10)
    .padding(18);

    container(card)
        .width(Length::Fixed(520.0))
        .style(move |_t| container::Style {
            background: Some(Background::Color(p.bg_card)),
            border: Border {
                radius: 14.0.into(),
                color: p.accent,
                width: 1.0,
            },
            ..container::Style::default()
        })
        .into()
}

/// In-app OAuth client setup: the credentials a user must create in Google
/// Cloud, pasted once and stored in the OS keychain. Removes the need for
/// environment variables when the app is launched by double-click.
fn oauth_setup_card(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let (id, secret) = app.auth_setup.clone().unwrap_or_default();

    let field = |label: &'static str,
                 value: String,
                 placeholder: &'static str,
                 on_input: fn(String) -> Message| {
        column![
            text(label).size(10).color(p.text_dim),
            text_input(placeholder, &value)
                .on_input(on_input)
                .size(12)
                .padding([6, 10])
                .style(move |_t, _s| text_input::Style {
                    background: Color::from_rgba(0.0, 0.0, 0.0, 0.4).into(),
                    border: pill_border(p.bg_card_active),
                    icon: p.text_dim,
                    placeholder: p.text_dim,
                    value: p.text,
                    selection: p.accent,
                }),
        ]
        .spacing(3)
    };

    let card = column![
        text("Connect a Google OAuth client").size(16).color(p.text),
        text("1. console.cloud.google.com → create a project")
            .size(10)
            .color(p.text_dim),
        text("2. OAuth consent screen → External → add your Gmail as a test user")
            .size(10)
            .color(p.text_dim),
        text("3. Credentials → Create credentials → OAuth client ID")
            .size(10)
            .color(p.text_dim),
        text("4. Application type: TVs and Limited Input Devices")
            .size(10)
            .color(p.accent),
        text("Paste the id and secret below. They are stored in the Windows credential store, not in source.")
            .size(10)
            .color(p.text_dim),
        field(
            "Client ID",
            id,
            "xxxxxxxx.apps.googleusercontent.com",
            Message::OauthIdChanged,
        ),
        field("Client secret", secret, "GOCSPX-…", Message::OauthSecretChanged),
        row![
            text_button(
                p,
                "Save and sign in".into(),
                ButtonKind::Primary,
                !app.auth_loading,
                Message::OauthSetupSave,
            ),
            text_button(
                p,
                "Cancel".into(),
                ButtonKind::Ghost,
                true,
                Message::OauthSetupCancel,
            ),
        ]
        .spacing(8),
    ]
    .spacing(10)
    .padding(18);

    container(card)
        .width(Length::Fixed(430.0))
        .style(move |_t| container::Style {
            background: Some(Background::Color(p.bg_card)),
            border: Border {
                radius: 14.0.into(),
                color: p.accent,
                width: 1.0,
            },
            ..container::Style::default()
        })
        .into()
}

fn new_playlist_dialog(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let Some(name) = &app.new_playlist else {
        return row![].into();
    };
    let name = name.clone();
    let signed_in = app.authed.is_some();
    let field = text_input("playlist name", &name)
        .on_input(Message::NewPlaylistNameChanged)
        .on_submit(Message::NewPlaylistSubmitted)
        .size(13)
        .padding([8, 12])
        .style(move |_t, _s| text_input::Style {
            background: Color::from_rgba(0.0, 0.0, 0.0, 0.4).into(),
            border: pill_border(p.bg_card_active),
            icon: p.text_dim,
            placeholder: p.text_dim,
            value: p.text,
            selection: p.accent,
        });
    let card = column![
        text("New playlist").size(18).color(p.text),
        field,
        if signed_in {
            text("Created as Private on your account.")
                .size(10)
                .color(p.text_dim)
        } else {
            text("Sign in with Google to create playlists.")
                .size(10)
                .color(p.accent)
        },
        row![
            text_button(
                p,
                "Create".into(),
                ButtonKind::Primary,
                signed_in,
                Message::NewPlaylistSubmitted,
            ),
            text_button(
                p,
                "Cancel".into(),
                ButtonKind::Ghost,
                true,
                Message::NewPlaylistModal(false),
            ),
        ]
        .spacing(8),
    ]
    .spacing(12)
    .padding(20);
    container(card)
        .width(Length::Fixed(360.0))
        .style(move |_t| container::Style {
            background: Some(Background::Color(p.bg_panel)),
            border: Border {
                radius: 16.0.into(),
                color: p.accent,
                width: 1.0,
            },
            ..container::Style::default()
        })
        .into()
}

/// Home: what is playing, in a band at the top, and the feed under it —
/// shelves that scroll sideways, more of them as the end comes near.
fn home_stage(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let mut now_playing = column![mode_pills(app)]
        .spacing(10)
        .padding([8, 20])
        .align_x(Alignment::Center);
    if let Some(track) = &app.status.current {
        now_playing = now_playing.push(
            column![
                text(track.title.clone()).size(15).color(p.text),
                text(track.artist.clone()).size(12).color(p.text_dim),
            ]
            .spacing(2)
            .align_x(Alignment::Center),
        );
    }
    if let Some(err) = &app.status.error {
        now_playing = now_playing.push(text(format!("error: {err}")).size(11).color(p.accent));
    }
    let band = row![visualizer_card(app, 120.0), now_playing]
        .spacing(20)
        .padding([8, 20])
        .align_y(Alignment::Center);
    column![band, crate::feed_view::feed_stage(app, Section::Home)]
        .width(Fill)
        .height(Fill)
        .spacing(4)
        .into()
}

/// Section dispatch plus the overlays: sign-in cards, New playlist dialog,
/// help. The sign-in cards mount here — not inside Library — because the
/// sidebar "Sign in with Google" pill is present on every section; when the
/// cards only rendered in Library, pressing the pill anywhere else set
/// state that no stage displayed and the button looked dead.
fn stage(app: &BzvibsApp) -> Element<'static, Message> {
    let base = match app.section {
        Section::Equalizer => eq_stage(app),
        Section::Settings => settings_stage(app),
        Section::Explore => crate::feed_view::feed_stage(app, Section::Explore),
        Section::Library => library_stage(app),
        Section::Home => home_stage(app),
    };
    let mut page = column![base].spacing(8);
    if app.auth_open {
        page = page.push(google_login_card(app));
    }
    if app.auth_open && app.auth_advanced && app.browser_cookie.is_some() {
        page = page.push(browser_cookie_card(app));
    }
    if app.auth_setup.is_some() {
        page = page.push(oauth_setup_card(app));
    }
    if app.help_open {
        page = page.push(help_overlay(app));
    }
    if app.new_playlist.is_some() {
        page = page.push(new_playlist_dialog(app));
    }
    page.into()
}

fn help_overlay(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let mut rows = column![].spacing(4);
    for (label, keys) in crate::shortcuts::TABLE {
        rows = rows.push(
            row![
                text(label)
                    .size(12)
                    .color(p.text)
                    .width(Length::Fixed(190.0)),
                text(keys).size(12).color(p.accent),
            ]
            .spacing(12),
        );
    }
    let card = column![
        text("Keyboard shortcuts").size(18).color(p.text),
        rows,
        text("Press ? again to close").size(10).color(p.text_dim),
    ]
    .spacing(12)
    .padding(20);
    container(card)
        .width(Length::Fixed(380.0))
        .style(move |_t| container::Style {
            background: Some(Background::Color(p.bg_panel)),
            border: Border {
                radius: 16.0.into(),
                color: p.accent,
                width: 1.0,
            },
            ..container::Style::default()
        })
        .into()
}

// ---------- equalizer stage ----------

fn eq_preset_chip(
    p: &'static Palette,
    label: String,
    active: bool,
    msg: Message,
) -> button::Button<'static, Message> {
    button(text(label).size(11))
        .on_press(msg)
        .padding([4, 12])
        .style(move |_t, _s| button::Style {
            background: Some(if active {
                Background::Color(p.accent)
            } else {
                Background::Color(p.bg_card)
            }),
            border: pill_border(Color::TRANSPARENT),
            text_color: if active { on_accent(p) } else { p.text_dim },
            ..button::Style::default()
        })
}

fn eq_stage(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);

    let eq_enabled = app.eq.enabled;
    let header = row![
        text("Equalizer").size(22).color(p.text),
        text(app.eq.preset_name.clone()).size(12).color(p.accent),
        button(text(if eq_enabled { "EQ on" } else { "EQ bypassed" }).size(11))
            .on_press(Message::EqBypassToggled)
            .padding([4, 12])
            .style(move |_t, _s| button::Style {
                background: Some(if eq_enabled {
                    Background::Color(p.bg_card_active)
                } else {
                    Background::Color(p.bg_card)
                }),
                border: pill_border(p.accent),
                text_color: p.text,
                ..button::Style::default()
            }),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    let mut presets = row![].spacing(6);
    for (i, preset) in rt_config::builtin_presets().iter().enumerate() {
        let active = app.eq.preset_name == preset.name;
        presets = presets.push(eq_preset_chip(
            p,
            preset.name.clone(),
            active,
            Message::EqBuiltinSelected(i),
        ));
    }
    for (i, preset) in app.eq.user_presets.iter().enumerate() {
        let active = app.eq.preset_name == preset.name;
        presets = presets.push(eq_preset_chip(
            p,
            preset.name.clone(),
            active,
            Message::EqUserSelected(i),
        ));
    }

    let save_name = app.eq.save_name.clone();
    let is_user_preset = app
        .eq
        .user_presets
        .iter()
        .any(|p| p.name == app.eq.preset_name);
    // Unified design system: primary = Save, secondary = Rename/Delete
    // (disabled unless a user preset is selected), ghost = Reset.
    let action_row = row![
        text_input("preset name", &save_name)
            .on_input(Message::EqNameChanged)
            .size(12)
            .padding([6, 12])
            .style(move |_t, _s| text_input::Style {
                background: Color::from_rgba(0.0, 0.0, 0.0, 0.35).into(),
                border: pill_border(p.bg_card_active),
                icon: p.text_dim,
                placeholder: p.text_dim,
                value: p.text,
                selection: p.accent,
            })
            .width(Length::Fixed(170.0)),
        text_button(
            p,
            "Save".into(),
            ButtonKind::Primary,
            true,
            Message::EqSavePressed
        ),
        text_button(
            p,
            "Rename".into(),
            ButtonKind::Secondary,
            is_user_preset,
            Message::EqRenamePressed,
        ),
        text_button(
            p,
            "Delete".into(),
            ButtonKind::Secondary,
            is_user_preset,
            Message::EqDeletePressed,
        ),
        text_button(
            p,
            "Reset".into(),
            ButtonKind::Ghost,
            true,
            Message::EqResetPressed
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    // Vertical faders: drag on the canvas maps y to gain directly.
    let faders = crate::eq_faders::EqFaders::new(app.eq.gains_db, p, app.eq.enabled).view();
    let fader_box = container(faders)
        .width(Fill)
        .height(Length::Fixed(260.0))
        .padding([8, 16])
        .style(move |_t| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.25))),
            border: Border {
                radius: 16.0.into(),
                color: p.bg_card_active,
                width: 1.0,
            },
            ..container::Style::default()
        });

    column![header, presets, action_row, fader_box]
        .spacing(14)
        .padding(24)
        .width(Fill)
        .into()
}

// ---------- right panel ----------

fn chips_with(p: &'static Palette, selected: usize) -> Element<'static, Message> {
    let mut chips = row![].spacing(6);
    for (i, label) in crate::CHIPS.iter().enumerate() {
        let active = i == selected;
        let label = label.to_string();
        // Chips are live: selecting one re-runs the queue search for that
        // mood (InnerTube has no anonymous continuation-token filter, so a
        // mood search is the honest equivalent).
        let chip = button(text(label).size(11))
            .on_press(Message::ChipSelected(i))
            .padding([4, 12])
            .style(move |_t, status| button::Style {
                background: Some(if active {
                    Background::Color(palette_of(p).accent)
                } else if status == button::Status::Hovered {
                    Background::Color(palette_of(p).bg_card_active)
                } else {
                    Background::Color(palette_of(p).bg_card)
                }),
                border: Border {
                    radius: 999.0.into(),
                    ..Border::default()
                },
                text_color: if active {
                    Color::from_rgb(0.05, 0.03, 0.02)
                } else {
                    palette_of(p).text_dim
                },
                ..button::Style::default()
            });
        chips = chips.push(chip);
    }
    chips.into()
}

/// One row of the list: number, title and artist, length, and a heart. The
/// heart is a button of its own inside the row (iced hands a press to the
/// innermost button), so a like never starts the track. A track the engine
/// could not load stays listed but is dimmed and will not start.
fn list_row(app: &BzvibsApp, i: usize) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let t = &app.list.tracks[i];
    let playing = app.queue_is_this_list()
        && app
            .status
            .current
            .as_ref()
            .is_some_and(|c| c.video_id == t.video_id);
    let liked = app.liked_shown(&t.video_id);
    let unavailable = app.unavailable.contains(&t.video_id);
    // Numbered by place in the queue, so a filtered list still counts 1, 2, 3.
    let number = app.list.queue_index(i).unwrap_or(i) + 1;
    let heart = heart_button(p, liked, Message::LikeToggled(Some(i)));
    let msg = Message::TrackClicked(i);
    track_row(p, t, number, playing, unavailable, Some(heart.into()), msg)
}

fn track_row(
    p: &'static Palette,
    t: &rt_api::Track,
    number: usize,
    playing: bool,
    unavailable: bool,
    heart: Option<Element<'static, Message>>,
    msg: Message,
) -> Element<'static, Message> {
    let length = if unavailable {
        "unavailable".to_string()
    } else {
        t.duration.clone()
    };
    // Two lines of room for the title and one for the artist, whatever their
    // length: the length and the heart keep their place at the row's end.
    let row_content = row![
        text(format!("{number}.")).size(11).color(p.text_dim),
        column![
            crate::feed_view::clipped(
                t.title.clone(),
                12.0,
                if unavailable { p.text_dim } else { p.text },
                34.0,
            ),
            crate::feed_view::clipped(t.artist.clone(), 10.0, p.text_dim, 16.0),
        ]
        .width(Fill)
        .spacing(1),
        text(length).size(11).color(p.text_dim),
    ]
    .push(heart)
    .spacing(10)
    .align_y(Alignment::Center);

    button(row_content)
        .on_press_maybe((!unavailable).then_some(msg))
        .width(Fill)
        .padding([8, 10])
        .style(move |_t, _s| button::Style {
            background: Some(if playing {
                Background::Color(p.bg_card_active)
            } else {
                Background::Color(Color::TRANSPARENT)
            }),
            border: Border {
                radius: 10.0.into(),
                color: if playing {
                    p.accent
                } else {
                    Color::TRANSPARENT
                },
                width: if playing { 1.0 } else { 0.0 },
            },
            text_color: p.text,
            ..button::Style::default()
        })
        .into()
}

/// A small heart that shows (and flips) a track's like state.
fn heart_button(
    p: &'static Palette,
    liked: bool,
    msg: Message,
) -> button::Button<'static, Message> {
    button(text(if liked { "♥" } else { "♡" }).size(13))
        .on_press(msg)
        .padding([2, 6])
        .style(move |_t, _s| button::Style {
            background: Some(Background::Color(Color::TRANSPARENT)),
            border: Border::default(),
            text_color: if liked { p.accent } else { p.text_dim },
            ..button::Style::default()
        })
}

/// The list's name, and on the liked list the choice between songs only and
/// every liked video. Both views read the same loaded pages, so switching
/// costs no request.
fn list_header(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let caption = text(app.list.caption())
        .size(11)
        .color(p.text_dim)
        .wrapping(Wrapping::None);
    if !app.list.is_liked() {
        return caption.into();
    }
    let songs_only = app.list.songs_only;
    row![
        caption,
        space::horizontal().width(Length::Fill),
        filter_chip(p, "Songs".to_string(), songs_only, true),
        filter_chip(p, "All likes".to_string(), !songs_only, false),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}

/// A pill that neither wraps nor shrinks: a label broken over two lines
/// reads as two controls.
fn filter_chip(
    p: &'static Palette,
    label: String,
    active: bool,
    songs_only: bool,
) -> Element<'static, Message> {
    button(
        text(label)
            .size(10)
            .wrapping(Wrapping::None)
            .width(Length::Shrink),
    )
    .on_press(Message::LikedSongsOnlyToggled(songs_only))
    .padding([3, 10])
    .style(move |_t, _s| button::Style {
        background: Some(if active {
            Background::Color(p.accent)
        } else {
            Background::Color(p.bg_card)
        }),
        border: pill_border(p.bg_card_active),
        text_color: if active { on_accent(p) } else { p.text_dim },
        ..button::Style::default()
    })
    .into()
}

/// The end of a list: the next page loading, waiting to be asked for, or
/// simply the end.
fn list_footer(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    if app.list.loading {
        text("Loading more…").size(11).color(p.text_dim).into()
    } else if app.list.more.is_some() {
        container(text_button(
            p,
            "Load more".into(),
            ButtonKind::Ghost,
            true,
            Message::LoadMorePressed,
        ))
        .padding([6, 0])
        .into()
    } else {
        row![].height(0).into()
    }
}

fn right_panel(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let tabs = ["UP NEXT", "LYRICS", "RELATED"];
    let tab_vals = [RightTab::UpNext, RightTab::Lyrics, RightTab::Related];
    let mut tabs_row = row![].spacing(4);
    for (label, tab) in tabs.iter().zip(tab_vals) {
        let active = app.tab == tab;
        let label = label.to_string();
        let msg = Message::TabSelected(tab);
        let tab_btn = button(text(label).size(10))
            .on_press(msg)
            .padding([4, 8])
            .style(move |_t, _s| button::Style {
                background: Some(if active {
                    Background::Color(p.bg_card_active)
                } else {
                    Background::Color(Color::TRANSPARENT)
                }),
                border: Border {
                    radius: 8.0.into(),
                    ..Border::default()
                },
                text_color: if active { p.accent } else { p.text_dim },
                ..button::Style::default()
            });
        tabs_row = tabs_row.push(tab_btn);
    }

    let mut body = column![].spacing(8);
    match app.tab {
        RightTab::UpNext => {
            // The mood chips start searches, so they only belong above a
            // list that is one; over a playlist they would replace it.
            if matches!(app.list.kind, None | Some(ListKind::Search { .. })) {
                body = body.push(chips_with(p, app.active_chip));
            }
            body = body.push(list_header(app));
            if app.list.tracks.is_empty() {
                let empty = if app.list.loading {
                    "Loading…"
                } else {
                    "Queue is empty"
                };
                body = body.push(text(empty).size(12).color(p.text_dim));
            } else {
                let mut rows = column![].spacing(2);
                let shown = app
                    .list
                    .tracks
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| app.list.is_shown(t));
                for (i, _) in shown {
                    rows = rows.push(list_row(app, i));
                }
                rows = rows.push(list_footer(app));
                body = body.push(
                    scrollable(rows)
                        .height(Fill)
                        // Near the end of the list, the next page loads.
                        .on_scroll(|viewport| Message::ListScrolled {
                            offset_y: viewport.absolute_offset().y,
                            viewport: viewport.bounds().height,
                            content: viewport.content_bounds().height,
                        }),
                );
            }
        }
        RightTab::Lyrics => {
            body = body.push(crate::lyrics_view::lyrics_pane(app));
        }
        RightTab::Related => {
            body = body.push(related_pane(app));
        }
    }

    column![tabs_row, body]
        .spacing(10)
        .padding(12)
        .width(Fill)
        .into()
}

fn related_pane(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let note = |words: &'static str| text(words).size(12).color(p.text_dim);
    match &app.related {
        None => note("Play a song to see what goes with it").into(),
        Some((_, Related::Loading)) => note("Loading…").into(),
        Some((_, Related::Failed)) => column![
            note("Couldn't load related songs"),
            text_button(
                p,
                "Try again".into(),
                ButtonKind::Secondary,
                true,
                Message::RelatedRetryPressed,
            ),
        ]
        .spacing(8)
        .into(),
        Some((_, Related::Ready(tracks))) if tracks.is_empty() => {
            note("Nothing related to this one").into()
        }
        Some((_, Related::Ready(tracks))) => {
            let rows = tracks.iter().enumerate().map(|(i, t)| {
                let unavailable = app.unavailable.contains(&t.video_id);
                let msg = Message::RelatedClicked(i);
                track_row(p, t, i + 1, false, unavailable, None, msg)
            });
            scrollable(column(rows).spacing(2)).height(Fill).into()
        }
    }
}

// ---------- bottom bar ----------

fn mmss(secs: f64) -> String {
    let total = secs.max(0.0) as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

fn round_button(
    p: &'static Palette,
    label: String,
    primary: bool,
    msg: Message,
) -> button::Button<'static, Message> {
    button(text(label).size(if primary { 14 } else { 12 }))
        .on_press(msg)
        .width(if primary { 44 } else { 34 })
        .height(if primary { 44 } else { 34 })
        .style(move |_t, _s| button::Style {
            background: Some(if primary {
                accent_gradient(p)
            } else {
                Background::Color(p.bg_card)
            }),
            border: Border {
                radius: 999.0.into(),
                ..Border::default()
            },
            text_color: if primary { on_accent(p) } else { p.text },
            ..button::Style::default()
        })
}

fn accent_slider<F>(
    p: &'static Palette,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    msg: F,
) -> slider::Slider<'static, f32, Message>
where
    F: Fn(f32) -> Message + 'static,
{
    let slider = slider(range, value, msg)
        // iced steps by 1 unless told otherwise: on 0..=1 that is only the
        // two ends.
        .step(0.001_f32)
        .height(20);
    slider.style(move |_t, _s| slider::Style {
        rail: Rail {
            backgrounds: (
                Background::Color(p.accent),
                Background::Color(p.bg_card_active),
            ),
            width: 3.0,
            border: Border::default(),
        },
        handle: Handle {
            shape: HandleShape::Circle { radius: 6.0 },
            background: Background::Color(p.accent),
            border_width: 0.0,
            border_color: Color::TRANSPARENT,
        },
    })
}

fn playback_bar(app: &BzvibsApp) -> Element<'static, Message> {
    let p = theme::at(app.theme_index);
    let transport = app.status.transport.clone();
    let playing = transport == TransportState::Playing;
    let paused = transport == TransportState::Paused;
    // While the standing track is on its way in, the seek bar shows the
    // load instead: determinate when the fetch knows its total, a pulse
    // while it does not.
    let loading = matches!(transport, TransportState::Loading(_));
    let load_label = loading.then(|| {
        app.status
            .load_progress
            .map(load_stage_text)
            .unwrap_or_else(|| "loading".to_string())
    });
    let play_label = if playing {
        "❚❚".to_string()
    } else {
        "▶".to_string()
    };

    let duration = app.status.duration_secs;
    let position = match app.seek_to {
        Some((frac, _)) => f64::from(frac) * duration,
        None => app.status.position_secs.min(duration.max(0.001)),
    };
    let frac = if duration > 0.0 {
        (position / duration) as f32
    } else {
        0.0
    };

    let track_bar: Element<'static, Message> = if loading {
        let value = app
            .status
            .load_progress
            .and_then(|prog| prog.frac)
            .unwrap_or_else(|| pulse(app.tick_no));
        progress_bar(0.0..=1.0, value)
            .girth(6)
            .style(move |_t| progress_bar::Style {
                background: Background::Color(p.bg_card_active),
                bar: Background::Color(p.accent),
                border: Border {
                    radius: 3.0.into(),
                    ..Border::default()
                },
            })
            .into()
    } else {
        accent_slider(p, 0.0..=1.0, frac, Message::SeekChanged)
            .on_release(Message::SeekReleased)
            .into()
    };

    // The heart shows the current track's like state, unconfirmed taps
    // included, and flips it.
    let liked = app
        .status
        .current
        .as_ref()
        .is_some_and(|t| app.liked_shown(&t.video_id));

    row![
        round_button(p, "⏮".to_string(), false, Message::PrevPressed),
        round_button(p, play_label, true, Message::PlayPressed),
        round_button(p, "⏭".to_string(), false, Message::NextPressed),
        text(format!("{} / {}", mmss(position), mmss(duration)))
            .size(11)
            .color(p.text_dim),
        track_bar,
        text(if paused {
            "paused".to_string()
        } else {
            load_label
                .map(|stage| format!("{stage}…"))
                .unwrap_or_default()
        })
        .size(10)
        .color(p.text_dim),
        round_button(p, "⤨".to_string(), false, Message::ShuffleToggled),
        round_button(p, "↻".to_string(), false, Message::RepeatCycled),
        text(format!("{:?}", app.repeat)).size(9).color(p.text_dim),
        heart_button(p, liked, Message::LikeToggled(None)),
        accent_slider(p, 0.0..=1.0, app.volume, Message::VolumeChanged),
    ]
    .spacing(8)
    .padding([10, 16])
    .align_y(Alignment::Center)
    .width(Fill)
    .into()
}

// ---------- root ----------

fn panel<'a>(
    app: &BzvibsApp,
    content: impl Into<Element<'a, Message>>,
) -> container::Container<'a, Message> {
    let bg = theme::at(app.theme_index).bg_panel;
    container(content).style(move |_t| container::Style {
        background: Some(bg.into()),
        ..container::Style::default()
    })
}

pub fn view(app: &BzvibsApp) -> Element<'static, Message> {
    let bg = theme::at(app.theme_index).bg_base;
    let p = theme::at(app.theme_index);
    let body = row![
        panel(app, sidebar(app))
            .width(Length::Fixed(220.0))
            .height(Fill),
        column![topbar(app), stage(app)].width(Fill),
        panel(app, right_panel(app))
            .width(Length::Fixed(300.0))
            .height(Fill),
    ]
    .width(Fill)
    .height(Fill);

    // Global error banner: errors used to render only inside the Home
    // stage, so a failed sign-in on the Library page looked like nothing
    // happened at all. Both sources surface here — the engine's
    // (sequence-gated, so a dismissed one stays dismissed) and the UI's
    // own.
    let banner: Element<'static, Message> = match app
        .status
        .error
        .as_deref()
        .or(app.ui_error.as_deref())
        .map(friendly_error)
    {
        Some(err) => container(
            // Fill-width text wraps instead of pushing the dismiss
            // button off the right edge; the button keeps its natural
            // size.
            row![
                text(format!("⚠ {err}"))
                    .size(11)
                    .color(p.bg_base)
                    .width(Fill),
                button(text("dismiss".to_string()).size(10))
                    .on_press(Message::ErrorDismissed)
                    .padding([2, 8])
                    .style(move |_t, _s| button::Style {
                        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.25,))),
                        border: Border {
                            radius: 999.0.into(),
                            ..Border::default()
                        },
                        text_color: p.bg_base,
                        ..button::Style::default()
                    }),
            ]
            .align_y(Alignment::Center)
            .spacing(12)
            .padding([6, 14]),
        )
        .width(Fill)
        .style(move |_t| container::Style {
            background: Some(Background::Color(p.accent)),
            ..container::Style::default()
        })
        .into(),
        None => row![].height(0).into(),
    };

    let page = column![banner, body, playback_bar(app)]
        .width(Fill)
        .height(Fill);

    // Toasts sit over the bottom-right corner, above the playback bar, and
    // leave on their own. They take no input, so the page underneath still
    // gets every click.
    let mut notes = column![].spacing(6);
    for toast in &app.toasts {
        notes = notes.push(
            container(text(toast.text.clone()).size(12).color(p.text))
                .padding([8, 14])
                .max_width(420)
                .style(move |_t| container::Style {
                    background: Some(Background::Color(p.bg_card_active)),
                    border: Border {
                        radius: 10.0.into(),
                        color: p.accent,
                        width: 1.0,
                    },
                    ..container::Style::default()
                }),
        );
    }
    let toasts: Element<'static, Message> = if app.toasts.is_empty() {
        row![].into()
    } else {
        container(notes)
            .width(Fill)
            .height(Fill)
            .padding(16)
            .align_x(iced::alignment::Horizontal::Right)
            .align_y(iced::alignment::Vertical::Bottom)
            .into()
    };

    container(
        Stack::new()
            .width(Fill)
            .height(Fill)
            .push(page)
            .push(toasts),
    )
    .width(Fill)
    .height(Fill)
    .style(move |_t| container::Style {
        background: Some(bg.into()),
        ..container::Style::default()
    })
    .into()
}

/// The banner copy for a failure: the known resolver shapes get one human
/// sentence apiece, and anything else keeps the raw text — bounded,
/// because the console already carries it whole and the banner must stay
/// a glanceable height.
fn friendly_error(raw: &str) -> String {
    const MAX_CHARS: usize = 240;
    let lower = raw.to_ascii_lowercase();
    // The age wall is checked before the sign-in wall: "Sign in to
    // confirm your age" contains the sign-in shape, but its fix is the
    // more specific account advice.
    if lower.contains("private video") {
        "This track is private on YouTube.".to_string()
    } else if lower.contains("unavailable")
        || lower.contains("is not available")
        || lower.contains("has been terminated")
        || lower.contains("does not exist")
    {
        "This track is no longer available on YouTube.".to_string()
    } else if lower.contains("age-restricted") || lower.contains("confirm your age") {
        "This track is age-restricted \u{2014} sign in with an account that can view it."
            .to_string()
    } else if lower.contains("not a bot") || lower.contains("sign in to confirm") {
        "YouTube wants proof you\u{2019}re human. Connect your Google account in \
         Settings, then try the track again."
            .to_string()
    } else if lower.contains("timed out") {
        "Resolving the stream timed out \u{2014} try again.".to_string()
    } else if raw.chars().count() <= MAX_CHARS {
        raw.to_string()
    } else {
        format!(
            "{}\u{2026}",
            raw.chars().take(MAX_CHARS).collect::<String>()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::friendly_error;

    #[test]
    fn known_resolver_shapes_get_one_human_sentence() {
        // The sanitized bot-check line the resolver produces.
        let bot = "ERROR: [youtube] 0am_BfODDvc: Sign in to confirm you\u{2019}re not a bot. \
                   Use --cookies-from-browser or --cookies for the authentication.";
        assert!(friendly_error(bot).starts_with("YouTube wants proof"));
        assert_eq!(
            friendly_error("ERROR: [youtube] x: Private video. Sign in if you have access"),
            "This track is private on YouTube."
        );
        assert_eq!(
            friendly_error("yt-dlp failed: ERROR: [youtube] a: This video is unavailable"),
            "This track is no longer available on YouTube."
        );
        assert!(
            friendly_error("ERROR: Sign in to confirm your age")
                .starts_with("This track is age-restricted")
        );
        assert!(
            friendly_error("yt-dlp failed: timed out waiting for the process")
                .starts_with("Resolving the stream timed out")
        );
    }

    #[test]
    fn unknown_errors_keep_the_raw_text_bounded() {
        let short = "search: something odd";
        assert_eq!(friendly_error(short), short);
        let long = "x".repeat(600);
        let shown = friendly_error(&long);
        assert!(
            shown.chars().count() == 240 + 1,
            "{}",
            shown.chars().count()
        );
        assert!(shown.ends_with('\u{2026}'));
    }
}
