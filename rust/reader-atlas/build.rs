// SPDX-License-Identifier: MIT
use std::fs;

#[path = "../host/sha256.rs"]
mod sha256;

fn main() {
    // Hash the same generated tables and bitmaps that the renderer links.
    let mut inputs = Vec::new();
    for path in [
        "src/data.rs",
        "src/faces.rs",
        "src/native.rs",
        "native/22px.bin",
        "native/24px.bin",
        "native/27px.bin",
        "native/34px.bin",
    ] {
        println!("cargo:rerun-if-changed={path}");
        let bytes = fs::read(path).expect("read linked atlas data");
        inputs.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        inputs.extend_from_slice(&bytes);
    }
    println!("cargo:rerun-if-changed=../host/sha256.rs");
    // Pass the derived value directly to rustc so the archive needs no new
    // generated input file.
    print!("cargo:rustc-env=NEWT_READER_ATLAS_SHA256=");
    for byte in sha256::sha256(&inputs) {
        print!("{byte:02x}");
    }
    println!();
}
