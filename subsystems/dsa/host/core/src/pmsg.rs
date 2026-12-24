//! Android's log lines as its liblog writes them to `/dev/pmsg0`, which is what is left of them
//! after a crash: read for a person, and cut to size for the next boot.
//!
//! Each line is a record: a header (`l`, the length of all of it, the user and the process), a
//! second one (the log buffer, the thread and the time) and the message, all little endian and
//! with nothing between. Many programs write at once and a ring drops the oldest bytes, so there
//! may be parts of records in between: whatever is not a whole record is passed over.

use std::fmt::Write;
use std::ops::Range;
use std::time::{Duration, UNIX_EPOCH};

use crate::console_log::utc_timestamp;

const MAGIC: u8 = b'l';
const FIRST: usize = 7;
const SECOND: usize = 11;
const HEADERS: usize = FIRST + SECOND;
/// The most a message has.
const MESSAGE: usize = 4068;

/// The log buffers, by the numbers liblog gives them.
const BUFFERS: [&str; 8] = [
    "main", "radio", "events", "system", "crash", "stats", "security", "kernel",
];
/// Those whose messages are not text: a tag's number and values.
const EVENTS: [u8; 2] = [2, 6];
/// What statistics are made of, for a program and not a person.
const STATS: u8 = 5;
/// The letter of each priority, from the lowest a line has.
const PRIORITIES: [char; 8] = ['?', '?', 'V', 'D', 'I', 'W', 'E', 'F'];

struct Record<'a> {
    user: u16,
    process: u16,
    thread: u16,
    buffer: u8,
    seconds: u32,
    nanoseconds: u32,
    message: &'a [u8],
}

/// The record at the start of `bytes` and its length, when there is a whole one.
fn record(bytes: &[u8]) -> Option<(Record<'_>, usize)> {
    let half = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let word = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    if *bytes.first()? != MAGIC {
        return None;
    }
    let length = usize::from(half(1)?);
    if !(HEADERS + 1..=HEADERS + MESSAGE).contains(&length) {
        return None;
    }
    let record = Record {
        user: half(3)?,
        process: half(5)?,
        buffer: bytes[FIRST..].first().copied()?,
        thread: half(8)?,
        seconds: word(10)?,
        nanoseconds: word(14)?,
        message: bytes.get(HEADERS..length)?,
    };
    let text = !EVENTS.contains(&record.buffer) && record.buffer != STATS;
    let known = usize::from(record.buffer) < BUFFERS.len()
        && record.nanoseconds < 1_000_000_000
        && (!text || (2..8).contains(&record.message[0]));
    known.then_some((record, length))
}

/// Where the whole records of `bytes` are, in order.
fn places(bytes: &[u8]) -> impl Iterator<Item = (Range<usize>, Record<'_>)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        while at < bytes.len() {
            match record(&bytes[at..]) {
                Some((record, length)) => {
                    let place = at..at + length;
                    at = place.end;
                    return Some((place, record));
                }
                None => at += 1,
            }
        }
        None
    })
}

/// The newest whole records of `bytes` that fit in `room` bytes.
pub fn newest(bytes: &[u8], room: usize) -> &[u8] {
    let from = places(bytes)
        .map(|(place, _)| place.start)
        .find(|start| bytes.len() - start <= room);
    &bytes[from.unwrap_or(bytes.len())..]
}

/// The lines of `bytes` for a person, in the order they were written: the time (UTC), the buffer,
/// the user, the process and the thread, and then the priority, the tag and the message.
pub fn text(bytes: &[u8]) -> String {
    let mut text = String::new();
    for (_, record) in places(bytes) {
        let time = UNIX_EPOCH + Duration::from_secs(record.seconds.into());
        let time = utc_timestamp(time);
        let before = format!(
            "{}.{:03}Z {} {} {} {}",
            time.trim_end_matches('Z'),
            record.nanoseconds / 1_000_000,
            BUFFERS[usize::from(record.buffer)],
            record.user,
            record.process,
            record.thread,
        );
        if EVENTS.contains(&record.buffer) {
            let _ = writeln!(text, "{before} {}", event(record.message));
        } else if record.buffer == STATS {
            let _ = writeln!(text, "{before} {} bytes", record.message.len());
        } else {
            let (priority, rest) = record.message.split_first().unwrap_or((&0, &[]));
            let priority = PRIORITIES[usize::from(priority & 7)];
            let mut parts = rest.splitn(2, |&byte| byte == 0);
            let tag = String::from_utf8_lossy(parts.next().unwrap_or_default());
            let message = parts.next().unwrap_or_default();
            let end = message.iter().position(|&byte| byte == 0);
            let message = String::from_utf8_lossy(&message[..end.unwrap_or(message.len())]);
            for line in message.trim_end_matches('\n').split('\n') {
                let _ = writeln!(text, "{before} {priority} {tag}: {line}");
            }
        }
    }
    text
}

/// An event's message: the number of its tag, and its values.
fn event(message: &[u8]) -> String {
    let Some((tag, mut rest)) = message.split_first_chunk::<4>() else {
        return "cut off".to_owned();
    };
    let mut text = format!("[{}] ", u32::from_le_bytes(*tag));
    if values(&mut rest, &mut text, 0).is_none() {
        text.push_str(" (cut off)");
    }
    text
}

/// Writes the value `rest` begins with. None when it ends before the value does.
fn values(rest: &mut &[u8], text: &mut String, depth: usize) -> Option<()> {
    fn take<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
        let (taken, after) = rest.split_first_chunk::<N>()?;
        *rest = after;
        Some(*taken)
    }
    let [kind] = take(rest)?;
    let _ = match kind {
        0 => write!(text, "{}", i32::from_le_bytes(take(rest)?)),
        1 => write!(text, "{}", i64::from_le_bytes(take(rest)?)),
        4 => write!(text, "{}", f32::from_le_bytes(take(rest)?)),
        2 => {
            let length = u32::from_le_bytes(take(rest)?) as usize;
            let string = rest.get(..length)?;
            *rest = &rest[length..];
            write!(text, "{}", String::from_utf8_lossy(string).escape_debug())
        }
        // liblog lets no list go deeper.
        3 if depth < 8 => {
            let [count] = take(rest)?;
            text.push('[');
            for at in 0..count {
                if at > 0 {
                    text.push(',');
                }
                values(rest, text, depth + 1)?;
            }
            text.push(']');
            Ok(())
        }
        _ => return None,
    };
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(buffer: u8, message: &[u8]) -> Vec<u8> {
        let mut bytes = vec![MAGIC];
        bytes.extend(((HEADERS + message.len()) as u16).to_le_bytes());
        bytes.extend(10123u16.to_le_bytes());
        bytes.extend(4000u16.to_le_bytes());
        bytes.push(buffer);
        bytes.extend(4001u16.to_le_bytes());
        bytes.extend(1_792_266_425u32.to_le_bytes());
        bytes.extend(7_000_000u32.to_le_bytes());
        bytes.extend(message);
        bytes
    }

    #[test]
    fn fr21_androids_last_lines_are_read_as_liblog_wrote_them() {
        let mut bytes = line(0, b"\x04Tag\0hello\nthere\0");
        bytes.extend(line(4, b"\x06AndroidRuntime\0FATAL\0"));
        // am_crash-like: a list of a number, a long and a string.
        let mut event = 30039u32.to_le_bytes().to_vec();
        event.extend([3, 3, 0]);
        event.extend(7i32.to_le_bytes());
        event.push(1);
        event.extend((-1i64).to_le_bytes());
        event.extend([2, 3, 0, 0, 0]);
        event.extend(b"a.b");
        bytes.extend(line(2, &event));
        let time = "2026-10-17T19:47:05.007Z";
        let expected = format!(
            "{time} main 10123 4000 4001 I Tag: hello\n\
             {time} main 10123 4000 4001 I Tag: there\n\
             {time} crash 10123 4000 4001 E AndroidRuntime: FATAL\n\
             {time} events 10123 4000 4001 [30039] [7,-1,a.b]\n"
        );
        assert_eq!(text(&bytes), expected);
        // A ring that went round begins in the middle of a record, and two that were written at
        // once leave a piece between.
        let mut cut = bytes[9..].to_vec();
        cut.splice(0..0, *b"lll");
        let after = expected.split_once("there\n").unwrap().1;
        assert_eq!(text(&cut), after);
    }

    #[test]
    fn fr21_the_newest_whole_lines_fit_in_the_room_for_the_next_boot() {
        let one = line(0, b"\x04Tag\0one\0");
        let bytes = [&one[..], &one, &one].concat();
        assert_eq!(newest(&bytes, bytes.len()), bytes);
        assert_eq!(newest(&bytes, bytes.len() - 1), [&one[..], &one].concat());
        assert_eq!(newest(&bytes, one.len() - 1), b"");
        assert_eq!(newest(b"no record", 100), b"");
    }

    #[test]
    fn fr21_nfr5_no_bytes_of_a_broken_guest_stop_the_reading() {
        let whole = line(2, &[0, 0, 0, 0, 3, 200, 3, 200, 2, 255, 255, 255, 255]);
        for end in 0..=whole.len() {
            text(&whole[..end]);
        }
        let mut seed = 1u32;
        let noise: Vec<u8> = (0..65536)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                match seed >> 28 {
                    0 => MAGIC,
                    _ => (seed >> 16) as u8,
                }
            })
            .collect();
        text(&noise);
        newest(&noise, 1000);
    }
}
