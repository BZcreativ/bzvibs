//! The player controller gluing search results to the audio pipeline.

pub mod player;
pub mod queue;
pub mod video;

pub use player::{
    Cmd, LoadProgress, LoadStage, Notice, PlayerHandle, RESUME_TAIL_SECS, RestoredQueue, Status,
    TransportState,
};
pub use queue::{AdvanceOutcome, RepeatMode, TrackQueue};
pub use video::{Frame, VideoEvent, Watching, watch};
