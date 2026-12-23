//! `lume-accent-sync` and `toggle-theme` with this very program, in a HOME of
//! their own: `scripts/tests/accent-sync.sh`.

use std::path::Path;
use std::process::Command;

#[test]
fn accent_sync() {
    let script = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo")).join("../../scripts/tests/accent-sync.sh");
    let mut bash = Command::new("bash");
    bash.arg(&script).env_remove("LUME_COSMIC_THEME");
    // Without a look of its own there is only the script's stand-in.
    if lume_tokens::now().nevoa() {
        bash.env("LUME_COSMIC_THEME", env!("CARGO_BIN_EXE_lume-cosmic-theme"));
    }
    let out = bash.output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{said}\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(said.contains("[OK] toggle-theme: half a look is not named"), "it did not get to the end:\n{said}");
}
