//! On-disk record format (newline-delimited JSON, one record per line).
//!
//! ```text
//! {"v":1,"kind":"hdr","wall_ns_at_mono0":..,"pid":..}                 first line of every file
//! {"v":1,"conn":3,"seq":42,"mono_ns":..,"wall_ns":..,"kind":"msg","enc":"utf8","payload":"<raw frame text>"}
//! ```
//!
//! * `payload` is the venue's frame, byte for byte, as a JSON string
//!   (`enc: "utf8"`) or base64 (`enc: "b64"`, for binary or non-UTF-8 frames).
//!   It is never parsed here, so a parser bug can never lose data.
//! * `seq` is assigned at receive time, *before* the channel. A dropped
//!   record therefore leaves a hole in `seq`; drops are visible on disk.
//! * `mono_ns` counts from process start; the header's `wall_ns_at_mono0`
//!   ties it to wall-clock time.

use base64::{display::Base64Display, engine::general_purpose::STANDARD};
use bytes::Bytes;
use std::io::{self, Write};

pub const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A venue data frame.
    Msg,
    /// The venue's heartbeat reply (`PONG`).
    Pong,
    /// A control record written by us (connect, disconnect, gap, ...).
    Ctl,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Msg => "msg",
            Kind::Pong => "pong",
            Kind::Ctl => "ctl",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "msg" => Some(Kind::Msg),
            "pong" => Some(Kind::Pong),
            "ctl" => Some(Kind::Ctl),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub conn_id: u32,
    pub seq: u64,
    pub mono_ns: u64,
    pub wall_ns: u64,
    pub kind: Kind,
    /// True if the venue sent a binary frame (always stored as base64).
    pub binary: bool,
    /// Cheap to clone and moves from the socket buffer without a copy.
    pub payload: Bytes,
}

impl Record {
    /// Append this record as one line (including the trailing `\n`) to `out`.
    /// On error `out` is left exactly as it was.
    pub fn write_ndjson(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let start = out.len();
        let r = self.write_inner(out);
        if r.is_err() {
            out.truncate(start);
        }
        r
    }

    fn write_inner(&self, out: &mut Vec<u8>) -> io::Result<()> {
        write!(
            out,
            "{{\"v\":{},\"conn\":{},\"seq\":{},\"mono_ns\":{},\"wall_ns\":{},\"kind\":\"{}\",",
            FORMAT_VERSION,
            self.conn_id,
            self.seq,
            self.mono_ns,
            self.wall_ns,
            self.kind.as_str()
        )?;
        let text = if self.binary { None } else { std::str::from_utf8(&self.payload).ok() };
        match text {
            Some(s) => {
                out.extend_from_slice(b"\"enc\":\"utf8\",\"payload\":");
                serde_json::to_writer(&mut *out, s).map_err(io::Error::other)?;
            }
            None => {
                write!(
                    out,
                    "\"enc\":\"b64\",\"payload\":\"{}\"",
                    Base64Display::new(&self.payload, &STANDARD)
                )?;
            }
        }
        out.extend_from_slice(b"}\n");
        Ok(())
    }
}

/// The first line of every capture file.
pub fn write_header(out: &mut Vec<u8>, wall_ns_at_mono0: u64, pid: u32) -> io::Result<()> {
    writeln!(
        out,
        "{{\"v\":{FORMAT_VERSION},\"kind\":\"hdr\",\"wall_ns_at_mono0\":{wall_ns_at_mono0},\"pid\":{pid}}}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(kind: Kind, binary: bool, payload: &[u8]) -> Record {
        Record {
            conn_id: 3,
            seq: 42,
            mono_ns: 1_000,
            wall_ns: 1_797_062_468_047_000_000,
            kind,
            binary,
            payload: Bytes::copy_from_slice(payload),
        }
    }

    fn line(r: &Record) -> String {
        let mut v = Vec::new();
        r.write_ndjson(&mut v).unwrap();
        String::from_utf8(v).unwrap()
    }

    #[test]
    fn exact_bytes_for_a_text_record() {
        let l = line(&rec(Kind::Msg, false, br#"{"event_type":"book"}"#));
        assert_eq!(
            l,
            "{\"v\":1,\"conn\":3,\"seq\":42,\"mono_ns\":1000,\"wall_ns\":1797062468047000000,\
             \"kind\":\"msg\",\"enc\":\"utf8\",\"payload\":\"{\\\"event_type\\\":\\\"book\\\"}\"}\n"
        );
    }

    #[test]
    fn one_record_is_exactly_one_line_even_with_newlines_in_payload() {
        let l = line(&rec(Kind::Msg, false, b"a\nb\r\nc\t\"d\"\\"));
        assert_eq!(l.matches('\n').count(), 1, "{l:?}");
        let v: serde_json::Value = serde_json::from_str(l.trim_end()).unwrap();
        assert_eq!(v["payload"], "a\nb\r\nc\t\"d\"\\");
    }

    #[test]
    fn unicode_roundtrips() {
        let s = "héllo ✓ 日本 \u{2028}";
        let l = line(&rec(Kind::Msg, false, s.as_bytes()));
        let v: serde_json::Value = serde_json::from_str(l.trim_end()).unwrap();
        assert_eq!(v["payload"], s);
    }

    #[test]
    fn binary_and_invalid_utf8_become_base64() {
        for r in [rec(Kind::Msg, true, b"hi"), rec(Kind::Msg, false, &[0xff, 0xfe, 0x00])] {
            let l = line(&r);
            assert!(l.contains("\"enc\":\"b64\""), "{l}");
        }
        assert!(line(&rec(Kind::Msg, true, b"hi")).contains("\"payload\":\"aGk=\""));
    }

    #[test]
    fn pong_and_ctl_kinds_are_tagged() {
        assert!(line(&rec(Kind::Pong, false, b"PONG")).contains("\"kind\":\"pong\""));
        assert!(line(&rec(Kind::Ctl, false, b"{}")).contains("\"kind\":\"ctl\""));
    }

    #[test]
    fn empty_payload_is_valid() {
        let l = line(&rec(Kind::Msg, false, b""));
        assert!(l.contains("\"payload\":\"\""));
    }

    #[test]
    fn header_is_one_json_line() {
        let mut v = Vec::new();
        write_header(&mut v, 123, 9).unwrap();
        let s = String::from_utf8(v).unwrap();
        assert_eq!(s, "{\"v\":1,\"kind\":\"hdr\",\"wall_ns_at_mono0\":123,\"pid\":9}\n");
    }

    #[test]
    fn appends_without_disturbing_existing_bytes() {
        let mut v = b"keep".to_vec();
        rec(Kind::Msg, false, b"x").write_ndjson(&mut v).unwrap();
        assert!(v.starts_with(b"keep{"));
    }
}
