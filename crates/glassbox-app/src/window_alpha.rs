//! Whole-window opacity for HUD mode when the swapchain cannot be per-pixel transparent.
//!
//! The OpenGL backend (the low-memory default on Windows) presents an opaque surface, so the
//! transparent-clear trick used with Direct3D 12 does not work there. Instead the window is made a
//! layered window with a constant alpha (`SetLayeredWindowAttributes(LWA_ALPHA)`), which DWM
//! composites for any window, including OpenGL ones. On other platforms this is a no-op: macOS
//! (Metal) and Linux compositors support per-pixel transparent surfaces.
//!
//! [`quantize`] turns the HUD's state-driven opacity into 5% steps; the app hands the window a new
//! alpha only when the step changes.
//!
//! Two more window facts the HUD needs and egui does not report, on Windows only: the work area
//! of the monitor the window is on ([`work_area`], in global physical pixels, so the HUD docks on
//! that monitor and clear of the taskbar), and whether the primary mouse button is down
//! ([`primary_button_down`], read only while the HUD is dragged: the OS move loop swallows the
//! button's release). Elsewhere both are unknown (`None`).

/// Tracks what was last applied so the Win32 calls run only on changes.
#[derive(Debug, Default)]
pub struct WindowAlpha {
    applied: Option<u8>,
}

impl WindowAlpha {
    /// Sets the window's constant alpha (`Some(0..=255)`) or removes it (`None`). Re-applies when
    /// the window lost its layered style (winit toggles `WS_EX_LAYERED` when mouse passthrough
    /// changes).
    pub fn apply(&mut self, frame: &eframe::Frame, alpha: Option<u8>) {
        imp::apply(&mut self.applied, frame, alpha);
    }
}

/// Lowest HUD opacity: text must stay readable, so the HUD never fades further than this.
pub const MIN_OPACITY: f32 = 0.35;

/// Opacity steps: the HUD's opacity moves in 5% steps, so an easing fade changes the window
/// alpha (a Win32 call) at most 13 times.
const STEPS: f32 = 20.0;

/// Maps a HUD opacity (0..1) to a window alpha in 5% steps, floored at [`MIN_OPACITY`]. The
/// per-pixel (see-through) surfaces use the same value, divided by 255.
pub fn quantize(opacity: f32) -> u8 {
    let o = if opacity.is_finite() { opacity } else { 1.0 };
    let stepped = (o.clamp(MIN_OPACITY, 1.0) * STEPS).round() / STEPS;
    // 0.35..=1.0 → 89..=255
    let v = (stepped * 255.0).round();
    // The clamps above keep `v` inside 89.0..=255.0.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let a = v as u8;
    a
}

/// The work area (the monitor less the taskbar and docked bars) of the monitor the window is
/// mostly on, in global physical pixels; `None` where unknown.
pub fn work_area(frame: &eframe::Frame) -> Option<egui::Rect> {
    imp::work_area(frame)
}

/// Whether the primary mouse button is physically down right now; `None` where unknown.
#[cfg_attr(test, allow(dead_code, reason = "tests never read the real mouse"))]
pub fn primary_button_down() -> Option<bool> {
    imp::primary_button_down()
}

#[cfg(all(windows, target_pointer_width = "64"))]
#[allow(unsafe_code)]
mod imp {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetLayeredWindowAttributes, GetWindowLongPtrW, LWA_ALPHA,
        SetLayeredWindowAttributes, SetWindowLongPtrW, WS_EX_LAYERED,
    };

    fn hwnd(frame: &eframe::Frame) -> Option<HWND> {
        let handle = frame.window_handle().ok()?;
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return None;
        };
        Some(h.hwnd.get() as HWND)
    }

    pub fn work_area(frame: &eframe::Frame) -> Option<egui::Rect> {
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        };
        let hwnd = hwnd(frame)?;
        // SAFETY: `hwnd` is this process's live top-level window (see `apply`); `info` is a
        // properly sized, writable MONITORINFO on the stack.
        let info = unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if monitor.is_null() {
                return None;
            }
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = u32::try_from(std::mem::size_of::<MONITORINFO>()).ok()?;
            if GetMonitorInfoW(monitor, &raw mut info) == 0 {
                return None;
            }
            info
        };
        let r = info.rcWork;
        #[allow(clippy::cast_precision_loss)]
        let rect = egui::Rect::from_min_max(
            egui::pos2(r.left as f32, r.top as f32),
            egui::pos2(r.right as f32, r.bottom as f32),
        );
        rect.is_positive().then_some(rect)
    }

    #[cfg_attr(test, allow(dead_code, reason = "tests never read the real mouse"))]
    pub fn primary_button_down() -> Option<bool> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
        // SAFETY: plain queries without pointers.
        let state = unsafe {
            // GetAsyncKeyState reads the physical buttons: with swapped buttons the primary
            // one is the right.
            let vk = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
                VK_RBUTTON
            } else {
                VK_LBUTTON
            };
            GetAsyncKeyState(i32::from(vk))
        };
        // The most significant bit: the button is down.
        Some(state < 0)
    }

    pub fn apply(applied: &mut Option<u8>, frame: &eframe::Frame, alpha: Option<u8>) {
        let Some(hwnd) = hwnd(frame) else {
            return;
        };
        // SAFETY: `hwnd` is the live top-level window owned by this process's event loop (eframe
        // hands it out for the duration of this frame); the calls only read/modify its extended
        // style and layered attributes, with valid out-pointers on the stack.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let layered = ex & (WS_EX_LAYERED as isize) != 0;
            match alpha {
                Some(a) => {
                    let mut current: u8 = 0;
                    let mut flags: u32 = 0;
                    let has_alpha = layered
                        && GetLayeredWindowAttributes(
                            hwnd,
                            std::ptr::null_mut(),
                            &raw mut current,
                            &raw mut flags,
                        ) != 0
                        && flags & LWA_ALPHA != 0
                        && current == a;
                    if *applied == Some(a) && has_alpha {
                        return;
                    }
                    if !layered {
                        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
                    }
                    if SetLayeredWindowAttributes(hwnd, 0, a, LWA_ALPHA) != 0 {
                        *applied = Some(a);
                    }
                }
                None => {
                    if applied.is_none() {
                        return;
                    }
                    if layered {
                        // Fully opaque first, then drop the style unless winit still needs it for
                        // mouse passthrough (WS_EX_TRANSPARENT relies on WS_EX_LAYERED).
                        SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
                        let transparent =
                            windows_sys::Win32::UI::WindowsAndMessaging::WS_EX_TRANSPARENT as isize;
                        if ex & transparent == 0 {
                            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as isize));
                        }
                    }
                    *applied = None;
                }
            }
        }
    }
}

#[cfg(not(all(windows, target_pointer_width = "64")))]
mod imp {
    pub fn apply(applied: &mut Option<u8>, _frame: &eframe::Frame, alpha: Option<u8>) {
        *applied = alpha;
    }

    pub fn work_area(_frame: &eframe::Frame) -> Option<egui::Rect> {
        None
    }

    #[cfg_attr(test, allow(dead_code, reason = "tests never read the real mouse"))]
    pub fn primary_button_down() -> Option<bool> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantize_steps() {
        assert_eq!(quantize(1.0), 255);
        assert_eq!(quantize(0.0), 89, "floored at 0.35");
        assert_eq!(quantize(-3.0), 89);
        assert_eq!(quantize(f32::NAN), 255);
        assert_eq!(quantize(f32::INFINITY), 255);
        assert_eq!(quantize(0.55), 140);
        assert_eq!(quantize(0.80), 204);
        // 5% steps: nearby values share a step, the next step is 5% (~13) away.
        assert_eq!(quantize(0.72), quantize(0.70));
        assert_eq!(quantize(0.73), quantize(0.75));
        assert_eq!(quantize(0.36), quantize(0.35));
        let steps: std::collections::BTreeSet<u8> = (0..=100u8)
            .map(|i| quantize(f32::from(i) / 100.0))
            .collect();
        assert_eq!(steps.len(), 14, "0.35, 0.40, ... 1.00: {steps:?}");
    }
}
