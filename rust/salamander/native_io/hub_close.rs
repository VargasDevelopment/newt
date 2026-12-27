// SPDX-License-Identifier: MIT
/// Private Hub images only: whether a card close failed in this boot. The
/// pinned SDK frees the file's slot even then (vfs_fat_close and
/// esp_vfs_close release both whatever f_close returns), but the file's last
/// bytes may not be on the card, so the Hub is lent no file slot until the next
/// boot. Nothing clears it: a later session or none at all is the same boot.
// The C3 app image reloads this zero byte on each boot. It fits in existing
// initialized DRAM alignment padding.
// SAFETY: the linked SDK initializes this writable section on every C3 boot.
#[cfg_attr(target_arch = "riscv32", unsafe(link_section = ".data.newt_io_close_lost"))]
static CLOSE_LOST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
pub fn close_lost() -> bool {
    CLOSE_LOST.load(core::sync::atomic::Ordering::Relaxed)
}

pub(super) fn mark_lost() {
    CLOSE_LOST.store(true, core::sync::atomic::Ordering::Relaxed);
}
