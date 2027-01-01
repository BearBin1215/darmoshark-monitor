use crate::{
    hid,
    protocol::{self, Event},
    tray::{TrayCommand, TrayNotifier, TraySnapshot},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{SystemInformation::GetTickCount, Threading::*},
    UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
};

const NORMAL_INTERVAL: Duration = Duration::from_secs(60);
const CHARGING_INTERVAL: Duration = Duration::from_secs(30);
const RECONNECT_INTERVAL: Duration = Duration::from_secs(15);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);

pub struct Control {
    event: hid::Handle,
    stop: AtomicBool,
    refresh: AtomicBool,
    rescan: AtomicBool,
}

impl Control {
    pub fn new() -> Result<Arc<Self>, String> {
        Ok(Arc::new(Self {
            event: hid::event()?,
            stop: AtomicBool::new(false),
            refresh: AtomicBool::new(false),
            rescan: AtomicBool::new(false),
        }))
    }
    pub fn relay(&self, commands: Receiver<TrayCommand>) {
        for command in commands {
            match command {
                TrayCommand::Refresh => self.refresh.store(true, Ordering::Release),
                TrayCommand::Reconnect => self.rescan.store(true, Ordering::Release),
                TrayCommand::Quit => self.stop.store(true, Ordering::Release),
            }
            unsafe {
                SetEvent(self.event.0);
            }
            if matches!(command, TrayCommand::Quit) {
                return;
            }
        }
        self.stop.store(true, Ordering::Release);
        unsafe {
            SetEvent(self.event.0);
        }
    }
    fn take_refresh(&self) -> bool {
        // Reset first, then consume flags: a racing signal remains set or its flag is observed.
        unsafe {
            ResetEvent(self.event.0);
        }
        self.refresh.swap(false, Ordering::AcqRel)
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

pub fn is_target(device: &hid::Device) -> bool {
    device.vendor_id == protocol::VENDOR_ID
        && matches!(
            device.product_id,
            protocol::RECEIVER_PRODUCT_ID | protocol::MOUSE_PRODUCT_ID
        )
        && device.usage_page == protocol::CONTROL_USAGE_PAGE
        && device.usage == protocol::CONTROL_USAGE
        && device.input_len >= 21
        && device.output_len >= 64
}

pub fn run(control: Arc<Control>, ready: Receiver<TrayNotifier>) {
    let Ok(notifier) = ready.recv() else {
        return;
    };
    while !control.stopped() {
        let devices = match hid::enumerate() {
            Ok(devices) => devices,
            Err(_) => {
                notifier.update(unknown("无法枚举鼠标，稍后自动重试"));
                wait_retry(&control);
                continue;
            }
        };
        // Prefer the wired mouse while its receiver is still plugged in.
        let selected = devices
            .iter()
            .filter(|device| is_target(device))
            .min_by_key(|device| device.product_id == protocol::RECEIVER_PRODUCT_ID);
        match selected {
            Some(device) => match hid::Session::open(device) {
                Ok(mut session) => {
                    let _ = connected(
                        &control,
                        &notifier,
                        &mut session,
                        device.product_id == protocol::RECEIVER_PRODUCT_ID,
                    );
                    if !control.stopped() {
                        notifier.update(unknown("连接已断开，正在重新连接"));
                    }
                }
                Err(_) => notifier.update(unknown("无法打开鼠标接口，稍后自动重试")),
            },
            None => notifier.update(unknown("未检测到 M3 V2 接收器或有线鼠标")),
        }
        if control.rescan.swap(false, Ordering::AcqRel) {
            continue;
        }
        if !control.stopped() {
            wait_retry(&control);
        }
    }
}

fn wait_retry(control: &Control) {
    unsafe {
        WaitForSingleObject(control.event.0, RECONNECT_INTERVAL.as_millis() as u32);
    }
    control.take_refresh();
}

#[derive(Clone, Copy)]
enum Waiting {
    Identity,
    Protocol,
    Battery,
}

fn connected(
    control: &Control,
    notifier: &TrayNotifier,
    session: &mut hid::Session,
    receiver: bool,
) -> Result<(), String> {
    let mut snapshot = unknown("正在读取鼠标状态");
    notifier.update(snapshot.clone());
    let mut version = None;
    let mut identified = !receiver;
    let mut sleeping = false;
    let mut waiting = None;
    let mut next_poll = Instant::now();
    let mut deadline = Instant::now();
    let mut force = true;
    loop {
        if control.stopped() {
            return Ok(());
        }
        if control.take_refresh() {
            force = true;
            next_poll = Instant::now();
            waiting = None;
        }
        if control.stopped() || control.rescan.load(Ordering::Acquire) {
            return Ok(());
        }
        let now = Instant::now();
        if now >= next_poll && waiting.is_none() {
            if !force && !snapshot.charging && user_idle() {
                snapshot.status = "闲置".into();
                notifier.update(snapshot.clone());
                next_poll = now + NORMAL_INTERVAL;
            } else {
                if receiver {
                    send(session, protocol::identity_query())?;
                    waiting = Some(Waiting::Identity);
                } else if let Some(version) = version {
                    send(session, protocol::battery_query(version))?;
                    waiting = Some(Waiting::Battery);
                } else {
                    send(session, protocol::protocol_query())?;
                    waiting = Some(Waiting::Protocol);
                }
                deadline = now + RESPONSE_TIMEOUT;
                force = false;
            }
        }
        if waiting.is_some() && now >= deadline {
            if matches!(waiting, Some(Waiting::Protocol)) {
                version = Some(1);
                send(session, protocol::battery_query(1))?;
                waiting = Some(Waiting::Battery);
                deadline = Instant::now() + RESPONSE_TIMEOUT;
            } else {
                snapshot.charging = false;
                snapshot.status = if snapshot.percent.is_some() {
                    "鼠标未响应 · 显示上次电量"
                } else {
                    "鼠标休眠或未响应"
                }
                .into();
                notifier.update(snapshot.clone());
                waiting = None;
                next_poll = now + NORMAL_INTERVAL;
            }
        }
        let due = if waiting.is_some() {
            deadline
        } else {
            next_poll
        };
        let millis = due
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(60_000) as u32;
        let handles: [HANDLE; 2] = [control.event.0, session.input_event()];
        if control.stopped() || control.rescan.load(Ordering::Acquire) {
            return Ok(());
        }
        match unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, millis) } {
            WAIT_OBJECT_0 => continue,
            value if value == WAIT_OBJECT_0 + 1 => {
                let report = session.take_report()?;
                let Some(event) = protocol::parse(&report) else {
                    continue;
                };
                match event {
                    Event::Identity {
                        online,
                        vendor_id,
                        product_id,
                    } => {
                        identified = online
                            && vendor_id == protocol::VENDOR_ID
                            && product_id == protocol::MOUSE_PRODUCT_ID;
                        if !identified {
                            snapshot = unknown(if online {
                                "接收器连接的鼠标不是 M3 V2"
                            } else {
                                "鼠标未连接或正在休眠"
                            });
                            notifier.update(snapshot.clone());
                            waiting = None;
                            next_poll = Instant::now() + NORMAL_INTERVAL;
                        } else if matches!(waiting, Some(Waiting::Identity)) {
                            sleeping = false;
                            if let Some(version) = version {
                                send(session, protocol::battery_query(version))?;
                                waiting = Some(Waiting::Battery);
                            } else {
                                send(session, protocol::protocol_query())?;
                                waiting = Some(Waiting::Protocol);
                            }
                            deadline = Instant::now() + RESPONSE_TIMEOUT;
                        }
                    }
                    Event::Protocol { version: reported } if identified => {
                        version = Some(reported);
                        if matches!(waiting, Some(Waiting::Protocol)) {
                            send(session, protocol::battery_query(reported))?;
                            waiting = Some(Waiting::Battery);
                            deadline = Instant::now() + RESPONSE_TIMEOUT;
                        }
                    }
                    Event::Battery { percent, charging } if identified => {
                        sleeping = false;
                        snapshot = TraySnapshot {
                            percent: Some(percent),
                            charging,
                            status: if charging {
                                "正在充电"
                            } else if percent < 10 {
                                "电量低"
                            } else {
                                ""
                            }
                            .into(),
                        };
                        notifier.update(snapshot.clone());
                        waiting = None;
                        next_poll = Instant::now()
                            + if charging {
                                CHARGING_INTERVAL
                            } else {
                                NORMAL_INTERVAL
                            };
                    }
                    Event::Sleep { awake } if identified => {
                        if awake && sleeping {
                            next_poll = Instant::now();
                            force = true;
                        }
                        sleeping = !awake;
                        if sleeping {
                            snapshot.charging = false;
                            snapshot.status = "鼠标休眠 · 显示上次电量".into();
                            notifier.update(snapshot.clone());
                            waiting = None;
                            next_poll = Instant::now() + NORMAL_INTERVAL;
                        }
                    }
                    _ => {}
                }
            }
            WAIT_TIMEOUT => {}
            _ => return Err(format!("HID等待失败：{}", std::io::Error::last_os_error())),
        }
    }
}

fn send(session: &hid::Session, query: (u8, Vec<u8>)) -> Result<(), String> {
    session.write_report(query.0, &query.1)
}
fn unknown(status: &str) -> TraySnapshot {
    TraySnapshot {
        percent: None,
        charging: false,
        status: status.into(),
    }
}

fn user_idle() -> bool {
    let mut input = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe {
        GetLastInputInfo(&mut input) != 0 && GetTickCount().wrapping_sub(input.dwTime) >= 120_000
    }
}
