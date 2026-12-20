// lume-winanim: native GPU window minimize/restore (Genie deformable 16x16 mesh)
// for Hyprland 0.57.2, integrated with LumeOS's `special:min<ws>` workflow.
//
// Features:
//  - GPU FBO 16x16 deformable triangle mesh via Render::IWindowTransformer +
//    Render::GL::g_pHyprOpenGL->renderTextureMesh (matches macOS Genie funnel).
//  - Native Lua entry point `hl.plugin.lume_winanim.minimize([addr], [x], [y])`
//    plus dispatcher `lume:minimize` and `events.window.minimize` interception.
//  - Reads `$XDG_RUNTIME_DIR/lume-dock-targets.tsv` (published by lume-bar) so
//    every minimize/restore path aims directly at the app's actual Dock icon.
//  - Overrides Hyprland's own shadow, blur, glow, wobble, and workspace/fadeout
//    animations during minimize & restore for zero flicker.

#include <algorithm>
#include <cctype>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <format>
#include <fstream>
#include <optional>
#include <sstream>
#include <string>
#include <unordered_map>
#include <unordered_set>
#include <vector>

#include <wayland-server-core.h>

extern "C" {
#include <lauxlib.h>
#include <lua.h>
}

#include <hyprland/protocols/xdg-shell.hpp>
#include <hyprland/src/Compositor.hpp>
#include <hyprland/src/animation/AnimationManager.hpp>
#include <hyprland/src/config/ConfigValue.hpp>
#include <hyprland/src/config/shared/complex/ComplexDataTypes.hpp>
#include <hyprland/src/config/values/types/BoolValue.hpp>
#include <hyprland/src/config/values/types/FloatValue.hpp>
#include <hyprland/src/config/values/types/IntValue.hpp>
#include <hyprland/src/config/values/types/StringValue.hpp>
#include <hyprland/src/desktop/rule/windowRule/WindowRuleApplicator.hpp>
#include <hyprland/src/desktop/state/FocusState.hpp>
#include <hyprland/src/desktop/state/WindowState.hpp>
#include <hyprland/src/desktop/view/Popup.hpp>
#include <hyprland/src/desktop/view/WLSurface.hpp>
#include <hyprland/src/desktop/view/window/Window.hpp>
#include <hyprland/src/desktop/view/window/WindowBackend.hpp>
#include <hyprland/src/desktop/view/window/WindowEffectsController.hpp>
#include <hyprland/src/desktop/view/window/WindowPresentation.hpp>
#include <hyprland/src/event/EventBus.hpp>
#include <hyprland/src/helpers/DeformableMesh.hpp>
#include <hyprland/src/layout/LayoutManager.hpp>
#include <hyprland/src/layout/target/Target.hpp>
#include <hyprland/src/managers/SeatManager.hpp>
#include <hyprland/src/managers/input/InputManager.hpp>
#include <hyprland/src/managers/fullscreen/FullscreenController.hpp>
#include <hyprland/src/output/Monitor.hpp>
#include <hyprland/src/plugins/PluginAPI.hpp>
#include <hyprland/src/pointer/PointerManager.hpp>
#include <hyprland/src/render/OpenGL.hpp>
#include <hyprland/src/render/Renderer.hpp>
#include <hyprland/src/render/pass/ClearPassElement.hpp>
#include <hyprland/src/render/transformer/Transformer.hpp>
#include <hyprland/src/render/transformer/TransformerList.hpp>
#include <hyprland/src/state/MonitorState.hpp>
#include <hyprland/src/workspace/HLWorkspace.hpp>

inline HANDLE PHANDLE = nullptr;

namespace {

    constexpr double DEFAULT_TARGET_WIDTH = 38.0;

    inline double clamp01(double v) {
        return std::clamp(v, 0.0, 1.0);
    }

    inline double smoothstep(double t) {
        t = clamp01(t);
        return t * t * (3.0 - 2.0 * t);
    }

    inline std::string toLowerAscii(std::string s) {
        for (auto& ch : s)
            ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
        return s;
    }

    inline bool isSpecialMinWorkspace(const PHLWORKSPACE& ws) {
        if (!ws || ws->type() != Workspace::eWorkspaceType::SPECIAL)
            return false;
        const auto& addr = ws->addressableName();
        const auto& disp = ws->displayName();
        return addr.starts_with("special:min") || disp.starts_with("special:min") || disp.starts_with("min");
    }

    void notifyError(const std::string& msg) {
        HyprlandAPI::addNotificationV2(PHANDLE, {
            {"text", "[lume-winanim] " + msg},
            {"time", uint64_t{7000}},
            {"color", CHyprColor(0.95F, 0.25F, 0.25F, 1.0F)},
            {"icon", ICON_ERROR},
        });
    }

    class CGenieTransformer;

    struct SPendingPark {
        PHLWINDOWREF win;
        uint32_t     originWsId = 1;
    };

    struct SState {
        struct {
            SP<Config::Values::CBoolValue>  enabled;
            SP<Config::Values::CIntValue>   durationMs;
            SP<Config::Values::CFloatValue> curve;
            SP<Config::Values::CIntValue>   grid;
            SP<Config::Values::CFloatValue> dockYOffset;
            SP<Config::Values::CBoolValue>  interceptNativeMinimize;
            SP<Config::Values::CBoolValue>  clampTopbarCeiling;
            SP<Config::Values::CBoolValue>   edgeBarrierEnabled;
            SP<Config::Values::CFloatValue>  edgeBarrierA;
            SP<Config::Values::CFloatValue>  edgeBarrierB;
            SP<Config::Values::CBoolValue>   edgeBarrierInside;
            SP<Config::Values::CIntValue>    edgeBarrierMode;
            SP<Config::Values::CStringValue> edgeBarrierOutputs;
        } config;

        CConfigValue<Config::IComplexConfigValue> gapsOut;

        std::vector<CHyprSignalListener> listeners;

        // Track windows currently in special:min* so restore triggers automatically
        std::unordered_map<Desktop::View::CWindow*, bool>     inSpecialMin;
        // Remember monitor-local Dock target per window for consistent restore origin
        std::unordered_map<Desktop::View::CWindow*, Vector2D> savedTargetLocal;
        // Track windows whose Hyprland shadow/blur/anim are suppressed by this plugin
        std::unordered_set<Desktop::View::CWindow*>           suppressedWindows;

        // Deferred moves into special:min<ws> after minimize animation reaches alpha=0
        std::vector<SPendingPark> pendingParks;
        wl_event_source*          parkIdle = nullptr;

        // Native Wayland/X11 CSD minimize support (Firefox/GTK/Electron):
        //  1) advertise XDG_TOPLEVEL_WM_CAPABILITIES_MINIMIZE in wm_capabilities
        //  2) listen directly to each window's IWindowBackend::m_events.stateRequest
        //     for SBackendStateRequest::minimized (CWindow::onUpdateState drops it).
        CFunctionHook*                                              sendWmCapsHook   = nullptr;
        CFunctionHook*                                              setPosGlobalHook = nullptr;
        CFunctionHook*                                              pointerMoveHook  = nullptr;
        double                                                      softEdgePushAccum = 0.0;
        std::chrono::steady_clock::time_point                       lastEdgePush{};
        std::chrono::steady_clock::time_point                       barrierCooldownUntil{};
        std::unordered_map<Desktop::View::CWindow*, CHyprSignalListener> stateReqListeners;
    };

    UP<SState> g_state;

    void scheduleParkIdle();

    // Completely override Hyprland's shadow, blur, glow, wobble, and built-in
    // window animations so ONLY our GPU Genie mesh renders (zero flicker/ghost).
    void setHyprOverrides(const PHLWINDOW& w, bool suppress) {
        if (!g_state || !w || !w->m_ruleApplicator)
            return;

        auto& ra = *w->m_ruleApplicator;
        if (suppress) {
            if (g_state->suppressedWindows.insert(w.get()).second) {
                ra.noShadow().set(true, Desktop::Types::PRIORITY_SET_PROP);
                ra.noBlur().set(true, Desktop::Types::PRIORITY_SET_PROP);
                ra.noGlow().set(true, Desktop::Types::PRIORITY_SET_PROP);
                ra.noAnim().set(true, Desktop::Types::PRIORITY_SET_PROP);
                ra.noWobble().set(true, Desktop::Types::PRIORITY_SET_PROP);
                w->presentation().updateDecorations();
            }
        } else {
            if (g_state->suppressedWindows.erase(w.get()) > 0) {
                ra.noShadow().unset(Desktop::Types::PRIORITY_SET_PROP);
                ra.noBlur().unset(Desktop::Types::PRIORITY_SET_PROP);
                ra.noGlow().unset(Desktop::Types::PRIORITY_SET_PROP);
                ra.noAnim().unset(Desktop::Types::PRIORITY_SET_PROP);
                ra.noWobble().unset(Desktop::Types::PRIORITY_SET_PROP);
                w->presentation().updateDecorations();
            }
        }
    }

    // Snap any Hyprland move/resize/alpha animation immediately so it cannot
    // compete with or flash over the Genie mesh. ALWAYS pass endCallback=true
    // so Hyprland runs its internal cleanup callbacks (e.g. resetting
    // WINDOW_ALPHA_MOVE_FROM_WORKSPACE back to 1.0).
    void warpHyprAnimations(const PHLWINDOW& w) {
        if (!w)
            return;
        w->finishAnimation();
        w->presentation().alpha().forEach([](uint8_t, PHLANIMVAR<float>& av) {
            if (av && av->isBeingAnimated())
                av->warp(true, true);
        });
    }

    // Guarantee fade/workspace-transition alpha channels are 1.0 when restoring
    // so a restored window can NEVER remain invisible (alpha == 0).
    void ensureRestoredAlpha(const PHLWINDOW& w) {
        if (!w)
            return;
        w->finishAnimation();
        for (const auto ch : {
                 Desktop::View::WINDOW_ALPHA_FADE,
                 Desktop::View::WINDOW_ALPHA_MOVE_TO_WORKSPACE,
                 Desktop::View::WINDOW_ALPHA_MOVE_FROM_WORKSPACE,
             }) {
            if (auto& av = w->presentation().alpha(ch))
                av->setValueAndWarp(1.0F);
        }
    }

    // Read the exact Dock icon position (monitor-local logical coords) written by lume-bar.
    std::optional<Vector2D> lookupDockTargetFile(const PHLMONITOR& mon, const PHLWINDOW& w) {
        if (!mon || !w)
            return std::nullopt;
        const char* runtimeDir = std::getenv("XDG_RUNTIME_DIR");
        if (!runtimeDir || !*runtimeDir)
            return std::nullopt;

        const std::string wantMon = mon->m_name;
        const std::string app1    = toLowerAscii(w->metadata().appID());
        const std::string app2    = toLowerAscii(w->metadata().initialAppID());
        if (app1.empty() && app2.empty())
            return std::nullopt;

        std::ifstream f(std::string{runtimeDir} + "/lume-dock-targets.tsv");
        if (!f.is_open())
            return std::nullopt;

        std::string line;
        while (std::getline(f, line)) {
            const auto t1 = line.find('\t');
            if (t1 == std::string::npos)
                continue;
            const auto t2 = line.find('\t', t1 + 1);
            if (t2 == std::string::npos)
                continue;
            const auto t3 = line.find('\t', t2 + 1);
            if (t3 == std::string::npos)
                continue;

            const std::string m = line.substr(0, t1);
            if (m != wantMon)
                continue;

            const std::string cls = toLowerAscii(line.substr(t1 + 1, t2 - t1 - 1));
            if (cls != app1 && (app2.empty() || cls != app2))
                continue;

            try {
                const double lx = std::stod(line.substr(t2 + 1, t3 - t2 - 1));
                const double ly = std::stod(line.substr(t3 + 1));
                return Vector2D{
                    std::clamp(lx, 24.0, std::max(24.0, mon->m_size.x - 24.0)),
                    std::clamp(ly, 24.0, std::max(24.0, mon->m_size.y - 4.0)),
                };
            } catch (...) {
                return std::nullopt;
            }
        }
        return std::nullopt;
    }

    class CGenieTransformer final : public Render::IWindowTransformer {
      public:
        explicit CGenieTransformer(PHLWINDOWREF window) : m_window(std::move(window)) {}
        ~CGenieTransformer() override = default;

        void startMinimize(Vector2D targetLocal, uint32_t originWsId, double durationMs, double curve, int grid) {
            m_active      = true;
            m_restoring   = false;
            m_parkQueued  = false;
            m_targetLocal = targetLocal;
            m_originWsId  = originWsId;
            m_durationSec = std::max(0.08, durationMs / 1000.0);
            m_curve       = std::clamp(curve, 0.35, 1.8);
            m_grid        = std::clamp(grid, 6, 32);
            m_progress    = 0.0;
            m_startTime   = std::chrono::steady_clock::now();
            cacheRelativeTarget();
            damageAndSchedule();
        }

        void startRestore(Vector2D targetLocal, double durationMs, double curve, int grid) {
            m_active      = true;
            m_restoring   = true;
            m_parkQueued  = false;
            m_targetLocal = targetLocal;
            m_originWsId  = 0;
            m_durationSec = std::max(0.08, (durationMs * 1.05) / 1000.0);
            m_curve       = std::clamp(curve, 0.35, 1.8);
            m_grid        = std::clamp(grid, 6, 32);
            m_progress    = 1.0;
            m_startTime   = std::chrono::steady_clock::now();
            cacheRelativeTarget();
            damageAndSchedule();
        }

        void deactivate() {
            if (!m_active)
                return;
            const CBox prevDamage = m_lastDamageBox;
            m_active              = false;
            m_parkQueued          = false;
            if (!prevDamage.empty())
                g_pHyprRenderer->damageBox(prevDamage);
            if (const auto W = m_window.lock())
                g_pHyprRenderer->damageWindow(W, true);
        }

        bool isMinimizing() const {
            return m_active && !m_restoring;
        }

        const CBox& lastDamageBox() const {
            return m_lastDamageBox;
        }

        // Returns true if still active and needs more ticks
        bool tick() {
            if (!m_active)
                return false;

            const auto W = m_window.lock();
            if (!W || !W->mapped()) {
                m_active = false;
                return false;
            }

            const double elapsed = std::chrono::duration<double>(std::chrono::steady_clock::now() - m_startTime).count();
            const double u       = clamp01(elapsed / m_durationSec);

            if (m_restoring) {
                m_progress = 1.0 - u;
                damageAndSchedule();
                if (u >= 1.0) {
                    const CBox prevDamage = m_lastDamageBox;
                    m_active              = false;
                    setHyprOverrides(W, false);
                    ensureRestoredAlpha(W);
                    if (!prevDamage.empty())
                        g_pHyprRenderer->damageBox(prevDamage);
                    g_pHyprRenderer->damageWindow(W, true);
                    return false;
                }
                return true;
            }

            // Minimizing
            m_progress = u;
            damageAndSchedule();

            if (u >= 1.0) {
                // Keep m_active = true at m_progress = 1.0 (alpha = 0) until idle callback
                // moves the window to special:min<ws>, preventing any 1-frame full-size flash.
                if (!m_parkQueued && g_state) {
                    m_parkQueued = true;
                    g_state->pendingParks.push_back(SPendingPark{m_window, m_originWsId});
                    scheduleParkIdle();
                }
                return false;
            }
            return true;
        }

        int priority() const override {
            return 200;
        }

        bool active() const override {
            return m_active;
        }

        bool blocksDirectScanout() const override {
            return m_active;
        }

        bool allocatesOutputBuffer() const override {
            return m_active;
        }

        // Coordinate-space invariant: computes the target relative to currentBox.pos()
        // so both monitor-local (render) and global (damage) callers get the exact union box.
        CBox transformedExtents(const CBox& currentBox) const override {
            if (!m_active)
                return currentBox;

            const double tx   = currentBox.x + m_relTarget.x;
            const double ty   = currentBox.y + m_relTarget.y;
            const double minX = std::min(currentBox.x, tx - DEFAULT_TARGET_WIDTH * 0.5);
            const double minY = std::min(currentBox.y, ty - 20.0);
            const double maxX = std::max(currentBox.x + currentBox.w, tx + DEFAULT_TARGET_WIDTH * 0.5);
            const double maxY = std::max(currentBox.y + currentBox.h, ty + 20.0);

            CBox out{minX, minY, std::max(1.0, maxX - minX), std::max(1.0, maxY - minY)};
            out.expand(16.0);
            return out;
        }

        CBox transformBoxForDamage(const CBox& currentBox) const override {
            return transformedExtents(currentBox);
        }

        CBox sourceBoxForOutput(const CBox& outputBox, const CBox& inputBox) const override {
            if (!m_active)
                return outputBox;
            return inputBox;
        }

        Render::SWindowTransformBuffer transform(Render::CRenderContext& ctx, const Render::SWindowTransformBuffer& in,
                                                 const Render::SWindowTransformContext& context) override {
            if (!m_active || context.standalone || !context.monitor || !in.framebuffer || !in.framebuffer->getTexture())
                return in;

            // If Hyprland takes a snapshot while we're mid-restore/minimizing, skip only if not parked invisible
            if (context.renderingSnapshot && (m_restoring || m_progress < 0.99))
                return in;

            const auto PMONITOR = context.monitor.lock();
            if (!PMONITOR)
                return in;

            const double SCALE        = std::max<double>(0.5, PMONITOR->m_scale);
            const CBox   OUTPUTCANVAS = Render::pixelBoxForLogical(context.outputBox, SCALE);
            if (OUTPUTCANVAS.empty() || in.box.empty())
                return in;

            const auto OUT = g_pHyprRenderer->getWorkBuffer(ctx, OUTPUTCANVAS.size());
            if (!OUT || !OUT->getTexture())
                return in;

            const auto   IN_TEX   = in.framebuffer->getTexture();
            const double texW     = std::max<double>(1.0, IN_TEX->m_size.x);
            const double texH     = std::max<double>(1.0, IN_TEX->m_size.y);
            const double uvScaleX = in.box.w / texW;
            const double uvScaleY = in.box.h / texH;

            // Genie funnel parameters (matched to approved hyprland-winanim-lab.html: 260ms, 0.90x curve, 16x16 mesh)
            const double p      = clamp01(m_progress);
            const double pinchP = smoothstep(std::min(1.0, p / 0.58));
            const double slideP = smoothstep(std::max(0.0, (p - 0.14) / 0.86));
            const float  alpha  = (p > 0.84) ? sc<float>(clamp01(1.0 - (p - 0.84) / 0.16)) : 1.0F;

            // Render cleared transparent FBO even if alpha == 0 (keeps parked window invisible for the microsecond before move)
            Render::GL::CFramebufferBindingGuard bindings{g_pHyprRenderer->glBackend()};
            auto                                 drawState = ctx.saveDrawState();

            const Vector2D outFbSize = (OUT->m_size.x > 0.0 && OUT->m_size.y > 0.0) ? OUT->m_size : OUTPUTCANVAS.size();
            const CRegion  fullClearDamage{0.0, 0.0, outFbSize.x, outFbSize.y};

            g_pHyprRenderer->bindFB(ctx, OUT);
            g_pHyprRenderer->disableScissor();
            ctx.m_data.damage              = fullClearDamage;
            ctx.m_data.fbSize              = outFbSize;
            ctx.m_data.renderModif.enabled = false;
            ctx.m_data.clipBox             = {};
            g_pHyprRenderer->setProjectionType(ctx, Render::RPT_EXPORT);
            // Pass explicit non-empty damage region so the pooled work buffer is guaranteed 100% cleared!
            g_pHyprRenderer->draw(ctx, CClearPassElement::SClearData{CHyprColor(0.0F, 0.0F, 0.0F, 0.0F)}, fullClearDamage);

            if (alpha > 0.002F) {
                // Anchor target directly to in.box + monitor-invariant relative offset in physical pixels
                const double tgtX       = in.box.x + m_relTarget.x * SCALE;
                const double tgtY       = in.box.y + m_relTarget.y * SCALE;
                const double tgtHalfW   = (DEFAULT_TARGET_WIDTH * 0.5) * SCALE;
                const double tgtLeft    = tgtX - tgtHalfW;
                const double tgtRight   = tgtX + tgtHalfW;
                const double minSpanDen = 80.0 * SCALE;

                const double winLeft  = in.box.x;
                const double winRight = in.box.x + in.box.w;
                const double topStart = in.box.y;
                const double botStart = in.box.y + in.box.h;

                const double leadY  = botStart + (tgtY - botStart) * std::min(1.0, p * 1.45);
                const double trailY = topStart + (tgtY - topStart) * slideP;
                const double spanH  = std::max(1.0, leadY - trailY);
                const double denom  = std::max(minSpanDen, tgtY - topStart);
                const double expPow = 0.85 * m_curve;

                const int    N       = m_grid;
                const double invN    = 1.0 / sc<double>(N);
                const double invOutW = 1.0 / OUTPUTCANVAS.w;
                const double invOutH = 1.0 / OUTPUTCANVAS.h;

                struct SRow {
                    float yNorm;
                    float lxNorm;
                    float rxNorm;
                    float vTex;
                };

                std::vector<SRow> rows(sc<size_t>(N + 1));
                for (int i = 0; i <= N; ++i) {
                    const double v = sc<double>(i) * invN;
                    const double y = trailY + v * spanH;

                    const double dist   = clamp01((tgtY - y) / denom);
                    const double funnel = (1.0 - smoothstep(std::pow(dist, expPow))) * pinchP;
                    const double pull   = std::max(funnel, slideP * 0.88);

                    const double lx = winLeft + (tgtLeft - winLeft) * pull;
                    const double rx = winRight + (tgtRight - winRight) * pull;

                    rows[sc<size_t>(i)] = SRow{
                        .yNorm  = sc<float>((y - OUTPUTCANVAS.y) * invOutH),
                        .lxNorm = sc<float>((lx - OUTPUTCANVAS.x) * invOutW),
                        .rxNorm = sc<float>((rx - OUTPUTCANVAS.x) * invOutW),
                        .vTex   = sc<float>(v * uvScaleY),
                    };
                }

                std::vector<SMeshRenderVertex> vertices;
                vertices.reserve(sc<size_t>(N) * sc<size_t>(N) * 6);

                for (int i = 0; i < N; ++i) {
                    const auto& r0 = rows[sc<size_t>(i)];
                    const auto& r1 = rows[sc<size_t>(i + 1)];
                    const float w0 = r0.rxNorm - r0.lxNorm;
                    const float w1 = r1.rxNorm - r1.lxNorm;

                    for (int j = 0; j < N; ++j) {
                        const float u0    = sc<float>(j * invN);
                        const float u1    = sc<float>((j + 1) * invN);
                        const float uTex0 = u0 * sc<float>(uvScaleX);
                        const float uTex1 = u1 * sc<float>(uvScaleX);

                        const SMeshRenderVertex tl{r0.lxNorm + w0 * u0, r0.yNorm, uTex0, r0.vTex};
                        const SMeshRenderVertex tr{r0.lxNorm + w0 * u1, r0.yNorm, uTex1, r0.vTex};
                        const SMeshRenderVertex bl{r1.lxNorm + w1 * u0, r1.yNorm, uTex0, r1.vTex};
                        const SMeshRenderVertex br{r1.lxNorm + w1 * u1, r1.yNorm, uTex1, r1.vTex};

                        vertices.push_back(tl);
                        vertices.push_back(bl);
                        vertices.push_back(tr);

                        vertices.push_back(tr);
                        vertices.push_back(bl);
                        vertices.push_back(br);
                    }
                }

                const CBox LOCALOUTPUTBOX{{0.0, 0.0}, OUTPUTCANVAS.size()};
                g_pHyprRenderer->blend(true);
                Render::GL::g_pHyprOpenGL->renderTextureMesh(
                    ctx, IN_TEX, LOCALOUTPUTBOX, vertices,
                    Render::GL::CHyprOpenGLImpl::STextureRenderData{
                        .damage        = &ctx.m_data.damage,
                        .a             = alpha,
                        .allowCustomUV = true,
                    });
            }

            return Render::SWindowTransformBuffer{
                .framebuffer = OUT,
                .box         = OUTPUTCANVAS,
                .success     = true,
            };
        }

      private:
        void cacheRelativeTarget() {
            const auto W = m_window.lock();
            if (!W)
                return;
            const auto M = W->m_monitor.lock();
            if (!M)
                return;

            const CBox     winGlobal = W->getWindowMainSurfaceBox();
            const Vector2D tgtGlobal = M->m_position + m_targetLocal;
            m_relTarget              = tgtGlobal - winGlobal.pos();
        }

        void damageAndSchedule() {
            const auto W = m_window.lock();
            if (!W)
                return;

            const auto M = W->m_monitor.lock();
            if (M) {
                const CBox     winFull   = W->getFullWindowBoundingBox();
                const Vector2D tgtGlobal = M->m_position + m_targetLocal;
                const double   minX      = std::min(winFull.x, tgtGlobal.x - DEFAULT_TARGET_WIDTH * 0.5);
                const double   minY      = std::min(winFull.y, tgtGlobal.y - 24.0);
                const double   maxX      = std::max(winFull.x + winFull.w, tgtGlobal.x + DEFAULT_TARGET_WIDTH * 0.5);
                const double   maxY      = std::max(winFull.y + winFull.h, tgtGlobal.y + 24.0);
                CBox           unionBox{minX, minY, std::max(1.0, maxX - minX), std::max(1.0, maxY - minY)};
                unionBox.expand(24.0);

                if (!m_lastDamageBox.empty())
                    g_pHyprRenderer->damageBox(m_lastDamageBox);
                m_lastDamageBox = unionBox;
                g_pHyprRenderer->damageBox(unionBox);
            }

            g_pHyprRenderer->damageWindow(W, true);
            if (M)
                M->scheduleFrame(Aquamarine::IOutput::AQ_SCHEDULE_ANIMATION);
        }

        PHLWINDOWREF                          m_window;
        bool                                  m_active        = false;
        bool                                  m_restoring     = false;
        bool                                  m_parkQueued    = false;
        Vector2D                              m_targetLocal   = {};
        Vector2D                              m_relTarget     = {};
        CBox                                  m_lastDamageBox = {};
        uint32_t                              m_originWsId    = 1;
        double                                m_durationSec   = 0.26;
        double                                m_curve         = 0.90;
        int                                   m_grid          = 16;
        double                                m_progress      = 0.0;
        std::chrono::steady_clock::time_point m_startTime     = {};
    };

    CGenieTransformer* getOrCreateTransformer(const PHLWINDOW& w) {
        if (!w)
            return nullptr;
        auto& list = w->effects().transformers();
        if (!list)
            return nullptr;
        if (auto* existing = list->get<CGenieTransformer>())
            return existing;
        return list->emplace<CGenieTransformer>(w);
    }

    Vector2D computeDockTargetLocal(const PHLWINDOW& w, const PHLMONITOR& mon, std::optional<Vector2D> explicitGlobal) {
        if (explicitGlobal) {
            return Vector2D{
                std::clamp(explicitGlobal->x - mon->m_position.x, 24.0, std::max(24.0, mon->m_size.x - 24.0)),
                std::clamp(explicitGlobal->y - mon->m_position.y, 24.0, std::max(24.0, mon->m_size.y - 4.0)),
            };
        }

        // Exact Dock icon lookup directly from lume-bar's published target table
        if (auto fromDock = lookupDockTargetFile(mon, w))
            return *fromDock;

        // Fallback: bias gently around Dock center (middle 30% of bottom bar)
        const double yOff       = g_state ? std::max(4.0, sc<double>(g_state->config.dockYOffset->value())) : 28.0;
        const CBox   wBox       = w->getWindowMainSurfaceBox();
        const double winLocalCx = (wBox.x + wBox.w * 0.5) - mon->m_position.x;
        const double minX       = mon->m_size.x * 0.35;
        const double maxX       = mon->m_size.x * 0.65;
        const double tx         = (maxX > minX) ? std::clamp(winLocalCx, minX, maxX) : (mon->m_size.x * 0.5);
        const double ty         = std::max(32.0, mon->m_size.y - yOff);
        return Vector2D{tx, ty};
    }

    bool startMinimizeWindow(const PHLWINDOW& w, std::optional<Vector2D> explicitGlobal = std::nullopt) {
        if (!g_state || !w || !w->mapped() || !w->m_workspace)
            return false;

        // Only minimize windows on a numbered normal workspace (matching minimize-active.sh)
        if (w->m_workspace->type() != Workspace::eWorkspaceType::NORMAL)
            return false;

        const auto numId = w->m_workspace->numberedID();
        if (!numId || *numId < 1)
            return false;

        // If disabled in config, fall back immediately to silent move
        if (!g_state->config.enabled->value()) {
            const auto cmd = std::format("hl.dsp.window.move({{workspace='special:min{}', follow=false, window='address:0x{:x}'}})",
                                         *numId, reinterpret_cast<uintptr_t>(w.get()));
            HyprlandAPI::invokeHyprctlCommand("dispatch", cmd);
            return true;
        }

        const auto PMONITOR = w->m_monitor.lock();
        if (!PMONITOR)
            return false;

        auto* tf = getOrCreateTransformer(w);
        if (!tf)
            return false;

        // Ignore duplicate minimize requests while already mid-flight
        if (tf->isMinimizing())
            return true;

        // Take full control over Hyprland: kill drop shadow, blur, wobble, and built-in animations
        setHyprOverrides(w, true);
        warpHyprAnimations(w);

        const Vector2D targetLocal = computeDockTargetLocal(w, PMONITOR, explicitGlobal);
        g_state->savedTargetLocal[w.get()] = targetLocal;

        tf->startMinimize(
            targetLocal,
            *numId,
            sc<double>(g_state->config.durationMs->value()),
            sc<double>(g_state->config.curve->value()),
            sc<int>(g_state->config.grid->value()));

        if (Animation::mgr())
            Animation::mgr()->requestTick();
        return true;
    }

    void flushPendingParks(void*) {
        if (!g_state)
            return;
        g_state->parkIdle = nullptr;

        auto parks = std::move(g_state->pendingParks);
        g_state->pendingParks.clear();

        for (const auto& item : parks) {
            const auto W = item.win.lock();
            if (!W || !W->mapped())
                continue;

            CBox clearDamage;
            if (auto& list = W->effects().transformers()) {
                if (auto* tf = list->get<CGenieTransformer>())
                    clearDamage = tf->lastDamageBox();
            }

            // Ensure noAnim/noShadow stay active through the workspace move so Hyprland
            // spawns ZERO windowsOut/fadeOut/shadow flash when parking into special:min<ws>.
            setHyprOverrides(W, true);

            const auto cmd = std::format("hl.dsp.window.move({{workspace='special:min{}', follow=false, window='address:0x{:x}'}})",
                                         item.originWsId, reinterpret_cast<uintptr_t>(W.get()));
            HyprlandAPI::invokeHyprctlCommand("dispatch", cmd);

            // Kill any move/fade alpha animation Hyprland may have created anyway
            warpHyprAnimations(W);

            if (auto& list = W->effects().transformers()) {
                if (auto* tf = list->get<CGenieTransformer>())
                    tf->deactivate();
                list->removeInactive();
            }

            if (!clearDamage.empty())
                g_pHyprRenderer->damageBox(clearDamage);
        }
    }

    void scheduleParkIdle() {
        if (!g_state || g_state->parkIdle || !g_pCompositor || !g_pCompositor->m_wlEventLoop)
            return;
        g_state->parkIdle = wl_event_loop_add_idle(g_pCompositor->m_wlEventLoop, &flushPendingParks, nullptr);
    }

    void onTick() {
        if (!g_state)
            return;

        bool anyActive = false;
        for (const auto& w : Desktop::windowState()->windows()) {
            if (!w)
                continue;
            const auto& list = w->effects().transformers();
            if (!list)
                continue;
            auto* tf = list->get<CGenieTransformer>();
            if (!tf)
                continue;

            if (tf->tick())
                anyActive = true;
            else if (!tf->active())
                list->removeInactive();
        }

        if (anyActive && Animation::mgr())
            Animation::mgr()->requestTick();
    }

    void onWindowMoveToWorkspace(PHLWINDOW w, PHLWORKSPACE newWs) {
        if (!g_state || !w)
            return;

        const bool wasMin = g_state->inSpecialMin.contains(w.get()) && g_state->inSpecialMin[w.get()];
        const bool nowMin = isSpecialMinWorkspace(newWs);
        g_state->inSpecialMin[w.get()] = nowMin;

        // Restoring from special:min* back to a normal workspace -> reverse Genie animation!
        if (wasMin && !nowMin && newWs && newWs->type() == Workspace::eWorkspaceType::NORMAL && w->mapped()) {
            if (!g_state->config.enabled->value()) {
                setHyprOverrides(w, false);
                return;
            }

            const auto PMONITOR = w->m_monitor.lock();
            if (!PMONITOR) {
                setHyprOverrides(w, false);
                return;
            }

            // Override Hyprland's own windowsIn/windowsMove/fadeIn/shadow completely
            setHyprOverrides(w, true);
            ensureRestoredAlpha(w);

            Vector2D targetLocal;
            if (auto fresh = lookupDockTargetFile(PMONITOR, w))
                targetLocal = *fresh;
            else if (auto it = g_state->savedTargetLocal.find(w.get()); it != g_state->savedTargetLocal.end())
                targetLocal = it->second;
            else
                targetLocal = computeDockTargetLocal(w, PMONITOR, std::nullopt);

            if (auto* tf = getOrCreateTransformer(w)) {
                tf->startRestore(
                    targetLocal,
                    sc<double>(g_state->config.durationMs->value()),
                    sc<double>(g_state->config.curve->value()),
                    sc<int>(g_state->config.grid->value()));
                if (Animation::mgr())
                    Animation::mgr()->requestTick();
            } else {
                setHyprOverrides(w, false);
            }
        } else if (!nowMin && g_state->suppressedWindows.contains(w.get())) {
            // Safety: if a window leaves special:min* into a non-normal workspace, restore overrides
            setHyprOverrides(w, false);
        }
    }

    PHLWINDOW resolveWindowArg(const std::string& token) {
        if (token.empty() || token == "active")
            return Desktop::focusState()->window();

        std::string hex = token;
        if (hex.starts_with("address:"))
            hex = hex.substr(8);
        if (hex.starts_with("0x") || hex.starts_with("0X"))
            hex = hex.substr(2);

        try {
            const uintptr_t addr = std::stoull(hex, nullptr, 16);
            for (const auto& w : Desktop::windowState()->windows()) {
                if (reinterpret_cast<uintptr_t>(w.get()) == addr)
                    return w;
            }
        } catch (...) {
        }
        return nullptr;
    }

    SDispatchResult dispatchMinimize(std::string args) {
        std::istringstream iss(args);
        std::vector<std::string> parts;
        std::string tok;
        while (iss >> tok)
            parts.push_back(tok);

        PHLWINDOW               targetWin;
        std::optional<Vector2D> targetGlobal;

        if (parts.empty()) {
            targetWin = Desktop::focusState()->window();
        } else if (parts.size() == 1) {
            targetWin = resolveWindowArg(parts[0]);
        } else if (parts.size() == 2) {
            try {
                targetGlobal = Vector2D{std::stod(parts[0]), std::stod(parts[1])};
                targetWin    = Desktop::focusState()->window();
            } catch (...) {
                targetWin = resolveWindowArg(parts[0]);
            }
        } else {
            targetWin = resolveWindowArg(parts[0]);
            try {
                targetGlobal = Vector2D{std::stod(parts[1]), std::stod(parts[2])};
            } catch (...) {
            }
        }

        if (!targetWin)
            return SDispatchResult{.passEvent = false, .success = false, .error = "window not found"};

        startMinimizeWindow(targetWin, targetGlobal);
        return SDispatchResult{};
    }

    // Native Hyprland 0.57.2 Lua entry point:
    //   hl.plugin.lume_winanim.minimize()
    //   hl.plugin.lume_winanim.minimize("address:0x...")
    //   hl.plugin.lume_winanim.minimize("address:0x...", dock_x, dock_y)
    int luaMinimize(lua_State* L) {
        PHLWINDOW               targetWin;
        std::optional<Vector2D> targetGlobal;

        const int nargs = lua_gettop(L);
        if (nargs >= 1 && lua_isstring(L, 1)) {
            targetWin = resolveWindowArg(lua_tostring(L, 1));
        } else {
            targetWin = Desktop::focusState()->window();
        }
        if (nargs >= 3 && lua_isnumber(L, 2) && lua_isnumber(L, 3)) {
            targetGlobal = Vector2D{lua_tonumber(L, 2), lua_tonumber(L, 3)};
        }

        const bool ok = targetWin && startMinimizeWindow(targetWin, targetGlobal);
        lua_pushboolean(L, ok ? 1 : 0);
        return 1;
    }

    // Native Hyprland 0.57.2 Lua entry point:
    //   hl.plugin.lume_winanim.has_active_popup([cx, cy])
    // Returns true while an app popup/popover/context menu (xdg_popup) is active
    // or under the cursor, so hover-focus in focus.lua never steals focus to the
    // window behind an overflowing menu.
    int luaHasActivePopup(lua_State* L) {
        Vector2D cursorPos{};
        bool     hasCursor = false;
        if (lua_gettop(L) >= 2 && lua_isnumber(L, 1) && lua_isnumber(L, 2)) {
            cursorPos = Vector2D{lua_tonumber(L, 1), lua_tonumber(L, 2)};
            hasCursor = true;
        } else if (g_pInputManager) {
            cursorPos = g_pInputManager->getMouseCoordsInternal();
            hasCursor = true;
        }

        // 1. Active Wayland seat grab (standard xdg_popup context menus / dropdowns).
        if (g_pSeatManager && g_pSeatManager->m_seatGrab) {
            lua_pushboolean(L, 1);
            return 1;
        }

        // 2. Pointer currently focused on a popup surface (non-grabbing xdg_popup).
        if (g_pSeatManager) {
            if (auto pf = g_pSeatManager->m_state.pointerFocus.lock()) {
                if (auto wlSurf = Desktop::View::CWLSurface::fromResource(pf)) {
                    if (auto v = wlSurf->view(); v && v->type() == Desktop::View::VIEW_TYPE_POPUP) {
                        lua_pushboolean(L, 1);
                        return 1;
                    }
                }
            }
        }

        // 3. Mapped xdg_popup under the cursor (with margin for submenu gaps/shadows)
        //    or overflowing outside the active window's bounds.
        const auto activeWin = Desktop::focusState() ? Desktop::focusState()->window() : PHLWINDOW{};
        if (Desktop::windowState()) {
            for (const auto& w : Desktop::windowState()->windows()) {
                if (!w || !w->mapped() || w->isHidden())
                    continue;
                const auto& head = w->popupHead();
                if (!head || head->allMappedChildrenCount() == 0)
                    continue;

                if (hasCursor && head->at(cursorPos, false)) {
                    lua_pushboolean(L, 1);
                    return 1;
                }

                const bool isActive = (w == activeWin);
                const CBox winBox   = w->getWindowMainSurfaceBox();
                bool       found    = false;

                head->breadthfirst(
                    [&](SP<Desktop::View::CPopup> p, void*) {
                        if (found || !p || p == head || !p->mapped() || p->inert())
                            return;
                        const auto box = p->logicalBox();
                        if (!box || box->w <= 2.0 || box->h <= 2.0)
                            return;
                        if (hasCursor) {
                            CBox padded = *box;
                            padded.expand(8.0);
                            if (padded.containsPoint(cursorPos)) {
                                found = true;
                                return;
                            }
                        }
                        if (isActive && box->w >= 48.0 && box->h >= 36.0) {
                            const bool overflows =
                                box->x < winBox.x - 1.0 ||
                                box->y < winBox.y - 1.0 ||
                                (box->x + box->w) > (winBox.x + winBox.w + 1.0) ||
                                (box->y + box->h) > (winBox.y + winBox.h + 1.0);
                            if (overflows) {
                                found = true;
                                return;
                            }
                        }
                    },
                    nullptr);

                if (found) {
                    lua_pushboolean(L, 1);
                    return 1;
                }
            }
        }

        lua_pushboolean(L, 0);
        return 1;
    }

    using SendWmCapsFn = void (*)(void*, wl_array*);

    void hkSendWmCapabilities(void* thisptr, wl_array* caps) {
        if (!g_state || !g_state->sendWmCapsHook || !g_state->sendWmCapsHook->m_original)
            return;

        auto orig = reinterpret_cast<SendWmCapsFn>(g_state->sendWmCapsHook->m_original);
        if (!caps || !g_state->config.interceptNativeMinimize || !g_state->config.interceptNativeMinimize->value()) {
            orig(thisptr, caps);
            return;
        }

        bool         hasMin = false;
        const auto*  begin  = static_cast<const uint32_t*>(caps->data);
        const size_t count  = caps->size / sizeof(uint32_t);
        for (size_t i = 0; i < count; ++i) {
            if (begin[i] == XDG_TOPLEVEL_WM_CAPABILITIES_MINIMIZE) {
                hasMin = true;
                break;
            }
        }
        if (hasMin) {
            orig(thisptr, caps);
            return;
        }

        wl_array augmented;
        wl_array_init(&augmented);
        if (caps->size > 0 && caps->data) {
            if (void* dst = wl_array_add(&augmented, caps->size))
                std::memcpy(dst, caps->data, caps->size);
        }
        if (auto* slot = static_cast<uint32_t*>(wl_array_add(&augmented, sizeof(uint32_t))))
            *slot = XDG_TOPLEVEL_WM_CAPABILITIES_MINIMIZE;

        orig(thisptr, &augmented);
        wl_array_release(&augmented);
    }

    void attachStateRequestListener(const PHLWINDOW& w) {
        if (!g_state || !w)
            return;
        auto&        backend = w->backend();
        PHLWINDOWREF wref    = w;
        g_state->stateReqListeners[w.get()] = backend.m_events.stateRequest.listen(
            [wref](const Desktop::View::SBackendStateRequest& req) {
                if (!g_state || !req.minimized.value_or(false))
                    return;
                if (!g_state->config.interceptNativeMinimize || !g_state->config.interceptNativeMinimize->value())
                    return;
                if (const auto W = wref.lock())
                    startMinimizeWindow(W, std::nullopt);
            });
    }

    // Native zero-jitter floating topbar ceiling clamp:
    // Intercepts Layout::ITarget::setPositionGlobal(const CBox&, uint8_t) right
    // before Hyprland writes the window's position, clamping floating windows
    // cleanly at `mon.y + reserved.top + gaps_out.top + topDecorations` (exact
    // hard wall during mouse drag, top-edge resize, and initial placement).
    using SetPositionGlobalFn = void (*)(Layout::ITarget*, const CBox&, uint8_t);

    PHLMONITOR findMonitorForBox(const CBox& box, const PHLWINDOW& w) {
        const Vector2D mid = box.middle();
        if (State::monitorState()) {
            const auto& mons = State::monitorState()->monitors();
            // 1) Monitor strictly containing box center
            for (const auto& m : mons) {
                if (!m)
                    continue;
                if (mid.x >= m->m_position.x && mid.x < m->m_position.x + m->m_size.x &&
                    mid.y >= m->m_position.y && mid.y < m->m_position.y + m->m_size.y)
                    return m;
            }
            // 2) Monitor matching horizontally (e.g. cursor/box pushed above top edge)
            PHLMONITOR best     = nullptr;
            double     bestDist = 1e18;
            for (const auto& m : mons) {
                if (!m)
                    continue;
                if (mid.x >= m->m_position.x && mid.x < m->m_position.x + m->m_size.x) {
                    const double cy   = m->m_position.y + m->m_size.y * 0.5;
                    const double dist = std::abs(mid.y - cy);
                    if (dist < bestDist) {
                        bestDist = dist;
                        best     = m;
                    }
                }
            }
            if (best)
                return best;
        }
        return w ? w->m_monitor.lock() : nullptr;
    }

    bool hasMonitorAbove(const PHLMONITOR& mon, const CBox& box) {
        if (!mon || !State::monitorState())
            return false;
        for (const auto& other : State::monitorState()->monitors()) {
            if (!other || other == mon)
                continue;
            const bool above     = (other->m_position.y + other->m_size.y) <= (mon->m_position.y + 8.0);
            const bool horizOver = (box.x < other->m_position.x + other->m_size.x) &&
                                   (box.x + box.w > other->m_position.x);
            if (above && horizOver)
                return true;
        }
        return false;
    }

    void hkSetPositionGlobal(Layout::ITarget* target, const CBox& box, uint8_t flags) {
        if (!g_state || !g_state->setPosGlobalHook || !g_state->setPosGlobalHook->m_original)
            return;

        auto orig = reinterpret_cast<SetPositionGlobalFn>(g_state->setPosGlobalHook->m_original);

        if (!target || !g_state->config.clampTopbarCeiling || !g_state->config.clampTopbarCeiling->value() || !target->floating()) {
            orig(target, box, flags);
            return;
        }

        const auto W = target->window();
        if (!W || W->isHidden() || W->onSpecialWorkspace()) {
            orig(target, box, flags);
            return;
        }
        if (Fullscreen::controller() && Fullscreen::controller()->isFullscreen(W)) {
            orig(target, box, flags);
            return;
        }

        const auto MON = findMonitorForBox(box, W);
        if (!MON || hasMonitorAbove(MON, box)) {
            orig(target, box, flags);
            return;
        }

        const double resTop = std::max(0.0, MON->m_reservedArea.top());
        double       gapTop = 0.0;
        if (g_state->gapsOut.good() && g_state->gapsOut.ptr()) {
            if (const auto* css = dynamic_cast<const Config::CCssGapData*>(g_state->gapsOut.ptr()))
                gapTop = std::max<double>(0.0, sc<double>(css->m_top));
        }

        const auto   ext    = W->getWindowExtentsUnified(Desktop::View::RESERVED_EXTENTS);
        const double topExt = std::max(0.0, ext.topLeft.y);
        const double minY   = MON->m_position.y + resTop + gapTop + topExt;

        if (box.y >= minY) {
            orig(target, box, flags);
            return;
        }

        CBox clamped = box;
        const bool isResizing = g_layoutManager && g_layoutManager->dragController() &&
                                g_layoutManager->dragController()->target().get() == target &&
                                (g_layoutManager->dragController()->mode() == MBIND_RESIZE ||
                                 g_layoutManager->dragController()->mode() == MBIND_RESIZE_BLOCK_RATIO ||
                                 g_layoutManager->dragController()->mode() == MBIND_RESIZE_FORCE_RATIO);
        if (isResizing) {
            const double delta = minY - clamped.y;
            const double minH  = std::max(20.0, target->minSize().value_or(Vector2D{20.0, 20.0}).y);
            clamped.y          = minY;
            clamped.h          = std::max(minH, clamped.h - delta);
        } else {
            clamped.y = minY;
        }

        orig(target, clamped, flags);
    }

    using PointerMoveFn = void (*)(Pointer::CPointerManager*, const Vector2D&);

    PHLMONITOR findMonitorContainingPoint(const Vector2D& pt) {
        if (!State::monitorState())
            return nullptr;
        for (const auto& m : State::monitorState()->monitors()) {
            if (!m)
                continue;
            if (pt.x >= m->m_position.x && pt.x < m->m_position.x + m->m_size.x &&
                pt.y >= m->m_position.y && pt.y < m->m_position.y + m->m_size.y)
                return m;
        }
        return nullptr;
    }

    bool hasMonitorBelow(const PHLMONITOR& mon) {
        if (!mon || !State::monitorState())
            return false;
        const double mLeft   = mon->m_position.x;
        const double mRight  = mLeft + mon->m_size.x;
        const double mBottom = mon->m_position.y + mon->m_size.y;
        for (const auto& other : State::monitorState()->monitors()) {
            if (!other || other == mon)
                continue;
            const double oLeft  = other->m_position.x;
            const double oRight = oLeft + other->m_size.x;
            const double oTop   = other->m_position.y;
            if (std::abs(oTop - mBottom) > 16.0)
                continue;
            const double overlap = std::min(mRight, oRight) - std::max(mLeft, oLeft);
            if (overlap >= 40.0)
                return true;
        }
        return false;
    }

    bool outputAllowedByBarrier(const std::string& name) {
        if (!g_state || !g_state->config.edgeBarrierOutputs)
            return true;
        const std::string raw = g_state->config.edgeBarrierOutputs->value();
        if (raw.empty() || raw == "[[EMPTY]]")
            return true;

        bool   hasAny = false;
        size_t start  = 0;
        while (start <= raw.size()) {
            const size_t comma = raw.find(',', start);
            std::string  tok   = (comma == std::string::npos) ? raw.substr(start) : raw.substr(start, comma - start);
            const size_t first = tok.find_first_not_of(" \t\r\n");
            if (first != std::string::npos) {
                const size_t last = tok.find_last_not_of(" \t\r\n");
                tok               = tok.substr(first, last - first + 1);
                hasAny            = true;
                if (tok == name)
                    return true;
            }
            if (comma == std::string::npos)
                break;
            start = comma + 1;
        }
        return !hasAny;
    }

    // Physical cursor barrier along the Dock Trigger Zone of a stacked upper
    // monitor's bottom edge: behaves as if there were no monitor below inside
    // the configured blue Dock zone while leaving the green pass-through zone
    // completely free (and always allowing upward return from the lower display).
    void hkPointerMove(Pointer::CPointerManager* self, const Vector2D& delta) {
        if (!g_state || !g_state->pointerMoveHook || !g_state->pointerMoveHook->m_original)
            return;
        auto orig = reinterpret_cast<PointerMoveFn>(g_state->pointerMoveHook->m_original);

        const bool enabled = g_state->config.edgeBarrierEnabled && g_state->config.edgeBarrierEnabled->value();
        const int  mode    = g_state->config.edgeBarrierMode ? static_cast<int>(g_state->config.edgeBarrierMode->value()) : 0;

        if (!self || !enabled || mode <= 0 || delta.y <= 0.0) {
            if (delta.y < -1.0)
                g_state->softEdgePushAccum = 0.0;
            orig(self, delta);
            return;
        }

        // Bypass barrier while any mouse button is held (e.g. dragging a window across monitors).
        const bool dragging = (g_pInputManager && g_pInputManager->hasHeldButtons())
            || (g_layoutManager && g_layoutManager->dragController() && g_layoutManager->dragController()->target());
        if (dragging) {
            g_state->softEdgePushAccum = 0.0;
            orig(self, delta);
            return;
        }

        const auto now = std::chrono::steady_clock::now();
        if (now < g_state->barrierCooldownUntil) {
            orig(self, delta);
            return;
        }

        const Vector2D pos = self->untransformedPosition();
        const auto     MON = findMonitorContainingPoint(pos);
        if (!MON || MON->m_size.x <= 1.0 || !hasMonitorBelow(MON) || !outputAllowedByBarrier(MON->m_name)) {
            g_state->softEdgePushAccum = 0.0;
            orig(self, delta);
            return;
        }

        const double mLeft   = MON->m_position.x;
        const double mWidth  = MON->m_size.x;
        const double mBottom = MON->m_position.y + MON->m_size.y;
        const double wallY   = mBottom - 1.0;

        if (pos.y + delta.y < wallY) {
            if (pos.y < wallY - 8.0)
                g_state->softEdgePushAccum = 0.0;
            orig(self, delta);
            return;
        }

        const double t      = (delta.y > 1e-6) ? std::clamp((wallY - pos.y) / delta.y, 0.0, 1.0) : 0.0;
        const double crossX = pos.x + delta.x * t;
        const double pct    = std::clamp(((crossX - mLeft) / mWidth) * 100.0, 0.0, 100.0);

        const double rawA   = g_state->config.edgeBarrierA ? static_cast<double>(g_state->config.edgeBarrierA->value()) : 30.0;
        const double rawB   = g_state->config.edgeBarrierB ? static_cast<double>(g_state->config.edgeBarrierB->value()) : 70.0;
        const double a      = std::clamp(std::min(rawA, rawB), 0.0, 100.0);
        const double b      = std::clamp(std::max(rawA, rawB), 0.0, 100.0);
        const bool   inside = !g_state->config.edgeBarrierInside || g_state->config.edgeBarrierInside->value();

        const bool inRange = (pct >= a && pct <= b);
        const bool blocked = inside ? inRange : !inRange;

        if (!blocked) {
            g_state->softEdgePushAccum = 0.0;
            orig(self, delta);
            return;
        }

        if (mode == 1) {
            const auto dt = std::chrono::duration_cast<std::chrono::milliseconds>(now - g_state->lastEdgePush).count();
            if (dt > 200 || pos.y < wallY - 8.0)
                g_state->softEdgePushAccum = 0.0;
            g_state->lastEdgePush = now;
            g_state->softEdgePushAccum += delta.y;
            if (g_state->softEdgePushAccum >= 120.0) {
                g_state->softEdgePushAccum    = 0.0;
                g_state->barrierCooldownUntil = now + std::chrono::milliseconds(250);
                // Advance strictly across the seam so high-polling-rate mice (sub-pixel delta.y)
                // never re-trap on the next tick.
                Vector2D breakthrough = delta;
                const double minCross = (mBottom + 1.0) - pos.y;
                if (breakthrough.y < minCross)
                    breakthrough.y = minCross;
                orig(self, breakthrough);
                return;
            }
        }

        Vector2D clamped = delta;
        clamped.y        = std::max(0.0, wallY - pos.y);
        orig(self, clamped);
    }

} // namespace

APICALL EXPORT std::string PLUGIN_API_VERSION() {
    return HYPRLAND_API_VERSION;
}

APICALL EXPORT PLUGIN_DESCRIPTION_INFO PLUGIN_INIT(HANDLE handle) {
    PHANDLE = handle;

    if (std::string{__hyprland_api_get_hash()} != __hyprland_api_get_client_hash()) {
        notifyError("built for a different Hyprland version: run plugins/lume-winanim/build.sh");
        throw std::runtime_error("[lume-winanim] version mismatch");
    }

    g_state      = makeUnique<SState>();
    auto& config = g_state->config;

    config.enabled                 = makeShared<Config::Values::CBoolValue>("plugin:lume_winanim:enabled", "Enable Genie minimize/restore GPU animation", true);
    config.durationMs              = makeShared<Config::Values::CIntValue>("plugin:lume_winanim:duration_ms", "Minimize Genie duration in milliseconds", 260);
    config.curve                   = makeShared<Config::Values::CFloatValue>("plugin:lume_winanim:curve", "Genie funnel curvature multiplier", 0.90F);
    config.grid                    = makeShared<Config::Values::CIntValue>("plugin:lume_winanim:grid", "Deformable mesh subdivision (NxN)", 16);
    config.dockYOffset             = makeShared<Config::Values::CFloatValue>("plugin:lume_winanim:dock_y_offset", "Logical distance from monitor bottom to Dock target", 28.0F);
    config.interceptNativeMinimize = makeShared<Config::Values::CBoolValue>("plugin:lume_winanim:intercept_native_minimize", "Intercept native Wayland/X11 minimize button requests", true);
    config.clampTopbarCeiling      = makeShared<Config::Values::CBoolValue>("plugin:lume_winanim:clamp_topbar_ceiling", "Hard-clamp floating windows below the topbar while dragging/resizing", true);
    config.edgeBarrierEnabled      = makeShared<Config::Values::CBoolValue>("plugin:lume_winanim:edge_barrier_enabled", "Enable bottom-edge cursor barrier inside the Dock trigger zone on stacked monitors", false);
    config.edgeBarrierA            = makeShared<Config::Values::CFloatValue>("plugin:lume_winanim:edge_barrier_a", "Left boundary percentage (0..100) of the inner split-edge zone", 30.0F);
    config.edgeBarrierB            = makeShared<Config::Values::CFloatValue>("plugin:lume_winanim:edge_barrier_b", "Right boundary percentage (0..100) of the inner split-edge zone", 70.0F);
    config.edgeBarrierInside       = makeShared<Config::Values::CBoolValue>("plugin:lume_winanim:edge_barrier_inside", "True = [a..b] blocks cursor for Dock; false = outside [a..b] blocks cursor for Dock", true);
    config.edgeBarrierMode         = makeShared<Config::Values::CIntValue>("plugin:lume_winanim:edge_barrier_mode", "Edge barrier resistance: 0=Off, 1=Soft, 2=Firm (solid wall)", 1);
    config.edgeBarrierOutputs      = makeShared<Config::Values::CStringValue>("plugin:lume_winanim:edge_barrier_outputs", "Comma-separated output names where edge barrier applies (empty = all stacked outputs)", "");

    g_state->gapsOut.bind("general:gaps_out");

    HyprlandAPI::addConfigValueV2(PHANDLE, config.enabled);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.durationMs);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.curve);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.grid);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.dockYOffset);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.interceptNativeMinimize);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.clampTopbarCeiling);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.edgeBarrierEnabled);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.edgeBarrierA);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.edgeBarrierB);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.edgeBarrierInside);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.edgeBarrierMode);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.edgeBarrierOutputs);

    HyprlandAPI::addDispatcherV2(PHANDLE, "lume:minimize", &dispatchMinimize);
    HyprlandAPI::addLuaFunction(PHANDLE, "lume_winanim", "minimize", &luaMinimize);
    HyprlandAPI::addLuaFunction(PHANDLE, "lume_winanim", "has_active_popup", &luaHasActivePopup);

    // Seed workspace tracking & backend stateRequest listeners for windows already open
    for (const auto& w : Desktop::windowState()->windows()) {
        if (w) {
            g_state->inSpecialMin[w.get()] = isSpecialMinWorkspace(w->m_workspace);
            attachStateRequestListener(w);
        }
    }

    auto& events = Event::bus()->m_events;
    auto& on     = g_state->listeners;

    on.emplace_back(events.tick.listen([] { onTick(); }));

    on.emplace_back(events.window.open.listen([](PHLWINDOW w) {
        if (g_state && w) {
            g_state->inSpecialMin[w.get()] = isSpecialMinWorkspace(w->m_workspace);
            attachStateRequestListener(w);
        }
    }));

    on.emplace_back(events.window.moveToWorkspace.listen([](PHLWINDOW w, PHLWORKSPACE ws) {
        onWindowMoveToWorkspace(std::move(w), std::move(ws));
    }));

    on.emplace_back(events.window.minimize.listen([](PHLWINDOW w, bool minimized) {
        if (!g_state || !minimized || !g_state->config.interceptNativeMinimize->value())
            return;
        startMinimizeWindow(w, std::nullopt);
    }));

    // Hook: Advertise XDG_TOPLEVEL_WM_CAPABILITIES_MINIMIZE so Wayland CSD clients
    // (Firefox/GTK3, GTK4, Electron) enable their minimize button.
    for (const auto& m : HyprlandAPI::findFunctionsByName(PHANDLE, "sendWmCapabilities")) {
        if (m.signature == "_ZN12CXdgToplevel18sendWmCapabilitiesEP8wl_array"
            || m.demangled.find("CXdgToplevel::sendWmCapabilities(") != std::string::npos) {
            g_state->sendWmCapsHook = HyprlandAPI::createFunctionHook(PHANDLE, m.address, reinterpret_cast<void*>(&hkSendWmCapabilities));
            if (g_state->sendWmCapsHook && !g_state->sendWmCapsHook->hook()) {
                HyprlandAPI::removeFunctionHook(PHANDLE, g_state->sendWmCapsHook);
                g_state->sendWmCapsHook = nullptr;
            }
            break;
        }
    }

    // Hook: Hard-clamp floating windows below the topbar ceiling inside Layout::ITarget::setPositionGlobal
    // (zero jitter during drag/resize — behaves like a solid screen edge).
    for (const auto& m : HyprlandAPI::findFunctionsByName(PHANDLE, "setPositionGlobal")) {
        if (m.signature == "_ZN6Layout7ITarget17setPositionGlobalERKN9Hyprutils4Math4CBoxEh"
            || m.demangled.find("Layout::ITarget::setPositionGlobal(Hyprutils::Math::CBox const&,") != std::string::npos) {
            g_state->setPosGlobalHook = HyprlandAPI::createFunctionHook(PHANDLE, m.address, reinterpret_cast<void*>(&hkSetPositionGlobal));
            if (g_state->setPosGlobalHook && !g_state->setPosGlobalHook->hook()) {
                HyprlandAPI::removeFunctionHook(PHANDLE, g_state->setPosGlobalHook);
                g_state->setPosGlobalHook = nullptr;
            }
            break;
        }
    }

    // Hook: Physical bottom-edge cursor barrier inside the Dock trigger zone on stacked monitors.
    for (const auto& m : HyprlandAPI::findFunctionsByName(PHANDLE, "move")) {
        if (m.signature == "_ZN7Pointer15CPointerManager4moveERKN9Hyprutils4Math8Vector2DE"
            || m.demangled.find("Pointer::CPointerManager::move(Hyprutils::Math::Vector2D const&)") != std::string::npos) {
            g_state->pointerMoveHook = HyprlandAPI::createFunctionHook(PHANDLE, m.address, reinterpret_cast<void*>(&hkPointerMove));
            if (g_state->pointerMoveHook && !g_state->pointerMoveHook->hook()) {
                HyprlandAPI::removeFunctionHook(PHANDLE, g_state->pointerMoveHook);
                g_state->pointerMoveHook = nullptr;
            }
            break;
        }
    }

    on.emplace_back(events.window.close.listen([](PHLWINDOW w) {
        if (!g_state || !w)
            return;
        setHyprOverrides(w, false);
        g_state->inSpecialMin.erase(w.get());
        g_state->savedTargetLocal.erase(w.get());
        g_state->stateReqListeners.erase(w.get());
    }));

    on.emplace_back(events.window.destroy.listen([](PHLWINDOWREF wref) {
        if (!g_state)
            return;
        if (const auto W = wref.lock()) {
            setHyprOverrides(W, false);
            g_state->inSpecialMin.erase(W.get());
            g_state->savedTargetLocal.erase(W.get());
            g_state->stateReqListeners.erase(W.get());
        }
    }));

    return {"lume-winanim", "LumeOS GPU Genie minimize/restore window transformer", "LumeOS", "1.2"};
}

APICALL EXPORT void PLUGIN_EXIT() {
    if (!g_state)
        return;

    g_state->listeners.clear();
    g_state->stateReqListeners.clear();
    if (g_state->sendWmCapsHook) {
        HyprlandAPI::removeFunctionHook(PHANDLE, g_state->sendWmCapsHook);
        g_state->sendWmCapsHook = nullptr;
    }
    if (g_state->setPosGlobalHook) {
        HyprlandAPI::removeFunctionHook(PHANDLE, g_state->setPosGlobalHook);
        g_state->setPosGlobalHook = nullptr;
    }
    if (g_state->pointerMoveHook) {
        HyprlandAPI::removeFunctionHook(PHANDLE, g_state->pointerMoveHook);
        g_state->pointerMoveHook = nullptr;
    }
    if (g_state->parkIdle) {
        wl_event_source_remove(g_state->parkIdle);
        g_state->parkIdle = nullptr;
    }
    g_state->pendingParks.clear();

    HyprlandAPI::removeDispatcher(PHANDLE, "lume:minimize");
    HyprlandAPI::removeLuaFunction(PHANDLE, "lume_winanim", "minimize");
    HyprlandAPI::removeLuaFunction(PHANDLE, "lume_winanim", "has_active_popup");

    // Remove every transformer and restore Hyprland rule overrides before unloading the .so
    if (Desktop::windowState()) {
        for (const auto& w : Desktop::windowState()->windows()) {
            if (!w)
                continue;
            setHyprOverrides(w, false);
            if (auto& list = w->effects().transformers()) {
                if (auto* tf = list->get<CGenieTransformer>())
                    tf->deactivate();
                list->removeInactive();
            }
        }
    }

    g_state.reset();
}
