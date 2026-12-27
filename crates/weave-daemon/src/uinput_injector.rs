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
const EV_ABS: u16 = 0x03;

const SYN_REPORT: u16 = 0;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_MAX: i32 = 32767;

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
const UI_SET_ABSBIT: c_ulong = 0x4004_5567;
// _IOW('U', 3, struct uinput_setup) where sizeof(uinput_setup) == 92 (0x5c)
const UI_DEV_SETUP: c_ulong = 0x405c_5503;
// _IOW('U', 4, struct uinput_abs_setup) where sizeof(uinput_abs_setup) == 28 (0x1c)
const UI_ABS_SETUP: c_ulong = 0x401c_5504;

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
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UinputAbsSetup {
    code: u16,
    _pad: u16,
    absinfo: InputAbsInfo,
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

/// Pure-Rust, zero-dependency Linux kernel `/dev/uinput` **Absolute Pointer + Keyboard** injector.
///
/// Uses QEMU/SPICE-style `EV_ABS` (`ABS_X`/`ABS_Y` in `0..=32767`) + `BTN_LEFT..BTN_TASK`
/// (with NO `BTN_TOUCH`/`BTN_TOOL_PEN`), so `libinput`, SDDM, GDM, KWin Wayland, and GNOME Mutter
/// map `(0.0..=1.0, 0.0..=1.0)` **1:1 across 100% of the monitor** with ZERO acceleration drift,
/// ZERO resolution/scaling mismatch, and ZERO Wayland portal "Allow" popups!
pub struct UinputInjector {
    file: File,
    scroll_acc_y: f64,
    scroll_acc_x: f64,
    pressed_keys: HashSet<u32>,
    pressed_buttons: HashSet<u32>,
}

impl UinputInjector {
    pub fn try_new() -> Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(0o0004000) // O_NONBLOCK
            .open("/dev/uinput")
            .context("unable to open /dev/uinput for write")?;

        let fd = file.as_raw_fd();
        unsafe {
            check_ioctl(ioctl(fd, UI_SET_EVBIT, EV_KEY as c_int), "UI_SET_EVBIT(EV_KEY)")?;
            check_ioctl(ioctl(fd, UI_SET_EVBIT, EV_ABS as c_int), "UI_SET_EVBIT(EV_ABS)")?;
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

            // Enable exact 0..=32767 absolute X/Y pointer axes (maps 1:1 to 100% of display!)
            for axis in [ABS_X, ABS_Y] {
                check_ioctl(ioctl(fd, UI_SET_ABSBIT, axis as c_int), "UI_SET_ABSBIT")?;
                let abs_setup = UinputAbsSetup {
                    code: axis,
                    _pad: 0,
                    absinfo: InputAbsInfo {
                        value: ABS_MAX / 2,
                        minimum: 0,
                        maximum: ABS_MAX,
                        fuzz: 0,
                        flat: 0,
                        resolution: 0,
                    },
                };
                check_ioctl(
                    ioctl(fd, UI_ABS_SETUP, &abs_setup as *const UinputAbsSetup),
                    "UI_ABS_SETUP",
                )?;
            }

            // Enable smooth & discrete scroll wheel axes
            for rel in [REL_WHEEL, REL_HWHEEL, REL_WHEEL_HI_RES, REL_HWHEEL_HI_RES] {
                check_ioctl(ioctl(fd, UI_SET_RELBIT, rel as c_int), "UI_SET_RELBIT")?;
            }

            let mut name = [0u8; 80];
            let label = b"Weave Virtual Pointer & Keyboard";
            name[..label.len()].copy_from_slice(label);

            let setup = UinputSetup {
                id: InputId {
                    bustype: BUS_VIRTUAL,
                    vendor: 0x1209,
                    product: 0x5757,
                    version: 2,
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

        info!("Kernel /dev/uinput 1:1 absolute pointer & keyboard active (login screen, lock screen & Wayland)");
        Ok(Self {
            file,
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

    /// Places the real cursor at exact normalized screen coordinates `nx, ny ∈ [0.0, 1.0]`.
    /// `0.0` is the exact top/left pixel; `1.0` is the exact bottom/right pixel — zero drift!
    pub fn move_abs_norm(&mut self, nx: f64, ny: f64) {
        let ax = (nx.clamp(0.0, 1.0) * ABS_MAX as f64).round() as i32;
        let ay = (ny.clamp(0.0, 1.0) * ABS_MAX as f64).round() as i32;
        self.emit(EV_ABS, ABS_X, ax);
        self.emit(EV_ABS, ABS_Y, ay);
        self.syn();
    }

    /// Forces an unconditional warp to `(nx, ny)` on screen entry even if the kernel's cached
    /// `absinfo` still holds identical `(ABS_X, ABS_Y)` values from the previous entry (e.g. if
    /// the user moved the physical desktop mouse away in between).
    pub fn warp_abs_norm(&mut self, nx: f64, ny: f64) {
        let ax = (nx.clamp(0.0, 1.0) * ABS_MAX as f64).round() as i32;
        let ay = (ny.clamp(0.0, 1.0) * ABS_MAX as f64).round() as i32;
        self.emit(EV_ABS, ABS_X, ax ^ 1);
        self.emit(EV_ABS, ABS_Y, ay ^ 1);
        self.syn();
        self.emit(EV_ABS, ABS_X, ax);
        self.emit(EV_ABS, ABS_Y, ay);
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
        assert_eq!(std::mem::size_of::<InputAbsInfo>(), 24);
        assert_eq!(std::mem::size_of::<UinputAbsSetup>(), 28);
        assert_eq!(std::mem::size_of::<LinuxInputEvent>(), 24);
    }
}
