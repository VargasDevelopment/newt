// SPDX-License-Identifier: MIT

//! Read the envelope and authenticate its rotation evidence against the card.
use super::{Card, Link, Native, Network, Outcome, RECORD_READ, Signer, Stored, post_roster_page, refused, row};
use crate::hub_wire::{HubWire, Manifest};
use newt_core::hub_roster_state::Roster;
use newt_hub_protocol::client::{MigrationProof, Read, Request, merkle};
use newt_hub_protocol::crypto::TryCryptoRng;
use newt_hub_protocol::ecdsa::P256Port;
use newt_hub_protocol::roster::{Checkpoint, P256};

const MANIFEST_PROOF: &str = "/v1/manifest/proof";
// The largest proof has two witnesses with full-width indices and paths.
const WITNESS_BYTES: usize = 1 + merkle::MAX_MANIFEST_ROW + 5 + 2 + 34 * newt_hub_protocol::merkle::DEPTH;
/// All of the roster part that a reply can write to.
pub(super) const PROOF: usize = 3 + 2 * WITNESS_BYTES;

pub(super) struct LiveReply {
    pub(super) len: usize,
    pub(super) migration: Option<MigrationProof>,
}

// Only a reader that may create a record needs a proof of absence.
pub(super) enum Absence { Prove, ReadOnly }

#[inline(never)]
pub(super) fn read_live<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L, card: &mut Card<'_, N>, stored: &Stored, sign: &mut Signer<'_, P, R>,
    absence: Absence, head: &Checkpoint, book: &[u8; 16], room: &mut Network<'_>,
) -> Result<Option<LiveReply>, Outcome<L::Failure>> {
    let p256 = P256::of::<P>();
    let Network { turn, roster, body, reply, .. } = room;
    let len = sign.post(link, RECORD_READ, &Request::RecordRead { book }, turn.bucket, &mut body[..], &mut reply[..])?
        .map_err(Outcome::Link)?;
    // Keep the envelope for Desk. The reply tail holds the roster suffix,
    // and the roster part can hold the proof once both table reads finish.
    let (envelope, rest) = reply.split_at_mut_checked(len).ok_or(Outcome::Refused)?;
    let record = match Read::decode(p256, envelope, &head.collection, book).map_err(|error| refused(&error))? {
        Read::Absent if head.epoch == 0 || matches!(absence, Absence::ReadOnly) => return Ok(None),
        Read::Absent => None,
        Read::Dropped(_) => return Err(Outcome::Rotation),
        Read::Record(record) => {
            if record.migration_parent().map_err(|error| refused(&error))?.is_none() {
                return Ok(Some(LiveReply { len, migration: None }));
            }
            Some(record)
        }
    };
    let Roster::Known(chain) = stored.roster() else { return Err(Outcome::Refused) };
    let version = u64::from(chain.epoch_start());
    let previous = version.checked_sub(1).ok_or(Outcome::Refused)?;
    let parent = row(card, stored, roster, previous)?.ok_or(Outcome::Refused)?;
    let rotation = row(card, stored, roster, version)?.ok_or(Outcome::Refused)?;
    let mut page = post_roster_page(link, sign, p256, Some(&parent), turn.bucket, &mut body[..], rest)
        .map_err(retry_evidence::<L>)?.map_err(evidence_failure::<L>)?;
    if page.genesis.is_some() {
        return Err(Outcome::Refused);
    }
    let successor = page.next().ok_or(Outcome::Refused)?.map_err(|error| refused(&error))?;
    if successor.head().ok() != Some(rotation) {
        return Err(Outcome::Refused);
    }
    let adopted = |at| {
        if at == previous { Some(parent) }
        else if at == version { Some(rotation) }
        else { None }
    };
    let migration = match HubWire.manifest(successor.encoded()).ok_or(Outcome::Refused)? {
        Manifest::Inline => match record {
            Some(record) => record.verify_migration(head, &successor, adopted),
            None => return Ok(None),
        },
        Manifest::Merkle(root) => {
            let mut request = merkle::proof(&rotation, book, &mut body[..]).map_err(|error| refused(&error))?;
            let len = sign.post_body(link, MANIFEST_PROOF, &mut request, turn.bucket, &mut roster.part[..PROOF])
                .map_err(retry_evidence::<L>)?.map_err(evidence_failure::<L>)?;
            let proof = roster.part.get(..len).ok_or(Outcome::Refused)?;
            match record {
                Some(record) => record.verify_merkle_migration(head, &successor, adopted, proof),
                None => {
                    if merkle::proved(root, book, proof).map_err(|error| refused(&error))?.is_some() {
                        return Err(Outcome::Refused);
                    }
                    return Ok(None);
                }
            }
        }
    }.map_err(|error| refused(&error))?;
    Ok(Some(LiveReply { len, migration: Some(migration) }))
}

fn evidence_failure<L: Link>(failure: L::Failure) -> Outcome<L::Failure> {
    match L::status(&failure) {
        None | Some(408 | 429 | 500..=599) => Outcome::Unsaved,
        Some(_) => Outcome::Refused,
    }
}

fn retry_evidence<L: Link>(outcome: Outcome<L::Failure>) -> Outcome<L::Failure> {
    match outcome {
        Outcome::Link(failure) => evidence_failure::<L>(failure),
        other => other,
    }
}
