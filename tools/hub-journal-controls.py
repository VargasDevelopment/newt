#!/usr/bin/env python3
"""Private journal negative controls. Run this command under the build lock."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

import hub_workspace


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("hub_source", type=Path)
    parser.add_argument("scratch_root", type=Path)
    parser.add_argument("--cargo-home", type=Path, help="local cache containing the pinned Hub archives")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    toolchain = root / ".toolchain/rust"
    cargo = toolchain / "toolchain/bin/cargo"
    with tempfile.TemporaryDirectory(prefix="hub-journal-controls-", dir=args.scratch_root) as directory:
        tree = Path(directory)
        fw = tree / "worktrees/firmware"
        hub = tree / "protocol"
        shutil.copytree(root / "rust", fw / "rust", ignore=shutil.ignore_patterns("target"))
        hub.mkdir()
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copyfile(args.hub_source / name, hub / name)
        shutil.copytree(args.hub_source / "crates", hub / "crates")
        activation = hub / "crates/hub-protocol/src/device/activation.rs"
        credentials = hub / "crates/hub-protocol/src/device/credentials.rs"
        seal = hub / "crates/hub-protocol/src/device/seal.rs"
        durable = fw / "rust/core/src/durable.rs"
        journal = fw / "rust/native-storage/src/hub_journal.rs"
        card = fw / "rust/native-storage/src/hub_file.rs"
        store = fw / "rust/native-storage/src/hub_store.rs"
        forget = fw / "rust/native-storage/src/hub_forget.rs"
        stores = fw / "rust/native-storage/tests/hub_store.rs"

        def storage(case):
            return "newt-native-storage", "hub_store", case

        def device(case):
            return "newt-hub-protocol", "device", case

        matrix = storage("activation_claims_only_what_a_cold_read_can_establish")
        later = storage("a_later_owner_neither_reads_nor_settles_unsynced_bytes_into_a_newer_journal")
        retry = storage("off_retry_and_trust_replacement_revoke_an_enabled_fallback")
        larger = storage("a_larger_journal_or_not_a_file_is_unreadable_and_never_written")
        off = storage("only_the_journals_own_result_lets_forget_empty_the_roster")
        cutover = fw / "rust/core/src/hub_cutover.rs"
        immutable = ("newt-native-storage", "hub_cutover", "signing_a_removal_keeps_its_original_sealed_key_and_request")
        controls = [
            (cutover, "self.phase == Phase::Staging", "self.phase != Phase::Empty",
             immutable, "draft must bar abort"),
            (cutover, "PACKAGE + offset, signature", "PACKAGE + offset + 1, signature",
             immutable, "signature write changed the prepared package"),
            (cutover, "matches!(self.phase, Phase::Prepared(_)) && self.mirrored",
             "matches!(self.phase, Phase::Prepared(_))",
             ("newt-native-storage", "hub_cutover", "an_interrupted_draft_cannot_sign_before_it_is_mirrored"),
             "one durable draft copy cannot enable signing"),

            (forget, "while next_book(native, state, path, offset)? {",
             "while false && next_book(native, state, path, offset)? {",
             storage("forget_removes_hub_places_and_preserves_ordinary_reading_records"),
             "nh0123456789abc.nhb survived Forget"),
            (forget, "for file in [months::FILE.name, books::FILE.name] {", "for file in [books::FILE.name] {",
             storage("forget_removes_hub_places_and_preserves_ordinary_reading_records"),
             "newt-hub.nhh survived Forget"),
            (forget, "for file in [months::FILE.name, books::FILE.name] {", "for file in [months::FILE.name] {",
             storage("forget_removes_hub_places_and_preserves_ordinary_reading_records"),
             "newt-hub.nht survived Forget"),
            (card, " || info.size > wanted {", " {", larger, "left: Err(Corrupt)"),
            (forget, "(report.journal == Saved::Saved)", "(report.key == Saved::Saved)", off, "an unconfirmed save"),
            (forget, "ForgetRole::AcknowledgedPrivateForget", "ForgetRole::Member", off,
             "a warned Forget of"),
            (forget, "status == Status::Off)", "status != Status::Off)", off, "Off"),
            (forget, "JournalLoad::Empty | JournalLoad::Corrupt => true,\n            JournalLoad::Newer | JournalLoad::Failed => false,",
             "JournalLoad::Empty | JournalLoad::Corrupt | JournalLoad::Newer => true,\n            JournalLoad::Failed => false,",
             off, "a newer version's"),
            (forget, "JournalLoad::Empty | JournalLoad::Corrupt => true,\n            JournalLoad::Newer | JournalLoad::Failed => false,",
             "JournalLoad::Empty | JournalLoad::Corrupt | JournalLoad::Failed => true,\n            JournalLoad::Newer => false,",
             off, "larger"),
            (forget, "Read::Newer(newer) => warned.map(|_| Forget::Newer(newer)),",
             "Read::Newer(newer) => Some(Forget::Newer(newer)),", off, "a newer firmware's"),
            # A roster save cannot become an Off: these do not compile.
            (stores, "hub_forget::roster(off(), empty_roster(&mut file), warned)",
             "hub_forget::roster(hub_slots::Saved::Saved(()), empty_roster(&mut file), warned)", off,
             "expected `Off`, found `Saved<()>`"),
            (stores, "let off = || Off::read(&mut journal(&mut Card::new())).unwrap();", "let off = || Off(());", off,
             "error[E0423]: cannot initialize a tuple struct which contains private fields"),
            (activation, "JournalLoad::Failed => return Restored::Unreadable,",
             "JournalLoad::Failed => { self.evidence = Evidence::Known(Status::Off); return Restored::Unreadable; }",
             matrix, "unreadable restore gave write authority"),
            (store, "else if attempted {\n        Saved::Unconfirmed",
             "else if attempted {\n        Saved::NotSaved",
             matrix, "NotSaved after a write attempt"),
            (durable, "if !mirror || saved != Commit::Saved {",
             "if core::hint::black_box(true) || !mirror || saved != Commit::Saved {",
             matrix, "revocation left an enabled fallback slot"),
            (durable, "let saved = commit_bytes(transaction.0, SLOT_KEYS[target], encoded, readback);",
             "let saved = commit_bytes(transaction.0, SLOT_KEYS[selected.unwrap_or(target)], encoded, readback);",
             ("newt-core", "record_save", "prevalidated_save_matches_shipping_save"), "same calls and bytes"),
            (store, "StorageOpen::Damaged => return (JournalLoad::Corrupt, JournalSuite::DEFAULT),",
             "StorageOpen::Damaged => return (JournalLoad::Failed, JournalSuite::DEFAULT),",
             storage("a_smaller_journal_is_off_and_a_commit_replaces_it"), "left: Err(Failed)"),
            (store, "(Choice::Empty, _) if present => (JournalLoad::Corrupt, JournalSuite::DEFAULT),",
             "(Choice::Empty, _) if present => (JournalLoad::Failed, JournalSuite::DEFAULT),",
             storage("the_card_load_picks_the_slot_record_store_picks"), "both checksums bad"),
            (journal, "                self.wrote = true;\n                if self.file.make(&[0; SECTOR])", "                if self.file.make(&[0; SECTOR])",
             storage("creation_is_a_change_even_if_slot_selection_fails"), "NotSaved after a verified file creation"),
            (journal, "                self.wrote = true;\n                if self.file.make(&[0; SECTOR])", "                if self.file.make(&[0; SECTOR])",
             storage("resizing_is_a_change_even_if_slot_selection_fails"), "NotSaved after resizing"),
            (store, "write_outcome(self.0.readback_durable(), changed,", "write_outcome(true, changed,",
             storage("settling_is_a_change_even_if_slot_selection_fails"), "NotSaved after settling"),
            (journal, "        self.wrote = true;\n        if !self.file.write", "        if !self.file.write",
             storage("mirror_requires_verification_of_the_second_copy"), "left: NotSaved"),
            (card, "if readonly && !self.durable() {", "if false {",
             storage("a_cached_file_shape_cannot_authorize_setup"), "cached shape was trusted: missing=false"),
            (card, "if readonly && !self.durable() {", "if false {",
             later, "a later owner read unsynced bytes"),
            (store, "(Choice::Ambiguous, _) => (JournalLoad::Failed, JournalSuite::DEFAULT),",
             "(Choice::Ambiguous, _) => (JournalLoad::Corrupt, JournalSuite::DEFAULT),",
             storage("an_ambiguous_journal_never_authorizes_setup"), "ambiguous journal looked writable"),
            (card, "self.zero(fd, zeros)) else {\n            self.end();",
             "self.zero(fd, zeros)) else {\n            if let Some(fd) = made { let _ = self.settled(fd); }\n            self.end();",
             storage("failed_creation_never_settles_an_unopened_journal"), "failed open wrote the sector barrier"),
            (card, "Session::Changed(fd) => self.settled(fd) && self.read_exact", "Session::Changed(fd) => self.read_exact",
             storage("a_slot_left_in_the_buffer_never_reads_back_in_the_same_session"), "a buffered slot read back"),
            (card, "Session::Reading(fd) | Session::Judging(fd) | Session::Legacy(fd) | Session::Writing(fd) => {\n                self.read_exact",
             "Session::Reading(fd) | Session::Judging(fd) | Session::Legacy(fd) | Session::Writing(fd) => {\n                self.durable() && self.read_exact",
             storage("a_writable_reopen_settles_before_it_writes"), "a writable reopen did not settle"),
            (card, "        if self.durable() {\n            return true;", "        if true {\n            return true;",
             storage("a_retry_settles_before_it_overwrites_the_only_synced_copy"), "lost both"),
            (card, "self.session = if readonly { Session::Reading(fd) } else { Session::Judging(fd) };",
             "self.session = if readonly { Session::Reading(fd) } else { Session::Judging(fd) };\n"
             "        if !readonly && !self.settled(fd) { return FileOpen::Failed; }",
             later, "the barrier was written to a newer journal"),
            (card, "        self.facts.sync_failed = true;\n        let written", "        let written",
             storage("a_slot_left_in_the_buffer_never_reads_back_in_the_same_session"), "a buffered slot read back"),
            (store, "changed && !mirrored && effective.is_some_and(|suite| self.reconcile(journal, suite))",
             "changed && effective.is_some_and(|suite| self.reconcile(journal, suite))",
             storage("mirror_requires_verification_of_the_second_copy"), "accepted as verified revocation"),
            (durable, "if !mirror || saved != Commit::Saved {", "if !mirror {",
             storage("an_unconfirmed_first_copy_never_writes_the_selected_slot"), "touched the selected slot"),
            (activation, "Status::Active { enabled: true } if enabled => Outcome::Saved,",
             "Status::Active { enabled: now } if enabled == now => Outcome::Saved,",
             retry, "replace=false: revocation left an older fallback"),
            (activation, "            status == (Status::Active { enabled: false }),\n        );\n        // Starting setup",
             "            false,\n        );\n        // Starting setup", retry, "replace=true: revocation left an older fallback"),
            (activation, "    let Ok(key) = entropy.key() else {",
             "    let mut previous = Zeroizing::new([0; 32]);\n"
             "    if sealing_key.read(&mut previous) == KeyRead::Present {\n"
             "        return seal_credentials(entropy, &previous, credentials, purpose, output, scratch);\n"
             "    }\n    let Ok(key) = entropy.key() else {",
             device("setup_that_replaced_the_key_cannot_report_no_change"), "Setup reused the old key"),
            (activation, "outcome = Outcome::Unconfirmed;\n        }\n        if outcome",
             "outcome = Outcome::NotSaved;\n        }\n        if outcome",
             device("setup_that_replaced_the_key_cannot_report_no_change"), "Setup reported NotSaved after replacing the key"),
            (activation, "(ForgetRole::Member, Evidence::Known(_)) => {\n                return KeyChange::for_empty_key(&mut self.key);\n            }",
             "(ForgetRole::Member, _) => return Ok(KeyChange(())),",
             device("unreadable_active_allows_only_forget_and_verified_forget_reopens_setup"), "right: Err(WarnSoleAuthority)"),
            (activation, "(ForgetRole::Member, Evidence::Known(_)) => {\n                return KeyChange::for_empty_key(&mut self.key);\n            }",
             "(ForgetRole::Member, Evidence::Known(_)) => return Ok(KeyChange(())),",
             device("a_different_card_cannot_authorize_changing_a_live_key"), "changed a live key without a warning"),
            (activation, "== KeyRead::Missing {\n            Ok(Self(()))", "!= KeyRead::Present {\n            Ok(Self(()))",
             device("a_failed_key_read_does_not_authorize_a_key_change"), "failed read counted as Missing"),
            (activation, "let len = seal_credentials(entropy, &key, credentials, purpose, output, scratch)?;\n    match sealing_key.create(permit, &key) {\n        Saved::Saved => Ok(len),",
             "match sealing_key.create(permit, &key) {\n        Saved::Saved => seal_credentials(entropy, &key, credentials, purpose, output, scratch),",
             device("a_sealing_refusal_preserves_the_key_and_the_journal"), "key changed before sealing"),
            (activation, "if checkpoint.collection != credentials.checkpoint.collection {",
             "if false && checkpoint.collection != credentials.checkpoint.collection {",
             device("activation_checks_the_collection_and_reseal_checks_the_key_again"), "activation accepted a different collection"),
            (activation, "    if sealing_key.read(&mut key) != KeyRead::Present {",
             "    if false && sealing_key.read(&mut key) != KeyRead::Present {",
             device("activation_checks_the_collection_and_reseal_checks_the_key_again"), "reseal ignored failure to re-read the key"),
            (store, " && *readback == *key", "", storage("a_different_durable_key_cannot_confirm_creation"),
             "reconciliation accepted a different durable key"),
            (store, "        _ => return Slot::Newer,",
             "        _ => return Slot::Corrupt,",
             storage("outer_newer_slot_wins_over_valid_v1_and_keeps_disk_and_key_byte_identical"), "v3 slot 0 alone: load"),
            (store, "|| u32::from_le_bytes(*checksum) != fnv1a(body)",
             "|| (get32(bytes, 4) == 1 && u32::from_le_bytes(*checksum) != fnv1a(body))",
             storage("damaged_header_with_intact_magic_stays_corrupt_not_newer"), "damaged version (mask 1) looked Newer"),
            (store, "if read.newer {\n            return (JournalLoad::Newer, JournalSuite::DEFAULT);\n        }",
             "if false && read.newer {\n            return (JournalLoad::Newer, JournalSuite::DEFAULT);\n        }",
             storage("outer_newer_slot_wins_over_valid_v1_and_keeps_disk_and_key_byte_identical"), "v3 slot 0 alone: load"),
            (store, "if current_suite.is_some_and(|cur| req.min_suite < cur.min_suite) {",
             "if false && current_suite.is_some_and(|cur| req.min_suite < cur.min_suite) {",
             storage("nhj1_v2_reads_v1_as_suite1_persists_suite_and_enforces_monotonic_min_suite"),
             "JournalSuite { suite: 1, min_suite: 1 }"),
            (store, "                *mirror_slot = true;\n                mirrored = true;",
             "                let _ = mirror_slot;",
             storage("nhj1_v2_reads_v1_as_suite1_persists_suite_and_enforces_monotonic_min_suite"),
             "slot 0 version"),
            (store, "bytes.len() == RECORD_BYTES && classify_slot(bytes) != Slot::Newer",
             "bytes.len() == RECORD_BYTES",
             storage("outer_newer_slot_wins_over_valid_v1_and_keeps_disk_and_key_byte_identical"), "direct commit"),
            (durable, "usize::from(unknown[0])",
             "usize::from(!unknown[0])",
             storage("warned_forget_cut_sweep_over_mixed_newer_and_valid_v1_never_revives_v1"), "revived old v1 as"),
            (durable, "(target, get32(&slots.bytes[1 - target], 8).wrapping_add(1))",
             "(target, 1)",
             storage("warned_forget_stamps_past_newer_slot_sequence"), "first Off copy tied or lost to v3"),
            (durable, "(target, get32(&slots.bytes[1 - target], 8).wrapping_add(1))",
             "(target, slots.valid[target].then(|| get32(&slots.bytes[target], 8).wrapping_add(1)).unwrap_or(1))",
             storage("warned_forget_stamps_past_newer_slot_sequence"), "first Off copy tied or lost to v3"),
            (durable, "usize::from(!matches!(choose_slot(seq, || true), Choice::Slot(1)))",
             "1",
             storage("warned_forget_stamps_past_newer_slot_sequence"), "v3 seq 6 + v3 seq 7: wrong Off sequence"),
            (activation, "_ => return Some((Status::Newer, &[])),\n    };\n    let (length, sealed)",
             "_ => return None,\n    };\n    let (length, sealed)",
             device("outer_and_journal_newer_records_never_connect_or_overwrite_and_require_warned_forget"),
             "boot_status must distinguish Newer"),
            (activation, "if length != sealed.len() {",
             "if length != sealed.len() || length > MAX_RECORD {",
             device("newer_sealing_header_version_or_suite_is_newer_while_damaged_v1_stays_corrupt"),
             "v2 sealing header of 951 B must read Newer"),
            (activation, "Err(super::Error::Newer) => Some((Status::Newer, &[])),",
             "Err(super::Error::Newer) => None,",
             device("newer_sealing_header_version_or_suite_is_newer_while_damaged_v1_stays_corrupt"),
             "boot_status must distinguish Newer"),
            (seal, "if outer < 2 || input.uint() != Ok(Form::LocalSealedRecord as u64) {",
             "if outer < 2 || input.uint().is_err() {",
             device("newer_sealing_header_version_or_suite_is_newer_while_damaged_v1_stays_corrupt"),
             "wrong outer tag with v2 header looked Newer"),
            (credentials, "if super::newer_tagged_version(bytes, Form::DeviceCredentials) {",
             "if false && super::newer_tagged_version(bytes, Form::DeviceCredentials) {",
             device("inner_newer_credentials_inside_aead_never_connect_or_overwrite_and_require_warned_forget"),
             "must fail open_journal with Refusal::Newer"),
            (credentials, "Self::parse_fields(bytes, active, Some(expected_collection))",
             "Self::parse_fields(bytes, active, None)",
             device("wrong_collection_and_bad_payload_refuse_on_and_member_forget"),
             "wrong collection allowed On"),
            (credentials, "if expected_collection.is_some_and(|want| *want != collection) {",
             "if false && expected_collection.is_some_and(|want| *want != collection) {",
             device("wrong_collection_and_bad_payload_refuse_on_and_member_forget"),
             "wrong collection allowed On"),
            (activation, "Err(_) => Err(Refusal::Sealed),",
             "Err(_) => Ok(()),",
             device("wrong_collection_and_bad_payload_refuse_on_and_member_forget"),
             "wrong collection allowed On"),
            (activation, "        let status = self.known()?;\n        let Self {\n            key,\n            evidence,\n            scratch,\n            sealed_len,\n            ..\n        } = self;\n        let work = workspace(scratch.borrow_mut());\n        verify_saved(status, &work.sealed[..*sealed_len], key, work.plain, || {\n            *evidence = Evidence::Known(Status::Newer);\n        })",
             "        self.open().map(|_| ())",
             device("verify_inner_leaves_no_secrets_in_dead_stack"),
             "secret bytes in dead stack"),
            (activation, "if let Err(refusal) = self.verify_inner()\n            && (enabled || refusal == Refusal::Newer)\n        {\n            return Outcome::Refused(refusal);\n        }",
             "",
             storage("inner_newer_records_on_card_stay_byte_identical_until_warned_forget"),
             "credentials v2 inside AEAD: off"),
            (activation, "&& (enabled || refusal == Refusal::Newer)",
             "&& true",
             device("off_saves_when_key_is_unreadable_missing_or_stale_and_stays_off_when_key_returns"),
             "Off must save when key is unreadable"),
            (activation, "Status::Pending { attempt: saved, .. } if saved == attempt => {\n                if let Some(refusal) = self.gate(radio) {\n                    return Outcome::Refused(refusal);\n                }",
             "Status::Pending { attempt: saved, .. } if saved == attempt => {",
             device("idempotent_retries_obey_the_radio_fence_and_inner_newer_forget_reads_key_once"),
             "begin_pending retry bypassed the radio fence"),
            (activation, "            _ if matches!(self.evidence, Evidence::Known(Status::Newer)) => {}\n",
             "",
             device("outer_and_journal_newer_records_never_connect_or_overwrite_and_require_warned_forget"),
             "right: Err(WarnSoleAuthority)"),
            (activation, "        let (permit, journal) = match role {\n"
             "            ForgetRole::AcknowledgedPrivateForget\n"
             "            | ForgetRole::SoleAuthority {\n"
             "                warned_and_offered_transfer: true,\n"
             "            } => (KeyChange(()), self.journal.commit_forget(&[VERSION, OFF])),\n"
             "            _ => (\n"
             "                self.key_change(role)?,\n"
             "                self.journal.commit_off(&[VERSION, OFF]),\n"
             "            ),\n"
             "        };",
             "        let (permit, journal) = (KeyChange(()), self.journal.commit_forget(&[VERSION, OFF]));",
             storage("member_forget_on_swapped_in_newer_card_writes_nothing"),
             "member Forget overwrote a swapped-in Newer card"),
        ]
        for case in ("a_stale_active_card_cannot_authorize_forget", "a_stale_pending_card_cannot_authorize_forget",
                     "damaged_ciphertext_cannot_authorize_forget", "a_failed_open_key_read_cannot_authorize_forget"):
            controls.append((activation, "if self.record_opens() =>", "if true =>", device(case),
                             "an unverified record authorized forgetting the key"))
        env = {**os.environ, "RUSTC": str(toolchain / "toolchain/bin/rustc"),
               "CARGO_NET_OFFLINE": "true", "CARGO_HOME": str(args.cargo_home or toolchain / "cargo-home")}
        hub_workspace.configure(root, fw / "rust", env, protocol_copy=hub)
        missed = []
        for path, old, *_ in controls:
            assert path.read_text().count(old) == 1, (path.name, old)
        for path, old, new, (package, harness, case), assertion in controls:
            original = path.read_text()
            try:
                path.write_text(original.replace(old, new))
                manifest, feature = ((hub / "Cargo.toml", "client-crypto") if package == "newt-hub-protocol"
                                     else (fw / "rust/Cargo.toml", "hub"))
                result = subprocess.run(
                    [str(cargo), "test", "--offline", "--locked", "--manifest-path", str(manifest),
                     "--target-dir", str(tree / "target"), "-p", package, "--features", feature, "--test", harness,
                     case, "--", "--exact"],
                    cwd=fw, env=env, capture_output=True, text=True,
                )
            finally:
                path.write_text(original)
            caught = result.returncode != 0 and assertion in result.stdout + result.stderr
            print("PASS" if caught else "MISS", f"control: {case}: {assertion}", flush=True)
            if not caught:
                missed.append((path.name, old, case, assertion, result.stdout[-900:], result.stderr[-1200:]))
        for miss in missed:
            print(*miss, sep="\n", flush=True)
        if missed:
            raise SystemExit(f"{len(missed)} of {len(controls)} controls missed")
        print(f"PASS: {len(controls)} controls")


if __name__ == "__main__":
    main()
