//! Opt-in site icons for the research views (`research.site_icons`, off by default).
//!
//! Turned on, the Research panel asks [`Favicons::texture`] for the icon of each site it draws.
//! A site not seen before is queued; at the end of the frame one short-lived background thread
//! takes the queue ([`Favicons::end_frame`]) and, per site, reads the icon from the disk cache
//! or fetches `https://<site>/favicon.ico` ([`Fetch`]), decodes it, shrinks it to badge size and
//! hands it back; the next frame uploads it ([`Favicons::begin_frame`]). The thread wakes the UI
//! once, when its batch is done.
//!
//! * Only sites the agent opened are asked for (a page it read or visited, not a search result
//!   it only listed: the research views ask for no other), and only those on screen, each once
//!   per run, never at idle and never on the UI thread. Only public DNS names are fetched
//!   ([`favicon::fetchable_host`]), also after a redirect ([`favicon::redirect_target`];
//!   WinHTTP's own redirects are off), and only when every address the name resolves to is
//!   public ([`favicon::public_addresses`], checked before each request; a DNS answer that
//!   changes between that check and WinHTTP's own lookup is not caught).
//! * Turning the setting off drops the queue and stops the running batch after the site it is
//!   on; nothing more is fetched until it is turned on again.
//! * At most [`favicon::MAX_ICON_BYTES`] per icon (a bigger answer counts as none) and about
//!   [`favicon::FETCH_TIMEOUT`] per site, redirects included; no cookies, no credentials.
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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use crossbeam_channel::{Receiver, Sender, unbounded};
use glassbox_core::favicon::{self, Format, IcoImage, Rgba};

/// Most sites fetched by one background thread (small, so sites shown later wait little).
const BATCH: usize = 8;
/// Most sites remembered in memory (icons and the sites without one).
const MAX_SLOTS: usize = 256;
/// Largest decoded PNG, in bytes of decoder memory.
const PNG_LIMIT: usize = 1 << 20;

/// What fetching a site's icon gave.
// Only the WinHTTP fetcher (Windows) and the tests build one; elsewhere there is no fetcher yet,
// and `load_or_fetch` still reads the type.
#[cfg_attr(
    all(not(windows), not(test)),
    expect(
        dead_code,
        reason = "built only by the Windows fetcher and the tests; other platforms have no fetcher yet"
    )
)]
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
    /// `research.site_icons`, as the last [`Favicons::begin_frame`] saw it.
    enabled: bool,
    /// Set to stop the running batch (the setting was turned off).
    cancel: Arc<AtomicBool>,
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
            enabled: false,
            cancel: Arc::new(AtomicBool::new(false)),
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
        if !inner.enabled {
            return None;
        }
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

    /// The icon of `host` if this run already loaded it, without asking for it: for sites the
    /// agent did not open (a search result it only listed), which never cause a request.
    pub fn loaded(&self, host: &str) -> Option<egui::TextureId> {
        let inner = self.lock();
        if !inner.enabled {
            return None;
        }
        match inner.slots.get(host) {
            Some(Slot::Ready(t)) => Some(t.id()),
            _ => None,
        }
    }

    /// Test hook: the sites asked for so far this run (queued, loaded or without an icon).
    #[cfg(test)]
    pub fn asked(&self) -> Vec<String> {
        let mut hosts: Vec<String> = self.lock().slots.keys().cloned().collect();
        hosts.sort();
        hosts
    }

    /// Takes in what the background thread loaded (call once a frame, before drawing).
    /// `enabled` is `research.site_icons`: turned off, the queue is dropped and the running
    /// batch stops after the site it is on.
    pub fn begin_frame(&self, ctx: &egui::Context, enabled: bool) {
        let mut inner = self.lock();
        if inner.fetcher.is_none() {
            return;
        }
        if inner.ctx.is_none() {
            inner.ctx = Some(ctx.clone());
        }
        if inner.enabled && !enabled {
            inner.cancel.store(true, Ordering::Release);
            inner.queue.clear();
            // Sites not loaded yet are asked for again if the setting comes back on.
            inner.slots.retain(|_, s| !matches!(s, Slot::Pending));
        }
        inner.enabled = enabled;
        while let Ok(msg) = inner.rx.try_recv() {
            match msg {
                Msg::Icon(host, Some(img)) if inner.enabled => {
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
                Msg::Icon(host, None) if inner.enabled => {
                    inner.slots.insert(host, Slot::Missing);
                }
                Msg::Icon(..) => {}
                Msg::Done => inner.busy = false,
            }
        }
    }

    /// Starts a background thread for the sites queued this frame, unless one still runs (call
    /// once a frame, after drawing).
    pub fn end_frame(&self) {
        let mut inner = self.lock();
        if !inner.enabled || inner.busy || inner.queue.is_empty() {
            return;
        }
        let (Some(fetcher), Some(ctx)) = (inner.fetcher.clone(), inner.ctx.clone()) else {
            return;
        };
        let n = inner.queue.len().min(BATCH);
        let batch: Vec<String> = inner.queue.drain(..n).collect();
        let dir = inner.dir.clone();
        let tx = inner.tx.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        inner.cancel = cancel.clone();
        let spawned = std::thread::Builder::new()
            .name("glassbox-favicons".into())
            .spawn({
                let batch = batch.clone();
                move || {
                    for host in batch {
                        if cancel.load(Ordering::Acquire) {
                            break;
                        }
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
    use std::time::{Duration, Instant};

    use glassbox_core::favicon::{
        FETCH_TIMEOUT, MAX_ICON_BYTES, MAX_REDIRECTS, public_addresses, redirect_target,
    };
    use windows_sys::Win32::Networking::WinHttp::{
        INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_DISABLE_AUTHENTICATION, WINHTTP_DISABLE_COOKIES,
        WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE,
        WINHTTP_OPTION_RECEIVE_TIMEOUT, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION,
        WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };

    use super::{Fetch, Fetched};

    /// The WinHTTP fetcher.
    pub struct WinHttp;

    impl Fetch for WinHttp {
        fn fetch(&self, host: &str) -> Fetched {
            let deadline = Instant::now() + FETCH_TIMEOUT;
            let mut host = host.to_owned();
            let mut path = "/favicon.ico".to_owned();
            for _ in 0..=MAX_REDIRECTS {
                match get(&host, &path, deadline) {
                    Answer::Done(f) => return f,
                    // Followed by hand, so every hop is checked like the first host.
                    Answer::Redirect(loc) => match redirect_target(&host, &loc) {
                        Some((h, p)) => (host, path) = (h, p),
                        None => return Fetched::NoIcon,
                    },
                }
            }
            Fetched::NoIcon
        }
    }

    /// What one request gave.
    enum Answer {
        Done(Fetched),
        /// A 3xx answer and its `Location`.
        Redirect(String),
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

    /// Milliseconds left before `deadline` (`None` once it has passed).
    fn left_ms(deadline: Instant) -> Option<u32> {
        let left = deadline.saturating_duration_since(Instant::now());
        (left >= Duration::from_millis(1))
            .then(|| u32::try_from(left.as_millis()).unwrap_or(u32::MAX))
    }

    /// `Location` of an answer.
    ///
    /// SAFETY: `req` is an open request whose response was received.
    unsafe fn location(req: &Handle) -> Option<String> {
        let mut buf = [0u16; 1024];
        let mut len = u32::try_from(std::mem::size_of_val(&buf)).unwrap_or(0);
        // SAFETY: as the caller promises; the buffer and its length outlive the call.
        let ok = unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_LOCATION,
                null(),
                buf.as_mut_ptr().cast(),
                &raw mut len,
                null_mut(),
            )
        };
        let chars = (len as usize / 2).min(buf.len());
        (ok != 0).then(|| String::from_utf16_lossy(&buf[..chars]))
    }

    /// Where `host` leads: `Some(true)` when it resolves, and only to public addresses
    /// ([`public_addresses`]); `Some(false)` when any of its addresses is loopback, private,
    /// link-local and so on; `None` when it does not resolve.
    fn resolves_public(host: &str) -> Option<bool> {
        use std::net::ToSocketAddrs;
        let addrs = (host, 443).to_socket_addrs().ok()?;
        Some(public_addresses(addrs.map(|a| a.ip())))
    }

    /// One `GET https://<host><path>`, all of it before `deadline`: resolving, connecting and
    /// sending share what is left, each with a third of it; waiting for and reading the answer
    /// get what is left after that.
    ///
    /// The host is resolved first and refused when any of its addresses is not public, so a
    /// public-looking name (or a redirect to one) that points into the local network is never
    /// contacted. WinHTTP resolves the name again to connect: a DNS answer that changes in
    /// between (DNS rebinding) is not caught.
    fn get(host: &str, path: &str, deadline: Instant) -> Answer {
        use Answer::Done;
        match resolves_public(host) {
            Some(true) => {}
            Some(false) => {
                log::debug!("site icons: {host} resolves to a local address; not asked");
                return Done(Fetched::NoIcon);
            }
            None => return Done(Fetched::Unreachable),
        }
        let Some(ms) = left_ms(deadline) else {
            return Done(Fetched::Unreachable);
        };
        let phase = i32::try_from((ms / 3).max(1)).unwrap_or(i32::MAX);
        let agent = wide("GlassBox");
        let host_w = wide(host);
        let verb = wide("GET");
        let path_w = wide(path);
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
                return Done(Fetched::Unreachable);
            }
            let connect = Handle(WinHttpConnect(
                session.0,
                host_w.as_ptr(),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            ));
            if connect.0.is_null() {
                return Done(Fetched::Unreachable);
            }
            let req = Handle(WinHttpOpenRequest(
                connect.0,
                verb.as_ptr(),
                path_w.as_ptr(),
                null(),
                null(),
                null(),
                WINHTTP_FLAG_SECURE,
            ));
            if req.0.is_null() {
                return Done(Fetched::Unreachable);
            }
            WinHttpSetTimeouts(req.0, phase, phase, phase, phase);
            // No cookies, no credentials, no redirects of WinHTTP's own (they are followed by
            // hand, checking where they lead).
            set_u32(
                &req,
                WINHTTP_OPTION_DISABLE_FEATURE,
                WINHTTP_DISABLE_COOKIES
                    | WINHTTP_DISABLE_AUTHENTICATION
                    | WINHTTP_DISABLE_REDIRECTS,
            );
            if WinHttpSendRequest(req.0, null(), 0, null(), 0, 0, 0) == 0 {
                return Done(Fetched::Unreachable);
            }
            let Some(ms) = left_ms(deadline) else {
                return Done(Fetched::Unreachable);
            };
            set_u32(&req, WINHTTP_OPTION_RECEIVE_TIMEOUT, ms);
            if WinHttpReceiveResponse(req.0, null_mut()) == 0 {
                return Done(Fetched::Unreachable);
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
                return Done(Fetched::Unreachable);
            }
            match status {
                200 => {}
                301 | 302 | 303 | 307 | 308 => {
                    return match location(&req) {
                        Some(loc) => Answer::Redirect(loc),
                        None => Done(Fetched::NoIcon),
                    };
                }
                400..=499 => return Done(Fetched::NoIcon),
                _ => return Done(Fetched::Unreachable),
            }
            let mut body = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let Some(ms) = left_ms(deadline) else {
                    return Done(Fetched::Unreachable);
                };
                set_u32(&req, WINHTTP_OPTION_RECEIVE_TIMEOUT, ms);
                let mut n: u32 = 0;
                if WinHttpReadData(req.0, buf.as_mut_ptr().cast(), 4096, &raw mut n) == 0 {
                    return Done(Fetched::Unreachable);
                }
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&buf[..(n as usize).min(buf.len())]);
                if body.len() > MAX_ICON_BYTES {
                    return Done(Fetched::NoIcon);
                }
            }
            Done(Fetched::Icon(body))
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
            icons.begin_frame(ctx, true);
            icons.end_frame();
            if icons.idle() || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        icons.begin_frame(ctx, true);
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
        icons.begin_frame(&ctx, true);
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
        // `loaded` shows what is there and asks for nothing.
        assert_eq!(icons.loaded("docs.rs"), icons.texture("docs.rs"));
        assert_eq!(icons.loaded("never-opened.org"), None);
        assert!(!icons.asked().contains(&"never-opened.org".to_owned()));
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
        icons.begin_frame(&ctx, true);
        for host in ["docs.rs", "plain.org", "down.org"] {
            let _ = icons.texture(host);
        }
        settle(&icons, &ctx);
        assert!(icons.texture("docs.rs").is_some(), "from the cache");
        assert_eq!(again.calls.load(Ordering::SeqCst), 1);
    }

    /// Blocks in each fetch until released; counts the fetches.
    struct Gated {
        started: Sender<()>,
        release: Receiver<()>,
        calls: AtomicUsize,
    }

    impl Fetch for Gated {
        fn fetch(&self, _host: &str) -> Fetched {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let _ = self.started.send(());
            let _ = self.release.recv_timeout(Duration::from_secs(5));
            Fetched::NoIcon
        }
    }

    #[test]
    fn turning_icons_off_stops_fetching() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = egui::Context::default();
        let (started_tx, started) = unbounded();
        let (release, release_rx) = unbounded();
        let f = Arc::new(Gated {
            started: started_tx,
            release: release_rx,
            calls: AtomicUsize::new(0),
        });
        let icons = Favicons::new(dir.path().to_path_buf(), Some(f.clone()));
        // Off: nothing is even queued.
        icons.begin_frame(&ctx, false);
        assert_eq!(icons.texture("docs.rs"), None);
        icons.end_frame();
        assert!(icons.idle());
        // On, with more sites than one batch: the first batch starts, the rest wait.
        icons.begin_frame(&ctx, true);
        let hosts: Vec<String> = (0..BATCH + 3).map(|i| format!("site{i}.org")).collect();
        for h in &hosts {
            assert_eq!(icons.texture(h), None);
        }
        icons.end_frame();
        started
            .recv_timeout(Duration::from_secs(5))
            .expect("first fetch");
        // Turned off mid-batch: the queue is dropped and the batch stops after this site.
        icons.begin_frame(&ctx, false);
        assert_eq!(icons.texture("other.org"), None);
        for _ in 0..hosts.len() {
            let _ = release.send(());
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !icons.idle() && Instant::now() < deadline {
            icons.begin_frame(&ctx, false);
            icons.end_frame();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(icons.idle());
        assert_eq!(
            f.calls.load(Ordering::SeqCst),
            1,
            "no site fetched after turning off"
        );
        // Back on: the sites not loaded are asked for again.
        icons.begin_frame(&ctx, true);
        assert_eq!(icons.texture(&hosts[1]), None);
        icons.end_frame();
        started
            .recv_timeout(Duration::from_secs(5))
            .expect("fetched again");
        let _ = release.send(());
        settle(&icons, &ctx);
        assert_eq!(f.calls.load(Ordering::SeqCst), 2);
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
        icons.begin_frame(&ctx, true);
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
