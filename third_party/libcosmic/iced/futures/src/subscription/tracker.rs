use crate::subscription::{Event, Hasher, Recipe};
use crate::{BoxFuture, MaybeSend};

use futures::channel::mpsc;
use futures::sink::{Sink, SinkExt};
use rustc_hash::FxHashMap;

use std::hash::Hasher as _;

/// A registry of subscription streams.
///
/// If you have an application that continuously returns a [`Subscription`],
/// you can use a [`Tracker`] to keep track of the different recipes and keep
/// its executions alive.
///
/// [`Subscription`]: crate::Subscription
#[derive(Debug, Default)]
pub struct Tracker {
    subscriptions: FxHashMap<u64, Execution>,
}

#[derive(Debug)]
pub struct Execution {
    _cancel: futures::channel::oneshot::Sender<()>,
    listener: Listener,
}

/// How the events reach a subscription.
enum Listener {
    /// They do not.
    Deaf,
    Stream(mpsc::Sender<Event>),
    /// It answers on the spot, and only what it has to say is sent.
    #[cfg(not(target_arch = "wasm32"))]
    Filter(Box<dyn FnMut(Event) + Send>),
    #[cfg(target_arch = "wasm32")]
    Filter(Box<dyn FnMut(Event)>),
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Deaf => "Deaf",
            Self::Stream(_) => "Stream",
            Self::Filter(_) => "Filter",
        })
    }
}

impl Tracker {
    /// Creates a new empty [`Tracker`].
    pub fn new() -> Self {
        Self {
            subscriptions: FxHashMap::default(),
        }
    }

    /// Updates the [`Tracker`] with the given [`Subscription`].
    ///
    /// A [`Subscription`] can cause new streams to be spawned or old streams
    /// to be closed.
    ///
    /// The [`Tracker`] keeps track of these streams between calls to this
    /// method:
    ///
    /// - If the provided [`Subscription`] contains a new [`Recipe`] that is
    ///   currently not being run, it will spawn a new stream and keep it alive.
    /// - On the other hand, if a [`Recipe`] is currently in execution and the
    ///   provided [`Subscription`] does not contain it anymore, then the
    ///   [`Tracker`] will close and drop the relevant stream.
    ///
    /// It returns a list of futures that need to be spawned to materialize
    /// the [`Tracker`] changes.
    ///
    /// [`Recipe`]: crate::subscription::Recipe
    /// [`Subscription`]: crate::Subscription
    pub fn update<Message, Receiver>(
        &mut self,
        recipes: impl Iterator<Item = Box<dyn Recipe<Output = Message>>>,
        receiver: Receiver,
    ) -> Vec<BoxFuture<()>>
    where
        Message: 'static + MaybeSend,
        Receiver: 'static
            + Sink<Message, Error = mpsc::SendError>
            + Unpin
            + MaybeSend
            + Clone,
    {
        use futures::stream::StreamExt;

        let mut futures: Vec<BoxFuture<()>> = Vec::new();
        let mut alive = std::collections::HashSet::new();

        for recipe in recipes {
            let id = {
                let mut hasher = Hasher::default();
                recipe.hash(&mut hasher);

                hasher.finish()
            };

            let _ = alive.insert(id);

            if self.subscriptions.contains_key(&id) {
                continue;
            }

            let (cancel, mut canceled) = futures::channel::oneshot::channel();

            let mut receiver = receiver.clone();

            let (mut stream, listener) = if recipe.is_listener() {
                let Some(answer) = recipe.listener() else {
                    log::error!("A subscription that listens has no answer");
                    continue;
                };
                let (mut sender, messages) = mpsc::channel(100);

                let filter = move |event| {
                    if let Some(message) = answer(event)
                        && let Err(error) = sender.try_send(message)
                    {
                        log::warn!(
                            "Error sending message of subscription: {error}"
                        );
                    }
                };

                (
                    crate::boxed_stream(messages),
                    Listener::Filter(Box::new(filter)),
                )
            } else {
                // TODO: Use bus if/when it supports async
                let (event_sender, event_receiver) = mpsc::channel(100);
                let stream = recipe.stream(event_receiver.boxed());

                let listener = if event_sender.is_closed() {
                    Listener::Deaf
                } else {
                    Listener::Stream(event_sender)
                };

                (stream, listener)
            };

            let future = async move {
                loop {
                    let select =
                        futures::future::select(&mut canceled, stream.next());

                    match select.await {
                        futures::future::Either::Left(_)
                        | futures::future::Either::Right((None, _)) => break,
                        futures::future::Either::Right((Some(message), _)) => {
                            let _ = receiver.send(message).await;
                        }
                    }
                }
            };

            let _ = self.subscriptions.insert(
                id,
                Execution {
                    _cancel: cancel,
                    listener,
                },
            );

            futures.push(Box::pin(future));
        }

        self.subscriptions.retain(|id, _| alive.contains(id));

        futures
    }

    /// Broadcasts an event to the subscriptions currently alive.
    ///
    /// A subscription's [`Recipe::stream`] always receives a stream of events
    /// as input. This stream can be used by some subscription to listen to
    /// shell events.
    ///
    /// This method publishes the given event to all the subscription streams
    /// currently open.
    ///
    /// [`Recipe::stream`]: crate::subscription::Recipe::stream
    pub fn broadcast(&mut self, event: Event) {
        for execution in self.subscriptions.values_mut() {
            match &mut execution.listener {
                Listener::Deaf => {}
                Listener::Stream(listener) => {
                    if let Err(error) = listener.try_send(event.clone()) {
                        log::warn!(
                            "Error sending event to subscription: {error:?}"
                        );
                    }
                }
                Listener::Filter(filter) => filter(event.clone()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::theme::Mode;
    use crate::subscription::{filter_map, into_recipes};

    use futures::StreamExt;

    #[test]
    fn a_filter_is_only_heard_when_it_has_something_to_say() {
        let mut tracker = Tracker::new();
        let (sender, mut told) = mpsc::channel(10);
        let dark = || {
            filter_map("dark", |event| {
                (event == Event::SystemThemeChanged(Mode::Dark)).then_some(1)
            })
            .map(|n| n + 1)
            .filter_map(|n| (n == 2).then_some(n))
            .with("seen")
        };

        let mut running = tracker
            .update(into_recipes(dark()).into_iter(), sender.clone());
        assert_eq!(running.len(), 1);
        assert!(matches!(
            tracker.subscriptions.values().next().unwrap().listener,
            Listener::Filter(_)
        ));
        // The same one is left alone.
        assert!(
            tracker
                .update(into_recipes(dark()).into_iter(), sender.clone())
                .is_empty()
        );

        for mode in [Mode::Light, Mode::Dark, Mode::Light] {
            tracker.broadcast(Event::SystemThemeChanged(mode));
        }
        // Gone with what it had yet to say.
        let mut pending = futures::task::Context::from_waker(
            futures::task::noop_waker_ref(),
        );
        assert!(running[0].as_mut().poll(&mut pending).is_pending());
        assert_eq!(told.try_next().unwrap(), Some(("seen", 2)));
        assert!(told.try_next().is_err(), "once");

        let none: Vec<Box<dyn Recipe<Output = (&str, i32)>>> = Vec::new();
        assert!(tracker.update(none.into_iter(), sender).is_empty());
        assert!(running[0].as_mut().poll(&mut pending).is_ready());
        let _ = told.next();
    }
}
