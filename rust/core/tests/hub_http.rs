// SPDX-License-Identifier: MIT
//! One Hub pass over a scripted connection and clock. Private Hub builds
//! only; tools/hub-http-controls.py removes each check these tests name.
#![cfg(feature = "hub")]

use newt_core::hub_http::{Failure, Pass, Step, Wire};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

const LIMIT: u32 = 10_000;

#[derive(Clone)]
enum Event {
    /// After this many milliseconds, the peer sends these bytes.
    Send(u32, Vec<u8>),
    Close,
    /// What follows waits for the next request.
    Request,
}
use Event::{Close, Request, Send};

#[derive(Default)]
struct World {
    now: u32,
    /// One script per connection, and whether its endpoint is accepted. A
    /// pass takes only the first; a second one shows a reconnect.
    scripts: VecDeque<(bool, Vec<Event>)>,
    live: Option<(bool, VecDeque<Event>)>,
    ready: VecDeque<u8>,
    closed: bool,
    /// Every request byte, by connection.
    sent: Vec<Vec<u8>>,
    /// The peer stops taking bytes after this many more.
    room: Option<usize>,
    /// Milliseconds a handshake still needs, then how it ends.
    handshake: u32,
    fails: Option<Step>,
    /// How often a write must wait, for this long each, before it takes bytes.
    busy: u32,
    /// At most this many bytes go in one write.
    piece: Option<usize>,
    /// Each write asked for, and the result it got.
    writes: Vec<(Vec<u8>, Step)>,
    /// Each pace: the writes before it, and the time it was given.
    paces: Vec<(usize, u32)>,
    /// Milliseconds a pace spends, within the time it is given.
    pace: u32,
    /// What a write or a read answers instead, once.
    odd_write: Option<Step>,
    odd_read: Option<Step>,
    /// That answer comes at the deadline, as from a socket its sweep ended.
    late: bool,
}

impl World {
    /// Deliver what is due; a delay is reached only by `wait`.
    fn deliver(&mut self) {
        let Some((_, events)) = &mut self.live else { return };
        while let Some(event) = events.front_mut() {
            match event {
                Send(0, bytes) => self.ready.extend(bytes.drain(..)),
                Close => self.closed = true,
                Send(..) | Request => return,
            }
            events.pop_front();
        }
    }
}

#[derive(Clone, Default)]
struct Fake(Rc<RefCell<World>>);

impl Wire for Fake {
    fn left(&mut self) -> u32 {
        LIMIT.saturating_sub(self.0.borrow().now)
    }
    fn now(&mut self) -> u32 {
        self.0.borrow().now
    }
    fn connect(&mut self, left: u32) -> Step {
        let world = &mut *self.0.borrow_mut();
        if world.live.is_none() {
            let Some((verified, events)) = world.scripts.pop_front() else { return Step::Failed };
            world.live = Some((verified, events.into()));
            world.sent.push(vec![]);
        }
        let spent = world.handshake.min(left);
        world.handshake -= spent;
        world.now += spent;
        if world.handshake > 0 { Step::WantRead } else { world.fails.unwrap_or(Step::Done(0)) }
    }
    fn verified(&self) -> bool {
        self.0.borrow().live.as_ref().is_some_and(|live| live.0)
    }
    fn quiet(&mut self) -> bool {
        let world = &mut *self.0.borrow_mut();
        world.deliver();
        world.ready.is_empty() && !world.closed
    }
    fn write(&mut self, bytes: &[u8]) -> Step {
        let world = &mut *self.0.borrow_mut();
        if world.closed || world.live.is_none() { return Step::Failed; }
        let answer = |world: &mut World, step| { world.writes.push((bytes.to_vec(), step)); step };
        if let Some(step) = world.odd_write.take() {
            if world.late { world.now = LIMIT; }
            return answer(world, step);
        }
        if world.busy > 0 || world.room == Some(0) { return answer(world, Step::WantWrite); }
        let took = bytes.len().min(world.room.unwrap_or(usize::MAX)).min(world.piece.unwrap_or(usize::MAX));
        answer(world, Step::Done(took));
        world.room = world.room.map(|room| room - took);
        world.sent.last_mut().unwrap().extend(&bytes[..took]);
        if let Some((_, events)) = &mut world.live {
            if bytes.starts_with(b"POST ") && matches!(events.front(), Some(Request)) { events.pop_front(); }
        }
        Step::Done(took)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Step {
        let world = &mut *self.0.borrow_mut();
        world.deliver();
        if let Some(step) = world.odd_read.take() {
            if world.late { world.now = LIMIT; }
            bytes.fill(b'a');
            return step;
        }
        let got = bytes.len().min(world.ready.len());
        for (slot, byte) in bytes.iter_mut().zip(world.ready.drain(..got)) { *slot = byte; }
        if got > 0 || world.closed { Step::Done(got) } else { Step::WantRead }
    }
    fn wait(&mut self, step: Step, left: u32) {
        let world = &mut *self.0.borrow_mut();
        let next = match world.live.as_mut().and_then(|live| live.1.front_mut()) {
            Some(Send(delay, _)) if step == Step::WantRead => {
                let spent = (*delay).min(left);
                *delay -= spent;
                spent
            }
            _ if step == Step::WantWrite && world.busy > 0 => {
                world.busy -= 1;
                left.min(5)
            }
            _ => left,
        };
        world.now += next;
    }
    fn pace(&mut self, left: u32) {
        let world = &mut *self.0.borrow_mut();
        world.paces.push((world.writes.len(), left));
        world.now += world.pace.min(left);
    }
    fn close(&mut self) {
        let world = &mut *self.0.borrow_mut();
        world.live = None;
        world.ready.clear();
        world.closed = false;
    }
}

fn ok(body: &str) -> Vec<u8> {
    format!("HTTP/1.1 200 OK\r\ncontent-type: application/cbor\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into()
}

fn world(scripts: impl IntoIterator<Item = Vec<Event>>) -> Fake {
    let fake = Fake::default();
    fake.0.borrow_mut().scripts = scripts.into_iter().map(|events| (true, events)).collect();
    fake
}

fn reply(bytes: impl Into<Vec<u8>>) -> Vec<Event> { vec![Request, Send(0, bytes.into())] }

struct Run { fake: Fake, pass: Pass<'static, Fake> }
impl Run {
    fn new(fake: Fake) -> Self {
        Self { pass: Pass::new(fake.clone(), "hub.example.com:8443"), fake }
    }
    fn post(&mut self, body: &[u8]) -> Result<Vec<u8>, Failure> {
        let mut reply = [0; 16];
        self.pass.post("/v1/pull", body, &mut reply).map(|length| reply[..length].to_vec())
    }
    fn connects(&self) -> usize { self.fake.0.borrow().sent.len() }
    /// How often `body` was sent, over every connection.
    fn sends(&self, body: &[u8]) -> usize {
        self.fake.0.borrow().sent.iter()
            .map(|sent| sent.windows(body.len()).filter(|window| *window == body).count()).sum()
    }
}

#[test]
fn one_connection_carries_every_request() {
    let mut run = Run::new(world([[reply(ok("one")), reply(ok("two")), reply(ok(""))].concat()]));
    assert_eq!(run.post(b"first"), Ok(b"one".to_vec()));
    assert_eq!(run.post(&[b'x'; 3000]), Ok(b"two".to_vec()));
    assert_eq!(run.post(b""), Ok(vec![]));
    assert_eq!((run.connects(), run.pass.requests()), (1, 3));
    let sent = &run.fake.0.borrow().sent[0];
    assert!(sent.starts_with(b"POST /v1/pull HTTP/1.1\r\nHost: hub.example.com:8443\r\n\
        Content-Type: application/cbor\r\nContent-Length: 5\r\n\r\nfirstPOST "), "{}", String::from_utf8_lossy(sent));
}

#[test]
fn opening_before_the_first_post_preserves_the_pass_checks() {
    let mut run = Run::new(world([reply(ok("one"))]));
    assert_eq!(run.pass.open(), Ok(()));
    assert_eq!(run.pass.open(), Ok(()));
    assert_eq!((run.connects(), run.pass.requests()), (1, 0));
    assert_eq!(run.post(b"first"), Ok(b"one".to_vec()));
    assert_eq!(run.connects(), 1);

    let mut noisy = Run::new(world([vec![Send(0, b"unsolicited".to_vec())]]));
    assert_eq!(noisy.pass.open(), Ok(()));
    assert_eq!(noisy.post(b"first"), Err(Failure::Closed));
    assert_eq!(noisy.pass.requests(), 0);

    let fake = world([reply(ok("one"))]);
    fake.0.borrow_mut().scripts[0].0 = false;
    let mut unverified = Run::new(fake);
    assert_eq!(unverified.pass.open(), Err(Failure::Unverified));
    assert_eq!(unverified.post(b"first"), Err(Failure::Unverified));
    assert_eq!((unverified.connects(), unverified.pass.requests()), (1, 0));
}

#[test]
fn a_connection_is_kept_only_after_a_well_framed_reply() {
    let empty = |status: &str| format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n");
    for (bytes, want, kept) in [
        // Kept.
        (ok("a"), Ok(b"a".to_vec()), true),
        (empty("403 Forbidden").into(), Err(Failure::Status(403, true)), true),
        (b"HTTP/1.1 200 OK\r\nConnection: Keep-Alive\r\nContent-Length: 1\r\n\r\na".to_vec(), Ok(b"a".to_vec()), true),
        ([b"HTTP/1.1 200 OK\r\nX-", [b'n'; 80].as_slice(), b": v\r\nContent-Length: 1\r\n\r\na"].concat(), Ok(b"a".to_vec()), true),
        // Answered, but not kept.
        (b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 1\r\n\r\na".to_vec(), Ok(b"a".to_vec()), false),
        ([ok("a"), ok("smuggled")].concat(), Ok(b"a".to_vec()), false),
        ([ok(""), b"x".to_vec()].concat(), Ok(vec![]), false),
        (b"HTTP/1.1 503 Busy\r\nContent-Length: 4\r\n\r\nbusy".to_vec(), Err(Failure::Status(503, false)), false),
        (b"HTTP/1.1 403 Forbidden\r\nContent-Length: 4\r\n\r\nhtml".to_vec(), Err(Failure::Status(403, false)), false),
        (b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(), Err(Failure::Status(403, false)), false),
        (b"HTTP/1.1 403 Forbidden\r\n\r\n".to_vec(), Err(Failure::Status(403, false)), false),
        ([b"HTTP/1.1 200 OK\r\n", [b'n'; 80].as_slice(), b": Connection: close\r\nContent-Length: 1\r\n\r\na"].concat(), Ok(b"a".to_vec()), true),
        // Refused.
        ([b"HTTP/1.1 200 OK\r\n", [b'n'; 49].as_slice(), b"\r\nContent-Length: 1\r\n\r\na"].concat(), Err(Failure::Transport), false),
        ([b"HTTP/1.1 200 OK\r\n", [b'n'; 48].as_slice(), b" bad: v\r\nContent-Length: 1\r\n\r\na"].concat(), Err(Failure::Transport), false),
        (b"HTTP/1.1 200 OK\r\nx\r\nContent-Length: 1\r\n\r\na".to_vec(), Err(Failure::Transport), false),
        (b"HTTP/1.1 200 OK\r\n: v\r\nContent-Length: 1\r\n\r\na".to_vec(), Err(Failure::Transport), false),
        (ok("seventeen bytes!!"), Err(Failure::Oversize), false),
        (b"HTTP/1.1 200 OK\r\n\r\n".to_vec(), Err(Failure::Transport), false),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\na".to_vec(), Err(Failure::Transport), false),
        (b"HTTP/1.1 200 OK\r\nContent-Length: +1\r\n\r\na".to_vec(), Err(Failure::Transport), false),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\na".to_vec(), Err(Failure::Transport), false),
        (b"HTTP/1.1 200 OK\r\nContent-Length : 9\r\nContent-Length: 1\r\n\r\na".to_vec(), Err(Failure::Transport), false),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n Content-Length: 9\r\n\r\na".to_vec(), Err(Failure::Transport), false),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nX: y\nZ: y\r\n\r\na".to_vec(), Err(Failure::Transport), false),
        (b"HTTP/1.0 200 OK\r\nContent-Length: 1\r\n\r\na".to_vec(), Err(Failure::Transport), false),
        (b"HTTP/1.1 100 Continue\r\n\r\n".to_vec(), Err(Failure::Transport), false),
        ([b"HTTP/1.1 200 OK\r\nX: ", [b'v'; 17_000].as_slice()].concat(), Err(Failure::Transport), false),
    ] {
        let name = String::from_utf8_lossy(&bytes[..bytes.len().min(90)]).into_owned();
        let mut run = Run::new(world([[reply(bytes), reply(ok("next"))].concat(), reply(ok("again"))]));
        assert_eq!(run.post(b"one"), want, "{name}");
        assert_eq!(run.post(b"two"), if kept { Ok(b"next".to_vec()) } else { Err(Failure::Closed) }, "{name}");
        assert_eq!((run.connects(), run.sends(b"two")), (1, usize::from(kept)), "{name}");
        assert_eq!(run.fake.0.borrow().live.is_some(), kept, "{name}");
    }
}

#[test]
fn a_partial_reply_is_neither_used_nor_continued() {
    // Short body, then close; short head, then close; a body too long for the
    // caller that arrives only after the next request would.
    let cut = |part: &[u8]| vec![Request, Send(0, part.to_vec()), Close];
    for (script, want) in [
        (cut(&ok("whole")[..62]), Failure::Transport),
        (cut(b"HTTP/1.1 200 OK\r\nContent-Le"), Failure::Transport),
        ([reply("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n"), reply(ok("stale"))].concat(), Failure::Oversize),
    ] {
        let mut run = Run::new(world([script, reply(ok("next"))]));
        assert_eq!(run.post(b"one"), Err(want));
        assert_eq!(run.post(b"two"), Err(Failure::Closed));
        assert_eq!((run.sends(b"one"), run.sends(b"two"), run.connects()), (1, 0, 1));
        assert!(run.fake.0.borrow().live.is_none(), "closed");
    }
}

#[test]
fn a_close_or_early_bytes_between_requests_end_the_pass() {
    for between in [Close, Send(0, ok("smuggled"))] {
        let first = [reply(ok("one")), vec![Send(1, vec![]), between]].concat();
        let mut run = Run::new(world([first, reply(ok("two"))]));
        assert_eq!(run.post(b"first"), Ok(b"one".to_vec()));
        // The peer's close or bytes arrive while the reader works.
        run.fake.0.borrow_mut().live.as_mut().unwrap().1.pop_front();
        assert_eq!(run.post(b"again"), Err(Failure::Closed));
        assert_eq!((run.connects(), run.sends(b"again"), run.pass.requests()), (1, 0, 1));
    }
}

#[test]
fn a_request_whose_outcome_is_unknown_is_not_sent_again() {
    // The kept connection closes just after the request, without a reply;
    // a second connection stands ready.
    let mut run = Run::new(world([[reply(ok("one")), vec![Request, Close]].concat(), reply(ok("two"))]));
    assert_eq!(run.post(b"first"), Ok(b"one".to_vec()));
    assert_eq!(run.post(b"signed"), Err(Failure::Transport));
    assert_eq!(run.post(b"signed"), Err(Failure::Closed));
    assert_eq!((run.sends(b"signed"), run.connects(), run.pass.requests()), (1, 1, 2));
}

#[test]
fn a_refused_endpoint_gets_no_byte_and_ends_the_pass() {
    let mut run = Run::new(world([]));
    run.fake.0.borrow_mut().scripts.extend([(false, reply(ok("one"))), (true, reply(ok("two")))]);
    for _ in 0..2 { assert_eq!(run.post(b"first"), Err(Failure::Unverified)); }
    assert_eq!((run.connects(), run.pass.requests()), (1, 0));
    assert!(run.fake.0.borrow().sent[0].is_empty());
}

#[test]
fn no_hub_is_one_attempt() {
    let mut run = Run::new(world([]));
    assert_eq!(run.post(b"one"), Err(Failure::Connect));
    // It comes back too late for this pass.
    run.fake.0.borrow_mut().scripts.push_back((true, reply(ok("two"))));
    assert_eq!(run.post(b"two"), Err(Failure::Connect));
    assert_eq!((run.connects(), run.pass.requests()), (0, 0));
}

#[test]
fn a_trickle_cannot_extend_the_deadline() {
    // One byte each 900 ms: every byte is progress, and none buys time.
    let trickle = |bytes: &[u8]| bytes.iter().map(|&byte| Send(900, vec![byte])).collect::<Vec<_>>();
    let whole = ok("a");
    let long = ok("sixteen bytes...");
    let (start, rest) = long.split_at(long.len() - 14);
    let body = [vec![Request, Send(0, start.to_vec())], trickle(rest)].concat();
    for script in [[vec![Request], trickle(&whole)].concat(), body] {
        let mut run = Run::new(world([script, reply(ok("late"))]));
        assert_eq!(run.post(b"one"), Err(Failure::Deadline));
        assert_eq!(run.fake.0.borrow().now, LIMIT);
        assert!(run.fake.0.borrow().live.is_none(), "closed");
    }
}

#[test]
fn a_stalled_handshake_or_write_ends_at_the_deadline() {
    let mut run = Run::new(world([reply(ok("a"))]));
    run.fake.0.borrow_mut().handshake = 3 * LIMIT;
    assert_eq!(run.post(b"one"), Err(Failure::Deadline));
    assert_eq!((run.fake.0.borrow().now, run.pass.requests()), (LIMIT, 0));

    let mut run = Run::new(world([reply(ok("a"))]));
    run.fake.0.borrow_mut().room = Some(700);
    assert_eq!(run.post(&[b'x'; 3000]), Err(Failure::Deadline));
    assert_eq!(run.fake.0.borrow().now, LIMIT);
}

#[test]
fn a_deadline_between_requests_sends_nothing_more() {
    let mut run = Run::new(world([[reply(ok("one")), reply(ok("two"))].concat(), reply(ok("three"))]));
    assert_eq!(run.post(b"first"), Ok(b"one".to_vec()));
    run.fake.0.borrow_mut().now = LIMIT;
    assert_eq!(run.post(b"second"), Err(Failure::Deadline));
    assert_eq!(run.post(b"second"), Err(Failure::Deadline));
    assert_eq!((run.sends(b"second"), run.connects(), run.pass.requests()), (0, 1, 1));
    assert!(run.fake.0.borrow().live.is_none(), "closed");
}

#[test]
fn a_handshake_that_ends_at_the_deadline_sends_nothing() {
    let mut run = Run::new(world([reply(ok("one"))]));
    run.fake.0.borrow_mut().handshake = LIMIT;
    assert_eq!(run.post(b"first"), Err(Failure::Deadline));
    assert_eq!((run.sends(b"first"), run.pass.requests()), (0, 0));
}

#[test]
fn dropping_the_pass_closes_its_connection() {
    let fake = world([reply(ok("one"))]);
    let mut run = Run::new(fake.clone());
    assert_eq!(run.post(b"first"), Ok(b"one".to_vec()));
    assert!(fake.0.borrow().live.is_some());
    drop(run);
    assert!(fake.0.borrow().live.is_none());
}

#[test]
fn only_a_plain_path_is_sent() {
    let mut run = Run::new(world([reply(ok("one"))]));
    for path in ["v1/pull", "/v1/pull?x", "/v1/pull\r\nX: y", "/v1/\u{e9}"] {
        assert_eq!(run.pass.post(path, b"", &mut []), Err(Failure::Url));
    }
    assert_eq!(run.connects(), 0);
    assert_eq!(run.post(b"first"), Ok(b"one".to_vec()));
}

#[test]
fn a_busy_connection_is_offered_the_same_bytes_again() {
    // mbedTLS must be given the same bytes after a write that had to wait.
    let mut run = Run::new(world([[reply(ok("one")), reply(ok("two"))].concat()]));
    run.fake.0.borrow_mut().busy = 3;
    assert_eq!(run.post(b"first"), Ok(b"one".to_vec()));
    {
        let world = run.fake.0.borrow();
        assert_eq!(world.writes.iter().map(|write| write.1 == Step::WantWrite).collect::<Vec<_>>(), [true, true, true, false]);
        assert!(world.writes.iter().all(|write| write.0 == world.writes[0].0));
        assert_eq!(world.now, 15);
    }
    run.fake.0.borrow_mut().piece = Some(7);
    assert_eq!(run.post(&[b'~'; 3000]), Ok(b"two".to_vec()));
    let world = run.fake.0.borrow();
    let body = world.sent[0].iter().filter(|&&byte| byte == b'~').count();
    assert_eq!(body, 3000, "each byte once");
}

#[test]
fn a_long_body_leaves_one_record_at_a_time() {
    let mut run = Run::new(world([[reply(ok("one")), reply(ok("two"))].concat()]));
    assert_eq!(run.post(b"first"), Ok(b"one".to_vec()));
    assert!(run.fake.0.borrow().paces.is_empty(), "a short request is one record");
    run.fake.0.borrow_mut().pace = 60;
    let body: Vec<u8> = (0..1500u32).map(|at| (at % 251) as u8).collect();
    let before = run.fake.0.borrow().now;
    assert_eq!(run.post(&body), Ok(b"two".to_vec()));
    let world = run.fake.0.borrow();
    // The head's record, then three body records, each after a pace.
    assert_eq!(world.writes.len(), 5);
    let left = LIMIT - before;
    assert_eq!(world.paces, [(2, left), (3, left - 60), (4, left - 120)]);
    assert!(world.writes[2..].iter().all(|write| write.0.len() <= 512));
    assert!(world.sent[0].ends_with(&body), "every byte once, in order");
}

#[test]
fn a_pace_that_reaches_the_deadline_sends_nothing_more() {
    let mut run = Run::new(world([[reply(ok("one")), reply(ok("two"))].concat()]));
    assert_eq!(run.post(b"first"), Ok(b"one".to_vec()));
    (run.fake.0.borrow_mut().now, run.fake.0.borrow_mut().pace) = (LIMIT - 30, 60);
    assert_eq!(run.post(&[b'~'; 3000]), Err(Failure::Deadline));
    assert_eq!(run.post(b"again"), Err(Failure::Deadline));
    let world = run.fake.0.borrow();
    assert_eq!((world.now, world.writes.len(), world.paces.len()), (LIMIT, 2, 1));
    assert!(world.live.is_none(), "closed");
}

#[test]
fn a_count_the_connection_cannot_mean_ends_the_pass() {
    // A write takes some bytes but never more than it was given, and so does a read.
    for (write, read) in [(Some(Step::Done(0)), None), (Some(Step::Done(5000)), None), (None, Some(Step::Done(5000)))] {
        let mut run = Run::new(world([reply(ok("one"))]));
        (run.fake.0.borrow_mut().odd_write, run.fake.0.borrow_mut().odd_read) = (write, read);
        assert_eq!(run.post(b"first"), Err(Failure::Transport), "{write:?} {read:?}");
        assert_eq!(run.post(b"again"), Err(Failure::Closed));
    }
}

#[test]
fn a_refused_tls_is_not_a_missing_hub() {
    for (fails, want) in [(Step::Unverified, Failure::Unverified), (Step::Failed, Failure::Connect)] {
        let mut run = Run::new(world([reply(ok("one")), reply(ok("two"))]));
        run.fake.0.borrow_mut().fails = Some(fails);
        for _ in 0..2 { assert_eq!(run.post(b"first"), Err(want)); }
        assert_eq!((run.sends(b"first"), run.pass.requests()), (0, 0));
    }
}

#[test]
fn past_the_deadline_a_lost_connection_is_the_deadline() {
    // The sweep ends the socket: during the handshake, inside a write, inside
    // a read and between requests.
    let mut run = Run::new(world([reply(ok("one"))]));
    (run.fake.0.borrow_mut().handshake, run.fake.0.borrow_mut().fails) = (LIMIT, Some(Step::Failed));
    assert_eq!(run.post(b"first"), Err(Failure::Deadline));

    for (late, failure) in [(false, Failure::Transport), (true, Failure::Deadline)] {
        let odd = || {
            let run = Run::new(world([reply(ok("one"))]));
            run.fake.0.borrow_mut().late = late;
            run
        };
        let mut run = odd();
        run.fake.0.borrow_mut().odd_write = Some(Step::Failed);
        assert_eq!(run.post(b"first"), Err(failure));
        for end in [Step::Failed, Step::Done(0)] {
            let mut run = odd();
            run.fake.0.borrow_mut().odd_read = Some(end);
            assert_eq!(run.post(b"first"), Err(failure));
        }
    }

    let mut run = Run::new(world([[reply(ok("one")), reply(ok("two"))].concat()]));
    assert_eq!(run.post(b"first"), Ok(b"one".to_vec()));
    (run.fake.0.borrow_mut().now, run.fake.0.borrow_mut().closed) = (LIMIT, true);
    assert_eq!(run.post(b"second"), Err(Failure::Deadline));
    assert_eq!(run.sends(b"second"), 0);

    // What TLS itself said stands, deadline or not.
    let mut run = Run::new(world([reply(ok("one"))]));
    (run.fake.0.borrow_mut().handshake, run.fake.0.borrow_mut().fails) = (LIMIT, Some(Step::Unverified));
    assert_eq!(run.post(b"first"), Err(Failure::Unverified));
}

#[test]
fn response_call_exposes_complete_refusal_bodies() {
    use newt_core::hub_http::Response;
    for reason in [1, 2] {
        let response = [b"HTTP/1.1 503 Busy\r\nContent-Length: 2\r\n\r\n".as_slice(), &[0x81, reason]].concat();
        // Split the body across reads, so a header alone cannot confirm it.
        let script = vec![Request, Send(0, response[..response.len() - 1].to_vec()),
            Send(1, vec![reason])];
        let mut run = Run::new(world([[script, reply(ok("next"))].concat()]));
        let mut bytes = [0; 2];
        assert_eq!(run.pass.post_response("/v1/setup/public-first", b"claim", &mut bytes),
            Ok(Response { status: 503, length: 2 }));
        assert_eq!(bytes, [0x81, reason]);
        assert_eq!(run.post(b"next"), Ok(b"next".to_vec()));
        assert_eq!((run.connects(), run.sends(b"claim")), (1, 1));
    }
    // The response API also carries success and empty refusal statuses unchanged.
    for status in [200, 400, 403, 503] {
        let response = format!("HTTP/1.1 {status} Reply\r\nContent-Length: 0\r\n\r\n");
        let mut run = Run::new(world([reply(response)]));
        assert_eq!(run.pass.post_response("/v1/setup/public-first", b"claim", &mut []),
            Ok(Response { status, length: 0 }));
    }
}

#[test]
fn response_call_does_not_confirm_partial_or_unbounded_refusals() {
    let head = b"HTTP/1.1 503 Busy\r\nContent-Length: 2\r\n\r\n";
    for (response, want) in [
        ([head.as_slice(), &[0x81]].concat(), Failure::Transport),
        (b"HTTP/1.1 503 Busy\r\nContent-Length: 3\r\n\r\n".to_vec(), Failure::Oversize),
        (b"HTTP/1.1 503 Busy\r\n\r\n".to_vec(), Failure::Transport),
        (b"HTTP/1.1 503 Busy\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n".to_vec(), Failure::Transport),
        (b"HTTP/1.1 503 Busy\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec(), Failure::Transport),
    ] {
        let mut run = Run::new(world([vec![Request, Send(0, response), Close], reply(ok("again"))]));
        let mut bytes = [0; 2];
        assert_eq!(run.pass.post_response("/v1/setup/public-first", b"claim", &mut bytes), Err(want));
        assert_eq!(run.pass.post_response("/v1/setup/public-first", b"retry", &mut bytes), Err(Failure::Closed));
        assert_eq!((run.connects(), run.sends(b"claim"), run.sends(b"retry")), (1, 1, 0));
    }
}

#[test]
fn response_call_keeps_tls_and_deadline_boundaries() {
    let fake = world([reply("HTTP/1.1 503 Busy\r\nContent-Length: 2\r\n\r\nx")]);
    fake.0.borrow_mut().scripts.front_mut().unwrap().0 = false;
    let mut run = Run::new(fake);
    assert_eq!(run.pass.post_response("/v1/setup/public-first", b"claim", &mut [0; 2]), Err(Failure::Unverified));
    assert_eq!(run.sends(b"claim"), 0);
    let mut run = Run::new(world([vec![Request,
        Send(0, b"HTTP/1.1 503 Busy\r\nContent-Length: 2\r\n\r\nx".to_vec()),
        Send(LIMIT + 1, vec![2])]]));
    assert_eq!(run.pass.post_response("/v1/setup/public-first", b"claim", &mut [0; 2]), Err(Failure::Deadline));
    assert_eq!(run.sends(b"claim"), 1);
}

#[test]
fn response_call_closes_after_trailing_bytes_or_connection_close() {
    use newt_core::hub_http::Response;
    for response in [
        b"HTTP/1.1 503 Busy\r\nContent-Length: 2\r\nConnection: close\r\n\r\n\x81\x01".to_vec(),
        b"HTTP/1.1 503 Busy\r\nContent-Length: 2\r\n\r\n\x81\x01extra".to_vec(),
        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\nextra".to_vec(),
    ] {
        let status = if response.windows(3).any(|bytes| bytes == b"403") { 403 } else { 503 };
        let mut run = Run::new(world([reply(response), reply(ok("again"))]));
        let mut bytes = [0; 2];
        assert_eq!(run.pass.post_response("/v1/setup/public-first", b"claim", &mut bytes),
            Ok(Response { status, length: if status == 403 { 0 } else { 2 } }));
        assert_eq!(run.pass.post_response("/v1/setup/public-first", b"retry", &mut bytes), Err(Failure::Closed));
        assert_eq!((run.connects(), run.sends(b"retry")), (1, 0));
    }
}

#[test]
fn valid_date_is_captured_with_head_arrival_time_and_latest_valid_wins() {
    use newt_core::network_clock::parse_http_date;
    let first = parse_http_date(Some(c"Mon, 28 Dec 2026 15:42:00 GMT"));
    let second = parse_http_date(Some(c"Mon, 28 Dec 2026 15:42:05 GMT"));
    let third = parse_http_date(Some(c"Mon, 28 Dec 2026 15:42:10 GMT"));
    assert!(first != 0 && second == first + 5 && third == first + 10);

    // Delayed trailing headers and body after Date: at_ms records when the Date
    // header line completed, not when later headers or the body finished.
    let date_head = b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT\r\n".to_vec();
    let tail_head = b"Content-Length: 3\r\n\r\n".to_vec();
    let req1 = vec![Request, Send(120, date_head), Send(500, tail_head), Send(800, b"one".to_vec())];
    // Lowercase `date:` advances the captured time.
    let req2 = reply(b"HTTP/1.1 200 OK\r\ndate: Mon, 28 Dec 2026 15:42:05 GMT\r\nContent-Length: 3\r\n\r\ntwo");
    // Missing Date preserves the earlier valid timestamp.
    let req3 = reply(ok("ok3"));
    // Complete refusal reply (403) with Date also captures the latest authenticated time.
    let req4 = reply(b"HTTP/1.1 403 Forbidden\r\nDATE: Mon, 28 Dec 2026 15:42:10 GMT\r\nContent-Length: 0\r\n\r\n");

    let mut run = Run::new(world([[req1, req2, req3, req4].concat()]));
    assert_eq!(run.post(b"a"), Ok(b"one".to_vec()));
    assert_eq!((run.pass.network_time().seconds, run.pass.network_time().at_ms), (first, 120));
    assert_eq!(run.post(b"b"), Ok(b"two".to_vec()));
    assert_eq!((run.pass.network_time().seconds, run.pass.network_time().at_ms), (second, 1420));
    assert_eq!(run.post(b"c"), Ok(b"ok3".to_vec()));
    assert_eq!((run.pass.network_time().seconds, run.pass.network_time().at_ms), (second, 1420));
    assert_eq!(run.post(b"d"), Err(Failure::Status(403, true)));
    assert_eq!((run.pass.network_time().seconds, run.pass.network_time().at_ms), (third, 1420));
}

#[test]
fn malformed_truncated_duplicate_or_incomplete_dates_are_ignored() {
    for bytes in [
        b"HTTP/1.1 200 OK\r\nDate: garbage\r\nContent-Length: 1\r\n\r\na".to_vec(),
        b"HTTP/1.1 200 OK\r\nDate: Tue, 28 Dec 2026 15:42:00 GMT\r\nContent-Length: 1\r\n\r\na".to_vec(),
        b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT                  long\r\nContent-Length: 1\r\n\r\na".to_vec(),
        b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT\r\nDate: Mon, 28 Dec 2026 15:42:01 GMT\r\nContent-Length: 1\r\n\r\na".to_vec(),
    ] {
        let mut run = Run::new(world([[reply(bytes), reply(ok("ok"))].concat()]));
        assert_eq!(run.post(b"one"), Ok(b"a".to_vec()));
        assert_eq!(run.pass.network_time().seconds, 0);
        // Connection stays kept and usable for the next request.
        assert_eq!(run.post(b"two"), Ok(b"ok".to_vec()));
    }

    // Partial, oversize, unframed, or unverified replies never commit Date.
    let partial = vec![Request, Send(0, b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT\r\nContent-Length: 5\r\n\r\nab".to_vec()), Close];
    let mut run = Run::new(world([partial]));
    assert_eq!(run.post(b"one"), Err(Failure::Transport));
    assert_eq!(run.pass.network_time().seconds, 0);

    let oversize = reply(b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT\r\nContent-Length: 100\r\n\r\n");
    let mut run = Run::new(world([oversize]));
    assert_eq!(run.post(b"one"), Err(Failure::Oversize));
    assert_eq!(run.pass.network_time().seconds, 0);

    let fake = world([reply(b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT\r\nContent-Length: 1\r\n\r\na")]);
    fake.0.borrow_mut().scripts[0].0 = false;
    let mut run = Run::new(fake);
    assert_eq!(run.post(b"one"), Err(Failure::Unverified));
    assert_eq!(run.pass.network_time().seconds, 0);

    // Ordinary `post()` skips refusal bodies and closes without confirming them;
    // those unconfirmed replies must neither set nor overwrite a prior Date.
    let first = newt_core::network_clock::parse_http_date(Some(c"Mon, 28 Dec 2026 15:42:00 GMT"));
    let second = newt_core::network_clock::parse_http_date(Some(c"Mon, 28 Dec 2026 15:42:10 GMT"));
    for refusal in [
        b"HTTP/1.1 503 Busy\r\nDate: Mon, 28 Dec 2026 15:42:10 GMT\r\nContent-Length: 4\r\n\r\n".as_slice(),
        b"HTTP/1.1 503 Busy\r\nDate: Mon, 28 Dec 2026 15:42:10 GMT\r\n\r\n",
    ] {
        let mut run = Run::new(world([reply(refusal)]));
        assert_eq!(run.post(b"one"), Err(Failure::Status(503, false)));
        assert_eq!(run.pass.network_time().seconds, 0);

        let good = b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT\r\nContent-Length: 1\r\n\r\na";
        let mut run = Run::new(world([[reply(good), reply(refusal)].concat()]));
        assert_eq!(run.post(b"one"), Ok(b"a".to_vec()));
        assert_eq!(run.post(b"two"), Err(Failure::Status(503, false)));
        assert_eq!(run.pass.network_time().seconds, first);
    }

    // Explicit `post_response()` reads the full framed refusal body and DOES commit Date.
    let mut bytes = [0; 2];
    let mut run = Run::new(world([reply(b"HTTP/1.1 503 Busy\r\nDate: Mon, 28 Dec 2026 15:42:10 GMT\r\nContent-Length: 2\r\n\r\n\x81\x01")]));
    assert_eq!(run.pass.post_response("/v1/setup/public-first", b"claim", &mut bytes),
        Ok(newt_core::hub_http::Response { status: 503, length: 2 }));
    assert_eq!(run.pass.network_time().seconds, second);
}
