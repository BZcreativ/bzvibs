//! The player engine: one thread owning the output device, the feeder, and
//! the queue; one async loader (resolve, fetch with retries, decode,
//! resample, channel-fix); a prefetch cache so advancing inside a queue is
//! instant. The UI talks to it through [`PlayerHandle`] commands and reads
//! a snapshot of [`Status`].

use crate::queue::{AdvanceOutcome, RepeatMode, TrackQueue};
use rt_api::Track;
use rt_audio::{Player, decode, linear_resample};
use rt_stream::{FetchError, StreamResolver, VideoId, YtDlpResolver, fetch_full};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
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

#[derive(Debug, Clone, PartialEq)]
pub enum TransportState {
    Stopped,
    Loading(String),
    Playing,
    Paused,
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
    /// The queue's tracks in list order, and the play order as indices into
    /// them. Shared, so the per-tick clone stays cheap; the session saver
    /// reads the whole queue from here.
    pub queue: Arc<[Track]>,
    pub order: Arc<[usize]>,
    /// The latest notice and a sequence number that only grows: the UI shows
    /// each one once.
    pub notice: Option<(u64, Notice)>,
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
            queue: Arc::from(Vec::new()),
            order: Arc::from(Vec::new()),
            notice: None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Cmd {
    PlayQueue(Vec<Track>, usize),
    /// Replace the queue's tracks with an edited copy of the same list — a
    /// page appended, a like toggled — while the current track keeps playing.
    SyncQueue(Vec<Track>),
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

struct BootInfo {
    eq: Option<rt_audio::EqHandle>,
    tap: Option<rtrb::Consumer<f32>>,
    rate: u32,
}

enum Internal {
    Loaded {
        video_id: String,
        samples: Arc<Vec<f32>>,
    },
    LoadFailed {
        video_id: String,
        error: String,
    },
}

/// One load request: (video id, sample rate, channel count, answer channel).
type Job = (String, u32, u16, Sender<Internal>);

/// The output device's format.
#[derive(Clone, Copy)]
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
    /// The visualizer tap consumer (callback-side producer). Mutex is
    /// UI-side only; the audio callback never touches it.
    tap: Option<Arc<std::sync::Mutex<rtrb::Consumer<f32>>>>,
    device_rate: u32,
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
        let rate = boot.rate;
        Ok(PlayerHandle {
            tx,
            status,
            eq: boot.eq,
            tap: boot.tap.map(|t| Arc::new(std::sync::Mutex::new(t))),
            device_rate: rate,
        })
    }

    /// The output device sample rate (the tap's rate).
    pub fn device_rate(&self) -> u32 {
        self.device_rate
    }

    /// Live EQ control: store new gains from any thread; the audio callback
    /// picks them up on its next pass (lock-free, no glitch).
    pub fn eq(&self) -> Option<&rt_audio::EqHandle> {
        self.eq.as_ref()
    }

    /// Drain up to `buf.len()` samples from the tap, returning the count.
    /// Call from the UI tick; safe at any rate.
    pub fn drain_tap(&self, buf: &mut [f32]) -> usize {
        let Some(tap) = &self.tap else { return 0 };
        let Ok(mut consumer) = tap.lock() else {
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

/// Whether a loader failure means the video is gone for good, so its turn
/// need not ask again. Anything else — the network, the resolver — may
/// pass next time.
fn is_unavailable(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    [
        "unavailable",
        "private video",
        "removed",
        "does not exist",
        "not exist",
        "confirm your age",
        "age-restricted",
        "has been terminated",
    ]
    .iter()
    .any(|needle| error.contains(needle))
}

/// The engine's state, owned by its thread. Everything the deck touches
/// lives here, so "stand on the current track" and "that one failed" are
/// written once instead of once per entry point.
struct Engine {
    player: Player,
    layout: Layout,
    queue: Option<TrackQueue>,
    feeder: Option<Feeder>,
    status: Arc<Mutex<Status>>,
    cache: HashMap<String, Arc<Vec<f32>>>,
    /// Video ids sent to the loader and not yet answered.
    pending: HashSet<String>,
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
    /// Where the track being loaded should stand once it is in.
    resume: Option<f64>,
    /// Load failures in a row on the current queue.
    failures: usize,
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

    /// Hand a track to the loader, once per video id.
    fn load(&mut self, track: &Track) {
        if self.pending.contains(&track.video_id) {
            return;
        }
        self.pending.insert(track.video_id.clone());
        let _ = self.jobs.send((
            track.video_id.clone(),
            self.layout.rate,
            self.layout.channels,
            self.loaded.clone(),
        ));
    }

    /// Put decoded samples on the device. `resume` stands paused at that
    /// position instead of playing from the start.
    fn install(&mut self, samples: Arc<Vec<f32>>, resume: Option<f64>) {
        self.resume = None;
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
        let position_secs = match resume {
            Some(at) => {
                let at = resume_position(at, duration);
                feeder.seek_fraction(&mut self.player, (at / duration) as f32);
                self.player.pause();
                at
            }
            None => {
                self.player.resume();
                0.0
            }
        };
        if let Ok(mut s) = self.status.lock() {
            s.duration_secs = duration;
            s.position_secs = position_secs;
            s.transport = if resume.is_some() {
                TransportState::Paused
            } else {
                TransportState::Playing
            };
        }
        self.feeder = Some(feeder);
    }

    /// Stand on the queue's current track: mark it loading, then install it
    /// from the prefetch cache or hand it to the loader.
    fn play_current(&mut self, resume: Option<f64>) {
        let Some(track) = self.current() else {
            return;
        };
        self.feeder = None;
        self.player.pause();
        self.player.request_flush();
        self.resume = resume;
        if let Ok(mut s) = self.status.lock() {
            s.current = Some(track.clone());
            s.transport = TransportState::Loading(track.title.clone());
            s.position_secs = 0.0;
            s.duration_secs = 0.0;
            s.error = None;
        }
        self.publish();
        if let Some(hit) = self.cache.get(&track.video_id).cloned() {
            self.install(hit, resume);
        } else {
            self.load(&track);
        }
    }

    /// Stand on the queue's current track, paused at `resume` when given.
    /// Tracks already known not to load are stepped over without asking the
    /// loader again, until one is worth asking or the queue runs out.
    fn stand(&mut self, resume: Option<f64>) {
        let mut resume = resume;
        while let Some(track) = self.current() {
            if !self.known_bad.contains(&track.video_id) {
                self.play_current(resume);
                return;
            }
            // Whatever comes next starts from its beginning.
            resume = resume.map(|_| 0.0);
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
            self.stand(self.intent_paused.then_some(0.0));
        }
    }

    fn stop(&mut self, reason: Option<&str>) {
        self.feeder = None;
        self.player.pause();
        self.player.request_flush();
        if let Ok(mut s) = self.status.lock() {
            s.transport = TransportState::Stopped;
            s.error = reason.map(str::to_string);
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
            Internal::Loaded { video_id, samples } => {
                self.pending.remove(&video_id);
                self.cache.insert(video_id.clone(), samples.clone());
                if self.current().is_some_and(|t| t.video_id == video_id) {
                    let resume = self.intent_paused.then(|| self.resume.unwrap_or(0.0));
                    self.install(samples, resume);
                    // This one plays: the refusals before it no longer count.
                    self.failures = 0;
                }
            }
            Internal::LoadFailed { video_id, error } => {
                self.pending.remove(&video_id);
                eprintln!("load failed for {video_id}: {error}");
                if self.current().is_some_and(|t| t.video_id == video_id) {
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
                self.stand(None);
            }
            Cmd::SyncQueue(tracks) => {
                if let Some(q) = self.queue.as_mut() {
                    q.retarget(tracks);
                    self.publish();
                }
            }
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
                self.stand(Some(restored.position_secs));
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
                    // Nothing is in to hold or release (a queue that ran out,
                    // a session that never played); the next queue starts by
                    // itself. Releasing the device here would only run it on
                    // an empty ring.
                    self.intent_paused = false;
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
                        self.stand(self.intent_paused.then_some(0.0));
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
                self.stand(None);
            } else {
                self.stop(None);
            }
        } else {
            self.prefetch();
        }
    }

    /// Keep the next track that can play one resolve ahead of the queue. A
    /// track already known to be gone is looked past: the one after it is
    /// what the queue will need.
    fn prefetch(&mut self) {
        let next = self
            .queue
            .as_ref()
            .and_then(|q| q.upcoming().find(|t| !self.known_bad.contains(&t.video_id)))
            .cloned();
        let Some(next) = next else {
            return;
        };
        let fresh =
            !self.cache.contains_key(&next.video_id) && !self.pending.contains(&next.video_id);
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
            }
            let _ = boot.send(BootInfo {
                eq: None,
                tap: None,
                rate: 44_100,
            });
            return;
        }
    };
    let device = player.spec();
    let _ = player.start();
    // Stay paused until the first track installs: an unpaused empty ring
    // starves callbacks at boot (measured as spurious underruns).
    player.pause();
    let _ = boot.send(BootInfo {
        eq: Some(player.eq_handle()),
        tap: player.take_tap(),
        rate: device.rate,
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
            while let Ok((video_id, rate, channels, itx)) = job_rx.recv() {
                let msg = match VideoId::parse(&video_id) {
                    Ok(id) => {
                        let resolver = YtDlpResolver;
                        match rt.block_on(load_track(&resolver, &id, rate, channels)) {
                            Ok(samples) => Internal::Loaded {
                                video_id: id.as_str().to_string(),
                                samples: Arc::new(samples),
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
        queue: None,
        feeder: None,
        status,
        cache: HashMap::new(),
        pending: HashSet::new(),
        known_bad: HashSet::new(),
        jobs: job_tx,
        loaded: itx,
        intent_paused: false,
        resume: None,
        failures: 0,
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

async fn load_track(
    resolver: &YtDlpResolver,
    id: &VideoId,
    device_rate: u32,
    device_channels: u16,
) -> Result<Vec<f32>, String> {
    let mut last_err = String::new();
    for round in 0..3u32 {
        let resolved = resolver.resolve(id).await.map_err(|e| e.to_string())?;
        let mut err = match fetch_full(&resolved).await {
            Ok(bytes) => return decoded_to_device(bytes, device_rate, device_channels),
            Err(e) => e,
        };
        // One same-URL retry for a dropped connection. Anything pointing at
        // the URL itself — a stale 403, a truncation, a refused redirect —
        // goes straight to a fresh resolve next round.
        if matches!(err, FetchError::Http(_)) {
            tokio::time::sleep(Duration::from_millis(500)).await;
            err = match fetch_full(&resolved).await {
                Ok(bytes) => return decoded_to_device(bytes, device_rate, device_channels),
                Err(e) => e,
            };
        }
        last_err = format!("fetch: {err}");
        tokio::time::sleep(Duration::from_millis(300 * u64::from(round + 1))).await;
    }
    Err(last_err)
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
        assert!(is_unavailable("ERROR: Sign in to confirm your age"));
        // The network and the resolver itself get another chance.
        assert!(!is_unavailable("error sending request for url"));
        assert!(!is_unavailable(
            "yt-dlp failed: timed out waiting for the process"
        ));
        assert!(!is_unavailable("decode: InvalidData"));
    }
}
