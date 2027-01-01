//! The controls' icons, drawn as lines on a 24 by 24 grid, so they take the
//! theme's colours and stay sharp at every size. The glyphs they replace
//! came from whichever font had them, some as coloured emoji.

use crate::Message;
use iced::widget::canvas::path::Builder;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, LineCap, LineJoin, Path, Stroke};
use iced::{Color, Element, Point, Rectangle, Renderer, Size, Theme, mouse};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Play,
    Pause,
    Previous,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Heart,
    HeartFilled,
    Volume,
    Muted,
    Back,
    Forward,
    Mix,
    PlayNext,
    AddToQueue,
    Save,
    Remove,
    Album,
    Artist,
    Share,
    Expand,
}

/// An icon `side` pixels square.
pub fn icon(icon: Icon, side: f32, color: Color) -> Element<'static, Message> {
    Canvas::new(Drawing { icon, color })
        .width(side)
        .height(side)
        .into()
}

struct Drawing {
    icon: Icon,
    color: Color,
}

impl canvas::Program<Message> for Drawing {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let scale = bounds.width / 24.0;
        frame.scale(scale);
        let path = Path::new(|b| trace(self.icon, b));
        if is_filled(self.icon) {
            frame.fill(&path, self.color);
        }
        // Filled shapes get a thin line too: it rounds their corners.
        let stroke = Stroke::default()
            .with_color(self.color)
            .with_width(1.8 * scale)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round);
        frame.stroke(&path, stroke);
        vec![frame.into_geometry()]
    }
}

fn is_filled(icon: Icon) -> bool {
    matches!(
        icon,
        Icon::Play | Icon::Pause | Icon::Previous | Icon::Next | Icon::HeartFilled
    )
}

fn at(x: f32, y: f32) -> Point {
    Point::new(x, y)
}

fn lines(b: &mut Builder, points: &[(f32, f32)]) {
    for (i, &(x, y)) in points.iter().enumerate() {
        if i == 0 {
            b.move_to(at(x, y));
        } else {
            b.line_to(at(x, y));
        }
    }
}

fn trace(icon: Icon, b: &mut Builder) {
    match icon {
        Icon::Play => {
            lines(b, &[(8.0, 5.5), (18.5, 12.0), (8.0, 18.5)]);
            b.close();
        }
        Icon::Pause => {
            b.rectangle(at(7.0, 6.0), Size::new(2.5, 12.0));
            b.rectangle(at(14.5, 6.0), Size::new(2.5, 12.0));
        }
        Icon::Previous => {
            lines(b, &[(18.0, 6.5), (9.5, 12.0), (18.0, 17.5)]);
            b.close();
            lines(b, &[(6.0, 6.5), (6.0, 17.5)]);
        }
        Icon::Next => {
            lines(b, &[(6.0, 6.5), (14.5, 12.0), (6.0, 17.5)]);
            b.close();
            lines(b, &[(18.0, 6.5), (18.0, 17.5)]);
        }
        Icon::Shuffle => {
            b.move_to(at(3.0, 17.5));
            b.bezier_curve_to(at(10.5, 17.5), at(11.0, 6.5), at(20.5, 6.5));
            b.move_to(at(3.0, 6.5));
            b.bezier_curve_to(at(6.0, 6.5), at(7.8, 8.0), at(9.2, 9.8));
            b.move_to(at(13.6, 14.6));
            b.bezier_curve_to(at(15.2, 16.4), at(17.2, 17.5), at(20.5, 17.5));
            lines(b, &[(17.8, 3.8), (20.5, 6.5), (17.8, 9.2)]);
            lines(b, &[(17.8, 14.8), (20.5, 17.5), (17.8, 20.2)]);
        }
        Icon::Repeat | Icon::RepeatOne => {
            b.move_to(at(4.0, 11.0));
            b.bezier_curve_to(at(4.0, 8.0), at(5.5, 6.5), at(8.0, 6.5));
            b.line_to(at(20.0, 6.5));
            lines(b, &[(17.2, 3.7), (20.0, 6.5), (17.2, 9.3)]);
            b.move_to(at(20.0, 13.0));
            b.bezier_curve_to(at(20.0, 16.0), at(18.5, 17.5), at(16.0, 17.5));
            b.line_to(at(4.0, 17.5));
            lines(b, &[(6.8, 14.7), (4.0, 17.5), (6.8, 20.3)]);
            if icon == Icon::RepeatOne {
                lines(b, &[(11.0, 10.8), (12.4, 10.0), (12.4, 14.0)]);
            }
        }
        Icon::Heart | Icon::HeartFilled => {
            b.move_to(at(12.0, 20.0));
            b.bezier_curve_to(at(5.5, 15.2), at(3.0, 12.4), at(3.0, 9.0));
            b.bezier_curve_to(at(3.0, 6.2), at(5.1, 4.2), at(7.6, 4.2));
            b.bezier_curve_to(at(9.4, 4.2), at(11.0, 5.2), at(12.0, 6.8));
            b.bezier_curve_to(at(13.0, 5.2), at(14.6, 4.2), at(16.4, 4.2));
            b.bezier_curve_to(at(18.9, 4.2), at(21.0, 6.2), at(21.0, 9.0));
            b.bezier_curve_to(at(21.0, 12.4), at(18.5, 15.2), at(12.0, 20.0));
            b.close();
        }
        Icon::Volume | Icon::Muted => {
            lines(
                b,
                &[
                    (3.5, 9.5),
                    (7.0, 9.5),
                    (11.5, 5.5),
                    (11.5, 18.5),
                    (7.0, 14.5),
                    (3.5, 14.5),
                ],
            );
            b.close();
            if icon == Icon::Volume {
                b.move_to(at(15.0, 9.0));
                b.quadratic_curve_to(at(17.6, 12.0), at(15.0, 15.0));
                b.move_to(at(17.8, 6.4));
                b.quadratic_curve_to(at(23.0, 12.0), at(17.8, 17.6));
            } else {
                lines(b, &[(15.5, 9.5), (20.5, 14.5)]);
                lines(b, &[(20.5, 9.5), (15.5, 14.5)]);
            }
        }
        Icon::Mix => {
            b.circle(at(12.0, 12.0), 2.0);
            for side in [-1.0, 1.0] {
                for (x, reach, y) in [(4.5, 7.5, 4.5), (7.5, 12.5, 7.5)] {
                    b.move_to(at(12.0 + side * x, 12.0 - y));
                    let middle = at(12.0 + side * reach, 12.0);
                    b.quadratic_curve_to(middle, at(12.0 + side * x, 12.0 + y));
                }
            }
        }
        Icon::PlayNext | Icon::AddToQueue | Icon::Remove => {
            lines(b, &[(4.0, 6.5), (20.0, 6.5)]);
            lines(b, &[(4.0, 12.0), (12.0, 12.0)]);
            lines(b, &[(4.0, 17.5), (12.0, 17.5)]);
            if icon == Icon::PlayNext {
                lines(b, &[(15.5, 11.5), (21.0, 15.0), (15.5, 18.5)]);
                b.close();
            } else {
                lines(b, &[(15.0, 15.0), (21.0, 15.0)]);
            }
            if icon == Icon::AddToQueue {
                lines(b, &[(18.0, 12.0), (18.0, 18.0)]);
            }
        }
        Icon::Save => {
            lines(b, &[(12.0, 5.0), (12.0, 19.0)]);
            lines(b, &[(5.0, 12.0), (19.0, 12.0)]);
        }
        Icon::Album => {
            b.circle(at(12.0, 12.0), 8.5);
            b.circle(at(12.0, 12.0), 2.2);
        }
        Icon::Artist => {
            b.circle(at(12.0, 8.0), 3.8);
            b.move_to(at(4.5, 20.0));
            b.bezier_curve_to(at(5.0, 13.5), at(19.0, 13.5), at(19.5, 20.0));
        }
        Icon::Share => {
            lines(b, &[(14.0, 4.5), (20.5, 10.5), (14.0, 16.5)]);
            b.move_to(at(20.5, 10.5));
            b.bezier_curve_to(at(10.0, 10.5), at(5.0, 13.5), at(3.5, 19.5));
        }
        Icon::Expand => {
            lines(b, &[(4.5, 9.5), (4.5, 4.5), (9.5, 4.5)]);
            lines(b, &[(14.5, 4.5), (19.5, 4.5), (19.5, 9.5)]);
            lines(b, &[(19.5, 14.5), (19.5, 19.5), (14.5, 19.5)]);
            lines(b, &[(9.5, 19.5), (4.5, 19.5), (4.5, 14.5)]);
        }
        Icon::Back => lines(b, &[(14.5, 6.0), (8.5, 12.0), (14.5, 18.0)]),
        Icon::Forward => lines(b, &[(9.5, 6.0), (15.5, 12.0), (9.5, 18.0)]),
    }
}
