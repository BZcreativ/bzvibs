//! When the playback session is written: whenever something a reopen should
//! notice has changed — the track, play or pause, a seek, the queue, the
//! volume — and, while a track plays, every few seconds as its position
//! moves. Pure policy, so it is tested without a clock or a disk.

use rt_player::RepeatMode;
use std::time::{Duration, Instant};

/// Saves sit at least this far apart, so one drag of a slider writes once
/// rather than twenty times.
pub const MIN_SAVE_INTERVAL: Duration = Duration::from_secs(1);

/// Position is counted in steps of this many seconds. While a track plays
/// the step advances on its own, which is the periodic save.
pub const POSITION_STEP_SECS: f64 = 5.0;

/// The transport, as the session records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    Stopped,
    Loading,
    Playing,
    Paused,
}

/// Everything of the moment that the next launch should find unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub video_id: Option<String>,
    pub transport: Playback,
    pub queue_len: usize,
    pub queue_index: usize,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    /// Volume and pre-mute volume, bit for bit.
    pub volume: (u32, u32),
    /// See [`POSITION_STEP_SECS`].
    pub position_step: u64,
}

/// The position rounded into a step. Anything odd (a negative number, not a
/// number) counts as the start.
pub fn position_step(position_secs: f64) -> u64 {
    if position_secs.is_finite() && position_secs >= 0.0 {
        (position_secs / POSITION_STEP_SECS) as u64
    } else {
        0
    }
}

#[derive(Debug, Default)]
pub struct Checkpoint {
    saved: Option<Signature>,
    last_save: Option<Instant>,
    /// A save is written off the UI thread; while one is out, the next waits,
    /// so two writes can never land in the wrong order.
    in_flight: bool,
}

impl Checkpoint {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the session should be written now.
    pub fn due(&self, now: &Signature, at: Instant) -> bool {
        self.saved.as_ref() != Some(now)
            && !self.in_flight
            && self
                .last_save
                .is_none_or(|t| at.duration_since(t) >= MIN_SAVE_INTERVAL)
    }

    /// A write of `signature` is on its way.
    pub fn started(&mut self, signature: &Signature, at: Instant) {
        self.saved = Some(signature.clone());
        self.last_save = Some(at);
        self.in_flight = true;
    }

    /// The write landed, or failed; either way another may go.
    pub fn finished(&mut self) {
        self.in_flight = false;
    }

    /// Forget what was saved: the next call decides afresh (used when the
    /// session is replaced from disk at launch).
    pub fn reset(&mut self) {
        self.saved = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signature(position: f64) -> Signature {
        Signature {
            video_id: Some("v0".into()),
            transport: Playback::Playing,
            queue_len: 3,
            queue_index: 1,
            shuffle: false,
            repeat: RepeatMode::Off,
            volume: (1_000_000, 1_000_000),
            position_step: position_step(position),
        }
    }

    #[test]
    fn a_change_is_saved_once_and_not_again_until_something_moves() {
        let mut checkpoint = Checkpoint::new();
        let now = Instant::now();
        assert!(checkpoint.due(&signature(10.0), now));
        checkpoint.started(&signature(10.0), now);
        // In flight, then landed: the same state never writes again.
        assert!(!checkpoint.due(&signature(10.0), now + MIN_SAVE_INTERVAL));
        checkpoint.finished();
        assert!(!checkpoint.due(&signature(10.0), now + MIN_SAVE_INTERVAL));
        // A pause is a change.
        let mut paused = signature(10.0);
        paused.transport = Playback::Paused;
        assert!(checkpoint.due(&paused, now + MIN_SAVE_INTERVAL));
    }

    #[test]
    fn playing_saves_as_the_position_steps_forward() {
        let mut checkpoint = Checkpoint::new();
        let now = Instant::now();
        checkpoint.started(&signature(10.0), now);
        checkpoint.finished();
        // Inside the same five-second step there is nothing new to write.
        assert!(!checkpoint.due(&signature(14.9), now + MIN_SAVE_INTERVAL));
        assert!(checkpoint.due(&signature(15.0), now + MIN_SAVE_INTERVAL));
    }

    #[test]
    fn a_seek_while_paused_is_a_change() {
        let mut checkpoint = Checkpoint::new();
        let now = Instant::now();
        let paused = signature(30.0);
        checkpoint.started(&paused, now);
        checkpoint.finished();
        assert!(checkpoint.due(&signature(95.0), now + MIN_SAVE_INTERVAL));
    }

    #[test]
    fn saves_are_held_apart_and_never_overlap() {
        let mut checkpoint = Checkpoint::new();
        let now = Instant::now();
        checkpoint.started(&signature(0.0), now);
        // A second change while the first write is out waits for it.
        assert!(!checkpoint.due(&signature(10.0), now + Duration::from_secs(9)));
        checkpoint.finished();
        // And for the interval, so a slider drag writes once.
        assert!(!checkpoint.due(
            &signature(10.0),
            now + MIN_SAVE_INTERVAL - Duration::from_millis(1)
        ));
        assert!(checkpoint.due(&signature(10.0), now + MIN_SAVE_INTERVAL));
    }

    #[test]
    fn position_steps_round_down_and_tolerate_rubbish() {
        assert_eq!(position_step(0.0), 0);
        assert_eq!(position_step(4.9), 0);
        assert_eq!(position_step(5.0), 1);
        assert_eq!(position_step(61.0), 12);
        assert_eq!(position_step(-3.0), 0);
        assert_eq!(position_step(f64::NAN), 0);
        assert_eq!(position_step(f64::INFINITY), 0);
    }
}
