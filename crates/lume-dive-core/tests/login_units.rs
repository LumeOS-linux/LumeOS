//! Lume Dive has to come up at login in both sessions: Hyprland raises graphical-session.target,
//! lume-comp raises only lume-comp-session.target. A unit that names one of them stays down in the other.

const TARGETS: [&str; 2] = ["graphical-session.target", "lume-comp-session.target"];
const LINES: [(&str, &str); 3] = [("Unit", "PartOf"), ("Unit", "After"), ("Install", "WantedBy")];
const UNITS: [(&str, &str); 2] = [
    ("lume-dived.service", include_str!("../../../systemd/lume-dived.service")),
    ("lume-dive.service", include_str!("../../../systemd/lume-dive.service")),
];

/// What `section` gives `key`, read as systemd does: words add up over lines, an empty line clears them.
fn words<'a>(unit: &'a str, section: &str, key: &str) -> Vec<&'a str> {
    let (mut here, mut found) = (false, Vec::new());
    for line in unit.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            here = name == section;
        } else if let Some((_, value)) = line.split_once('=').filter(|(name, _)| here && name.trim() == key) {
            if value.trim().is_empty() {
                found.clear();
            }
            found.extend(value.split_whitespace());
        }
    }
    found
}

/// Each line of the unit that leaves one of the two sessions out.
fn left_out(unit: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (section, key) in LINES {
        let named = words(unit, section, key);
        out.extend(TARGETS.iter().filter(|target| !named.contains(target)).map(|target| format!("{key} {target}")));
    }
    out
}

#[test]
fn both_services_start_and_stop_with_either_session() {
    for (name, unit) in UNITS {
        assert_eq!(left_out(unit), Vec::<String>::new(), "{name}");
        for key in ["Requisite", "Requires", "BindsTo"] {
            assert!(words(unit, "Unit", key).is_empty(), "{name}: {key} would hold it back while the other session's target is down");
        }
    }
}

#[test]
fn a_line_without_one_of_the_targets_is_noticed() {
    for (name, unit) in UNITS {
        for (_, key) in LINES {
            for target in TARGETS {
                let cut: Vec<String> = unit
                    .lines()
                    .map(|line| if line.starts_with(&format!("{key}=")) { line.replace(target, "") } else { line.to_string() })
                    .collect();
                assert_eq!(left_out(&cut.join("\n")), [format!("{key} {target}")], "{name}");
            }
        }
    }
}

#[test]
fn the_panel_still_follows_the_daemon() {
    let panel = UNITS[1].1;
    assert!(words(panel, "Unit", "After").contains(&"lume-dived.service"));
    assert!(words(panel, "Unit", "Wants").contains(&"lume-dived.service"));
}
