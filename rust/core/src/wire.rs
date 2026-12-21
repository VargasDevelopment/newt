//! Explicit wire operations; native Rust object layout is never persisted.

pub fn get32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("validated record extent"),
    )
}

pub fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

pub fn crc32(bytes: &[u8]) -> u32 {
    crc(bytes, &const { crc_table(0xedb8_8320) })
}

pub fn crc32c(bytes: &[u8]) -> u32 {
    crc(bytes, &const { crc_table(0x82f6_3b78) })
}

// Every SD archive verifies several record copies. Process four bits
// per step to keep each polynomial's table to 64 bytes.
const fn crc_table(polynomial: u32) -> [u32; 16] {
    let mut table = [0; 16];
    let mut i = 0;
    while i < table.len() {
        let mut value = i as u32;
        let mut bits = 4;
        while bits != 0 {
            value = (value >> 1) ^ if value & 1 != 0 { polynomial } else { 0 };
            bits -= 1;
        }
        table[i] = value;
        i += 1;
    }
    table
}

#[inline(never)]
fn crc(bytes: &[u8], table: &[u32; 16]) -> u32 {
    let mut value = u32::MAX;
    for &byte in bytes {
        value ^= u32::from(byte);
        for _ in 0..2 {
            value = (value >> 4) ^ table[(value & 15) as usize];
        }
    }
    !value
}

pub fn fnv1a(bytes: &[u8]) -> u32 {
    fnv1a_seeded(bytes, 2_166_136_261)
}

pub(crate) fn fnv1a_seeded(bytes: &[u8], seed: u32) -> u32 {
    bytes.iter().fold(seed, |hash, &byte| {
        (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
    })
}
