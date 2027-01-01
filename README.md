<p align="center">
  <img src="assets/logo.png" width="128" alt="bzvibs logo">
</p>

# bzvibs

A lightweight desktop YouTube Music client for Windows, written in Rust.
Search, queue, and play music and music videos from YouTube Music with a
built-in 8-band DSP equalizer, an FFT visualizer, synced lyrics, and three
hand-tuned themes — no browser, no Electron.

The GUI is [iced](https://iced.rs) (Elm/MVU), audio is decoded by
`symphonia`, streams are resolved by a `yt-dlp` subprocess (AAC m4a /
itag 140; H.264 for video), and the 8-band EQ is a biquad chain measured against
sine tests (+6.00 dB measured for a +6 dB 1 kHz peaking filter).

## Download

Get `bzvibs-<version>-win64.zip` from the
[latest release](https://github.com/BZcreativ/bzvibs/releases/latest), unpack
it anywhere, and run `bzvibs.exe`. Keep `yt-dlp.exe` next to it. Nothing is
installed. The program is not signed, so Windows may ask before the first
start.

## Features

- **Search & play** — search songs on YouTube Music without signing in;
  click a track to play. The first track takes a few seconds to resolve;
  tracks advanced to from the queue start instantly (prefetched).
- **One-click sign-in** — click "Sign in with Google", a browser window
  opens on music.youtube.com, sign in as usual and close the window. The
  app picks up the session by itself; nothing to copy, no codes. The
  session is stored in the Windows credential manager. If YouTube asks for
  a sign-in before it serves a track, the session is written to a plaintext
  file for that one `yt-dlp` run and deleted right after. Manual cookie
  paste and OAuth live behind "Advanced options".
- **Home feed** — the shelves YouTube Music would show you, signed in or
  not: quick picks, albums, artists, videos, each with artwork and "More".
  A row of mood chips (Relax, Energize, Workout, Focus…) narrows it;
  pressing the chip again clears it. More shelves load as you scroll.
- **Explore** — New releases, Charts, Moods and genres and Podcasts, the
  week's new albums and singles, and the top songs with rank and trend; a
  click on a ranked song plays the chart from there.
- **Browse by style** — genres and moods in a list next to the search box;
  typing a style's name ("jazz", "hip-hop") in the search opens it too.
- **Video mode** — `Video` on Home plays the music video of the song, at up
  to 480p, in time with its sound; the song plays on while the video loads.
  Double-click the picture for full screen, `Esc` to leave. Windows decodes
  the picture; nothing extra is installed.
- **Right-click menu** — on any song: start a mix, play next, add to or
  remove from the queue, like, save to a playlist, go to the album or the
  artist, copy the link.
- **Related** — the tab next to the lyrics lists songs that go with the one
  playing; click one to play it.
- **Your library** — all your playlists in the sidebar (scrollable) and a
  Library stage for saved playlists.
- **Liked music** — pinned in the sidebar. It loads a page at a time (100
  tracks); "Load more", scrolling near the end, or playback getting close
  to it fetches the next. `Songs` shows the songs only; `All likes` shows
  every liked video.
- **Like sync** — the heart in the player bar, the heart on a row, or `L`
  saves the like to your YouTube account. It shows at once; the liked list
  on screen grows at the top, and if that list is the queue, so does the
  queue.
- **Picks up where you left** — reopening the app brings back the last
  track, its queue, shuffle, repeat and volume, paused where it stopped.
  Settings can make it start playing by itself.
- **Resilient playback** — a track that will not load is skipped with a
  short notice, and its row is dimmed.
- **8-band equalizer** — vertical faders, dB scale, 0 dB reference line,
  Rock/Classical builtins, save/rename/delete your own presets.
- **FFT visualizer** — real-time spectrum ring driven by the decode tap.
- **Synced lyrics** — the Lyrics tab follows the song: the line being sung
  stands out and stays centred; scroll away to read ahead and it waits,
  with a "Sync" pill to return; click a line to jump to it. `−0.5s` /
  `+0.5s` move the timing for a track whose words come a little early or
  late. Without timing, the words are plain text.
- **Now playing in the top bar** — the song's name, gliding when it is too
  long for its place; the window's title has it too.
- **Themes** — ember, nebula, and volt, cycled from the top bar.
- **Keyboard-first** — full shortcut set, `?` shows the in-app help.

## Keyboard shortcuts

| Action | Key |
| --- | --- |
| Play / Pause | `Space` |
| Seek forward / backward | `→` / `←` |
| Volume up / down | `↑` / `↓` |
| Search | `Ctrl + K` |
| Home / Explore / Library | `Ctrl + 1` / `Ctrl + 2` / `Ctrl + 3` |
| Equalizer | `Ctrl + E` |
| Mute | `Ctrl + M` |
| Like current track | `L` |
| Close the menu, leave full screen | `Esc` |
| Show shortcuts | `?` |

## Building from source

Prerequisites: Rust (stable, MSVC toolchain) and
[`yt-dlp`](https://github.com/yt-dlp/yt-dlp) on `PATH` or next to the exe.

```
cargo build --release
```

Then run `target\release\bzvibs.exe` from a folder that contains
`yt-dlp.exe` (or keep `yt-dlp` on `PATH`). Release bundles are packaged as
`bzvibs-<version>-win64.zip` with the exe, README, and resolver together.

## Workspace layout

| Crate | Role |
| --- | --- |
| `crates/rustytube` | the `bzvibs` binary: window/DPI bootstrap and app wiring |
| `crates/rt-ui` | iced UI: sidebar, stages, Home and Explore feeds, EQ fader canvas, visualizer, lyric pane, shortcuts |
| `crates/rt-api` | InnerTube client for YouTube Music: `ytmapi-rs` wrapper, browser/OAuth sign-in, keychain persistence, the Home and Explore pages, timed lyrics, paged liked and playlist lists, like sync |
| `crates/rt-audio` | decode, the 8-band DSP engine, output stage, visualizer tap |
| `crates/rt-player` | player controller gluing search results to the audio pipeline; owns the queue, session restore, and skipping tracks that will not load; decodes the video and keeps it in time with the sound |
| `crates/rt-stream` | stream resolution and guarded fetching for itag-140 audio and H.264 video |
| `crates/rt-config` | EQ presets, appearance preferences, the playback session, the liked-state cache and the lyrics cache, persisted under the config dir |

Every PR's design and measured verification is documented in
[PLAN.md](PLAN.md).

## Security posture

Every outbound request goes through one shared URL guard: `https` only,
and the host is resolved and checked before connecting — localhost,
loopback, private, and reserved addresses are refused. Stream URLs are
fetched from `youtube.com` / `googlevideo.com` hosts only; artwork from
YouTube's image hosts (`ytimg.com`, `ggpht.com`, `googleusercontent.com`,
`gstatic.com`); timed lyrics from `lrclib.net`. Each is allowed by exact
host suffix — a look-alike domain is refused.

## Known limits

- Windows x64 only for now (credential-manager session, DPI bootstrap).
- Video mode needs Windows, and a video YouTube offers as H.264. A song's
  video has its own recording, so its length can differ from the song's.
  When YouTube links no video to a song, one is searched for, and the match
  can be wrong.
- YouTube refuses some downloads partway. The app asks for a new address by
  itself, which adds some seconds each time.
- Playlist and album cards have no right-click menu yet.
- The first track after launch pays the full resolve cost (several network
  round-trips); queue-advanced tracks are prefetched.
- `Songs` goes by YouTube's own classification: music uploaded as a plain
  video is listed under `All likes`, not `Songs`. YouTube's separate "Liked
  videos" list is not served to this client; `All likes` is YouTube Music's
  liked-music playlist.
- Liking needs a signed-in account.
- A restored track is fetched again on launch, so a few seconds pass before
  it can resume.
- YouTube serves lyrics as plain text only, so the timing comes from
  [LRCLIB](https://lrclib.net), a community library: a song it has no timed
  entry for shows as plain text, and a poorly timed entry runs early or
  late — the `−0.5s` / `+0.5s` buttons correct a constant offset and are
  remembered per track.
- The Home and Explore pages come from an unofficial interface: their
  layout is pinned by tests against captured responses, so a change on
  YouTube's side shows up as empty shelves rather than a crash. The feed
  is personal only while signed in.
- Charts are whatever YouTube serves for where the request comes from;
  there is no region selector.
- Explore is kept for 30 minutes and artwork for the session, both in
  memory; neither is cached on disk.

## Contributors

- **[BZcreativ](https://github.com/BZcreativ)** — project owner, product
  design, themes, and operator verification ([Forgejo](https://forgejo.bzlab.duckdns.org/buzman)).

## License

Not yet chosen — all rights reserved until a license file is added.
