//! Explicit, one-shot hardware verification; never runs during normal startup.
use crate::{
    hid, monitor,
    protocol::{self, Event},
};
use std::{
    fmt::Write,
    path::Path,
    time::{Duration, Instant},
};
use windows_sys::Win32::{Foundation::WAIT_OBJECT_0, System::Threading::WaitForSingleObject};

pub fn save(path: &Path) -> Result<(), String> {
    let mut log = String::from("Darmoshark Monitor diagnostic (read-only status queries)\n");
    let devices = hid::enumerate()?;
    for device in devices.iter().filter(|d| monitor::is_target(d)) {
        let _ = writeln!(
            log,
            "Device {:04X}:{:04X} usage={:04X}/{:04X} in={} out={} feature={} {}",
            device.vendor_id,
            device.product_id,
            device.usage_page,
            device.usage,
            device.input_len,
            device.output_len,
            device.feature_len,
            device.product
        );
    }
    if let Some(device) = devices
        .iter()
        .filter(|d| monitor::is_target(d))
        .min_by_key(|d| d.product_id == protocol::RECEIVER_PRODUCT_ID)
    {
        match inspect(device, &mut log) {
            Ok(()) => {}
            Err(error) => {
                let _ = writeln!(log, "Error: {error}");
            }
        }
    } else {
        log.push_str("No supported device detected.\n");
    }
    std::fs::write(path, log).map_err(|e| format!("无法写入诊断结果：{e}"))
}

fn inspect(device: &hid::Device, log: &mut String) -> Result<(), String> {
    let mut session = hid::Session::open(device)?;
    if device.product_id == protocol::RECEIVER_PRODUCT_ID {
        let identity = exchange(&mut session, protocol::identity_query(), log, |e| {
            matches!(e, Event::Identity { .. })
        })?;
        if !matches!(
            identity,
            Event::Identity {
                online: true,
                vendor_id: protocol::VENDOR_ID,
                product_id: protocol::MOUSE_PRODUCT_ID
            }
        ) {
            return Err("The receiver does not report an online M3 V2.".into());
        }
    }
    let version = match exchange(&mut session, protocol::protocol_query(), log, |e| {
        matches!(e, Event::Protocol { .. })
    }) {
        Ok(Event::Protocol { version }) => version,
        _ => 1,
    };
    let battery = exchange(&mut session, protocol::battery_query(version), log, |e| {
        matches!(e, Event::Battery { .. })
    })?;
    if let Event::Battery { percent, charging } = battery {
        let _ = writeln!(
            log,
            "Battery: {percent}%, charging={charging}, protocol={version}"
        );
    }
    Ok(())
}

fn exchange(
    session: &mut hid::Session,
    query: (u8, Vec<u8>),
    log: &mut String,
    accept: impl Fn(&Event) -> bool,
) -> Result<Event, String> {
    let _ = writeln!(log, "TX report={:02X} command={:02X}", query.0, query.1[0]);
    session.write_report(query.0, &query.1)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let millis = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        if unsafe { WaitForSingleObject(session.input_event(), millis) } != WAIT_OBJECT_0 {
            break;
        }
        let report = session.take_report()?;
        let _ = writeln!(log, "RX {report:02X?}");
        if let Some(event) = protocol::parse(&report) {
            let _ = writeln!(log, "Parsed {event:?}");
            if accept(&event) {
                return Ok(event);
            }
        }
    }
    Err("Status response timed out.".into())
}
