//! KC/Telink read-only status messages used by the official M3 V2 web panel.
//! `parse` receives a Windows HID report INCLUDING its report-ID byte.
//! Query helpers return (report ID, payload), with the report ID EXCLUDED
//! from the payload. The HID transport pads each write to its declared size.

pub const VENDOR_ID: u16 = 0x0BDA;
pub const MOUSE_PRODUCT_ID: u16 = 0xFFEA;
pub const RECEIVER_PRODUCT_ID: u16 = 0xFFE0;
pub const CONTROL_USAGE_PAGE: u16 = 0xFFC1;
pub const CONTROL_USAGE: u16 = 1;
pub const REQUEST_REPORT_ID: u8 = 0xB5;
pub const EXTENDED_REQUEST_REPORT_ID: u8 = 0xB3;
const RESPONSE_REPORT_IDS: [u8; 2] = [0xB6, 0xB4];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Identity {
        online: bool,
        vendor_id: u16,
        product_id: u16,
    },
    Protocol {
        version: u8,
    },
    Battery {
        percent: u8,
        charging: bool,
    },
    Sleep {
        awake: bool,
    },
}

/// Interpret only the vendor status response reports, never mouse input.
pub fn parse(report: &[u8]) -> Option<Event> {
    let (&report_id, payload) = report.split_first()?;
    if !RESPONSE_REPORT_IDS.contains(&report_id) {
        return None;
    }
    match *payload.first()? {
        0x03 if payload.len() >= 7 => Some(Event::Identity {
            online: payload[1] != 0 && payload[6] != 0,
            vendor_id: u16::from_le_bytes([payload[2], payload[3]]),
            product_id: u16::from_le_bytes([payload[4], payload[5]]),
        }),
        0x02 if payload.len() >= 3 => {
            let version = u16::from_le_bytes([payload[1], payload[2]]);
            // The panel supports versions 1..=4 and caps newer versions at 4.
            (version != 0).then_some(Event::Protocol {
                version: version.min(4) as u8,
            })
        }
        0x05 | 0x06 if payload.len() >= 20 => {
            let packed = payload[19];
            let percent = packed & 0x7F;
            (percent <= 100).then_some(Event::Battery {
                percent,
                charging: packed & 0x80 != 0,
            })
        }
        0xE2 if payload.len() >= 5 => {
            // For wireless mode (1), 0 and 2 mean disconnected/asleep.
            // Sleep takes priority over an old battery carried in this packet.
            if payload[1] == 1 && matches!(payload[2], 0 | 2) {
                return Some(Event::Sleep { awake: false });
            }
            let state = payload[3];
            let percent = payload[4];
            if state <= 3 && percent <= 100 {
                Some(Event::Battery {
                    percent,
                    charging: matches!(state, 1 | 3),
                })
            } else if state == 0xFF && percent == 0xFF {
                // This sentinel carries connection state without a battery.
                Some(Event::Sleep { awake: true })
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn identity_query() -> (u8, Vec<u8>) {
    query(REQUEST_REPORT_ID, 0x03, 20)
}

pub fn protocol_query() -> (u8, Vec<u8>) {
    query(REQUEST_REPORT_ID, 0x02, 20)
}

/// Base-info read containing the packed battery field at payload byte 19.
/// Unknown/unnegotiated versions use the panel's version-1 fallback.
pub fn battery_query(version: u8) -> (u8, Vec<u8>) {
    match version {
        2 => query(EXTENDED_REQUEST_REPORT_ID, 0x05, 20),
        3 => query(EXTENDED_REQUEST_REPORT_ID, 0x06, 20),
        4.. => query(EXTENDED_REQUEST_REPORT_ID, 0x06, 63),
        _ => query(REQUEST_REPORT_ID, 0x05, 63),
    }
}

fn query(report_id: u8, command: u8, length: usize) -> (u8, Vec<u8>) {
    let mut payload = vec![0; length];
    payload[0] = command;
    (report_id, payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_m3_v2_receiver_identity() {
        let report = [0xB6, 0x03, 0x01, 0xDA, 0x0B, 0xEA, 0xFF, 0x01];
        assert_eq!(
            parse(&report),
            Some(Event::Identity {
                online: true,
                vendor_id: VENDOR_ID,
                product_id: MOUSE_PRODUCT_ID,
            })
        );
        let mut offline = report;
        offline[7] = 0;
        assert!(matches!(
            parse(&offline),
            Some(Event::Identity { online: false, .. })
        ));
    }

    #[test]
    fn parses_real_full_battery_response() {
        // Read from the user's receiver using the panel's report-B5 command 05.
        let report = [
            0xB6, 0x05, 0x00, 0x30, 0x30, 0x00, 0x40, 0x06, 0x40, 0x06, 0x40, 0x06, 0x40, 0x06,
            0x40, 0x06, 0x95, 0x01, 0x04, 0x28, 0x64,
        ];
        assert_eq!(
            parse(&report),
            Some(Event::Battery {
                percent: 100,
                charging: false
            })
        );
    }

    #[test]
    fn packed_battery_accepts_boundaries_and_charging_but_rejects_invalid_data() {
        let mut report = [0u8; 21];
        report[0] = 0xB4;
        report[1] = 0x06;
        for percent in [0, 9, 10, 100] {
            for charging in [false, true] {
                report[20] = percent | if charging { 0x80 } else { 0 };
                assert_eq!(parse(&report), Some(Event::Battery { percent, charging }));
            }
        }
        for invalid in [101, 127, 229, 255] {
            report[20] = invalid;
            assert_eq!(parse(&report), None);
        }
    }

    #[test]
    fn unsolicited_updates_decode_charge_states_without_overwriting_missing_battery() {
        for state in 0..=3 {
            assert_eq!(
                parse(&[0xB6, 0xE2, 1, 1, state, 9]),
                Some(Event::Battery {
                    percent: 9,
                    charging: matches!(state, 1 | 3)
                })
            );
        }
        assert_eq!(
            parse(&[0xB6, 0xE2, 1, 1, 0xFF, 0xFF]),
            Some(Event::Sleep { awake: true })
        );
        assert_eq!(parse(&[0xB6, 0xE2, 1, 1, 0, 101]), None);
        assert_eq!(parse(&[0xB6, 0xE2, 1, 1, 0xFF, 20]), None);
    }

    #[test]
    fn sleep_takes_priority_over_cached_battery() {
        for connection in [0, 2] {
            assert_eq!(
                parse(&[0xB6, 0xE2, 1, connection, 0, 100]),
                Some(Event::Sleep { awake: false })
            );
            assert_eq!(
                parse(&[0xB6, 0xE2, 1, connection, 0xFF, 0xFF]),
                Some(Event::Sleep { awake: false })
            );
        }
        // A cable-connected mouse is not asleep just because connect is zero.
        assert_eq!(
            parse(&[0xB6, 0xE2, 0, 0, 1, 20]),
            Some(Event::Battery {
                percent: 20,
                charging: true
            })
        );
    }

    #[test]
    fn rejects_truncated_wrong_interface_and_unrelated_reports() {
        for report in [
            &[][..],
            &[0xB6],
            &[0xB6, 3, 1, 0xDA, 0x0B, 0xEA, 0xFF],
            &[0xB6, 2, 1],
            &[0xB6, 0xE2, 1, 1, 0],
            &[0xB6, 5, 0],
            &[0xB6, 0xE5, 1],
            &[0xB5, 3, 1, 0xDA, 0x0B, 0xEA, 0xFF, 1],
            &[1, 0xE2, 1, 1, 0, 50],
        ] {
            assert_eq!(
                parse(report),
                None,
                "unexpected accepted report: {report:02X?}"
            );
        }
    }

    #[test]
    fn protocol_is_little_endian_capped_and_zero_is_invalid() {
        assert_eq!(
            parse(&[0xB6, 2, 1, 0]),
            Some(Event::Protocol { version: 1 })
        );
        assert_eq!(
            parse(&[0xB6, 2, 4, 0]),
            Some(Event::Protocol { version: 4 })
        );
        assert_eq!(
            parse(&[0xB6, 2, 0, 1]),
            Some(Event::Protocol { version: 4 })
        );
        assert_eq!(parse(&[0xB6, 2, 0, 0]), None);
    }

    #[test]
    fn query_helpers_match_official_get_commands() {
        for (version, expected_report, command, length) in [
            (0, 0xB5, 5, 63),
            (1, 0xB5, 5, 63),
            (2, 0xB3, 5, 20),
            (3, 0xB3, 6, 20),
            (4, 0xB3, 6, 63),
            (5, 0xB3, 6, 63),
        ] {
            let (id, payload) = battery_query(version);
            assert_eq!(
                (id, payload[0], payload.len()),
                (expected_report, command, length)
            );
            assert!(payload[1..].iter().all(|byte| *byte == 0));
        }
        assert_eq!(
            (
                identity_query().0,
                identity_query().1[0],
                identity_query().1.len()
            ),
            (0xB5, 3, 20)
        );
        assert_eq!(
            (
                protocol_query().0,
                protocol_query().1[0],
                protocol_query().1.len()
            ),
            (0xB5, 2, 20)
        );
    }
}
