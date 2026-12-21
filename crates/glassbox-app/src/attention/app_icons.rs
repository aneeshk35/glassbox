//! The app icon files the packages ship, drawn like the window icon (the idle badge of
//! [`super::render_badge`], with the cube centred as there is no state mark):
//!
//! - `packaging/icons/glassbox-<size>.png`: the Linux desktop entry's icon (installed into the
//!   hicolor theme), and the macOS bundle's, which `scripts/package-macos.sh` turns into
//!   `GlassBox.icns` with `iconutil`;
//! - `packaging/windows/glassbox.res`: the compiled Windows resource `build.rs` links into
//!   `glassbox-app.exe` (Explorer, the Start menu shortcut, a pinned taskbar button).
//!
//! The test checks the committed files against the renderer. After changing the badge, write
//! them again with `GLASSBOX_WRITE_ICONS=1 cargo test -p glassbox-app app_icon_files`.

use std::path::PathBuf;

use egui::IconData;
use glassbox_core::model::RunKind;

use super::draw_badge;
use crate::theme;

/// The PNG sizes: the hicolor theme's (16 to 512) and the macOS iconset's 1024.
const PNG_SIZES: [u32; 8] = [16, 32, 48, 64, 128, 256, 512, 1024];
/// The sizes in the Windows icon; 256 is stored as PNG, the rest as bitmaps.
const RES_SIZES: [u32; 5] = [256, 64, 48, 32, 16];
/// `RT_ICON` and `RT_GROUP_ICON`.
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
/// English (United States), as `rc.exe` writes by default.
const LANG_EN_US: u16 = 0x0409;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn png_path(size: u32) -> PathBuf {
    repo().join(format!("packaging/icons/glassbox-{size}.png"))
}

fn res_path() -> PathBuf {
    repo().join("packaging/windows/glassbox.res")
}

/// The idle badge on a transparent `size` square, inset like other app icons: about a tenth
/// clear on each side (macOS's icon grid), a pixel or two at the small sizes.
fn app_icon(size: u32) -> IconData {
    let margin = if size >= 64 { size * 3 / 32 } else { size / 16 };
    let body = size - 2 * margin;
    let badge = draw_badge(RunKind::Idle, body as usize, (16.0, 16.0));
    let (size_u, body_u, margin_u) = (size as usize, body as usize, margin as usize);
    let mut rgba = vec![0; size_u * size_u * 4];
    for y in 0..body_u {
        let src = y * body_u * 4;
        let dst = ((y + margin_u) * size_u + margin_u) * 4;
        rgba[dst..dst + body_u * 4].copy_from_slice(&badge.rgba[src..src + body_u * 4]);
    }
    IconData {
        rgba,
        width: size,
        height: size,
    }
}

fn encode_png(icon: &IconData) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, icon.width, icon.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::High);
        let mut wr = enc.write_header().expect("png header");
        wr.write_image_data(&icon.rgba).expect("png data");
    }
    out
}

fn decode_png(bytes: &[u8]) -> IconData {
    let dec = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = dec.read_info().expect("png header");
    let mut buf = vec![0; reader.output_buffer_size().expect("png size")];
    let info = reader.next_frame(&mut buf).expect("png data");
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    buf.truncate(info.buffer_size());
    IconData {
        rgba: buf,
        width: info.width,
        height: info.height,
    }
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend(v.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend(v.to_le_bytes());
}

fn len_u32(len: usize) -> u32 {
    u32::try_from(len).expect("icon data fits in 4 GB")
}

/// An icon image as a 32-bit DIB: a `BITMAPINFOHEADER` (height doubled for the mask), the
/// pixels bottom-up in BGRA with straight alpha, then the 1-bit AND mask (set where clear).
fn dib(icon: &IconData) -> Vec<u8> {
    let (w, h) = (icon.width as usize, icon.height as usize);
    let mask_row = w.div_ceil(32) * 4;
    let mut out = Vec::with_capacity(40 + w * h * 4 + mask_row * h);
    put_u32(&mut out, 40);
    put_u32(&mut out, icon.width);
    put_u32(&mut out, icon.height * 2);
    put_u16(&mut out, 1); // planes
    put_u16(&mut out, 32); // bits per pixel
    put_u32(&mut out, 0); // BI_RGB
    put_u32(&mut out, len_u32(w * h * 4 + mask_row * h));
    for _ in 0..4 {
        put_u32(&mut out, 0); // resolution and palette: unused
    }
    for y in (0..h).rev() {
        for x in 0..w {
            let p = &icon.rgba[(y * w + x) * 4..(y * w + x) * 4 + 4];
            out.extend([p[2], p[1], p[0], p[3]]);
        }
    }
    for y in (0..h).rev() {
        let mut row = vec![0u8; mask_row];
        for x in 0..w {
            if icon.rgba[(y * w + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        out.extend(row);
    }
    out
}

/// One resource in a `.res` file: its header (numeric type and id) and data, DWORD-aligned.
fn res_entry(out: &mut Vec<u8>, kind: u16, id: u16, flags: u16, lang: u16, data: &[u8]) {
    put_u32(out, len_u32(data.len()));
    put_u32(out, 32); // header size
    for v in [0xffff, kind, 0xffff, id] {
        put_u16(out, v);
    }
    put_u32(out, 0); // data version
    put_u16(out, flags);
    put_u16(out, lang);
    put_u32(out, 0); // version
    put_u32(out, 0); // characteristics
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
}

/// A compiled resource file holding icon group 1, the app icon, from the committed PNGs (so the
/// file follows them exactly).
fn res_bytes(png_of: impl Fn(u32) -> Vec<u8>) -> Vec<u8> {
    let mut out = Vec::new();
    // The empty resource that starts every 32-bit .res file.
    res_entry(&mut out, 0, 0, 0, 0, &[]);
    let mut group = Vec::new();
    put_u16(&mut group, 0);
    put_u16(&mut group, 1); // icon
    put_u16(
        &mut group,
        u16::try_from(RES_SIZES.len()).expect("few sizes"),
    );
    for (i, size) in RES_SIZES.into_iter().enumerate() {
        let png = png_of(size);
        let data = if size >= 256 {
            png
        } else {
            dib(&decode_png(&png))
        };
        let id = u16::try_from(i + 1).expect("few sizes");
        // MOVEABLE | DISCARDABLE, as rc.exe marks icons.
        res_entry(&mut out, RT_ICON, id, 0x1010, LANG_EN_US, &data);
        let side = u8::try_from(size).unwrap_or(0); // 0 means 256
        group.extend([side, side, 0, 0]);
        put_u16(&mut group, 1); // planes
        put_u16(&mut group, 32); // bits per pixel
        put_u32(&mut group, len_u32(data.len()));
        put_u16(&mut group, id);
    }
    // MOVEABLE | PURE | DISCARDABLE.
    res_entry(&mut out, RT_GROUP_ICON, 1, 0x1030, LANG_EN_US, &group);
    out
}

#[test]
fn app_icon_files() {
    theme::set_palette(&theme::DARK);
    let write = std::env::var_os("GLASSBOX_WRITE_ICONS").is_some();
    for size in PNG_SIZES {
        let icon = app_icon(size);
        let path = png_path(size);
        if write {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, encode_png(&icon)).unwrap();
            continue;
        }
        let bytes = std::fs::read(&path).unwrap_or_else(|e| {
            panic!(
                "{}: {e}; write it with GLASSBOX_WRITE_ICONS=1",
                path.display()
            )
        });
        let file = decode_png(&bytes);
        assert_eq!(
            (file.width, file.height),
            (size, size),
            "{}",
            path.display()
        );
        // A rounding step apart at most: floating point may differ by a hair between CPUs.
        let worst = file
            .rgba
            .iter()
            .zip(&icon.rgba)
            .map(|(a, b)| a.abs_diff(*b))
            .max();
        assert!(
            worst <= Some(2),
            "{} is out of date (off by {worst:?}): write it again with GLASSBOX_WRITE_ICONS=1",
            path.display()
        );
    }
    let res = res_bytes(|size| std::fs::read(png_path(size)).expect("png written above"));
    if write {
        std::fs::create_dir_all(res_path().parent().unwrap()).unwrap();
        std::fs::write(res_path(), &res).unwrap();
    } else {
        let file = std::fs::read(res_path()).expect("packaging/windows/glassbox.res");
        assert!(
            file == res,
            "packaging/windows/glassbox.res is out of date: write it again with GLASSBOX_WRITE_ICONS=1"
        );
    }
}

#[test]
fn app_icon_is_inset_and_transparent_around() {
    theme::set_palette(&theme::DARK);
    let icon = app_icon(64);
    let alpha = |x: usize, y: usize| icon.rgba[(y * 64 + x) * 4 + 3];
    // 6 px clear on each side at 64, the panel tile opaque inside.
    assert_eq!(alpha(5, 32), 0);
    assert_eq!(alpha(58, 32), 0);
    assert_eq!(alpha(32, 5), 0);
    assert_eq!(alpha(12, 32), 255);
    // The DIB is bottom-up BGRA with a set mask bit where the icon is clear.
    let small = app_icon(16);
    let d = dib(&small);
    assert_eq!(d.len(), 40 + 16 * 16 * 4 + 4 * 16);
    assert_eq!(&d[..4], &40u32.to_le_bytes());
    assert_eq!(
        &d[8..12],
        &32u32.to_le_bytes(),
        "height doubled for the mask"
    );
    let mask = &d[40 + 16 * 16 * 4..];
    assert_eq!(mask[0] & 0x80, 0x80, "corner clear");
    // The group lists every size, 256 as 0.
    let res = res_bytes(|s| encode_png(&app_icon(s)));
    assert_eq!(&res[..8], &[0, 0, 0, 0, 32, 0, 0, 0]);
    assert_eq!(res.len() % 4, 0);
    let group_tail = &res[res.len() - (6 + 14 * RES_SIZES.len())..];
    assert_eq!(&group_tail[..6], &[0, 0, 1, 0, 5, 0]);
    assert_eq!(group_tail[6], 0, "256 is written as 0");
    assert_eq!(group_tail[6 + 14 * 4], 16);
}
