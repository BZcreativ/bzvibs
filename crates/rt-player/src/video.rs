//! The picture that goes with the sound. A video's picture stream is fetched
//! whole, decoded by Windows, and shown by the audio's clock: the sound never
//! waits for the picture, the picture skips to keep up with the sound.

use crate::player::{LiveLoad, LoadProgress, LoadStage, PlayerHandle};
use rt_stream::{StreamResolver, VideoId, YtDlpResolver, fetch_full};
use std::sync::Arc;
use std::time::Duration;

/// One picture, four bytes a pixel, red first.
#[derive(Debug, Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum VideoEvent {
    Frame(Frame),
    /// There will be no picture, and why.
    Failed(String),
}

/// A picture being shown. Dropping it ends the download or the decoding.
pub struct Watching {
    live: Arc<LiveLoad>,
}

impl Watching {
    pub fn progress(&self) -> LoadProgress {
        self.live.read()
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.live.cancel();
    }
}

/// Show a video's picture, in time with the player whenever that video is
/// what it plays. `send` is called from a thread of its own.
pub fn watch(
    video_id: String,
    player: PlayerHandle,
    send: impl Fn(VideoEvent) + Send + 'static,
) -> Watching {
    let live = LiveLoad::new();
    let watching = Watching { live: live.clone() };
    let show = move || {
        if let Err(e) = show(&video_id, &player, &live, &send)
            && !live.is_cancelled()
        {
            send(VideoEvent::Failed(e));
        }
    };
    // Without a thread there is no picture; the sound is not affected.
    let _ = std::thread::Builder::new()
        .name("rt-video".into())
        .spawn(show);
    watching
}

fn show(
    video_id: &str,
    player: &PlayerHandle,
    live: &LiveLoad,
    send: &impl Fn(VideoEvent),
) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let Some(bytes) = runtime.block_on(live.unless_cancelled(load(video_id, live))) else {
        return Ok(());
    };
    live.set_stage(LoadStage::Decoding);
    let mut reader = decoder::Reader::open(bytes?)?;

    let mut shown = None;
    let mut next: Option<decoder::Sample> = None;
    // After a jump the decoder restarts up to some seconds early, at a
    // picture that stands on its own, and runs up to the place from there.
    let mut catching_up = true;
    while !live.is_cancelled() {
        let Some(now) = player.position_in(video_id) else {
            std::thread::sleep(IDLE);
            continue;
        };
        if must_jump(now, shown, next.as_ref().map(|s| s.at), catching_up) {
            reader.seek(now)?;
            (shown, next, catching_up) = (None, None, true);
        }
        if next.is_none() {
            next = reader.read()?;
        }
        let Some(due) = next.take_if(|sample| sample.at <= now) else {
            catching_up = false;
            std::thread::sleep(IDLE);
            continue;
        };
        next = reader.read()?;
        // Of the pictures already due only the newest is worth drawing.
        if next.as_ref().is_none_or(|after| after.at > now) {
            shown = Some(due.at);
            send(VideoEvent::Frame(reader.frame(&due)?));
        }
    }
    Ok(())
}

/// How often to look at the clock while no picture is due: a third of a
/// 50-a-second video's interval.
const IDLE: Duration = Duration::from_millis(7);

/// Whether the sound has jumped to somewhere the decoder will not get to by
/// reading on.
fn must_jump(now: f64, shown: Option<f64>, next: Option<f64>, catching_up: bool) -> bool {
    let back = shown.is_some_and(|at| now < at - 0.25);
    let ahead = next.is_some_and(|at| now > at + 1.5);
    back || (ahead && !catching_up)
}

/// The whole picture stream. ponytail: held in memory like the audio, some
/// 4 MB a minute; an hour-long video is worth reading as it downloads.
async fn load(video_id: &str, live: &LiveLoad) -> Result<Vec<u8>, String> {
    let id = VideoId::parse(video_id).map_err(|e| e.to_string())?;
    let resolver = YtDlpResolver {
        use_session: true,
        video: true,
    };
    let mut failed = String::new();
    // Some addresses answer 403 part of the way in and go on doing so; one in
    // four did on 2027-01-01. A fresh one is the only way past that.
    for _ in 0..4 {
        live.set_stage(LoadStage::Resolving);
        let resolved = resolver.resolve(&id).await.map_err(|e| e.to_string())?;
        live.set_stage(LoadStage::Fetching);
        match fetch_full(&resolved, |done, total| live.set_progress(done, total)).await {
            Ok(bytes) => return Ok(bytes),
            Err(e) => failed = format!("fetch: {e}"),
        }
    }
    Err(failed)
}

/// Take the edit list out of an MP4 and return what it says: how many seconds
/// into the stream the video starts. YouTube's files carry one, and Windows
/// reads no picture at all from a file in pieces that does.
#[cfg_attr(not(windows), allow(dead_code))]
fn take_edit_list(mp4: &mut [u8]) -> f64 {
    fn find(mp4: &[u8], name: &[u8; 4]) -> Option<usize> {
        mp4.windows(4).position(|four| four == name)
    }
    fn number(mp4: &[u8], at: usize) -> Option<u32> {
        let bytes = mp4.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(bytes))
    }
    // The header is at the front; what follows is picture data, where the
    // names could turn up by chance.
    let header = find(mp4, b"moov")
        .and_then(|at| Some(at - 4 + number(mp4, at.checked_sub(4)?)? as usize))
        .map_or(0, |end| end.min(mp4.len()));
    let header = &mut mp4[..header];
    let Some(list) = find(header, b"edts") else {
        return 0.0;
    };
    // Past the name: version, count and length, then the start; and past
    // the other: version and two dates, then the ticks in a second.
    let start = find(header, b"elst").and_then(|at| number(header, at + 16));
    let ticks = find(header, b"mdhd").and_then(|at| number(header, at + 16));
    header[list..list + 4].copy_from_slice(b"free");
    match (start, ticks) {
        // All ones is "an empty stretch", which has no start.
        (Some(start), Some(ticks)) if start != u32::MAX && ticks > 0 => {
            f64::from(start) / f64::from(ticks)
        }
        _ => 0.0,
    }
}

/// How a decoded picture lies in memory: blue first, rows `stride` bytes
/// apart (bottom row first when negative), and rounded up to the decoder's
/// block size on the right and at the bottom.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Default, Clone, Copy)]
struct Shape {
    width: u32,
    height: u32,
    stride: i32,
    rows: u32,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn to_frame(rows: &[u8], shape: Shape) -> Result<Frame, String> {
    let Shape { width, height, .. } = shape;
    let (row, step) = (width as usize * 4, shape.stride.unsigned_abs() as usize);
    let all = shape.rows as usize;
    if step < row || all < height as usize || rows.len() < step * all {
        return Err("the decoder returned a picture of the wrong size".to_string());
    }
    let mut rgba = Vec::with_capacity(row * height as usize);
    for y in 0..height as usize {
        let y = if shape.stride < 0 { all - 1 - y } else { y };
        for pixel in rows[y * step..][..row].as_chunks::<4>().0 {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
        }
    }
    Ok(Frame {
        width,
        height,
        rgba,
    })
}

/// Media Foundation, the decoder that is part of Windows.
#[cfg(windows)]
mod decoder {
    use super::{Frame, Shape, take_edit_list, to_frame};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::SHCreateMemStream;
    use windows::core::{GUID, Interface, w};

    const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    /// Media Foundation counts in units of 100 ns.
    const UNITS: f64 = 1e7;

    pub struct Sample {
        pub at: f64,
        sample: IMFSample,
    }

    /// COM and Media Foundation, started for this thread and ended with it.
    struct Started;

    impl Drop for Started {
        fn drop(&mut self) {
            unsafe {
                let _ = MFShutdown();
                CoUninitialize();
            }
        }
    }

    pub struct Reader {
        reader: IMFSourceReader,
        /// Where in the stream the video starts, in seconds.
        start: f64,
        shape: Shape,
        // Last, so it is dropped after the reader.
        _started: Started,
    }

    impl Reader {
        pub fn open(mut mp4: Vec<u8>) -> Result<Self, String> {
            let start = take_edit_list(&mut mp4);
            unsafe { Self::begin(&mp4, start) }
                .map_err(|e| format!("Windows could not open it: {e}"))
        }

        unsafe fn begin(mp4: &[u8], start: f64) -> windows::core::Result<Self> {
            unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
                if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                    CoUninitialize();
                    return Err(e);
                }
                let started = Started;
                let stream =
                    SHCreateMemStream(Some(mp4)).ok_or_else(windows::core::Error::from_thread)?;
                let stream = MFCreateMFByteStreamOnStream(&stream)?;
                stream
                    .cast::<IMFAttributes>()?
                    .SetString(&MF_BYTESTREAM_CONTENT_TYPE, w!("video/mp4"))?;
                let mut options = None;
                MFCreateAttributes(&mut options, 1)?;
                if let Some(options) = &options {
                    options.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
                }
                let reader = MFCreateSourceReaderFromByteStream(&stream, options.as_ref())?;
                let wanted = MFCreateMediaType()?;
                wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                reader.SetCurrentMediaType(STREAM, None, &wanted)?;
                let mut reader = Reader {
                    reader,
                    start,
                    shape: Shape::default(),
                    _started: started,
                };
                reader.measure()?;
                Ok(reader)
            }
        }

        unsafe fn measure(&mut self) -> windows::core::Result<()> {
            unsafe {
                let format = self.reader.GetCurrentMediaType(STREAM)?;
                let size = format.GetUINT64(&MF_MT_FRAME_SIZE)?;
                let (width, rows) = ((size >> 32) as u32, size as u32);
                let stride = format
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .map_or(width as i32 * 4, |stride| stride as i32);
                // The part to show: two offsets, then its width and height.
                let mut area = [0u8; 16];
                let shown = format
                    .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None)
                    .ok();
                let side = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| area[at + i]));
                let (width, height) = shown.map_or((width, rows), |()| {
                    (side(8).clamp(1, width), side(12).clamp(1, rows))
                });
                self.shape = Shape {
                    width,
                    height,
                    stride,
                    rows,
                };
                Ok(())
            }
        }

        /// The next picture, or `None` after the last.
        pub fn read(&mut self) -> Result<Option<Sample>, String> {
            loop {
                let (mut flags, mut at, mut sample) = (0, 0, None);
                unsafe {
                    self.reader
                        .ReadSample(
                            STREAM,
                            0,
                            None,
                            Some(&mut flags),
                            Some(&mut at),
                            Some(&mut sample),
                        )
                        .map_err(|e| format!("Windows could not decode it: {e}"))?;
                    if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                        self.measure().map_err(|e| e.to_string())?;
                    }
                }
                if let Some(sample) = sample {
                    let at = at as f64 / UNITS - self.start;
                    return Ok(Some(Sample { at, sample }));
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(None);
                }
            }
        }

        pub fn seek(&mut self, secs: f64) -> Result<(), String> {
            let place = PROPVARIANT::from(((secs + self.start) * UNITS) as i64);
            unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &place) }
                .map_err(|e| format!("Windows could not seek in it: {e}"))
        }

        pub fn frame(&self, sample: &Sample) -> Result<Frame, String> {
            unsafe {
                let buffer = sample
                    .sample
                    .ConvertToContiguousBuffer()
                    .map_err(|e| e.to_string())?;
                let (mut rows, mut len) = (std::ptr::null_mut(), 0);
                buffer
                    .Lock(&mut rows, None, Some(&mut len))
                    .map_err(|e| e.to_string())?;
                let pixels = std::slice::from_raw_parts(rows, len as usize);
                let frame = to_frame(pixels, self.shape);
                let _ = buffer.Unlock();
                frame
            }
        }
    }
}

#[cfg(not(windows))]
mod decoder {
    use super::Frame;

    pub struct Sample {
        pub at: f64,
    }

    pub struct Reader;

    impl Reader {
        pub fn open(_mp4: Vec<u8>) -> Result<Self, String> {
            Err("video mode needs Windows".to_string())
        }

        pub fn read(&mut self) -> Result<Option<Sample>, String> {
            Ok(None)
        }

        pub fn seek(&mut self, _secs: f64) -> Result<(), String> {
            Ok(())
        }

        pub fn frame(&self, _sample: &Sample) -> Result<Frame, String> {
            Err("video mode needs Windows".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_decoder_jumps_only_where_reading_on_will_not_get_it() {
        // Playing along, and a little late.
        assert!(!must_jump(10.0, Some(9.98), Some(10.02), false));
        assert!(!must_jump(11.0, Some(9.98), Some(10.02), false));
        // The user went back, or ahead.
        assert!(must_jump(3.0, Some(9.98), Some(10.02), false));
        assert!(must_jump(60.0, Some(9.98), Some(10.02), false));
        // Running up to the place after a jump is not a reason for another.
        assert!(!must_jump(60.0, None, Some(55.0), true));
    }

    #[test]
    fn a_frame_is_red_first_top_row_first_and_unpadded() {
        // Two rows of one pixel, each padded to eight bytes.
        let rows = [3, 2, 1, 0, 9, 9, 9, 9, 6, 5, 4, 0, 9, 9, 9, 9];
        let shape = |height, stride| Shape {
            width: 1,
            height,
            stride,
            rows: 2,
        };
        let down = to_frame(&rows, shape(2, 8)).unwrap();
        assert_eq!(down.rgba, [1, 2, 3, 255, 4, 5, 6, 255]);
        let up = to_frame(&rows, shape(2, -8)).unwrap();
        assert_eq!(up.rgba, [4, 5, 6, 255, 1, 2, 3, 255]);
        assert_eq!(to_frame(&rows, shape(1, 8)).unwrap().rgba, [1, 2, 3, 255]);
        assert!(to_frame(&rows, shape(3, 8)).is_err());
    }

    #[test]
    fn an_edit_list_gives_its_start_and_is_gone() {
        let mut mp4 = [&[0, 0, 0, 92][..], b"moov"].concat();
        mp4.extend([&[0, 0, 0, 36][..], b"edts", &[0, 0, 0, 28], b"elst"].concat());
        mp4.extend([0, 1, 9000, 512, 1].map(u32::to_be_bytes).concat());
        mp4.extend([&[0, 0, 0, 32][..], b"mdhd"].concat());
        mp4.extend([0, 7, 7, 12800, 9000, 0].map(u32::to_be_bytes).concat());
        mp4.extend([0; 16]);
        // Picture data that happens to spell the name is left alone.
        mp4.extend(b"edts");
        assert_eq!(take_edit_list(&mut mp4), 0.04);
        assert_eq!(&mp4[12..16], b"free");
        assert!(mp4.ends_with(b"edts"));
        assert_eq!(take_edit_list(&mut mp4), 0.0);
        assert_eq!(take_edit_list(&mut [1, 2, 3]), 0.0);
    }

    /// Two seconds of a test pattern at 10 pictures a second.
    #[cfg(windows)]
    #[test]
    fn windows_decodes_and_seeks_in_a_video() {
        let mp4 = include_bytes!("../tests/fixtures/pattern.mp4").to_vec();
        let mut reader = decoder::Reader::open(mp4).unwrap();
        let first = reader.read().unwrap().unwrap();
        assert!(first.at < 0.1, "starts at {}", first.at);
        let frame = reader.frame(&first).unwrap();
        assert_eq!((frame.width, frame.height), (160, 90));
        // The pattern's left edge is white-grey and its right edge blue.
        let pixel = |x: usize| &frame.rgba[(20 * 160 + x) * 4..][..3];
        assert!(pixel(5).iter().all(|&c| c > 150), "{:?}", pixel(5));
        let [r, _, b] = pixel(154) else { panic!() };
        assert!(*b > 120 && *r < 80, "{:?}", pixel(154));
        reader.seek(1.5).unwrap();
        let landed = reader.read().unwrap().unwrap();
        assert!(landed.at <= 1.6, "landed at {}", landed.at);
        let mut last = landed.at;
        while let Some(sample) = reader.read().unwrap() {
            last = sample.at;
        }
        assert!(last > 1.8, "ended at {last}");
    }
}
