//! The player engine: one thread owning the output device, the feeder, and
//! the queue; one async loader (resolve, fetch with retries, decode,
//! resample, channel-fix); a prefetch cache so advancing inside a queue is
//! instant. The UI talks to it through [`PlayerHandle`] commands and reads
//! a snapshot of [`Status`].

use crate::queue::{AdvanceOutcome, RepeatMode, TrackQueue};
use rt_api::Track;
use rt_audio::{Player, decode, linear_resample};
use rt_stream::{FetchError, ResolvedStream, StreamResolver, VideoId, YtDlpResolver, fetch_full};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A restored session resumes this close to a track's end from its start
/// instead, so it never opens on a track about to finish.
pub const RESUME_TAIL_SECS: f64 = 5.0;

/// Tracks the engine steps over in a row before it stops and reports. A
/// long liked list can hold several dead videos back to back; an outage
/// must not skip the whole queue.
const MAX_CONSECUTIVE_SKIPS: usize = 5;

/// How often to look for an output device while there is none.
const DEVICE_RETRY: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq)]
pub enum TransportState {
    Stopped,
    Loading(String),
    Playing,
    Paused,
}

/// Where a track's load stands, for the UI's loading indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadStage {
    /// Asking yt-dlp for a playable stream URL.
    Resolving,
    /// Downloading the audio bytes.
    Fetching,
    /// Decoding what came in.
    Decoding,
}

/// A snapshot of an in-flight load, published into [`Status`] each tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoadProgress {
    pub stage: LoadStage,
    /// 0..=1 while the total size is known; None while it is not
    /// (resolving, decoding, a total the probe never returned).
    pub frac: Option<f32>,
}

/// The `permille` value meaning "no percentage is known".
const PERMILLE_NONE: u16 = u16::MAX;

/// Bytes done over total as 0..=1000. An over-reporting `done` clamps to
/// the total; a total of 0 (size never known) gives the sentinel.
fn download_permille(done: u64, total: u64) -> u16 {
    if total == 0 {
        PERMILLE_NONE
    } else {
        ((done.min(total) as u128 * 1000) / total as u128) as u16
    }
}

/// One in-flight load, shared by the engine and the loader thread: progress
/// goes one way, cancellation the other. Relaxed orderings suffice — no
/// other data depends on them.
pub(crate) struct LiveLoad {
    stage: AtomicU8,
    permille: AtomicU16,
    /// Set by the engine once nobody waits for this load any more.
    cancelled: AtomicBool,
}

impl LiveLoad {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(LiveLoad {
            stage: AtomicU8::new(LoadStage::Resolving as u8),
            permille: AtomicU16::new(PERMILLE_NONE),
            cancelled: AtomicBool::new(false),
        })
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    async fn until_cancelled(&self) {
        while !self.is_cancelled() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Run `work` unless this load is cancelled first: `None`, with the
    /// work dropped where it stood.
    pub(crate) async fn unless_cancelled<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        tokio::select! {
            biased;
            () = self.until_cancelled() => None,
            done = work => Some(done),
        }
    }

    pub(crate) fn set_stage(&self, stage: LoadStage) {
        self.stage.store(stage as u8, Ordering::Relaxed);
    }

    pub(crate) fn set_progress(&self, done: u64, total: u64) {
        self.permille
            .store(download_permille(done, total), Ordering::Relaxed);
    }

    pub(crate) fn read(&self) -> LoadProgress {
        let stage = match self.stage.load(Ordering::Relaxed) {
            0 => LoadStage::Resolving,
            1 => LoadStage::Fetching,
            _ => LoadStage::Decoding,
        };
        let permille = self.permille.load(Ordering::Relaxed);
        LoadProgress {
            stage,
            frac: (permille != PERMILLE_NONE).then_some(permille as f32 / 1000.0),
        }
    }
}

/// Whether a loader result for `finished` concerns the track now standing.
/// Stale results — a prefetch overtaken by a user's next click — must not
/// touch the active load's progress.
fn concerns_current(finished: &str, current: Option<&Track>) -> bool {
    current.is_some_and(|t| t.video_id == finished)
}

/// Something the engine did on its own that the user should hear about once.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// The track would not load, so the queue moved on without it.
    Skipped {
        video_id: String,
        title: String,
        reason: String,
    },
    /// The recording asked for by [`Cmd::Swap`] would not load; the track
    /// that was playing still is.
    SwapFailed { video_id: String, reason: String },
}

#[derive(Debug, Clone)]
pub struct Status {
    pub current: Option<Track>,
    pub transport: TransportState,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub underruns: u64,
    pub queue_len: usize,
    pub queue_index: usize,
    pub volume_milli: u32,
    pub error: Option<String>,
    /// Grows every time the engine raises a new error: the UI shows each
    /// one once, so a dismissed banner stays dismissed while retries of
    /// the same failure do not re-raise it.
    pub error_seq: u64,
    /// The queue's tracks in list order, and the play order as indices into
    /// them. Shared, so the per-tick clone stays cheap; the session saver
    /// reads the whole queue from here.
    pub queue: Arc<[Track]>,
    pub order: Arc<[usize]>,
    /// The latest notice and a sequence number that only grows: the UI shows
    /// each one once.
    pub notice: Option<(u64, Notice)>,
    /// How the standing track's load is coming along, while the transport
    /// is [`TransportState::Loading`]; None the rest of the time.
    pub load_progress: Option<LoadProgress>,
}

impl Default for Status {
    fn default() -> Self {
        Status {
            current: None,
            transport: TransportState::Stopped,
            position_secs: 0.0,
            duration_secs: 0.0,
            underruns: 0,
            queue_len: 0,
            queue_index: 0,
            volume_milli: 1000,
            error: None,
            error_seq: 0,
            queue: Arc::from(Vec::new()),
            order: Arc::from(Vec::new()),
            notice: None,
            load_progress: None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Cmd {
    PlayQueue(Vec<Track>, usize),
    /// Replace the queue's tracks with an edited copy of the same list — a
    /// page appended, a like toggled — while the current track keeps playing.
    SyncQueue(Vec<Track>),
    /// Put a track right after the current one (`next`), or last.
    Insert {
        track: Track,
        next: bool,
    },
    /// Take a track out of the queue, by video id.
    Remove(String),
    /// Carry on with another recording of the current track: a song's music
    /// video, or the song again. What plays now plays on until it is in.
    Swap(Track),
    /// Bring back a queue from a saved session, standing on its track.
    RestoreQueue(RestoredQueue),
    Pause,
    Resume,
    Toggle,
    Next,
    Prev,
    Seek(f32),
    SetVolume(u32),
    SetShuffle(bool),
    SetRepeat(RepeatMode),
    Shutdown,
}

/// A queue as a saved session left it.
#[derive(Debug, Clone)]
pub struct RestoredQueue {
    pub tracks: Vec<Track>,
    /// Play order as indices into `tracks`; repaired if incomplete.
    pub order: Vec<usize>,
    /// Position in `order` of the track to stand on.
    pub cursor: usize,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    /// Where to stand in that track; see [`RESUME_TAIL_SECS`].
    pub position_secs: f64,
}

/// The visualizer's end of the output, replaced when the device is. The
/// mutex is never touched by the audio callback.
struct Tap {
    samples: Option<rtrb::Consumer<f32>>,
    rate: u32,
}

struct BootInfo {
    eq: Option<rt_audio::EqHandle>,
    tap: Arc<Mutex<Tap>>,
}

enum Internal {
    Loaded {
        video_id: String,
        samples: Arc<Vec<f32>>,
        /// The format the samples were brought to.
        layout: Layout,
    },
    LoadFailed {
        video_id: String,
        error: String,
    },
}

/// One load request: (video id, device format, answer channel, live
/// progress handle).
type Job = (String, Layout, Sender<Internal>, Arc<LiveLoad>);

/// The output device's format.
#[derive(Clone, Copy, PartialEq)]
struct Layout {
    rate: u32,
    channels: u16,
}

#[derive(Clone)]
pub struct PlayerHandle {
    tx: Sender<Cmd>,
    status: Arc<Mutex<Status>>,
    /// Clone of the engine's EQ handle, handed back during spawn; None only
    /// when the output device failed to open before the handshake.
    eq: Option<rt_audio::EqHandle>,
    tap: Arc<Mutex<Tap>>,
}

impl PlayerHandle {
    pub fn spawn() -> Result<PlayerHandle, String> {
        let (tx, rx) = std::sync::mpsc::channel::<Cmd>();
        let status = Arc::new(Mutex::new(Status::default()));
        let status_thread = status.clone();
        let (boot_tx, boot_rx) = std::sync::mpsc::channel::<BootInfo>();
        std::thread::Builder::new()
            .name("rt-player".into())
            .spawn(move || engine(rx, status_thread, boot_tx))
            .map_err(|e| format!("player thread spawn: {e}"))?;
        let boot = boot_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|e| format!("engine boot handshake: {e}"))?;
        Ok(PlayerHandle {
            tx,
            status,
            eq: boot.eq,
            tap: boot.tap,
        })
    }

    /// The output device sample rate (the tap's rate).
    pub fn device_rate(&self) -> u32 {
        self.tap.lock().map_or(44_100, |tap| tap.rate)
    }

    /// Live EQ control: store new gains from any thread; the audio callback
    /// picks them up on its next pass (lock-free, no glitch).
    pub fn eq(&self) -> Option<&rt_audio::EqHandle> {
        self.eq.as_ref()
    }

    /// Drain up to `buf.len()` samples from the tap, returning the count.
    /// Call from the UI tick; safe at any rate.
    pub fn drain_tap(&self, buf: &mut [f32]) -> usize {
        let Ok(mut tap) = self.tap.lock() else {
            return 0;
        };
        let Some(consumer) = tap.samples.as_mut() else {
            return 0;
        };
        let mut n = 0;
        for slot in buf.iter_mut() {
            match consumer.pop() {
                Ok(v) => {
                    *slot = v;
                    n += 1;
                }
                Err(_) => break,
            }
        }
        n
    }

    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Where playback stands in this video, once it is the one playing.
    pub(crate) fn position_in(&self, video_id: &str) -> Option<f64> {
        let status = self.status.lock().ok()?;
        let ready = matches!(
            status.transport,
            TransportState::Playing | TransportState::Paused
        );
        let current = status.current.as_ref()?;
        (ready && current.video_id == video_id).then_some(status.position_secs)
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
}

struct Feeder {
    samples: Arc<Vec<f32>>,
    channels: usize,
    rate: u32,
    fed_samples: usize,
}

impl Feeder {
    fn frames_total(&self) -> f64 {
        self.samples.len() as f64 / self.channels.max(1) as f64
    }

    fn feed(&mut self, player: &mut Player) {
        let chunk = 4800 * self.channels;
        while self.fed_samples < self.samples.len() {
            let end = (self.fed_samples + chunk).min(self.samples.len());
            let n = player.queue(&self.samples[self.fed_samples..end]);
            self.fed_samples += n;
            if n == 0 {
                break;
            }
        }
    }

    fn finished_pushing(&self) -> bool {
        self.fed_samples >= self.samples.len()
    }

    fn position_secs(&self, player: &Player) -> f64 {
        let buffered = player.buffered_samples() as f64 / self.channels.max(1) as f64;
        ((self.fed_samples as f64 / self.channels.max(1) as f64) - buffered).max(0.0)
            / self.rate as f64
    }

    fn seek_fraction(&mut self, player: &mut Player, fraction: f32) {
        let mut target = (fraction.clamp(0.0, 1.0) * self.samples.len() as f32) as usize;
        target -= target % self.channels.max(1);
        self.fed_samples = target;
        player.request_flush();
    }
}

/// Where a restored track should stand: where the session left off, unless
/// that is in its last seconds.
fn resume_position(position_secs: f64, duration_secs: f64) -> f64 {
    if duration_secs - position_secs < RESUME_TAIL_SECS {
        0.0
    } else {
        position_secs.clamp(0.0, duration_secs)
    }
}

/// Whether a loader failure means the video is gone for good — or behind
/// a sign-in wall ("Sign in to confirm you're not a bot", age checks) —
/// so its turn need not ask again: retrying an anonymous resolve cannot
/// clear a wall, and without the retry the feeder stops re-picking the
/// same doomed track. Anything else — the network, the resolver — may
/// pass next time. (The resolver presents the session cookie, so the
/// walls are rare; this is the graceful path when they still happen.)
fn is_unavailable(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    [
        "unavailable",
        "private video",
        "removed",
        "does not exist",
        "not exist",
        "sign in to confirm",
        "age-restricted",
        "has been terminated",
    ]
    .iter()
    .any(|needle| error.contains(needle))
}

/// The next track that can play. One already known to be gone is looked
/// past: the one after it is what the queue will need.
fn next_playable<'a>(queue: &'a TrackQueue, known_bad: &HashSet<String>) -> Option<&'a Track> {
    queue.upcoming().find(|t| !known_bad.contains(&t.video_id))
}

/// Whether a track's decoded audio is worth its memory (some 80 MB): the
/// standing track, the one before it, and the one prefetched.
fn worth_keeping(video_id: &str, queue: &TrackQueue, known_bad: &HashSet<String>) -> bool {
    [
        queue.previous(),
        queue.current(),
        next_playable(queue, known_bad),
    ]
    .into_iter()
    .flatten()
    .any(|t| t.video_id == video_id)
}

/// The engine's state, owned by its thread. Everything the deck touches
/// lives here, so "stand on the current track" and "that one failed" are
/// written once instead of once per entry point.
struct Engine {
    player: Player,
    layout: Layout,
    tap: Arc<Mutex<Tap>>,
    /// When to try again to open an output device, while there is none.
    reopen_at: Option<Instant>,
    queue: Option<TrackQueue>,
    feeder: Option<Feeder>,
    status: Arc<Mutex<Status>>,
    cache: HashMap<String, Arc<Vec<f32>>>,
    /// Video ids sent to the loader and not yet answered, with the live
    /// handle each job reports its progress through.
    pending: HashMap<String, Arc<LiveLoad>>,
    /// Video ids the loader has refused since the last track that played.
    /// Never asked for twice in a row: one dead video in a liked list must
    /// not cost a resolve every time its turn comes up.
    known_bad: HashSet<String>,
    jobs: Sender<Job>,
    loaded: Sender<Internal>,
    /// Whether the user wants silence. A restored session starts this way,
    /// and a pause pressed while a track is still loading holds until it is
    /// in.
    intent_paused: bool,
    /// Where the track being loaded should stand once it is in, in seconds.
    resume: f64,
    /// Load failures in a row on the current queue.
    failures: usize,
    /// The recording to put in the current track's place once it is loaded.
    swap: Option<Track>,
    /// Sequence number of the next notice.
    notice_seq: u64,
}

impl Engine {
    /// Mirror the queue into the status for the UI: counts for the bar, and
    /// the tracks with their play order for the session saver.
    fn publish(&self) {
        let Some(q) = self.queue.as_ref() else {
            return;
        };
        if let Ok(mut s) = self.status.lock() {
            s.queue_len = q.len();
            s.queue_index = q.queue_index();
            s.queue = Arc::from(q.tracks());
            s.order = Arc::from(q.order());
        }
    }

    fn notice(&mut self, notice: Notice) {
        self.notice_seq += 1;
        if let Ok(mut s) = self.status.lock() {
            s.notice = Some((self.notice_seq, notice));
        }
    }

    fn current(&self) -> Option<Track> {
        self.queue.as_ref().and_then(|q| q.current()).cloned()
    }

    /// Give up every load but `wanted`'s: the loader takes one at a time, and
    /// the track standing now must not queue behind tracks already left.
    fn cancel_loads_except(&mut self, wanted: &str) {
        self.pending.retain(|id, live| {
            let keep = id == wanted;
            if !keep {
                live.cancel();
            }
            keep
        });
    }

    /// Hand a track to the loader, once per video id.
    fn load(&mut self, track: &Track) {
        if self.pending.contains_key(&track.video_id) {
            return;
        }
        let live = LiveLoad::new();
        self.pending.insert(track.video_id.clone(), live.clone());
        let _ = self.jobs.send((
            track.video_id.clone(),
            self.layout,
            self.loaded.clone(),
            live,
        ));
    }

    /// Put decoded samples on the device, standing `at` seconds in, and play
    /// them unless the user wants silence.
    fn install(&mut self, samples: Arc<Vec<f32>>, at: f64) {
        self.resume = 0.0;
        let paused = self.intent_paused;
        let mut feeder = Feeder {
            samples,
            channels: self.layout.channels as usize,
            rate: self.layout.rate,
            fed_samples: 0,
        };
        self.player.request_flush();
        // Wait for the callback to consume the flush, pre-fill the ring,
        // then resume — the device never sees an empty unpaused ring.
        let waited = Instant::now();
        while self.player.flush_pending() && waited.elapsed() < Duration::from_millis(100) {
            std::thread::sleep(Duration::from_millis(1));
        }
        // A flush still outstanding would throw the new track's first
        // samples away with the old ones; the feeder tick fills the ring
        // once it has been carried out.
        if !self.player.flush_pending() {
            feeder.feed(&mut self.player);
        }
        let duration = feeder.frames_total() / self.layout.rate as f64;
        let position_secs = resume_position(at, duration);
        if position_secs > 0.0 {
            feeder.seek_fraction(&mut self.player, (position_secs / duration) as f32);
        }
        if paused {
            self.player.pause();
        } else {
            self.player.resume();
        }
        if let Ok(mut s) = self.status.lock() {
            s.duration_secs = duration;
            s.position_secs = position_secs;
            s.transport = if paused {
                TransportState::Paused
            } else {
                TransportState::Playing
            };
            s.load_progress = None;
        }
        self.feeder = Some(feeder);
    }

    /// Stand on the queue's current track, `at` seconds in: mark it loading,
    /// then install it from the prefetch cache or hand it to the loader.
    fn play_current(&mut self, at: f64) {
        let Some(track) = self.current() else {
            return;
        };
        self.swap = None;
        self.feeder = None;
        self.player.pause();
        self.player.request_flush();
        self.resume = at;
        if let Ok(mut s) = self.status.lock() {
            s.current = Some(track.clone());
            s.transport = TransportState::Loading(track.title.clone());
            // Seeded so the very first frame already shows a stage; the
            // loader's live handle takes over on the next tick.
            s.load_progress = Some(LoadProgress {
                stage: LoadStage::Resolving,
                frac: None,
            });
            s.position_secs = 0.0;
            s.duration_secs = 0.0;
            s.error = None;
        }
        self.publish();
        self.cancel_loads_except(&track.video_id);
        if let Some(hit) = self.cache.get(&track.video_id).cloned() {
            self.install(hit, at);
        } else {
            self.load(&track);
        }
    }

    /// Stand on the queue's current track, `at` seconds in.
    /// Tracks already known not to load are stepped over without asking the
    /// loader again, until one is worth asking or the queue runs out.
    fn stand(&mut self, mut at: f64) {
        while let Some(track) = self.current() {
            if !self.known_bad.contains(&track.video_id) {
                self.play_current(at);
                return;
            }
            // Whatever comes next starts from its beginning.
            at = 0.0;
            self.failures += 1;
            if !self.step_past(&track, "it would not load") {
                return;
            }
        }
    }

    /// Move the queue past `failed`, the track that was standing. `false`
    /// when there is nothing to move on to — the end of the queue, the same
    /// track again under repeat-one, or too many failures in a row — and
    /// playback has stopped with the reason.
    fn step_past(&mut self, failed: &Track, reason: &str) -> bool {
        let next = self.queue.as_mut().and_then(|q| match q.advance() {
            AdvanceOutcome::Play(_) | AdvanceOutcome::SameTrack => q.current().cloned(),
            AdvanceOutcome::Stop => None,
        });
        let moved_on = match next {
            Some(track) => {
                self.failures <= MAX_CONSECUTIVE_SKIPS && track.video_id != failed.video_id
            }
            None => false,
        };
        if !moved_on {
            self.stop(Some(reason));
            return false;
        }
        self.notice(Notice::Skipped {
            video_id: failed.video_id.clone(),
            title: failed.title.clone(),
            reason: reason.to_string(),
        });
        self.publish();
        true
    }

    /// The loader refused the track that was standing.
    fn current_failed(&mut self, error: String) {
        let Some(failed) = self.current() else {
            return;
        };
        self.known_bad.insert(failed.video_id.clone());
        self.failures += 1;
        if self.step_past(&failed, &error) {
            self.stand(0.0);
        }
    }

    /// Play another recording of the current track from where this one is.
    fn swap_to(&mut self, track: Track) {
        self.swap = None;
        if concerns_current(&track.video_id, self.current().as_ref()) {
            return;
        }
        let at = self.feeder.as_ref().map(|f| f.position_secs(&self.player));
        if at.is_none() || self.cache.contains_key(&track.video_id) {
            // Nothing is playing to carry on with, or nothing to wait for.
            if let Some(q) = self.queue.as_mut() {
                q.replace_current(track);
            }
            self.play_current(at.unwrap_or(self.resume));
        } else {
            self.cancel_loads_except(&track.video_id);
            self.load(&track);
            self.swap = Some(track);
        }
    }

    fn is_swap(&self, video_id: &str) -> bool {
        concerns_current(video_id, self.swap.as_ref())
    }

    fn stop(&mut self, reason: Option<&str>) {
        self.feeder = None;
        self.player.pause();
        self.player.request_flush();
        if let Ok(mut s) = self.status.lock() {
            s.transport = TransportState::Stopped;
            s.error = reason.map(str::to_string);
            // A fresh reason is a new error for the UI's once-per-error
            // banner; clearing (None) is not one.
            if reason.is_some() {
                s.error_seq = s.error_seq.wrapping_add(1);
            }
            s.load_progress = None;
            if reason.is_none() {
                s.position_secs = 0.0;
            }
        }
    }

    /// Hold or release playback. With nothing loaded this only sets the
    /// intent: the track still on its way in obeys it when it arrives, so a
    /// pause pressed mid-load is never undone by the load finishing.
    fn set_paused(&mut self, paused: bool) {
        self.intent_paused = paused;
        if paused {
            self.player.pause();
        } else if self.feeder.is_some() {
            // With nothing in yet there is nothing to run: the install
            // brings the device up itself.
            self.player.resume();
        }
        if let Ok(mut s) = self.status.lock() {
            match (paused, &s.transport) {
                (true, TransportState::Playing) => s.transport = TransportState::Paused,
                (false, TransportState::Paused) => s.transport = TransportState::Playing,
                _ => {}
            }
        }
    }

    fn message(&mut self, msg: Internal) {
        match msg {
            // Brought to the format of a device since replaced; the track was
            // asked for again if it is still wanted.
            Internal::Loaded { layout, .. } if layout != self.layout => {}
            Internal::Loaded {
                video_id, samples, ..
            } => {
                self.pending.remove(&video_id);
                self.cache.insert(video_id.clone(), samples.clone());
                if self.is_swap(&video_id)
                    && let Some(track) = self.swap.take()
                {
                    self.swap_to(track);
                    return;
                }
                if let Some(q) = self.queue.as_ref() {
                    self.cache
                        .retain(|id, _| worth_keeping(id, q, &self.known_bad));
                }
                // install() clears the loading indicator; a stale result
                // (this track was overtaken) leaves the standing track's
                // progress alone.
                if concerns_current(&video_id, self.current().as_ref()) {
                    self.install(samples, self.resume);
                    // This one plays: the refusals before it no longer count.
                    self.failures = 0;
                }
            }
            Internal::LoadFailed { video_id, error } => {
                self.pending.remove(&video_id);
                eprintln!("load failed for {video_id}: {error}");
                if self.is_swap(&video_id) {
                    self.swap = None;
                    self.notice(Notice::SwapFailed {
                        video_id,
                        reason: error,
                    });
                    return;
                }
                if concerns_current(&video_id, self.current().as_ref()) {
                    self.current_failed(error);
                } else if is_unavailable(&error) {
                    // A prefetch of a video that is gone for good: its turn
                    // will not ask again. A failure that may have been the
                    // network's keeps its chance.
                    self.known_bad.insert(video_id);
                }
            }
        }
    }

    /// Apply one command. `false` tells the thread to shut down.
    fn command(&mut self, cmd: Cmd) -> bool {
        match cmd {
            Cmd::Shutdown => return false,
            Cmd::PlayQueue(tracks, start) => {
                let (repeat, shuffle) = match self.queue.as_ref() {
                    Some(q) => (q.repeat, q.shuffle),
                    None => (RepeatMode::Off, false),
                };
                let mut q = TrackQueue::new(tracks, start);
                q.repeat = repeat;
                // A new list under shuffle starts shuffled, clicked track
                // first.
                if shuffle {
                    q.set_shuffle(true, crate::queue::seed_from("ui"));
                }
                self.queue = Some(q);
                self.intent_paused = false;
                self.failures = 0;
                self.known_bad.clear();
                self.stand(0.0);
            }
            Cmd::SyncQueue(tracks) => {
                if let Some(q) = self.queue.as_mut() {
                    q.retarget(tracks);
                    self.publish();
                }
            }
            Cmd::Insert { track, next } => {
                self.known_bad.remove(&track.video_id);
                if let Some(q) = self.queue.as_mut() {
                    q.insert(track, next);
                    self.publish();
                }
            }
            Cmd::Remove(video_id) => {
                if let Some(q) = self.queue.as_mut() {
                    q.remove(&video_id);
                    self.publish();
                }
            }
            Cmd::Swap(track) => self.swap_to(track),
            Cmd::RestoreQueue(restored) => {
                self.queue = Some(TrackQueue::restore(
                    restored.tracks,
                    restored.order,
                    restored.cursor,
                    restored.shuffle,
                    restored.repeat,
                ));
                self.intent_paused = true;
                self.failures = 0;
                self.known_bad.clear();
                self.publish();
                self.stand(restored.position_secs);
            }
            Cmd::Pause => self.set_paused(true),
            Cmd::Resume => self.set_paused(false),
            Cmd::Toggle => {
                let stopped = self
                    .status
                    .lock()
                    .map(|s| s.transport == TransportState::Stopped)
                    .unwrap_or(true);
                if stopped {
                    // The queue ran out or gave up: play the track it still
                    // stands on again, with every refusal forgiven.
                    self.intent_paused = false;
                    self.failures = 0;
                    self.known_bad.clear();
                    self.stand(0.0);
                } else {
                    self.set_paused(!self.intent_paused);
                }
            }
            Cmd::Next | Cmd::Prev => {
                let forward = matches!(cmd, Cmd::Next);
                let outcome = self
                    .queue
                    .as_mut()
                    .map(|q| if forward { q.advance() } else { q.go_back() });
                match outcome {
                    Some(AdvanceOutcome::Play(_)) | Some(AdvanceOutcome::SameTrack) => {
                        self.stand(0.0);
                    }
                    Some(AdvanceOutcome::Stop) => self.stop(None),
                    None => {}
                }
            }
            Cmd::Seek(fraction) => {
                if let Some(f) = self.feeder.as_mut() {
                    f.seek_fraction(&mut self.player, fraction);
                    if let Ok(mut s) = self.status.lock() {
                        s.position_secs = f.position_secs(&self.player);
                    }
                }
            }
            Cmd::SetVolume(milli) => {
                self.player.set_volume_milli(milli);
                if let Ok(mut s) = self.status.lock() {
                    s.volume_milli = milli.min(1000);
                }
            }
            Cmd::SetShuffle(on) => {
                if let Some(q) = self.queue.as_mut() {
                    q.set_shuffle(on, crate::queue::seed_from("ui"));
                }
                self.publish();
            }
            Cmd::SetRepeat(mode) => {
                if let Some(q) = self.queue.as_mut() {
                    q.repeat = mode;
                }
            }
        }
        true
    }

    /// Feeder tick: top up the ring, mirror position, detect the end of a
    /// track, and keep the next one prefetched.
    fn tick(&mut self) {
        if self.player.device_lost() {
            self.replace_device();
        }
        self.publish_load_progress();
        let Some(f) = self.feeder.as_mut() else {
            return;
        };
        // Hold off only while a flush is still pending; otherwise keep
        // the ring topped up.
        if !self.player.flush_pending() {
            f.feed(&mut self.player);
        }
        let drained = self.player.buffered_samples() == 0 && f.finished_pushing();
        let pos = f.position_secs(&self.player);
        {
            let mut s = self.status.lock().unwrap();
            if s.transport == TransportState::Playing {
                s.position_secs = pos;
            }
            s.underruns = self.player.underruns();
        }
        if drained {
            let next = self.queue.as_mut().and_then(|q| match q.advance() {
                AdvanceOutcome::Play(_) | AdvanceOutcome::SameTrack => q.current().cloned(),
                AdvanceOutcome::Stop => None,
            });
            if next.is_some() {
                self.stand(0.0);
            } else {
                self.stop(None);
            }
        } else {
            self.prefetch();
        }
    }

    /// The output device is gone or no longer the default: move playback to
    /// the one that is, where it stood. With none to be had, say so and keep
    /// looking.
    fn replace_device(&mut self) {
        if self.reopen_at.is_some_and(|at| Instant::now() < at) {
            return;
        }
        let first_try = self.reopen_at.is_none();
        let mut player = match self.player.reopen() {
            Ok(player) => player,
            Err(e) => {
                self.reopen_at = Some(Instant::now() + DEVICE_RETRY);
                if first_try && let Ok(mut s) = self.status.lock() {
                    s.error = Some(format!("output device: {e}"));
                    s.error_seq = s.error_seq.wrapping_add(1);
                }
                return;
            }
        };
        if !first_try && let Ok(mut s) = self.status.lock() {
            s.error = None;
        }
        self.reopen_at = None;
        let device = player.spec();
        let layout = Layout {
            rate: device.rate,
            channels: device.channels,
        };
        if let Ok(mut tap) = self.tap.lock() {
            *tap = Tap {
                samples: player.take_tap(),
                rate: layout.rate,
            };
        }
        let standing = self
            .feeder
            .take()
            .map(|f| (f.position_secs(&self.player), f.samples));
        self.player = player;
        let same_layout = layout == self.layout;
        self.layout = layout;
        if !same_layout {
            // Everything decoded or on its way is in the old format.
            self.cache.clear();
            self.cancel_loads_except("");
            if let Some(track) = self.swap.clone() {
                self.load(&track);
            }
        }
        match standing {
            Some((at, samples)) if same_layout => self.install(samples, at),
            Some((at, _)) => self.play_current(at),
            None if !same_layout && self.loading() => self.play_current(self.resume),
            None => {}
        }
    }

    fn loading(&self) -> bool {
        self.status
            .lock()
            .is_ok_and(|s| matches!(s.transport, TransportState::Loading(_)))
    }

    /// Mirror the standing track's load telemetry into the status. Only the
    /// track now standing counts: a prefetch still running after the user
    /// clicked something else keeps loading unseen.
    fn publish_load_progress(&mut self) {
        if !self.loading() {
            return;
        }
        let progress = self
            .current()
            .and_then(|t| self.pending.get(&t.video_id))
            .map(|live| live.read());
        if let Ok(mut s) = self.status.lock() {
            s.load_progress = progress;
        }
    }

    /// Keep the next track that can play one resolve ahead of the queue.
    fn prefetch(&mut self) {
        let next = self
            .queue
            .as_ref()
            .and_then(|q| next_playable(q, &self.known_bad))
            .cloned();
        let Some(next) = next else {
            return;
        };
        let fresh =
            !self.cache.contains_key(&next.video_id) && !self.pending.contains_key(&next.video_id);
        if fresh {
            self.load(&next);
        }
    }

    /// Take one load result off the loader's channel and apply it. `true`
    /// when there was one.
    fn loaded_result(&mut self, irx: &Receiver<Internal>) -> bool {
        match irx.try_recv() {
            Ok(msg) => {
                self.message(msg);
                std::thread::sleep(Duration::from_millis(5));
                true
            }
            Err(_) => false,
        }
    }
}

fn engine(rx: Receiver<Cmd>, status: Arc<Mutex<Status>>, boot: Sender<BootInfo>) {
    let mut player = match Player::open() {
        Ok(p) => p,
        Err(e) => {
            if let Ok(mut s) = status.lock() {
                s.error = Some(format!("output device: {e}"));
                s.error_seq = s.error_seq.wrapping_add(1);
            }
            let _ = boot.send(BootInfo {
                eq: None,
                tap: Arc::new(Mutex::new(Tap {
                    samples: None,
                    rate: 44_100,
                })),
            });
            return;
        }
    };
    let device = player.spec();
    let _ = player.start();
    // Stay paused until the first track installs: an unpaused empty ring
    // starves callbacks at boot (measured as spurious underruns).
    player.pause();
    let tap = Arc::new(Mutex::new(Tap {
        samples: player.take_tap(),
        rate: device.rate,
    }));
    let _ = boot.send(BootInfo {
        eq: Some(player.eq_handle()),
        tap: tap.clone(),
    });

    let (itx, irx) = std::sync::mpsc::channel::<Internal>();
    // Loader thread with a current-thread runtime: resolve (yt-dlp child) +
    // fetch (reqwest) + decode. This exact shape is the one measured working;
    // running the same chain on a multi-thread runtime hung the fetch
    // (2026-11-18), so the loader stays single-threaded by design.
    let (job_tx, job_rx) = std::sync::mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("rt-loader".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("loader runtime: {e}");
                    return;
                }
            };
            rt_api::oauth::remove_resolver_cookie_file();
            while let Ok((video_id, layout, itx, live)) = job_rx.recv() {
                let msg = match VideoId::parse(&video_id) {
                    Ok(id) => {
                        let resolver = YtDlpResolver {
                            use_session: true,
                            video: false,
                        };
                        let cache_dir = rt_config::resolve_cache::resolve_dir();
                        let load = load_track(&resolver, &id, layout, &live, &cache_dir);
                        let Some(loaded) = rt.block_on(live.unless_cancelled(load)) else {
                            continue;
                        };
                        match loaded {
                            Ok(samples) => Internal::Loaded {
                                video_id: id.as_str().to_string(),
                                samples: Arc::new(samples),
                                layout,
                            },
                            Err(e) => Internal::LoadFailed {
                                video_id: id.as_str().to_string(),
                                error: e,
                            },
                        }
                    }
                    Err(e) => Internal::LoadFailed {
                        video_id,
                        error: e.to_string(),
                    },
                };
                let _ = itx.send(msg);
            }
        })
        .ok();

    let mut engine = Engine {
        player,
        layout: Layout {
            rate: device.rate,
            channels: device.channels,
        },
        tap,
        reopen_at: None,
        queue: None,
        feeder: None,
        status,
        cache: HashMap::new(),
        pending: HashMap::new(),
        known_bad: HashSet::new(),
        jobs: job_tx,
        loaded: itx,
        intent_paused: false,
        resume: 0.0,
        failures: 0,
        swap: None,
        notice_seq: 0,
    };

    loop {
        let cmd = match rx.try_recv() {
            Ok(cmd) => Some(cmd),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Cmd::Shutdown),
        };
        let had_cmd = cmd.is_some();

        if let Some(cmd) = cmd
            && !engine.command(cmd)
        {
            break;
        }

        // Keep the loop responsive: apply one load result per iteration,
        // after the command so a pause pressed just before a load lands
        // wins.
        if engine.loaded_result(&irx) {
            continue;
        }

        engine.tick();

        std::thread::sleep(Duration::from_millis(if had_cmd { 5 } else { 20 }));
    }
}

async fn load_track<R: StreamResolver>(
    resolver: &R,
    id: &VideoId,
    device: Layout,
    live: &LiveLoad,
    cache_dir: &std::path::Path,
) -> Result<Vec<f32>, String> {
    let mut last_err = String::new();
    for round in 0..3u32 {
        live.set_stage(LoadStage::Resolving);
        let resolved = if round == 0 {
            // Within the cache's TTL this answers at once, without the
            // several-second resolver round-trip.
            obtain_resolved_with(resolver, id.as_str(), cache_dir, now_ms()).await?
        } else {
            // A retry means the old URL is suspect: resolve fresh and
            // refresh the cache with the new answer.
            let resolved = resolver.resolve(id).await.map_err(|e| e.to_string())?;
            cache_store(cache_dir, id.as_str(), &resolved, now_ms());
            resolved
        };
        live.set_stage(LoadStage::Fetching);
        let mut err =
            match fetch_full(&resolved, |done, total| live.set_progress(done, total)).await {
                Ok(bytes) => return decode_to_device(bytes, device, live),
                Err(e) => e,
            };
        // One same-URL retry for a dropped connection. Anything pointing at
        // the URL itself — a stale 403, a truncation, a refused redirect —
        // goes straight to a fresh resolve next round.
        if matches!(err, FetchError::Http(_)) {
            tokio::time::sleep(Duration::from_millis(500)).await;
            err = match fetch_full(&resolved, |done, total| live.set_progress(done, total)).await {
                Ok(bytes) => return decode_to_device(bytes, device, live),
                Err(e) => e,
            };
        }
        last_err = format!("fetch: {err}");
        tokio::time::sleep(Duration::from_millis(300 * u64::from(round + 1))).await;
    }
    Err(last_err)
}

/// Decode a fetched track and bring it to the device's layout, with the
/// decode stage on the live handle so the indicator does not sit on a
/// finished fetch.
fn decode_to_device(bytes: Vec<u8>, device: Layout, live: &LiveLoad) -> Result<Vec<f32>, String> {
    live.set_stage(LoadStage::Decoding);
    decoded_to_device(bytes, device.rate, device.channels)
}

/// The resolved stream for a load: a cache entry within its TTL answers
/// without the resolver at all; on a miss the resolver runs and its
/// answer is cached for the next ask.
async fn obtain_resolved_with<R: StreamResolver>(
    resolver: &R,
    video_id: &str,
    dir: &std::path::Path,
    now_ms: u64,
) -> Result<ResolvedStream, String> {
    if let Some(cached) = rt_config::resolve_cache::load_resolve_from(dir, video_id, now_ms) {
        // The file was written by an earlier run — untrusted like any
        // other disk content — so the shape is re-checked on the way out,
        // offline; the address checks ran when the URL was minted.
        let url = rt_api::guard_shape(&cached.url).map_err(|e| e.to_string())?;
        return Ok(ResolvedStream {
            url,
            headers: cached.headers,
        });
    }
    let id = VideoId::parse(video_id).map_err(|e| e.to_string())?;
    let resolved = resolver.resolve(&id).await.map_err(|e| e.to_string())?;
    cache_store(dir, video_id, &resolved, now_ms);
    Ok(resolved)
}

/// Store a fresh resolve for the next ask; a cache that cannot be written
/// never blocks playback.
fn cache_store(dir: &std::path::Path, video_id: &str, resolved: &ResolvedStream, now_ms: u64) {
    if let Err(e) = rt_config::resolve_cache::store_resolve_to(
        dir,
        video_id,
        &rt_config::resolve_cache::CachedResolve {
            url: resolved.url.to_string(),
            headers: resolved.headers.clone(),
            resolved_at_ms: now_ms,
        },
    ) {
        eprintln!("[resolve-cache] store failed: {e}");
    }
}

/// Wall-clock milliseconds since the epoch; 0 if the clock is before the
/// epoch, which only makes entries look fresh — harmless.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Decode a fetched stream and bring it to the device's layout.
fn decoded_to_device(
    bytes: Vec<u8>,
    device_rate: u32,
    device_channels: u16,
) -> Result<Vec<f32>, String> {
    let decoded = decode(Box::new(Cursor::new(bytes))).map_err(|e| e.to_string())?;
    let resampled = linear_resample(
        &decoded.samples,
        decoded.channels as usize,
        decoded.rate,
        device_rate,
    );
    Ok(fix_channels(
        resampled,
        decoded.channels as usize,
        device_channels as usize,
    ))
}

/// Duplicate or drop channels to match the device layout.
fn fix_channels(samples: Vec<f32>, from: usize, to: usize) -> Vec<f32> {
    if from == to || to == 0 || from == 0 {
        return samples;
    }
    let frames = samples.len() / from;
    let mut out = Vec::with_capacity(frames * to);
    for f in 0..frames {
        let frame = &samples[f * from..f * from + from];
        for c in 0..to {
            out.push(frame[c % from]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_stream::ResolveError;

    #[test]
    fn channel_fix_duplicates_mono_to_stereo_and_back() {
        let mono = vec![1.0, 2.0, 3.0];
        let stereo = fix_channels(mono.clone(), 1, 2);
        assert_eq!(stereo, vec![1.0, 1.0, 2.0, 2.0, 3.0, 3.0]);
        let back = fix_channels(stereo, 2, 1);
        assert_eq!(back, mono);
    }

    #[test]
    fn channel_fix_is_identity_when_layouts_match() {
        let s = vec![0.5, 0.25, 0.5, 0.25];
        assert_eq!(fix_channels(s.clone(), 2, 2), s);
    }

    #[test]
    fn a_restored_position_in_the_last_seconds_starts_the_track_over() {
        // Mid-track: stand where the session left off.
        assert_eq!(resume_position(61.0, 214.0), 61.0);
        // Within the last five seconds, and past the end: from the start.
        assert_eq!(resume_position(210.0, 214.0), 0.0);
        assert_eq!(resume_position(999.0, 214.0), 0.0);
        // A track shorter than the tail itself starts over as well.
        assert_eq!(resume_position(1.0, 3.0), 0.0);
    }

    #[test]
    fn only_a_video_that_is_gone_for_good_is_remembered_as_unplayable() {
        // The resolver's own wording for dead videos.
        assert!(is_unavailable(
            "yt-dlp failed: ERROR: [youtube] aaaaaaaaaaa: This video is unavailable"
        ));
        assert!(is_unavailable(
            "ERROR: Private video. Sign in if you've been granted access"
        ));
        assert!(is_unavailable(
            "ERROR: Video unavailable. This video contains content from X, who has blocked it"
        ));
        // Sign-in walls are terminal for the session too: the sanitized
        // bot-check message the resolver actually produces. Retrying an
        // anonymous resolve used to re-pick the same track forever.
        assert!(is_unavailable("ERROR: Sign in to confirm your age"));
        assert!(is_unavailable(
            "yt-dlp failed: ERROR: [youtube] 0am_BfODDvc: Sign in to confirm you\u{2019}re not a bot."
        ));
        // The network and the resolver itself get another chance.
        assert!(!is_unavailable("error sending request for url"));
        assert!(!is_unavailable(
            "yt-dlp failed: timed out waiting for the process"
        ));
        assert!(!is_unavailable("decode: InvalidData"));
    }

    fn track(id: &str) -> Track {
        Track {
            video_id: id.into(),
            title: "probe".into(),
            artist: "probe".into(),
            album: None,
            duration: "3:33".into(),
            kind: rt_api::TrackKind::Song,
        }
    }

    #[test]
    fn only_the_standing_track_and_its_neighbours_keep_their_audio() {
        let ids = ["a", "b", "c", "dead", "e", "f"];
        let queue = TrackQueue::new(ids.map(track).to_vec(), 2);
        let known_bad = HashSet::from(["dead".to_string()]);
        let kept: Vec<&str> = ids
            .into_iter()
            .filter(|id| worth_keeping(id, &queue, &known_bad))
            .collect();
        assert_eq!(kept, ["b", "c", "e"]);
    }

    #[test]
    fn download_permille_maps_clamps_and_stays_unknown_without_a_total() {
        // The whole file: 1000.
        assert_eq!(download_permille(1_000, 1_000), 1000);
        // Half of a two-million-byte file.
        assert_eq!(download_permille(1_000_000, 2_000_000), 500);
        // A chunk overshooting the total clamps instead of rounding above it.
        assert_eq!(download_permille(1_500, 1_000), 1000);
        // No known size: the sentinel the UI reads as "no percentage".
        assert_eq!(download_permille(42, 0), PERMILLE_NONE);
    }

    #[test]
    fn a_live_load_round_trips_stage_and_known_unknown_fractions() {
        let live = LiveLoad::new();
        assert_eq!(
            live.read(),
            LoadProgress {
                stage: LoadStage::Resolving,
                frac: None
            }
        );
        live.set_stage(LoadStage::Fetching);
        live.set_progress(250, 1000);
        assert_eq!(
            live.read(),
            LoadProgress {
                stage: LoadStage::Fetching,
                frac: Some(0.25)
            }
        );
        // The fetch finished, then decode took over: the bar sits full.
        live.set_progress(1000, 1000);
        live.set_stage(LoadStage::Decoding);
        assert_eq!(
            live.read(),
            LoadProgress {
                stage: LoadStage::Decoding,
                frac: Some(1.0)
            }
        );
    }

    #[tokio::test]
    async fn cancelling_a_load_drops_work_that_would_never_end() {
        let live = LiveLoad::new();
        let load = live.unless_cancelled(std::future::pending::<()>());
        let (outcome, ()) = tokio::join!(load, async { live.cancel() });
        assert_eq!(outcome, None);
        // Cancelled while still queued: the work never starts.
        let started = async { panic!("must not run") };
        assert_eq!(live.unless_cancelled(started).await, None::<()>);
        assert_eq!(LiveLoad::new().unless_cancelled(async { 7 }).await, Some(7));
    }

    #[test]
    fn a_load_result_only_concerns_the_track_now_standing() {
        // The track the user clicked last.
        let standing = track("bbbbbbbbbbb");
        assert!(concerns_current("bbbbbbbbbbb", Some(&standing)));
        // A prefetch overtaken by that click is stale: its result must not
        // touch the standing track's loading indicator.
        assert!(!concerns_current("aaaaaaaaaaa", Some(&standing)));
        // Nothing standing: nothing to concern.
        assert!(!concerns_current("bbbbbbbbbbb", None));
    }

    // ---- resolve cache ----

    /// A resolver that counts how often it was asked: the point of the
    /// cache is answering without it.
    struct RecordingResolver {
        calls: std::sync::atomic::AtomicUsize,
    }

    impl StreamResolver for RecordingResolver {
        async fn resolve(&self, _id: &VideoId) -> Result<ResolvedStream, ResolveError> {
            self.calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(ResolvedStream {
                url: url::Url::parse(
                    "https://rr3---sn-x.googlevideo.com/videoplayback?itag=140&clen=3459077",
                )
                .unwrap(),
                headers: vec![("User-Agent".into(), "com.google.ios.youtube/19.29.1".into())],
            })
        }
    }

    fn calls_of(resolver: &RecordingResolver) -> usize {
        resolver.calls.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0),
        ))
    }

    const NOW: u64 = 1_000_000_000;

    fn stored_entry(url: &str, at_ms: u64) -> rt_config::resolve_cache::CachedResolve {
        rt_config::resolve_cache::CachedResolve {
            url: url.into(),
            headers: vec![("User-Agent".into(), "stored-ua".into())],
            resolved_at_ms: at_ms,
        }
    }

    #[tokio::test]
    async fn a_fresh_cache_entry_answers_without_the_resolver() {
        let dir = temp_dir("rt-player-resolve-test");
        std::fs::create_dir_all(&dir).unwrap();
        let resolver = RecordingResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let url = "https://rr1---sn-y.googlevideo.com/videoplayback?itag=140";
        rt_config::resolve_cache::store_resolve_to(&dir, "dQw4w9WgXcQ", &stored_entry(url, NOW))
            .unwrap();
        let resolved = obtain_resolved_with(&resolver, "dQw4w9WgXcQ", &dir, NOW + 1)
            .await
            .unwrap();
        assert_eq!(calls_of(&resolver), 0, "the cache must answer alone");
        assert_eq!(resolved.url.as_str(), url);
        assert!(
            resolved
                .headers
                .iter()
                .any(|(k, v)| k == "User-Agent" && v == "stored-ua"),
            "the stored headers are replayed: {:?}",
            resolved.headers
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn without_an_entry_the_resolver_runs_and_its_answer_is_cached() {
        let dir = temp_dir("rt-player-resolve-test");
        std::fs::create_dir_all(&dir).unwrap();
        let resolver = RecordingResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let first = obtain_resolved_with(&resolver, "dQw4w9WgXcQ", &dir, NOW)
            .await
            .unwrap();
        assert_eq!(calls_of(&resolver), 1);
        // The answer landed on disk, and the next ask within the TTL does
        // not pay the resolver again.
        let second = obtain_resolved_with(&resolver, "dQw4w9WgXcQ", &dir, NOW + 1)
            .await
            .unwrap();
        assert_eq!(calls_of(&resolver), 1);
        assert_eq!(second.url, first.url);
        let stored =
            rt_config::resolve_cache::load_resolve_from(&dir, "dQw4w9WgXcQ", NOW + 1).unwrap();
        assert_eq!(stored.url, first.url.as_str());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_expired_entry_sends_the_resolver_again_and_refreshes_the_cache() {
        let dir = temp_dir("rt-player-resolve-test");
        std::fs::create_dir_all(&dir).unwrap();
        let resolver = RecordingResolver {
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let old = "https://rr9---sn-old.googlevideo.com/videoplayback?itag=140";
        rt_config::resolve_cache::store_resolve_to(
            &dir,
            "dQw4w9WgXcQ",
            &stored_entry(old, NOW - rt_config::resolve_cache::RESOLVE_TTL_MS),
        )
        .unwrap();
        let resolved = obtain_resolved_with(&resolver, "dQw4w9WgXcQ", &dir, NOW)
            .await
            .unwrap();
        assert_eq!(calls_of(&resolver), 1, "an expired entry is not served");
        assert_ne!(resolved.url.as_str(), old);
        let stored = rt_config::resolve_cache::load_resolve_from(&dir, "dQw4w9WgXcQ", NOW).unwrap();
        assert_eq!(stored.url, resolved.url.as_str());
        assert_eq!(stored.resolved_at_ms, NOW, "the entry is refreshed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
