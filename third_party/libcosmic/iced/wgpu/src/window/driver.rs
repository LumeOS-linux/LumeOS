//! lume: has the driver of the graphics card loaded by the time it is needed.
//!
//! Of what it takes to ask for the card, most is loading its driver: with all
//! of LLVM behind it, some 15 ms. None of that depends on the window, so the
//! instance can be made on a thread of its own while the application starts.
//! The [`Compositor`] then takes that one, or waits for what is left of it.
//!
//! [`Compositor`]: super::Compositor
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use wgpu::Backends;

static AHEAD: Mutex<Ahead> = Mutex::new(Ahead::Off);

enum Ahead {
    Off,
    Allowed,
    Loading(JoinHandle<Option<wgpu::Instance>>),
}

/// Lets [`load_ahead`] do its work, for as long as this is held.
///
/// The libraries of a program are torn down as it ends, and one that is still
/// being loaded by then may crash it. This waits for it once dropped. So it is
/// not for a program that ends by [`std::process::exit`], which drops nothing.
#[must_use]
#[derive(Debug)]
pub struct Allowed(());

/// Allows [`load_ahead`].
pub fn allow() -> Allowed {
    let _ = set(Ahead::Allowed);
    Allowed(())
}

impl Drop for Allowed {
    fn drop(&mut self) {
        let _ = take_instance();
    }
}

/// Starts loading the driver, if it is [`Allowed`] and Vulkan is what the
/// compositor is to try first.
pub fn load_ahead() {
    let mut ahead = AHEAD.lock().unwrap_or_else(PoisonError::into_inner);

    if !matches!(*ahead, Ahead::Allowed)
        || !is_vulkan_next(
            Backends::from_env(),
            std::env::var("ICED_BACKEND").ok().as_deref(),
        )
    {
        return;
    }

    let thread = thread::Builder::new().name("driver".into()).spawn(|| {
        (!has_nvidia_card()).then(|| {
            wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends: Backends::VULKAN,
                flags: if cfg!(feature = "strict-assertions") {
                    wgpu::InstanceFlags::debugging()
                } else {
                    wgpu::InstanceFlags::empty()
                },
                ..Default::default()
            })
        })
    });

    *ahead = thread.map_or(Ahead::Off, Ahead::Loading);
}

/// The instance that [`load_ahead`] makes, once it is there. After this, there
/// is nobody loading a driver, nor will there be.
pub(super) fn take_instance() -> Option<wgpu::Instance> {
    match set(Ahead::Off) {
        Ahead::Loading(thread) => thread.join().ok().flatten(),
        Ahead::Off | Ahead::Allowed => None,
    }
}

fn set(ahead: Ahead) -> Ahead {
    std::mem::replace(
        &mut *AHEAD.lock().unwrap_or_else(PoisonError::into_inner),
        ahead,
    )
}

/// Whether Vulkan is the first the compositor is to try.
fn is_vulkan_next(wgpu: Option<Backends>, iced: Option<&str>) -> bool {
    wgpu.is_none_or(|backends| backends.contains(Backends::VULKAN))
        && iced
            .and_then(|names| names.split(',').find(|name| !name.is_empty()))
            .is_none_or(|name| name == "wgpu")
}

/// The driver of an NVIDIA card may power it on, in a laptop that has it off.
/// Whether to load that one is for the compositor to say, once it knows which
/// card the window is on.
fn has_nvidia_card() -> bool {
    std::fs::read_dir("/sys/bus/pci/devices").is_ok_and(|devices| {
        devices.flatten().any(|device| {
            let is = |file: &str, what: &str| {
                std::fs::read_to_string(device.path().join(file))
                    .is_ok_and(|id| id.starts_with(what))
            };

            is("vendor", "0x10de") && is("class", "0x03")
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_loading() -> bool {
        matches!(*AHEAD.lock().unwrap(), Ahead::Loading(_))
    }

    #[test]
    fn only_vulkan_is_loaded_ahead() {
        assert!(is_vulkan_next(None, None));
        assert!(is_vulkan_next(Some(Backends::VULKAN | Backends::GL), None));
        assert!(is_vulkan_next(None, Some("wgpu,tiny-skia")));
        assert!(is_vulkan_next(None, Some("")));

        assert!(!is_vulkan_next(Some(Backends::GL), None));
        assert!(!is_vulkan_next(None, Some("tiny-skia")));
        assert!(!is_vulkan_next(None, Some("tiny-skia,wgpu")));
    }

    #[test]
    fn nothing_is_loaded_with_nobody_to_wait_for_it() {
        load_ahead();
        assert!(!is_loading(), "it was not allowed");

        // The compositor takes it, and only once.
        let allowed = allow();
        load_ahead();
        assert!(is_loading());
        let _ = take_instance();
        assert!(!is_loading());
        assert!(take_instance().is_none());
        load_ahead();
        assert!(!is_loading(), "there is a compositor by now");
        drop(allowed);

        // The program ends before it has one.
        let allowed = allow();
        load_ahead();
        assert!(is_loading());
        drop(allowed);
        assert!(!is_loading());
        load_ahead();
        assert!(!is_loading(), "nobody would wait for it");
    }
}
