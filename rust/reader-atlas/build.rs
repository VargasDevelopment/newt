// SPDX-License-Identifier: MIT
use std::{fs, io, path::{Path, PathBuf}};

#[path = "../host/sha256.rs"]
mod sha256;

fn atlas_files(directory: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            atlas_files(&entry.path(), paths)?;
        } else {
            paths.push(entry.path());
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    // Keep Cargo's default package scan so a newly added atlas file triggers
    // a rebuild without adding directories to the firmware's dependency list.
    let mut paths = Vec::new();
    for directory in ["src", "native"] {
        atlas_files(Path::new(directory), &mut paths)?;
    }
    paths.sort();

    // Include the rendering code as well as its tables and bitmaps.
    let mut inputs = Vec::new();
    for path in paths {
        let bytes = fs::read(path)?;
        inputs.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        inputs.extend_from_slice(&bytes);
    }
    // Pass the derived value directly to rustc so the archive needs no new
    // generated input file.
    print!("cargo:rustc-env=NEWT_READER_ATLAS_SHA256=");
    for byte in sha256::sha256(&inputs) {
        print!("{byte:02x}");
    }
    println!();
    Ok(())
}
