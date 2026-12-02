//! Desktop mode: the Android apps (each on its own virtual display, see android_apps.rs) as windows
//! of the nested desktop, like the phone's Linux apps (forward_host.rs). The shell's app (`android`)
//! and those opened before it (`android_bg`) each have a window, by surface slot. Their frames are
//! read back from the render thread's textures (`CompositorRenderer::android_pixels`) and sent at
//! most 30 times a second; the desktop's input for a window goes to its app's helper: the mouse as
//! touch (a press is a finger down), the wheel as mouse scrolling, the right button as Back, keys as
//! Android key codes with their modifiers.

use crate::forward::{self, Cmd, Event};
use crate::wayland_compositor::WaylandCompositor;

/// The Android apps' window ids on the desktop: this + their surface slot (not Wayland protocol
/// ids; popups count up from 0x8000_0000)
pub const ANDROID_FWD_ID: u32 = 0xFFFF_FE00;
const KEYCODE_BACK: u32 = 4;
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

/// The surface slot of desktop window `id`, if it is an Android app's
fn slot_of(id: u32) -> Option<u32> {
    id.checked_sub(ANDROID_FWD_ID).filter(|s| *s < crate::android_apps::SLOTS)
}

/// One Android app's window on the desktop
#[derive(Default)]
struct Win {
    /// The package it shows
    package: String,
    /// The pointer over it (window pixels = the app's display pixels) and the left button held
    pos: (f64, f64),
    pressed: bool,
    last_frame: Option<std::time::Instant>,
    /// The size the desktop asked for (its window was tiled / resized), not applied yet
    resize: Option<(i32, i32)>,
}

/// What the desktop has of the Android apps
#[derive(Default)]
pub struct AndroidFwd {
    /// Their open windows, by surface slot
    wins: std::collections::HashMap<u32, Win>,
    /// The window with the desktop's keyboard focus, and the modifiers held (Android meta state)
    keys: Option<u32>,
    meta: u32,
}

impl AndroidFwd {
    /// Bring the window of the app on `slot` to the front (it was opened again from the desktop):
    /// closed now, it opens anew, focused, with the app's next frame (`android_window_missing`)
    pub fn raise(&mut self, slot: u32) {
        if self.wins.remove(&slot).is_some() {
            forward::send(Cmd::Close { id: ANDROID_FWD_ID + slot });
        }
    }
}

impl WaylandCompositor {
    /// Desktop mode: the app on `slot` has no desktop window yet (its current frame opens one,
    /// new or not)
    pub fn android_window_missing(&self, slot: u32) -> bool {
        forward::active() && !self.state.android_fwd.wins.contains_key(&slot)
    }

    /// The running Android apps (the shell's first), mutable
    fn android_sessions_mut(&mut self) -> impl Iterator<Item = &mut crate::android_apps::Session> {
        self.state.android.iter_mut().chain(self.state.android_bg.iter_mut())
    }

    /// The running Android app on surface `slot`
    fn android_on(&mut self, slot: u32) -> Option<&mut crate::android_apps::Session> {
        self.android_sessions_mut().find(|s| s.slot == slot)
    }

    /// Every running Android app's surface slot and display size (the render loop attaches and
    /// latches their frames)
    pub fn android_slots(&self) -> Vec<(u32, (i32, i32))> {
        self.state.android.iter().chain(self.state.android_bg.iter()).map(|s| (s.slot, s.size_px)).collect()
    }

    /// The Android app on `slot`: its surface generation attached to GL (0 = none yet)
    pub fn android_attached_gen(&self, slot: u32) -> Option<i32> {
        self.state.android.iter().chain(self.state.android_bg.iter()).find(|s| s.slot == slot).map(|s| s.attached_gen)
    }

    pub fn set_android_attached_gen(&mut self, slot: u32, generation: i32) {
        if let Some(s) = self.android_on(slot) {
            s.attached_gen = generation;
        }
    }

    /// Desktop mode: is it time for the next frame of the Android app on `slot` (≤ 30 a second)?
    pub fn android_frame_due(&self, slot: u32) -> bool {
        forward::active()
            && self.state.android.iter().chain(self.state.android_bg.iter()).any(|s| s.slot == slot)
            && self
                .state
                .android_fwd
                .wins
                .get(&slot)
                .and_then(|w| w.last_frame)
                .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(33))
    }

    /// The desktop resized Android apps' windows: resize their displays (the render loop calls
    /// this and gives the renderer the new sizes); (slot, new size) for each that changed
    pub fn android_take_resizes(&mut self) -> Vec<(u32, (i32, i32))> {
        let asked: Vec<(u32, (i32, i32))> =
            self.state.android_fwd.wins.iter_mut().filter_map(|(slot, w)| Some((*slot, w.resize.take()?))).collect();
        let mut changed = Vec::new();
        for (slot, size) in asked {
            if let Some(s) = self.android_on(slot) {
                if s.size_px != size {
                    s.resize(size.0, size.1);
                    changed.push((slot, size));
                }
            }
        }
        changed
    }

    /// Desktop mode: the Android apps' windows on the desktop (each opened with its first frame,
    /// closed when its app is); `frames` are their newest frames (BGRA), by slot. Without a
    /// desktop the apps opened before the shell's are closed.
    pub fn forward_android(&mut self, frames: Vec<(u32, (i32, i32, Vec<u8>))>) {
        if !forward::active() {
            self.state.android_fwd = AndroidFwd::default();
            for slot in self.state.android_bg.iter().map(|s| s.slot).collect::<Vec<_>>() {
                self.state.android_stop_bg(slot);
            }
            return;
        }
        let running: Vec<(u32, String)> = self
            .state
            .android
            .iter()
            .chain(self.state.android_bg.iter())
            .map(|s| (s.slot, s.package().to_owned()))
            .collect();
        // windows whose app is gone (or that show another app now)
        let gone: Vec<u32> = self
            .state
            .android_fwd
            .wins
            .iter()
            .filter(|(slot, w)| !running.iter().any(|(s, p)| s == *slot && *p == w.package))
            .map(|(slot, _)| *slot)
            .collect();
        for slot in gone {
            self.state.android_fwd.wins.remove(&slot);
            forward::send(Cmd::Close { id: ANDROID_FWD_ID + slot });
        }
        for (slot, (w, h, data)) in frames {
            let Some((_, package)) = running.iter().find(|(s, _)| *s == slot) else { continue };
            if !self.state.android_fwd.wins.contains_key(&slot) {
                let title = crate::hardware_bridge::app_label(package);
                forward::send(Cmd::Open { id: ANDROID_FWD_ID + slot, app_id: package.clone(), title });
                self.state.android_fwd.wins.insert(slot, Win { package: package.clone(), ..Default::default() });
                // Android's input focus back on our display: keys follow the desktop's focus
                if let Some(s) = self.android_on(slot) {
                    s.send("f");
                }
            }
            if let Some(win) = self.state.android_fwd.wins.get_mut(&slot) {
                win.last_frame = Some(std::time::Instant::now());
            }
            forward::send(Cmd::Frame { id: ANDROID_FWD_ID + slot, w, h, stride: w * 4, format: 0, rows: None, data });
        }
    }

    /// The desktop's input / requests for the Android apps' windows; false for other windows
    pub(crate) fn forward_android_event(&mut self, ev: &Event) -> bool {
        let fwd = &mut self.state.android_fwd;
        let mut send: Option<(u32, String)> = None;
        let handled = match ev {
            Event::PointerEnter { id, x, y } | Event::PointerMotion { id, x, y } if slot_of(*id).is_some() => {
                let slot = slot_of(*id).unwrap_or_default();
                if let Some(win) = fwd.wins.get_mut(&slot) {
                    win.pos = (*x, *y);
                    if win.pressed {
                        send = Some((slot, format!("m {x:.1} {y:.1}")));
                    }
                }
                true
            }
            Event::PointerLeave { id } if slot_of(*id).is_some() => {
                let slot = slot_of(*id).unwrap_or_default();
                if let Some(win) = fwd.wins.get_mut(&slot) {
                    if std::mem::take(&mut win.pressed) {
                        send = Some((slot, format!("u {:.1} {:.1}", win.pos.0, win.pos.1)));
                    }
                }
                true
            }
            Event::Button { id, button, pressed } if slot_of(*id).is_some() => {
                let slot = slot_of(*id).unwrap_or_default();
                if let Some(win) = fwd.wins.get_mut(&slot) {
                    let (x, y) = win.pos;
                    if *button == BTN_LEFT && *pressed != win.pressed {
                        win.pressed = *pressed;
                        // (a touch on the app's display moves Android's input focus there: back
                        // after the release, so keys keep following the desktop's focus)
                        send = Some((slot, if *pressed { format!("d {x:.1} {y:.1}") } else { format!("u {x:.1} {y:.1}\nf") }));
                    } else if *button == BTN_RIGHT && *pressed {
                        send = Some((slot, format!("k {KEYCODE_BACK}\nf")));
                    }
                }
                true
            }
            Event::Axis { id, h, v } if slot_of(*id).is_some() => {
                // Wayland pixels (15 a wheel notch, + down) → Android notches (+ up)
                let slot = slot_of(*id).unwrap_or_default();
                if let Some(win) = fwd.wins.get(&slot) {
                    let (x, y) = win.pos;
                    send = Some((slot, format!("s {x:.1} {y:.1} {:.2} {:.2}", -v / 15.0, h / 15.0)));
                }
                true
            }
            Event::Configure { id, w, h, .. } if slot_of(*id).is_some() => {
                if *w >= 200 && *h >= 200 {
                    if let Some(win) = fwd.wins.get_mut(&slot_of(*id).unwrap_or_default()) {
                        win.resize = Some((*w & !1, *h & !1));
                    }
                }
                true
            }
            Event::FrameDone { id } if slot_of(*id).is_some() => true,
            Event::KeyboardEnter { id } => {
                fwd.keys = slot_of(*id);
                fwd.keys.is_some()
            }
            Event::KeyboardLeave { id } if slot_of(*id).is_some() => {
                if fwd.keys == slot_of(*id) {
                    fwd.keys = None;
                }
                true
            }
            Event::Key { key, pressed } if fwd.keys.is_some() => {
                if *pressed {
                    let meta = fwd.meta;
                    log::debug!("android window: key {key} meta {meta}");
                    // (injecting moves Android's focus to the app's display: back right after)
                    send = crate::android_input::android_keycode_of(*key)
                        .and_then(|code| Some((fwd.keys?, format!("k {code} {meta}\nf"))));
                }
                true
            }
            Event::Modifiers { depressed, locked, .. } if fwd.keys.is_some() => {
                log::debug!("android window: modifiers depressed={depressed} locked={locked}");
                // xkb's Shift / Lock / Control / Mod1 → Android's META_SHIFT_ON / CAPS_LOCK / CTRL / ALT
                let mut meta = 0;
                if depressed & 1 != 0 {
                    meta |= 0x1 | 0x40;
                }
                if (depressed | locked) & 2 != 0 {
                    meta |= 0x10_0000;
                }
                if depressed & 4 != 0 {
                    meta |= 0x1000 | 0x2000;
                }
                if depressed & 8 != 0 {
                    meta |= 0x2 | 0x10;
                }
                fwd.meta = meta;
                true
            }
            Event::CloseRequested { id } if slot_of(*id).is_some() => {
                let slot = slot_of(*id).unwrap_or_default();
                if self.state.android.as_ref().is_some_and(|s| s.slot == slot) {
                    self.android_stop();
                    // the phone shell still thinks it open: it forgets it (as its own Close does)
                    crate::hardware_bridge::send_gesture("android_closed");
                } else {
                    self.state.android_stop_bg(slot);
                }
                return true;
            }
            _ => false,
        };
        if let Some((slot, line)) = send {
            if let Some(s) = self.android_on(slot) {
                s.send(&line);
            }
        }
        handled
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn window_ids() {
        assert_eq!(super::slot_of(super::ANDROID_FWD_ID), Some(0));
        assert_eq!(super::slot_of(super::ANDROID_FWD_ID + 3), Some(3));
        assert_eq!(super::slot_of(super::ANDROID_FWD_ID + crate::android_apps::SLOTS), None);
        assert_eq!(super::slot_of(7), None);
    }
}
