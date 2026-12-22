//! `tokens.toml` to Rust, on every build that finds it changed.

mod emit;
#[path = "src/read.rs"]
#[allow(dead_code)]
mod read;
#[path = "src/types.rs"]
#[allow(dead_code)]
mod types;

fn main() {
    for file in ["tokens.toml", "build.rs", "emit.rs", "src/read.rs", "src/types.rs"] {
        println!("cargo::rerun-if-changed={file}");
    }
    println!("cargo::rerun-if-env-changed=LUME_VISUAL");
    let text = std::fs::read_to_string("tokens.toml").expect("tokens.toml");
    let visual = std::env::var("LUME_VISUAL").ok().filter(|v| !v.is_empty());
    match read::read(&text, visual.as_deref(), None) {
        Ok(read) => {
            let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
            std::fs::write(out.join("values.rs"), emit::values(&read)).expect("values.rs");
            std::fs::write(out.join("set.rs"), emit::set(&read)).expect("set.rs");
        }
        Err(e) => {
            println!("cargo::error=tokens.toml: {e}");
            std::process::exit(1);
        }
    }
}
