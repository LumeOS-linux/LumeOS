// lume fork (branch lume-lib): copies `pub enum Action` (with the attributes
// right above it) out of src/main.rs into OUT_DIR, so the library in
// src/lib.rs has the very same enum the binary has. Nothing upstream is
// edited besides the two lines in build.rs that include and call this.
fn lume_extract_action() {
    println!("cargo:rerun-if-changed=src/main.rs");
    let src = std::fs::read_to_string("src/main.rs").expect("lume: read src/main.rs");
    let lines: Vec<&str> = src.lines().collect();
    let start = lines
        .iter()
        .position(|l| l.starts_with("pub enum Action {"))
        .expect("lume: `pub enum Action {` not found in src/main.rs");
    let mut first = start;
    while first > 0 && lines[first - 1].trim_start().starts_with("#[") {
        first -= 1;
    }
    let end = start
        + lines[start..]
            .iter()
            .position(|l| *l == "}")
            .expect("lume: end of `enum Action` not found");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("lume_action.rs");
    std::fs::write(out, lines[first..=end].join("\n") + "\n").expect("lume: write lume_action.rs");
}
