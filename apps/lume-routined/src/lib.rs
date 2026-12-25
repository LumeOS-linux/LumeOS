// SPDX-License-Identifier: GPL-3.0-only
//! `lume-routined`: Lume Routines on the PC (CONTRATO das rotinas, steps 1).

pub mod apps;
pub mod daemon;
pub mod engine;
pub mod front;
pub mod gray;
pub mod hands;
pub mod store;

#[cfg(test)]
mod tests {
    /// Under lume-comp graphical-session.target never comes up (systemd/lume-comp-session.target).
    #[test]
    fn the_unit_comes_up_and_goes_down_with_either_session() {
        let unit = include_str!("../../../systemd/lume-routined.service");
        for what in ["PartOf=", "After=", "WantedBy="] {
            let line = unit.lines().find_map(|l| l.strip_prefix(what)).unwrap_or_else(|| panic!("no {what}"));
            for target in ["graphical-session.target", "lume-comp-session.target"] {
                assert!(line.split_whitespace().any(|t| t == target), "{what}{line}: without {target}");
            }
        }
        assert!(unit.lines().any(|l| l.starts_with("ExecStopPost=") && l.ends_with("lume-routined pay")));
    }
}
