//! Generate What's new from whats_new_notes.h.
use std::{env, fmt::Write, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=whats_new_notes.h");
    let source = fs::read_to_string("whats_new_notes.h")?;
    let body = source.split_once("kWhatsNew[] = {").ok_or("notes array")?.1;
    let body = body.split_once("};").ok_or("notes array end")?.0;
    let target = if cfg!(feature = "a4") {
        "eego-a4"
    } else {
        "xteink-x3"
    };
    let mut updates = Vec::<Vec<&str>>::new();
    let mut current = Vec::new();
    let mut changes = 0;
    for line in body.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let first = line.find('"').ok_or("opening quote in What's new")?;
        let last = line.rfind('"').ok_or("closing quote in What's new")?;
        assert!(last > first, "one complete quoted note per line");
        let opening = &line[..first];
        let suffix = &line[last + 1..];
        let (closing, only) = match suffix.split_once("// target=") {
            Some((closing, only)) => {
                let only = only.trim();
                assert!(matches!(only, "xteink-x3" | "eego-a4"), "unknown note target");
                (closing.trim(), Some(only))
            }
            None => (suffix.trim(), None),
        };
        let text = &line[first..=last];
        if current.is_empty() {
            assert!(opening == "{" && closing == "," && only.is_none(), "invalid date line");
            current.push(text);
            continue;
        }
        assert_eq!(opening, if changes == 0 { "{" } else { "" }, "invalid change line");
        assert!(matches!(closing, "," | "}},"), "invalid change line ending");
        changes += 1;
        if only.is_none() || only == Some(target) {
            current.push(text);
        }
        if closing == "}}," {
            assert!((1..=6).contains(&changes), "date and one to six changes");
            let update = std::mem::take(&mut current);
            if update.len() > 1 {
                updates.push(update);
            }
            changes = 0;
        }
    }
    assert!(current.is_empty(), "complete update records");
    let mut generated = format!(
        "pub static WHATS_NEW: [WhatsNewUpdate<'static>; {}] = [\n",
        updates.len()
    );
    for update in updates {
        writeln!(
            generated,
            "WhatsNewUpdate {{ date: Some({}.as_bytes()), changes: [",
            update[0]
        )?;
        for change in &update[1..] {
            writeln!(generated, "Some({change}.as_bytes()),")?;
        }
        for _ in update.len() - 1..6 {
            generated.push_str("None,\n");
        }
        generated.push_str("] },\n");
    }
    generated.push_str("];\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo output directory")?);
    fs::write(out.join("whats_new.rs"), generated)?;
    Ok(())
}
