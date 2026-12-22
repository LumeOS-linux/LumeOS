//! `tokens.toml` to `$OUT_DIR/values.rs`, on every build that finds it changed.

mod generate;

fn main() {
    println!("cargo::rerun-if-changed=tokens.toml");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=generate.rs");
    println!("cargo::rerun-if-env-changed=LUME_VISUAL");
    let text = std::fs::read_to_string("tokens.toml").expect("tokens.toml");
    let visual = std::env::var("LUME_VISUAL").ok().filter(|v| !v.is_empty());
    match generate::generate(&text, visual.as_deref()) {
        Ok(rust) => {
            let out = std::path::Path::new(&std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("values.rs");
            std::fs::write(out, rust).expect("values.rs");
        }
        Err(e) => {
            println!("cargo::error=tokens.toml: {e}");
            std::process::exit(1);
        }
    }
}
