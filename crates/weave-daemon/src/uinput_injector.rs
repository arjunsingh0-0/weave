use anyhow::{Context, Result, anyhow};
use std::collections::HashSet;
use std::ffi::{c_int, c_ulong, c_void};
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use tracing::info;

// Standard Linux input event types & codes (<linux/input-event-codes.h>)
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;

const SYN_REPORT: u16 = 0;

const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;
const REL_WHEEL_HI_RES: u16 = 0x0b;
const REL_HWHEEL_HI_RES: u16 = 0x0c;

const BTN_LEFT: u16 = 0x110;
const BTN_TASK: u16 = 0x117;

const BUS_VIRTUAL: u16 = 0x06;

// Linux uinput ioctl numbers (x86_64 & aarch64 generic _IO / _IOW)
const UI_DEV_CREATE: c_ulong = 0x5501;
const UI_DEV_DESTROY: c_ulong = 0x5502;
const UI_SET_EVBIT: c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: c_ulong = 0x4004_5565;
const UI_SET_RELBIT: c_ulong = 0x4004_5566;
// _IOW('U', 3, struct uinput_setup) where sizeof(uinput_setup) == 92 (0x5c)
const UI_DEV_SETUP: c_ulong = 0x405c_5503;

#[repr(C)]
#[derive(Clone, Copy)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UinputSetup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxInputEvent {
    tv_sec: i64,
    tv_usec: i64,
    type_: u16,
    code: u16,
    value: i32,
}

unsafe extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
}

/// Pure-Rust, zero-dependency Linux kernel `/dev/uinput` virtual mouse & keyboard injector.
///
/// Works EVERYWHERE on Linux — SDDM (KDE login screen), GDM (GNOME login screen), lock screens,
/// KDE Plasma 6 Wayland, and GNOME Wayland — with ZERO Wayland portal "Allow" popups!
pub struct UinputInjector {
    file: File,
    frac_x: f64,
    frac_y: f64,
    scroll_acc_y: f64,
    scroll_acc_x: f64,
    pressed_keys: HashSet<u32>,
    pressed_buttons: HashSet<u32>,
}

impl UinputInjector {
    /// Attempts to open `/dev/uinput` and register a virtual keyboard + mouse.
    /// Returns `Err` cleanly if the current user lacks `/dev/uinput` write access
    /// (in which case Weave automatically falls back to `org.freedesktop.portal.RemoteDesktop`).
    pub fn try_new() -> Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(0o0004000) // O_NONBLOCK
            .open("/dev/uinput")
            .context("unable to open /dev/uinput for write")?;

        let fd = file.as_raw_fd();
        unsafe {
            check_ioctl(ioctl(fd, UI_SET_EVBIT, EV_KEY as c_int), "UI_SET_EVBIT(EV_KEY)")?;
            check_ioctl(ioctl(fd, UI_SET_EVBIT, EV_REL as c_int), "UI_SET_EVBIT(EV_REL)")?;
            check_ioctl(ioctl(fd, UI_SET_EVBIT, EV_SYN as c_int), "UI_SET_EVBIT(EV_SYN)")?;

            // Enable standard keyboard keys (evdev 1..=255)
            for key in 1..=255 {
                let _ = ioctl(fd, UI_SET_KEYBIT, key as c_int);
            }
            // Enable mouse buttons (left, right, middle, side, extra, forward, back, task)
            for btn in BTN_LEFT..=BTN_TASK {
                let _ = ioctl(fd, UI_SET_KEYBIT, btn as c_int);
            }

            // Enable relative pointer & smooth/discrete scroll wheel axes
            for rel in [REL_X, REL_Y, REL_WHEEL, REL_HWHEEL, REL_WHEEL_HI_RES, REL_HWHEEL_HI_RES] {
                check_ioctl(ioctl(fd, UI_SET_RELBIT, rel as c_int), "UI_SET_RELBIT")?;
            }

            let mut name = [0u8; 80];
            let label = b"Weave Virtual Mouse & Keyboard";
            name[..label.len()].copy_from_slice(label);

            let setup = UinputSetup {
                id: InputId {
                    bustype: BUS_VIRTUAL,
                    vendor: 0x1209,
                    product: 0x5756, // "WV"
                    version: 1,
                },
                name,
                ff_effects_max: 0,
            };

            check_ioctl(
                ioctl(fd, UI_DEV_SETUP, &setup as *const UinputSetup),
                "UI_DEV_SETUP",
            )?;
            check_ioctl(ioctl(fd, UI_DEV_CREATE), "UI_DEV_CREATE")?;
        }

        info!("Kernel /dev/uinput virtual mouse & keyboard active (works on login screen, lock screen & Wayland with zero popups!)");
        Ok(Self {
            file,
            frac_x: 0.0,
            frac_y: 0.0,
            scroll_acc_y: 0.0,
            scroll_acc_x: 0.0,
            pressed_keys: HashSet::new(),
            pressed_buttons: HashSet::new(),
        })
    }

    fn emit(&self, type_: u16, code: u16, value: i32) {
        let ev = LinuxInputEvent {
            tv_sec: 0,
            tv_usec: 0,
            type_,
            code,
            value,
        };
        unsafe {
            let _ = write(
                self.file.as_raw_fd(),
                &ev as *const LinuxInputEvent as *const c_void,
                std::mem::size_of::<LinuxInputEvent>(),
            );
        }
    }

    fn syn(&self) {
        self.emit(EV_SYN, SYN_REPORT, 0);
    }

    pub fn move_rel(&mut self, dx: f64, dy: f64) {
        self.frac_x += dx;
        self.frac_y += dy;
        let ix = self.frac_x.trunc() as i32;
        let iy = self.frac_y.trunc() as i32;
        self.frac_x -= ix as f64;
        self.frac_y -= iy as f64;
        if ix == 0 && iy == 0 {
            return;
        }
        if ix != 0 {
            self.emit(EV_REL, REL_X, ix);
        }
        if iy != 0 {
            self.emit(EV_REL, REL_Y, iy);
        }
        self.syn();
    }

    /// Physical corner-sync warp so the real cursor on SDDM/GDM/Desktop aligns with `(cx, cy)`
    /// even if the physical desktop mouse was left at the top of the monitor!
    pub fn warp_via_corner(&mut self, sw: f64, sh: f64, cx: f64, cy: f64) {
        self.frac_x = 0.0;
        self.frac_y = 0.0;
        // Step down to top-left corner in 2 chunks so high acceleration never skips
        let reset_x = -((sw as i32).max(1920) * 2);
        let reset_y = -((sh as i32).max(1080) * 2);
        self.emit(EV_REL, REL_X, reset_x);
        self.emit(EV_REL, REL_Y, reset_y);
        self.syn();

        self.emit(EV_REL, REL_X, cx.round() as i32);
        self.emit(EV_REL, REL_Y, cy.round() as i32);
        self.syn();
    }

    pub fn button(&mut self, code: u32, state: u32) {
        if state == 1 {
            self.pressed_buttons.insert(code);
        } else {
            self.pressed_buttons.remove(&code);
        }
        self.emit(EV_KEY, code as u16, if state == 1 { 1 } else { 0 });
        self.syn();
    }

    pub fn key(&mut self, code: u32, state: u32) {
        if state == 1 {
            self.pressed_keys.insert(code);
        } else {
            self.pressed_keys.remove(&code);
        }
        self.emit(EV_KEY, code as u16, if state == 1 { 1 } else { 0 });
        self.syn();
    }

    /// Injects smooth & discrete scroll matching `libei`'s `wl_pointer::axis` sign convention
    /// (`+dy` from libei = scroll down -> Linux `REL_WHEEL` negative = scroll down!).
    pub fn scroll(&mut self, dx: f64, dy: f64) {
        // High-res wheel: 120 units per standard detent (~15px scroll delta)
        let mut emitted = false;
        if dy.abs() > 0.01 {
            let hi = (-dy / 15.0 * 120.0).round() as i32;
            if hi != 0 {
                self.emit(EV_REL, REL_WHEEL_HI_RES, hi);
                emitted = true;
            }
            self.scroll_acc_y += -dy / 15.0;
            let detents = self.scroll_acc_y.trunc() as i32;
            if detents != 0 {
                self.scroll_acc_y -= detents as f64;
                self.emit(EV_REL, REL_WHEEL, detents);
                emitted = true;
            }
        }
        if dx.abs() > 0.01 {
            let hi = (dx / 15.0 * 120.0).round() as i32;
            if hi != 0 {
                self.emit(EV_REL, REL_HWHEEL_HI_RES, hi);
                emitted = true;
            }
            self.scroll_acc_x += dx / 15.0;
            let detents = self.scroll_acc_x.trunc() as i32;
            if detents != 0 {
                self.scroll_acc_x -= detents as f64;
                self.emit(EV_REL, REL_HWHEEL, detents);
                emitted = true;
            }
        }
        if emitted {
            self.syn();
        }
    }

    pub fn release_all(&mut self) {
        let btns: Vec<u32> = self.pressed_buttons.drain().collect();
        let keys: Vec<u32> = self.pressed_keys.drain().collect();
        let mut any = false;
        for btn in btns {
            self.emit(EV_KEY, btn as u16, 0);
            any = true;
        }
        for key in keys {
            self.emit(EV_KEY, key as u16, 0);
            any = true;
        }
        if any {
            self.syn();
        }
    }
}

impl Drop for UinputInjector {
    fn drop(&mut self) {
        self.release_all();
        unsafe {
            let _ = ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY);
        }
    }
}

fn check_ioctl(rc: c_int, label: &str) -> Result<()> {
    if rc < 0 {
        Err(anyhow!(
            "{label} ioctl failed: {}",
            std::io::Error::last_os_error()
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uinput_struct_sizes_match_linux_abi() {
        assert_eq!(std::mem::size_of::<UinputSetup>(), 92);
        assert_eq!(std::mem::size_of::<LinuxInputEvent>(), 24);
    }
}
