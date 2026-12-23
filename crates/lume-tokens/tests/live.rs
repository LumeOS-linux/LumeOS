//! `[tokens]` of tuning.toml on top of the values built in.

#[cfg(not(feature = "live"))]
#[test]
fn these_tests_take_the_feature() {
    panic!("cargo test -p lume-tokens --features live");
}

#[cfg(feature = "live")]
mod live {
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
        want.switch.edge_off.dark = 0.5;
        assert_eq!(set("[tokens.menu]\nrow_h = 30.0\n[tokens.switch.edge_off]\ndark = 0.5\n"), want);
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
    fn what_takes_a_build_is_said_by_what_it_changes() {
        let notes = |tokens: &str| tried(&format!("[tokens]\nvisual = \"hoje\"\n{tokens}")).unwrap().not_followed;
        if VISUAL == "hoje" {
            assert_eq!(notes("radius_ctl = 12.0\n[tokens.menu]\nrow_h = 30.0\n[tokens.text]\nsize_row = 14.0\n"), [
                "menu.row_h takes a build to show",
                "radius_ctl takes a build to show",
                "text.size_row takes a build to show",
            ]);
            assert_eq!(notes("[tokens.palette.danger]\ndark = \"#112233\"\n[tokens.text.style.body]\nsize = 14.0\n"), [""; 0]);
            // The value it has already changes nothing.
            assert_eq!(notes("[tokens.menu]\nrow_h = 27.0\n"), [""; 0]);
            // A raw colour, by the tokens it is in.
            assert_eq!(notes("[tokens.base]\nink-bar-light = \"#112233\"\n"), [
                "glass.light.fg takes a build to show",
                "unified.title_light takes a build to show",
            ]);
            let ink = notes("[tokens.base]\nink-dark = \"#112233\"\n");
            for path in ["glass.dark.fg takes a build to show", "unified.title_dark takes a build to show", "palette.fg takes a build to show in the popups"] {
                assert!(ink.iter().any(|n| n.starts_with(path)), "{path}: {ink:?}");
            }
            assert!(ink.iter().any(|n| n.starts_with("palette.fg ") && n.ends_with("in Settings")), "{ink:?}");
            let subtle = notes("[tokens.base]\nink-2-dark = \"#112233\"\n");
            assert!(subtle.iter().any(|n| n.starts_with("palette.fg_subtle ") && n.ends_with("in Settings, the Calculator and the Editor")), "{subtle:?}");
        }
        let other = if VISUAL == "hoje" { "nevoa" } else { "hoje" };
        let t = tried(&format!("[tokens]\nvisual = {other:?}\n")).unwrap();
        assert_ne!(t.set, FACTORY);
        assert_eq!(t.not_followed.len(), 1);
    }

    #[test]
    fn what_a_value_does_not_say_stays() {
        let mut want = FACTORY.clone();
        want.text.style.body.size = 20.0;
        assert_eq!(set("[tokens.text.style.body]\nsize = 20.0\n"), want);
        let mut want = FACTORY.clone();
        let Paint::Over { amount, .. } = &mut want.palette.rule.dark else { panic!() };
        *amount = 0.5;
        assert_eq!(set("[tokens.palette.rule]\ndark = { amount = 0.5 }\n"), want);
        let e = tried("[tokens.text.style.body]\nsise = 20.0\n").unwrap_err();
        assert!(e.contains("text.style.body: `sise` means nothing here"), "{e}");
    }

    /// The controls of `hoje` are the plain button and `danger`, by name.
    #[test]
    fn a_colour_named_by_another_may_be_a_mix_or_have_an_alpha() {
        let of = |tokens: &str| tried(&format!("[tokens]\nvisual = \"hoje\"\n{tokens}")).unwrap().set.palette;
        let p = of("[tokens.palette.button]\ndark = { over = \"panel\", with = \"white\", amount = 0.2 }\n");
        assert!(matches!(p.button.dark, Paint::Over { .. }));
        assert_eq!((p.control.top.dark, p.control.danger_solid.dark), (p.button.dark, p.button.dark));
        assert_eq!(p.control.top.light, of("").button.light, "the other side stays");
        let p = of("[tokens.palette.danger]\nlight = { color = \"#112233\", alpha = 0.5 }\n");
        assert!(matches!(p.danger.light, Paint::Color { opaque, .. } if opaque.a == 0.5));
        assert_eq!(p.control.on_danger_solid.light, p.danger.light);
        let p = of("[tokens.palette.button_hover]\ndark = { accent = 1.1 }\n");
        assert_eq!(p.control.hover.dark, p.button_hover.dark);
        // One step only.
        let e = tried("[tokens]\nvisual = \"hoje\"\n[tokens.palette.button]\ndark = \"danger\"\n").unwrap_err();
        assert!(e.contains("`button` is itself another colour's name"), "{e}");
    }

    /// Each of these brought a program down, or would draw nothing.
    #[test]
    fn a_value_out_of_its_range_is_refused_by_name() {
        let refused = |text: &str, path: &str| {
            let e = tried(text).expect_err(text);
            assert!(e.starts_with(path), "{text} said {e}");
        };
        for n in ["0.0", "0.4", "3.9", "-13.0", "200.5", "1e300", "-1e300", "nan", "inf"] {
            refused(&format!("[tokens.text.style.body]\nline = {n}\n"), "text.style.body: ");
            refused(&format!("[tokens.text.style.body]\nsize = {n}\n"), "text.style.body: ");
            refused(&format!("[tokens.text]\nsize_row = {n}\n"), "text.size_row: ");
        }
        for n in ["-0.1", "1.1", "9.0", "1e300", "nan"] {
            refused(&format!("[tokens.palette.rule]\ndark = {{ amount = {n} }}\n"), "palette.rule: dark: ");
            refused(&format!("[tokens.palette.selection]\ndark = {{ alpha = {n} }}\n"), "palette.selection: dark: ");
            refused(&format!("[tokens.palette.accent_soft]\ndark = {{ alpha = {n} }}\n"), "palette.accent_soft: dark: ");
            refused(&format!("[tokens.palette.card.edge]\nlight = {{ blurred = {n} }}\n"), "palette.card.edge: light: ");
            refused(&format!("[tokens.palette.frame.rim]\ndark = {n}\n"), "palette.frame.rim: dark: ");
            refused(&format!("[tokens.dock]\nopacity = {n}\n"), "dock.opacity: ");
        }
        for n in ["-5.0", "4.1", "nan"] {
            refused(&format!("[tokens.palette.active_edge]\nlight = {{ accent = {n} }}\n"), "palette.active_edge: light: ");
        }
        for n in ["-1.0", "1000.5", "1e300", "nan"] {
            refused(&format!("[tokens.menu]\nrow_h = {n}\n"), "menu.row_h: ");
            refused(&format!("[tokens.list]\nrow_pad = [8.0, {n}]\n"), "list.row_pad: ");
            refused(&format!("[tokens.switch.size]\nw = {n}\n"), "switch.size: ");
        }
        refused("[tokens]\nheader_icon = 0\n", "header_icon: ");
        refused("[tokens.text]\nmono_family = \"\"\n", "text.mono_family: ");
        // The ends are in.
        assert!(tried("[tokens.text.style.body]\nsize = 4.0\nline = 200.0\n[tokens.menu]\nrow_h = 0.0\n").is_ok());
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
            ("[tokens.popup_glass]\nopacity = 0.3", "popup_glass: agreed with the compositor"),
        ] {
            let e = tried(text).unwrap_err();
            assert!(e.starts_with(says) || !says.starts_with("palette.") && e.contains(says), "{text} said {e}");
        }
        assert!(tried("[tokens\n").is_err());
    }
}
