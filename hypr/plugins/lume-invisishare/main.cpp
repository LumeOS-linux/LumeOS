// lume-invisishare: true invisibility for `no_screen_share` windows and layer
// surfaces during Wayland/PipeWire screenshare & screencopy on Hyprland 0.57.2.
//
// Inspired by Pras2005/hypr-invisishare (MIT), rebuilt natively for Hyprland
// 0.57.2's Render::CRenderContext / Render::CMonitorScene / Screenshare::
// CScreenshareFrame architecture.
//
// How Hyprland 0.57.2 handles `no_screen_share`:
//  - `Render::IHyprRenderer::{renderWindow,renderLayer,renderFadeouts}` ALREADY
//    skip `no_screen_share` surfaces completely (including blur, shadows,
//    borders, decorations, and popups) whenever `ctx.shouldRenderContent(true)`
//    returns false — i.e., when `ctx.m_renderingCapture == true`.
//  - `SHARE_WORKSPACE` already renders via that clean path.
//  - `SHARE_MONITOR` and `SHARE_REGION`, however, take a fast path inside
//    `Screenshare::CScreenshareFrame::renderMonitor`: they blit the monitor's
//    already-composited `getMirrorTexture()` (which contains all surfaces shown
//    on the physical display) and paint opaque `Colors::BLACK` rectangles over
//    every `no_screen_share` window and layer.
//
// How lume-invisishare fixes `SHARE_MONITOR` & `SHARE_REGION`:
//  - If no `no_screen_share` window, layer surface, or active fadeout is
//    visible on the captured monitor, Hyprland's zero-overhead mirror fast path
//    runs untouched.
//  - Otherwise, before `CScreenshareFrame::copy()` (DMABUF/SHM) or
//    `CScreenshareFrame::storeTempFB()` starts its capture render pass, we
//    render `Render::CMonitorScene{monitor}` into a per-monitor offscreen
//    framebuffer using an isolated `Render::CSceneResources` (so the monitor's
//    own blur/mirror/damage state is strictly read-only) with
//    `ctx.m_renderingCapture = true` and `ctx.m_blockSurfaceFeedback = true`.
//  - Inside `CScreenshareFrame::renderMonitor()`, `getMirrorTexture()` returns
//    that clean texture and the black censor `CRectPassElement` draws are
//    suppressed — preserving Hyprland's exact `SHARE_MONITOR` / `SHARE_REGION`
//    cropping, monitor transforms, HiDPI scaling, HDR/color management, and
//    software cursor overlay.
//  - Fail-closed: if clean rendering cannot run (e.g. mirror monitor, allocation
//    failure, or missing hook symbol), Hyprland's native black-box redaction
//    remains active so protected content is never leaked.

#include <cstddef>
#include <cstdint>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <unordered_map>
#include <vector>

#include <drm_fourcc.h>

#include <hyprutils/math/Box.hpp>
#include <hyprutils/math/Region.hpp>
#include <hyprutils/math/Vector2D.hpp>
#include <hyprutils/utils/ScopeGuard.hpp>

#include <hyprland/src/Compositor.hpp>
#include <hyprland/src/config/values/types/BoolValue.hpp>
#include <hyprland/src/desktop/rule/layerRule/LayerRuleApplicator.hpp>
#include <hyprland/src/desktop/rule/windowRule/WindowRuleApplicator.hpp>
#include <hyprland/src/desktop/state/Fadeout.hpp>
#include <hyprland/src/desktop/state/FadingOutState.hpp>
#include <hyprland/src/desktop/state/LayerState.hpp>
#include <hyprland/src/desktop/state/WindowState.hpp>
#include <hyprland/src/desktop/view/LayerSurface.hpp>
#include <hyprland/src/desktop/view/window/Window.hpp>
#include <hyprland/src/event/EventBus.hpp>
#include <hyprland/src/helpers/memory/Memory.hpp>
#include <hyprland/src/helpers/time/Time.hpp>
#include <hyprland/src/managers/eventLoop/EventLoopTimer.hpp>
#include <hyprland/src/output/Monitor.hpp>
#include <hyprland/src/output/MonitorResources.hpp>
#include <hyprland/src/plugins/PluginAPI.hpp>
#include <hyprland/src/protocols/types/Buffer.hpp>
#include <hyprland/src/render/Context.hpp>
#include <hyprland/src/render/Framebuffer.hpp>
#include <hyprland/src/render/Renderer.hpp>
#include <hyprland/src/render/SceneResources.hpp>
#include <hyprland/src/render/Texture.hpp>
#include <hyprland/src/render/pass/RectPassElement.hpp>
#include <hyprland/src/render/scene/MonitorScene.hpp>

// ScreenshareManager.hpp keeps `m_session`, `m_type`, `m_tempFB`, `m_buffer`,
// and `m_copyInFlight` private with no public getters. All its dependencies are
// already included above so restricting the macro strictly to this single header
// cannot affect any standard library or other Hyprland header. Under the
// Itanium C++ ABI, access specifiers do not affect layout or name mangling; we
// also verify key member offsets against the Hyprland 0.57.2 binary below.
#define private public
#include <hyprland/src/managers/screenshare/ScreenshareManager.hpp>
#undef private

#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Winvalid-offsetof"
static_assert(offsetof(Screenshare::CScreenshareFrame, m_session) == 0x10,
              "CScreenshareFrame::m_session ABI offset mismatch");
static_assert(offsetof(Screenshare::CScreenshareSession, m_type) == 0x71,
              "CScreenshareSession::m_type ABI offset mismatch");
static_assert(offsetof(Screenshare::CScreenshareSession, m_tempFB) == 0x120,
              "CScreenshareSession::m_tempFB ABI offset mismatch");
#pragma GCC diagnostic pop

inline HANDLE PHANDLE = nullptr;

namespace {

    // Standard C++ accessor for protected non-virtual IHyprRenderer::beginRender.
    struct CRendererAccessor : Render::IHyprRenderer {
        static constexpr auto beginRenderPtr() {
            return &CRendererAccessor::beginRender;
        }
    };

    struct SMonitorCleanTarget {
        SP<Render::IFramebuffer>    fb;
        SP<Render::CSceneResources> sceneResources;
        Vector2D                    size   = {0, 0};
        DRMFormat                   format = DRM_FORMAT_INVALID;
    };

    struct SPluginState {
        SP<Config::Values::CBoolValue> enabled;

        CFunctionHook*                 copyHook             = nullptr;
        CFunctionHook*                 storeTempFBHook      = nullptr;
        CFunctionHook*                 renderMonitorHook    = nullptr;
        CFunctionHook*                 getMirrorTextureHook = nullptr;
        CFunctionHook*                 drawRectHook         = nullptr;

        bool                           hooksActive          = false;

        // Per-monitor reusable clean capture framebuffers and isolated blur resources.
        std::unordered_map<const Monitor::CMonitor*, SMonitorCleanTarget> monitorTargets;

        // Transient per-frame capture state (always restored by RAII guards).
        bool                        renderingCleanScene = false;
        bool                        inCleanRenderMonitor = false;
        SP<Render::ITexture>        activeCleanTexture;
        Monitor::CMonitorResources* activeCleanResources = nullptr;

        std::vector<CHyprSignalListener> listeners;
    };

    UP<SPluginState> g_state;

    void notifyError(const std::string& msg) {
        HyprlandAPI::addNotificationV2(PHANDLE, {
            {"text", "[lume-invisishare] " + msg},
            {"time", uint64_t{7000}},
            {"color", CHyprColor(0.95F, 0.25F, 0.25F, 1.0F)},
            {"icon", ICON_ERROR},
        });
    }

    bool isEnabled() {
        return g_state && g_state->hooksActive && g_state->enabled && g_state->enabled->value();
    }

    bool monitorHasNoScreenShare(const PHLMONITOR& monitor) {
        if (!monitor || !g_pHyprRenderer)
            return false;

        if (const auto& layerState = Desktop::layerState()) {
            for (const auto& ls : layerState->layers()) {
                if (!ls || !ls->mapped() || !ls->m_ruleApplicator)
                    continue;
                if (!ls->m_ruleApplicator->noScreenShare().valueOrDefault())
                    continue;
                if (ls->m_monitor.get() == monitor.get())
                    return true;
            }
        }

        if (const auto& windowState = Desktop::windowState()) {
            for (const auto& w : windowState->windows()) {
                if (!w || !w->mapped() || w->isHidden() || !w->m_ruleApplicator)
                    continue;
                if (!w->m_ruleApplicator->noScreenShare().valueOrDefault())
                    continue;
                if (g_pHyprRenderer->shouldRenderWindow(w, monitor))
                    return true;
            }
        }

        if (const auto& fadeState = Desktop::fadingOutState()) {
            for (const auto& f : fadeState->fadeouts()) {
                if (!f || f->done())
                    continue;
                if (!f->source().noScreenShare)
                    continue;
                if (f->monitor().get() == monitor.get())
                    return true;
            }
        }

        return false;
    }

    SP<Render::ITexture> renderCleanMonitorTexture(const PHLMONITOR& monitor) {
        if (!g_state || !g_pHyprRenderer || !monitor)
            return nullptr;

        if (monitor->isMirror())
            return nullptr;

        if (g_state->renderingCleanScene || g_pHyprRenderer->context().active())
            return nullptr;

        const auto resourcesRef = monitor->resources();
        if (resourcesRef.expired())
            return nullptr;
        auto* resources = resourcesRef.get();
        if (!resources)
            return nullptr;

        // Match the monitor's mirror framebuffer size, format, and color space so
        // CScreenshareFrame::renderMonitor can blit our texture identically.
        Vector2D                            targetSize   = monitor->m_pixelSize;
        DRMFormat                           targetFormat = monitor->m_enabled10bit ? DRM_FORMAT_XRGB2101010 : DRM_FORMAT_XRGB8888;
        NColorManagement::PImageDescription targetDesc   = monitor->m_imageDescription;

        if (resources->hasMirrorFB()) {
            if (const auto mirrorFB = resources->mirrorFB(); mirrorFB && mirrorFB->isAllocated()) {
                if (mirrorFB->m_size.x > 0 && mirrorFB->m_size.y > 0)
                    targetSize = mirrorFB->m_size;
                if (mirrorFB->m_drmFormat != DRM_FORMAT_INVALID)
                    targetFormat = mirrorFB->m_drmFormat;
                if (const auto desc = mirrorFB->imageDescription(); !desc.expired())
                    targetDesc = desc;
            }
        }

        const int w = static_cast<int>(targetSize.x);
        const int h = static_cast<int>(targetSize.y);
        if (w <= 0 || h <= 0)
            return nullptr;

        auto& target = g_state->monitorTargets[monitor.get()];
        if (!target.fb)
            target.fb = g_pHyprRenderer->createFB("lume-invisishare-clean");
        if (!target.fb)
            return nullptr;

        const bool needsAlloc = !target.fb->isAllocated() || target.size != targetSize || target.format != targetFormat;
        if (needsAlloc) {
            if (!target.fb->alloc(w, h, targetFormat)) {
                target.size   = {0, 0};
                target.format = DRM_FORMAT_INVALID;
                return nullptr;
            }
            target.size   = targetSize;
            target.format = targetFormat;
        }

        if (!targetDesc.expired())
            target.fb->setImageDescription(targetDesc);

        if (!target.sceneResources) {
            auto blurFB = g_pHyprRenderer->createFB("lume-invisishare-blur");
            if (!blurFB)
                return nullptr;
            target.sceneResources = makeShared<Render::CSceneResources>(std::move(blurFB));
        }

        Render::SRenderOptions options;
        options.sceneResources = target.sceneResources;

        CRegion damage{0.0, 0.0, monitor->m_transformedSize.x, monitor->m_transformedSize.y};

        g_state->renderingCleanScene = true;
        Hyprutils::Utils::CScopeGuard renderGuard([&] {
            if (g_state)
                g_state->renderingCleanScene = false;
        });

        const bool began = (g_pHyprRenderer.get()->*CRendererAccessor::beginRenderPtr())(
            monitor,
            damage,
            Render::RENDER_MODE_FULL_FAKE,
            nullptr,
            target.fb,
            /*simple=*/false,
            options,
            nullptr);

        if (!began)
            return nullptr;

        auto& ctx                  = g_pHyprRenderer->context();
        ctx.m_renderingCapture     = true;
        ctx.m_blockSurfaceFeedback = true;

        g_pHyprRenderer->startRenderPass(ctx);
        Render::CMonitorScene scene{monitor};
        scene.draw(ctx, Time::steadyNow());
        g_pHyprRenderer->endRender();

        auto tex = target.fb->getTexture();
        if (!tex)
            return nullptr;

        if (!targetDesc.expired() && tex->m_imageDescription.expired())
            tex->m_imageDescription = targetDesc;

        return tex;
    }

    struct SCleanCaptureScope {
        SP<Render::ITexture>        prevTexture;
        Monitor::CMonitorResources* prevResources = nullptr;
        bool                        active        = false;

        SCleanCaptureScope(Screenshare::CScreenshareFrame* frame, bool allowWhenTempFBAllocated) {
            if (!frame || !isEnabled() || !g_pHyprRenderer)
                return;
            if (g_state->renderingCleanScene || g_pHyprRenderer->context().active())
                return;

            if (frame->m_session.expired())
                return;
            auto* session = frame->m_session.get();
            if (!session)
                return;

            if (session->m_type != Screenshare::SHARE_MONITOR && session->m_type != Screenshare::SHARE_REGION)
                return;

            if (!allowWhenTempFBAllocated && session->m_tempFB && session->m_tempFB->isAllocated())
                return;

            const auto monitor = session->monitor();
            if (!monitor || !monitorHasNoScreenShare(monitor))
                return;

            const auto resourcesRef = monitor->resources();
            if (resourcesRef.expired())
                return;
            auto* resources = resourcesRef.get();
            if (!resources)
                return;

            auto cleanTex = renderCleanMonitorTexture(monitor);
            if (!cleanTex)
                return;

            prevTexture                   = std::move(g_state->activeCleanTexture);
            prevResources                 = g_state->activeCleanResources;
            g_state->activeCleanTexture   = std::move(cleanTex);
            g_state->activeCleanResources = resources;
            active                        = true;
        }

        ~SCleanCaptureScope() {
            if (!active || !g_state)
                return;
            g_state->activeCleanTexture   = std::move(prevTexture);
            g_state->activeCleanResources = prevResources;
        }

        SCleanCaptureScope(const SCleanCaptureScope&)            = delete;
        SCleanCaptureScope& operator=(const SCleanCaptureScope&) = delete;
    };

    void hkFrameCopy(Screenshare::CScreenshareFrame* self) {
        using Fn = void (*)(Screenshare::CScreenshareFrame*);
        auto orig = reinterpret_cast<Fn>(g_state->copyHook->m_original);

        if (!self || self->done() || self->m_copyInFlight || !self->m_buffer) {
            orig(self);
            return;
        }

        SCleanCaptureScope scope(self, /*allowWhenTempFBAllocated=*/false);
        orig(self);
    }

    void hkFrameStoreTempFB(Screenshare::CScreenshareFrame* self) {
        using Fn = void (*)(Screenshare::CScreenshareFrame*);
        auto orig = reinterpret_cast<Fn>(g_state->storeTempFBHook->m_original);

        SCleanCaptureScope scope(self, /*allowWhenTempFBAllocated=*/true);
        orig(self);
    }

    void hkFrameRenderMonitor(Screenshare::CScreenshareFrame* self, Render::CRenderContext& ctx) {
        using Fn = void (*)(Screenshare::CScreenshareFrame*, Render::CRenderContext&);
        auto orig = reinterpret_cast<Fn>(g_state->renderMonitorHook->m_original);

        if (!g_state || !g_state->activeCleanTexture) {
            orig(self, ctx);
            return;
        }

        const bool                    prev = g_state->inCleanRenderMonitor;
        g_state->inCleanRenderMonitor      = true;
        Hyprutils::Utils::CScopeGuard guard([prev] {
            if (g_state)
                g_state->inCleanRenderMonitor = prev;
        });

        orig(self, ctx);
    }

    SP<Render::ITexture> hkGetMirrorTexture(Monitor::CMonitorResources* self) {
        using Fn = SP<Render::ITexture> (*)(Monitor::CMonitorResources*);
        auto orig = reinterpret_cast<Fn>(g_state->getMirrorTextureHook->m_original);

        if (g_state && g_state->inCleanRenderMonitor && g_state->activeCleanTexture && self == g_state->activeCleanResources)
            return g_state->activeCleanTexture;

        return orig(self);
    }

    void hkDrawRect(Render::IHyprRenderer* self, Render::CRenderContext& ctx, const CRectPassElement::SRectData& data, const CRegion& damage) {
        using Fn = void (*)(Render::IHyprRenderer*, Render::CRenderContext&, const CRectPassElement::SRectData&, const CRegion&);
        auto orig = reinterpret_cast<Fn>(g_state->drawRectHook->m_original);

        // Inside CScreenshareFrame::renderMonitor(), the only CRectPassElement
        // draws are the opaque black censor rectangles over `no_screen_share`
        // layers and windows. When rendering from our clean texture, skip them.
        if (g_state && g_state->inCleanRenderMonitor && g_state->activeCleanTexture)
            return;

        orig(self, ctx, data, damage);
    }

    CFunctionHook* installHook(const std::string& searchName, const std::string& exactSignature, const std::string& exactDemangled, void* detour) {
        const auto matches = HyprlandAPI::findFunctionsByName(PHANDLE, searchName);
        for (const auto& m : matches) {
            if (m.signature == exactSignature || m.demangled == exactDemangled) {
                auto* hook = HyprlandAPI::createFunctionHook(PHANDLE, m.address, detour);
                if (!hook)
                    return nullptr;
                if (!hook->hook()) {
                    HyprlandAPI::removeFunctionHook(PHANDLE, hook);
                    return nullptr;
                }
                return hook;
            }
        }
        return nullptr;
    }

    void removeAllHooks() {
        if (!g_state)
            return;
        g_state->hooksActive = false;

        auto unhook = [](CFunctionHook*& hook) {
            if (hook) {
                HyprlandAPI::removeFunctionHook(PHANDLE, hook);
                hook = nullptr;
            }
        };

        unhook(g_state->drawRectHook);
        unhook(g_state->getMirrorTextureHook);
        unhook(g_state->renderMonitorHook);
        unhook(g_state->storeTempFBHook);
        unhook(g_state->copyHook);
    }

} // namespace

APICALL EXPORT std::string PLUGIN_API_VERSION() {
    return HYPRLAND_API_VERSION;
}

APICALL EXPORT PLUGIN_DESCRIPTION_INFO PLUGIN_INIT(HANDLE handle) {
    PHANDLE = handle;

    if (std::string{__hyprland_api_get_hash()} != __hyprland_api_get_client_hash()) {
        notifyError("built for a different Hyprland version: run plugins/lume-invisishare/build.sh");
        throw std::runtime_error("[lume-invisishare] version mismatch");
    }

    g_state = makeUnique<SPluginState>();

    g_state->enabled = makeShared<Config::Values::CBoolValue>(
        "plugin:lume-invisishare:enabled",
        "Hide no_screen_share windows and layers cleanly from screenshare instead of drawing black boxes",
        true);
    HyprlandAPI::addConfigValueV2(PHANDLE, g_state->enabled);

    g_state->copyHook = installHook(
        "copy",
        "_ZN11Screenshare17CScreenshareFrame4copyEv",
        "Screenshare::CScreenshareFrame::copy()",
        reinterpret_cast<void*>(&hkFrameCopy));

    g_state->renderMonitorHook = installHook(
        "renderMonitor",
        "_ZN11Screenshare17CScreenshareFrame13renderMonitorERN6Render14CRenderContextE",
        "Screenshare::CScreenshareFrame::renderMonitor(Render::CRenderContext&)",
        reinterpret_cast<void*>(&hkFrameRenderMonitor));

    g_state->getMirrorTextureHook = installHook(
        "getMirrorTexture",
        "_ZN7Monitor17CMonitorResources16getMirrorTextureEv",
        "Monitor::CMonitorResources::getMirrorTexture()",
        reinterpret_cast<void*>(&hkGetMirrorTexture));

    g_state->drawRectHook = installHook(
        "draw",
        "_ZN6Render13IHyprRenderer4drawERNS_14CRenderContextERKN16CRectPassElement9SRectDataERKN9Hyprutils4Math7CRegionE",
        "Render::IHyprRenderer::draw(Render::CRenderContext&, CRectPassElement::SRectData const&, Hyprutils::Math::CRegion const&)",
        reinterpret_cast<void*>(&hkDrawRect));

    if (!g_state->copyHook || !g_state->renderMonitorHook || !g_state->getMirrorTextureHook || !g_state->drawRectHook) {
        removeAllHooks();
        notifyError("failed to resolve required Hyprland screenshare symbols; plugin disabled");
        return {"lume-invisishare", "Hide no_screen_share windows and layers cleanly from screenshare", "LumeOS", "1.0"};
    }

    // Optional hook for tempFB pre-buffer capture path (e.g. zwlr_screencopy).
    g_state->storeTempFBHook = installHook(
        "storeTempFB",
        "_ZN11Screenshare17CScreenshareFrame11storeTempFBEv",
        "Screenshare::CScreenshareFrame::storeTempFB()",
        reinterpret_cast<void*>(&hkFrameStoreTempFB));
    if (!g_state->storeTempFBHook)
        notifyError("optional storeTempFB hook unavailable; tempFB screencopy frames will use default redaction");

    g_state->hooksActive = true;

    auto& events = Event::bus()->m_events;
    g_state->listeners.emplace_back(events.monitor.removed.listen([](PHLMONITOR mon) {
        if (g_state && mon)
            g_state->monitorTargets.erase(mon.get());
    }));
    g_state->listeners.emplace_back(events.monitor.destroyMon.listen([](PHLMONITOR mon) {
        if (g_state && mon)
            g_state->monitorTargets.erase(mon.get());
    }));

    return {"lume-invisishare", "Hide no_screen_share windows and layers cleanly from screenshare", "LumeOS", "1.0"};
}

APICALL EXPORT void PLUGIN_EXIT() {
    if (!g_state)
        return;

    g_state->listeners.clear();
    removeAllHooks();
    g_state->activeCleanTexture.reset();
    g_state->activeCleanResources = nullptr;
    g_state->monitorTargets.clear();
    g_state.reset();
}
