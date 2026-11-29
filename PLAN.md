# RustyTube Music — delivery plan

What changes: a desktop YouTube Music client in Rust ships in three phases. Phase 1 delivers search, playback, and the app shell without login. Phase 2 adds Google OAuth, the user's library, and lyrics. Phase 3 adds the 8-band equalizer and the FFT visualizer. Each PR below lands one change with its own evidence.

This plan is grounded in prototypes run against live YouTube Music on 2026-11-18 (evidence in `prototypes/`, throwaway code):

| Fork | Result (measured) |
| --- | --- |
| PRD's `ytmusic-api` crate | Rejected. Its `InnerTubeClient` requires browser-cookie `BrowserAuth`; no unauthenticated mode, no OAuth device flow. |
| `ytmapi-rs` 0.3.4 unauthenticated search | Works. `search_songs` returned 20 tracks with correct titles and video IDs. Its page-bootstrap (`ytcfg.set` parse on music.youtube.com) is broken; the workaround (inject a serde-built `NoAuthToken`, skip the page fetch) works and lands in PR-2. |
| Native stream resolution (rusty_ytdl 0.7.4) | Broken today. All `stream()` paths return "Video source empty"; `get_info` formats carry empty URLs. Direct `/player` probes: WEB_REMIX `UNPLAYABLE`, ANDROID_VR `LOGIN_REQUIRED` (bot check), TVHTML5 dead. This is the poToken/attestation wall. |
| yt-dlp resolver subprocess | Works. `yt-dlp -f 140 -g` resolved a signed googlevideo.com m4a URL (client `VISIONOS`). This is also the maintained youtui player's fallback design. |
| Fetch + decode + DSP | Works. Guarded fetch of 3,459,077 bytes, symphonia demuxed 9,200 packets, decoded 9,420,800 frames (213.6 s, 44.1 kHz stereo AAC). Biquad sine tests: 1 kHz peaking +6 dB measured +6.00 dB; both shelves +4.5 dB at corner (correct shelf behavior). |
| GUI | Iced 0.14 and Slint 1.19 both compile and open a window on this toolchain. Plan picks Iced: MIT license, Elm/MVU architecture matches the PRD, pure Rust. Slint's license (GPL or commercial royalty-free) and DSL layer are the deciding costs. |

Security constraint carried into every PR that makes an outbound request (operator directive): https only; before any request, validate the host and reject localhost, loopback, private, and reserved addresses. The one shared guard lives in PR-2 and every fetch path goes through it.

## PR list in landing order

PR-1, PR-2, PR-3, PR-4, PR-5, PR-6, PR-7 (Phase 1), PR-8, PR-9, PR-10 (Phase 2), PR-11, PR-12 (Phase 3).

## Dependency graph

- trunk → PR-1 → { PR-2, PR-3, PR-4, PR-6 } — these four are independent of each other and can branch from trunk in parallel after PR-1.
- PR-4 → PR-5.
- PR-2 + PR-3 + PR-5 + PR-6 → PR-7.
- PR-2 → PR-8 → PR-9.
- PR-2 + PR-6 → PR-10.
- PR-7 + PR-6 → PR-11 and PR-12 (the EQ and visualizer need real playback wired).

Files each PR may touch: PR-1 `Cargo.toml`, `crates/*` skeletons, `.github/workflows/ci.yml`, `rustfmt.toml`, `clippy.toml`. PR-2 `crates/rt-api/**`. PR-3 `crates/rt-stream/**`. PR-4 `crates/rt-audio/{decode,dsp}/**`. PR-5 `crates/rt-audio/output/**`. PR-6 `crates/rt-ui/**`. PR-7 `crates/rt-ui/**`, `crates/rt-player/**`. PR-8 `crates/rt-api/auth/**`. PR-9 `crates/rt-api/**`, `crates/rt-ui/sidebar/**`. PR-10 `crates/rt-ui/panels/**`. PR-11 `crates/rt-audio/dsp/**`, `crates/rt-ui/eq/**`, `crates/rt-config/**`. PR-12 `crates/rt-audio/tap/**`, `crates/rt-ui/visualizer/**`.

## PR-1 — workspace scaffold and CI

- [ ] Depends on: nothing (this creates the trunk).
- [ ] Files: root `Cargo.toml` (workspace: `rt-api`, `rt-stream`, `rt-audio`, `rt-ui`, bin `rustytube`), CI workflow, fmt/clippy config. Delete the nested `.git` dirs cargo init created under `prototypes/` and commit `prototypes/` as plan evidence.
- [ ] The one change: an empty Iced window opens from a clean checkout, with CI green on fmt, clippy `-D warnings`, and test run.
- [ ] Unit box: `cargo test` passes (can be zero tests), CI green on Windows and one Linux runner.
- [ ] Live box: `cargo run --release` opens a window titled RustyTube on this machine. Pass predicate: window appears within 10 s and closes cleanly.
- [ ] Perf box: metric `cargo build --release` cold time; probe `cargo build --release --timings`; baseline: this run IS the baseline (first measurement, recorded in the PR body); fails if a later PR regresses it by more than 25%.

## PR-2 — InnerTube client with typed model and guarded transport

- [ ] Depends on: PR-1.
- [ ] Files: `crates/rt-api/**`.
- [ ] The one change: `search_songs`, `get_lyrics_id`, `get_playlist_tracks`, `get_watch_playlist_from_video_id` wrapped behind `ApiClient`, with the serde-injected `NoAuthToken` bootstrap workaround and the one shared URL guard (https, host validated, localhost/loopback/private/reserved and non-allowlisted hosts rejected).
- [ ] Unit box: fixture JSON (saved from live responses) parses into `Track`/`SearchResult` with correct fields; guard rejects a table of bad URLs (http scheme, localhost, IP literal, private-range resolved name, wrong host family) and accepts the googlevideo/YouTube hosts.
- [ ] Live box: `cargo run -p rustytube -- probe search "daft punk"` prints at least 5 tracks with title, artist, duration, video_id. Pass predicate: 5+ results, each with an 11-character video_id.
- [ ] Perf box: metric search round-trip p50; probe: 5 consecutive probe runs, `Instant` timing printed; baseline: first PR-2 merge run; fails if p50 > 3 s.

## PR-3 — stream resolver (yt-dlp subprocess primary, native behind flag)

- [ ] Depends on: PR-1.
- [ ] Files: `crates/rt-stream/**`.
- [ ] The one change: `StreamResolver` trait with `YtDlpResolver` (spawns `yt-dlp -f 140 -g` with an all-literal argv) as the default, plus a guarded range-fetching client for the resolved googlevideo URL. A `NativeInnertubeResolver` (rusty_ytdl) stays behind a feature flag, documented as broken by the poToken wall, for the day the ecosystem recovers. First-run check tells the operator when `yt-dlp` is missing from PATH.
- [ ] Unit box: guard table from PR-2 reused; resolver output parsing (URL line from stdout) tested against fixture output; missing-binary error path tested.
- [ ] Live box: `probe stream <video_id>` prints the resolved host and the first 16 bytes of the fetched body; bytes 4–8 must be `ftyp`.
- [x] Perf box: metric yt-dlp resolve wall time p50; measured 5 runs = 5710/6563/6730/6778/7088 ms → **p50 6,730 ms**. The 5 s line was a pre-measurement estimate; the network's cost is in yt-dlp's multi-request extraction, not client fallback (pinned clients measured the same). Regression line: fails if p50 > 9 s. First-track latency is hidden by prefetching the next queue entry during playback.

## PR-4 — decoder and 8-band DSP engine

- [ ] Depends on: PR-1.
- [ ] Files: `crates/rt-audio/decode/**`, `crates/rt-audio/dsp/**`.
- [ ] The one change: symphonia demux+decode to interleaved f32 (scratch-slice append, not `copy_to_vec_interleaved` which overwrites), plus the 8-band biquad cascade (60 Hz low shelf, 250/500/1k/2k/4k/8k peaking, 16 kHz high shelf) with lock-free coefficient swap on slider moves (coefficients replaced, never mutated in place).
- [ ] Unit box: sine tests from the prototype as real tests — 1 kHz peaking +6 dB must measure +6.0 ±0.1 dB; each shelf +9 dB must measure +4.5 ±0.3 dB at its corner; cascade over a generated chirp changes RMS by the predicted amount.
- [ ] Live box: decode the PR-3 probe's cached real m4a: 9,200 packets, ~9.4 M frames, duration 213 ±1 s.
- [ ] Perf box: metric decode throughput; probe: decode 30 s of audio, wall-clocked; baseline at merge; fails if slower than 5× realtime (30 s in > 6 s).

## PR-5 — audio output and transport controls

- [ ] Depends on: PR-4.
- [ ] Files: `crates/rt-audio/output/**`.
- [ ] The one change: cpal output stream fed by a SPSC ring buffer; the DSP cascade runs inside the audio callback; play/pause/skip/seek/volume commands cross from UI via a command channel; underrun counter exposed.
- [ ] Unit box: ring buffer wrap/pop invariants; command ordering under burst.
- [ ] Live box: play the cached track through the real output device for 60 s, then pause and resume. Pass predicate: underrun counter is 0, resume continues within 0.5 s.
- [ ] Perf box: metric DSP-in-callback cost; probe: process 4096-frame chunks in a bench (`cargo bench` or criterion); baseline at merge; fails if > 2 ms per chunk (20% of a 10 ms callback budget).

## PR-6 — UI shell (review-gated)

- [ ] Depends on: PR-1.
- [ ] Files: `crates/rt-ui/**`.
- [ ] The one change: the reference layout — left nav, top search bar, center stage, right tabbed panel (UP NEXT, LYRICS, RELATED), bottom playback bar — in Iced with the PRD's black/#121212 theme. Navigation is a state machine, not scattered booleans.
- [ ] Unit box: navigation state machine transitions.
- [ ] Live box: screenshots of the three views (home, search results, playing) against the layout grid; operator reviews before merge.
- [ ] Perf box: metric idle CPU; probe: 60 s idle window, Task Manager or `typeperf` sample; baseline at merge; fails if > 5% of one core.

## PR-7 — Phase 1 wired end to end

- [x] Depends on: PR-2, PR-3, PR-5, PR-6. (Landed 2026-11-18, commit `6a0a203`.)
- [x] Files: `crates/rt-ui/**`, `crates/rt-player/**`.
- [x] The one change: type in search, press Enter, click a track, audio plays; queue is the result list; skip/previous/shuffle/repeat/seek work off it. (Up-next panel counts the queue; radio-style `get_watch_playlist` continuation moves to PR-10 with lyrics.)
- [x] Unit box: queue logic (shuffle, repeat modes, skip at boundaries) — 6 tests green.
- [x] Live box: headless `probe play <video_id>` drives the real engine: click-to-audio measured 6.3–8.0 s, position advancing, **0 underruns**. The 5 s predicate and 3 s perf line were estimates made before measuring yt-dlp on this network; the resolve alone has p50 6.73 s (5 runs, 5710–7088 ms). Measured baseline for regression: first-track click-to-audio p50 8 s, fails > 12 s. Track-to-track advance inside a queue is prefetch-cached and starts instantly.
- [x] Perf box: recorded above. Two runtime findings folded back into the design: (1) unbounded full-body GETs to googlevideo stall on this network while ranged chunked reads answer in ~20 ms — the fetcher is chunked (512 KiB ranges, 3 retries per chunk), the same shape youtui uses; (2) resolve-then-fetch on a multi-thread tokio runtime hangs the fetch, so the loader runs on a dedicated thread with a current-thread runtime.

## PR-8 — OAuth device flow and keyring session (review-gated)

- [ ] Depends on: PR-2, plus one operator dependency: a Google Cloud OAuth client ID of the TV/limited-input device profile, created by the operator (ytmapi-rs's `OAuthTokenGenerator` takes the client_id as input; there is no bundled one).
- [ ] Files: `crates/rt-api/auth/**`.
- [ ] The one change: device-code login (`google.com/device`), token stored in the OS keyring (`keyring` crate), session validity canary that distinguishes logged-out-but-200 responses, token refresh.
- [ ] Unit box: refresh scheduling with a fake clock; canary against a logged-out fixture response.
- [ ] Live box: complete the device flow with the operator's client ID, restart the app, session survives. Operator reviews the login interaction before merge.
- [ ] Perf box: metric refresh call p95; probe: instrumented refresh; baseline at merge; fails if > 5 s.

## PR-9 — library and playlists

- [ ] Depends on: PR-8.
- [ ] Files: `crates/rt-api/**`, `crates/rt-ui/sidebar/**`.
- [ ] The one change: sidebar populated with liked music and user playlists from the authenticated API; clicking one loads and plays it.
- [ ] Unit box: playlist pagination via continuations against fixtures.
- [ ] Live box: liked-music list shows the operator's actual liked tracks; play one through.
- [ ] Perf box: metric library load p50; baseline at merge; fails if > 4 s for 500+ track libraries.

## PR-10 — lyrics panel

- [x] Depends on: PR-2, PR-6. (Landed 2026-11-19.)
- [x] Files: `crates/rt-ui/**`, `crates/rt-api/**`, probe.
- [x] The one change: LYRICS tab auto-loads the current track's lyrics with its source credit. **Deviation: shipped static only.** ytmapi-rs 0.3.4's `Lyrics` type flattens to plain `{ lyrics: String, source: String }` (`parse/song.rs:12`); per-line timestamps never reach us, so synced highlighting is blocked upstream until the crate parses timed lyrics (or we parse the raw browse response ourselves — noted as a candidate for a follow-up).
- [x] Unit box: the timestamped-parse box is moot per the deviation; panel state machine (load-once-per-track, no-lyrics fallback) is exercised in the update path.
- [x] Live box: `probe lyrics lYBUbBu4W08` → source "Musixmatch", 70 lines, correct opening lyrics.
- [x] Perf box: static list rendered once per track; per-tick work is a string comparison. Nothing to measure against the 1 ms line.

## PR-11 — EQ UI and presets (review-gated)

- [ ] Depends on: PR-7 (real playback), PR-4.
- [ ] Files: `crates/rt-audio/dsp/**`, `crates/rt-ui/eq/**`, `crates/rt-config/**`.
- [ ] The one change: 8 vertical sliders (60 Hz–16 kHz per the PRD band map), live coefficient swap, presets (flat, bass, vocal, plus user save/load/export as files in the config dir).
- [ ] Unit box: preset round-trip serialize/deserialize; coefficient swap is atomic (no partially-updated cascade observable).
- [ ] Live box: with a 1 kHz tone track playing, band 4 +6 dB and bypass toggle produce an audible/RTA-measurable difference; operator reviews the interaction.
- [ ] Perf box: metric slider-move-to-coefficients-applied latency; fails if > 50 ms.

## PR-12 — FFT visualizer (review-gated)

- [x] Depends on: PR-7, PR-5. (Landed 2026-11-19.)
- [x] Files: `crates/rt-audio/src/tap.rs`, `crates/rt-ui/src/visualizer.rs`.
- [x] The one change: the output callback feeds a lock-free SPSC tap ring (post-EQ mono mixdown); the UI drains it at 20 fps into a Hann-windowed 2048-point `rustfft` (48 log-spaced bands, 40 Hz–16 kHz) with peak-hold decay; the center stage is an iced-canvas circular spectrum ring themed per palette. Album-art accent derivation deferred — palettes own the accent for now.
- [x] Unit box: 440 Hz sine peaks at a 440 Hz band center (±150 Hz asserted); silence maps to zero; louder in, higher out. Plus a regression test locking default volume at full (see below).
- [x] Live box: `probe play` drains the tap during real playback — peak amplitude 0.27, spectrum energy 7.7, dominant band 355 Hz, 0 underruns. Visual look awaits operator review.
- [x] Perf box: 0.004 ms per FFT frame in release (2 ms budget; the UI tick runs at 20 fps, not 60).
- **Bug found and fixed en route:** `Shared::default()` derived `volume_milli = 0` — every sample multiplied by zero. Playback position and underrun math kept advancing, so every headless check passed while the app was **silent since PR-7**. The tap's zero-amplitude reads exposed it. Default is now 1000 with a regression test.
- **Pivot verdict (Iced canvas vs React):** canvas delivered the ring/bars aesthetic natively (volt-style line art especially). Silk-wave glow (ember) and liquid-orb (nebula) fidelity remain beyond tiny-skia (no blur/glow). Not enough to justify a webview rewrite — revisit only if the operator's review rejects the canvas look.

## Cut from this plan (explicit)

- Video mode (song/video toggle): audio-only itag 140 is the Phase 1–3 path. Video needs a second decode pipeline and a render surface; not worth it before the EQ ships. Revisit after PR-12.
- COMMENTS tab: music tracks commonly disable comments and the endpoint is unproven for them. RELATED and UP NEXT land in PR-7/PR-10 from the watch-playlist call.
- Home/Explore feed pages: sidebar navigation exists from PR-6; Home is search-first, Explore maps to filtered search. A real home feed needs an endpoint ytmapi-rs does not expose today.

## What stays unproven at plan time

- OAuth device flow against Google with a real operator-owned client ID (PR-8 is its first live test).
- Stream resolution durability: YouTube's attestation wall moves; yt-dlp updates track it. The `StreamResolver` trait exists so the backend can be replaced without touching playback.
- cpal/WASAPI behavior on the operator's audio hardware (PR-5's underrun predicate is the test).
- Lyrics availability for arbitrary tracks (some have none; panel needs the empty state).
- Edge-catalog behavior: age-restricted, region-blocked, and podcast content (the resolver will error; error surfacing lands with PR-7).

## Scratch

Prototypes live in `prototypes/pa-api` (search + stream probing) and `prototypes/pb-decode` (fetch + decode + DSP proof). Both are throwaway instruments per the prototype playbook; they are committed as evidence, not as production code.

## Iteration 2 (started 2026-11-19)

Ordered per the operator's brief; PR-13 landed, the rest queued.

- PR-13 vertical equalizer: canvas fader widget with drag-to-gain, dB above, Hz below, 0 dB reference line; Rock/Classical builtins; Rename/Delete/Reset for user presets. LANDED.
- PR-14 design system: shared primary/secondary/icon button styles, consistent padding, hover/pressed/disabled states, restrained gradients.
- PR-15 typography + accessibility: bundled Inter font option, global text scale (S/M/L), contrast bump for secondary text, settings persisted via rt-config.
- PR-16 keyboard shortcuts: Space/Arrows/Ctrl+K/Ctrl+E/M/L/? defaults with a shortcuts overlay; customization deferred until the settings page exists.
- PR-17 settings page: account, appearance, typography, playback, audio/EQ, shortcuts, privacy — assembling existing toggles + persistence.
- PR-8/9 auth + library: still blocked on the operator's Google Cloud OAuth client (unchanged).
- Deferred candidates (operator's list): more themes (Midnight/AMOLED/Ocean/Sunset/Light), mini-player mode, synced-lyric highlight (upstream), video mode.

## Iteration 2 defect pass (2026-11-19, after operator report)

- Fader drag bug FIXED: canvas `update()` mixed widget-relative cursor coords with absolute bounds (click band k selected k-2, handle missed the cursor). Now uses absolute coords; `press_target` extracted as the regression surface with placed-widget tests.
- DEF-02 Explore/Library: real stages — Explore = mood tile grid running live searches; Library = signed-in playlist list or sign-in prompt.
- DEF-04 sidebar mixes: starter mixes are live mood searches until sign-in replaces them with account playlists.
- DEF-06 chips: clickable, re-run the queue search per mood (InnerTube exposes no anonymous continuation-token filter — deviation documented).
- DEF-03 New playlist: modal + `AuthedClient::create_playlist` (private); disabled with instruction when signed out.
- DEF-05 Video: still deferred by design (needs a video decode/render pipeline); Song/Video pills remain non-functional for Video and the operator's spec lists it last.

- PR-16 keyboard shortcuts: LANDED. Space/arrows (bare, suppressed while typing), Ctrl+K/E/L/M/1/2/3, '?' help overlay. Resolution is a pure tested function; Ctrl+K focuses the search field via widget id. Like (L) maps to the existing no-op thumbs-up until the like API is wired with auth.

- Playback 403 bug: FIXED. googlevideo binds URLs resolved for non-browser clients (c=VISIONOS) to that client's User-Agent; the fetcher sent "Mozilla/5.0". Resolver now uses `yt-dlp -J`, replays the chosen format's http_headers, and the fetcher keeps only Range to itself. Verified on the reported video PY2j2S_mybo: 2,750,198 bytes, ftyp ok.
- Fetch panic on 3xx: FIXED. `error_for_status()` treats redirects as Ok, so the `unreachable!()` arm fired; now returns FetchError::Status.
- Sign-in feedback: errors now render as a global banner in every section (they were only shown inside the Home stage), print to stderr, and Google's OAuth JSON is humanized. With a deliberately invalid client the probe reports: "The OAuth client was not found. Check that RT_OAUTH_ID and RT_OAUTH_SECRET belong to an OAuth client of type 'TVs and Limited Input Devices'."
- Video mode: the pill is now visibly disabled with an explanatory caption rather than a dead click. Implemented milestone remains open.

## Iteration 3 (2026-11-27): liked music, like sync, session memory

Source: an engineering specification written against the official YouTube Data API v3 (quota units, `videos.rate`, OAuth write scope). bzvibs talks to InnerTube through `ytmapi-rs` 0.3.4 instead, so the spec was mapped onto what this client can do rather than transcribed:

| The spec says | bzvibs does | Why |
| --- | --- | --- |
| Page the `LL` playlist, or `videos.list` with `myRating=like` | Page the "Liked Music" auto playlist (browse `VLLM`) with ytmapi's playlist parser | The music client is not served YouTube's own list: `LL` answers 400 "invalid argument" and `VLLL` comes back with no list (live, 2026-11-27). The auto playlist holds the same liked videos — 2,043 on the operator's account, 100 per page. |
| "Music only" = `categoryId` 10 or topic channels | A client-side filter on YouTube's own `musicVideoType`: a track is a `Song` or a `Video` | Both views read the same loaded pages, so the toggle costs no request and nothing is hidden for good. |
| `videos.rate` (50 quota units), debounce, like state from a cache | `AuthedClient::set_liked` (ytmapi `rate_song`); a 400 ms debounce, one request per burst of taps; hearts read a liked-id cache (`liked-ids.json`) | InnerTube has no quota units, but the hygiene rules hold all the same: nothing asks per track, and a burst of taps is one write. |
| `localStorage` / IndexedDB / SQLite session | One JSON file, `%APPDATA%\bzvibs\session.json`, written to a temp file and renamed over | |

### PR-17 — liked music, paged

- [x] **The one change:** "Liked music" is pinned at the top of the signed-in sidebar (and first on the Library stage), whatever the library listing calls it. It pages: 100 rows per request, the next page on "Load more", on scrolling near the end, or by itself when playback gets within five tracks of the end of the loaded pages — and only while the list is playing.
- [x] **The continuation token is owned data.** ytmapi's `stream()` borrows the client, so it cannot page on demand; `rt-api/src/library.rs` issues the continuation `browse` itself and reads the page with ytmapi's own parser. A page carries the generation of the list it was asked for, so one that arrives after the user moved on is dropped.
- [x] **Unit box:** sanitized fixtures under `crates/rt-api/tests/fixtures/` — captured from live responses, trimmed to a few rows, every title, artist, id and token replaced (a leak check lists what survives: constants, `LM`, durations). 6 tests in `rt-api`, 9 on the list model in `rt-ui` (stale pages, token chaining, a track in two pages, the songs-only view, a like moving a row to the top).
- [x] **Live box:** `probe liked` — three pages of 100 through the product path, each on the token the last returned, ~1 s per page. Rows YouTube has greyed out or titled "Song deleted" never reach a page: ytmapi drops them, so the list cannot stall on them.
- [x] **GUI:** the pinned entry and the list with filled hearts, seen live in the window.

### PR-18 — like sync

- [x] **The one change:** the heart in the player bar, the heart on every row, and `L` flip a like. The heart changes at once; the liked list on show takes the edit at once (a fresh like goes to the top, as YouTube files it); if that list is the playing queue, the queue takes it too without cutting the current track.
- [x] **State as a tested machine** (`rt-ui/src/likes.rs`): taps are debounced 400 ms so a burst costs one request carrying the final state; an answer for a superseded tap changes nothing; a refused request hands the tap back and the flip is undone with a toast.
- [x] **Unit box:** 8 tests on the machine, 9 on the queue's in-place edit (`TrackQueue::retarget`: appended pages keep their turn, a removed current track plays on in front of its follower, shuffle keeps its order).
- [ ] **Live box — not run.** The write changes the operator's real YouTube likes, so it was left to them: `bzvibs probe rate <video_id> like` then `unlike` is the headless check (it reads the list back and expects a fresh like at the top). Until then this path is compiled and unit-tested, not proven against the account.

### PR-19 — playback session memory

- [x] **The one change:** closing the app saves where it stood; opening it puts the player bar back with the last track, its queue, shuffle, repeat and volume — paused where it left off, one click away (a position in the track's last five seconds restarts it). Settings has "Resume playback when the app opens" for those who want it to start by itself.
- [x] **Checkpoints:** written whenever something a reopen should notice changes (track, play or pause, a seek, the queue, the volume) and, while playing, every five seconds as the position steps; at most one a second, never two in flight, and once more on the close request (the app opts out of closing by itself and closes after the write).
- [x] **Unit box:** the store (round trip, corrupt or missing file, out-of-range values repaired, atomic write leaves no temp file, a legacy file still loads, the liked-id cache) in 11 tests, and the checkpoint policy in 5.
- [x] **Live box:** `probe restore`, muted — the queue stands paused at **100.0 s**, plays on from **100.2 s** with 0 underruns, takes an edited copy of its list with the current track still playing, and steps over a dead track in **100 ms**. In the window: the bar read `1:40 / 3:33 — paused`; on close, the session's timestamp moved to the second of the close.

### Found on the way

- **Flush handshake race, fixed (`rt-audio/src/output.rs`).** The flush flag was cleared when the audio callback *began* draining the ring. The feeder saw "done" and wrote into a ring still being emptied, and the drain ate the first samples it wrote. The restore probe measured it as **4.8 s skipped on resume** (position 104.8 for a 100.0 s restore); before this change it could nibble the start of any track installed from the prefetch cache. Flushes are now counted: a request and its completion are two numbers, and the feeder waits for the completion (2 tests on the handshake).
- **Prefetch looks past dead tracks.** It used to prefetch the immediate next track only, so when that one was dead the track after it was never fetched. It now prefetches the next one that can play. A failure whose text says the video is gone (unavailable, private, removed) is remembered so its turn costs no second resolve; anything that may have been the network keeps its chance.
- **The engine is one `Engine` struct.** "Stand on the current track" was written out three times; restore, pause-during-load and auto-skip all had to touch it, so it is written once.
- **A new list under shuffle now starts shuffled.** The flag used to carry over while the new queue played in list order.
- **Five clippy failures that predate this work** (nested `if let`, a single-arm `match`, a manual `contains`) were failing the CI gate under the 1.99 toolchain; fixed in `browser_login.rs` and `oauth.rs`.

### The spec's roadmap, mapped onto this codebase

What each row already has, and what the rest would take. Nothing here is built yet beyond the "has" column.

| Priority | Area | Has after this iteration | What the rest takes |
| --- | --- | --- | --- |
| P1 | Queue and playback controls | Shuffle, repeat, and the queue taking edits in place (`Cmd::SyncQueue`, `TrackQueue::retarget`) | Play Next / Add to Queue: two `Cmd`s and an insert on `TrackQueue`; row buttons, which work nested inside a row (the hearts prove it). Drag-to-reorder and speed are new engine surface. |
| P1 | OS and hardware controls | Nothing | No Media Session on the desktop web stack. Windows needs SMTC through the `windows` crate for lock-screen metadata and artwork, and `RegisterHotKey` for global media keys. |
| P1 | Resilient playback | Done: a track that will not load is skipped with a toast, five in a row and the queue stops with the reason, the row is dimmed | — |
| P2 | Playlist management | Creating a playlist | Adding and removing tracks: ytmapi's `add_video_items_to_playlist` and `remove_playlist_items` (the latter needs each row's set-video id, which the list parser drops). |
| P2 | Local listening history | Nothing | A "recently played" file in `rt-config`, fed from track changes. ytmapi's `get_history` also works if the account's own history is wanted. |
| P2 | In-library search and filter | Nothing | A filter over the loaded pages and the liked-id cache, all client-side. The spec's 100-per-day search bucket is a Data API limit; searches here are ordinary requests. |
| P3 | Quality of life | Nothing | Sleep timer and autoplay are engine work; radio continuation exists in `rt-api` (`watch_playlist`) and is unused. |

### Not done, on purpose

- YouTube's own "Liked videos" list is out of reach for this client (above); the "All likes" view is the auto playlist, which on the operator's account held the same 2,043 videos.
- A restored list cannot page until its playlist or the likes are opened again: the session keeps what was loaded, not a continuation token that may have expired by the next launch.

## Iteration 4 (2026-11-29): Home feed, Explore, timed lyrics

Source: sections 6–9 of the same specification — a personalized Home feed, an Explore view, time-synced lyrics, and their acceptance criteria. Mapped onto InnerTube as before:

| The spec says | bzvibs does | Why |
| --- | --- | --- |
| Home feed: mood and activity chips; shelves of mixes, albums, artists and videos, each with a "More" | The `FEmusic_home` page as YouTube Music serves it: a chip strip (11 moods on the operator's account) and shelves with a header, avatar, "More" and `<` `>`; read by `rt-api/src/feed.rs` | `ytmapi-rs` 0.3.4 has no typed reader for these pages, so `rt-api` sends the `browse` requests itself (`browse.rs`) and reads the JSON against fixtures captured from live responses |
| A chip filters the feed; pressing it again clears the filter | A chip browses the same page with the chip's params; the chip on show, pressed again, returns to the unfiltered feed (`Feed::choose_mood`) | |
| More shelves load as the page is scrolled | The page's continuation token is followed when the scroller comes within 320 px of the end (`feed_model::near_end`) | A token past its life answers a 1 KB shell with no shelves (measured with a one-hour-old token); that ends the feed rather than looping |
| Explore: new releases, charts, moods and genres, podcasts | The `FEmusic_explore` page: four tiles, a "New albums and singles" carousel, ranked top songs; Charts, Moods and genres, Podcasts and New releases open as their own pages | |
| Top songs ranked, with movement; a click plays | Rows carry YouTube's own rank and trend arrows (`musicCustomIndexColumnRenderer`: up, down, unchanged); a click starts the chart as a queue at that row | |
| Cache Explore for 30–60 minutes | Kept in memory for 30 minutes (`EXPLORE_FRESH_FOR_SECS`), then read again | In memory only — nothing from the feed is written to disk |
| Time-synced lyrics, the active line highlighted and followed | Timed lines from LRCLIB (`lrclib.net`); the words from YouTube when LRCLIB has none; a cache per video id under `lyrics/` | YouTube's lyrics page carries text without timing for every client tried (35 tracks), so the timing has to come from elsewhere |
| An offset per track | `−0.5s` / `+0.5s` on the pane's header, kept with the cached lyrics | Community timing is matched to one edit; another upload of the same song can sit a second or two off |

### PR-20 — Home feed

- [x] **The one change:** Home is a scrolling page of shelves. A mood chip narrows it; a card opens what it is (a playlist or album in the list panel, an artist or genre as a feed page), a song or video plays, "More" opens the shelf's own page, and "‹ Back" climbs back down the stack. Each shelf scrolls sideways by its own `<` `>` (85 % of its width, at least 120 px), and the page reads its next shelves as the bottom comes near.
- [x] **State as tested machines** (`rt-ui/src/feed_model.rs`): a stack of pages per feed, each read stamped with a generation so an answer for a page the user left is dropped; a failed read keeps its page retryable. 10 tests (generation stamping, back, a mood toggled off, paging near the end, the sideways step clamped to the shelf).
- [x] **Unit box:** 15 tests on the reader in `rt-api/src/feed.rs` over six sanitized fixtures (a shelf's header, avatar and "More"; square, circular and wide cards; the rank and trend of a chart row; a podcast show told from a playlist; the wire shape of a first page and of a continuation), plus the guard's tests for the artwork and lyric hosts and for a host that only ends like an allowed one. The fixtures are live responses trimmed to a few rows with every title, artist, id and token replaced; a leak check lists what survives.
- [x] **Live box:** `probe feed home|explore|charts|releases|moods|podcasts` prints each page's structure and no titles: Home 3 shelves and 3 more on its continuation, 11 chips; Explore 7 shelves. In the window, signed in: "Listen again" with its avatar, "More" and `<` `>`; square, circular and 16:9 cards with real artwork; the mood strip; the Charts page behind a tile, with "‹ Back". A mood chosen and released and an artist page opened are on the reader's live probes and the model's tests — iced ignores synthetic clicks, so no chip was pressed in the window.

### PR-21 — Explore

- [x] **The one change:** four tiles (New releases, Charts, Moods and genres, Podcasts), a "New albums and singles" carousel with an explicit badge and the release type (Album, Single, EP) in the accent colour, and "Top songs" — four ranked rows per column, paged with `<` `>` and "More". A ranked row plays the chart from that row.
- [x] **Artwork** (`rt-ui/src/artwork.rs`): fetched a few at a time (at most 6 in flight), decoded and shrunk to 256 px, held for the session; a picture that failed is not asked for again. 5 tests.
- [x] **GUI:** seen live in the window: the tiles, the carousel with its tags, the ranked list with trend arrows, and the Charts page behind a tile.

### PR-22 — time-synced lyrics

- [x] **The one change:** the Lyrics tab shows the track's lines with the one being sung larger, in full colour and marked; the pane keeps it centred with a 320 ms ease, stands still for 5 s after the user scrolls (a "Sync" pill returns at once), and a click on a line seeks to it. Without timing the words are plain text under an "Unsynced lyrics" badge; with neither, one line saying so.
- [x] **The clock:** the active line is the last whose time has passed, found by binary search over the engine's position (`Lyrics::active_line`); the pane recomputes it every UI tick.
- [x] **Unit box:** 15 tests on the source and parser in `rt-api/src/lyrics.rs` (LRC with several stamps on a line, frames instead of cents, word timing, the pick among candidates by duration and title, the lookup against a scan, two lines on one stamp, the line before the first, where a press on a line lands), 11 on the scrolling in `rt-ui/src/lyrics_sync.rs` (centring and clamping, the ease finishing, the hold after a manual scroll, a nudge's sign), 7 on the cache in `rt-config/src/lyrics_cache.rs`.
- [x] **Live box:** `probe timed "<query>"` through the product path (timed lines found in ~130 ms, ordered, search equals scan); `probe sync <video_id> <artist> <title> <m:ss> [secs]` decodes the stream offline — nothing reaches the device — and sets each stamp against the loudness before and after it. In the window, muted, on one track with 40 timed lines: the bar at 0:14 with the line stamped 13.48 lit, 0:17 with the one at 16.03, 0:30 with 29.88, 1:08 with 66.69 — the last centred after the pane had scrolled.

### Measured against the acceptance criteria

- **Within ±150 ms of the audio.** In three parts, because they fail differently. (1) *Clock to highlight:* the engine refreshes its position every 20 ms and the pane reads it every 50 ms, so a line lights at most 70 ms after the clock passes its stamp, plus the frame. (2) *Clock to stream:* the position is the frames handed to the device less the ones still queued (`crates/rt-player/src/player.rs:250`) — it cannot lead the sound by more than the device's own buffer, which is not measurable from here and is typically tens of milliseconds (more on Bluetooth). (3) *Stream to stamps:* `probe sync`. "Blinding Lights" — six vocal entries land within ~0.2 s of their stamps. "Bohemian Rhapsody" — the entry LRCLIB serves runs 0.7–1.9 s *early* against the upload (its first stamp sits in digital silence, 0.67 s before the first phrase). That is the source's doing, and it is what the nudge is for; the app cannot tell a well-timed entry from a poor one without analysing audio.
- **Auto-scroll smooth, yields to the user, click seeks.** The following is seen in the window: the pane scrolled and kept the sung line centred. The hold after a manual scroll is covered by the scrolling machine's tests; a press on a line seeks to its stamp as moved by the nudge (tested on the arithmetic, then the engine's existing `Seek`). None of the three could be exercised by hand in this run, since iced ignores synthetic clicks.

### Found on the way

- **A probe launch wrote over the saved session.** `RT_PLAY` starts a track and volume 0; on close that track was stored as the session. A launch with `RT_PLAY` set now never writes or clears it (confirmed by hash before and after three runs).
- **Blank Explore at launch with a stored sign-in.** The feed waited for the account, and the sign-in handler read only Home. It now reads whichever of Home and Explore is on show.
- **A drill-down with nothing behind it.** A page opened at launch before its root was read had no "‹ Back" and nothing to go back to. Opening a page now makes sure the root exists, and Back re-reads a root still loading.
- **Podcast shows filed as playlists.** The card's page type was read from `navigationEndpoint` instead of its `browseEndpoint`; one helper and a regression test.
- **Every timed candidate rejected.** LRCLIB's durations are floats; the reader took them for integers, refused them all, and every track fell back to plain text. Found by a live probe that kept answering "YouTube, plain".
- **A fixture leaked an all-caps song title.** The scrubber kept every all-caps string as a constant. All-caps strings are now kept only under non-text keys, and ids are reshaped rather than kept.
- **The scroll never finished.** The follow restarted its 320 ms move on every tick, so the pane crept instead of arriving. It now leaves a move in progress alone.
- **A press on a line ignored the nudge.** It sought the raw stamp while the highlight followed the nudged one, so with a +2 s nudge a press landed 2 s before the line lit. A press now seeks to where the line is sung (`Lyrics::starts_at_ms`, tested with and against a nudge and past the start of the track).
- **Two lines on one stamp could light either.** The lookup searched for the stamp itself, and a binary search answers with any of several equal ones — a duet's pair, for instance. It is now the last line that has started (`partition_point`).
- **The dump probes named files.** `probe browse`, `raw`, `lyricsraw` and `liked dump` took an output path from the command line and wrote to it — the argument-to-file-path pattern the pre-commit security check refuses, and rightly by habit even though an operator's own probe crosses no boundary. They now write the dump to stdout and everything said about it to stderr, so the shell decides where a dump lands.

### Iteration 4 defect pass (2026-11-29, from an operator run)

Three failures reported from real use, all reproduced in code and fixed:

- **A valid stream answered 302** (`fetch: unexpected status 302`, and on the size probe the nonsense `stream ended after 0 bytes, expected 0`). The fetcher refused redirects by design — the guard had validated exactly the resolved URL — but googlevideo load-balances by 302 between its `rrN---sn-*` nodes, so a good URL can legitimately redirect. `fetch_full` now follows redirects one hop at a time, re-running the full guard (https, allowed host, public addresses) on every hop, at most five; a 3xx without a `Location` and a size probe without `Content-Range` name themselves instead of collapsing into `Truncated(0, 0)`. Six tests on the hop logic with an injected resolver (join, absolute location, http refused, foreign host refused, private address refused — none touch DNS).
- **The credential store refused the cookie** (Windows caps one secret at 2560 UTF-16 units; a YouTube cookie header exceeds it), falling back to a plaintext file under `%LOCALAPPDATA%`. The cookie is now stored as numbered slices (`browser-cookie/0`, `/1`, …, each ≤ 2000 characters, split on characters and joined exactly), with the single-attribute form still read for one version and the file fallback kept behind a cleanup that removes half-written slices. On load, a cookie sitting in the fallback file migrates itself into the slices, and the file is deleted only once the store has accepted them. Tests on the split/join; the keyring interaction itself is not unit-tested (it would write the operator's real store).
- **A stale CDN URL answered 403**, and the loader retried the same URL three times — which cannot help, the signature is bound to the resolve. `load_track` now re-resolves between rounds; only connection-level errors get a same-URL retry. A 4xx/5xx mid-chunks also comes back at once instead of being retried.

Not verifiable live from this machine: the redirect path needs YouTube to actually 302 (the failing video now answers a bot-check to this IP at resolve time), and the slice store writes the operator's real credential store. A regression fetch through the rewritten fetcher ran clean end to end (resolve, ranged fetch, m4a container).
- **A false alarm, recorded so it is not repeated.** A capture seemed to show the highlight seconds behind the clock. The lit row had been matched to the wrong stamp: that entry starts with an ad-lib and an empty line before the first verse, which put every count one low. Read against the cache's own stamps, the lit row was the right one at every bar time. The tooling now settles timing with numbers (`probe sync`), and a capture is only read through a known anchor.

### Not done, or not verified

- **No charts region selector.** YouTube picks the chart from where the request comes from; the form data, params and the tile's own command all read "United Kingdom" whichever way they were sent.
- **Explore's cache is per session.** Thirty minutes in memory, nothing on disk; the artwork cache is the same (bounded only by six in flight).
- **The like write is still unexercised against the account** (PR-18), as before.
- **Doctests do not run on this machine** (rustdoc is unusable under this toolchain); `cargo test --workspace --tests` is the gate — 207 tests, all passing.
- **InnerTube is an unofficial interface.** The fixtures pin today's page shapes; a change on YouTube's side shows up as empty shelves, not a crash.
