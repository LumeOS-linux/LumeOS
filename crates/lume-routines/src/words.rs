// SPDX-License-Identifier: GPL-3.0-or-later
//! How a routine and what it does now are said and lit, the same in the
//! Control Center and on the desktop.

use crate::state::{Device, Routine, Wait, Why};

/// The ones a phone's app comes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Airplane,
    Battery,
    Speed,
    Wallpaper,
    /// One he made.
    Routine,
}

pub fn icon(id: &str) -> Icon {
    match id {
        "screen_off_airplane" => Icon::Airplane,
        "screen_off_power_save" => Icon::Battery,
        "apps_faster" => Icon::Speed,
        "theme_wallpaper" => Icon::Wallpaper,
        _ => Icon::Routine,
    }
}

/// Its name, shorter where there is little room; the id of one with none.
pub fn name(r: &Routine, short: bool, pt: bool) -> String {
    let known = match (r.id.as_str(), short, pt) {
        ("screen_off_airplane", false, false) => "Airplane mode",
        ("screen_off_airplane", true, false) => "Airplane",
        ("screen_off_airplane", false, true) => "Modo avião",
        ("screen_off_airplane", true, true) => "Avião",
        ("screen_off_power_save", false, false) => "Battery saver",
        ("screen_off_power_save", true, false) => "Battery",
        ("screen_off_power_save", false, true) => "Economia de bateria",
        ("screen_off_power_save", true, true) => "Economia",
        ("apps_faster", _, false) => "Faster apps",
        ("apps_faster", false, true) => "Apps mais rápidos",
        ("apps_faster", true, true) => "Apps",
        ("theme_wallpaper", _, false) => "Wallpaper",
        ("theme_wallpaper", false, true) => "Papel de parede do tema",
        ("theme_wallpaper", true, true) => "Fundo",
        _ => r.name.as_deref().unwrap_or(&r.id),
    };
    known.to_string()
}

/// What was asked of one here, until its device says how it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Asked {
    Going,
    Failed,
}

/// The ink of what is said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tone {
    Plain,
    /// It is doing something now.
    Now,
    Waits,
}

/// What a press on it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Press {
    /// Asks for it to be left on, or off.
    Set(bool),
    /// Settings, at the devices.
    Pair,
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Said {
    pub words: &'static str,
    pub tone: Tone,
    pub lit: bool,
    pub press: Press,
}

/// Whether the device's routines are shown at all.
pub fn is_shown(d: &Device) -> bool {
    d.why != Some(Why::OldApp)
}

/// How `r`, of `d`, is now. A device that cannot be asked says so, and not
/// how the routine was.
pub fn said(d: &Device, r: &Routine, asked: Option<Asked>, short: bool, pt: bool) -> Said {
    let t = |en: &'static str, br: &'static str| if pt { br } else { en };
    let away = |words, press| Said { words, tone: Tone::Plain, lit: false, press };
    if !d.reachable {
        return away(t("Out of reach", "Fora de alcance"), Press::Nothing);
    }
    match d.why {
        Some(Why::NoPairKey) if short => return away(t("Connect cable", "Ligue o cabo"), Press::Pair),
        Some(Why::NoPairKey) => return away(t("Connect the cable once", "Ligue o cabo uma vez"), Press::Pair),
        Some(Why::NoShizuku) => return away(t("Shizuku is off", "Shizuku desligado"), Press::Nothing),
        Some(Why::NotOurs) => return away(t("Update Lume Routines", "Atualize o Lume Routines"), Press::Nothing),
        Some(_) => return away(t("Not available", "Indisponível"), Press::Nothing),
        None => {}
    }
    let (words, tone) = if !r.enabled {
        (t("Off", "Desligada"), Tone::Plain)
    } else if let Some(first) = r.waiting.first() {
        let words = match first {
            _ if short => t("Waiting", "Esperando"),
            Wait::Mirror => t("Waiting for Phone Mirroring", "Esperando o Espelho"),
            Wait::Sidecar => t("Waiting for Sidecar", "Esperando o Sidecar"),
            Wait::Universal => t("Waiting for Universal Control", "Esperando o Controle Universal"),
            Wait::Other => t("Waiting", "Esperando"),
        };
        (words, Tone::Waits)
    } else if r.active {
        (t("On now", "Valendo agora"), Tone::Now)
    } else {
        (t("On", "Ligada"), Tone::Plain)
    };
    let now = Said { words, tone, lit: r.enabled, press: Press::Set(!r.enabled) };
    match asked {
        Some(Asked::Going) => Said { words: t("Changing…", "Mudando…"), tone: Tone::Plain, press: Press::Nothing, ..now },
        Some(Asked::Failed) => Said { words: t("Didn\u{2019}t change", "Não mudou"), tone: Tone::Plain, ..now },
        None => now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::parse;

    fn s22() -> Device {
        parse("s22", include_str!("../tests/state-s22.json")).unwrap()
    }

    #[test]
    fn it_says_how_it_is_and_asks_for_the_other() {
        let d = s22();
        let of = |i: usize, short| said(&d, &d.routines[i], None, short, false);
        assert_eq!(of(0, false), Said { words: "Waiting for Phone Mirroring", tone: Tone::Waits, lit: true, press: Press::Set(false) });
        assert_eq!(of(0, true).words, "Waiting");
        assert_eq!((of(1, true).words, of(2, true).words), ("On", "On now"));
        assert_eq!(of(3, true), Said { words: "Off", tone: Tone::Plain, lit: false, press: Press::Set(true) });
    }

    #[test]
    fn one_out_of_reach_says_neither_on_nor_off() {
        for asked in [None, Some(Asked::Going), Some(Asked::Failed)] {
            let d = Device { reachable: false, ..s22() };
            for r in &d.routines {
                let s = said(&d, r, asked, true, false);
                assert_eq!((s.words, s.lit, s.press), ("Out of reach", false, Press::Nothing));
            }
        }
    }

    #[test]
    fn one_never_paired_asks_for_the_cable_and_nothing_of_the_phone() {
        let d = parse("s22", include_str!("../tests/state-s22-no-key.json")).unwrap();
        for r in &d.routines {
            for (short, words) in [(false, "Connect the cable once"), (true, "Connect cable")] {
                assert_eq!(said(&d, r, None, short, false), Said { words, tone: Tone::Plain, lit: false, press: Press::Pair });
            }
        }
        let away = Device { reachable: false, ..d };
        assert_eq!(said(&away, &away.routines[0], None, false, false).words, "Out of reach");
    }

    #[test]
    fn while_it_is_asked_it_stays_as_it_was() {
        let d = s22();
        let s = said(&d, &d.routines[1], Some(Asked::Going), true, false);
        assert_eq!((s.words, s.lit, s.press), ("Changing…", true, Press::Nothing));
        let s = said(&d, &d.routines[1], Some(Asked::Failed), true, false);
        assert_eq!((s.lit, s.press), (true, Press::Set(false)));
    }
}
