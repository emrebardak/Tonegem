//! Previous / play-pause / next buttons under the taskbar preview (hover Tonegem's taskbar
//! icon). Windows calls this a "thumbnail toolbar": the buttons are added with
//! `ITaskbarList3`, and clicks arrive as `WM_COMMAND` in the window procedure.

use crate::soloist::Cmd;
use std::{
    cell::{Cell, OnceCell, RefCell},
    ffi::c_void,
    sync::mpsc::Sender,
};
use windows::{
    core::w,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
        UI::{
            Shell::{
                DefSubclassProc, ITaskbarList3, SetWindowSubclass, TaskbarList, THBF_DISABLED, THBF_ENABLED,
                THBN_CLICKED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON,
            },
            WindowsAndMessaging::{
                CreateIcon, GetSystemMetrics, RegisterWindowMessageW, HICON, SM_CXSMICON, WM_COMMAND,
            },
        },
    },
};

/// Button ids.
const PREV: u32 = 1;
const PLAY: u32 = 2;
const NEXT: u32 = 3;

struct Icons {
    prev: HICON,
    play: HICON,
    pause: HICON,
    next: HICON,
}

pub struct Taskbar {
    hwnd: HWND,
    icons: Icons,
    /// Sent by Windows when our taskbar button exists (also after Explorer restarts).
    created_msg: u32,
    list: OnceCell<ITaskbarList3>,
    /// Where clicks go. None = nothing to control (buttons greyed out).
    player: RefCell<Option<Sender<Cmd>>>,
    /// (enabled, playing) as shown now.
    shown: Cell<(bool, bool)>,
}

impl Taskbar {
    /// Create once per window, before it's shown. Lives as long as the program, because
    /// the window procedure keeps using it.
    pub fn new(hwnd: *mut c_void) -> Option<&'static Self> {
        let hwnd = HWND(hwnd);
        // SAFETY: plain Win32 calls on our own window, from its thread. `this` is leaked,
        // so the pointer given to `on_message` stays valid.
        unsafe {
            let size = GetSystemMetrics(SM_CXSMICON).max(16);
            let this: &'static Self = Box::leak(Box::new(Self {
                hwnd,
                icons: Icons {
                    prev: icon(size, |x, y| in_skip(1.0 - x, y))?,
                    play: icon(size, in_play)?,
                    pause: icon(size, in_pause)?,
                    next: icon(size, in_skip)?,
                },
                created_msg: RegisterWindowMessageW(w!("TaskbarButtonCreated")),
                list: OnceCell::new(),
                player: RefCell::new(None),
                shown: Cell::new((false, false)),
            }));
            SetWindowSubclass(hwnd, Some(on_message), 1, this as *const Self as usize).as_bool().then_some(this)
        }
    }

    pub fn set_player(&self, player: Option<Sender<Cmd>>) {
        self.player.replace(player);
    }

    /// Call every frame; only talks to Windows when something changed.
    pub fn sync(&self, enabled: bool, playing: bool) {
        if self.shown.replace((enabled, playing)) != (enabled, playing) {
            if let Some(list) = self.list.get() {
                // SAFETY: valid window and buttons.
                let _ = unsafe { list.ThumbBarUpdateButtons(self.hwnd, &self.buttons()) };
            }
        }
    }

    fn add_buttons(&self) {
        // SAFETY: COM is initialized on this thread by winit (drag and drop).
        let result = unsafe {
            if self.list.get().is_none() {
                match CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER) {
                    Ok(list) => _ = self.list.set(list),
                    Err(e) => return log::warn!("taskbar buttons: {e}"),
                }
            }
            let list = self.list.get().unwrap();
            list.HrInit().and_then(|()| list.ThumbBarAddButtons(self.hwnd, &self.buttons()))
        };
        if let Err(e) = result {
            log::warn!("taskbar buttons: {e}");
        }
    }

    fn buttons(&self) -> [THUMBBUTTON; 3] {
        let (enabled, playing) = self.shown.get();
        let button = |id, icon, tip: &str| {
            let mut b = THUMBBUTTON {
                dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
                iId: id,
                hIcon: icon,
                dwFlags: if enabled { THBF_ENABLED } else { THBF_DISABLED },
                ..Default::default()
            };
            for (to, from) in b.szTip.iter_mut().zip(tip.encode_utf16()) {
                *to = from;
            }
            b
        };
        [
            button(PREV, self.icons.prev, "Previous"),
            if playing { button(PLAY, self.icons.pause, "Pause") } else { button(PLAY, self.icons.play, "Play") },
            button(NEXT, self.icons.next, "Next"),
        ]
    }

    fn clicked(&self, id: u32) {
        let cmd = match id {
            PREV => Cmd::Prev,
            PLAY if self.shown.get().1 => Cmd::Pause,
            PLAY => Cmd::Play(None),
            NEXT => Cmd::Next,
            _ => return,
        };
        if let Some(tx) = &*self.player.borrow() {
            let _ = tx.send(cmd);
        }
    }
}

/// Sees every message of our window before winit does.
unsafe extern "system" fn on_message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, this: usize) -> LRESULT {
    // SAFETY: the leaked `Taskbar` from `Taskbar::new`.
    let this = unsafe { &*(this as *const Taskbar) };
    if msg == this.created_msg {
        this.add_buttons();
    } else if msg == WM_COMMAND && (wp.0 >> 16) as u32 == THBN_CLICKED {
        this.clicked((wp.0 & 0xffff) as u32);
        return LRESULT(0);
    }
    // SAFETY: passes the message on unchanged.
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

// Icon shapes: is the point (0..1, 0..1) inside?

fn in_play(x: f32, y: f32) -> bool {
    (0.22..0.86).contains(&x) && (y - 0.5).abs() < 0.4 * (0.86 - x) / 0.64
}

fn in_pause(x: f32, y: f32) -> bool {
    (0.12..0.88).contains(&y) && ((0.2..0.4).contains(&x) || (0.6..0.8).contains(&x))
}

fn in_skip(x: f32, y: f32) -> bool {
    let triangle = (0.14..0.72).contains(&x) && (y - 0.5).abs() < 0.36 * (0.72 - x) / 0.58;
    triangle || ((0.74..0.86).contains(&x) && (0.14..0.86).contains(&y))
}

/// White icon on transparent, smoothed with 4x4 samples per pixel.
fn draw(size: i32, inside: impl Fn(f32, f32) -> bool) -> Vec<u8> {
    let mut bgra = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let at = |p: i32, i: i32| (p as f32 + (i as f32 + 0.5) / 4.0) / size as f32;
            let hits = (0..16).filter(|i| inside(at(x, i % 4), at(y, i / 4))).count();
            bgra.extend([255, 255, 255, (hits * 255 / 16) as u8]);
        }
    }
    bgra
}

fn icon(size: i32, inside: impl Fn(f32, f32) -> bool) -> Option<HICON> {
    let bgra = draw(size, inside);
    // Old-style 1-bit mask, rows padded to 16 bits. Unused: the alpha channel decides.
    let mask = vec![0u8; ((size + 15) / 16 * 2 * size) as usize];
    // SAFETY: both buffers have the size that `CreateIcon` reads for these dimensions.
    unsafe { CreateIcon(None, size, size, 1, 32, mask.as_ptr(), bgra.as_ptr()) }.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_drawn() {
        let alpha = |shape: fn(f32, f32) -> bool, x: usize, y: usize| draw(16, shape)[(y * 16 + x) * 4 + 3];
        assert_eq!((alpha(in_play, 6, 8), alpha(in_play, 15, 0)), (255, 0));
        assert_eq!((alpha(in_pause, 4, 8), alpha(in_pause, 8, 8)), (255, 0)); // gap in the middle
        assert_eq!((alpha(in_skip, 12, 3), alpha(in_skip, 4, 8)), (255, 255));
    }
}
