//! Opt-in site icons for the research views (`research.site_icons`, off by default).
//!
//! Turned on, the Research panel asks [`Favicons::texture`] for the icon of each site it draws.
//! A site not seen before is queued; at the end of the frame one short-lived background thread
//! takes the queue ([`Favicons::end_frame`]) and, per site, reads the icon from the disk cache
//! or fetches `https://<site>/favicon.ico` ([`Fetch`]), decodes it, shrinks it to badge size and
//! hands it back; the next frame uploads it ([`Favicons::begin_frame`]). The thread wakes the UI
//! once, when its batch is done.
//!
//! * Only sites on screen are asked for, each once per run, never at idle and never on the UI
//!   thread. Only public DNS names are fetched ([`favicon::fetchable_host`]).
//! * At most [`favicon::MAX_ICON_BYTES`] per icon (a bigger answer counts as none), with
//!   [`favicon::FETCH_TIMEOUT`] for each phase of the request; no cookies, no credentials.
//! * The disk cache (`favicons/` in the data folder) keeps at most [`favicon::MAX_CACHED`]
//!   icons, the least recently used dropped first (reading an icon touches it). An empty file
//!   records a site without a usable icon; a site that could not be reached is tried again on
//!   the next run.
//! * PNG and ICO only (ICO entries in PNG or bitmap form). PNG is decoded with the `png` crate
//!   the UI already links; anything else (SVG, GIF, JPEG, HTML) keeps the letter badge.
//! * Windows only in 0.3 (WinHTTP, no new HTTP or TLS crates). Elsewhere there is no fetcher and
//!   the letter badges stay.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use crossbeam_channel::{Receiver, Sender, unbounded};
use glassbox_core::favicon::{self, Format, IcoImage, Rgba};

/// Most sites fetched by one background thread.
const BATCH: usize = 32;
/// Most sites remembered in memory (icons and the sites without one).
const MAX_SLOTS: usize = 256;
/// Largest decoded PNG, in bytes of decoder memory.
const PNG_LIMIT: usize = 1 << 20;

/// What fetching a site's icon gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fetched {
    /// The response body (at most [`favicon::MAX_ICON_BYTES`]).
    Icon(Vec<u8>),
    /// The site answered, without an icon GlassBox can use (not found, too big).
    NoIcon,
    /// No answer (network, timeout, server error): tried again on the next run.
    Unreachable,
}

/// Fetches `https://<host>/favicon.ico`. Tests use a fake one; nothing in tests touches the
/// network.
pub trait Fetch: Send + Sync {
    fn fetch(&self, host: &str) -> Fetched;
}

/// A site's icon, as far as this run knows.
enum Slot {
    /// Queued or being fetched.
    Pending,
    /// No icon: the letter badge stays.
    Missing,
    Ready(egui::TextureHandle),
}

/// What the background thread sends back.
enum Msg {
    Icon(String, Option<Rgba>),
    Done,
}

struct Inner {
    dir: PathBuf,
    fetcher: Option<Arc<dyn Fetch>>,
    slots: HashMap<String, Slot>,
    queue: Vec<String>,
    busy: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ctx: Option<egui::Context>,
}

/// The site icons of every view: one cache, shared (cloning is cheap).
#[derive(Clone)]
pub struct Favicons(Arc<Mutex<Inner>>);

impl Default for Favicons {
    fn default() -> Self {
        Favicons::new(PathBuf::new(), None)
    }
}

impl Favicons {
    /// Icons cached under `dir`, fetched with `fetcher` (none: nothing is ever fetched or read).
    pub fn new(dir: PathBuf, fetcher: Option<Arc<dyn Fetch>>) -> Favicons {
        let (tx, rx) = unbounded();
        Favicons(Arc::new(Mutex::new(Inner {
            dir,
            fetcher,
            slots: HashMap::new(),
            queue: Vec::new(),
            busy: false,
            tx,
            rx,
            ctx: None,
        })))
    }

    /// The fetcher of this platform: WinHTTP on Windows, none elsewhere (and none in tests).
    pub fn platform_fetcher() -> Option<Arc<dyn Fetch>> {
        #[cfg(all(windows, not(test)))]
        {
            Some(Arc::new(winhttp::WinHttp))
        }
        #[cfg(not(all(windows, not(test))))]
        {
            None
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The icon of `host` (a site's host, as [`glassbox_core::sites::site_host`] gives it), once
    /// loaded. A host not asked for before is queued for the end of the frame.
    pub fn texture(&self, host: &str) -> Option<egui::TextureId> {
        let mut inner = self.lock();
        inner.fetcher.as_ref()?;
        match inner.slots.get(host) {
            Some(Slot::Ready(t)) => return Some(t.id()),
            Some(_) => return None,
            None => {}
        }
        if !favicon::fetchable_host(host) || inner.slots.len() >= MAX_SLOTS {
            return None;
        }
        inner.slots.insert(host.to_owned(), Slot::Pending);
        inner.queue.push(host.to_owned());
        None
    }

    /// Takes in what the background thread loaded (call once a frame, before drawing).
    pub fn begin_frame(&self, ctx: &egui::Context) {
        let mut inner = self.lock();
        if inner.fetcher.is_none() {
            return;
        }
        if inner.ctx.is_none() {
            inner.ctx = Some(ctx.clone());
        }
        while let Ok(msg) = inner.rx.try_recv() {
            match msg {
                Msg::Icon(host, Some(img)) => {
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [img.w as usize, img.h as usize],
                        &img.px,
                    );
                    let tex = ctx.load_texture(
                        format!("favicon:{host}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    inner.slots.insert(host, Slot::Ready(tex));
                }
                Msg::Icon(host, None) => {
                    inner.slots.insert(host, Slot::Missing);
                }
                Msg::Done => inner.busy = false,
            }
        }
    }

    /// Starts a background thread for the sites queued this frame, unless one still runs (call
    /// once a frame, after drawing).
    pub fn end_frame(&self) {
        let mut inner = self.lock();
        if inner.busy || inner.queue.is_empty() {
            return;
        }
        let (Some(fetcher), Some(ctx)) = (inner.fetcher.clone(), inner.ctx.clone()) else {
            return;
        };
        let n = inner.queue.len().min(BATCH);
        let batch: Vec<String> = inner.queue.drain(..n).collect();
        let dir = inner.dir.clone();
        let tx = inner.tx.clone();
        let spawned = std::thread::Builder::new()
            .name("glassbox-favicons".into())
            .spawn({
                let batch = batch.clone();
                move || {
                    for host in batch {
                        let img = load_or_fetch(&dir, fetcher.as_ref(), &host);
                        let _ = tx.send(Msg::Icon(host, img));
                    }
                    evict(&dir, favicon::MAX_CACHED);
                    let _ = tx.send(Msg::Done);
                    ctx.request_repaint();
                }
            });
        match spawned {
            Ok(_) => inner.busy = true,
            Err(e) => {
                log::warn!("site icons: no thread: {e}");
                for host in batch {
                    inner.slots.insert(host, Slot::Missing);
                }
            }
        }
    }

    /// Test hook: no fetch running and none queued.
    #[cfg(test)]
    fn idle(&self) -> bool {
        let inner = self.lock();
        !inner.busy && inner.queue.is_empty()
    }
}

/// The icon of `host`: from the cache under `dir` (touching it), else fetched and cached.
fn load_or_fetch(dir: &Path, fetcher: &dyn Fetch, host: &str) -> Option<Rgba> {
    let path = dir.join(favicon::cache_name(host));
    if let Ok(meta) = std::fs::metadata(&path)
        && meta.len() <= favicon::MAX_ICON_BYTES as u64
        && let Ok(bytes) = std::fs::read(&path)
    {
        if let Ok(f) = std::fs::File::options().write(true).open(&path) {
            let _ = f.set_modified(SystemTime::now());
        }
        return decode(&bytes);
    }
    let (img, keep) = match fetcher.fetch(host) {
        Fetched::Icon(bytes) if bytes.len() <= favicon::MAX_ICON_BYTES => match decode(&bytes) {
            Some(img) => (Some(img), bytes),
            None => (None, Vec::new()),
        },
        Fetched::Icon(_) | Fetched::NoIcon => (None, Vec::new()),
        Fetched::Unreachable => return None,
    };
    if let Err(e) = std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&path, keep)) {
        log::debug!("site icons: not cached: {e}");
    }
    img
}

/// Deletes the least recently used icons under `dir` beyond `keep`.
fn evict(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let files: Vec<(PathBuf, SystemTime)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "ico"))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
        .collect();
    for path in favicon::lru_victims(&files, keep) {
        let _ = std::fs::remove_file(path);
    }
}

/// An icon file as a badge-sized image: PNG, or ICO with a PNG or bitmap entry.
pub fn decode(bytes: &[u8]) -> Option<Rgba> {
    let img = match favicon::sniff(bytes) {
        Format::Png => decode_png(bytes)?,
        Format::Ico => match favicon::ico_best(bytes)? {
            IcoImage::Png(data) => decode_png(data)?,
            IcoImage::Dib(data) => favicon::decode_dib(data)?,
        },
        Format::Other => return None,
    };
    Some(favicon::downscale(img, favicon::ICON_PX))
}

/// PNG data as RGBA (at most 256 pixels a side).
fn decode_png(bytes: &[u8]) -> Option<Rgba> {
    let mut dec = png::Decoder::new_with_limits(
        std::io::Cursor::new(bytes),
        png::Limits { bytes: PNG_LIMIT },
    );
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().ok()?;
    let (w, h) = reader.info().size();
    if w == 0 || h == 0 || w > 256 || h > 256 {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let data = buf.get(..info.buffer_size())?;
    let px: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    (px.len() == w as usize * h as usize * 4).then_some(Rgba { w, h, px })
}

/// `https://<host>/favicon.ico` through WinHTTP (part of Windows: no HTTP or TLS crate). Not
/// built into tests, which never touch the network.
#[cfg(all(windows, not(test)))]
mod winhttp {
    #![allow(unsafe_code)]

    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::time::Instant;

    use glassbox_core::favicon::{FETCH_TIMEOUT, MAX_ICON_BYTES};
    use windows_sys::Win32::Networking::WinHttp::{
        INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_DISABLE_AUTHENTICATION, WINHTTP_DISABLE_COOKIES,
        WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE,
        WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };

    use super::{Fetch, Fetched};

    /// The WinHTTP fetcher.
    pub struct WinHttp;

    impl Fetch for WinHttp {
        fn fetch(&self, host: &str) -> Fetched {
            get(host)
        }
    }

    /// A WinHTTP handle, closed on drop.
    struct Handle(*mut c_void);

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: a handle WinHTTP returned, closed once.
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn set_u32(h: &Handle, option: u32, value: u32) {
        // SAFETY: `h` is open; the buffer is a u32 that outlives the call.
        unsafe {
            WinHttpSetOption(h.0, option, (&raw const value).cast(), 4);
        }
    }

    fn get(host: &str) -> Fetched {
        let started = Instant::now();
        let ms = i32::try_from(FETCH_TIMEOUT.as_millis()).unwrap_or(3_000);
        let agent = wide("GlassBox");
        let host_w = wide(host);
        let verb = wide("GET");
        let path = wide("/favicon.ico");
        // SAFETY: every pointer passed is a NUL-terminated UTF-16 string or buffer that outlives
        // the call, or null where WinHTTP allows it; every handle is checked before use and
        // closed by `Handle` (request, then connection, then session).
        unsafe {
            let mut session = Handle(WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                null(),
                null(),
                0,
            ));
            if session.0.is_null() {
                session = Handle(WinHttpOpen(
                    agent.as_ptr(),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    null(),
                    null(),
                    0,
                ));
            }
            if session.0.is_null() {
                return Fetched::Unreachable;
            }
            WinHttpSetTimeouts(session.0, ms, ms, ms, ms);
            let connect = Handle(WinHttpConnect(
                session.0,
                host_w.as_ptr(),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            ));
            if connect.0.is_null() {
                return Fetched::Unreachable;
            }
            let req = Handle(WinHttpOpenRequest(
                connect.0,
                verb.as_ptr(),
                path.as_ptr(),
                null(),
                null(),
                null(),
                WINHTTP_FLAG_SECURE,
            ));
            if req.0.is_null() {
                return Fetched::Unreachable;
            }
            // No cookies, no credentials; a few redirects (never from https to http, WinHTTP's
            // default).
            set_u32(
                &req,
                WINHTTP_OPTION_DISABLE_FEATURE,
                WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION,
            );
            set_u32(&req, WINHTTP_OPTION_MAX_HTTP_AUTOMATIC_REDIRECTS, 3);
            if WinHttpSendRequest(req.0, null(), 0, null(), 0, 0, 0) == 0
                || WinHttpReceiveResponse(req.0, null_mut()) == 0
            {
                return Fetched::Unreachable;
            }
            let mut status: u32 = 0;
            let mut len: u32 = 4;
            if WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&raw mut status).cast(),
                &raw mut len,
                null_mut(),
            ) == 0
            {
                return Fetched::Unreachable;
            }
            match status {
                200 => {}
                400..=499 => return Fetched::NoIcon,
                _ => return Fetched::Unreachable,
            }
            let mut body = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let mut n: u32 = 0;
                if WinHttpReadData(req.0, buf.as_mut_ptr().cast(), 4096, &raw mut n) == 0 {
                    return Fetched::Unreachable;
                }
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&buf[..(n as usize).min(buf.len())]);
                if body.len() > MAX_ICON_BYTES {
                    return Fetched::NoIcon;
                }
                if started.elapsed() > 4 * FETCH_TIMEOUT {
                    return Fetched::Unreachable;
                }
            }
            Fetched::Icon(body)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use super::*;

    /// Answers from a table; counts the fetches.
    struct Fake {
        answers: HashMap<String, Fetched>,
        calls: AtomicUsize,
    }

    impl Fetch for Fake {
        fn fetch(&self, host: &str) -> Fetched {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.answers
                .get(host)
                .cloned()
                .unwrap_or(Fetched::Unreachable)
        }
    }

    fn png_bytes(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut wr = enc.write_header().expect("header");
            wr.write_image_data(&rgba.repeat((w * h) as usize))
                .expect("data");
        }
        out
    }

    fn fake(answers: &[(&str, Fetched)]) -> Arc<Fake> {
        Arc::new(Fake {
            answers: answers
                .iter()
                .map(|(h, f)| ((*h).to_owned(), f.clone()))
                .collect(),
            calls: AtomicUsize::new(0),
        })
    }

    /// Runs frames until the background work is done.
    fn settle(icons: &Favicons, ctx: &egui::Context) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            icons.begin_frame(ctx);
            icons.end_frame();
            if icons.idle() || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        icons.begin_frame(ctx);
    }

    #[test]
    fn icons_load_in_the_background_and_are_cached() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = egui::Context::default();
        let f = fake(&[
            (
                "docs.rs",
                Fetched::Icon(png_bytes(64, 64, [10, 20, 30, 255])),
            ),
            ("plain.org", Fetched::NoIcon),
            ("html.org", Fetched::Icon(b"<!doctype html>".to_vec())),
            (
                "big.org",
                Fetched::Icon(vec![0; favicon::MAX_ICON_BYTES + 1]),
            ),
        ]);
        let icons = Favicons::new(dir.path().to_path_buf(), Some(f.clone()));
        icons.begin_frame(&ctx);
        for host in ["docs.rs", "plain.org", "html.org", "big.org", "down.org"] {
            assert_eq!(icons.texture(host), None, "{host}: not yet");
        }
        // Never asked: local names, IP addresses.
        for host in ["localhost", "127.0.0.1", "printer.local"] {
            assert_eq!(icons.texture(host), None);
        }
        // Asked again in the same frame: queued once.
        assert_eq!(icons.texture("docs.rs"), None);
        settle(&icons, &ctx);
        assert_eq!(f.calls.load(Ordering::SeqCst), 5);
        assert!(icons.texture("docs.rs").is_some(), "loaded");
        for host in ["plain.org", "html.org", "big.org", "down.org"] {
            assert_eq!(icons.texture(host), None, "{host}: letter badge");
        }
        // Asked once per run.
        settle(&icons, &ctx);
        assert_eq!(f.calls.load(Ordering::SeqCst), 5);
        // On disk: the icon, and empty files for the sites without one; nothing for the site
        // that did not answer.
        let len = |name: &str| std::fs::metadata(dir.path().join(name)).map(|m| m.len());
        assert!(len("docs.rs.ico").is_ok_and(|n| n > 0));
        assert_eq!(len("plain.org.ico").ok(), Some(0));
        assert_eq!(len("html.org.ico").ok(), Some(0));
        assert_eq!(len("big.org.ico").ok(), Some(0));
        assert!(len("down.org.ico").is_err());

        // The next run reads the cache: only the unreachable site is fetched again.
        let again = fake(&[]);
        let icons = Favicons::new(dir.path().to_path_buf(), Some(again.clone()));
        icons.begin_frame(&ctx);
        for host in ["docs.rs", "plain.org", "down.org"] {
            let _ = icons.texture(host);
        }
        settle(&icons, &ctx);
        assert!(icons.texture("docs.rs").is_some(), "from the cache");
        assert_eq!(again.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn without_a_fetcher_nothing_happens() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("docs.rs.ico"),
            png_bytes(16, 16, [1, 2, 3, 255]),
        )
        .expect("write");
        let ctx = egui::Context::default();
        let icons = Favicons::new(dir.path().to_path_buf(), None);
        icons.begin_frame(&ctx);
        assert_eq!(icons.texture("docs.rs"), None);
        icons.end_frame();
        assert!(icons.idle());
        assert!(Favicons::platform_fetcher().is_none(), "tests never fetch");
    }

    #[test]
    fn the_cache_keeps_the_most_recently_used() {
        let dir = tempfile::tempdir().expect("tempdir");
        let t0 = SystemTime::now() - Duration::from_secs(3_600);
        for (i, name) in ["a.org.ico", "b.org.ico", "c.org.ico", "d.org.ico"]
            .iter()
            .enumerate()
        {
            let p = dir.path().join(name);
            std::fs::write(&p, b"x").expect("write");
            let f = std::fs::File::options().write(true).open(&p).expect("open");
            f.set_modified(t0 + Duration::from_secs(60 * i as u64))
                .expect("mtime");
        }
        std::fs::write(dir.path().join("notes.txt"), b"not an icon").expect("write");
        // Reading "a" touches it: it becomes the most recent.
        let _ = load_or_fetch(dir.path(), &*fake(&[]), "a.org");
        evict(dir.path(), 2);
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .expect("dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["a.org.ico", "d.org.ico", "notes.txt"]);
    }

    #[test]
    fn png_and_ico_decode_to_badge_size() {
        let img = decode(&png_bytes(48, 48, [200, 0, 0, 255])).expect("png");
        assert_eq!((img.w, img.h), (32, 32));
        assert_eq!(&img.px[..4], &[200, 0, 0, 255]);
        // An ICO with a PNG entry.
        let png = png_bytes(16, 16, [0, 0, 200, 128]);
        let mut ico = vec![0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0];
        ico.extend_from_slice(&u32::try_from(png.len()).expect("len").to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        ico.extend_from_slice(&png);
        let img = decode(&ico).expect("ico");
        assert_eq!((img.w, img.h), (16, 16));
        assert_eq!(&img.px[..4], &[0, 0, 200, 128]);
        // Not images.
        assert_eq!(decode(b"<svg/>"), None);
        assert_eq!(decode(b"\x89PNG\r\n\x1a\nbroken"), None);
        // Too large a PNG.
        assert_eq!(decode(&png_bytes(300, 4, [0; 4])), None);
    }
}
