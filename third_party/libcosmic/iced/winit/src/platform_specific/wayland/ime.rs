//! lume: what the text input of the seat is told, and what comes back from it.
//!
//! winit has a text input of its own for its windows, on the same connection.
//! A compositor may tell every text input of the program the same thing (GNOME
//! commits a text to all of them), so the one of the layer surfaces, popups,
//! lock surfaces and subsurfaces only listens while it is enabled for one of
//! them. A window of winit never asks here, and its text comes from winit
//! alone.
//!
//! Nothing here can be printed with the text in it.
use std::collections::HashMap;
use std::hash::Hash;

use winit::event::Ime;
use winit::window::{
    ImeCapabilities, ImePurpose, ImeRequest, ImeRequestData, ImeRequestError,
};

/// Position and size of the cursor, in logical pixels of the surface.
pub(crate) type Area = (i32, i32, i32, i32);

/// A surface text may go to, and where it is in the one the text input is in:
/// the compositor takes the cursor to be in that one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target<S> {
    pub surface: S,
    pub offset: (i32, i32),
}

/// A text field that wants text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Field {
    pub purpose: ImePurpose,
    pub area: Option<Area>,
}

impl Field {
    fn moved(self, (dx, dy): (i32, i32)) -> Self {
        Self {
            area: self.area.map(|(x, y, width, height)| {
                (x.saturating_add(dx), y.saturating_add(dy), width, height)
            }),
            ..self
        }
    }
}

/// What a surface asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Request {
    Enable(Field),
    /// What is `None` stays as it was.
    Update {
        purpose: Option<ImePurpose>,
        area: Option<Area>,
    },
    Disable,
}

/// What a surface asks for with a request of winit, `enabled` being what it
/// enabled the input method with so far. `None` is nothing to tell.
pub(crate) fn translate(
    enabled: &mut Option<ImeCapabilities>,
    request: ImeRequest,
    scale: f64,
) -> Result<Option<Request>, ImeRequestError> {
    // The hint is left out: iced never gives one, and what it is for a
    // password follows from the purpose.
    let read = |data: &ImeRequestData| {
        let area = data.cursor_area.map(|(position, size)| {
            let position = position.to_logical::<i32>(scale);
            let size = size.to_logical::<i32>(scale);
            (position.x, position.y, size.width, size.height)
        });
        (data.hint_and_purpose.map(|(_, purpose)| purpose), area)
    };

    match request {
        ImeRequest::Enable(_) if enabled.is_some() => {
            Err(ImeRequestError::AlreadyEnabled)
        }
        ImeRequest::Enable(enable) => {
            let (capabilities, data) = enable.into_raw();
            *enabled = Some(capabilities);

            let (purpose, area) = read(&data);
            Ok(Some(Request::Enable(Field {
                purpose: purpose.unwrap_or_default(),
                area,
            })))
        }
        ImeRequest::Update(_) if enabled.is_none() => {
            Err(ImeRequestError::NotEnabled)
        }
        ImeRequest::Update(data) => {
            let (purpose, area) = read(&data);
            Ok(Some(Request::Update { purpose, area }))
        }
        ImeRequest::Disable => Ok(enabled.take().map(|_| Request::Disable)),
    }
}

/// The requests of a single `commit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Commit {
    pub enable: Option<bool>,
    pub purpose: Option<ImePurpose>,
    pub area: Option<Area>,
}

/// What follows from a change: at most one commit, and what the surfaces hear.
pub(crate) struct Outcome<S> {
    pub commit: Option<Commit>,
    pub events: Vec<(S, Ime)>,
}

/// What came since the last `done`.
#[derive(Default)]
struct Pending {
    preedit: Option<(String, Option<(usize, usize)>)>,
    delete: Option<(usize, usize)>,
    commit: Option<String>,
}

/// The state of one text input, with `S` naming a surface.
pub(crate) struct TextInputState<S> {
    /// What each surface asked for last, focused or not.
    asked: HashMap<S, Field>,
    /// The surface the text input is in.
    entered: Option<S>,
    /// What the compositor was told since the text input entered.
    sent: Option<(S, Field)>,
    pending: Pending,
    has_preedit: bool,
}

impl<S> Default for TextInputState<S> {
    fn default() -> Self {
        Self {
            asked: HashMap::new(),
            entered: None,
            sent: None,
            pending: Pending::default(),
            has_preedit: false,
        }
    }
}

impl<S: Clone + Eq + Hash> TextInputState<S> {
    pub(crate) fn entered(&self) -> Option<&S> {
        self.entered.as_ref()
    }

    /// The text input came into `surface`. The compositor forgot all it was
    /// told before, so what was asked goes out again.
    ///
    /// `targets` are the surfaces typing in `surface` reaches, the first one
    /// that asked for text gets it.
    pub(crate) fn enter(
        &mut self,
        surface: S,
        targets: &[Target<S>],
    ) -> Outcome<S> {
        let mut events = self.leave();
        self.entered = Some(surface);

        let entered = self.sync(targets);
        events.extend(entered.events);
        Outcome {
            commit: entered.commit,
            events,
        }
    }

    /// The text input left its surface. What the surfaces asked for is kept
    /// for when it comes back.
    ///
    /// Nothing is sent: there is no surface to disable it on anymore, and a
    /// compositor that keeps one state for the whole program would take it for
    /// the surface focused next.
    pub(crate) fn leave(&mut self) -> Vec<(S, Ime)> {
        self.entered = None;
        self.reset();
        self.sent
            .take()
            .map(|(surface, _)| (surface, Ime::Disabled))
            .into_iter()
            .collect()
    }

    pub(crate) fn request(
        &mut self,
        surface: S,
        request: Request,
        targets: &[Target<S>],
    ) -> Outcome<S> {
        match request {
            Request::Enable(field) => {
                _ = self.asked.insert(surface, field);
            }
            Request::Update { purpose, area } => {
                if let Some(field) = self.asked.get_mut(&surface) {
                    field.purpose = purpose.unwrap_or(field.purpose);
                    field.area = area.or(field.area);
                }
            }
            Request::Disable => {
                _ = self.asked.remove(&surface);
            }
        }
        self.sync(targets)
    }

    /// Surfaces that go together, a window and its subsurfaces: with a commit
    /// each, the text input would pass to one that is going too.
    pub(crate) fn forget(
        &mut self,
        gone: &[S],
        targets: &[Target<S>],
    ) -> Outcome<S> {
        self.asked.retain(|surface, _| !gone.contains(surface));
        self.sync(targets)
    }

    /// Brings the compositor up to date, with nothing to send when it is.
    pub(crate) fn sync(&mut self, targets: &[Target<S>]) -> Outcome<S> {
        let next = self.entered.as_ref().and_then(|_| {
            targets.iter().find_map(|Target { surface, offset }| {
                let field = self.asked.get(surface)?.moved(*offset);
                Some((surface.clone(), field))
            })
        });

        let mut events = Vec::new();
        let commit = match (&self.sent, &next) {
            (Some((surface, old)), Some((target, new)))
                if surface == target =>
            {
                let commit = Commit {
                    enable: None,
                    purpose: (old.purpose != new.purpose)
                        .then_some(new.purpose),
                    area: new.area.filter(|_| old.area != new.area),
                };
                // A place that is no longer known cannot be taken back.
                (commit != Commit::default()).then_some(commit)
            }
            (old, Some((target, new))) => {
                events.extend(
                    old.as_ref().map(|(s, _)| (s.clone(), Ime::Disabled)),
                );
                events.push((target.clone(), Ime::Enabled));
                Some(Commit {
                    enable: Some(true),
                    purpose: Some(new.purpose),
                    area: new.area,
                })
            }
            (Some((surface, _)), None) => {
                events.push((surface.clone(), Ime::Disabled));
                Some(Commit {
                    enable: Some(false),
                    ..Commit::default()
                })
            }
            (None, None) => None,
        };

        if commit.is_some_and(|c| c.enable.is_some()) {
            self.reset();
        }
        self.sent = next;
        Outcome { commit, events }
    }

    fn reset(&mut self) {
        self.pending = Pending::default();
        self.has_preedit = false;
    }

    pub(crate) fn preedit(&mut self, text: String, begin: i32, end: i32) {
        let index = |at: i32| {
            usize::try_from(at)
                .ok()
                .filter(|at| text.is_char_boundary(*at))
        };
        let begin = index(begin);
        let end = index(end);
        // Nothing says the cursor cannot come back to front.
        let cursor = begin.map(|begin| {
            let end = end.unwrap_or(begin);
            (begin.min(end), begin.max(end))
        });

        self.pending.preedit = (!text.is_empty()).then_some((text, cursor));
    }

    pub(crate) fn delete(&mut self, before: u32, after: u32) {
        self.pending.delete = Some((
            usize::try_from(before).unwrap_or(usize::MAX),
            usize::try_from(after).unwrap_or(usize::MAX),
        ));
    }

    pub(crate) fn commit(&mut self, text: Option<String>) {
        self.pending.commit = text.filter(|text| !text.is_empty());
    }

    /// Applies what came since the last one, in the order of the protocol.
    pub(crate) fn done(&mut self) -> Vec<(S, Ime)> {
        let Pending {
            preedit,
            delete,
            commit,
        } = std::mem::take(&mut self.pending);

        // Not ours: a window of winit has the text input.
        let Some((surface, _)) = &self.sent else {
            return Vec::new();
        };

        let mut events = Vec::new();

        // 1. The preedit goes. Widgets expect this before any commit.
        if commit.is_some()
            || (self.has_preedit && (delete.is_some() || preedit.is_none()))
        {
            events.push(Ime::Preedit(String::new(), None));
        }
        // 2. The surrounding text asked for is deleted.
        if let Some((before_bytes, after_bytes)) = delete {
            events.push(Ime::DeleteSurrounding {
                before_bytes,
                after_bytes,
            });
        }
        // 3. The text goes in.
        events.extend(commit.map(Ime::Commit));
        // 5 and 6. The new preedit, with the cursor in it.
        self.has_preedit = preedit.is_some();
        events.extend(preedit.map(|(text, cursor)| Ime::Preedit(text, cursor)));

        events
            .into_iter()
            .map(|event| (surface.clone(), event))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use winit::dpi::{
        LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize,
    };
    use winit::window::{ImeEnableRequest, ImeHint};

    #[test]
    fn a_window_enables_changes_and_disables_in_that_order() {
        let data = ImeRequestData::default()
            .with_hint_and_purpose(ImeHint::NONE, ImePurpose::Password)
            .with_cursor_area(
                LogicalPosition::new(10, 60).into(),
                LogicalSize::new(1, 16).into(),
            );
        let capabilities = ImeCapabilities::new()
            .with_hint_and_purpose()
            .with_cursor_area();
        let enable = ImeRequest::Enable(
            ImeEnableRequest::new(capabilities, data.clone()).unwrap(),
        );
        let mut enabled = None;

        // Not enabled: nothing to change, nor to disable.
        assert_eq!(
            translate(&mut enabled, ImeRequest::Update(data.clone()), 2.0),
            Err(ImeRequestError::NotEnabled)
        );
        assert_eq!(translate(&mut enabled, ImeRequest::Disable, 2.0), Ok(None));

        // A password from the first request, in logical pixels.
        assert_eq!(
            translate(&mut enabled, enable.clone(), 2.0),
            Ok(Some(Request::Enable(SECRET)))
        );
        assert_eq!(enabled, Some(capabilities));
        assert_eq!(
            translate(&mut enabled, enable.clone(), 2.0),
            Err(ImeRequestError::AlreadyEnabled)
        );

        // Only the place, in physical pixels.
        let moved = ImeRequestData::default().with_cursor_area(
            PhysicalPosition::new(40, 80).into(),
            PhysicalSize::new(2, 32).into(),
        );
        assert_eq!(
            translate(&mut enabled, ImeRequest::Update(moved), 2.0),
            Ok(Some(Request::Update {
                purpose: None,
                area: Some((20, 40, 1, 16)),
            }))
        );

        assert_eq!(
            translate(&mut enabled, ImeRequest::Disable, 2.0),
            Ok(Some(Request::Disable))
        );
        assert_eq!(enabled, None);
        assert!(translate(&mut enabled, enable, 2.0).is_ok());
    }

    const LAYER: u8 = 1;
    const POPUP: u8 = 2;
    const SUBSURFACE: u8 = 3;
    const WINIT: u8 = 9;

    const TEXT: Field = Field {
        purpose: ImePurpose::Normal,
        area: Some((10, 20, 1, 16)),
    };
    const SECRET: Field = Field {
        purpose: ImePurpose::Password,
        area: Some((10, 60, 1, 16)),
    };

    type State = TextInputState<u8>;

    /// The surface the text input is in.
    fn at(surface: u8) -> Target<u8> {
        Target {
            surface,
            offset: (0, 0),
        }
    }

    fn whole(field: Field) -> Option<Commit> {
        Some(Commit {
            enable: Some(true),
            purpose: Some(field.purpose),
            area: field.area,
        })
    }

    fn enabled(surface: u8, field: Field) -> State {
        let mut state = State::default();
        _ = state.request(surface, Request::Enable(field), &[]);
        assert_eq!(state.enter(surface, &[at(surface)]).commit, whole(field));
        state
    }

    #[test]
    fn asked_before_the_enter_goes_out_with_it_in_one_commit() {
        let mut state = State::default();
        let early = state.request(LAYER, Request::Enable(TEXT), &[]);
        assert_eq!(early.commit, None);
        assert!(early.events.is_empty());

        let entered = state.enter(LAYER, &[at(LAYER)]);
        assert_eq!(entered.commit, whole(TEXT));
        assert_eq!(entered.events, [(LAYER, Ime::Enabled)]);
    }

    #[test]
    fn asked_after_the_enter_goes_out_at_once_in_one_commit() {
        let mut state = State::default();
        assert_eq!(state.enter(LAYER, &[at(LAYER)]).commit, None);

        let asked = state.request(LAYER, Request::Enable(TEXT), &[at(LAYER)]);
        assert_eq!(asked.commit, whole(TEXT));
    }

    #[test]
    fn a_password_is_one_from_the_first_commit() {
        let mut state = State::default();
        _ = state.enter(LAYER, &[at(LAYER)]);

        let commit = state
            .request(LAYER, Request::Enable(SECRET), &[at(LAYER)])
            .commit
            .unwrap();
        assert_eq!(commit.enable, Some(true));
        assert_eq!(commit.purpose, Some(ImePurpose::Password));
    }

    #[test]
    fn coming_back_sends_the_latest_again() {
        let mut state = enabled(LAYER, TEXT);
        assert_eq!(state.leave(), [(LAYER, Ime::Disabled)]);

        // Changed while away.
        let area = Some((40, 20, 1, 16));
        let away = state.request(
            LAYER,
            Request::Update {
                purpose: None,
                area,
            },
            &[],
        );
        assert_eq!(away.commit, None);

        assert_eq!(
            state.enter(LAYER, &[at(LAYER)]).commit,
            whole(Field { area, ..TEXT })
        );
    }

    #[test]
    fn another_surface_gets_only_what_it_asked_for() {
        let mut state = enabled(LAYER, TEXT);
        _ = state.leave();

        // A popup without a text field.
        let popup = state.enter(POPUP, &[at(POPUP)]);
        assert_eq!(popup.commit, None);
        assert!(popup.events.is_empty());

        // The layer below still blinks its cursor: not sent for the popup.
        let below = state.request(LAYER, Request::Enable(TEXT), &[at(POPUP)]);
        assert_eq!(below.commit, None);

        // The popup's own field.
        let own = state.request(POPUP, Request::Enable(SECRET), &[at(POPUP)]);
        assert_eq!(own.commit, whole(SECRET));

        _ = state.leave();
        assert_eq!(state.enter(LAYER, &[at(LAYER)]).commit, whole(TEXT));
    }

    #[test]
    fn an_enter_without_a_leave_starts_over() {
        let mut state = enabled(LAYER, TEXT);
        _ = state.request(POPUP, Request::Enable(SECRET), &[at(LAYER)]);

        let entered = state.enter(POPUP, &[at(POPUP)]);
        assert_eq!(entered.commit, whole(SECRET));
        assert_eq!(
            entered.events,
            [(LAYER, Ime::Disabled), (POPUP, Ime::Enabled)]
        );
    }

    #[test]
    fn the_same_again_sends_nothing() {
        let mut state = enabled(LAYER, TEXT);
        for request in [
            Request::Enable(TEXT),
            Request::Update {
                purpose: Some(TEXT.purpose),
                area: TEXT.area,
            },
            Request::Update {
                purpose: None,
                area: None,
            },
            // Nowhere from now on: there is no request for that.
            Request::Enable(Field { area: None, ..TEXT }),
        ] {
            let again = state.request(LAYER, request, &[at(LAYER)]);
            assert_eq!(again.commit, None);
            assert!(again.events.is_empty());
        }
    }

    #[test]
    fn a_change_sends_only_what_changed() {
        let mut state = enabled(LAYER, TEXT);
        let area = Some((11, 20, 1, 16));
        let moved = Request::Update {
            purpose: Some(TEXT.purpose),
            area,
        };
        assert_eq!(
            state.request(LAYER, moved, &[at(LAYER)]).commit,
            Some(Commit {
                area,
                ..Commit::default()
            })
        );
        assert_eq!(state.request(LAYER, moved, &[at(LAYER)]).commit, None);
    }

    #[test]
    fn disabling_is_said_once() {
        let mut state = enabled(LAYER, TEXT);
        let off = state.request(LAYER, Request::Disable, &[at(LAYER)]);
        assert_eq!(
            off.commit,
            Some(Commit {
                enable: Some(false),
                ..Commit::default()
            })
        );
        assert_eq!(off.events, [(LAYER, Ime::Disabled)]);

        let again = state.request(LAYER, Request::Disable, &[at(LAYER)]);
        assert_eq!(again.commit, None);
        _ = state.leave();
        assert_eq!(state.enter(LAYER, &[at(LAYER)]).commit, None);
    }

    #[test]
    fn a_window_goes_with_its_subsurfaces_in_one_commit() {
        let targets = [at(LAYER), at(SUBSURFACE)];
        let both = || {
            let mut state = enabled(LAYER, TEXT);
            _ = state.request(SUBSURFACE, Request::Enable(SECRET), &targets);
            state
        };
        let off = Some(Commit {
            enable: Some(false),
            ..Commit::default()
        });

        let mut state = both();
        let gone = state.forget(&[LAYER, SUBSURFACE], &targets);
        assert_eq!(gone.commit, off);
        assert_eq!(gone.events, [(LAYER, Ime::Disabled)]);
        assert!(state.asked.is_empty());
        assert_eq!(state.sync(&targets).commit, None);

        // One after the other, the subsurface would be enabled in between.
        let mut state = both();
        let commits: Vec<_> = [LAYER, SUBSURFACE]
            .into_iter()
            .filter_map(|s| state.request(s, Request::Disable, &targets).commit)
            .collect();
        assert_eq!(commits, [whole(SECRET).unwrap(), off.unwrap()]);
    }

    #[test]
    fn an_update_of_what_is_not_enabled_is_nothing() {
        let mut state = State::default();
        _ = state.enter(LAYER, &[at(LAYER)]);
        let update = Request::Update {
            purpose: Some(ImePurpose::Terminal),
            area: TEXT.area,
        };
        assert_eq!(state.request(LAYER, update, &[at(LAYER)]).commit, None);
    }

    #[test]
    fn a_subsurface_gets_the_text_of_its_window_once() {
        let mut state = State::default();
        _ = state.request(SUBSURFACE, Request::Enable(TEXT), &[]);
        assert_eq!(
            state.enter(WINIT, &[at(SUBSURFACE), at(WINIT)]).commit,
            whole(TEXT)
        );

        state.commit(Some("a".into()));
        assert_eq!(
            state.done(),
            [
                (SUBSURFACE, Ime::Preedit(String::new(), None)),
                (SUBSURFACE, Ime::Commit("a".into())),
            ]
        );
    }

    #[test]
    fn the_cursor_of_a_subsurface_is_told_where_the_text_input_is() {
        let inside = |offset| {
            [
                Target {
                    surface: SUBSURFACE,
                    offset,
                },
                at(LAYER),
            ]
        };
        let mut state = State::default();
        _ = state.request(SUBSURFACE, Request::Enable(TEXT), &[]);
        assert_eq!(
            state.enter(LAYER, &inside((100, -5))).commit,
            whole(Field {
                area: Some((110, 15, 1, 16)),
                ..TEXT
            })
        );

        // The subsurface moves, its cursor stays where it is in it.
        assert_eq!(
            state.sync(&inside((200, -5))).commit,
            Some(Commit {
                area: Some((210, 15, 1, 16)),
                ..Commit::default()
            })
        );
        assert_eq!(state.sync(&inside((200, -5))).commit, None);

        // The cursor moves in it, from where it was in it.
        let update = Request::Update {
            purpose: None,
            area: Some((11, 20, 1, 16)),
        };
        assert_eq!(
            state
                .request(SUBSURFACE, update, &inside((200, -5)))
                .commit
                .and_then(|commit| commit.area),
            Some((211, 15, 1, 16))
        );

        let far = state.sync(&inside((i32::MAX, i32::MIN)));
        assert_eq!(
            far.commit.and_then(|commit| commit.area),
            Some((i32::MAX, i32::MIN + 20, 1, 16))
        );
    }

    #[test]
    fn the_text_of_a_winit_window_is_left_to_winit() {
        let mut state = State::default();
        // A layer has a text field too, without the focus.
        _ = state.request(LAYER, Request::Enable(TEXT), &[]);
        assert_eq!(state.enter(WINIT, &[at(WINIT)]).commit, None);

        state.preedit("e".into(), 1, 1);
        state.commit(Some("é".into()));
        assert!(state.done().is_empty());

        // Nor does it come later, in the layer.
        _ = state.leave();
        _ = state.enter(LAYER, &[at(LAYER)]);
        assert!(state.done().is_empty());
    }

    #[test]
    fn leaving_drops_what_was_pending() {
        let mut state = enabled(LAYER, TEXT);
        state.preedit("ni".into(), 2, 2);
        assert_eq!(
            state.done(),
            [(LAYER, Ime::Preedit("ni".into(), Some((2, 2))))]
        );
        state.preedit("nih".into(), 3, 3);
        state.commit(Some("你".into()));

        assert_eq!(state.leave(), [(LAYER, Ime::Disabled)]);
        assert!(state.done().is_empty());
        _ = state.enter(LAYER, &[at(LAYER)]);
        assert!(state.done().is_empty());
    }

    #[test]
    fn a_done_applies_all_in_order() {
        let mut state = enabled(LAYER, TEXT);
        state.preedit("b".into(), -1, -1);
        state.delete(u32::MAX, 0);
        state.commit(Some("a".into()));
        let events: Vec<_> =
            state.done().into_iter().map(|(_, event)| event).collect();
        assert_eq!(
            events,
            [
                Ime::Preedit(String::new(), None),
                Ime::DeleteSurrounding {
                    before_bytes: u32::MAX as usize,
                    after_bytes: 0,
                },
                Ime::Commit("a".into()),
                Ime::Preedit("b".into(), None),
            ]
        );

        // With nothing new the preedit goes, once.
        assert_eq!(state.done().len(), 1);
        assert!(state.done().is_empty());
    }

    #[test]
    fn a_cursor_out_of_the_preedit_is_no_cursor() {
        let mut state = enabled(LAYER, TEXT);
        for (begin, end, cursor) in [
            (1, 2, None),
            (99, 99, None),
            (i32::MIN, i32::MAX, None),
            (0, 1, Some((0, 0))),
            (0, 2, Some((0, 2))),
            (2, 0, Some((0, 2))),
            (2, -1, Some((2, 2))),
        ] {
            state.preedit("é".into(), begin, end);
            assert_eq!(
                state.done(),
                [(LAYER, Ime::Preedit("é".into(), cursor))]
            );
        }
    }
}
