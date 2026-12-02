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

fn append_inputs(mut paths: Vec<PathBuf>, inputs: &mut Vec<u8>) -> io::Result<()> {
    paths.sort();
    for path in paths {
        let bytes = fs::read(path)?;
        inputs.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        inputs.extend_from_slice(&bytes);
    }
    Ok(())
}

fn main() -> io::Result<()> {
    // Keep Cargo's package scan so newly added inputs trigger a rebuild.
    let mut paths = Vec::new();
    for directory in ["src", "native"] {
        atlas_files(Path::new(directory), &mut paths)?;
    }
    let mut inputs = Vec::new();
    append_inputs(paths, &mut inputs)?;
    let digest = sha256::sha256(&inputs);
    print!("cargo:rustc-env=NEWT_READER_ATLAS_SHA256=");
    for byte in digest {
        print!("{byte:02x}");
    }
    println!();

    // The generated catalog uses directory order. Bind each selection to its
    // actual files and the default code and tables that draw its fallback.
    let mut fonts: Vec<_> = fs::read_dir("fonts")?.collect::<io::Result<_>>()?;
    fonts.retain(|entry| entry.path().is_dir());
    fonts.sort_by_key(|entry| entry.file_name());
    print!("cargo:rustc-env=NEWT_CURATED_PICTURE_DIGESTS=");
    for font in fonts {
        let mut paths = Vec::new();
        atlas_files(&font.path(), &mut paths)?;
        let mut inputs = digest.to_vec();
        let name = font.file_name();
        let name = name.as_encoded_bytes();
        inputs.extend_from_slice(&(name.len() as u64).to_le_bytes());
        inputs.extend_from_slice(name);
        append_inputs(paths, &mut inputs)?;
        for byte in sha256::sha256(&inputs) {
            print!("{byte:02x}");
        }
    }
    println!();
    Ok(())
}
