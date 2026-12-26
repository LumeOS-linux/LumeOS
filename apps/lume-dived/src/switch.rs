// SPDX-License-Identifier: GPL-3.0-or-later
//! Off is off: while the user has the Dive off nothing is read and nothing goes out, and what runs
//! when they turn it off ends there.
//!
//! [`needs_dive_on`] says which requests ask for more than the settings. `dispatch_request` turns
//! those down before it reads a thing, and carries the others out inside [`Switch::while_on`].

use std::future::Future;
use std::sync::Arc;

use lume_dive_core::protocol::ClientRequest;
use tokio::sync::watch;

/// What a prompt or the voice gets while the Dive is off.
pub(crate) const OFF: &str = "O Dive está desligado: nada é lido nem enviado. Para usar, ligue em «Control», na janela dele.";

/// Whether the Dive is on. Every flip counts, so off and on again still ends what ran before.
#[derive(Clone)]
pub(crate) struct Switch(Arc<watch::Sender<u64>>);

impl Switch {
    pub(crate) fn new(on: bool) -> Self {
        Self(Arc::new(watch::Sender::new(u64::from(on))))
    }

    pub(crate) fn is_on(&self) -> bool {
        *self.0.borrow() % 2 == 1
    }

    pub(crate) fn set(&self, on: bool) {
        self.0.send_if_modified(|flips| {
            let flip = (*flips % 2 == 1) != on;
            *flips += u64::from(flip);
            flip
        });
    }

    /// Carries `work` out as long as the Dive stays on from now. Off drops it where it is, with the
    /// processes it holds, and `None` comes back.
    pub(crate) fn while_on<W: Future>(&self, work: W) -> impl Future<Output = Option<W::Output>> + use<W> {
        let mut flips = self.0.subscribe();
        let now = *flips.borrow_and_update();
        async move {
            if now % 2 == 0 {
                return None;
            }
            let done = tokio::select! {
                biased;
                () = async { let _ = flips.wait_for(|flips| *flips != now).await; } => return None,
                done = work => done,
            };
            // It may have been turned off while the last of the work was done.
            (*flips.borrow() == now).then_some(done)
        }
    }

    /// Waits until the Dive is on.
    pub(crate) async fn turned_on(&self) {
        let mut flips = self.0.subscribe();
        let _ = flips.wait_for(|flips| flips % 2 == 1).await;
    }
}

/// Whether `req` reads the screen, sends something out, shows or does something. Without a `_`: a
/// new request has to say.
pub(crate) fn needs_dive_on(req: &ClientRequest) -> bool {
    use ClientRequest as R;
    match req {
        R::Prompt { .. }
        | R::VoiceStart
        | R::VoiceToggle
        | R::OverlayAdd { .. }
        | R::McpContext { .. }
        | R::McpCapture { .. }
        | R::McpSteps { .. }
        | R::McpWindowAction { .. }
        | R::McpOpen { .. } => true,
        R::Subscribe
        | R::GetStatus
        | R::GetConfig
        | R::UpdateConfig { .. }
        | R::SetControl { .. }
        | R::Understood { .. }
        | R::LetAct { .. }
        | R::GiveAccessibilityBack
        | R::SetMode { .. }
        | R::SetEngine { .. }
        | R::SetVoiceReply { .. }
        | R::VoiceStop
        | R::HudToggle
        | R::HudShow
        | R::HudSettings
        | R::HudHide
        | R::Stop
        | R::Answer { .. }
        | R::OverlayClear => false,
    }
}

/// Why `req` is turned down: in words for the user when they asked, in those of the tools otherwise.
pub(crate) fn refusal(req: &ClientRequest) -> &'static str {
    match req {
        ClientRequest::Prompt { .. } | ClientRequest::VoiceStart | ClientRequest::VoiceToggle => OFF,
        _ => crate::daemon::DIVE_OFF,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_ends_the_work_and_on_again_does_not_bring_it_back() {
        crate::daemon::tests::stack::stays_within("switch::off_ends_the_work_and_on_again_does_not_bring_it_back", off_ends_the_work_and_on_again_does_not_bring_it_back_now);
    }

    async fn off_ends_the_work_and_on_again_does_not_bring_it_back_now() {
        let switch = Switch::new(false);
        assert_eq!(switch.while_on(async { 1 }).await, None);
        switch.set(true);
        assert_eq!(switch.while_on(async { 1 }).await, Some(1));
        let never = tokio::spawn(switch.while_on(std::future::pending::<()>()));
        // both before the work is looked at again
        switch.set(false);
        switch.set(true);
        assert_eq!(never.await.unwrap(), None);
        // what ends as the Dive is turned off gives nothing back
        let last = switch.clone();
        assert_eq!(switch.while_on(async move { last.set(false) }).await, None);
        switch.set(true);
        switch.set(true);
        assert!(switch.is_on(), "twice is still on");
        switch.turned_on().await;
    }
}
