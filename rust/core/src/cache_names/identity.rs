use super::{
    Digest,
    namespace::Form,
    short_name::{ShortKind, ShortName},
};
pub const SLOTS: u32 = 3;
pub const DIGEST_KEY_BYTES: usize = 52;
/// Twelve-byte 8.3 short filename (`XXXXXXXX.NCI`) plus NUL terminator.
pub type Key = [u8; 13];

pub fn make(digest: &Digest, slot: u32, key: &mut Key) {
    debug_assert!(slot < SLOTS, "chapter identity slot out of range: {slot}");
    let slot = if slot < SLOTS { slot } else { 0 };
    if let Some(short) = ShortName::for_identity(digest, slot, Form::Canonical) {
        *key = short.into_key();
    }
}

/// Canonical 8.3 chapter identity name (`XXXXXXXX.NCI`).
pub fn matches(name: &[u8]) -> bool {
    ShortName::parse(name)
        .is_some_and(|short| short.kind_form() == (ShortKind::Identity, Form::Canonical))
}
