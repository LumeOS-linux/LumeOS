//! Generates the embedded symbol table from `assets/icons/*.svg`.

use std::fmt::Write;

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("assets/icons directory missing")
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".svg").map(str::to_string))
        .collect();
    names.sort();
    let mut out = String::from("match name {\n");
    for n in &names {
        writeln!(
            out,
            "    {n:?} => Some(include_bytes!({:?}).as_slice()),",
            dir.join(format!("{n}.svg")).display().to_string()
        )
        .unwrap();
    }
    out.push_str("    _ => None,\n}\n");
    std::fs::write(
        std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("symbols_table.rs"),
        out,
    )
    .unwrap();
}
