//! Event-driven Windows notification-area UI. No visible window or recurring UI timer.
use std::{
    ffi::OsStr,
    mem::{size_of, zeroed},
    os::windows::ffi::OsStrExt,
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicIsize, Ordering},
        mpsc::Sender,
    },
};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, HWND, LPARAM, LRESULT, POINT, WPARAM},
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, Registry::*},
    UI::{Shell::*, WindowsAndMessaging::*},
};

const UPDATE: u32 = WM_APP + 1;
const TRAY_EVENT: u32 = WM_APP + 2;
// NIN_KEYSELECT is a C macro omitted from windows-sys bindings.
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
const ICON_ID: u32 = 1;
const RETRY_TIMER: usize = 1;
const REFRESH: usize = 10;
const AUTOSTART: usize = 11;
const EXIT: usize = 12;
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "DarmosharkMonitor";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraySnapshot {
    pub percent: Option<u8>,
    pub charging: bool,
    pub status: String,
}

#[derive(Clone, Copy, Debug)]
pub enum TrayCommand {
    Refresh,
    Reconnect,
    Quit,
}

struct Pending {
    hwnd: AtomicIsize,
    snapshot: Mutex<Option<TraySnapshot>>,
}

/// Clones are safe to send to the device-monitoring thread.
#[derive(Clone)]
pub struct TrayNotifier(Arc<Pending>);

impl TrayNotifier {
    pub fn update(&self, snapshot: TraySnapshot) {
        if let Ok(mut pending) = self.0.snapshot.lock() {
            *pending = Some(snapshot);
        }
        let hwnd = self.0.hwnd.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe { PostMessageW(hwnd as HWND, UPDATE, 0, 0) };
        }
    }
}

struct State {
    hwnd: HWND,
    icon: HICON,
    installed: bool,
    version4: bool,
    taskbar_created: u32,
    snapshot: TraySnapshot,
    notifier: TrayNotifier,
    commands: Sender<TrayCommand>,
}

impl State {
    unsafe fn icon_data(&self) -> NOTIFYICONDATAW {
        let mut data: NOTIFYICONDATAW = unsafe { zeroed() };
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.hwnd;
        data.uID = ICON_ID;
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = TRAY_EVENT;
        data.hIcon = self.icon;
        let tooltip = tooltip(&self.snapshot);
        for (slot, character) in data.szTip.iter_mut().take(127).zip(tooltip.encode_utf16()) {
            *slot = character;
        }
        data
    }

    unsafe fn publish(&mut self) {
        let new_icon = unsafe { battery_icon(&self.snapshot, light_taskbar()) };
        if !new_icon.is_null() {
            let previous = std::mem::replace(&mut self.icon, new_icon);
            let mut data = unsafe { self.icon_data() };
            let add = !self.installed;
            let success =
                unsafe { Shell_NotifyIconW(if add { NIM_ADD } else { NIM_MODIFY }, &data) };
            self.installed = success != 0;
            if self.installed {
                if add {
                    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                    self.version4 = unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) } != 0;
                }
                unsafe { KillTimer(self.hwnd, RETRY_TIMER) };
            } else {
                // Explorer may still be starting when this application launches.
                unsafe { SetTimer(self.hwnd, RETRY_TIMER, 10_000, None) };
            }
            if !previous.is_null() {
                unsafe { DestroyIcon(previous) };
            }
        }
    }

    unsafe fn show_menu(hwnd: HWND, snapshot: TraySnapshot, commands: Sender<TrayCommand>) {
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return;
        }
        let status = tooltip(&snapshot).replace('\n', " · ");
        unsafe {
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide(&status).as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, REFRESH, wide("立即刷新").as_ptr());
            AppendMenuW(
                menu,
                MF_STRING
                    | if autostart_enabled() {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                AUTOSTART,
                wide("开机自动运行").as_ptr(),
            );
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, EXIT, wide("退出").as_ptr());
        }
        let mut position = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut position);
            SetForegroundWindow(hwnd);
        }
        let selected = unsafe {
            TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                position.x,
                position.y,
                0,
                hwnd,
                null(),
            )
        } as usize;
        unsafe {
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
        }
        match selected {
            REFRESH => {
                let _ = commands.send(TrayCommand::Refresh);
            }
            AUTOSTART => {
                if let Err(error) = set_autostart(!autostart_enabled()) {
                    unsafe {
                        MessageBoxW(
                            hwnd,
                            wide(&error).as_ptr(),
                            wide("M3 V2 电量监视器").as_ptr(),
                            MB_OK | MB_ICONERROR,
                        )
                    };
                }
            }
            EXIT => {
                unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
            }
            _ => {}
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.notifier.0.hwnd.store(0, Ordering::Release);
        unsafe {
            if self.installed {
                Shell_NotifyIconW(NIM_DELETE, &self.icon_data());
            }
            if !self.icon.is_null() {
                DestroyIcon(self.icon);
            }
        }
    }
}

/// Run this on the main thread. `ready` provides the worker's update endpoint.
pub fn run(
    initial: TraySnapshot,
    commands: Sender<TrayCommand>,
    ready: Sender<TrayNotifier>,
) -> Result<(), String> {
    let class_name = wide("DarmosharkMonitor.TrayWindow");
    let notifier = TrayNotifier(Arc::new(Pending {
        hwnd: AtomicIsize::new(0),
        snapshot: Mutex::new(None),
    }));
    let mut state = Box::new(State {
        hwnd: null_mut(),
        icon: null_mut(),
        installed: false,
        version4: false,
        taskbar_created: unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) },
        snapshot: initial,
        notifier,
        commands,
    });
    let instance = unsafe { GetModuleHandleW(null()) };
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        lpszClassName: class_name.as_ptr(),
        ..unsafe { zeroed() }
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        return Err(format!(
            "无法创建托盘窗口：{}",
            std::io::Error::last_os_error()
        ));
    }
    // A hidden top-level window receives the TaskbarCreated broadcast. A
    // message-only window would miss Explorer restarts.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            (&mut *state as *mut State).cast(),
        )
    };
    if hwnd.is_null() {
        let error = std::io::Error::last_os_error();
        unsafe { UnregisterClassW(class_name.as_ptr(), instance) };
        return Err(format!("无法创建托盘窗口：{error}"));
    }
    state.hwnd = hwnd;
    state
        .notifier
        .0
        .hwnd
        .store(hwnd as isize, Ordering::Release);
    unsafe { state.publish() };
    let _ = ready.send(state.notifier.clone());
    let mut message: MSG = unsafe { zeroed() };
    let result = loop {
        let outcome = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if outcome == 0 {
            break Ok(());
        }
        if outcome < 0 {
            break Err(format!(
                "托盘消息循环失败：{}",
                std::io::Error::last_os_error()
            ));
        }
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    };
    state.notifier.0.hwnd.store(0, Ordering::Release);
    unsafe {
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
    }
    drop(state);
    unsafe { UnregisterClassW(class_name.as_ptr(), instance) };
    result
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize) };
    }
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut State;
    if pointer.is_null() {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    let state = unsafe { &mut *pointer };
    if state.taskbar_created != 0 && message == state.taskbar_created {
        state.installed = false;
        unsafe { state.publish() };
        return 0;
    }
    match message {
        UPDATE => {
            let next = state
                .notifier
                .0
                .snapshot
                .lock()
                .ok()
                .and_then(|mut pending| pending.take());
            if let Some(next) = next
                && next != state.snapshot
            {
                state.snapshot = next;
                unsafe { state.publish() };
            }
            0
        }
        TRAY_EVENT => {
            let event = (lparam as u32) & 0xffff;
            let show = if state.version4 {
                event == NIN_SELECT || event == NIN_KEYSELECT || event == WM_CONTEXTMENU
            } else {
                event == WM_LBUTTONUP || event == WM_RBUTTONUP
            };
            if show {
                // TrackPopupMenu runs a nested message loop. Clone the inputs
                // so that no State reference is held while it dispatches UPDATE.
                let snapshot = state.snapshot.clone();
                let commands = state.commands.clone();
                unsafe { State::show_menu(hwnd, snapshot, commands) };
            }
            0
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED => {
            unsafe { state.publish() };
            0
        }
        WM_POWERBROADCAST
            if wparam == PBT_APMRESUMEAUTOMATIC as usize
                || wparam == PBT_APMRESUMESUSPEND as usize =>
        {
            let _ = state.commands.send(TrayCommand::Reconnect);
            1
        }
        WM_DEVICECHANGE if wparam == DBT_DEVNODES_CHANGED as usize => {
            let _ = state.commands.send(TrayCommand::Reconnect);
            0
        }
        WM_TIMER if wparam == RETRY_TIMER => {
            unsafe { state.publish() };
            0
        }
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            state.notifier.0.hwnd.store(0, Ordering::Release);
            unsafe {
                KillTimer(hwnd, RETRY_TIMER);
                if state.installed {
                    Shell_NotifyIconW(NIM_DELETE, &state.icon_data());
                }
            }
            state.installed = false;
            let _ = state.commands.send(TrayCommand::Quit);
            unsafe { PostQuitMessage(0) };
            0
        }
        WM_NCDESTROY => unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, message, wparam, lparam)
        },
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(Some(0)).collect()
}

fn tooltip(snapshot: &TraySnapshot) -> String {
    let state = if snapshot.charging {
        "正在充电"
    } else {
        snapshot.status.as_str()
    };
    let label = match snapshot.percent {
        Some(percent) => format!("M3 V2 · {}%", percent.min(100)),
        None => "M3 V2".into(),
    };
    if state.is_empty() {
        label
    } else {
        format!("{label}\n{state}")
    }
}

fn startup_command() -> Option<Vec<u16>> {
    let executable = std::env::current_exe().ok()?;
    let mut command = vec![b'"' as u16];
    command.extend(executable.as_os_str().encode_wide());
    command.extend([b'"' as u16, 0]);
    Some(command)
}

fn autostart_enabled() -> bool {
    let Some(expected) = startup_command() else {
        return false;
    };
    let mut stored = vec![0u16; 32_768];
    let mut bytes = (stored.len() * 2) as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            wide(RUN_NAME).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            stored.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if code != ERROR_SUCCESS {
        return false;
    }
    stored.truncate(bytes as usize / 2);
    stored == expected
}

fn set_autostart(enabled: bool) -> Result<(), String> {
    let mut key = null_mut();
    let code = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            null(),
            &mut key,
            null_mut(),
        )
    };
    if code != ERROR_SUCCESS {
        return Err(format!("无法修改开机启动设置（Windows 错误 {code}）。"));
    }
    let code = if enabled {
        match startup_command() {
            Some(command) => unsafe {
                RegSetValueExW(
                    key,
                    wide(RUN_NAME).as_ptr(),
                    0,
                    REG_SZ,
                    command.as_ptr().cast(),
                    (command.len() * 2) as u32,
                )
            },
            None => {
                unsafe { RegCloseKey(key) };
                return Err("无法确定程序所在位置。".into());
            }
        }
    } else {
        unsafe { RegDeleteValueW(key, wide(RUN_NAME).as_ptr()) }
    };
    unsafe { RegCloseKey(key) };
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("无法修改开机启动设置（Windows 错误 {code}）。"))
    }
}

fn light_taskbar() -> bool {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").as_ptr(),
            wide("SystemUsesLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    code == ERROR_SUCCESS && value != 0
}

/// A 32-bit premultiplied-alpha bitmap, with 4x antialiasing. Icons are
/// recreated only when their displayed state or the Windows theme changes.
unsafe fn battery_icon(snapshot: &TraySnapshot, light: bool) -> HICON {
    const SIZE: usize = 32;
    let unknown = snapshot.percent.is_none();
    let low = snapshot.percent.is_some_and(|percent| percent < 10);
    let ink = if unknown {
        [142u8, 142, 142]
    } else if low {
        if light { [218, 43, 57] } else { [255, 91, 103] }
    } else if snapshot.charging {
        if light { [9, 143, 83] } else { [67, 214, 142] }
    } else if light {
        [32, 32, 32]
    } else {
        [245, 245, 245]
    };
    let mut pixels = vec![0u8; SIZE * SIZE * 4];
    let percent = snapshot.percent.unwrap_or(0).min(100);
    // Keep a nonzero charge visible after Windows scales this to 16 px.
    let fill_height = if percent == 0 {
        0.0
    } else {
        (10.0 * f64::from(percent) / 100.0).max(2.0)
    };
    let filled_from = 25.5 - fill_height;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let mut channels = [0u32; 4];
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = (x as f64 + (sx as f64 + 0.5) / 4.0 - 16.0) / 1.12 + 16.0;
                    let py = (y as f64 + (sy as f64 + 0.5) / 4.0 - 16.0) / 1.07 + 16.0;
                    let outer = mouse_shape(px, py, 0.0);
                    let inner = mouse_shape(px, py, 2.1);
                    let chamber = mouse_shape(px, py, 3.6) && (15.5..25.5).contains(&py);
                    let fill = !unknown && percent != 0 && chamber && py >= filled_from;
                    let seam = outer && (15.2..16.8).contains(&px) && (3.0..13.0).contains(&py);
                    let wheel = rounded_rectangle(px, py, 14.2, 6.0, 17.8, 11.5, 1.7);
                    let wheel_clearance = rounded_rectangle(px, py, 12.8, 4.6, 19.2, 12.9, 2.8);
                    let slash = unknown && chamber && (py - (32.0 - px * 0.75)).abs() < 1.2;
                    let bolt = snapshot.charging
                        && polygon_contains(
                            px,
                            py,
                            &[
                                (17.5, 15.8),
                                (11.9, 22.4),
                                (15.8, 22.4),
                                (14.1, 28.0),
                                (21.0, 20.2),
                                (17.0, 20.2),
                            ],
                        );
                    // Cut the bolt out of the fill so every state uses one ink color.
                    let color = if bolt {
                        (!fill).then_some(ink)
                    } else if wheel
                        || fill
                        || (outer && !inner)
                        || slash
                        || (seam && !wheel_clearance)
                    {
                        Some(ink)
                    } else {
                        None
                    };
                    if let Some(color) = color {
                        channels[0] += u32::from(color[2]);
                        channels[1] += u32::from(color[1]);
                        channels[2] += u32::from(color[0]);
                        channels[3] += 255;
                    }
                }
            }
            let base = (y * SIZE + x) * 4;
            for (destination, value) in pixels[base..base + 4].iter_mut().zip(channels) {
                *destination = (value / 16) as u8;
            }
        }
    }
    let mut info: BITMAPINFO = unsafe { zeroed() };
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = SIZE as i32;
    info.bmiHeader.biHeight = -(SIZE as i32);
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    let mut bits = null_mut();
    let color_bitmap =
        unsafe { CreateDIBSection(null_mut(), &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
    if color_bitmap.is_null() {
        return null_mut();
    }
    unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), pixels.len()) };
    let mask = [0u8; SIZE * SIZE / 8];
    let mask_bitmap = unsafe { CreateBitmap(SIZE as i32, SIZE as i32, 1, 1, mask.as_ptr().cast()) };
    if mask_bitmap.is_null() {
        unsafe { DeleteObject(color_bitmap) };
        return null_mut();
    }
    let icon_info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bitmap,
        hbmColor: color_bitmap,
    };
    let icon = unsafe { CreateIconIndirect(&icon_info) };
    unsafe {
        DeleteObject(mask_bitmap);
        DeleteObject(color_bitmap);
    }
    icon
}

/// A narrower button end and a broader palm end identify a mouse at 16 px.
fn mouse_shape(x: f64, y: f64, inset: f64) -> bool {
    let distance = (x - 16.0).abs();
    let radius = 10.0 - inset;
    if y < 2.0 + inset || y >= 30.0 - inset {
        return false;
    }
    let half_width = if y < 12.0 {
        (10.0 - inset) * (1.0 - ((y - 12.0) / radius).powi(2)).max(0.0).sqrt()
    } else if y <= 20.0 {
        10.0 + (y - 12.0) / 8.0 - inset
    } else {
        (11.0 - inset) * (1.0 - ((y - 20.0) / radius).powi(2)).max(0.0).sqrt()
    };
    distance <= half_width
}

fn rounded_rectangle(
    x: f64,
    y: f64,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    radius: f64,
) -> bool {
    if x < left || x >= right || y < top || y >= bottom {
        return false;
    }
    let cx = x.clamp(left + radius, right - radius);
    let cy = y.clamp(top + radius, bottom - radius);
    (x - cx).powi(2) + (y - cy).powi(2) <= radius * radius
}

fn polygon_contains(x: f64, y: f64, points: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let mut previous = points.len() - 1;
    for current in 0..points.len() {
        let (ax, ay) = points[current];
        let (bx, by) = points[previous];
        if (ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax {
            inside = !inside;
        }
        previous = current;
    }
    inside
}
