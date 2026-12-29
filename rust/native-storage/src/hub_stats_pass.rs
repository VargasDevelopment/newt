// SPDX-License-Identifier: MIT
//! All-time library totals in a single encrypted directory. Its first
//! version fits nineteen non-empty origins. A full directory refuses new
//! origins without evicting old ones. Suite 2 creates and renews the
//! directory. An explicit unsupported minimum always blocks publication.
use super::{Card, Link, Network, Outcome, RECORD_CAS, Roster, Signer, Stored, live::Absence, read_live, row};
use crate::{Directory, Native, hub_stats::{self, Counts, View, pack}};
use newt_core::{
    reading_stats_sync::{Origin, lineage::Lineage},
    wire::{get32, put32},
};
use newt_hub_protocol::{
    Encoder, client::{self, Body, Read, Request}, crypto::{NetworkEntropy, TryCryptoRng, hmac_sha256, seal_record, sha256},
    ecdsa::P256Port, roster::{Checkpoint, P256}, wire::{RECORD_BUCKET, Suite},
};

#[path = "hub_history_pass.rs"]
mod history;

type Bucket = [u8; RECORD_BUCKET];
const MIN_CLIENT: u8 = 1;
// Magic, format and minimum client, reserved, roster head (40), then
// max legacy and max global CrossInk counters (8 each). Each row is a
// 16-byte origin followed by two little-endian u32 native counters.
const FIRST: usize = 56;
const ROW: usize = 24;

fn record_id(id_key: &[u8; 32], parts: &[&[u8]]) -> [u8; 16] {
    let mut label = [0; 69];
    let mut end = 0;
    for part in parts {
        label[end..][..part.len()].copy_from_slice(part);
        end += part.len();
    }
    let digest = hmac_sha256(id_key, &label[..end]);
    let mut id = [0; 16];
    id.copy_from_slice(&digest[..16]);
    id
}

fn suite2(room: &Network<'_>) -> bool {
    room.verified.as_ref().is_some_and(|r| r.min_suite() >= Suite::V2)
}

fn absorb(bytes: &mut [u8], counts: Counts) {
    for (i, count) in counts.into_iter().enumerate() {
        put32(bytes, 4*i, get32(bytes, 4*i).max(count));
    }
}

/// `seat`: take a row even with nothing to count yet.
fn publish(bytes: &mut Bucket, origin: Origin, start: Counts, end: Counts, seat: bool) -> Option<()> {
    let diff = hub_stats::interval(start, end);
    for row in bytes[FIRST..].chunks_exact_mut(ROW) {
        if row[..16] == *origin.bytes() || row[..16] == [0; 16] {
            if seat || diff != [0; 2] { row[..16].copy_from_slice(origin.bytes()); }
            absorb(&mut row[16..], diff);
            return Some(());
        }
    }
    (diff == [0; 2]).then_some(())
}

fn validate(bytes: &Bucket) -> Option<()> {
    (bytes[..5] == *b"NWSY\x01" && bytes[5] == MIN_CLIENT && bytes[6..8] == [0; 2]).then_some(())?;
    // Rows must form one unique, dense prefix. Never sum a repeated origin.
    let mut empty = false;
    for (i, row) in bytes[FIRST..].chunks_exact(ROW).enumerate() {
        if row == [0; ROW] { empty = true; continue; }
        if empty || row[..16] == [0; 16] || bytes[FIRST..FIRST+i*ROW].chunks_exact(ROW)
            .any(|prior| prior[..16] == row[..16]) { return None; }
    }
    Some(())
}

/// Raise the shared totals to the card's own. False: the card holds an
/// import that could not be read, and the rest is there.
fn merge<N: Native>(card: &mut Card<'_, N>, lineage: &Lineage, bytes: &mut Bucket, history: bool) -> Option<bool> {
    let local = hub_stats::local(card.native, card.facts)?;
    let (imported, whole) = hub_stats::imports(card.native, card.facts);
    if card.facts.barrier_owed() { return None; }
    absorb(&mut bytes[40..48], pack::read(card.native, lineage.legacy())?);
    absorb(&mut bytes[48..56], imported);
    // Acknowledgement belongs to one collection. Keep the origin fences on
    // the card for the next one. Replaying a row is a max, never an addition.
    for handoff in lineage.handoffs() {
        // A damaged middle pack cannot be bridged or charged to another
        // origin. Keep existing rows and let intact intervals advance.
        if let Some(start) = pack::read(card.native, &handoff.from)
            && let Some(end) = pack::read(card.native, &handoff.to)
        {
            publish(bytes, handoff.from.origin(), start, end, false)?;
        }
    }
    let fence = pack::read(card.native, lineage.fence())?;
    // Months from before the fence need a row to hang from as well.
    publish(bytes, lineage.origin(), fence, local, history && fence != [0; 2])?;
    Some(whole)
}

/// Where this card stands among the directory's rows.
#[derive(Clone, Copy, Default)]
struct Place {
    me: Option<usize>,
    /// The other rows whose reading this card may already hold, one bit each.
    inside: u32,
    /// The directory lacks some of this card's reading.
    short: bool,
}

// Membership and Sync project the same confirmed directory. A card's fence
// can include more history than its surviving rows in a fresh collection.
// `legacy`: this card's own part of the directory's legacy counts, which are
// the largest of any card's and so cannot say what this card has sent.
fn project(bytes: &Bucket, origin: Origin, fence: Counts, legacy: Counts,
    mut overlap: impl FnMut(Origin) -> Option<Counts>,
) -> (View, Place) {
    let mut own: Counts = core::array::from_fn(|i| get32(bytes, 40 + 4*i));
    let mut sent = legacy;
    let mut peers = [0u32; 2];
    let mut through = fence;
    let mut place = Place::default();
    for (index, row) in bytes[FIRST..].as_chunks::<ROW>().0.iter().enumerate() {
        let Some(id) = row.first_chunk().copied().and_then(Origin::new) else { break };
        let shared = if id == origin {
            place.me = Some(index);
            None
        } else {
            let shared = overlap(id);
            place.inside |= u32::from(shared != Some([0; 2])) << index;
            shared
        };
        for i in 0..2 {
            let value = get32(row, 16 + 4*i);
            let here = shared.map_or(value, |limit| limit[i].min(value));
            own[i] = own[i].saturating_add(here);
            // An unknown overlap proves nothing about this card's reading.
            if id == origin || shared.is_some() { sent[i] = sent[i].saturating_add(here); }
            peers[i] = peers[i].saturating_add(value - here);
            if id == origin { through[i] = fence[i].saturating_add(value); }
        }
    }
    place.short = (0..2).any(|i| sent[i] < through[i]);
    // Without peer reading, leave an incomplete directory for load_view
    // to reject so All time keeps its local label.
    let native = if peers == [0; 2] { own } else {
        core::array::from_fn(|i| own[i].max(through[i]).saturating_add(peers[i]))
    };
    let imports = core::array::from_fn(|i| get32(bytes, 48 + 4*i));
    (View { native, through, imports }, place)
}

struct Version {
    revision: u32,
    digest: [u8; 32],
}

#[inline(never)]
fn fetch<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L, card: &mut Card<'_, N>, stored: &Stored, sign: &mut Signer<'_, P, R>,
    head: &Checkpoint, id: &[u8; 16], absence: Absence, room: &mut Network<'_>,
) -> Result<Option<Version>, Outcome<L::Failure>> {
    let p256 = P256::of::<P>();
    let Some(live) = read_live(link, card, stored, sign, absence, head, id, room)? else { return Ok(None) };
    let reply = room.reply.get(..live.len).ok_or(Outcome::Refused)?;
    let Ok(Read::Record(record)) = Read::decode(p256, reply, &head.collection, id) else { return Err(Outcome::Refused) };
    let version = Version { revision: record.revision().map_err(|_| Outcome::Refused)?, digest: record.digest() };
    let mut failure = Outcome::Refused;
    let admitted = if let Some(proof) = live.migration {
        record.admit_migration(&proof)
    } else {
        let Roster::Known(chain) = stored.roster() else { return Err(Outcome::Refused) };
        record.admit(head, |writer| {
            if writer.version < u64::from(chain.epoch_start()) {
                return Err(newt_hub_protocol::client::Error::Refused);
            }
            let hash = row(card, stored, &mut room.roster, writer.version)
                .map_err(|error| { failure = error; newt_hub_protocol::client::Error::Refused })?
                .ok_or(newt_hub_protocol::client::Error::Refused)?;
            Ok(Checkpoint { version: writer.version, head: hash, ..*head })
        })
    }.map_err(|_| failure)?;
    let keys = sign.credentials.keys.as_ref().ok_or(Outcome::Keyless)?;
    admitted.open_payload(&keys.content, room.turn.bucket).map_err(|_| Outcome::Refused)?;
    Ok(Some(version))
}

// The pin exposes ordinary seal_position and opaque seal_replacement only.
// Use its record AEAD and canonical encoder with an ordinary writer header.
fn seal(entropy: &mut NetworkEntropy<impl TryCryptoRng>, key: &[u8; 32], head: &Checkpoint,
    id: &[u8; 16], base: Option<&Version>, bytes: &mut Bucket, out: &mut [u8],
) -> Option<usize> {
    let mut writer = Encoder::new(out);
    writer.array(4).ok()?;
    writer.array(9).ok()?;
    for n in [20, 1, 1] { writer.uint(n).ok()?; }
    writer.bytes(&head.collection).ok()?;
    writer.bytes(id).ok()?;
    writer.uint(u64::from(base.map_or(0, |v| v.revision).checked_add(1)?)).ok()?;
    writer.uint(head.epoch).ok()?;
    match base {
        Some(v) => writer.bytes(&v.digest),
        None => writer.null(),
    }.ok()?;
    writer.array(3).ok()?;
    writer.uint(21).ok()?;
    writer.uint(head.version).ok()?;
    writer.bytes(&head.head).ok()?;
    let header = writer.finish();
    let sealed = seal_record(entropy, key, &header[1..], bytes).ok()?;
    let offset = header.len();
    let mut writer = Encoder::new(&mut out[offset..]);
    writer.bytes(&sealed.nonce).ok()?;
    writer.bytes(bytes).ok()?;
    writer.bytes(&sealed.tag).ok()?;
    Some(offset + writer.finish().len())
}

/// Only a receipt for this request and envelope confirms the write. A conflict
/// also arrives as HTTP 200, and the next Sync must merge again.
#[inline(never)]
fn cas<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L, sign: &mut Signer<'_, P, R>, head: &Checkpoint, id: &[u8; 16], base: Option<&Version>,
    room: &mut Network<'_>,
) -> Result<[u8; 32], Outcome<L::Failure>> {
    let keys = sign.credentials.keys.as_ref().ok_or(Outcome::Keyless)?;
    let len = seal(sign.entropy, &keys.content, head, id, base, room.turn.bucket, room.turn.envelope)
        .ok_or(Outcome::Unavailable)?;
    let envelope = &room.turn.envelope[..len];
    let digest = sha256(envelope);
    let request = Request::RecordCas { base: base.map(|v| v.revision), envelope };
    let Ok(body) = &mut Body::new(&request, room.body) else { return Err(Outcome::Refused) };
    let len = sign.post_body(link, RECORD_CAS, body, room.turn.bucket, room.reply)?.map_err(Outcome::Link)?;
    let receipt = room.reply.get(..len).ok_or(Outcome::Unconfirmed)?;
    match sign.service().outcome(receipt, body.operation(), body.digest()) {
        Ok(client::Outcome::Committed(hash)) if hash == digest => Ok(digest),
        _ => Err(Outcome::Unconfirmed),
    }
}

/// After a confirmed membership change, use the same verified roster and
/// signed record path as Sync. Setup need not have a seeded Stats ledger.
#[inline(never)]
pub fn maintain_directory<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng>(
    link: &mut L, card: &mut Card<'_, N>, credentials: &super::DeviceCredentials,
    room: &mut Network<'_>, entropy: &mut NetworkEntropy<R>,
) -> Result<(), Outcome<L::Failure>> {
    let (_, mut stored) = super::ready_roster(card, &credentials.checkpoint.collection, room)
        .ok_or(Outcome::Unsaved)?;
    let mut sign = Signer::<P, R> { credentials, entropy, signer: core::marker::PhantomData };
    let chain = super::catch_up(link, card, &mut sign, P256::of::<P>(), Suite::V2, &mut stored, room)?;
    super::trust(card, &credentials.checkpoint, &chain, &mut stored, room)?;
    let head = Checkpoint { collection: *chain.collection(), head: *chain.head(),
        version: chain.version().into(), epoch: chain.epoch() };
    update(link, card, &stored, &mut sign, &head, room, Purpose::Membership)
}

pub(super) enum Purpose { Membership, Sync }

// Never rebind a newer or divergent directory to an older local head.
fn ancestor<N: Native>(card: &mut Card<'_, N>, stored: &Stored, room: &mut Network<'_>) -> Option<bool> {
    let Roster::Known(chain) = stored.roster() else { return None };
    let heads = &mut room.reply.as_chunks_mut::<32>().0[..=usize::from(chain.version())];
    let mut file = super::RecordFile::roster(card.native, card.facts, card.state)?;
    super::roster::heads::<_, super::HubWire>(&mut file, stored, 0, heads, room.roster.sector)
        .then(|| heads.iter().any(|hash| *hash != [0; 32] && hash[..] == room.turn.bucket[8..40]))
}

/// For Sync, Ok only when the totals and the months both finished, with all
/// that the card holds.
#[inline(never)]
pub(super) fn update<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng>(
    link: &mut L, card: &mut Card<'_, N>, stored: &Stored, sign: &mut Signer<'_, P, R>,
    head: &Checkpoint, room: &mut Network<'_>, purpose: Purpose,
) -> Result<(), Outcome<L::Failure>> {
    let keys = sign.credentials.keys.as_ref().ok_or(Outcome::Keyless)?;
    let sync = matches!(purpose, Purpose::Sync);
    let mut lineage = None;
    let lineage = hub_stats::load_in(card.native, card.facts, room.turn.bucket, &mut lineage)
        .ok()
        .and_then(|()| lineage)
        .filter(|l| Some(*l.creator()) == hub_stats::creator(&sign.credentials.device));
    if sync && lineage.is_none() { return Err(Outcome::Unsaved); }
    let id = record_id(&keys.id, &[b"newt-stats-dir-1", &head.collection]);
    let proof = |room: &Network<'_>| if suite2(room) { Absence::Prove } else { Absence::ReadOnly };
    let base = fetch(link, card, stored, sign, head, &id, proof(room), room)?;
    let before = if base.is_some() {
        validate(room.turn.bucket).ok_or(Outcome::Refused)?;
        if room.turn.bucket[8..40] != head.head && !(suite2(room) && ancestor(card, stored, room) == Some(true)) {
            return Err(Outcome::Refused);
        }
        Some(sha256(room.turn.bucket))
    } else {
        if !suite2(room) { return Err(Outcome::Refused); }
        room.turn.bucket.fill(0);
        room.turn.bucket[..5].copy_from_slice(b"NWSY\x01");
        room.turn.bucket[5] = MIN_CLIENT;
        None
    };
    room.turn.bucket[8..40].copy_from_slice(&head.head);
    // Suite 2 also carries the months behind the totals.
    let history = sync && suite2(room);
    let mut whole = match &lineage {
        Some(lineage) if sync => merge(card, lineage, room.turn.bucket, history).ok_or(Outcome::Unsaved)?,
        _ => true,
    };
    if (card.lost)() { return Err(Outcome::CardLost); }
    if Some(sha256(room.turn.bucket)) != before {
        let expected = cas(link, sign, head, &id, base.as_ref(), room)?;
        let confirmed = fetch(link, card, stored, sign, head, &id, proof(room), room)?.ok_or(Outcome::Unconfirmed)?;
        if confirmed.digest != expected { return Err(Outcome::Unconfirmed); }
    }
    if let Some(lineage) = &lineage {
        let fence = pack::read_fence(card.native, lineage.fence()).ok_or(Outcome::Unsaved)?;
        // Unreadable: none of it is known to be sent.
        let legacy = pack::read(card.native, lineage.legacy()).unwrap_or_default();
        let (view, place) = project(room.turn.bucket, lineage.origin(), fence.counts, legacy, |id| {
            hub_stats::overlap(card.native, lineage, id, fence, &mut whole)
        });
        whole &= !place.short;
        hub_stats::cache(card.native, card.facts, &head.head, lineage, view, room.roster.sector)
            .ok_or(Outcome::Unconfirmed)?;
        if history { history::update(link, card, stored, sign, head, lineage, place, room)?; }
    }
    if (card.lost)() { return Err(Outcome::CardLost); }
    if sync && !(history && whole) { return Err(Outcome::Unsaved); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_keeps_local_history_below_and_above_the_peer_delta() {
        let mut bytes = [0; RECORD_BUCKET];
        let current = Origin::new([1; 16]).unwrap();
        let retained = Origin::new([2; 16]).unwrap();
        let peer = Origin::new([3; 16]).unwrap();
        absorb(&mut bytes[40..48], [125_802, 5343]);
        publish(&mut bytes, retained, [0; 2], [360, 6], false).unwrap();
        publish(&mut bytes, peer, [0; 2], [418, 5], false).unwrap();
        let fence = [126_480, 5355];
        let (view, _) = project(&bytes, current, fence, [125_802, 5343], |id| (id == peer).then_some([0; 2]));
        assert_eq!(view.apply(fence, [0; 2]), [126_898, 5360]);
        // A stale clone must respect the current row's high water.
        publish(&mut bytes, current, fence, [126_540, 5356], false).unwrap();
        let (view, _) = project(&bytes, current, fence, [125_802, 5343], |id| (id == peer).then_some([0; 2]));
        assert_eq!(view.apply(fence, [0; 2]), [126_958, 5361]);
        assert_eq!(view.apply([126_600, 5357], [0; 2]), [127_018, 5362]);
    }
}
