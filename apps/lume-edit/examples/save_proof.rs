// SPDX-License-Identifier: GPL-3.0-only
//! Saves a text of `size` bytes to `path` as the editor does, `times` over,
//! each time of another letter from `a` on, and says how each went and how
//! long it took. For the proofs with a full disk and a killed process.
//!
//!     save_proof <path> <size> [times]

use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let size: usize = args[1].parse().unwrap();
    let times: usize = args.get(2).map_or(1, |n| n.parse().unwrap());
    cosmic_edit::init();
    let mut tab = cosmic_edit::tab::EditorTab::new(&cosmic_edit::Config::default());
    tab.path_opt = Some(args[0].clone().into());
    for i in 0..times {
        let line = [(b'a' + (i % 26) as u8) as char; 99].iter().collect::<String>() + "\n";
        tab.show(&line.repeat(size / 100));
        println!("saving {}", &line[..1]);
        let start = Instant::now();
        let done = tab.save().map_err(|e| e.kind());
        println!("{done:?} {:.1} ms", start.elapsed().as_secs_f64() * 1000.0);
    }
}
