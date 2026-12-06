//! Live probes for the plan's verification boxes. Development surface, not
//! product UI.
//!
//! No probe names a file: a dump goes to stdout and everything said about
//! it to stderr, so the shell decides where a dump lands. (`cookie` is the
//! one exception that predates this rule: its file holds a secret, which
//! must stay out of argv and shell history.)

use rt_api::{ApiClient, Track, TrackKind};
use rt_stream::{StreamResolver, VideoId, YtDlpResolver};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One dump on stdout, on a line of its own.
fn emit(raw: &str) {
    let mut out = std::io::stdout().lock();
    let written = out
        .write_all(raw.as_bytes())
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush());
    if written.is_err() {
        eprintln!("could not write the dump to stdout");
        std::process::exit(1);
    }
}

pub fn run(args: &[String]) {
    match (
        args.first().map(String::as_str),
        args.get(1).map(String::as_str),
    ) {
        (Some("search"), Some(query)) => search(query),
        (Some("stream"), Some(video_id)) => stream(video_id),
        (Some("play"), Some(video_id)) => play(video_id),
        (Some("lyrics"), Some(video_id)) => lyrics(video_id),
        (Some("auth"), _) => auth(),
        (Some("cookie"), Some(path)) => cookie(path),
        (Some("login"), maybe_timeout) => login(
            maybe_timeout
                .and_then(|t| t.parse::<u64>().ok())
                .unwrap_or(300),
        ),
        (Some("fetchmt"), Some(video_id)) => fetch_mt(video_id),
        (Some("liked"), maybe_dump) => liked(maybe_dump == Some("dump")),
        (Some("browse"), Some(browse_id)) => browse(
            browse_id,
            args.get(2).map(String::as_str),
            args.get(3).map(String::as_str),
            args.get(4).map(String::as_str),
        ),
        (Some("lyricsraw"), Some(video_id)) => lyrics_raw(video_id),
        (Some("raw"), Some(path)) => raw(path, args.get(2).map(String::as_str)),
        (Some("restore"), _) => restore(),
        (Some("rate"), Some(video_id)) => rate(video_id, args.get(2).map(String::as_str)),
        (Some("feed"), Some(what)) => feed_probe(what),
        (Some("timed"), Some(query)) => timed_probe(query),
        (Some("sync"), Some(video_id)) => sync(
            video_id,
            args.get(2).map(String::as_str),
            args.get(3).map(String::as_str),
            args.get(4).map(String::as_str),
            args.get(5)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(60),
        ),
        _ => {
            eprintln!(
                "usage: bzvibs probe search <query> | probe stream <video_id> | probe play <video_id> | probe cookie <file> | probe auth | probe liked [dump] | probe browse <browse_id> [params] [token] [click] | probe restore | probe rate <video_id> <like|unlike> | probe feed <home|explore|charts|releases|moods|podcasts> | probe timed <query> | probe sync <video_id> <artist> <title> <m:ss> [secs] | probe lyricsraw <video_id> | probe raw <path> '<json body>'. Dumps go to stdout, everything else to stderr."
            );
            std::process::exit(2);
        }
    }
}

/// Poll the engine until `done` holds for its status, or `secs` pass.
fn wait_for(
    handle: &rt_player::PlayerHandle,
    secs: u64,
    done: impl Fn(&rt_player::Status) -> bool,
) -> Option<rt_player::Status> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let status = handle.status();
        if done(&status) {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// `bzvibs probe restore` — the session path on the real engine and output
/// device: the queue comes back standing on its track, paused where the
/// session left it, plays on from there, takes an edited copy of its list
/// without cutting the current track, and steps over a dead track without
/// asking the loader twice. Muted throughout; needs `yt-dlp` on PATH.
fn restore() {
    let track = |id: &str, title: &str| Track {
        video_id: id.into(),
        title: title.into(),
        artist: "probe".into(),
        album: None,
        duration: "3:33".into(),
        kind: TrackKind::Song,
    };
    let title = |s: &rt_player::Status| {
        s.current
            .as_ref()
            .map(|t| format!("{} ({})", t.title, t.video_id))
            .unwrap_or_default()
    };
    let handle = match rt_player::PlayerHandle::spawn() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("player spawn failed: {e}");
            std::process::exit(1);
        }
    };
    // Nothing is audible: this probe is about where the engine stands.
    handle.send(rt_player::Cmd::SetVolume(0));
    let gone = track("aaaaaaaaaaa", "gone");
    let first = track("dQw4w9WgXcQ", "first");
    let second = track("kJQP7kiw5Fk", "second");
    let third = track("lYBUbBu4W08", "third");
    handle.send(rt_player::Cmd::RestoreQueue(rt_player::RestoredQueue {
        tracks: vec![first.clone(), gone.clone(), second.clone(), third.clone()],
        order: vec![0, 1, 2, 3],
        cursor: 0,
        shuffle: false,
        repeat: rt_player::RepeatMode::Off,
        position_secs: 100.0,
    }));
    let started = Instant::now();

    // 1. The queue comes back standing on its track, paused where the
    //    session left it.
    let paused = wait_for(&handle, 60, |s| {
        s.transport == rt_player::TransportState::Paused
    })
    .unwrap_or_else(|| handle.status());
    println!("stood_paused_ms: {}", started.elapsed().as_millis());
    println!("current: {}", title(&paused));
    println!(
        "position_secs: {:.1}  duration: {:.1}",
        paused.position_secs, paused.duration_secs
    );
    let stood = paused
        .current
        .as_ref()
        .is_some_and(|t| t.video_id == first.video_id)
        && (98.0..=101.0).contains(&paused.position_secs);

    // 2. Resume plays on from there, not from the start. Each poll is
    //    printed: the first Playing status should sit right on the restored
    //    position, not seconds past it.
    handle.send(rt_player::Cmd::Resume);
    let resumed_started = Instant::now();
    let mut resumed_at = f64::NAN;
    for _ in 0..16 {
        let s = handle.status();
        println!(
            "  after_resume_ms: {}  transport: {}  position: {:.1}",
            resumed_started.elapsed().as_millis(),
            match &s.transport {
                rt_player::TransportState::Stopped => "Stopped".to_string(),
                rt_player::TransportState::Loading(what) => format!("Loading({what})"),
                rt_player::TransportState::Playing => "Playing".to_string(),
                rt_player::TransportState::Paused => "Paused".to_string(),
            },
            s.position_secs
        );
        if s.transport == rt_player::TransportState::Playing {
            resumed_at = s.position_secs;
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    std::thread::sleep(Duration::from_secs(3));
    let later = handle.status();
    println!(
        "resumed_at_secs: {resumed_at:.1}  three_seconds_later: {:.1}  underruns: {}",
        later.position_secs, later.underruns
    );
    let resumed = (98.0..=101.5).contains(&resumed_at) && later.position_secs > resumed_at + 1.5;

    // 3. An edited copy of the list reaches the queue. The current track
    //    left this one, and keeps playing all the same.
    handle.send(rt_player::Cmd::SyncQueue(vec![
        gone,
        second.clone(),
        third.clone(),
    ]));
    std::thread::sleep(Duration::from_millis(200));
    let synced = handle.status();
    println!(
        "after_sync current: {}  queue_len: {}",
        title(&synced),
        synced.queue_len
    );
    let kept = synced
        .current
        .as_ref()
        .is_some_and(|t| t.video_id == first.video_id)
        && synced.queue_len == 4
        && synced.transport == rt_player::TransportState::Playing;

    // 4. The dead track's turn. Its prefetch has been refused by now, and
    //    the track after it prefetched in its place, so Next steps over it
    //    without another word to the loader: one refusal for the dead
    //    video, and no wait at all.
    std::thread::sleep(Duration::from_secs(12));
    let next_started = Instant::now();
    handle.send(rt_player::Cmd::Next);
    let next = wait_for(&handle, 60, |s| {
        s.transport == rt_player::TransportState::Playing
            && s.current
                .as_ref()
                .is_some_and(|t| t.video_id == second.video_id)
    });
    let after = next.unwrap_or_else(|| handle.status());
    println!(
        "next current: {}  in {} ms  position: {:.1}",
        title(&after),
        next_started.elapsed().as_millis(),
        after.position_secs
    );
    let skipped = matches!(
        &after.notice,
        Some((_, rt_player::Notice::Skipped { video_id, .. })) if video_id == "aaaaaaaaaaa"
    ) && next_started.elapsed() < Duration::from_secs(2)
        && after.position_secs < 2.0;
    handle.send(rt_player::Cmd::Shutdown);

    let ok = stood && resumed && kept && skipped;
    println!("stood={stood} resumed={resumed} kept={kept} skipped={skipped}");
    println!("{}", if ok { "PASS" } else { "FAIL" });
    if !ok {
        std::process::exit(1);
    }
}

/// `bzvibs probe rate <video_id> <like|unlike>` — the like write on the real
/// account, with a read-back from the liked list. Unlike every other probe
/// this one changes the account, so it only runs when asked for by hand.
fn rate(video_id: &str, action: Option<&str>) {
    let Some(liked) = action
        .filter(|a| *a == "like" || *a == "unlike")
        .map(|a| a == "like")
    else {
        eprintln!("usage: bzvibs probe rate <video_id> <like|unlike>");
        std::process::exit(2);
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let client = match stored_client().await {
            Ok(c) => c,
            Err(e) => {
                println!("no session: {e}");
                std::process::exit(2);
            }
        };
        let started = Instant::now();
        match client.set_liked(video_id, liked).await {
            Ok(()) => println!(
                "{} sent in {} ms",
                if liked { "like" } else { "unlike" },
                started.elapsed().as_millis()
            ),
            Err(e) => {
                println!("rate failed: {e}");
                std::process::exit(1);
            }
        }
        // Read it back: a fresh like belongs at the very top of the list.
        match client.liked_page(None).await {
            Ok(page) => {
                let position = page.tracks.iter().position(|t| t.video_id == video_id);
                println!("position_in_liked_page_1: {:?}", position.map(|p| p + 1));
                let consistent =
                    position.is_some() == liked || (liked && position.is_some_and(|p| p < 3));
                println!("{}", if consistent { "PASS" } else { "FAIL" });
            }
            Err(e) => {
                println!("read-back failed: {e}");
                std::process::exit(1);
            }
        }
    });
}

/// A client built from the session the app itself restores at boot, so the
/// probes below run against the signed-in account without a cookie passing
/// through argv or a file. Read-only callers only: nothing in this path
/// writes to the account.
async fn stored_client() -> Result<rt_api::AuthedClient, String> {
    let cookie = rt_api::load_browser_cookie().ok_or_else(|| {
        "no stored session. Sign in once in the app, then probe again.".to_string()
    })?;
    rt_api::AuthedClient::from_browser_cookie(&cookie).await
}

/// `bzvibs probe liked [dump]` — read-only survey of the liked list. Three
/// pages go through the product path (`AuthedClient::liked_page`), each on
/// the token the previous page handed back, so continuation is proven end
/// to end. With `dump` the raw responses follow on stdout, one JSON object
/// per line (`browse_id`, `page`, `raw`), for fixture work; the survey
/// itself is on stderr.
fn liked(dump_pages: bool) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let client = match stored_client().await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("no session: {e}");
                std::process::exit(2);
            }
        };
        match client.playlists().await {
            Ok(briefs) => {
                eprintln!("library_playlists: {}", briefs.len());
                for b in briefs.iter().take(12) {
                    eprintln!("  id={} title={:?} tracks={}", b.id, b.title, b.track_count);
                }
            }
            Err(e) => eprintln!("library_playlists: ERR {e}"),
        }

        let started = Instant::now();
        let mut token: Option<String> = None;
        for page_no in 1..=3 {
            let page = match client.liked_page(token.as_deref()).await {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("liked page {page_no}: ERR {e}");
                    break;
                }
            };
            let songs = page
                .tracks
                .iter()
                .filter(|t| t.kind == TrackKind::Song)
                .count();
            eprintln!(
                "liked page {page_no}: {} tracks, songs {songs}, videos {}, liked_ids {}, more={}",
                page.tracks.len(),
                page.tracks.len() - songs,
                page.liked_ids.len(),
                page.more.is_some()
            );
            for t in page.tracks.iter().take(2) {
                eprintln!("  {} — {} [{}]", t.title, t.artist, t.video_id);
            }
            if dump_pages
                && let Ok(raw) = client
                    .browse_json("VLLM", None, token.as_deref().map(|t| (t, None)))
                    .await
            {
                emit(
                    &serde_json::json!({
                        "browse_id": "VLLM",
                        "page": page_no,
                        "raw": serde_json::from_str::<serde_json::Value>(&raw)
                            .unwrap_or(serde_json::Value::String(raw)),
                    })
                    .to_string(),
                );
            }
            match page.more {
                Some(t) => token = Some(t),
                None => break,
            }
        }
        eprintln!("liked_pages_elapsed_ms: {}", started.elapsed().as_millis());

        // Why the auto playlist and not YouTube's own liked-videos list: the
        // music client serves neither its bare nor its browse id.
        for id in ["LL", "VLLL"] {
            match client.browse_json(id, None, None).await {
                Ok(raw) => eprintln!(
                    "browse {id}: {} bytes, shelf {}, error {}",
                    raw.len(),
                    raw.contains("ShelfRenderer"),
                    raw.contains("\"error\"")
                ),
                Err(e) => eprintln!("browse {id}: ERR {e}"),
            }
        }
    });
}

/// `bzvibs probe browse <browse_id> [params] [token] [click]` — raw JSON of
/// one browse call on the stored session, for fixture work on new pages;
/// the JSON is stdout, what is said about it stderr. `params` selects a
/// view of the page (a mood on Home); `token` is the continuation the
/// previous page handed back and `click` the click-tracking value that
/// came with it.
fn browse(browse_id: &str, params: Option<&str>, token: Option<&str>, click: Option<&str>) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let client = match stored_client().await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("no session: {e}");
                std::process::exit(2);
            }
        };
        match client
            .browse_json(browse_id, params, token.map(|t| (t, click)))
            .await
        {
            Ok(raw) => {
                eprintln!("browse {browse_id}: {} bytes", raw.len());
                emit(&raw);
            }
            Err(e) => {
                eprintln!("browse {browse_id}: ERR {e}");
                std::process::exit(1);
            }
        }
    });
}

fn search(query: &str) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let started = Instant::now();
        let client = match ApiClient::new() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("client bootstrap failed: {e}");
                std::process::exit(1);
            }
        };
        let tracks: Vec<Track> = match client.search_songs(query).await {
            Ok(t) => t,
            Err(e) => {
                eprintln!("search failed: {e}");
                std::process::exit(1);
            }
        };
        let elapsed_ms = started.elapsed().as_millis();
        for (i, t) in tracks.iter().take(10).enumerate() {
            println!(
                "{}. {} - {} [{}] ({})",
                i + 1,
                t.title,
                t.artist,
                t.video_id,
                t.duration
            );
        }
        println!("results: {}", tracks.len());
        println!("elapsed_ms: {elapsed_ms}");
    });
}

fn stream(video_id: &str) {
    let id = match VideoId::parse(video_id) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let resolver = YtDlpResolver::default();
        if !resolver.is_available().await {
            eprintln!("yt-dlp not found in PATH");
            std::process::exit(1);
        }
        let started = Instant::now();
        let resolved = match resolver.resolve(&id).await {
            Ok(r) => r,
            Err(e) => {
                eprintln!("resolve failed: {e}");
                std::process::exit(1);
            }
        };
        println!("host: {}", resolved.url.host_str().unwrap_or("?"));
        println!(
            "url_roundtrip: {}",
            resolved.url.as_str().chars().take(160).collect::<String>()
        );
        println!("resolve_ms: {}", started.elapsed().as_millis());

        let bytes = match rt_stream::fetch_full(&resolved, |_, _| {}).await {
            Ok(b) => b,
            Err(e) => {
                eprintln!("fetch failed: {e}");
                std::process::exit(1);
            }
        };
        let ftyp = bytes.len() >= 8 && &bytes[4..8] == b"ftyp";
        println!("fetched_bytes: {}", bytes.len());
        println!("container_is_m4a_ftyp: {ftyp}");
    });
}

/// Headless end-to-end: engine thread, loader, feeder, real output device.
fn play(video_id: &str) {
    let id = match VideoId::parse(video_id) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let track = Track {
        video_id: id.as_str().to_string(),
        title: "probe track".into(),
        artist: "probe".into(),
        album: None,
        duration: "0:00".into(),
        kind: TrackKind::Song,
    };
    let handle = match rt_player::PlayerHandle::spawn() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("player spawn failed: {e}");
            std::process::exit(1);
        }
    };
    let started = Instant::now();
    handle.send(rt_player::Cmd::PlayQueue(vec![track], 0));

    // Wait for audio to actually start (Loading -> Playing transition).
    let mut playing_at: Option<Duration> = None;
    let mut last_report = Instant::now();
    while started.elapsed() < Duration::from_secs(30) {
        let s = handle.status();
        if last_report.elapsed() >= Duration::from_secs(2) {
            eprintln!(
                "t={:.0}s transport={:?} error={:?}",
                started.elapsed().as_secs(),
                s.transport,
                s.error
            );
            last_report = Instant::now();
        }
        if s.transport == rt_player::TransportState::Playing && playing_at.is_none() {
            playing_at = Some(started.elapsed());
            println!("click_to_audio_ms: {}", started.elapsed().as_millis());
            break;
        }
        if s.transport == rt_player::TransportState::Stopped
            && let Some(err) = s.error
        {
            eprintln!("engine error: {err}");
            std::process::exit(1);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if playing_at.is_none() {
        eprintln!("never reached Playing within 30s");
        std::process::exit(1);
    }

    // Let it play, then check position advanced and no underruns.
    std::thread::sleep(Duration::from_secs(8));
    let s = handle.status();
    println!(
        "position_secs: {:.1} / {:.1}  underruns: {}",
        s.position_secs, s.duration_secs, s.underruns
    );

    // EQ live box: flip gains mid-playback; the engine must swap
    // coefficients without a blip (underruns stay 0, position keeps
    // advancing), then flip back through bypass.
    let eq = handle.eq().cloned();
    let pos_before = s.position_secs;
    if let Some(eq) = eq {
        let mut gains = [0.0f32; 8];
        gains[3] = 6.0; // 1 kHz, the PRD's mid-body band
        eq.set_gains_db(gains);
        std::thread::sleep(Duration::from_secs(3));
        eq.set_gains_db([0.0; 8]); // bypass-equivalent flat
        std::thread::sleep(Duration::from_secs(2));
    }
    let s2 = handle.status();
    println!(
        "after_eq position_secs: {:.1}  underruns: {}",
        s2.position_secs, s2.underruns
    );

    // Visualizer live box: the tap must carry post-EQ audio while playing.
    // Drain continuously like the UI does — the tap ring only holds ~93 ms.
    let mut analyzer = rt_audio::SpectrumAnalyzer::new();
    let mut buf = vec![0.0f32; rt_audio::ANALYSIS_LEN];
    for _ in 0..15 {
        std::thread::sleep(Duration::from_millis(100));
        handle.drain_tap(&mut buf);
    }
    let n = handle.drain_tap(&mut buf);
    let peak = buf[..n].iter().fold(0.0f32, |m, v| m.max(v.abs()));
    println!("tap_peak_amplitude: {peak:.4}");
    let mut bands = [0.0f32; rt_audio::BAND_COUNT];
    analyzer.analyze(&buf[..n], handle.device_rate(), &mut bands);
    let energy: f32 = bands.iter().sum();
    let top = bands
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap()
        .0;
    println!(
        "tap_samples: {n}  spectrum_energy: {energy:.1}  top_band_hz: {:.0}",
        rt_audio::band_center_hz(top, rt_audio::BAND_COUNT)
    );
    handle.send(rt_player::Cmd::Shutdown);
    let ok = s.position_secs > 5.0
        && s.underruns == 0
        && s2.position_secs > pos_before
        && s2.underruns == 0
        && n > 0
        && energy > 1.0;
    println!("{}", if ok { "PASS" } else { "FAIL" });
    if !ok {
        std::process::exit(1);
    }
}

/// Isolation: resolve + fetch on a multi-thread runtime, engine-free.
fn fetch_mt(video_id: &str) {
    let id = match VideoId::parse(video_id) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let resolver = YtDlpResolver::default();
        let started = Instant::now();
        let resolved = match resolver.resolve(&id).await {
            Ok(r) => r,
            Err(e) => {
                eprintln!("resolve failed: {e}");
                std::process::exit(1);
            }
        };
        eprintln!("resolved in {} ms", started.elapsed().as_millis());
        let fetch_started = Instant::now();
        match rt_stream::fetch_full(&resolved, |_, _| {}).await {
            Ok(b) => println!(
                "fetched {} bytes in {} ms",
                b.len(),
                fetch_started.elapsed().as_millis()
            ),
            Err(e) => {
                eprintln!(
                    "fetch failed after {} ms: {e}",
                    fetch_started.elapsed().as_millis()
                );
                std::process::exit(1);
            }
        }
    });
}

/// Live box for the lyrics panel: fetch and print source, line count, and
/// the first lines for a track.
fn lyrics(video_id: &str) {
    let id = match VideoId::parse(video_id) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let client = match ApiClient::new() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("client bootstrap failed: {e}");
                std::process::exit(1);
            }
        };
        match client.lyrics_for(id.as_str()).await {
            Ok(l) => {
                let lines: Vec<&str> = l.lyrics.lines().collect();
                println!("source: {}", l.source);
                println!("line_count: {}", lines.len());
                for line in lines.iter().take(4) {
                    println!("  {line}");
                }
            }
            Err(e) => {
                println!("no lyrics: {e}");
                std::process::exit(1);
            }
        }
    });
}

/// `bzvibs probe lyricsraw <video_id>` — the raw lyrics page of a track on
/// stdout, for fixture work on timed lyrics. Reports on stderr what timing
/// the page carries.
fn lyrics_raw(video_id: &str) {
    use rt_api::YoutubeID as _;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let api = match ApiClient::new() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("client bootstrap failed: {e}");
                std::process::exit(1);
            }
        };
        let lyrics_id = match api.lyrics_id(video_id).await {
            Ok(id) => id,
            Err(e) => {
                eprintln!("no lyrics id: {e}");
                std::process::exit(1);
            }
        };
        let client = match stored_client().await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("no session: {e}");
                std::process::exit(2);
            }
        };
        match client.browse_json(lyrics_id.get_raw(), None, None).await {
            Ok(raw) => {
                eprintln!(
                    "lyrics page: {} bytes, startTimeMs {}, description shelf {}",
                    raw.len(),
                    raw.matches("startTimeMs").count(),
                    raw.contains("musicDescriptionShelfRenderer")
                );
                emit(&raw);
            }
            Err(e) => {
                eprintln!("browse failed: {e}");
                std::process::exit(1);
            }
        }
    });
}

/// `bzvibs probe raw <path> '<json body>'` — any other InnerTube POST on
/// the stored session, by path and body, for looking at an endpoint before
/// writing a reader for it: the JSON on stdout, what is said of it on
/// stderr. Read-only by convention: only call it with endpoints that change
/// nothing.
fn raw(path: &str, body: Option<&str>) {
    let Some(body) = body else {
        eprintln!("usage: bzvibs probe raw <path> '<json body>'");
        std::process::exit(2);
    };
    let header: serde_json::Map<String, serde_json::Value> = match serde_json::from_str(body) {
        Ok(map) => map,
        Err(e) => {
            eprintln!("body is not a JSON object: {e}");
            std::process::exit(2);
        }
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let client = match stored_client().await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("no session: {e}");
                std::process::exit(2);
            }
        };
        match client.raw_json(path, header).await {
            Ok(raw) => {
                eprintln!(
                    "{path}: {} bytes, startTimeMs {}, error {}",
                    raw.len(),
                    raw.matches("startTimeMs").count(),
                    raw.contains("\"error\"")
                );
                emit(&raw);
            }
            Err(e) => {
                eprintln!("{path} failed: {e}");
                std::process::exit(1);
            }
        }
    });
}

/// `bzvibs probe feed <home|explore|charts|releases|moods|podcasts>` — read
/// a page through the product reader and print its structure: per shelf,
/// the layout, the item count, the card kinds, how many have artwork, and
/// whether it has a More target. Then the page after it, and the first
/// playlist, album and artist its cards lead to. Titles are not printed.
fn feed_probe(what: &str) {
    use rt_api::feed::{Action, Layout, Target};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let describe = |shelves: &[rt_api::Shelf]| {
        for shelf in shelves {
            let mut kinds: Vec<String> = Vec::new();
            for card in &shelf.items {
                let kind = format!("{:?}", card.kind);
                if !kinds.contains(&kind) {
                    kinds.push(kind);
                }
            }
            let counts: Vec<String> = kinds
                .iter()
                .map(|kind| {
                    format!(
                        "{kind}×{}",
                        shelf
                            .items
                            .iter()
                            .filter(|c| format!("{:?}", c.kind) == *kind)
                            .count()
                    )
                })
                .collect();
            println!(
                "    {:?} {:?} items {} artwork {} more={} kinds [{}]",
                shelf.layout,
                shelf.title.chars().count(),
                shelf.items.len(),
                shelf.items.iter().filter(|c| c.artwork.is_some()).count(),
                shelf.more.is_some(),
                counts.join(", ")
            );
        }
    };
    rt.block_on(async {
        let reader = match stored_client().await {
            Ok(c) => rt_api::Reader::Account(Arc::new(c)),
            Err(e) => {
                println!("no session ({e}); reading anonymously");
                rt_api::Reader::Anonymous(Arc::new(ApiClient::new().expect("anonymous client")))
            }
        };
        let root = match what {
            "home" => Target::new("Home", rt_api::feed::HOME),
            "explore" => Target::new("Explore", rt_api::feed::EXPLORE),
            "charts" => Target::new("Charts", "FEmusic_charts"),
            "releases" => Target::new("New releases", "FEmusic_new_releases"),
            "moods" => Target::new("Moods & genres", "FEmusic_moods_and_genres"),
            "podcasts" => Target::new("Podcasts", "FEmusic_non_music_audio"),
            other => {
                eprintln!("unknown feed {other}");
                std::process::exit(2);
            }
        };
        let started = Instant::now();
        let page = match reader.feed(&root, None).await {
            Ok(page) => page,
            Err(e) => {
                println!("{what}: ERR {e}");
                std::process::exit(1);
            }
        };
        println!(
            "{what}: {} shelves, {} chips, more={} in {} ms",
            page.shelves.len(),
            page.chips.len(),
            page.more.is_some(),
            started.elapsed().as_millis()
        );
        for chip in &page.chips {
            print!("{}{} ", chip.title, if chip.selected { "*" } else { "" });
        }
        if !page.chips.is_empty() {
            println!();
        }
        describe(&page.shelves);
        if let Some(more) = &page.more {
            match reader.feed(&root, Some(more)).await {
                Ok(next) => {
                    println!(
                        "  after the first page: {} shelves, more={}",
                        next.shelves.len(),
                        next.more.is_some()
                    );
                    describe(&next.shelves);
                }
                Err(e) => println!("  after the first page: ERR {e}"),
            }
        }
        // The first card of each kind that leads somewhere, followed.
        let mut followed = std::collections::BTreeMap::new();
        for card in page.shelves.iter().flat_map(|shelf| &shelf.items) {
            if let Action::Browse(target) = &card.action {
                followed
                    .entry(format!("{:?}", card.kind))
                    .or_insert_with(|| target.clone());
            }
        }
        for (kind, target) in followed {
            match target.destination() {
                rt_api::Destination::Playlist => {
                    let list = reader.list(&target.browse_id, None).await;
                    match list {
                        Ok(list) => println!(
                            "  {kind} → playlist: {} tracks, ranks {}, more={}",
                            list.tracks.len(),
                            list.ranks.len(),
                            list.more.is_some()
                        ),
                        Err(e) => println!("  {kind} → playlist: ERR {e}"),
                    }
                }
                rt_api::Destination::Album => {
                    let album = reader.album(&target.browse_id).await;
                    match album {
                        Ok(album) => println!("  {kind} → album: {} tracks", album.tracks.len()),
                        Err(e) => println!("  {kind} → album: ERR {e}"),
                    }
                }
                _ => match reader.feed(&target, None).await {
                    Ok(page) => println!(
                        "  {kind} → page: {} shelves ({}), more={}",
                        page.shelves.len(),
                        page.shelves
                            .iter()
                            .map(|s| format!("{:?}", s.layout))
                            .collect::<Vec<_>>()
                            .join(","),
                        page.more.is_some()
                    ),
                    Err(e) => println!("  {kind} → page: ERR {e}"),
                },
            }
        }
        let lists = page
            .shelves
            .iter()
            .filter(|shelf| shelf.layout == Layout::List)
            .count();
        if lists > 0 {
            println!("  (track shelves: {lists})");
        }
    });
}

/// `bzvibs probe timed "<song query>"` — the lyrics for the first track a
/// search finds, through the product path: which source answered, whether
/// the lines carry timing, how many there are and that their times are
/// ordered. The words themselves are not printed.
fn timed_probe(query: &str) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let api = match ApiClient::new() {
            Ok(c) => Arc::new(c),
            Err(e) => {
                eprintln!("client bootstrap failed: {e}");
                std::process::exit(1);
            }
        };
        let track = match api.search_songs(query).await {
            Ok(tracks) => tracks.into_iter().next(),
            Err(e) => {
                eprintln!("search failed: {e}");
                std::process::exit(1);
            }
        };
        let Some(track) = track else {
            eprintln!("no result for {query:?}");
            std::process::exit(1);
        };
        println!(
            "track: {} by {} ({}) [{}]",
            track.title, track.artist, track.duration, track.video_id
        );
        let started = Instant::now();
        match rt_api::lyrics::find(Some(api), &track.video_id, &track).await {
            Some(lyrics) => {
                println!(
                    "source: {}  synced: {}  in {} ms",
                    lyrics.source,
                    lyrics.is_synced(),
                    started.elapsed().as_millis()
                );
                match &lyrics.timed {
                    Some(lines) => {
                        let ordered = lines
                            .windows(2)
                            .all(|pair| pair[0].start_ms <= pair[1].start_ms);
                        let first: Vec<String> = lines
                            .iter()
                            .take(6)
                            .map(|line| {
                                format!(
                                    "{}:{:02}.{:03}",
                                    line.start_ms / 60_000,
                                    line.start_ms / 1000 % 60,
                                    line.start_ms % 1000
                                )
                            })
                            .collect();
                        println!(
                            "lines: {}  ordered: {}  first starts: {}  last start {} ms",
                            lines.len(),
                            ordered,
                            first.join(" "),
                            lines.last().map_or(0, |line| line.start_ms)
                        );
                        // The line a few positions in, read back both ways.
                        let probe_ms = lines[lines.len() / 2].start_ms + 250;
                        let by_search = lyrics.active_line(probe_ms as i64);
                        let by_scan = lines
                            .iter()
                            .rposition(|line| line.start_ms as i64 <= probe_ms as i64);
                        println!(
                            "active line at {} ms: {} (scan says {})  before the first line: {:?}",
                            probe_ms,
                            by_search.unwrap_or(usize::MAX),
                            by_scan.unwrap_or(usize::MAX),
                            lyrics.active_line(0)
                        );
                        println!("{}", if by_search == by_scan { "PASS" } else { "FAIL" });
                    }
                    None => println!("plain text: {} chars", lyrics.plain.chars().count()),
                }
            }
            None => println!("no lyrics from any source"),
        }
    });
}

/// `bzvibs probe sync <video_id> <artist> <title> <m:ss> [secs]` — do the
/// timed lyrics sit where the audio is? The stream the player would play is
/// fetched and decoded offline (nothing reaches the device), its loudness is
/// binned by time, and each lyric stamp is set against the sound just before
/// and just after it. Numbers only: the words are not printed. Needs
/// `yt-dlp` on PATH.
fn sync(
    video_id: &str,
    artist: Option<&str>,
    title: Option<&str>,
    duration: Option<&str>,
    secs: u64,
) {
    let (Some(artist), Some(title), Some(duration)) = (artist, title, duration) else {
        eprintln!("usage: bzvibs probe sync <video_id> <artist> <title> <m:ss> [secs]");
        std::process::exit(2);
    };
    let track = Track {
        video_id: video_id.into(),
        title: title.into(),
        artist: artist.into(),
        album: None,
        duration: duration.into(),
        kind: TrackKind::Song,
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let id = match VideoId::parse(video_id) {
            Ok(id) => id,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        };
        let started = Instant::now();
        let resolved = match YtDlpResolver::default().resolve(&id).await {
            Ok(resolved) => resolved,
            Err(e) => {
                eprintln!("resolve failed: {e}");
                std::process::exit(1);
            }
        };
        let bytes = match rt_stream::fetch_full(&resolved, |_, _| {}).await {
            Ok(bytes) => bytes,
            Err(e) => {
                eprintln!("fetch failed: {e}");
                std::process::exit(1);
            }
        };
        let decoded = match rt_audio::decode(Box::new(std::io::Cursor::new(bytes))) {
            Ok(decoded) => decoded,
            Err(e) => {
                eprintln!("decode failed: {e}");
                std::process::exit(1);
            }
        };
        println!(
            "audio: {:.3} s, {} Hz, {} channels, in {} ms",
            decoded.duration_secs(),
            decoded.rate,
            decoded.channels,
            started.elapsed().as_millis()
        );
        // One channel, so one set of numbers describes the track.
        let channels = decoded.channels.max(1) as usize;
        let mono: Vec<f32> = (0..decoded.frames())
            .map(|frame| {
                decoded.samples[frame * channels..frame * channels + channels]
                    .iter()
                    .sum::<f32>()
                    / channels as f32
            })
            .collect();
        let api = match ApiClient::new() {
            Ok(client) => Arc::new(client),
            Err(e) => {
                eprintln!("client bootstrap failed: {e}");
                std::process::exit(1);
            }
        };
        let Some(lyrics) = rt_api::lyrics::find(Some(api), video_id, &track).await else {
            println!("no lyrics from any source");
            return;
        };
        println!("lyrics: {}  synced: {}", lyrics.source, lyrics.is_synced());
        let Some(lines) = &lyrics.timed else {
            println!("plain text only");
            return;
        };
        compare(&mono, decoded.rate, lines, secs);
    });
}

/// Loudness per tenth of a second: everything, and the band voices sit in
/// (300–3000 Hz), as mean power.
struct Envelope {
    all: Vec<f64>,
    band: Vec<f64>,
}

/// One tenth of a second.
const BIN_MS: i64 = 100;

fn envelope(mono: &[f32], rate: u32) -> Envelope {
    let per_bin = (rate as u64 * BIN_MS as u64 / 1000).max(1) as usize;
    // Two state-variable filters in series — high-pass at 300 Hz, then
    // low-pass at 3000 Hz — so `low` of the second is the band alone.
    let f = |hz: f32| 2.0 * (std::f32::consts::PI * hz / rate as f32).sin();
    let (f_high, f_low) = (f(300.0), f(3000.0));
    let damping = 1.0;
    let (mut low, mut mid) = (0.0f32, 0.0f32);
    let (mut low2, mut mid2) = (0.0f32, 0.0f32);
    let mut all = Vec::new();
    let mut band = Vec::new();
    let (mut sum_all, mut sum_band) = (0.0f64, 0.0f64);
    let mut counted = 0usize;
    for &x in mono {
        low += f_high * mid;
        let high = x - low - damping * mid;
        mid += f_high * high;
        low2 += f_low * mid2;
        let high2 = high - low2 - damping * mid2;
        mid2 += f_low * high2;
        sum_all += f64::from(x * x);
        sum_band += f64::from(low2 * low2);
        counted += 1;
        if counted == per_bin {
            all.push(sum_all / counted as f64);
            band.push(sum_band / counted as f64);
            sum_all = 0.0;
            sum_band = 0.0;
            counted = 0;
        }
    }
    Envelope { all, band }
}

fn db(power: f64) -> f64 {
    10.0 * power.max(1e-12).log10()
}

/// Mean power over [`from_ms`, `to_ms`) of the track, silence outside it.
fn mean_power(bins: &[f64], from_ms: i64, to_ms: i64) -> f64 {
    let first = from_ms.div_euclid(BIN_MS).max(0) as usize;
    let last = (to_ms.div_euclid(BIN_MS).max(0) as usize).min(bins.len());
    if first >= last {
        return 0.0;
    }
    bins[first..last].iter().sum::<f64>() / (last - first) as f64
}

/// Every stamp against the audio: the mean level of the 200 ms ending 100 ms
/// before it and of the 200 ms starting 100 ms after it, so the stamp itself
/// never sits inside a window. A line that starts after a gap also gets the
/// step where the band first stands 6 dB over the quietest bin before it.
fn compare(mono: &[f32], rate: u32, lines: &[rt_api::LyricLine], secs: u64) {
    let env = envelope(mono, rate);
    let first_sound = env
        .all
        .iter()
        .position(|power| db(*power) > -60.0)
        .map_or(f64::NAN, |bin| bin as f64 * BIN_MS as f64 / 1000.0);
    println!(
        "first sound at {:.2} s; stamps within {secs} s (words in the line, then level in dB: all / 300-3000 Hz):",
        first_sound
    );
    println!("  no.  words    stamp   before          after           change");
    let mut shown_entries = 0;
    for (index, line) in lines.iter().enumerate() {
        let stamp = line.start_ms as i64;
        if stamp > secs as i64 * 1000 {
            break;
        }
        let gap = index.checked_sub(1).map_or(line.start_ms, |previous| {
            line.start_ms - lines[previous].start_ms
        });
        let before = (
            db(mean_power(&env.all, stamp - 300, stamp - 100)),
            db(mean_power(&env.band, stamp - 300, stamp - 100)),
        );
        let after = (
            db(mean_power(&env.all, stamp + 100, stamp + 300)),
            db(mean_power(&env.band, stamp + 100, stamp + 300)),
        );
        println!(
            "  {:>3}  {:>5}  {:>7.3}  {:>5.1} / {:>5.1}   {:>5.1} / {:>5.1}   {:>+5.1} / {:>+5.1}",
            index,
            if line.text.trim().is_empty() {
                0
            } else {
                line.text.split_whitespace().count()
            },
            line.start_ms as f64 / 1000.0,
            before.0,
            before.1,
            after.0,
            after.1,
            after.0 - before.0,
            after.1 - before.1
        );
        // A vocal entry: the first line, or one after three seconds
        // without a line. Its window, at a tenth of a second each.
        if gap >= 3000 && shown_entries < 4 {
            shown_entries += 1;
            let floor = db(mean_power(&env.band, stamp - 2500, stamp - 1500));
            let mut entry = None;
            for at in (stamp - 1000..=stamp + 1500).step_by(BIN_MS as usize) {
                if db(mean_power(&env.band, at, at + BIN_MS)) > floor + 6.0 {
                    entry = Some(at);
                    break;
                }
            }
            println!(
                "        entry: band first 6 dB over the 2.5–1.5 s before the stamp ({floor:.1} dB) at {}",
                entry.map_or("never in [-1.0, +1.5] s".to_string(), |at| {
                    format!("{:+.1} s", (at - stamp) as f64 / 1000.0)
                })
            );
            let window = |bins: &[f64]| -> Vec<String> {
                (-1500..2000)
                    .step_by(250)
                    .map(|offset| {
                        format!(
                            "{:4.0}",
                            db(mean_power(bins, stamp + offset, stamp + offset + 250))
                        )
                    })
                    .collect()
            };
            println!(
                "        all, -1.5 s to +2.0 s in 250 ms steps: {}",
                window(&env.all).join(" ")
            );
            println!(
                "        band, same steps:                           {}",
                window(&env.band).join(" ")
            );
        }
    }
    // The whole span, a tenth of a second at a time, for reading where
    // phrases begin and end by ear's nearest proxy: silence.
    for (second, chunk) in env.all.chunks(10).take(secs as usize + 1).enumerate() {
        let cells: Vec<String> = chunk
            .iter()
            .map(|power| format!("{:4.0}", db(*power)))
            .collect();
        println!("  {:>3} s: {}", second, cells.join(" "));
    }
}

/// Live OAuth device flow. Reads RT_OAUTH_ID / RT_OAUTH_SECRET, prints the
/// verification URL + code, waits for authorization, stores the token in
/// the OS credential store, then lists the account's playlists.
fn auth() {
    let (client_id, client_secret) = match rt_api::credentials_from_env() {
        Ok(pair) => pair,
        Err(e) => {
            println!("cannot start sign-in: {e}");
            std::process::exit(2);
        }
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let session = match rt_api::begin_sign_in(client_id, client_secret).await {
            Ok(s) => s,
            Err(e) => {
                println!("device code request failed: {e}");
                std::process::exit(1);
            }
        };
        println!("1. open: {}", session.verification_url);
        println!("2. enter code: {}", session.user_code);
        println!("waiting for you to finish (this can take a couple of minutes)…");
        let token = match session.wait_for_authorization().await {
            Ok(t) => t,
            Err(e) => {
                println!("authorization failed: {e}");
                std::process::exit(1);
            }
        };
        if let Err(e) = rt_api::store_token(&token) {
            println!("token store failed: {e}");
            std::process::exit(1);
        }
        let client = match rt_api::AuthedClient::new(token) {
            Ok(c) => Arc::new(c),
            Err(e) => {
                println!("authenticated client failed: {e}");
                std::process::exit(1);
            }
        };
        match client.playlists().await {
            Ok(briefs) => {
                println!("signed in. playlists: {}", briefs.len());
                for b in briefs.iter().take(10) {
                    println!("  {} ({})", b.title, b.track_count);
                }
                println!("PASS");
            }
            Err(e) => {
                println!("playlist fetch failed: {e}");
                std::process::exit(1);
            }
        }
    });
}

/// `bzvibs probe login [timeout_secs]` — one-click sign-in check: opens
/// the login browser, waits for the Google login, then connects and
/// lists playlists with the harvested session.
fn login(timeout_secs: u64) {
    println!("opening the sign-in browser…");
    let browser = match rt_api::browser_login::open_login_browser() {
        Ok(b) => Arc::new(b),
        Err(e) => {
            println!("launch failed: {e}");
            std::process::exit(1);
        }
    };
    println!("sign-in window open; waiting for you to finish the Google login…");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let cookie = rt.block_on(async {
        browser
            .wait_for_cookie(Duration::from_secs(timeout_secs))
            .await
    });
    let browser = Arc::try_unwrap(browser).ok();
    drop(browser);
    let cookie = match cookie {
        Ok(c) => c,
        Err(e) => {
            println!("no session: {e}");
            std::process::exit(1);
        }
    };
    println!("session harvested; connecting…");
    rt.block_on(async {
        let client = match rt_api::AuthedClient::from_browser_cookie(&cookie).await {
            Ok(c) => c,
            Err(e) => {
                println!("session build failed: {e}");
                std::process::exit(1);
            }
        };
        match client.playlists().await {
            Ok(briefs) => {
                println!("signed in. playlists: {}", briefs.len());
                for b in briefs.iter().take(10) {
                    println!("  {} ({})", b.title, b.track_count);
                }
                println!("PASS");
            }
            Err(e) => {
                println!("playlist fetch failed: {e}");
                std::process::exit(1);
            }
        }
    });
}

/// `bzvibs probe cookie <file>` — end-to-end browser-cookie sign-in check
/// against the live API. The cookie is read from a file so it never
/// appears in argv or shell history. Exercises the exact production path
/// the UI uses: extract → validate → build → list playlists.
fn cookie(path: &str) {
    let raw = match std::fs::read_to_string(path) {
        Ok(r) => r,
        Err(e) => {
            println!("cannot read {path}: {e}");
            std::process::exit(2);
        }
    };
    let Some(cookie) = rt_api::extract_cookie(&raw) else {
        println!("nothing pasteable in that file");
        std::process::exit(2);
    };
    if let Err(e) = rt_api::validate_cookie(&cookie) {
        println!("cookie rejected: {e}");
        std::process::exit(2);
    }
    println!("cookie looks right (SAPISID present); building session…");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let client = match rt_api::AuthedClient::from_browser_cookie(&cookie).await {
            Ok(c) => c,
            Err(e) => {
                println!("session build failed: {e}");
                std::process::exit(1);
            }
        };
        // Diagnostics: which authenticated calls distinguish a real
        // session from a logged-out one. A bogus cookie silently yields
        // an empty library, so "0 playlists" alone proves nothing.
        for (name, result) in client.auth_probe().await {
            match result {
                Ok(n) => println!("  {name}: ok ({n})"),
                Err(e) => println!("  {name}: ERR {e}"),
            }
        }
        match client.playlists().await {
            Ok(briefs) => {
                println!("signed in. playlists: {}", briefs.len());
                for b in briefs.iter().take(10) {
                    println!("  {} ({})", b.title, b.track_count);
                }
                println!("PASS");
            }
            Err(e) => {
                println!("playlist fetch failed: {e}");
                std::process::exit(1);
            }
        }
    });
}
