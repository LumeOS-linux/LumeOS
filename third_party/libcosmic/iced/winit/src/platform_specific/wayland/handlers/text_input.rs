use cctk::sctk::globals::GlobalData;
use cctk::sctk::reexports::client::{Connection, Proxy, QueueHandle};

use cctk::sctk::reexports::client::delegate_dispatch;
use cctk::sctk::reexports::client::Dispatch;
use cctk::sctk::reexports::protocols::wp::text_input::zv3::client::zwp_text_input_manager_v3::ZwpTextInputManagerV3;
use cctk::sctk::reexports::protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    ContentHint, ContentPurpose, Event as TextInputEvent,
};
use cctk::sctk::reexports::protocols::wp::text_input::zv3::client::zwp_text_input_v3::ZwpTextInputV3;
use cctk::sctk::registry::RegistryState;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_backend::client::ObjectId;
use winit::event::{Ime, WindowEvent};
use winit::window::{ImePurpose, WindowId};

use crate::event_loop::state::SctkState;
use crate::platform_specific::wayland::ime::{
    Commit, Outcome, Request, Target,
};
use crate::sctk_event::SctkEvent;

pub struct TextInputManager {
    manager: ZwpTextInputManagerV3,
}

impl TextInputManager {
    pub fn try_new<D>(
        registry: &RegistryState,
        qh: &QueueHandle<D>,
    ) -> Option<Self>
    where
        D: Dispatch<ZwpTextInputManagerV3, GlobalData> + 'static,
    {
        let manager = registry
            .bind_one::<ZwpTextInputManagerV3, _, _>(qh, 1..=1, GlobalData)
            .ok()?;
        Some(Self { manager })
    }

    pub fn get_text_input(
        &self,
        seat: &WlSeat,
        qh: &QueueHandle<SctkState>,
    ) -> ZwpTextInputV3 {
        self.manager.get_text_input(&seat, &qh, ())
    }
}

impl Dispatch<ZwpTextInputManagerV3, GlobalData, SctkState>
    for TextInputManager
{
    fn event(
        _state: &mut SctkState,
        _proxy: &ZwpTextInputManagerV3,
        _event: <ZwpTextInputManagerV3 as Proxy>::Event,
        _data: &GlobalData,
        _conn: &Connection,
        _qhandle: &QueueHandle<SctkState>,
    ) {
    }
}

impl Dispatch<ZwpTextInputV3, (), SctkState> for TextInputManager {
    fn event(
        state: &mut SctkState,
        _text_input: &ZwpTextInputV3,
        event: <ZwpTextInputV3 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<SctkState>,
    ) {
        match event {
            TextInputEvent::Enter { surface } => {
                let surface = surface.id();
                let targets = state.ime_targets(&surface);
                let outcome = state.ime.enter(surface, &targets);
                state.apply_ime(outcome);
            }
            // The surface may be gone by now, it is the one entered anyway.
            TextInputEvent::Leave { .. } => {
                let events = state.ime.leave();
                state.push_ime(events);
            }
            TextInputEvent::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => state.ime.preedit(
                text.unwrap_or_default(),
                cursor_begin,
                cursor_end,
            ),
            TextInputEvent::DeleteSurroundingText {
                before_length,
                after_length,
            } => state.ime.delete(before_length, after_length),
            TextInputEvent::CommitString { text } => state.ime.commit(text),
            TextInputEvent::Done { .. } => {
                let events = state.ime.done();
                state.push_ime(events);
            }
            _ => {}
        }
    }
}

impl SctkState {
    /// A surface asks for text, changes what it asked for or no longer does.
    pub(crate) fn request_ime(&mut self, surface: ObjectId, request: Request) {
        let targets = self.current_ime_targets();
        let outcome = self.ime.request(surface, request, &targets);
        self.apply_ime(outcome);
    }

    /// Surfaces that close together ask for nothing anymore.
    pub(crate) fn forget_ime(&mut self, gone: &[ObjectId]) {
        let targets = self.current_ime_targets();
        let outcome = self.ime.forget(gone, &targets);
        self.apply_ime(outcome);
    }

    /// A subsurface moved, and the cursor of its text field with it.
    pub(crate) fn subsurface_moved(&mut self) {
        let targets = self.current_ime_targets();
        let outcome = self.ime.sync(&targets);
        self.apply_ime(outcome);
    }

    fn current_ime_targets(&self) -> Vec<Target<ObjectId>> {
        self.ime
            .entered()
            .map(|entered| self.ime_targets(entered))
            .unwrap_or_default()
    }

    /// Lets the text input go, with the seat or its last device.
    pub(crate) fn drop_text_input(&mut self) {
        if let Some((_, text_input)) = self.text_input.take() {
            text_input.destroy();
        }
        let events = self.ime.leave();
        self.push_ime(events);
    }

    /// The surfaces the keys typed in `surface` go to: its subsurfaces get
    /// them too, and those that steal the keyboard come first. A subsurface has
    /// none of its own (see [`Self::get_subsurface`]).
    fn ime_targets(&self, surface: &ObjectId) -> Vec<Target<ObjectId>> {
        let subsurfaces = |steals: bool| {
            self.subsurfaces
                .iter()
                .filter(move |s| {
                    s.steals_keyboard_focus == steals
                        && s.instance.parent.id() == *surface
                })
                .map(|s| Target {
                    surface: s.instance.wl_surface.id(),
                    offset: s.position,
                })
        };

        subsurfaces(true)
            .chain(std::iter::once(Target {
                surface: surface.clone(),
                offset: (0, 0),
            }))
            .chain(subsurfaces(false))
            .collect()
    }

    fn apply_ime(&mut self, outcome: Outcome<ObjectId>) {
        if let (Some((_, text_input)), Some(commit)) =
            (&self.text_input, outcome.commit)
        {
            send(text_input, commit);
        }
        self.push_ime(outcome.events);
    }

    fn push_ime(&mut self, events: Vec<(ObjectId, Ime)>) {
        self.sctk_events
            .extend(events.into_iter().map(|(surface, event)| {
                SctkEvent::Winit(
                    WindowId::from_raw(surface.as_ptr() as usize),
                    WindowEvent::Ime(event),
                )
            }));
    }
}

fn send(text_input: &ZwpTextInputV3, commit: Commit) {
    match commit.enable {
        Some(true) => text_input.enable(),
        Some(false) => text_input.disable(),
        None => {}
    }
    if let Some(purpose) = commit.purpose {
        let (hint, purpose) = content_type(purpose);
        text_input.set_content_type(hint, purpose);
    }
    if let Some((x, y, width, height)) = commit.area {
        text_input.set_cursor_rectangle(x, y, width, height);
    }
    text_input.commit();
}

fn content_type(purpose: ImePurpose) -> (ContentHint, ContentPurpose) {
    match purpose {
        ImePurpose::Password => {
            (ContentHint::SensitiveData, ContentPurpose::Password)
        }
        ImePurpose::Pin => (ContentHint::SensitiveData, ContentPurpose::Pin),
        ImePurpose::Terminal => (ContentHint::None, ContentPurpose::Terminal),
        _ => (ContentHint::None, ContentPurpose::Normal),
    }
}

delegate_dispatch!(SctkState: [ZwpTextInputManagerV3: GlobalData] => TextInputManager);
delegate_dispatch!(SctkState: [ZwpTextInputV3: ()] => TextInputManager);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_secret_is_sensitive() {
        assert_eq!(
            content_type(ImePurpose::Password),
            (ContentHint::SensitiveData, ContentPurpose::Password)
        );
        assert_eq!(
            content_type(ImePurpose::Pin),
            (ContentHint::SensitiveData, ContentPurpose::Pin)
        );
    }

    #[test]
    fn a_terminal_and_a_plain_field_are_told_apart() {
        assert_eq!(
            content_type(ImePurpose::Terminal),
            (ContentHint::None, ContentPurpose::Terminal)
        );
        assert_eq!(
            content_type(ImePurpose::Normal),
            (ContentHint::None, ContentPurpose::Normal)
        );
    }
}
