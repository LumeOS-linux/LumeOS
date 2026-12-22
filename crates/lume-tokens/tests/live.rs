//! `[tokens]` of tuning.toml on top of the values built in.
#![cfg(feature = "live")]

use lume_tokens::live::tried;
use lume_tokens::set::FACTORY;
use lume_tokens::values::VISUAL;
use lume_tokens::{Paint, Set, now};

fn set(tokens: &str) -> Set {
    tried(tokens).unwrap().set
}

#[test]
fn without_the_table_it_is_what_was_built() {
    assert_eq!(set(""), FACTORY);
    assert_eq!(set("[island]\nstretch = 2\n"), FACTORY);
    // Read by the program and by the build, every value is the same.
    assert_eq!(set("[tokens]\n"), FACTORY);
    assert_eq!(set(&format!("[tokens]\nvisual = {VISUAL:?}\n")), FACTORY);
    assert_eq!(format!("{:?}", set("[tokens]\n")), format!("{FACTORY:?}"), "bit by bit");
    assert_eq!(*now(), FACTORY);
}

#[test]
fn a_value_is_changed_alone() {
    let mut want = FACTORY.clone();
    want.menu.row_h = 30.0;
    want.switch.track_edge.dark = 0.5;
    assert_eq!(set("[tokens.menu]\nrow_h = 30.0\n[tokens.switch.track_edge]\ndark = 0.5\n"), want);
}

#[test]
fn who_is_written_as_another_s_name_follows_it() {
    // Today's: in `nevoa` the rows' veils are colours of their own.
    let s = set("[tokens]\nvisual = \"hoje\"\n[tokens.palette]\nfg = { dark = \"#112233\", light = \"#445566\" }\n");
    let of = |p: Paint| match p {
        Paint::Color { opaque, .. } => [opaque.r, opaque.g, opaque.b].map(|v| (v * 255.0).round() as u8),
        p => panic!("{p:?}"),
    };
    assert_eq!(of(s.palette.fg.dark), [0x11, 0x22, 0x33]);
    assert_eq!(of(s.palette.track_filled.dark), [0x11, 0x22, 0x33]);
    assert_eq!(of(s.palette.card.row_hover.dark), [0x11, 0x22, 0x33]);
    assert_eq!(of(s.palette.card.row_pressed.light), [0x44, 0x55, 0x66]);
    // And whoever takes a raw colour, when it changes.
    let s = set("[tokens]\nvisual = \"hoje\"\n[tokens.base]\nink-dark = \"#112233\"\n");
    assert_eq!(of(s.palette.fg.dark), [0x11, 0x22, 0x33]);
    assert_eq!(of(s.palette.track_filled.dark), [0x11, 0x22, 0x33]);
    assert_eq!(s.unified.title_dark, s.glass.dark.fg);
    assert_ne!(s.unified.title_dark, FACTORY.unified.title_dark);
}

#[test]
fn what_no_widget_follows_yet_is_said() {
    let t = tried("[tokens]\nradius_ctl = 12.0\n[tokens.menu]\nrow_h = 30.0\n[tokens.palette.danger]\ndark = \"#112233\"\n[tokens.text]\nsize_row = 14.0\n[tokens.text.style.body]\nsize = 14.0\nline = 18.0\nweight = \"regular\"\nemphasized = \"bold\"\n").unwrap();
    assert_eq!(t.not_followed, ["menu.row_h", "radius_ctl", "text.size_row"]);
    let other = if VISUAL == "hoje" { "nevoa" } else { "hoje" };
    let t = tried(&format!("[tokens]\nvisual = {other:?}\n")).unwrap();
    assert_ne!(t.set, FACTORY);
    assert_eq!(t.not_followed.len(), 1);
}

#[test]
fn a_wrong_value_is_refused_by_name() {
    for (text, says) in [
        ("[tokens.menu]\nrow_hh = 30.0", "menu.row_hh: no token is called this"),
        ("[tokens.menu]\nrow_h = 30", "menu.row_h: it is a f32, not a u16"),
        ("[tokens]\nmenu = 3.0", "menu: this is a table of tokens"),
        ("[tokens.palette]\npanel = { dark = { accent = 1.0 } }", "palette.panel: this one is a plain colour"),
        ("[tokens.palette.danger]\ndark = \"red\"", "palette.danger: dark: no plain colour is called `red`"),
        ("[tokens]\nvisual = \"azul\"", "there is no set called `azul`"),
        ("tokens = 1", "`tokens` is a table"),
    ] {
        let e = tried(text).unwrap_err();
        assert!(e.contains(says), "{text} said {e}");
    }
    assert!(tried("[tokens\n").is_err());
}
