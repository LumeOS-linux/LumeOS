//! Generates the embedded symbol table from `assets/icons/*.svg`.

use std::fmt::Write;

fn main() {
    // Asked for when it runs, never `env!`: worktrees that share a target
    // directory share this program too, and it would read the icons of the
    // one it was compiled in. The path below is absolute for the same reason:
    // it is what has cargo run this again for another worktree.
    let root = std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let dir = std::path::Path::new(&root).join("assets/icons");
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
