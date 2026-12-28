// SPDX-License-Identifier: MIT

//! Prior-rotation manifest loading and authenticated pagination.
use super::*;
use crate::hub_file::retry;
use crate::hub_wire::{HubWire, Manifest};
use crate::text::Path;
use crate::{Error as IoError, Kind, Open};
use core::fmt::Write as _;
use newt_core::hub_completeness::Carried;
use newt_core::hub_observations::{Book, Observation};
use newt_core::hub_roster_state::MAX_SUCCESSOR_V2;
use newt_hub_protocol::{
    client::{
        cutover,
        merkle::{self, BATCH, PAGE},
    },
    merkle as proto_merkle,
    roster::{P256, SignedSuccessor},
    wire::{Codec, Form, Name, V1Bounds},
};

const MANIFEST_PAGE: &str = "/v1/manifest/page";
/// Buffered carried rows in `room.turn.book.prefix` (must exceed `BATCH` and fit `PAGE`).
pub(super) const CARRIED_CAP: usize = 24;
pub(super) const PRIOR_SUCCESSOR: usize = MAX_SUCCESSOR;

const _: () = assert!(CARRIED_CAP > BATCH && CARRIED_CAP <= PAGE);

#[derive(Clone, Copy)]
pub(super) enum PriorKind {
    Merkle(proto_merkle::Root),
    Inline { total: u32 },
}

#[derive(Clone, Copy)]
pub(super) struct PriorInfo {
    pub(super) prev_head: Hash,
    pub(super) rot_head: Hash,
    pub(super) version: u64,
    pub(super) succ_len: usize,
    pub(super) in_ram: bool,
    pub(super) kind: PriorKind,
}

impl PriorInfo {
    pub(super) fn total(&self) -> u32 {
        match self.kind {
            PriorKind::Merkle(root) => root.count,
            PriorKind::Inline { total, .. } => total,
        }
    }

    pub(super) fn merkle_root(&self) -> Option<proto_merkle::Root> {
        match self.kind {
            PriorKind::Merkle(root) => Some(root),
            PriorKind::Inline { .. } => None,
        }
    }
}

pub(super) struct CarriedBuffer {
    rows: [Carried; CARRIED_CAP],
    head: usize,
    len: usize,
    popped: u32,
    last_popped: Option<Book>,
}

impl CarriedBuffer {
    const ZERO_ROW: Carried = Carried {
        source: Observation { book: [0; 16], revision: 0, digest: [0; 32] },
        replacement: [0; 32],
    };

    // Keep the constructor temporary out of the network call stack.
    #[inline(never)]
    pub(super) fn init(slot: &mut Option<Self>) -> &mut Self {
        slot.insert(Self { rows: [Self::ZERO_ROW; CARRIED_CAP], head: 0, len: 0, popped: 0, last_popped: None })
    }

    pub(super) fn reset(&mut self, popped: u32, last_popped: Option<Book>) {
        self.head = 0;
        self.len = 0;
        self.popped = popped;
        self.last_popped = last_popped;
    }

    pub(super) fn remaining(&self) -> usize {
        self.len - self.head
    }

    pub(super) fn popped_count(&self) -> u32 {
        self.popped
    }

    pub(super) fn last_popped(&self) -> Option<Book> {
        self.last_popped
    }

    fn compact(&mut self) {
        if self.head == 0 {
            return;
        }
        let rem = self.remaining();
        self.rows.copy_within(self.head..self.len, 0);
        self.head = 0;
        self.len = rem;
    }

    pub(super) fn push(&mut self, row: Carried) -> bool {
        if self.len == CARRIED_CAP {
            return false;
        }
        self.rows[self.len] = row;
        self.len += 1;
        true
    }

    pub(super) fn pop(&mut self) -> Option<Carried> {
        if self.head == self.len {
            return None;
        }
        let row = self.rows[self.head];
        self.head += 1;
        self.popped += 1;
        self.last_popped = Some(row.source.book);
        Some(row)
    }
}

pub(super) struct CarriedState {
    pub(super) next_fetch: u32,
    pub(super) last_fetched: Option<Book>,
}

#[inline(never)]
fn prior_cache_path(state: &str, out: &mut Path) -> Option<()> {
    write!(out, "{state}/newt-hub.nhp").ok()
}

#[inline(never)]
pub(super) fn read_cached_prior<N: Native>(native: &mut N, state: &str, buf: &mut [u8]) -> Option<usize> {
    let mut name = Path::empty();
    prior_cache_path(state, &mut name)?;
    let fd = retry(|| native.open(&name, Open::ReadNonblock)).ok()?;
    let read_result = (|| -> Option<usize> {
        let info = retry(|| native.fstat(fd)).ok()?;
        if info.kind != Kind::Regular || info.size <= 0 {
            return None;
        }
        let len = usize::try_from(info.size).ok()?;
        if len > MAX_SUCCESSOR_V2 || len > buf.len() {
            return None;
        }
        let mut at = 0;
        while at < len {
            let got = retry(|| native.read(fd, &mut buf[at..len])).ok()?;
            if got == 0 {
                return None;
            }
            at += got;
        }
        Some(len)
    })();
    let _ = native.close(fd);
    read_result
}

#[inline(never)]
fn write_cached_prior<N: Native>(native: &mut N, state: &str, bytes: &[u8]) -> bool {
    let mut name = Path::empty();
    if prior_cache_path(state, &mut name).is_none() {
        return false;
    }
    match native.unlink(&name) {
        Ok(()) | Err(IoError::Missing) => {}
        Err(_) => return false,
    }
    let Ok(fd) = retry(|| native.open(&name, Open::CreateExclusive)) else {
        return false;
    };
    let mut at = 0;
    let mut ok = true;
    while at < bytes.len() {
        match retry(|| native.write(fd, &bytes[at..])) {
            Ok(0) | Err(_) => {
                ok = false;
                break;
            }
            Ok(wrote) => at += wrote,
        }
    }
    if ok && retry(|| native.sync(fd)).is_err() {
        ok = false;
    }
    if native.close(fd).is_err() {
        ok = false;
    }
    if !ok {
        let _ = native.unlink(&name);
    }
    ok
}

#[inline(never)]
fn parse_prior_successor(
    p256: P256,
    encoded: &[u8],
    parent: &verified::Checkpoint,
    epoch_start: u64,
    prev_head: Hash,
    rot_head: Hash,
    prior_buf: &mut [u8; PRIOR_SUCCESSOR],
) -> Result<PriorInfo, Failure> {
    use Failure::Refused;
    let successor = SignedSuccessor::decode(p256, encoded).map_err(|_| Refused)?;
    if successor.head().ok() != Some(rot_head) {
        return Err(Refused);
    }
    let succ_body = HubWire.successor(encoded).and_then(|b| HubWire.body(b)).ok_or(Refused)?;
    if succ_body.collection != parent.collection
        || succ_body.parent != prev_head
        || !matches!(succ_body.kind, 2 | 8)
        || succ_body.version != epoch_start
        || succ_body.epoch != parent.epoch
        || !succ_body.manifest
    {
        return Err(Refused);
    }
    let succ_len = encoded.len();
    if succ_len > MAX_SUCCESSOR_V2 {
        return Err(Refused);
    }
    let in_ram = if succ_len <= PRIOR_SUCCESSOR {
        prior_buf[..succ_len].copy_from_slice(encoded);
        true
    } else {
        false
    };
    let kind = match HubWire.manifest(encoded).ok_or(Refused)? {
        Manifest::Merkle(root) => {
            if root.count == 0 && root.hash != proto_merkle::EMPTY {
                return Err(Refused);
            }
            PriorKind::Merkle(root)
        }
        Manifest::Inline => {
            let checkpoint = verified::Checkpoint { version: epoch_start, head: rot_head, ..*parent };
            let mut total = 0u32;
            let mut prev_book: Option<Book> = None;
            for pair in cutover::carried_sources(&successor, &checkpoint).map_err(|_| Refused)? {
                let [before, _] = pair.map_err(|_| Refused)?;
                if before.revision == 0 || prev_book.is_some_and(|p| p >= before.book) {
                    return Err(Refused);
                }
                prev_book = Some(before.book);
                total = total.checked_add(1).ok_or(Refused)?;
            }
            PriorKind::Inline { total }
        }
    };
    Ok(PriorInfo { prev_head, rot_head, version: epoch_start, succ_len, in_ram, kind })
}

#[inline(never)]
pub(super) fn load_prior<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    stored: &Stored,
    sign: &mut Signer<'_, P, R>,
    p256: P256,
    parent: &verified::Checkpoint,
    epoch_start: u64,
    roster: &mut Work<'_>,
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8],
    prior_buf: &mut [u8; PRIOR_SUCCESSOR],
) -> Result<Option<PriorInfo>, Failure> {
    use Failure::{Refused, Retry};
    if epoch_start == 0 {
        return Ok(None);
    }
    let local_err = |err| if matches!(before_begin(err), Refused) { Refused } else { Failure::LocalIo };
    let rot_head = row::<L::Failure, N>(card, stored, roster, epoch_start)
        .map_err(local_err)?.ok_or(Refused)?;
    let prev_head = row::<L::Failure, N>(card, stored, roster, epoch_start - 1)
        .map_err(local_err)?.ok_or(Refused)?;
    // Reuse cached prior rotation bytes if they cryptographically verify against `rot_head`
    // and `prev_head` from `newt-hub.nhr`, saving 2 POSTs on subsequent slow-link passes.
    if !(card.lost)() {
        if let Some(len) = read_cached_prior(card.native, card.state, reply) {
            if let Ok(info) = parse_prior_successor(
                p256, &reply[..len], parent, epoch_start, prev_head, rot_head, prior_buf,
            ) {
                return Ok(Some(info));
            }
        }
    }
    let mut page = post_roster_page(link, sign, p256, Some(&prev_head), bucket, body, reply)
        .map_err(before_begin)?
        .map_err(|failure| if L::status(&failure) == Some(REFUSED) { Refused } else { Retry })?;
    if page.genesis.is_some() {
        return Err(Refused);
    }
    let successor = page.next().ok_or(Refused)?.map_err(|_| Refused)?;
    let encoded = successor.encoded();
    let info = parse_prior_successor(
        p256, encoded, parent, epoch_start, prev_head, rot_head, prior_buf,
    )?;
    let cached = !(card.lost)() && write_cached_prior(card.native, card.state, encoded);
    if !info.in_ram && !cached {
        return Err(Retry);
    }
    Ok(Some(info))
}

#[inline(never)]
fn manifest_page_cache_path(state: &str, out: &mut Path) -> Option<()> {
    write!(out, "{state}/newt-hub.nhm").ok()
}

#[inline(never)]
fn read_cached_manifest_page<N: Native>(
    native: &mut N,
    state: &str,
    expected_start: u32,
    expected_count: u32,
    buf: &mut [u8],
) -> Option<usize> {
    let mut name = Path::empty();
    manifest_page_cache_path(state, &mut name)?;
    let fd = retry(|| native.open(&name, Open::ReadNonblock)).ok()?;
    let read_result = (|| -> Option<usize> {
        let info = retry(|| native.fstat(fd)).ok()?;
        if info.kind != Kind::Regular || info.size <= 8 {
            return None;
        }
        let len = usize::try_from(info.size).ok()?;
        if len > buf.len() {
            return None;
        }
        let mut at = 0;
        while at < len {
            let got = retry(|| native.read(fd, &mut buf[at..len])).ok()?;
            if got == 0 {
                return None;
            }
            at += got;
        }
        let start = u32::from_le_bytes(buf[0..4].try_into().ok()?);
        let count = u32::from_le_bytes(buf[4..8].try_into().ok()?);
        (start == expected_start && count == expected_count).then_some(len)
    })();
    let _ = native.close(fd);
    read_result
}

#[inline(never)]
fn write_cached_manifest_page<N: Native>(
    native: &mut N,
    state: &str,
    start: u32,
    count: u32,
    bytes: &[u8],
) -> bool {
    let mut name = Path::empty();
    if manifest_page_cache_path(state, &mut name).is_none() {
        return false;
    }
    match native.unlink(&name) {
        Ok(()) | Err(IoError::Missing) => {}
        Err(_) => return false,
    }
    let Ok(fd) = retry(|| native.open(&name, Open::CreateExclusive)) else {
        return false;
    };
    let mut header = [0u8; 8];
    header[0..4].copy_from_slice(&start.to_le_bytes());
    header[4..8].copy_from_slice(&count.to_le_bytes());
    let write_all = |native: &mut N, slice: &[u8]| -> bool {
        let mut at = 0;
        while at < slice.len() {
            match retry(|| native.write(fd, &slice[at..])) {
                Ok(0) | Err(_) => return false,
                Ok(wrote) => at += wrote,
            }
        }
        true
    };
    let mut ok = write_all(native, &header) && write_all(native, bytes);
    if ok && retry(|| native.sync(fd)).is_err() {
        ok = false;
    }
    if native.close(fd).is_err() {
        ok = false;
    }
    if !ok {
        let _ = native.unlink(&name);
    }
    ok
}

#[inline(never)]
fn parse_merkle_page(
    root: proto_merkle::Root,
    start: u32,
    count: usize,
    bytes: &[u8],
    carried_buf: &mut CarriedBuffer,
    state: &mut CarriedState,
) -> Result<(), Failure> {
    use Failure::Authentication;
    let saved_len = carried_buf.len;
    let saved_last = state.last_fetched;
    let parsed = (|| -> Result<(), Failure> {
        for row in merkle::paged(root, start, count, bytes).map_err(|_| Authentication)? {
            let row = parse_carried(row.map_err(|_| Authentication)?.encoded())?;
            if state.last_fetched.is_some_and(|p| p >= row.source.book) {
                return Err(Authentication);
            }
            state.last_fetched = Some(row.source.book);
            if !carried_buf.push(row) {
                return Err(Authentication);
            }
        }
        Ok(())
    })();
    if parsed.is_err() {
        carried_buf.len = saved_len;
        state.last_fetched = saved_last;
    }
    parsed
}

/// Refill carried rows for the current batch. Returns `Ok(true)` iff a Merkle
/// manifest page was fetched over the network and durably cached in `newt-hub.nhm`
/// so a slow-link timeout before the batch commits can reuse it on the next pass.
#[inline(never)]
pub(super) fn refill_carried<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    sign: &mut Signer<'_, P, R>,
    prior: Option<PriorInfo>,
    prior_buf: &[u8; PRIOR_SUCCESSOR],
    parent: &verified::Checkpoint,
    needed: usize,
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8],
    carried_buf: &mut CarriedBuffer,
    state: &mut CarriedState,
) -> Result<bool, Failure> {
    use Failure::Authentication;
    let Some(info) = prior else { return Ok(false); };
    let total = info.total();
    if carried_buf.remaining() >= needed || state.next_fetch >= total {
        return Ok(false);
    }
    carried_buf.compact();
    let space = CARRIED_CAP - carried_buf.remaining();
    let count = space.min((total - state.next_fetch) as usize);
    if count == 0 {
        return Ok(false);
    }
    match info.kind {
        PriorKind::Merkle(root) => {
            if !(card.lost)() {
                if let Some(len) = read_cached_manifest_page(
                    card.native, card.state, state.next_fetch, count as u32, reply,
                ) {
                    if parse_merkle_page(root, state.next_fetch, count, &reply[8..len], carried_buf, state).is_ok() {
                        state.next_fetch += count as u32;
                        return Ok(false);
                    }
                }
            }
            let len = fetch_page(link, sign, &info.rot_head, state.next_fetch, count, bucket, body, reply)?;
            let page_bytes = reply.get(..len).ok_or(Authentication)?;
            parse_merkle_page(root, state.next_fetch, count, page_bytes, carried_buf, state)?;
            let cached = !(card.lost)()
                && write_cached_manifest_page(card.native, card.state, state.next_fetch, count as u32, page_bytes);
            state.next_fetch += count as u32;
            Ok(cached)
        }
        PriorKind::Inline { .. } => {
            let p256 = P256::of::<P>();
            let checkpoint = verified::Checkpoint { version: info.version, head: info.rot_head, ..*parent };
            let inline_bytes: &[u8] = if info.in_ram {
                &prior_buf[..info.succ_len]
            } else if let Some(len) = (!(card.lost)()).then(|| read_cached_prior(card.native, card.state, reply)).flatten()
                .filter(|&len| len == info.succ_len)
            {
                &reply[..len]
            } else {
                let mut page = post_roster_page(link, sign, p256, Some(&info.prev_head), bucket, body, reply)
                    .map_err(|_| Failure::Retry)?
                    .map_err(|_| Failure::Retry)?;
                if page.genesis.is_some() {
                    return Err(Authentication);
                }
                let succ = page.next().ok_or(Authentication)?.map_err(|_| Authentication)?;
                succ.encoded()
            };
            let successor = SignedSuccessor::decode(p256, inline_bytes)
                .map_err(|_| Authentication)?;
            if successor.head().ok() != Some(info.rot_head) {
                return Err(Authentication);
            }
            for pair in cutover::carried_sources(&successor, &checkpoint)
                .map_err(|_| Authentication)?
                .skip(state.next_fetch as usize)
                .take(count)
            {
                let [before, after] = pair.map_err(|_| Authentication)?;
                let row = Carried {
                    source: Observation { book: before.book, revision: before.revision, digest: before.digest },
                    replacement: after.digest,
                };
                if state.last_fetched.is_some_and(|p| p >= row.source.book) {
                    return Err(Authentication);
                }
                state.last_fetched = Some(row.source.book);
                if !carried_buf.push(row) {
                    return Err(Authentication);
                }
            }
            state.next_fetch += count as u32;
            Ok(false)
        }
    }
}

#[inline(never)]
fn fetch_page<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    head: &Hash,
    start: u32,
    count: usize,
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8],
) -> Result<usize, Failure> {
    let mut req = merkle::page(head, start, count, body).map_err(|_| Failure::Retry)?;
    sign.post_body(link, MANIFEST_PAGE, &mut req, bucket, reply)
        .map_err(|_| Failure::Retry)?
        .map_err(|_| Failure::Retry)
}

fn parse_carried(encoded: &[u8]) -> Result<Carried, Failure> {
    use Failure::Authentication;
    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    let row = codec.decode(Form::ManifestRow, encoded).map_err(|_| Authentication)?;
    let src = codec.decode(Form::InventoryRow, row.named(Name::Source).map_err(|_| Authentication)?.encoded())
        .map_err(|_| Authentication)?;
    let book: Book = src.named(Name::Id).and_then(|v| v.bytes())
        .map_err(|_| Authentication)?.try_into().map_err(|_| Authentication)?;
    let revision = u32::try_from(src.named(Name::Revision).and_then(|v| v.uint())
        .map_err(|_| Authentication)?).map_err(|_| Authentication)?;
    let digest: Hash = src.named(Name::Digest).and_then(|v| v.bytes())
        .map_err(|_| Authentication)?.try_into().map_err(|_| Authentication)?;
    let replacement: Hash = row.named(Name::Replacement).and_then(|v| v.bytes())
        .map_err(|_| Authentication)?.try_into().map_err(|_| Authentication)?;
    if revision == 0 || revision.checked_add(1).is_none() {
        return Err(Authentication);
    }
    Ok(Carried { source: Observation { book, revision, digest }, replacement })
}
