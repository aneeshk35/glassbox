//! Site icons (favicons) for the research views: the pure parts.
//!
//! Fetching icons is opt-in (`research.site_icons` in `config.toml`, off by default), because it
//! means GlassBox contacts the sites the research touched. The app fetches
//! `https://<host>/favicon.ico` for the sites it shows and keeps them on disk; this module holds
//! what does not touch the network or the screen:
//!
//! * which hosts may be asked ([`fetchable_host`]: public DNS names only, never an IP address,
//!   `localhost` or a local name), also after a redirect ([`redirect_target`]);
//! * the bounds ([`MAX_ICON_BYTES`], [`MAX_CACHED`], [`FETCH_TIMEOUT`], [`ICON_PX`]);
//! * the cache's file names ([`cache_name`]) and its eviction ([`lru_victims`]: oldest
//!   modification time first; reading an icon touches it);
//! * reading an `.ico` file ([`ico_best`]: its PNG entry, or its bitmap entry decoded by
//!   [`decode_dib`]) and shrinking an image to badge size ([`downscale`]). PNG data is decoded by
//!   the app, with the `png` crate the UI already links.

use std::time::{Duration, SystemTime};

/// Largest icon fetched (a bigger answer is dropped).
pub const MAX_ICON_BYTES: usize = 16 * 1024;
/// Most icons kept on disk.
pub const MAX_CACHED: usize = 200;
/// Longest one site's fetch may take, redirects included.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(3);
/// Most redirects followed for one icon (each target checked by [`redirect_target`]).
pub const MAX_REDIRECTS: usize = 3;
/// Icons are shrunk to at most this many pixels a side.
pub const ICON_PX: u32 = 32;
/// Largest image side read from an icon file.
const MAX_SIDE: u32 = 256;

/// Whether GlassBox may ask `host` for its icon: a lowercase DNS name of at least two labels
/// (letters, digits and inner hyphens, at most 63 characters each), not an IP address and not a
/// local name (`localhost`, `.local`, `.internal`, `.lan`, `.home.arpa`, `.test`, `.example`,
/// `.invalid`).
pub fn fetchable_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || !host.contains('.') {
        return false;
    }
    let labels_ok = host.split('.').all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    let tld = host.rsplit('.').next().unwrap_or("");
    let numeric = tld.bytes().all(|b| b.is_ascii_digit());
    const LOCAL: [&str; 9] = [
        "localhost",
        "local",
        "internal",
        "lan",
        "home",
        "test",
        "example",
        "invalid",
        "arpa",
    ];
    labels_ok && !numeric && !LOCAL.contains(&tld)
}

/// Where a redirect from `https://<host>/...` to `location` (a `Location` header) leads, as a
/// host and a path, when GlassBox may follow it: `https` only (never down to `http`, never another
/// port, never user info), and only to a [`fetchable_host`]. A path alone keeps `host`.
pub fn redirect_target(host: &str, location: &str) -> Option<(String, String)> {
    let loc = location.trim();
    let loc = loc.split('#').next().unwrap_or("");
    if loc.is_empty() || loc.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (to_host, path) =
        if let Some(rest) = strip_prefix_ci(loc, "https://").or_else(|| loc.strip_prefix("//")) {
            let end = rest.find(['/', '?']).unwrap_or(rest.len());
            let (authority, path) = rest.split_at(end);
            let authority = authority.to_ascii_lowercase();
            let authority = authority.strip_suffix(":443").unwrap_or(&authority);
            if authority.contains(['@', ':', '[']) {
                return None;
            }
            let authority = authority.strip_suffix('.').unwrap_or(authority);
            (authority.to_owned(), path.to_owned())
        } else if loc.contains("://") || loc.starts_with('\\') {
            return None;
        } else if loc.starts_with('/') {
            (host.to_owned(), loc.to_owned())
        } else {
            (host.to_owned(), format!("/{loc}"))
        };
    let path = if path.is_empty() || path.starts_with('?') {
        format!("/{path}")
    } else {
        path
    };
    fetchable_host(&to_host).then_some((to_host, path))
}

/// `s` without a leading `prefix`, compared without case.
fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

/// The cache file of `host`'s icon (only for a [`fetchable_host`], whose characters are safe in
/// a file name). An empty file records that the site has no icon GlassBox can use.
pub fn cache_name(host: &str) -> String {
    format!("{host}.ico")
}

/// The entries to delete so that at most `keep` remain: the least recently used (oldest
/// modification time) first. Ties go by name, so the choice does not depend on listing order.
pub fn lru_victims<T: Ord + Clone>(entries: &[(T, SystemTime)], keep: usize) -> Vec<T> {
    if entries.len() <= keep {
        return Vec::new();
    }
    let mut sorted: Vec<&(T, SystemTime)> = entries.iter().collect();
    sorted.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    sorted
        .iter()
        .take(entries.len() - keep)
        .map(|(t, _)| t.clone())
        .collect()
}

/// What kind of image some bytes are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Ico,
    /// Anything else (HTML, SVG, GIF, JPEG…): not used.
    Other,
}

/// Tells PNG and ICO data apart by their first bytes.
pub fn sniff(bytes: &[u8]) -> Format {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Format::Png
    } else if bytes.len() >= 6 && bytes[..4] == [0, 0, 1, 0] && bytes[4..6] != [0, 0] {
        Format::Ico
    } else {
        Format::Other
    }
}

/// An image, 8-bit RGBA, unmultiplied, rows top to bottom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

/// The image of an `.ico` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IcoImage<'a> {
    /// PNG data (decoded by the caller).
    Png(&'a [u8]),
    /// A device-independent bitmap ([`decode_dib`]).
    Dib(&'a [u8]),
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The best entry of an `.ico` file for a badge: the smallest at least [`ICON_PX`] wide, else
/// the largest; deeper colour breaks ties. `None` for a file that is not a readable icon.
pub fn ico_best(bytes: &[u8]) -> Option<IcoImage<'_>> {
    if sniff(bytes) != Format::Ico {
        return None;
    }
    let count = usize::from(u16_at(bytes, 4)?).min(64);
    // (big enough, size rank, bits a pixel) and the entry's data.
    type Ranked<'a> = ((bool, i64, u16), &'a [u8]);
    let mut best: Option<Ranked<'_>> = None;
    for i in 0..count {
        let e = 6 + i * 16;
        let w = match bytes.get(e)? {
            0 => 256,
            n => u32::from(*n),
        };
        let bpp = u16_at(bytes, e + 6)?;
        let size = usize::try_from(u32_at(bytes, e + 8)?).ok()?;
        let offset = usize::try_from(u32_at(bytes, e + 12)?).ok()?;
        let Some(data) = bytes.get(offset..offset.checked_add(size)?) else {
            continue;
        };
        // Smaller is better among those big enough; among those too small, bigger is better.
        let big = w >= ICON_PX;
        let size_rank = if big { -i64::from(w) } else { i64::from(w) };
        let rank = (big, size_rank, bpp);
        if best.as_ref().is_none_or(|(r, _)| rank > *r) {
            best = Some((rank, data));
        }
    }
    let (_, data) = best?;
    Some(if sniff(data) == Format::Png {
        IcoImage::Png(data)
    } else {
        IcoImage::Dib(data)
    })
}

/// Decodes an `.ico` bitmap entry: a `BITMAPINFOHEADER`, a palette (1, 4 and 8 bits a pixel),
/// the pixels bottom row first (1, 4, 8, 24 or 32 bits, uncompressed), then the 1-bit
/// transparency mask. 32-bit pixels carry their own alpha (the mask is used when every alpha is
/// zero). `None` for anything else, or for a side over 256 pixels.
pub fn decode_dib(data: &[u8]) -> Option<Rgba> {
    let header = usize::try_from(u32_at(data, 0)?).ok()?;
    if !(40..=124).contains(&header) {
        return None;
    }
    let w = u32::try_from(i32::from_le_bytes(data.get(4..8)?.try_into().ok()?)).ok()?;
    let h2 = i32::from_le_bytes(data.get(8..12)?.try_into().ok()?);
    // The height counts the pixels and the mask; a negative one (top-down) is not used in icons.
    let h = u32::try_from(h2).ok()? / 2;
    let bpp = u16_at(data, 14)?;
    let compression = u32_at(data, 16)?;
    if w == 0
        || h == 0
        || w > MAX_SIDE
        || h > MAX_SIDE
        || !(compression == 0 || (compression == 3 && bpp == 32))
    {
        return None;
    }
    let colors = match bpp {
        1 | 4 | 8 => {
            let used = usize::try_from(u32_at(data, 32)?).ok()?;
            let n = if used == 0 {
                1 << bpp
            } else {
                used.min(1 << bpp)
            };
            Some(data.get(header..header + n * 4)?)
        }
        24 | 32 => None,
        _ => return None,
    };
    let pix_at = header + colors.map_or(0, <[u8]>::len);
    let (wu, hu) = (w as usize, h as usize);
    let row = (wu * usize::from(bpp)).div_ceil(32) * 4;
    let mask_row = wu.div_ceil(32) * 4;
    let pixels = data.get(pix_at..pix_at + row * hu)?;
    let mask = data.get(pix_at + row * hu..pix_at + row * hu + mask_row * hu);
    let mut px = vec![0u8; wu * hu * 4];
    let mut any_alpha = false;
    for y in 0..hu {
        let src = &pixels[(hu - 1 - y) * row..][..row];
        for x in 0..wu {
            let (r, g, b, a) = match bpp {
                32 => {
                    let p = &src[x * 4..x * 4 + 4];
                    (p[2], p[1], p[0], p[3])
                }
                24 => {
                    let p = &src[x * 3..x * 3 + 3];
                    (p[2], p[1], p[0], 255)
                }
                _ => {
                    let bits = usize::from(bpp);
                    let bit = x * bits;
                    let byte = src[bit / 8];
                    let shift = 8 - bits - bit % 8;
                    let idx = usize::from(byte >> shift) & ((1usize << bits) - 1);
                    let pal = colors.unwrap_or(&[]);
                    match pal.get(idx * 4..idx * 4 + 3) {
                        Some(c) => (c[2], c[1], c[0], 255),
                        None => (0, 0, 0, 255),
                    }
                }
            };
            any_alpha |= bpp == 32 && a != 0;
            let o = (y * wu + x) * 4;
            px[o..o + 4].copy_from_slice(&[r, g, b, a]);
        }
    }
    // The mask: a set bit is transparent (for 32-bit pixels only when they carry no alpha).
    if let Some(mask) = mask.filter(|_| bpp != 32 || !any_alpha) {
        for y in 0..hu {
            let src = &mask[(hu - 1 - y) * mask_row..][..mask_row];
            for x in 0..wu {
                let set = src[x / 8] >> (7 - x % 8) & 1 == 1;
                px[(y * wu + x) * 4 + 3] = if set { 0 } else { 255 };
            }
        }
    } else if bpp == 32 && !any_alpha {
        for a in px.iter_mut().skip(3).step_by(4) {
            *a = 255;
        }
    }
    Some(Rgba { w, h, px })
}

/// Shrinks `img` so that neither side exceeds `max` (box filter, alpha-weighted so transparent
/// pixels do not darken the edges). Smaller images are returned as they are.
pub fn downscale(img: Rgba, max: u32) -> Rgba {
    if (img.w <= max && img.h <= max) || max == 0 {
        return img;
    }
    let scale = f64::from(img.w.max(img.h)) / f64::from(max);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (nw, nh) = (
        ((f64::from(img.w) / scale).round() as u32).clamp(1, max),
        ((f64::from(img.h) / scale).round() as u32).clamp(1, max),
    );
    let (w, h) = (img.w as usize, img.h as usize);
    let mut px = Vec::with_capacity(nw as usize * nh as usize * 4);
    for ny in 0..nh as usize {
        let y0 = ny * h / nh as usize;
        let y1 = ((ny + 1) * h / nh as usize).max(y0 + 1);
        for nx in 0..nw as usize {
            let x0 = nx * w / nw as usize;
            let x1 = ((nx + 1) * w / nw as usize).max(x0 + 1);
            let (mut r, mut g, mut b, mut a, mut n) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = &img.px[(y * w + x) * 4..][..4];
                    let pa = u64::from(p[3]);
                    r += u64::from(p[0]) * pa;
                    g += u64::from(p[1]) * pa;
                    b += u64::from(p[2]) * pa;
                    a += pa;
                    n += 1;
                }
            }
            #[allow(clippy::cast_possible_truncation)]
            let out = match (r.checked_div(a), g.checked_div(a), b.checked_div(a)) {
                (Some(r), Some(g), Some(b)) => [r as u8, g as u8, b as u8, (a / n.max(1)) as u8],
                _ => [0, 0, 0, 0],
            };
            px.extend_from_slice(&out);
        }
    }
    Rgba { w: nw, h: nh, px }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A 32-bit `.ico` bitmap entry of `w`×`w` filled with `bgra`, with an all-clear mask.
    pub(crate) fn dib32(w: u32, bgra: [u8; 4]) -> Vec<u8> {
        let mut d = Vec::new();
        d.extend_from_slice(&40u32.to_le_bytes());
        d.extend_from_slice(&(w as i32).to_le_bytes());
        d.extend_from_slice(&(2 * w as i32).to_le_bytes());
        d.extend_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&32u16.to_le_bytes());
        d.extend_from_slice(&[0; 24]);
        for _ in 0..w * w {
            d.extend_from_slice(&bgra);
        }
        d.extend(std::iter::repeat_n(
            0u8,
            (w as usize).div_ceil(32) * 4 * w as usize,
        ));
        d
    }

    /// An `.ico` file of the given entries (width, bpp, data).
    pub(crate) fn ico(entries: &[(u8, u16, &[u8])]) -> Vec<u8> {
        let mut f = vec![0, 0, 1, 0];
        f.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        let mut offset = 6 + 16 * entries.len();
        for (w, bpp, data) in entries {
            f.extend_from_slice(&[*w, *w, 0, 0]);
            f.extend_from_slice(&1u16.to_le_bytes());
            f.extend_from_slice(&bpp.to_le_bytes());
            f.extend_from_slice(&(data.len() as u32).to_le_bytes());
            f.extend_from_slice(&(offset as u32).to_le_bytes());
            offset += data.len();
        }
        for (_, _, data) in entries {
            f.extend_from_slice(data);
        }
        f
    }

    #[test]
    fn only_public_names_are_fetched() {
        for ok in [
            "docs.rs",
            "github.com",
            "developer.mozilla.org",
            "a-b.co.uk",
            "xn--bcher-kva.de",
        ] {
            assert!(fetchable_host(ok), "{ok}");
        }
        for bad in [
            "",
            "localhost",
            "intranet",
            "127.0.0.1",
            "10.0.0.8",
            "[::1]",
            "printer.local",
            "box.lan",
            "svc.internal",
            "site.test",
            "docs.example",
            "a..b.com",
            "-a.com",
            "a-.com",
            "Docs.rs",
            "evil.com/../x",
            "evil.com:8080",
            "user@evil.com",
            "a b.com",
            "1.home.arpa",
        ] {
            assert!(!fetchable_host(bad), "{bad}");
        }
        assert_eq!(cache_name("docs.rs"), "docs.rs.ico");
    }

    #[test]
    fn redirects_only_lead_to_public_https_names() {
        let to = |loc: &str| redirect_target("example.org", loc);
        let ok = |h: &str, p: &str| Some((h.to_owned(), p.to_owned()));
        assert_eq!(
            to("https://www.example.org/favicon.ico"),
            ok("www.example.org", "/favicon.ico")
        );
        assert_eq!(to("HTTPS://CDN.Example.org"), ok("cdn.example.org", "/"));
        assert_eq!(
            to("https://cdn.example.org:443/i.ico?v=2#x"),
            ok("cdn.example.org", "/i.ico?v=2")
        );
        assert_eq!(
            to("https://cdn.example.org?v=2"),
            ok("cdn.example.org", "/?v=2")
        );
        assert_eq!(
            to("//static.example.org/f.ico"),
            ok("static.example.org", "/f.ico")
        );
        assert_eq!(
            to("/static/favicon.png"),
            ok("example.org", "/static/favicon.png")
        );
        assert_eq!(to("favicon.png"), ok("example.org", "/favicon.png"));
        for bad in [
            "http://example.org/favicon.ico",
            "https://192.168.1.1/favicon.ico",
            "https://10.0.0.1:443/",
            "https://[::1]/favicon.ico",
            "https://localhost/favicon.ico",
            "https://intranet-host/favicon.ico",
            "https://router.lan/favicon.ico",
            "https://printer.local/",
            "https://example.org:8443/favicon.ico",
            "https://user:pw@example.org/favicon.ico",
            "https://example.org@10.0.0.1/",
            "ftp://example.org/favicon.ico",
            "file:///C:/x.ico",
            "\\\\server\\share",
            "/fav icon.ico",
            "",
            "   ",
        ] {
            assert_eq!(to(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_least_recently_used_go_first() {
        let t = |s: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(s);
        let entries = vec![("c", t(3)), ("a", t(1)), ("d", t(1)), ("b", t(2))];
        assert_eq!(lru_victims(&entries, 4), Vec::<&str>::new());
        assert_eq!(lru_victims(&entries, 3), vec!["a"]);
        assert_eq!(lru_victims(&entries, 1), vec!["a", "d", "b"]);
        assert_eq!(lru_victims(&entries, 0).len(), 4);
    }

    #[test]
    fn formats_are_sniffed() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\nrest"), Format::Png);
        assert_eq!(sniff(&ico(&[(16, 32, &dib32(16, [0; 4]))])), Format::Ico);
        assert_eq!(sniff(b"<!doctype html>"), Format::Other);
        assert_eq!(sniff(b"<svg xmlns"), Format::Other);
        assert_eq!(sniff(&[0, 0, 1, 0, 0, 0]), Format::Other, "no entries");
        assert_eq!(sniff(b""), Format::Other);
    }

    #[test]
    fn the_best_entry_is_picked_and_decoded() {
        let small = dib32(16, [0, 0, 255, 255]); // red
        let big = dib32(32, [255, 0, 0, 255]); // blue
        let png = b"\x89PNG\r\n\x1a\nfake".to_vec();
        let f = ico(&[(16, 32, &small), (32, 32, &big)]);
        let Some(IcoImage::Dib(d)) = ico_best(&f) else {
            panic!("a bitmap entry")
        };
        let img = decode_dib(d).expect("decodes");
        assert_eq!((img.w, img.h), (32, 32));
        assert_eq!(&img.px[..4], &[0, 0, 255, 255]);
        // A PNG entry is handed over as it is.
        let f = ico(&[(16, 32, &small), (0, 32, &png)]);
        assert_eq!(ico_best(&f), Some(IcoImage::Png(&png)));
        // Only small entries: the largest.
        let f = ico(&[(16, 32, &small), (24, 32, &dib32(24, [0; 4]))]);
        let Some(IcoImage::Dib(d)) = ico_best(&f) else {
            panic!("a bitmap entry")
        };
        assert_eq!(decode_dib(d).map(|i| i.w), Some(24));
        // Broken files.
        assert_eq!(ico_best(b"\0\0\x01\0\x01\0"), None);
        let mut cut = ico(&[(16, 32, &small)]);
        cut.truncate(40);
        assert_eq!(ico_best(&cut), None);
        assert_eq!(ico_best(b"<html>"), None);
    }

    #[test]
    fn paletted_bitmaps_and_masks_decode() {
        // 2×2, 1 bit a pixel: palette black and white; pixels (top row) white, black; (bottom)
        // black, white. The mask hides the bottom-left pixel.
        let mut d = Vec::new();
        d.extend_from_slice(&40u32.to_le_bytes());
        d.extend_from_slice(&2i32.to_le_bytes());
        d.extend_from_slice(&4i32.to_le_bytes());
        d.extend_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&[0; 24]);
        d.extend_from_slice(&[0, 0, 0, 0, 255, 255, 255, 0]);
        // Pixel rows, bottom first, each padded to 4 bytes.
        d.extend_from_slice(&[0b0100_0000, 0, 0, 0]);
        d.extend_from_slice(&[0b1000_0000, 0, 0, 0]);
        // Mask rows, bottom first.
        d.extend_from_slice(&[0b1000_0000, 0, 0, 0]);
        d.extend_from_slice(&[0, 0, 0, 0]);
        let img = decode_dib(&d).expect("decodes");
        assert_eq!((img.w, img.h), (2, 2));
        assert_eq!(
            img.px,
            vec![
                255, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 0, 255, 255, 255, 255
            ]
        );
        // 24-bit, 1×1, opaque.
        let mut d = Vec::new();
        d.extend_from_slice(&40u32.to_le_bytes());
        d.extend_from_slice(&1i32.to_le_bytes());
        d.extend_from_slice(&2i32.to_le_bytes());
        d.extend_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&24u16.to_le_bytes());
        d.extend_from_slice(&[0; 24]);
        d.extend_from_slice(&[10, 20, 30, 0]);
        d.extend_from_slice(&[0, 0, 0, 0]);
        assert_eq!(decode_dib(&d).map(|i| i.px), Some(vec![30, 20, 10, 255]));
        // 32-bit without alpha: opaque.
        let img = decode_dib(&dib32(2, [1, 2, 3, 0])).expect("decodes");
        assert!(img.px.chunks(4).all(|p| p == [3, 2, 1, 255]));
        // Too big, compressed, unknown depths, truncated.
        assert_eq!(decode_dib(&dib32(300, [0; 4])), None);
        let mut rle = dib32(2, [0; 4]);
        rle[16] = 1;
        assert_eq!(decode_dib(&rle), None);
        let mut odd = dib32(2, [0; 4]);
        odd[14] = 16;
        assert_eq!(decode_dib(&odd), None);
        assert_eq!(decode_dib(&dib32(4, [0; 4])[..60]), None);
        assert_eq!(decode_dib(b""), None);
    }

    #[test]
    fn images_shrink_to_badge_size() {
        let img = Rgba {
            w: 64,
            h: 64,
            px: [200, 100, 50, 255].repeat(64 * 64),
        };
        let s = downscale(img, 32);
        assert_eq!((s.w, s.h, s.px.len()), (32, 32, 32 * 32 * 4));
        assert!(s.px.chunks(4).all(|p| p == [200, 100, 50, 255]));
        // Transparent pixels do not darken their neighbours.
        let img = Rgba {
            w: 2,
            h: 1,
            px: vec![255, 255, 255, 255, 0, 0, 0, 0],
        };
        assert_eq!(downscale(img, 1).px, vec![255, 255, 255, 127]);
        // Non-square, and already small.
        let img = Rgba {
            w: 64,
            h: 16,
            px: vec![0; 64 * 16 * 4],
        };
        let s = downscale(img, 32);
        assert_eq!((s.w, s.h), (32, 8));
        let small = Rgba {
            w: 16,
            h: 16,
            px: vec![1; 16 * 16 * 4],
        };
        assert_eq!(downscale(small.clone(), 32), small);
    }
}
