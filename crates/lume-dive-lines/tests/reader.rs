// SPDX-License-Identifier: GPL-3.0-or-later
//! What a user of the crate sees: pieces of text in, things to do out.

use lume_dive_lines::commands::{Parsed, grid_to_frame, parse_line};
use lume_dive_lines::mapping::Mapping;
use lume_dive_lines::events::{HeldState, plan_events, release_all};
use lume_dive_lines::keys::{KEY_NAMES, on_linux};
use lume_dive_lines::{Act, Button, Ending, Read, Reader};
use serde_json::{Value, json};

fn read(text: &str) -> Vec<Read> {
    let mut reader = Reader::grid();
    reader.items([(3, true), (4, false)]);
    let mut out = reader.feed(text);
    out.extend(reader.end(Ending::Whole));
    out
}

#[track_caller]
fn act(line: &str) -> Act {
    match read(line).as_slice() {
        [Read::Act(line)] => line.act.clone(),
        other => panic!("{line}: {other:?}"),
    }
}

#[track_caller]
fn why(line: &str) -> String {
    match read(line).as_slice() {
        [Read::Bad(bad)] => bad.why.clone(),
        other => panic!("{line}: {other:?}"),
    }
}

#[test]
fn each_command_is_its_act() {
    let text = |s: &str| s.to_string();
    let click = |button, count| Act::Click { x: 512, y: 300, button, count };
    for (line, want) in [
        ("move 512 300", Act::Move { x: 512, y: 300 }),
        ("click 512 300", click(Button::Left, 1)),
        ("click 512 300 right", click(Button::Right, 1)),
        ("click 512 300 middle x3", click(Button::Middle, 3)),
        ("double 512 300", click(Button::Left, 2)),
        ("drag 0 1 999 1000", Act::Drag { x1: 0, y1: 1, x2: 999, y2: 1000 }),
        ("scroll 5 6 0 -240", Act::Scroll { x: 5, y: 6, dx: 0, dy: -240 }),
        ("type \"olá, \\\"Ana\\\"\\n\"", Act::Type { text: text("olá, \"Ana\"\n"), wpm: None }),
        ("press ctrl+shift+t", Act::Press { keys: vec![text("ctrl"), text("shift"), text("t")] }),
        ("press Delete", Act::Press { keys: vec![text("delete")] }),
        ("press backspace", Act::Press { keys: vec![text("backspace")] }),
        ("press insert", Act::Press { keys: vec![text("insert")] }),
        ("press #3", Act::PressItem { item: 3 }),
        ("click #3", Act::PressItem { item: 3 }),
        ("focus #4", Act::FocusItem { item: 4 }),
        ("type #3 \"a\"", Act::TypeItem { item: 3, text: text("a"), wpm: None }),
        ("hold shift", Act::Hold { key: text("shift") }),
        ("release shift", Act::Release { key: text("shift") }),
        ("hold mouse", Act::HoldMouse { button: Button::Left }),
        ("hold mouse right", Act::HoldMouse { button: Button::Right }),
        ("release mouse", Act::ReleaseMouse),
        ("release all", Act::ReleaseAll),
        ("wait 10000", Act::Wait { ms: 10_000 }),
        ("say \"Abrindo\"", Act::Say { text: text("Abrindo") }),
        ("note \"são 3 abas\"", Act::Note { text: text("são 3 abas") }),
        ("open \"Bloco de notas\"", Act::Open { what: text("Bloco de notas") }),
        ("done \"Pronto\"", Act::Done { text: text("Pronto") }),
        ("done", Act::Done { text: String::new() }),
    ] {
        assert_eq!(act(line), want, "{line}");
    }
}

#[test]
fn a_path_is_one_drag_through_its_points() {
    let path = |points: &[(i64, i64)]| Act::Path { points: points.to_vec() };
    assert_eq!(act("path 0 0 1000 1000"), path(&[(0, 0), (1000, 1000)]));
    assert_eq!(act("path 1 2, 3 4, 5 6 7 8"), path(&[(1, 2), (3, 4), (5, 6), (7, 8)]));
    for line in ["path 1", "path 1 2", "path 1 2 3", "path 1 2 3 4 5", "path 1 2 3 x", "path 1 2 3 4 red"] {
        assert!(why(line).contains("two points or more"), "{line}");
    }
    assert!(why("path 1 2 3 4 5 1001 7 8").contains("5,1001 outside"));
    assert!(why("path -1 2 3 4").contains("outside"));
    assert!(matches!(act(&format!("path{}", " 1 2".repeat(500))), Act::Path { points } if points.len() == 500));
    assert!(why(&format!("path{}", " 1 2".repeat(501))).contains("at most 500"));
    assert_eq!(read("path to the file\n"), []);
}

#[test]
fn a_path_goes_through_every_point_with_the_button_down() {
    let Some(Parsed::Command(command)) = parse_line("path 0 0 500 0 1000 1000", Some(1001), Some(1001), 0, None, true) else {
        panic!("not a command")
    };
    let Parsed::Command(command) = grid_to_frame(command, 200, 100) else { panic!("not a command") };
    assert_eq!(command.raw, "path 0 0 100 0 199 99");
    let mapping = Mapping::for_size(200, 100);
    let events = plan_events("path", &command.args, Some(&mapping), &mut HeldState::default()).unwrap();
    let kinds: Vec<_> = events.iter().map(|e| e.kind).filter(|k| *k != "sleep").collect();
    assert_eq!(kinds, ["mouse_move", "mouse_down", "mouse_drag", "mouse_drag", "mouse_up"]);
}

#[test]
fn text_may_be_typed_at_a_speed() {
    let typed = |text: &str, wpm| Act::Type { text: text.into(), wpm: Some(wpm) };
    assert_eq!(act("type 80wpm \"oi\""), typed("oi", 80));
    assert_eq!(act("type 80 WPM: \"oi\""), typed("oi", 80));
    assert_eq!(act("type #3 120wpm \"oi\""), Act::TypeItem { item: 3, text: "oi".into(), wpm: Some(120) });
    // it is part of the text when it is in the quotes, or is no speed
    assert_eq!(act("type \"80wpm oi\""), Act::Type { text: "80wpm oi".into(), wpm: None });
    assert_eq!(act("type 80 maçãs"), Act::Type { text: "80 maçãs".into(), wpm: None });
    for line in ["type 9wpm \"oi\"", "type 601wpm \"oi\"", "type 99999999999999999999wpm \"oi\"", "type #3 5wpm \"oi\""] {
        assert!(why(line).contains("10-600"), "{line}");
    }
    assert!(why("type 80wpm oi").contains("quoted"));
    assert!(why("type \"oi\" 80wpm").contains("before the text"));
}

#[test]
fn an_act_on_the_system_has_a_name_and_values() {
    let sys = |name: &str, fields: &[&str]| Act::Sys { name: name.into(), fields: fields.iter().map(|f| (*f).into()).collect() };
    assert_eq!(act("sys fechar"), sys("fechar", &[]));
    assert_eq!(act("sys brilho +10"), sys("brilho", &["+10"]));
    assert_eq!(act("sys brilho 40%"), sys("brilho", &["40%"]));
    assert_eq!(act("sys monitor \"Bloco de notas\" HDMI-A-1"), sys("monitor", &["Bloco de notas", "HDMI-A-1"]));
    assert_eq!(act("sys abrir \"a \\\"b\\\" c\""), sys("abrir", &["a \"b\" c"]));
    assert_eq!(act("sys(brilho 40)"), sys("brilho", &["40"]));
    assert!(why("sys").contains("name"));
    assert!(why("sys \"dois nomes\"").contains("name"));
    assert!(why("sys abrir \"sem fim").contains("unterminated"));
    assert!(why("sys mover 1 2 3 4 5 6 7 8 9").contains("at most"));
}

#[test]
fn a_line_counts_when_it_ends_and_not_before() {
    let mut reader = Reader::grid();
    assert_eq!(reader.feed("cli"), []);
    assert_eq!(reader.feed("ck 5 6"), []);
    let out = reader.feed("0\nsay \"o");
    assert!(matches!(out.as_slice(), [Read::Act(line)] if line.act == Act::Click { x: 5, y: 60, button: Button::Left, count: 1 }));
    let out = reader.feed("i\"\nwait 1\n");
    assert_eq!(out.len(), 2);
    assert_eq!(reader.end(Ending::Whole), []);
}

#[test]
fn a_piece_may_split_the_text_anywhere() {
    let text = "say \"é já\"\nclick 1 2\nsys brilho 40\ndone \"fim\"";
    for (at, _) in text.char_indices() {
        let mut reader = Reader::grid();
        let mut out = reader.feed(&text[..at]);
        out.extend(reader.feed(&text[at..]));
        out.extend(reader.end(Ending::Whole));
        assert_eq!(out, read(text), "at {at}");
    }
}

#[test]
fn a_wrong_line_does_not_stop_the_others() {
    let out = read("click 1 2\nclick 1001 5\npress ctrl+nada\npress #4\npress #9\npress volumeup\nwait 5\n");
    let bad: Vec<_> = out.iter().filter_map(|r| if let Read::Bad(bad) = r { Some((bad.index, bad.why.as_str())) } else { None }).collect();
    assert_eq!(bad.iter().map(|(at, _)| *at).collect::<Vec<_>>(), [1, 2, 3, 4, 5], "{bad:?}");
    for ((_, why), part) in bad.iter().zip(["outside", "unknown key", "disabled", "no element #9", "no volumeup key"]) {
        assert!(why.contains(part), "{why}");
    }
    assert!(matches!(out.last(), Some(Read::Act(line)) if line.act == Act::Wait { ms: 5 } && line.index == 6));
}

#[test]
fn a_line_that_was_cut_off_is_not_done() {
    // "click 10 200" cut in the middle is a good command for another place
    let mut reader = Reader::grid();
    assert_eq!(reader.feed("wait 1\nclick 10 20").len(), 1);
    let out = reader.end(Ending::Cut);
    assert!(matches!(out.as_slice(), [Read::Bad(bad)] if bad.said == "click 10 20" && bad.why.contains("cut off") && bad.index == 1), "{out:?}");
    // and the same reader takes the next answer from its beginning
    assert!(matches!(reader.feed("click 10 200\n").as_slice(), [Read::Act(line)] if line.index == 0));
    assert_eq!(reader.end(Ending::Cut), []);
}

#[test]
fn what_the_model_thinks_is_not_done() {
    assert!(matches!(read("<think>\nclick 1 2\n</think>\nwait 5\n").as_slice(), [Read::Act(line)] if line.act == Act::Wait { ms: 5 }));
    for ending in [Ending::Whole, Ending::Cut] {
        for text in ["<think>\nclick 1 2\n", "<think>\nclick 1 2", "<think>click 1 2"] {
            let mut reader = Reader::grid();
            assert_eq!(reader.feed(text), []);
            let out = reader.end(ending);
            assert!(matches!(out.as_slice(), [Read::Bad(bad)] if bad.why.contains("thinking")), "{text} {ending:?}: {out:?}");
        }
    }
    for text in ["<think>\nhum</think>click 1 2", "<think>hum</think>click 1 2"] {
        let mut reader = Reader::grid();
        assert_eq!(reader.feed(text), []);
        assert!(matches!(reader.end(Ending::Cut).as_slice(), [Read::Bad(bad)] if bad.said == "click 1 2"), "{text}");
    }
}

#[test]
fn prose_and_the_commands_that_are_not_here_do_nothing() {
    let mut reader = Reader::grid();
    let text = "Vou abrir o menu.\nbox 1 2 3 4\npoint 1 2 \"aqui\"\ntask add \"x\"\ncopy 1 2 30 40\nSys admins use this.\n```\nwait 5\n```\n";
    let out = reader.feed(text);
    assert!(matches!(out.as_slice(), [Read::Act(line)] if line.act == Act::Wait { ms: 5 }), "{out:?}");
    assert_eq!(reader.prose().len(), 6, "{:?}", reader.prose());
}

#[test]
fn without_the_items_of_the_turn_no_number_is_taken() {
    let mut reader = Reader::grid();
    assert!(matches!(reader.feed("press #3\n").as_slice(), [Read::Bad(bad)] if bad.why.contains("no element table")));
}

#[test]
fn every_key_has_a_name_that_the_dive_knows() {
    let only_mac = ["help", "capslock", "fn", "volumeup", "volumedown", "mute"];
    for key in KEY_NAMES {
        match on_linux(key) {
            Some(name) => assert!(lume_dive_core::keys::canonical(name).is_some(), "{key} -> {name}"),
            None => assert!(only_mac.contains(key), "{key}"),
        }
    }
    let one = |key| lume_dive_core::keys::canonical(on_linux(key).unwrap()).unwrap();
    assert_eq!((one("delete"), one("forwarddelete"), one("rightoption")), ("BackSpace", "Delete", "ISO_Level3_Shift"));
}

#[test]
fn what_is_held_is_let_go_newest_first() {
    let mut held = HeldState::default();
    let mut plan = |verb: &str, args: Value| {
        let events = plan_events(verb, args.as_object().unwrap(), None, &mut held).unwrap();
        events.iter().map(|event| event.describe()).collect::<Vec<_>>()
    };
    assert_eq!(plan("hold", json!({"key": "control"})), ["key_down(control)"]);
    assert_eq!(plan("hold", json!({"key": "control"})), [""; 0]);
    assert_eq!(plan("hold", json!({"key": "shift"})), ["key_down(shift)"]);
    assert_eq!(plan("hold", json!({"key": "mouse", "button": "right"})), ["mouse_down(cursor) right"]);
    assert_eq!(plan("press", json!({"keys": ["option", "tab"]})), ["key_down(option)", "key_down(tab)", "key_up(tab)", "key_up(option)"]);
    let out: Vec<_> = release_all(&mut held).unwrap().iter().map(|event| event.describe()).collect();
    assert_eq!(out, ["mouse_up(cursor) right", "key_up(shift)", "key_up(control)"]);
    assert_eq!(held, HeldState::default());
}

#[test]
fn a_drawing_is_read_line_by_line() {
    use lume_dive_lines::scene::{Color, Hue, Kind, Part, Rect};
    let answer = "say \"Desenhando\"\nscene ilustracao\nfig Casa 100 200 150 120 red2 brown\nfree green 0 400 500 300 1000 400 0 400\nline blue4 0 0 50 50\n\
        arrow 10 10 200 50 \"sobe devagar\"\nfig casa 1 2\nfig sol 10 10 50 0\nfig sol 10 10 0 50\nlabel 300 900 \"Rio\"\ntitle \"O vale\"\nend\nline of prose\ndone \"Pronto.\"";
    // in pieces that end anywhere
    for size in [1, 7, 1000] {
        let mut reader = Reader::pixels(1920, 1080);
        reader.draws(500.0);
        let letters: Vec<char> = answer.chars().collect();
        let mut out: Vec<Read> = letters.chunks(size).flat_map(|piece| reader.feed(&piece.iter().collect::<String>())).collect();
        out.extend(reader.end(Ending::Whole));
        let parts: Vec<_> = out.iter().filter_map(|read| if let Read::Act(line) = read { if let Act::Draw(part) = &line.act { Some(part.clone()) } else { None } } else { None }).collect();
        let red = Color::new(Hue::Red, 2);
        assert_eq!(parts[0], Part::Scene(Kind::Illustration));
        assert_eq!(parts[1], Part::Figure { name: "casa".into(), at: Rect { x: 100.0, y: 200.0, w: 150.0, h: 120.0 }, color: red, other: Some(Color::new(Hue::Brown, 3)) });
        assert_eq!(parts[2], Part::Free { points: vec![(0.0, 400.0), (500.0, 300.0), (1000.0, 400.0)], color: Color::new(Hue::Green, 3) });
        assert_eq!(parts[4], Part::Arrow { from: (10.0, 10.0), to: (200.0, 50.0), text: Some("sobe devagar".into()) });
        assert!(parts.len() == 7 && parts[6] == Part::End, "{parts:?}");
        let bad: Vec<_> = out.iter().filter_map(|read| if let Read::Bad(bad) = read { Some(bad.said.as_str()) } else { None }).collect();
        assert_eq!(bad, ["fig casa 1 2", "fig sol 10 10 50 0", "fig sol 10 10 0 50", "label 300 900 \"Rio\""], "missing something, flat, or outside");
        assert_eq!(reader.prose(), ["line of prose"], "after its end the words are words again");
        assert!(matches!(&out[0], Read::Act(line) if matches!(line.act, Act::Say { .. })) && matches!(out.last(), Some(Read::Act(line)) if matches!(line.act, Act::Done { .. })));
        let order: Vec<usize> = out.iter().map(|read| match read { Read::Act(line) => line.index, Read::Bad(bad) => bad.index }).collect();
        assert_eq!(order, (0..order.len()).collect::<Vec<_>>());
    }
    // A word that is none in a scene was meant to be drawn, and a remark was not.
    let mut reader = Reader::pixels(1920, 1080);
    reader.draws(500.0);
    let out = reader.feed("scene ilustracao\ncircle 50 50 20 red\nadding 2 trees and 3 clouds\nend\ncircle 50 50 20 red\n");
    assert!(out.len() == 3 && matches!(&out[1], Read::Bad(bad) if bad.said == "circle 50 50 20 red"), "{out:?}");
    assert_eq!(reader.prose(), ["adding 2 trees and 3 clouds", "circle 50 50 20 red"]);
    // where nothing can be drawn it is no command
    assert!(read("scene ilustracao\nend").is_empty());
}
