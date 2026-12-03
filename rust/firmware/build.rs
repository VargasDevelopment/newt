// SPDX-License-Identifier: MIT
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=add_books/page.css");
    println!("cargo:rerun-if-changed=add_books/page.js");
    let status = Command::new("python3")
        .args(["-I", "-B", "-c", r#"
import gzip
from pathlib import Path
import os

for name in ('page.css', 'page.js'):
    data = (Path('add_books') / name).read_bytes()
    with (Path(os.environ['OUT_DIR']) / (name + '.gz')).open('wb') as output:
        with gzip.GzipFile(filename='', fileobj=output, mode='wb', mtime=0) as compressed:
            compressed.write(data)
"#])
        .status()
        .expect("run the local page packer");
    assert!(status.success(), "pack the local page");
}
