// SPDX-License-Identifier: MIT
//! One Sync pass over one connection, without the SDK. HTTP/1.1 with a
//! strict reply reader: the connection is used again only after a reply that
//! ended exactly where its own length said. Any doubt about it ends the pass:
//! there is no reconnect or transport retry, so the next Sync settles an
//! unknown outcome by reading first.
#![forbid(unsafe_code)]
use core::fmt::Write;
use crate::network_clock::{NetworkTime, parse_http_date_bytes};

const MAX_PATH: usize = 64;
const MAX_HEAD: usize = 16 * 1024;
/// Below one TLS record, so a write is taken whole or not at all. Half a KiB
/// keeps each record's transmit copies small enough to fit the heap's smaller
/// free blocks while they wait for the Hub's ACK: 1 KiB records split the
/// largest block below its floor on silicon, even paced.
const MAX_WRITE: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Done(usize),
    /// Nothing until the peer sends, or takes, more.
    WantRead,
    WantWrite,
    Failed,
    /// `connect` only: TLS itself refused the endpoint.
    Unverified,
}

/// The connection and the pass's clock. No operation here may block, except
/// `wait`, `connect` and `pace`, for at most the time they are given.
pub trait Wire {
    /// Milliseconds before the pass's deadline.
    fn left(&mut self) -> u32;
    /// Monotonic clock in milliseconds for timestamping HTTP `Date:` arrival.
    fn now(&mut self) -> u32;
    /// Open the pass's only connection; the first call begins it.
    fn connect(&mut self, left: u32) -> Step;
    /// The handshake accepted the endpoint.
    fn verified(&self) -> bool;
    /// The kept connection holds nothing to read, so no early bytes or close.
    fn quiet(&mut self) -> bool;
    fn write(&mut self, bytes: &[u8]) -> Step;
    /// Done(0): the peer closed.
    fn read(&mut self, bytes: &mut [u8]) -> Step;
    fn wait(&mut self, step: Step, left: u32);
    /// Give the network stack time to send the record just written before the
    /// request's next one is queued.
    fn pace(&mut self, left: u32);
    /// Also ends a connection that never finished opening. Idempotent.
    fn close(&mut self);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    Deadline,
    Url,
    /// No connection, or it ended before TLS opened for a reason that says
    /// nothing about the endpoint, so nothing was sent.
    Connect,
    /// The endpoint was not accepted, so nothing was sent.
    Unverified,
    /// The peer ended the connection before this request, or an earlier reply
    /// did not allow another one. Nothing of this request was sent.
    Closed,
    /// The connection failed after bytes of this request were offered.
    Transport,
    /// HTTP status and whether the refusal was empty and kept the connection.
    Status(u16, bool),
    Oversize,
}

/// A complete HTTP reply, including a non-success status. Only `length` bytes
/// of the caller's buffer belong to this response.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Response {
    pub status: u16,
    pub length: usize,
}

pub struct Pass<'a, W: Wire> {
    wire: W,
    authority: &'a str,
    open: bool,
    ended: Option<Failure>,
    requests: u32,
    network_time: NetworkTime,
}

impl<'a, W: Wire> Pass<'a, W> {
    /// `authority` is the origin's host and port.
    pub fn new(wire: W, authority: &'a str) -> Self {
        Self { wire, authority, open: false, ended: None, requests: 0, network_time: NetworkTime { seconds: 0, at_ms: 0 } }
    }
    pub fn remaining_ms(&mut self) -> u32 { self.wire.left() }
    pub fn wire(&self) -> &W { &self.wire }
    /// Requests of which at least one byte was offered.
    pub fn requests(&self) -> u32 { self.requests }
    /// Latest valid HTTP `Date:` from a completed reply on this verified pass.
    pub fn network_time(&self) -> NetworkTime { self.network_time }

    /// Authenticate the endpoint before entering a caller's larger work frame.
    /// The first POST still checks that the connected peer is quiet.
    pub fn open(&mut self) -> Result<(), Failure> {
        if let Some(ended) = self.ended { return Err(ended); }
        if self.open { return Ok(()); }
        if let Err(failure) = self.connect() {
            let failure = self.named(failure);
            self.end(failure);
            return Err(failure);
        }
        Ok(())
    }

    /// POST `body` and read the whole reply. Once the connection is closed,
    /// every later call fails and sends nothing.
    pub fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> Result<usize, Failure> {
        let response = self.post_inner(path, body, reply, false)?;
        if response.status == 200 { Ok(response.length) } else { Err(Failure::Status(response.status, self.ended.is_none())) }
    }

    /// Read a bounded, fully framed body even for a non-success status. Callers
    /// must judge `status` before interpreting the body as an operation result.
    /// Partial replies fail; they never yield a status or usable body length.
    pub fn post_response(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> Result<Response, Failure> {
        self.post_inner(path, body, reply, true)
    }

    fn post_inner(&mut self, path: &str, body: &[u8], reply: &mut [u8], read_refusal: bool) -> Result<Response, Failure> {
        if let Some(ended) = self.ended { return Err(ended); }
        // The caller's mistake, found before the connection is touched.
        if !path_fits(path) { return Err(Failure::Url); }
        match self.exchange(path, body, reply, read_refusal) {
            Ok((status, length, keep)) => {
                if !keep { self.end(Failure::Closed); }
                Ok(Response { status, length })
            }
            Err(failure) => {
                let failure = self.named(failure);
                // A reply that broke off names itself once; after it, nothing is sent.
                self.end(match failure {
                    Failure::Deadline | Failure::Connect | Failure::Unverified => failure,
                    _ => Failure::Closed,
                });
                Err(failure)
            }
        }
    }

    /// What a failed exchange is called. The deadline's sweep ends sockets,
    /// so past it a lost connection is the deadline's doing, however it
    /// showed. What the peer itself said stands.
    fn named(&mut self, failure: Failure) -> Failure {
        let lost = matches!(failure, Failure::Connect | Failure::Closed | Failure::Transport);
        if lost && self.wire.left() == 0 { Failure::Deadline } else { failure }
    }

    fn end(&mut self, failure: Failure) {
        self.ended = Some(failure);
        self.wire.close();
    }

    fn exchange(&mut self, path: &str, body: &[u8], reply: &mut [u8], read_refusal: bool) -> Result<(u16, usize, bool), Failure> {
        if !self.open { self.connect()?; }
        else if !self.wire.quiet() { return Err(Failure::Closed); }
        self.send(path, body)?;
        self.reply(reply, read_refusal)
    }

    fn time(&mut self) -> Result<u32, Failure> {
        match self.wire.left() {
            0 => Err(Failure::Deadline),
            left => Ok(left),
        }
    }

    /// Repeat one operation until it is done, within the pass.
    fn run(&mut self, mut step: impl FnMut(&mut W, u32) -> Step) -> Result<usize, Failure> {
        loop {
            let left = self.time()?;
            match step(&mut self.wire, left) {
                Step::Done(count) => return Ok(count),
                Step::Failed => return Err(Failure::Transport),
                Step::Unverified => return Err(Failure::Unverified),
                want => {
                    let left = self.wire.left();
                    self.wire.wait(want, left);
                }
            }
        }
    }

    #[inline(always)]
    fn connect(&mut self) -> Result<(), Failure> {
        let opened = self.run(|wire, left| wire.connect(left));
        if let Err(failure) = opened {
            return Err(if failure == Failure::Transport { Failure::Connect } else { failure });
        }
        if !self.wire.verified() { return Err(Failure::Unverified); }
        self.open = true;
        Ok(())
    }

    #[inline(never)]
    fn send(&mut self, path: &str, body: &[u8]) -> Result<(), Failure> {
        let mut first = Buffer { bytes: [0; 512], used: 0 };
        write!(first, "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/cbor\r\nContent-Length: {}\r\n\r\n",
            self.authority, body.len()).map_err(|_| Failure::Url)?;
        // A short body goes in the head's record, so in its one segment.
        let with = body.len().min(first.bytes.len() - first.used);
        let (head, rest) = body.split_at(with);
        first.bytes[first.used..][..with].copy_from_slice(head);
        self.time()?;
        self.requests += 1;
        self.write(&first.bytes[..first.used + with])?;
        // A long body goes one record at a time with a pace between them:
        // queued at once, its records' copies in the network stack would build
        // up and cost the device heap it doesn't have.
        for part in rest.chunks(MAX_WRITE) {
            let left = self.wire.left();
            self.wire.pace(left);
            self.write(part)?;
        }
        Ok(())
    }

    fn write(&mut self, mut bytes: &[u8]) -> Result<(), Failure> {
        while !bytes.is_empty() {
            let part = &bytes[..bytes.len().min(MAX_WRITE)];
            let wrote = self.run(|wire, _| wire.write(part))?;
            if wrote == 0 || wrote > part.len() { return Err(Failure::Transport); }
            bytes = &bytes[wrote..];
        }
        Ok(())
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<usize, Failure> {
        match self.run(|wire, _| wire.read(bytes))? {
            // Every reply ends by its length, so a close is always early.
            0 => Err(Failure::Transport),
            got if got > bytes.len() => Err(Failure::Transport),
            got => Ok(got),
        }
    }

    /// The status, the body's length and whether the connection may be kept.
    #[inline(never)]
    fn reply(&mut self, reply: &mut [u8], read_refusal: bool) -> Result<(u16, usize, bool), Failure> {
        let mut chunk = [0; 256];
        let mut head = Head::new();
        let mut arrived = 0;
        let (start, end) = loop {
            let end = self.read(&mut chunk)?;
            let mut at = 0;
            while at < end && !head.done {
                let prev_date = head.date;
                head.byte(chunk[at]).ok_or(Failure::Transport)?;
                if head.date != prev_date && head.date != 0 {
                    arrived = self.wire.now();
                }
                at += 1;
            }
            if head.done { break (at, end); }
        };
        let extra = &chunk[start..end];
        let length = match head.length {
            // Ordinary callers skip refusal bodies and close. Explicit response
            // callers require the same bounded framing as a successful reply.
            Some(0) if head.status != 200 => 0,
            _ if head.status != 200 && !read_refusal => return Ok((head.status, 0, false)),
            Some(length) => length,
            None => return Err(Failure::Transport),
        };
        let body = reply.get_mut(..length).ok_or(Failure::Oversize)?;
        let (now, later) = body.split_at_mut(extra.len().min(length));
        now.copy_from_slice(&extra[..now.len()]);
        let mut got = 0;
        while got < later.len() { got += self.read(&mut later[got..])?; }
        if head.date != 0 {
            self.network_time = NetworkTime { seconds: head.date, at_ms: arrived };
        }
        Ok((head.status, length, head.keep && extra.len() <= length))
    }
}

impl<W: Wire> Drop for Pass<'_, W> {
    fn drop(&mut self) { self.wire.close(); }
}

/// An API path, as a fixed and unescaped one: nothing that could start a
/// query or split a request line.
fn path_fits(path: &str) -> bool {
    path.starts_with('/') && path.len() <= MAX_PATH
        && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b))
}

struct Buffer { bytes: [u8; 512], used: usize }
impl Write for Buffer {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.used + text.len();
        self.bytes.get_mut(self.used..end).ok_or(core::fmt::Error)?.copy_from_slice(text.as_bytes());
        self.used = end;
        Ok(())
    }
}

/// A reply's status line and headers, byte by byte. Anything that could make
/// two readers disagree about where the reply ends is refused.
struct Head {
    line: [u8; 48],
    /// The line's whole length; `line` holds its start.
    size: usize,
    total: usize,
    cr: bool,
    /// The header line's colon was seen; `line` may not reach it.
    named: bool,
    done: bool,
    status: u16,
    length: Option<usize>,
    keep: bool,
    date: u32,
    date_seen: bool,
}

impl Head {
    fn new() -> Self {
        Self { line: [0; 48], size: 0, total: 0, cr: false, named: false, done: false, status: 0, length: None, keep: true, date: 0, date_seen: false }
    }

    fn byte(&mut self, byte: u8) -> Option<()> {
        self.total += 1;
        if self.total > MAX_HEAD { return None; }
        if self.cr {
            if byte != b'\n' { return None; }
            self.cr = false;
            let result = self.end_line();
            (self.size, self.named) = (0, false);
            return result;
        }
        match byte {
            b'\r' => self.cr = true,
            b'\t' | b' '..=b'~' | 0x80.. => {
                if self.status != 0 && !self.named {
                    if byte != b':' && !token(byte) { return None; }
                    self.named = byte == b':';
                }
                if let Some(slot) = self.line.get_mut(self.size) { *slot = byte; }
                self.size += 1;
            }
            _ => return None,
        }
        Some(())
    }

    fn end_line(&mut self) -> Option<()> {
        let long = self.size > self.line.len();
        let line = &self.line[..self.size.min(self.line.len())];
        if self.status == 0 {
            let rest = line.strip_prefix(b"HTTP/1.1 ")?;
            let code = rest.first_chunk::<3>()?;
            if !matches!(rest.get(3), None | Some(b' ')) { return None; }
            // An interim reply is nothing the Hub sends.
            self.status = u16::try_from(digits(code)?).ok().filter(|code| (200..600).contains(code))?;
            return Some(());
        }
        if line.is_empty() {
            self.done = true;
            return Some(());
        }
        if !self.named { return None; }
        // Without its colon here, the name is too long to be one that matters.
        let Some(colon) = line.iter().position(|&b| b == b':') else { return Some(()) };
        let (name, value) = (&line[..colon], line[colon + 1..].trim_ascii());
        if name.is_empty() { return None; }
        if name.eq_ignore_ascii_case(b"transfer-encoding") { return None; }
        if name.eq_ignore_ascii_case(b"content-length") {
            if long || self.length.is_some() { return None; }
            self.length = Some(digits(value)?);
        }
        if name.eq_ignore_ascii_case(b"connection") && (long || !value.eq_ignore_ascii_case(b"keep-alive")) {
            self.keep = false;
        }
        if name.eq_ignore_ascii_case(b"date") {
            // IMF-fixdate is 29 bytes (`Date: ` + 29 = 35 <= 48). Missing,
            // malformed, truncated or duplicate Date headers fail closed to 0
            // without ever breaking reply framing.
            let parsed = if long { 0 } else { parse_http_date_bytes(value) };
            self.date = if self.date_seen { 0 } else { parsed };
            self.date_seen = true;
        }
        Some(())
    }
}

fn token(byte: u8) -> bool { byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte) }

fn digits(text: &[u8]) -> Option<usize> {
    if text.is_empty() || text.len() > 9 { return None; }
    text.iter().try_fold(0, |sum, b| b.is_ascii_digit().then(|| sum * 10 + usize::from(b - b'0')))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_head(raw: &[u8]) -> Option<Head> {
        let mut head = Head::new();
        for &byte in raw {
            head.byte(byte)?;
            if head.done { return Some(head); }
        }
        None
    }

    #[test]
    fn head_captures_valid_and_case_insensitive_date() {
        let expected = parse_http_date_bytes(b"Mon, 28 Dec 2026 15:42:00 GMT");
        assert_ne!(expected, 0);
        for raw in [
            b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT\r\nContent-Length: 2\r\n\r\n".as_slice(),
            b"HTTP/1.1 200 OK\r\ndate: Mon, 28 Dec 2026 15:42:00 GMT\r\nContent-Length: 2\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nDATE:\t  Mon, 28 Dec 2026 15:42:00 GMT  \r\nContent-Length: 2\r\n\r\n",
        ] {
            let head = parse_head(raw).expect("valid head");
            assert_eq!((head.status, head.length, head.keep, head.date), (200, Some(2), true, expected));
        }
    }

    #[test]
    fn head_ignores_missing_malformed_oversized_and_duplicate_date() {
        for raw in [
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n".as_slice(),
            b"HTTP/1.1 200 OK\r\nDate: \r\nContent-Length: 1\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nDate: not-a-date\r\nContent-Length: 1\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nDate: Tue, 28 Dec 2026 15:42:00 GMT\r\nContent-Length: 1\r\n\r\n",
            // Exceeds Head's 48-byte line buffer: ignored without breaking framing.
            b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT                  extra\r\nContent-Length: 1\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nDate:                    Mon, 28 Dec 2026 15:42:00 GMT\r\nContent-Length: 1\r\n\r\n",
            // Duplicate Date headers fail closed to 0 without rejecting the reply.
            b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT\r\nDate: Mon, 28 Dec 2026 15:42:01 GMT\r\nContent-Length: 1\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT\r\nDate: invalid\r\nContent-Length: 1\r\n\r\n",
        ] {
            let head = parse_head(raw).expect("reply framing stays intact");
            assert_eq!((head.status, head.length, head.keep, head.date), (200, Some(1), true, 0));
        }
        // Strict framing refusals remain enforced even when a valid Date is present.
        for bad in [
            b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT\r\nTransfer-Encoding: chunked\r\nContent-Length: 1\r\n\r\n".as_slice(),
            b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n",
        ] {
            assert!(parse_head(bad).is_none());
        }
    }
}
