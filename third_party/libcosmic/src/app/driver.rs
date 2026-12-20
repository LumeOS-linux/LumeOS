//! lume: has the driver of the graphics card loaded by the time it is needed.
//!
//! Of what it takes to ask for the card, most is loading its driver: with all
//! of LLVM behind it, some 15 ms. None of that depends on the window, so it is
//! done on a thread of its own while the application starts.

use iced_wgpu::wgpu::{self, Backends};

/// Starts loading the driver.
///
/// The compositor still makes an instance of its own, the way it always did: it
/// is what picks the card, and what falls back to GL. It only finds the driver
/// there already, or waits for what is left of it.
pub(super) fn load_ahead() {
    if !is_vulkan_next(
        Backends::from_env(),
        std::env::var("ICED_BACKEND").ok().as_deref(),
    ) {
        return;
    }

    let _ = std::thread::Builder::new()
        .name("driver".into())
        .spawn(|| {
            if has_nvidia_card() {
                return;
            }

            let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends: Backends::VULKAN,
                flags: wgpu::InstanceFlags::empty(),
                ..Default::default()
            });

            // Along with the last instance, the driver would go.
            std::mem::forget(instance);
        });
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
}
