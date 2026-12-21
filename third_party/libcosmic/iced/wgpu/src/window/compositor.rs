//! Connect a window with a renderer.
use wgpu::Backends;

use crate::core::{Color, Size};
use crate::graphics::color;
use crate::graphics::compositor;
use crate::graphics::error;
use crate::graphics::{self, Shell, Viewport};
use crate::settings::{self, Settings};
use crate::{Engine, Renderer};

#[cfg(wayland_platform)]
use super::wayland::get_wayland_device_ids;
#[cfg(wayland_platform)]
use super::x11::get_x11_device_ids;

/// A window graphics backend for iced powered by `wgpu`.
pub struct Compositor {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    format: wgpu::TextureFormat,
    alpha_mode: wgpu::CompositeAlphaMode,
    engine: Engine,
    settings: Settings,
}

/// A compositor error.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    /// The surface creation failed.
    #[error("the surface creation failed: {0}")]
    SurfaceCreationFailed(#[from] wgpu::CreateSurfaceError),
    /// The surface is not compatible.
    #[error("the surface is not compatible")]
    IncompatibleSurface,
    /// No adapter was found for the options requested.
    #[error("no adapter was found for the options requested: {0:?}")]
    NoAdapterFound(String),
    /// No device request succeeded.
    #[error("no device request succeeded: {0:?}")]
    RequestDeviceFailed(Vec<(wgpu::Limits, wgpu::RequestDeviceError)>),
}

impl From<Error> for graphics::Error {
    fn from(error: Error) -> Self {
        Self::GraphicsAdapterNotFound {
            backend: "wgpu",
            reason: error::Reason::RequestFailed(error.to_string()),
        }
    }
}

impl Compositor {
    /// Requests a new [`Compositor`] with the given [`Settings`].
    ///
    /// Returns `None` if no compatible graphics adapter could be found.
    pub async fn request<W: compositor::Window + Clone>(
        mut settings: Settings,
        compatible_window: Option<W>,
        shell: Shell,
    ) -> Result<Self, Error> {
        #[cfg(wayland_platform)]
        let ids = compatible_window.as_ref().and_then(|window| {
            get_wayland_device_ids(window)
                .or_else(|| get_x11_device_ids(window))
        });

        // lume: made while the application was starting. With it, there is no
        // driver left to load; without it, nobody else is loading one, so the
        // environment can be changed.
        #[cfg(target_os = "linux")]
        let ahead = super::driver::take_instance()
            .filter(|_| settings.backends.contains(Backends::VULKAN));
        #[cfg(not(target_os = "linux"))]
        let ahead = None;

        // HACK:
        //  1. If we specifically didn't select an nvidia gpu
        //  2. and the user didn't specifically request an nvidia gpu
        //  3. and the user didn't set an adapter name,
        //  4. and the user didn't request the high power pref
        // => don't load the nvidia icd, as it might power on the gpu in hybrid setups causing severe delays
        #[cfg(wayland_platform)]
        if ahead.is_none()
            && !matches!(ids, Some((0x10de, _)))
            && std::env::var_os("__NV_PRIME_RENDER_OFFLOAD")
                .is_none_or(|var| var == "0")
            && std::env::var_os("WGPU_ADAPTER_NAME").is_none()
            && std::env::var("WGPU_POWER_PREF").as_deref() != Ok("high")
        {
            unsafe {
                std::env::set_var("VK_LOADER_DRIVERS_DISABLE", "nvidia*");
            }
        }

        // XXX: try getting non-gl adapter first
        // Otherwise it will panic when it drops the available adapters!
        let non_gl_backends = settings.backends.difference(Backends::GL);
        // only load the instance after setting environment variables, this initializes the vulkan loader
        let mut instance = if let Some(ahead) = ahead {
            ahead
        } else {
            let instance = wgpu::util::new_instance_with_webgpu_detection(
                &wgpu::InstanceDescriptor {
                    backends: non_gl_backends,
                    flags: if cfg!(feature = "strict-assertions") {
                        wgpu::InstanceFlags::debugging()
                    } else {
                        wgpu::InstanceFlags::empty()
                    },
                    ..Default::default()
                },
            )
            .await;

            unsafe {
                std::env::remove_var("VK_LOADER_DRIVERS_DISABLE");
            }

            instance
        };

        log::info!("{settings:#?}");

        // #[cfg(not(target_arch = "wasm32"))]
        // if log::max_level() >= log::LevelFilter::Info {
        //     let available_adapters: Vec<_> = instance
        //         .enumerate_adapters(settings.backends)
        //         .await
        //         .iter()
        //         .map(wgpu::Adapter::get_info)
        //         .collect();
        //     log::info!("Available adapters: {available_adapters:#?}");
        // }

        #[allow(unsafe_code)]
        let mut compatible_surface = compatible_window
            .clone()
            .and_then(|window| instance.create_surface(window).ok());

        let mut adapter_options = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::from_env()
                .unwrap_or(wgpu::PowerPreference::HighPerformance),
            compatible_surface: compatible_surface.as_ref(),
            force_fallback_adapter: false,
        };
        let mut adapter = None;
        #[cfg_attr(not(unix), allow(dead_code))]
        if std::env::var_os("WGPU_ADAPTER_NAME").is_none() {
            #[cfg(wayland_platform)]
            if let Some((vendor_id, device_id)) = ids {
                adapter = instance
                    .enumerate_adapters(settings.backends)
                    .await
                    .into_iter()
                    .filter(|adapter| {
                        let info = adapter.get_info();
                        info.device == device_id as u32
                            && info.vendor == vendor_id as u32
                    })
                    .find(|adapter| {
                        if let Some(surface) = compatible_surface.as_ref() {
                            adapter.is_surface_supported(surface)
                        } else {
                            true
                        }
                    });
            }
        } else if let Ok(name) = std::env::var("WGPU_ADAPTER_NAME") {
            adapter = instance
                .enumerate_adapters(settings.backends)
                .await
                .into_iter()
                .filter(|adapter| {
                    let info = adapter.get_info();
                    info.name == name
                })
                .find(|adapter| {
                    if let Some(surface) = compatible_surface.as_ref() {
                        adapter.is_surface_supported(surface)
                    } else {
                        true
                    }
                });
        } else {
            adapter = instance.request_adapter(&adapter_options).await.ok();
        }

        let adapter = match adapter {
            Some(adapter) => adapter,
            None => {
                // fall back to allowing GL backend if enabled
                instance = wgpu::util::new_instance_with_webgpu_detection(
                    &wgpu::InstanceDescriptor {
                        backends: settings.backends,
                        flags: if cfg!(feature = "strict-assertions") {
                            wgpu::InstanceFlags::debugging()
                        } else {
                            wgpu::InstanceFlags::empty()
                        },
                        ..Default::default()
                    },
                )
                .await;
                compatible_surface = compatible_window
                    .and_then(|window| instance.create_surface(window).ok());
                adapter_options = wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::from_env()
                        .unwrap_or(wgpu::PowerPreference::HighPerformance),
                    compatible_surface: compatible_surface.as_ref(),
                    force_fallback_adapter: false,
                };
                instance.request_adapter(&adapter_options).await.map_err(
                    |_| Error::NoAdapterFound(format!("{:?}", adapter_options)),
                )?
            }
        };
        log::info!("Selected: {:#?}", adapter.get_info());

        let (format, alpha_mode, present_mode) = compatible_surface
            .as_ref()
            .and_then(|surface: &wgpu::Surface<'_>| {
                let capabilities = surface.get_capabilities(&adapter);

                let formats = capabilities.formats.iter().copied();

                log::info!("Available formats: {formats:#?}");

                const BLACKLIST: &[wgpu::TextureFormat] = &[
                    wgpu::TextureFormat::Rgb10a2Unorm,
                    wgpu::TextureFormat::Rgb10a2Uint,
                ];

                let mut formats = formats.filter(|format| {
                    format.required_features() == wgpu::Features::empty()
                        && !BLACKLIST.contains(format)
                });

                let format = if color::GAMMA_CORRECTION {
                    formats.find(wgpu::TextureFormat::is_srgb)
                } else {
                    formats.find(|format| !wgpu::TextureFormat::is_srgb(format))
                };

                let format = format.or_else(|| {
                    log::warn!("No format found!");

                    capabilities.formats.first().copied()
                });

                let alpha_modes = capabilities.alpha_modes;

                log::info!("Available alpha modes: {alpha_modes:#?}");

                let preferred_alpha = if alpha_modes
                    .contains(&wgpu::CompositeAlphaMode::PostMultiplied)
                {
                    wgpu::CompositeAlphaMode::PostMultiplied
                } else if alpha_modes
                    .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
                {
                    wgpu::CompositeAlphaMode::PreMultiplied
                } else {
                    wgpu::CompositeAlphaMode::Auto
                };

                let present_mode = supported_present_mode(
                    settings.present_mode,
                    &capabilities.present_modes,
                );

                Some((format?, preferred_alpha, present_mode))
            })
            .ok_or(Error::IncompatibleSurface)?;

        log::info!(
            "Selected format: {format:?} with alpha mode: {alpha_mode:?}"
        );

        // lume: settled here, and not each time a surface is configured: asking
        // what it can do is a round trip to the display server.
        if present_mode != settings.present_mode {
            log::warn!(
                "No {:?} present mode here, {present_mode:?} it is",
                settings.present_mode
            );
            settings.present_mode = present_mode;
        }

        #[cfg(target_arch = "wasm32")]
        let limits = [wgpu::Limits::downlevel_webgl2_defaults()
            .using_resolution(adapter.limits())];

        #[cfg(not(target_arch = "wasm32"))]
        let limits = [
            wgpu::Limits::default().using_resolution(adapter.limits()),
            wgpu::Limits::downlevel_defaults()
                .using_resolution(adapter.limits()),
        ];

        let limits = limits.into_iter().map(|limits| wgpu::Limits {
            max_bind_groups: 2,
            max_non_sampler_bindings: 2048,
            ..limits
        });

        // Request SHADER_F16 only if the adapter supports it (e.g., not available in WebGL2)
        let required_features =
            if adapter.features().contains(wgpu::Features::SHADER_F16) {
                wgpu::Features::SHADER_F16
            } else {
                wgpu::Features::empty()
            };

        let mut errors = Vec::new();

        for required_limits in limits {
            let result = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some(
                        "iced_wgpu::window::compositor device descriptor",
                    ),
                    required_features,
                    required_limits: required_limits.clone(),
                    memory_hints: crate::device_memory_hints(),
                    trace: wgpu::Trace::Off,
                    experimental_features: wgpu::ExperimentalFeatures::disabled(
                    ),
                })
                .await;

            match result {
                Ok((device, queue)) => {
                    let engine = Engine::new(
                        &adapter,
                        device,
                        queue,
                        format,
                        settings.antialiasing,
                        shell,
                    );

                    return Ok(Compositor {
                        instance,
                        adapter,
                        format,
                        alpha_mode,
                        engine,
                        settings,
                    });
                }
                Err(error) => {
                    errors.push((required_limits, error));
                }
            }
        }

        Err(Error::RequestDeviceFailed(errors))
    }
}

/// lume: the present mode to ask for, given the ones a surface has.
///
/// To configure a surface with one it does not have is fatal, and what it has
/// depends on the backend: `Mailbox`, there in Vulkan, is not in GL. `Fifo` is
/// the one they all have.
fn supported_present_mode(
    wanted: wgpu::PresentMode,
    available: &[wgpu::PresentMode],
) -> wgpu::PresentMode {
    use wgpu::PresentMode::{AutoNoVsync, AutoVsync, Fifo};

    // `wgpu` settles the automatic ones by itself.
    if matches!(wanted, AutoVsync | AutoNoVsync) || available.contains(&wanted)
    {
        wanted
    } else {
        Fifo
    }
}

/// Creates a [`Compositor`] with the given [`Settings`] and window.
pub async fn new<W: compositor::Window + Clone>(
    settings: Settings,
    compatible_window: W,
    shell: Shell,
) -> Result<Compositor, Error> {
    Compositor::request(settings, Some(compatible_window), shell).await
}

fn waits_for_gpu() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var("LUME_FRAME_LOG_GPU").is_ok_and(|v| v == "1")
    });
    *ON
}

/// Presents the given primitives with the given [`Compositor`].
pub fn present(
    renderer: &mut Renderer,
    surface: &mut wgpu::Surface<'static>,
    viewport: &Viewport,
    background_color: Color,
    on_pre_present: impl FnOnce(),
) -> Result<(), compositor::SurfaceError> {
    let asked = crate::prof::on().then(std::time::Instant::now);
    match surface.get_current_texture() {
        Ok(frame) => {
            let acquire = asked.map_or(0.0, |a| crate::prof::ms(a, std::time::Instant::now()));
            // configure_surface clamps to this limit
            let max_extent =
                renderer.engine.device.limits().max_texture_dimension_2d;
            let viewport = &Viewport::with_physical_size(
                Size::new(
                    viewport.physical_width().min(max_extent),
                    viewport.physical_height().min(max_extent),
                ),
                viewport.scale_factor(),
            );

            if frame.texture.width() != viewport.physical_width()
                || frame.texture.height() != viewport.physical_height()
            {
                return Err(compositor::SurfaceError::Outdated);
            }

            let suboptimal = frame.suboptimal;

            let view = &frame
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default());

            let submission = renderer.present(
                Some(background_color),
                frame.texture.format(),
                view,
                viewport,
            );

            // lume: to measure, `LUME_FRAME_LOG_GPU=1` waits for the GPU
            // before presenting, so that the frame log tells what the GPU
            // spent on it too. It costs the overlap of the CPU and the GPU.
            if waits_for_gpu() {
                let _ = renderer.engine.device.poll(wgpu::PollType::Wait {
                    submission_index: Some(submission),
                    timeout: None,
                });
            }

            // Present the frame
            on_pre_present();
            let presenting = crate::prof::on().then(std::time::Instant::now);
            frame.present();
            if let Some(p) = presenting {
                renderer.prof_presented(
                    acquire,
                    crate::prof::ms(p, std::time::Instant::now()),
                    (viewport.physical_width(), viewport.physical_height()),
                );
            }

            if suboptimal {
                return Err(compositor::SurfaceError::Outdated);
            }

            Ok(())
        }
        Err(error) => match error {
            wgpu::SurfaceError::Timeout => {
                Err(compositor::SurfaceError::Timeout)
            }
            wgpu::SurfaceError::Outdated => {
                Err(compositor::SurfaceError::Outdated)
            }
            wgpu::SurfaceError::Lost => Err(compositor::SurfaceError::Lost),
            wgpu::SurfaceError::OutOfMemory => {
                Err(compositor::SurfaceError::OutOfMemory)
            }
            wgpu::SurfaceError::Other => Err(compositor::SurfaceError::Other),
        },
    }
}

impl graphics::Compositor for Compositor {
    type Renderer = Renderer;
    type Surface = wgpu::Surface<'static>;

    async fn with_backend(
        settings: graphics::Settings,
        _display: impl compositor::Display,
        compatible_window: impl compositor::Window + Clone,
        shell: Shell,
        backend: Option<&str>,
    ) -> Result<Self, graphics::Error> {
        match backend {
            None | Some("wgpu") => {
                let mut settings = Settings::from(settings);

                if let Some(backends) = wgpu::Backends::from_env() {
                    settings.backends = backends;
                }

                if let Some(present_mode) = settings::present_mode_from_env() {
                    settings.present_mode = present_mode;
                }

                Ok(new(settings, compatible_window, shell).await?)
            }
            Some(backend) => Err(graphics::Error::GraphicsAdapterNotFound {
                backend: "wgpu",
                reason: error::Reason::DidNotMatch {
                    preferred_backend: backend.to_owned(),
                },
            }),
        }
    }

    fn create_renderer(&self) -> Self::Renderer {
        Renderer::new(
            self.engine.clone(),
            self.settings.default_font,
            self.settings.default_text_size,
        )
    }

    fn create_surface<W: compositor::Window>(
        &mut self,
        window: W,
        width: u32,
        height: u32,
    ) -> Self::Surface {
        let mut surface = self
            .instance
            .create_surface(window)
            .expect("Create surface");

        if width > 0 && height > 0 {
            self.configure_surface(&mut surface, width, height);
        }

        surface
    }

    fn configure_surface(
        &mut self,
        surface: &mut Self::Surface,
        width: u32,
        height: u32,
    ) {
        // windows past the GPU texture limit render clipped instead of panicking
        let max_extent = self.engine.device.limits().max_texture_dimension_2d;
        surface.configure(
            &self.engine.device,
            &wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: self.format,
                present_mode: self.settings.present_mode,
                width: width.min(max_extent),
                height: height.min(max_extent),
                alpha_mode: self.alpha_mode,
                view_formats: vec![],
                desired_maximum_frame_latency: 1,
            },
        );
    }

    fn max_surface_dimension(&self) -> Option<u32> {
        Some(self.engine.device.limits().max_texture_dimension_2d)
    }

    fn information(&self) -> compositor::Information {
        let information = self.adapter.get_info();

        compositor::Information {
            adapter: information.name,
            backend: format!("{:?}", information.backend),
        }
    }

    fn is_damaged(
        &mut self,
        renderer: &mut Self::Renderer,
        viewport: &Viewport,
        background_color: Color,
    ) -> bool {
        renderer.is_damaged(background_color, viewport)
    }

    fn is_provisional(&self, renderer: &Self::Renderer) -> bool {
        renderer.is_provisional()
    }

    fn present(
        &mut self,
        renderer: &mut Self::Renderer,
        surface: &mut Self::Surface,
        viewport: &Viewport,
        background_color: Color,
        on_pre_present: impl FnOnce(),
    ) -> Result<(), compositor::SurfaceError> {
        let result = present(
            renderer,
            surface,
            viewport,
            background_color,
            on_pre_present,
        );

        renderer.set_shown(result.is_ok());

        result
    }

    fn screenshot(
        &mut self,
        renderer: &mut Self::Renderer,
        viewport: &Viewport,
        background_color: Color,
    ) -> Vec<u8> {
        renderer.screenshot(viewport, background_color)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_present_mode_the_surface_has_is_asked_for() {
        use wgpu::PresentMode::*;

        let vulkan = [Immediate, Mailbox, Fifo, FifoRelaxed];
        let gl = [Fifo];

        for wanted in vulkan {
            assert_eq!(supported_present_mode(wanted, &vulkan), wanted);
            assert_eq!(supported_present_mode(wanted, &gl), Fifo);
        }

        for wanted in [AutoVsync, AutoNoVsync] {
            assert_eq!(supported_present_mode(wanted, &vulkan), wanted);
            assert_eq!(supported_present_mode(wanted, &gl), wanted);
        }
    }

    #[test]
    fn large_allocations_cannot_pin_general_blocks() {
        const EIGHT_MIB: u64 = 8 * 1024 * 1024;

        let hints = crate::device_memory_hints();
        match &hints {
            wgpu::MemoryHints::Manual {
                suballocated_device_memory_block_size,
            } => {
                assert!(
                    suballocated_device_memory_block_size.start >= EIGHT_MIB
                        && suballocated_device_memory_block_size.end
                            <= EIGHT_MIB,
                    "suballocated device block size must stay at 8 MiB so \
                     startup avoids extra splits while 48 MiB and 14.1 MiB \
                     captures both get dedicated blocks: {:?}",
                    suballocated_device_memory_block_size
                );
            }
            other => panic!(
                "expected MemoryHints::Manual capped at 8 MiB, got {other:?}"
            ),
        }

        // If a Vulkan adapter with allocator reports is present, verify end-to-end
        // that dropping 48 MiB + 14.1 MiB textures returns reserved memory even
        // when a tiny persistent texture is allocated right after them.
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            flags: wgpu::InstanceFlags::empty(),
            ..Default::default()
        });
        let adapter = futures::executor::block_on(instance.request_adapter(
            &wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: false,
                compatible_surface: None,
            },
        ))
        .ok()
        .or_else(|| {
            futures::executor::block_on(instance.request_adapter(
                &wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    force_fallback_adapter: true,
                    compatible_surface: None,
                },
            ))
            .ok()
        });
        let Some(adapter) = adapter else {
            return;
        };
        let Ok((device, _queue)) = futures::executor::block_on(
            adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("memory_hints_test"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                memory_hints: hints,
                trace: wgpu::Trace::Off,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
            }),
        ) else {
            return;
        };
        let Some(_) = device.generate_allocator_report() else {
            return;
        };

        let mk_tex = |label: &'static str, w: u32, h: u32, layers: u32| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: layers,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };

        // Warm up general blocks like a running lume-bar.
        let _warm = (
            mk_tex("warm_1", 1024, 1024, 1),
            mk_tex("warm_2", 1024, 1024, 1),
            mk_tex("warm_3", 1024, 1024, 1),
        );
        let base_report = device.generate_allocator_report().unwrap();

        let cap4k = mk_tex("capture_4k_atlas", 2048, 2048, 3);
        let cap2 = mk_tex("capture_fhd_atlas", 1920, 1920, 1);
        let _tiny = mk_tex("trailing_small_icon", 64, 64, 1);
        let during_report = device.generate_allocator_report().unwrap();

        drop((cap4k, cap2));
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        let after_report = device.generate_allocator_report().unwrap();
        assert!(
            after_report.total_reserved_bytes
                <= base_report.total_reserved_bytes + EIGHT_MIB,
            "reserved VRAM did not return after dropping capture textures: \
             base={} during={} after={}",
            base_report.total_reserved_bytes,
            during_report.total_reserved_bytes,
            after_report.total_reserved_bytes,
        );
    }
}
