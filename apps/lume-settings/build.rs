//! Generates the symbol table from assets/icons: every SVG there is
//! reachable by its file name, without a list to keep in step by hand.

use std::fmt::Write;

fn main() {
    // Asked as it runs: the script built for one worktree is run for another
    // that shares its target folder.
    let root = std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let dir = std::path::Path::new(&root).join("assets/icons");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("assets/icons")
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".svg").map(str::to_string))
        .collect();
    names.sort();
    let mut out = String::from("match name {\n");
    for n in &names {
        writeln!(out, "    {n:?} => Some(include_bytes!({:?}).as_slice()),", dir.join(format!("{n}.svg")).display().to_string())
            .unwrap();
    }
    out.push_str("    _ => None,\n}\n");
    std::fs::write(std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("symbols_table.rs"), out).unwrap();
}
