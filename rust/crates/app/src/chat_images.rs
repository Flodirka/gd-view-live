//! Chat images for the Stream view: emotes and badge images, and the stream
//! preview of the channel details. Each address is
//! fetched once through the core HTTP client (the upstream guard applies),
//! decoded off the window thread into one strip of frames, and kept by
//! address. An animated image plays from its strip by the chat clock: its
//! timeline names the frame for each `TIMELINE_STEP_MS` of one loop, so every
//! frame keeps its own delay.

use gdv_core::transport::{http, HttpRequest};
use image::imageops::{resize, FilterType};
use image::{AnimationDecoder, ImageDecoder, Limits, RgbaImage};
use slint::{Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::rc::Rc;
use std::sync::Arc;
use tokio::sync::{mpsc, Semaphore};

/// Most frames kept of an animation.
const MAX_FRAMES: usize = 256;
/// Largest side of an image the decoder accepts, in pixels.
const MAX_SIDE: u32 = 512;
/// Memory the decoder may use for one image.
const MAX_DECODE_BYTES: u64 = 32 * 1024 * 1024;
/// Frames taller than this are scaled down: twice the emote height at 200 %.
const MAX_FRAME_HEIGHT: u32 = 64;
/// Largest strip of frames, in bytes.
const MAX_STRIP_BYTES: usize = 4 * 1024 * 1024;
/// One step of an animation timeline, in milliseconds. The window's chat
/// clock divides by the same value.
pub const TIMELINE_STEP_MS: u32 = 10;
/// Longest loop a timeline covers, in steps.
const MAX_TIMELINE_STEPS: usize = 6_000;
/// Most addresses kept; the oldest go first.
const MAX_ENTRIES: usize = 512;
/// Fetches at one time.
const MAX_FETCHES: usize = 4;
/// Browsers show a frame of 10 ms or less for 100 ms.
const SHORT_FRAME_MS: u32 = 10;
/// Largest side of a stream preview the decoder accepts, in pixels.
const MAX_PREVIEW_SIDE: u32 = 4096;
/// Largest decoded stream preview: one 4096 × 4096 RGBA image.
const MAX_PREVIEW_DECODE_BYTES: u64 = 64 * 1024 * 1024;
/// Stream previews are scaled down to this width.
const PREVIEW_WIDTH: u32 = 480;
const DEFAULT_FRAME_MS: u32 = 100;

/// A decoded image: `frames` frames of `width` × `height` side by side, and
/// the frame index for each timeline step of one loop.
pub struct Picture {
    pub strip: SharedPixelBuffer<Rgba8Pixel>,
    pub frames: u32,
    pub width: u32,
    pub height: u32,
    pub timeline: Vec<i32>,
}

/// A loaded image, ready for the window.
#[derive(Clone)]
pub struct ChatImage {
    pub image: Image,
    pub frames: i32,
    pub width: i32,
    pub height: i32,
    pub timeline: ModelRc<i32>,
}

enum Entry {
    Loading,
    Ready(ChatImage),
    Failed,
}

pub type Loaded = (String, Option<Picture>);

/// The window-thread cache. Requests go to one loader thread, started at the
/// first request; results come back on the receiver that `new` returns.
pub struct ChatImages {
    entries: RefCell<HashMap<String, Entry>>,
    order: RefCell<VecDeque<String>>,
    requests: mpsc::UnboundedSender<String>,
    loader: RefCell<
        Option<(
            mpsc::UnboundedReceiver<String>,
            mpsc::UnboundedSender<Loaded>,
        )>,
    >,
}

impl ChatImages {
    pub fn new() -> (Self, mpsc::UnboundedReceiver<Loaded>) {
        let (requests, pending) = mpsc::unbounded_channel();
        let (loaded, results) = mpsc::unbounded_channel();
        let images = Self {
            entries: RefCell::new(HashMap::new()),
            order: RefCell::new(VecDeque::new()),
            requests,
            loader: RefCell::new(Some((pending, loaded))),
        };
        (images, results)
    }

    /// The image at `address` when it is loaded. An address not seen before
    /// starts loading; a failed one stays failed while it is kept.
    pub fn get(&self, address: &str) -> Option<ChatImage> {
        if let Some(entry) = self.entries.borrow().get(address) {
            return match entry {
                Entry::Ready(image) => Some(image.clone()),
                Entry::Loading | Entry::Failed => None,
            };
        }
        if let Some((pending, loaded)) = self.loader.borrow_mut().take() {
            std::thread::Builder::new()
                .name("chat-images".into())
                .spawn(move || load(pending, loaded))
                .expect("start the chat image loader");
        }
        self.insert(address.to_owned(), Entry::Loading);
        let _ = self.requests.send(address.to_owned());
        None
    }

    /// Keeps a result and gives the image to show, if it decoded.
    pub fn store(&self, address: String, picture: Option<Picture>) -> Option<ChatImage> {
        let image = picture.map(|picture| ChatImage {
            image: Image::from_rgba8(picture.strip),
            frames: picture.frames as i32,
            width: picture.width as i32,
            height: picture.height as i32,
            timeline: ModelRc::from(Rc::new(VecModel::from(picture.timeline))),
        });
        let entry = image.clone().map_or(Entry::Failed, Entry::Ready);
        if let Some(kept) = self.entries.borrow_mut().get_mut(&address) {
            *kept = entry;
            return image;
        }
        self.insert(address, entry);
        image
    }

    fn insert(&self, address: String, entry: Entry) {
        let mut entries = self.entries.borrow_mut();
        let mut order = self.order.borrow_mut();
        while entries.len() >= MAX_ENTRIES {
            let Some(oldest) = order.pop_front() else {
                break;
            };
            entries.remove(&oldest);
        }
        order.push_back(address.clone());
        entries.insert(address, entry);
    }
}

fn load(mut pending: mpsc::UnboundedReceiver<String>, loaded: mpsc::UnboundedSender<Loaded>) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    let local = tokio::task::LocalSet::new();
    local.block_on(&runtime, async move {
        let fetches = Arc::new(Semaphore::new(MAX_FETCHES));
        while let Some(address) = pending.recv().await {
            let Ok(permit) = Arc::clone(&fetches).acquire_owned().await else {
                return;
            };
            let loaded = loaded.clone();
            tokio::task::spawn_local(async move {
                let picture = fetch(&address).await;
                drop(permit);
                let _ = loaded.send((address, picture));
            });
        }
    });
}

async fn fetch(address: &str) -> Option<Picture> {
    let response = http::request(HttpRequest::get(address))
        .await
        .ok()?
        .success()
        .ok()?;
    decode(&response.body)
}

/// A stream preview: a still JPEG, PNG, GIF or WebP, at most `PREVIEW_WIDTH`
/// wide.
pub fn preview(bytes: &[u8]) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_PREVIEW_SIDE);
    limits.max_image_height = Some(MAX_PREVIEW_SIDE);
    limits.max_alloc = Some(MAX_PREVIEW_DECODE_BYTES);
    reader.limits(limits);
    let mut picture = reader.decode().ok()?.to_rgba8();
    let (width, height) = picture.dimensions();
    if width > PREVIEW_WIDTH {
        let scaled = (u64::from(height) * u64::from(PREVIEW_WIDTH) / u64::from(width)).max(1);
        picture = resize(&picture, PREVIEW_WIDTH, scaled as u32, FilterType::Triangle);
    }
    let (width, height) = picture.dimensions();
    Some(SharedPixelBuffer::clone_from_slice(
        picture.as_raw(),
        width,
        height,
    ))
}

/// Fetch and decode a stream preview off the window thread, through the
/// core HTTP client.
pub fn fetch_preview(
    address: String,
) -> tokio::sync::oneshot::Receiver<Option<SharedPixelBuffer<Rgba8Pixel>>> {
    let (done, result) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        let picture = runtime.block_on(async {
            let response = http::request(HttpRequest::get(&address)).await.ok()?;
            preview(&response.success().ok()?.body)
        });
        let _ = done.send(picture);
    });
    result
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    limits
}

/// Decodes PNG, JPEG, GIF and WebP. Frames taller than `MAX_FRAME_HEIGHT`
/// are scaled down. Animated GIF and WebP keep up to `MAX_FRAMES` frames
/// within `MAX_STRIP_BYTES`, each with its own delay.
pub fn decode(bytes: &[u8]) -> Option<Picture> {
    let frames: Vec<(RgbaImage, u32)> = match image::guess_format(bytes).ok()? {
        image::ImageFormat::Gif => {
            let mut decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).ok()?;
            decoder.set_limits(limits()).ok()?;
            animation(decoder)
        }
        image::ImageFormat::WebP => {
            let mut decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
            decoder.set_limits(limits()).ok()?;
            if decoder.has_animation() {
                animation(decoder)
            } else {
                vec![(fit(still(bytes)?), 0)]
            }
        }
        _ => vec![(fit(still(bytes)?), 0)],
    };
    let (width, height) = frames.first()?.0.dimensions();
    let count = frames.len() as u32;
    let timeline = timeline(frames.iter().map(|(_, ms)| *ms));
    let mut strip = SharedPixelBuffer::<Rgba8Pixel>::new(width * count, height);
    let row_bytes = (width * count * 4) as usize;
    let frame_row = width as usize * 4;
    let out = strip.make_mut_bytes();
    for (index, (frame, _)) in frames.iter().enumerate() {
        if frame.dimensions() != (width, height) {
            continue;
        }
        for (y, row) in frame.as_raw().chunks_exact(frame_row).enumerate() {
            let at = y * row_bytes + index * frame_row;
            out[at..at + frame_row].copy_from_slice(row);
        }
    }
    Some(Picture {
        strip,
        frames: count,
        width,
        height,
        timeline,
    })
}

/// The frame index for each timeline step of one loop. A frame of 10 ms or
/// less shows for 100 ms, as browsers do.
fn timeline(delays: impl Iterator<Item = u32>) -> Vec<i32> {
    let mut steps = Vec::new();
    for (index, delay) in delays.enumerate() {
        let delay = if delay <= SHORT_FRAME_MS {
            DEFAULT_FRAME_MS
        } else {
            delay
        };
        let count = delay.div_ceil(TIMELINE_STEP_MS) as usize;
        steps.extend(std::iter::repeat_n(index as i32, count));
        if steps.len() >= MAX_TIMELINE_STEPS {
            steps.truncate(MAX_TIMELINE_STEPS);
            break;
        }
    }
    steps
}

/// The frame at most `MAX_FRAME_HEIGHT` tall, the same shape.
fn fit(frame: RgbaImage) -> RgbaImage {
    let (width, height) = frame.dimensions();
    if height <= MAX_FRAME_HEIGHT {
        return frame;
    }
    let scaled = (u64::from(width) * u64::from(MAX_FRAME_HEIGHT) / u64::from(height)).max(1);
    resize(
        &frame,
        scaled as u32,
        MAX_FRAME_HEIGHT,
        FilterType::Triangle,
    )
}

fn still(bytes: &[u8]) -> Option<RgbaImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(limits());
    Some(reader.decode().ok()?.to_rgba8())
}

fn animation<'a>(decoder: impl AnimationDecoder<'a>) -> Vec<(RgbaImage, u32)> {
    let mut frames = Vec::new();
    let mut bytes = 0;
    for frame in decoder.into_frames().take(MAX_FRAMES) {
        let Ok(frame) = frame else { break };
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let buffer = fit(frame.into_buffer());
        bytes += buffer.as_raw().len();
        if bytes > MAX_STRIP_BYTES {
            break;
        }
        frames.push((buffer, numerator / denominator.max(1)));
    }
    frames
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, ImageEncoder, Rgba};

    fn gif(frames: &[(u8, u32)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            for (shade, ms) in frames {
                let buffer = RgbaImage::from_pixel(3, 2, Rgba([*shade, 0, 0, 255]));
                encoder
                    .encode_frame(Frame::from_parts(
                        buffer,
                        0,
                        0,
                        Delay::from_numer_denom_ms(*ms, 1),
                    ))
                    .unwrap();
            }
        }
        bytes
    }

    #[test]
    fn an_animated_gif_becomes_a_strip_of_its_frames() {
        let picture = decode(&gif(&[(10, 40), (200, 60)])).expect("decodes");
        assert_eq!((picture.frames, picture.width, picture.height), (2, 3, 2));
        assert_eq!(picture.timeline, [0, 0, 0, 0, 1, 1, 1, 1, 1, 1]);
        assert_eq!((picture.strip.width(), picture.strip.height()), (6, 2));
        let pixels = picture.strip.as_slice();
        assert!(pixels[0].r < 100, "first frame on the left");
        assert!(pixels[3].r > 100, "second frame on the right");
    }

    #[test]
    fn short_frames_play_at_the_browser_default() {
        let picture = decode(&gif(&[(10, 0), (200, 0)])).expect("decodes");
        assert_eq!(picture.timeline.len(), 20);
    }

    #[test]
    fn tall_frames_scale_down_to_the_frame_height() {
        let frame = RgbaImage::from_pixel(256, 128, Rgba([1, 2, 3, 255]));
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(frame.as_raw(), 256, 128, image::ExtendedColorType::Rgba8)
            .unwrap();
        let picture = decode(&png).expect("decodes");
        assert_eq!((picture.width, picture.height), (128, MAX_FRAME_HEIGHT));
    }

    #[test]
    fn a_wide_preview_scales_to_the_preview_width() {
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(
                &[0; 960 * 540 * 4],
                960,
                540,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        let picture = preview(&png).unwrap();
        assert_eq!((picture.width(), picture.height()), (480, 270));
        assert!(preview(b"not an image").is_none());
    }

    #[test]
    fn a_png_is_one_frame_and_junk_or_oversize_images_fail() {
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[0, 255, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let picture = decode(&png).expect("decodes");
        assert_eq!((picture.frames, picture.width, picture.height), (1, 1, 1));

        assert!(decode(b"not an image").is_none());
        let mut large = Vec::new();
        image::codecs::png::PngEncoder::new(&mut large)
            .write_image(
                &vec![0; (MAX_SIDE as usize + 1) * 4],
                MAX_SIDE + 1,
                1,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        assert!(decode(&large).is_none());
    }

    #[test]
    fn the_cache_keeps_results_and_evicts_the_oldest_address() {
        let (images, _results) = ChatImages::new();
        assert!(images.store("https://a.test/x".into(), None).is_none());
        assert!(images.get("https://a.test/x").is_none());
        let picture = decode(&gif(&[(1, 50)])).unwrap();
        assert!(images
            .store("https://a.test/y".into(), Some(picture))
            .is_some());
        assert!(images.get("https://a.test/y").is_some());
        for index in 0..MAX_ENTRIES {
            images.store(format!("https://a.test/{index}"), None);
        }
        assert!(images.entries.borrow().len() <= MAX_ENTRIES);
        assert!(!images.entries.borrow().contains_key("https://a.test/y"));
    }
}
