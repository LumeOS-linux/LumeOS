//! The accent, picked or not, on the set built in.

use lume_tokens::{Color, Paint, accent, values};

#[test]
fn without_a_choice_it_is_the_token_s() {
    for dark in [true, false] {
        let Paint::Color { opaque: token, .. } = values::palette::ACCENT.get(dark) else { panic!() };
        for none in [None, Some(""), Some("  "), Some("blue"), Some("#12"), Some("#ééé")] {
            assert_eq!(accent(none, dark), token, "{none:?}");
        }
        // Even black, or the very colour of the other theme: a choice wins.
        assert_eq!(accent(Some("#000000"), dark), Color::new(0.0, 0.0, 0.0, 1.0));
        assert_eq!(accent(Some("#006ECE"), dark).hex(), "#006ECE");
        assert_eq!(accent(Some("#0f8"), dark).hex(), "#00FF88");
    }
    if values::VISUAL == "hoje" {
        assert_eq!([accent(None, true).hex(), accent(None, false).hex()], ["#4DA7F5", "#4DA7F5"]);
    }
}
