//! The lyric pane's scrolling as pure state: the line being sung is kept
//! centred by short eased moves, and the user's own scrolling holds that
//! off for a few seconds so a line can be read ahead. No UI and no clock of
//! its own, so it is tested without a window.

use std::time::{Duration, Instant};

/// Height of one lyric line, and the space above the first and below the
/// last. A line gets a row of this height whatever its length — two lines
/// of text at the pane's width, the rest clipped — which is what lets the
/// offset of any line be worked out without measuring anything.
pub const ROW_HEIGHT: f32 = 46.0;
pub const PAD: f32 = 14.0;

/// A move to a new line takes this long.
const MOVE: Duration = Duration::from_millis(320);
/// After the user scrolls, auto-scroll stays off this long.
pub const HOLD: Duration = Duration::from_secs(5);
/// A reported offset this close to the one asked for is the pane doing as
/// it was told, not the user.
const OURS_PX: f32 = 3.0;
/// The view's height until the pane has said otherwise.
const ASSUMED_VIEW: f32 = 600.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Move {
    from: f32,
    to: f32,
    started: Instant,
}

#[derive(Debug, Default)]
pub struct LyricScroll {
    /// The line last followed, so a line is followed once, not every tick.
    followed: Option<usize>,
    moving: Option<Move>,
    hold_until: Option<Instant>,
    /// The offset last asked of the pane.
    requested: Option<f32>,
    /// The offset the pane was last known to be at.
    current: f32,
    view: f32,
}

impl LyricScroll {
    /// Forget everything: the pane is showing another track.
    pub fn reset(&mut self) {
        *self = LyricScroll::default();
    }

    pub fn content_height(&self, lines: usize) -> f32 {
        2.0 * PAD + lines as f32 * ROW_HEIGHT
    }

    /// The offset that puts `line` in the middle of the view, as far as
    /// the pane has to give.
    pub fn offset_for(&self, line: usize, lines: usize) -> f32 {
        let view = if self.view > 0.0 {
            self.view
        } else {
            ASSUMED_VIEW
        };
        let centre = PAD + (line as f32 + 0.5) * ROW_HEIGHT;
        (centre - view / 2.0).clamp(0.0, (self.content_height(lines) - view).max(0.0))
    }

    /// Whether the user's scrolling is holding auto-scroll off.
    pub fn is_held(&self, now: Instant) -> bool {
        self.hold_until.is_some_and(|until| until > now)
    }

    fn start(&mut self, line: usize, lines: usize, now: Instant) {
        self.followed = Some(line);
        self.moving = Some(Move {
            from: self.current,
            to: self.offset_for(line, lines),
            started: now,
        });
    }

    /// Follow the sung line. Called every tick with the line being sung (or
    /// `None` before the first line); starts a move when it changes, unless
    /// the user is reading ahead.
    pub fn follow(&mut self, active: Option<usize>, lines: usize, now: Instant) {
        // Regression: a move in progress used to be restarted on every tick
        // of the same line, and so never finished.
        if active.is_none() || self.followed == active || self.is_held(now) {
            return;
        }
        self.start(active.unwrap_or_default(), lines, now);
    }

    /// Advance the move in progress and return the offset to ask of the
    /// pane now. `None` when the pane is where it should be.
    pub fn step(&mut self, now: Instant) -> Option<f32> {
        let moving = self.moving?;
        let t = (now.saturating_duration_since(moving.started)).as_millis() as f32
            / MOVE.as_millis() as f32;
        // Ease out: quick to start, settling at the end.
        let t = t.clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        let y = moving.from + (moving.to - moving.from) * eased;
        self.current = y;
        self.requested = Some(y);
        if t >= 1.0 {
            self.moving = None;
        }
        Some(y)
    }

    /// The pane reports where it is. A report near what was asked for is
    /// the pane doing as it was told; any other is the user scrolling, and
    /// it holds auto-scroll off.
    pub fn scrolled(&mut self, offset: f32, view: f32, now: Instant) {
        self.view = view;
        let ours = self
            .requested
            .is_some_and(|asked| (offset - asked).abs() <= OURS_PX);
        let moved = (offset - self.current).abs() > OURS_PX;
        if !ours && moved {
            self.hold_until = Some(now + HOLD);
            self.moving = None;
        }
        self.current = offset;
    }

    /// Bring the sung line back to the middle now, whatever the user did.
    pub fn resync(&mut self, active: Option<usize>, lines: usize, now: Instant) {
        self.hold_until = None;
        self.requested = None;
        if let Some(line) = active {
            self.start(line, lines, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> Instant {
        Instant::now() + Duration::from_secs(secs)
    }

    #[test]
    fn a_line_is_centred_and_the_ends_stop_at_the_pane() {
        let mut scroll = LyricScroll::default();
        scroll.scrolled(0.0, 600.0, at(0));
        // The first line cannot be centred: nothing above it to show.
        assert_eq!(scroll.offset_for(0, 100), 0.0);
        // A line in the middle sits in the centre of the view.
        let middle = scroll.offset_for(50, 100);
        let centre_of_line = PAD + 50.5 * ROW_HEIGHT;
        assert!((middle - (centre_of_line - 300.0)).abs() < 0.01, "{middle}");
        // The last line: no further than the end of the content.
        let last = scroll.offset_for(99, 100);
        assert!(
            (last - (scroll.content_height(100) - 600.0)).abs() < 0.01,
            "{last}"
        );
        // Lyrics shorter than the pane do not scroll at all.
        assert_eq!(scroll.offset_for(3, 4), 0.0);
    }

    #[test]
    fn the_view_is_assumed_until_the_pane_says_how_tall_it_is() {
        let scroll = LyricScroll::default();
        let centre_of_line = PAD + 20.5 * ROW_HEIGHT;
        assert!((scroll.offset_for(20, 100) - (centre_of_line - 300.0)).abs() < 0.01);
    }

    #[test]
    fn a_new_line_starts_one_eased_move_that_settles_where_it_should() {
        let mut scroll = LyricScroll::default();
        let start = at(0);
        scroll.follow(Some(10), 100, start);
        let want = scroll.offset_for(10, 100);
        let mut offsets = Vec::new();
        // The first step is the tick the move starts on: still where it was.
        for tick in 0..=10 {
            if let Some(y) = scroll.step(start + Duration::from_millis(50 * tick)) {
                offsets.push(y);
            }
        }
        assert_eq!(offsets.first(), Some(&0.0), "starts from where it was");
        assert!((offsets.last().unwrap() - want).abs() < 0.01, "{offsets:?}");
        // Every step moves it further along, and the first steps move it most.
        assert!(offsets.windows(2).all(|pair| pair[1] >= pair[0]));
        assert!(
            offsets[1] - offsets[0] > offsets[6] - offsets[5],
            "{offsets:?}"
        );
        // Settled: nothing more to ask for, and the same line is not followed again.
        assert_eq!(scroll.step(start + Duration::from_secs(1)), None);
        scroll.follow(Some(10), 100, start + Duration::from_secs(1));
        assert_eq!(scroll.step(start + Duration::from_secs(1)), None);
    }

    #[test]
    fn following_the_same_line_every_tick_does_not_keep_moving() {
        let mut scroll = LyricScroll::default();
        let start = at(0);
        for tick in 0..40 {
            scroll.follow(Some(5), 100, start + Duration::from_millis(50 * tick));
            let _ = scroll.step(start + Duration::from_millis(50 * tick));
        }
        let settled = scroll.step(start + Duration::from_secs(3));
        assert_eq!(settled, None);
    }

    #[test]
    fn the_users_scrolling_holds_auto_scroll_off_until_it_wears_off() {
        let mut scroll = LyricScroll::default();
        let start = at(0);
        scroll.scrolled(0.0, 600.0, start);
        // The user scrolls up to read ahead.
        scroll.scrolled(400.0, 600.0, start);
        assert!(scroll.is_held(start));
        // The line changes while held: nothing moves.
        scroll.follow(Some(30), 100, start);
        assert_eq!(scroll.step(start), None);
        // Still held a second later; free after five.
        assert!(scroll.is_held(start + Duration::from_secs(4)));
        assert!(!scroll.is_held(start + Duration::from_secs(5)));
        // The next change of line is followed again.
        let later = start + Duration::from_secs(6);
        scroll.follow(Some(31), 100, later);
        assert!(scroll.step(later).is_some());
    }

    #[test]
    fn the_pane_reporting_what_was_asked_of_it_is_not_the_user() {
        let mut scroll = LyricScroll::default();
        let start = at(0);
        scroll.follow(Some(40), 100, start);
        for tick in 0..12 {
            let now = start + Duration::from_millis(50 * tick);
            if let Some(y) = scroll.step(now) {
                // The pane lands a fraction off what was asked, as panes do.
                scroll.scrolled(y + 1.5, 600.0, now);
            }
        }
        assert!(!scroll.is_held(start + Duration::from_secs(1)));
    }

    #[test]
    fn the_users_scrolling_during_a_move_cancels_it() {
        let mut scroll = LyricScroll::default();
        let start = at(0);
        scroll.follow(Some(40), 100, start);
        let asked = scroll.step(start).unwrap();
        // Not where the pane was asked to be: the user took over.
        scroll.scrolled(asked + 40.0, 600.0, start);
        assert!(scroll.is_held(start));
        assert_eq!(scroll.step(start + Duration::from_millis(100)), None);
    }

    #[test]
    fn the_first_report_of_a_pane_at_its_top_is_not_the_user() {
        // A pane says where it is as soon as it is laid out. With nothing
        // asked of it and nothing moved, that is not a reason to hold.
        let mut scroll = LyricScroll::default();
        let start = at(0);
        scroll.scrolled(0.0, 600.0, start);
        scroll.scrolled(0.0, 700.0, start);
        assert!(!scroll.is_held(start));
    }

    #[test]
    fn the_sync_pill_brings_the_sung_line_back_at_once() {
        let mut scroll = LyricScroll::default();
        let start = at(0);
        scroll.scrolled(0.0, 600.0, start);
        scroll.scrolled(900.0, 600.0, start);
        assert!(scroll.is_held(start));
        scroll.resync(Some(33), 100, start);
        assert!(!scroll.is_held(start));
        let want = scroll.offset_for(33, 100);
        let mut last = 0.0;
        for tick in 1..=10 {
            if let Some(y) = scroll.step(start + Duration::from_millis(50 * tick)) {
                last = y;
            }
        }
        assert!((last - want).abs() < 0.01, "{last}");
    }

    #[test]
    fn before_the_first_line_nothing_is_followed() {
        let mut scroll = LyricScroll::default();
        let start = at(0);
        scroll.follow(None, 100, start);
        assert_eq!(scroll.step(start), None);
        assert!(!scroll.is_held(start));
    }

    #[test]
    fn resetting_forgets_the_last_track() {
        let mut scroll = LyricScroll::default();
        let start = at(0);
        scroll.scrolled(500.0, 600.0, start);
        scroll.follow(Some(9), 100, start);
        scroll.reset();
        assert_eq!(scroll.step(start), None);
        assert_eq!(scroll.view, 0.0);
        assert_eq!(scroll.offset_for(0, 100), 0.0);
    }
}
