# Private Hub removal

On the main Newt, **Settings → Sync → Remove a Newt** rotates the collection
key and retires the selected Newt. The retired Newt keeps its local places.
It can participate again with a fresh setup after forgetting its old identity.

The main Newt authenticates and saves the exact successor body and wraps on
its card before signing. It can clear the Hub fence before signing if a
saved place cannot be authenticated. After signing it can only finish that
exact cutover. It retries transient failures and saves confirmed staging
progress when a pass ends early. If power is lost or automatic retries
are exhausted, open **Remove a Newt** again to resume. Then Sync once on the
main Newt to adopt the new key.

The main Newt stages saved places in authenticated Merkle batches across as
many passes as the collection needs, updating on-screen progress and saving a
compact Merkle frontier on the card so power loss resumes where it stopped. The
signed rotation carries only the final Merkle root rather than an inline list
of places. If firmware upgrades after an earlier release opened a fence before
saving staging progress, **Remove a Newt** asks you to confirm before clearing
that fence so Sync can resume.

If the main Newt or its card is lost, the other Newts keep their local
places. They can still sync while authorized, but an open removal blocks
uploads. No joined Newt can take over, finish the removal, or revoke the
lost Newt. The lost Newt may still have access.

To start a separate collection when enrollment is available, first keep
any places you want on the remaining Newts. Choose **Forget Sync on this
Newt** on each, then **Set up** on one and pair the others with it.
Forgetting leaves local places intact. It does not retire the old
collection or copy its places to the new one.

## If the card loses the removal's progress

The main Newt keeps a removal's progress in `Newt/State/newt-hub.nhc`. If that
file is lost after removal started (both of its copies, for example because
it was deleted), the Hub still holds the removal open:

- The Newt being removed has already lost access and stays that way. Its Sync
  shows **Newt Hub refused Sync**.
- The other Newts can still get places from the Hub, but none can send its own
  place. Sync shows **Sync couldn't be confirmed. Try again.**

To finish, open **Remove a Newt** on the main Newt and choose the same Newt
again: the one whose Sync is refused. Removal stages again from the start under
the removal the Hub holds open, then rotates the key as usual. Choosing a
different Newt shows **Removal couldn't start** and changes nothing.

If that try loses Wi-Fi or power before staging starts, it cannot resume:
**Remove a Newt** keeps showing **Removal couldn't be confirmed**, or says
**An earlier removal did not finish**. There, choose **Back**. Nothing has
changed on the Hub. Remove `newt-hub.nhc` from the card again and choose the
same Newt.

If the file is still there but damaged, **Remove a Newt** keeps asking you to
try again and never repairs or deletes it. Copy `newt-hub.nhc` off the card to
keep it, remove it from the card, then choose the same Newt as above.

This needs the main Newt's other Sync files (`newt-hub.nhj` and
`newt-hub.nhr`) as they were when removal started. If those are lost too, it is
the same as losing the main Newt's card. The same is true when an earlier
release, without Merkle staging, started the removal: the Hub refuses the new
start. In both cases, follow the fresh setup above.

Why this is safe:

- The Hub accepts a new start only for the exact removal it holds open. That
  removal is fixed by the main Newt's last roster and the chosen Newt. The open
  removal blocks every roster change, so the main Newt rebuilds the same one.
- Nothing in this path restores the removed Newt's access, clears the Hub's
  hold without the main Newt's signature, or touches the main Newt's Sync
  identity.
- The new key replaces the lost one. Staging starts again under it, so every
  remaining Newt can read every book after it adopts the new key.

`tools/hub-merkle-loopback-recovery.rs`
(`test_total_cutover_loss_under_live_fence_resumes_same_target`) checks each of
these steps against the pinned Hub, including a try whose start reply is lost.
The fence holds through the loss, the refused start and the lost try, and ends
only when the same Newt's removal commits. The removed
Newt stays refused throughout and after.
