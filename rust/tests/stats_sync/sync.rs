//! Multi-device Stats sync (NEWT-362): fence packs, the lineage record and
//! the merge rules, with the Slot 501 merge model's scenarios ported over
//! newt_core. tests/stats_sync_test.py runs it with its negative controls.
mod codec;
mod merge;
mod world;
