//! The Slot 501 merge model's checks, over newt_core's rules.
use newt_core::reading_stats_sync::lineage::HANDOFFS;

use crate::world::{Rng, World, day_seconds, turns};

/// (a) Months on X3, a one-way transfer, offline reading on both, sync later.
fn pre_sync_transfer(overlap: bool) -> (World, crate::world::Cells) {
    let mut w = World::default();
    w.device("x3", false);
    w.device("a4", false);
    for day in 1..=30 {
        w.read("x3", if day % 2 == 1 { 1 } else { 2 }, day, 600, 5);
    }
    w.transfer("x3", "a4");
    w.read("x3", 1, 31, 900, 7);
    w.read("a4", 2, 32, 1200, 9);
    w.read("a4", 3, 33, 300, 2);
    if overlap {
        w.read("a4", 1, 31, 400, 3); // the same book and day on both
    }
    w.enable("x3");
    w.enable("a4");
    let merged = w.settle(&["x3", "a4"]);
    (w, merged)
}

#[test]
fn pre_sync_transfer_then_disjoint_reading_is_exact() {
    let (w, merged) = pre_sync_transfer(false);
    assert_eq!(w.wrong(&merged, &[]), []);
}

#[test]
fn pre_sync_divergent_copies_keep_the_larger_side_and_never_over_count() {
    let (w, merged) = pre_sync_transfer(true);
    assert_eq!(w.over(&merged), []);
    assert_eq!(w.truth[&day_seconds(1, 31)] - merged[&day_seconds(1, 31)], 400);
    assert_eq!(w.wrong(&merged, &[day_seconds(1, 31), turns(1)]), []);
}

/// (b) A CrossInk import before the transfer, then a later re-import on A4.
#[test]
fn an_import_on_two_cards_counts_once_and_a_reimport_supersedes() {
    let mut w = World::default();
    w.device("x3", false);
    w.device("a4", false);
    w.import("x3", 1, 5000);
    w.read("x3", 1, 3, 600, 4);
    w.transfer("x3", "a4");
    w.import("a4", 1, 5600); // the same source, read further
    w.import("a4", 2, 700);
    w.enable("x3");
    w.enable("a4");
    let merged = w.settle(&["x3", "a4"]);
    assert_eq!(w.wrong(&merged, &[]), []);
}

/// (c) Both synced; X3's card cloned after its fence; the same cells read
/// offline on both, then settled twice to show it is idempotent.
#[test]
fn a_clone_after_the_fence_is_exact_in_either_sync_order() {
    for order in [["x3", "a4"], ["a4", "x3"]] {
        let mut w = World::default();
        w.device("x3", true);
        w.device("a4", true);
        w.read("x3", 1, 1, 600, 4);
        w.sync("x3");
        w.read("x3", 1, 2, 300, 2); // unsynced when cloned
        w.transfer("x3", "a4");
        for name in ["x3", "a4"] {
            w.read(name, 1, 3, 500, 3);
            w.read(name, 2, 3, 200, 1);
        }
        w.settle(&order);
        let merged = w.settle(&order);
        assert_eq!(w.wrong(&merged, &[]), [], "order {order:?}");
    }
}

/// (d) A card moved X3 -> A4, A4 removed before it syncs, then re-enrolled.
#[test]
fn a_removed_device_publishes_nothing_and_its_reenrolment_publishes_the_card_once() {
    let mut w = World::default();
    w.device("x3", true);
    w.device("a4", true);
    w.read("x3", 1, 1, 600, 4);
    w.sync("x3");
    w.read("x3", 1, 2, 400, 2); // never synced by X3
    w.moved("x3", "a4");
    w.read("a4", 1, 2, 100, 1);
    w.hub.members.remove(&w.tag("a4"));
    w.read("a4", 2, 4, 250, 2);
    let removed = w.settle(&["x3", "a4"]);
    assert_eq!(w.over(&removed), []);
    for (key, unsynced) in [(day_seconds(1, 2), 500), (turns(1), 3), (day_seconds(2, 4), 250), (turns(2), 2)] {
        assert_eq!(w.truth[&key] - removed.get(&key).copied().unwrap_or(0), unsynced);
    }
    w.reenroll("a4");
    let merged = w.settle(&["x3", "a4"]);
    assert_eq!(w.wrong(&merged, &[]), []);
}

/// A card forked more often than it can hold hand-offs loses the oldest:
/// an under-count, never an over-count.
#[test]
fn hand_offs_beyond_the_card_capacity_under_count_and_never_over_count() {
    // One device more than the card's hand-offs plus its current origin.
    let names: [&str; HANDOFFS + 2] = ["d0", "d1", "d2", "d3", "d4", "d5", "d6", "d7"];
    let mut w = World::default();
    for name in names {
        w.device(name, true);
    }
    w.hub.members.clear(); // nobody can publish while the card moves
    for (at, name) in names.iter().enumerate() {
        if at > 0 {
            w.moved(names[at - 1], name);
        }
        w.read(name, 1, 1, 100, 1);
    }
    let last = names[names.len() - 1];
    let tag = w.tag(last);
    w.hub.members.insert(tag);
    let merged = w.settle(&[last]);
    assert_eq!(w.over(&merged), []);
    assert_eq!(w.dropped, 1);
    assert_eq!(merged[&day_seconds(1, 1)], 100 * (names.len() as u32 - 1), "only d0's hand-off dropped");
}

/// A card moved between two devices without reading forks each time but
/// queues no empty hand-off, so idle moves never evict real reading.
#[test]
fn idle_moves_between_devices_keep_every_hand_off() {
    let mut w = World::default();
    w.device("x3", true);
    w.device("a4", true);
    w.hub.members.clear(); // nothing publishes while the card moves
    w.read("x3", 1, 1, 3600, 20);
    let mut at = "x3";
    for _ in 0..=HANDOFFS {
        let to = if at == "x3" { "a4" } else { "x3" };
        w.moved(at, to);
        at = to;
    }
    let tag = w.tag(at);
    w.hub.members.insert(tag);
    let merged = w.settle(&[at]);
    assert_eq!(w.dropped, 0);
    assert_eq!(w.wrong(&merged, &[]), []);
}

/// A card whose lineage is lost after it published keeps its packs. Seeding
/// again would fence nothing it already published, so sync stays off.
#[test]
fn a_card_that_lost_its_lineage_after_publishing_never_seeds_again() {
    let mut w = World::default();
    w.device("x3", true);
    w.read("x3", 1, 1, 600, 4);
    let published = w.settle(&["x3"]);
    w.card("x3").lineage = None;
    w.read("x3", 1, 2, 300, 2);
    let merged = w.settle(&["x3"]);
    assert!(w.card("x3").lineage.is_none());
    assert_eq!(merged, published);
}

fn random_sync_from_start(seed: u64) -> (World, crate::world::Cells) {
    let mut w = World::default();
    let mut r = Rng::new(seed);
    for name in ["d0", "d1", "d2"] {
        w.device(name, true);
        w.mount(name);
    }
    let names = w.names();
    for _ in 0..40 {
        let a = names[r.below(3) as usize];
        let b = names.iter().copied().filter(|n| *n != a).nth(r.below(2) as usize).expect("another device");
        // A transfer or move overwrites the destination card, which loses its
        // unsynced reading in real life too, so the destination syncs first.
        match r.percent() {
            0..60 => w.read(a, r.below(3) as u8 + 1, r.below(6) as u16 + 1, r.below(900) as u32 + 1, r.below(10) as u32),
            60..75 => w.sync(a),
            75..85 => {
                w.sync(b);
                w.transfer(a, b);
            }
            85..93 => {
                w.sync(b);
                w.moved(a, b);
            }
            _ => w.reenroll(a),
        }
    }
    let first = r.below(3) as usize;
    let order = [names[first], names[(first + 1) % 3], names[(first + 2) % 3]];
    let merged = w.settle(&order);
    (w, merged)
}

/// Exact unless a card forked past its hand-off capacity, which drops the
/// oldest hand-off: then never over.
#[test]
fn sync_from_start_random_runs_are_exact() {
    let mut dropped = 0;
    for seed in 0..2_000 {
        let (w, merged) = random_sync_from_start(seed);
        if w.dropped == 0 {
            assert_eq!(w.wrong(&merged, &[]), [], "seed {seed}");
        } else {
            dropped += 1;
            assert_eq!(w.over(&merged), [], "seed {seed}");
        }
    }
    eprintln!("runs with a dropped hand-off: {dropped}");
    assert!(dropped < 100, "{dropped} of 2,000 runs dropped a hand-off");
}

fn random_mixed(seed: u64) -> (World, crate::world::Cells) {
    let mut w = World::default();
    let mut r = Rng::new(seed);
    for name in ["d0", "d1", "d2"] {
        w.device(name, false);
    }
    let names = w.names();
    for _ in 0..40 {
        let a = names[r.below(3) as usize];
        let b = names.iter().copied().filter(|n| *n != a).nth(r.below(2) as usize).expect("another device");
        match r.percent() {
            0..55 => w.read(a, r.below(2) as u8 + 1, r.below(4) as u16 + 1, r.below(900) as u32 + 1, r.below(10) as u32),
            55..65 => w.import(a, r.below(2) as u8 + 1, r.below(5000) as u32 + 1),
            65..75 => w.enable(a),
            75..85 => w.sync(a),
            85..95 => w.transfer(a, b),
            _ => w.moved(a, b),
        }
    }
    for name in &names {
        w.enable(name);
    }
    let merged = w.settle(&names);
    (w, merged)
}

#[test]
fn mixed_order_random_runs_never_over_count() {
    for seed in 0..2_000 {
        let (w, merged) = random_mixed(seed);
        assert_eq!(w.over(&merged), [], "seed {seed}");
    }
}

/// Turns from a 528x792 X3 and a 552x768 A4 add as turns: no page conversion.
#[test]
fn forward_page_turns_from_different_screens_add_as_turns() {
    let mut w = World::default();
    w.device("x3", true);
    w.device("a4", true);
    w.read("x3", 1, 1, 60, 7);
    w.read("a4", 1, 2, 60, 5);
    let merged = w.settle(&["x3", "a4"]);
    assert_eq!(merged[&turns(1)], 12);
}
