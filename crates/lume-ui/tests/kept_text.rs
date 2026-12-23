//! The text a widget keeps between two layouts is made again when any of what
//! it was made of changes, and only then: iced's `Paragraph::compare`, here
//! because its own tests are not run by the workspace's.

use cosmic::iced::advanced::layout::Limits;
use cosmic::iced::advanced::renderer::Headless;
use cosmic::iced::advanced::text::paragraph::Plain;
use cosmic::iced::advanced::text::{self, Ellipsize, EllipsizeHeightLimit, LineHeight, Text, Wrapping};
use cosmic::iced::advanced::widget::Tree;
use cosmic::iced::{Pixels, Size, alignment};
use cosmic::{Element, Renderer};

const LONG: &str = "Your backup has finished and every one of the files that had changed since last week is now kept in both places, so that nothing is lost";
const LINE: f32 = 15.0;

type Kept = Plain<<Renderer as text::Renderer>::Paragraph>;

fn asked(ellipsize: Ellipsize) -> Text<&'static str> {
    Text {
        content: LONG,
        bounds: Size::new(200.0, f32::INFINITY),
        size: Pixels(12.0),
        line_height: LineHeight::Absolute(Pixels(LINE)),
        font: cosmic::font::default(),
        align_x: text::Alignment::Default,
        align_y: alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: Wrapping::Word,
        ellipsize,
    }
}

fn lines(n: usize) -> Ellipsize {
    Ellipsize::End(EllipsizeHeightLimit::Lines(n))
}

/// How tall it is made at once.
fn made(ellipsize: Ellipsize) -> f32 {
    let mut kept = Kept::default();
    kept.update(asked(ellipsize));
    kept.min_height()
}

#[test]
fn a_kept_text_is_cut_where_it_is_said_to_be_now() {
    let all = [lines(1), lines(2), Ellipsize::None];
    assert_eq!((made(all[0]), made(all[1])), (LINE, 2.0 * LINE));
    assert!(made(all[2]) > 2.0 * LINE, "it is longer than that");
    for (from, to) in all.into_iter().flat_map(|a| all.into_iter().filter(move |b| *b != a).map(move |b| (a, b))) {
        let mut kept = Kept::default();
        kept.update(asked(from));
        assert!(kept.update(asked(to)), "{from:?} to {to:?} is seen");
        assert_eq!(kept.min_height(), made(to), "{from:?} to {to:?}");
        // Another width as well, as when a card grows to hold it.
        let mut kept = Kept::default();
        kept.update(Text { bounds: Size::new(180.0, f32::INFINITY), ..asked(from) });
        kept.update(asked(to));
        assert_eq!(kept.min_height(), made(to), "{from:?} to {to:?}, and wider");
    }
}

#[test]
fn a_text_that_stands_still_is_not_made_again() {
    let height = Ellipsize::End(EllipsizeHeightLimit::Height(2.0 * LINE));
    for ellipsize in [Ellipsize::None, lines(1), lines(2), height, Ellipsize::Middle(EllipsizeHeightLimit::Lines(1))] {
        let mut kept = Kept::default();
        assert!(kept.update(asked(ellipsize)));
        let again = (0..100).filter(|_| kept.update(asked(ellipsize))).count();
        assert_eq!(again, 0, "{ellipsize:?}");
    }
}

/// The same in a view: a notification that is opened.
#[test]
fn a_widget_s_text_grows_when_its_lines_are_let_go() {
    let new = <Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
    let body = |cut| -> Element<'static, ()> { cosmic::widget::text(LONG).size(12).ellipsize(cut).into() };
    let tall = |tree: &mut Tree, mut view: Element<'_, ()>| {
        tree.diff(&mut view);
        view.as_widget_mut().layout(tree, &renderer, &Limits::new(Size::ZERO, Size::new(200.0, 1000.0))).size().height
    };
    let fresh = |cut| tall(&mut Tree::empty(), body(cut));
    let mut tree = Tree::empty();
    let closed = tall(&mut tree, body(lines(2)));
    let open = tall(&mut tree, body(Ellipsize::None));
    assert!(open > closed, "{closed} closed, {open} open");
    assert_eq!((closed, open), (fresh(lines(2)), fresh(Ellipsize::None)));
    assert_eq!(tall(&mut tree, body(lines(2))), closed, "and is cut again");
}
