// lume-decor: window decoration enhancements for Hyprland (physical-pixel borders, groupbar icons, menu button).
//
//  1. Borda em pixels físicos. O Hyprland multiplica general:border_size pela
//     escala do monitor (2 vira 3 px em 1.5x). Aqui border_size vale em pixels da
//     tela: cada janela recebe, na prioridade PRIORITY_LAYOUT (abaixo das regras
//     de workspace e de janela, que continuam ganhando), o valor lógico que dá
//     essa espessura no monitor dela.
//  2. Ícone do app em cada aba do groupbar, e o arredondamento das abas na escala do
//     monitor (o Hyprland usa gradient_rounding em pixels físicos).
//  3. Botão ⌄ no fim do groupbar, por mouse ou toque, que dispara um atalho
//     global (o menu do grupo, desenhado pelo shell). Toque numa aba troca de aba.
//
// 2 e 3 usam dois hooks em CHyprGroupBarDecoration (draw e onInputOnDeco). Se um
// símbolo sumir numa versão nova, o plugin carrega sem essa parte e avisa.

#include <algorithm>
#include <any>
#include <cmath>
#include <numbers>
#include <string>
#include <unordered_map>
#include <vector>

#include <cairo/cairo.h>
#include <linux/input-event-codes.h>

#include <hyprgraphics/image/Image.hpp>

// Os membros do groupbar são privados e não há acessores. Todos os cabeçalhos que
// ele inclui entram antes, para o define só alcançar a classe dele.
#include <hyprland/src/devices/IPointer.hpp>
#include <hyprland/src/helpers/memory/Memory.hpp>
#include <hyprland/src/render/Texture.hpp>
#include <hyprland/src/render/decorations/IHyprWindowDecoration.hpp>
#define private public
#include <hyprland/src/render/decorations/CHyprGroupBarDecoration.hpp>
#undef private

#include <hyprland/src/Compositor.hpp>
#include <hyprland/src/config/ConfigValue.hpp>
#include <hyprland/src/config/shared/actions/ConfigActions.hpp>
#include <hyprland/src/config/shared/complex/ComplexDataTypes.hpp>
#include <hyprland/src/config/values/types/BoolValue.hpp>
#include <hyprland/src/config/values/types/FloatValue.hpp>
#include <hyprland/src/config/values/types/IntValue.hpp>
#include <hyprland/src/config/values/types/StringValue.hpp>
#include <hyprland/src/desktop/rule/windowRule/WindowRuleApplicator.hpp>
#include <hyprland/src/desktop/state/FocusState.hpp>
#include <hyprland/src/desktop/state/ViewHitTester.hpp>
#include <hyprland/src/desktop/state/ViewState.hpp>
#include <hyprland/src/desktop/state/WindowState.hpp>
#include <hyprland/src/desktop/view/Group.hpp>
#include <hyprland/src/desktop/view/window/Window.hpp>
#include <hyprland/src/desktop/view/window/WindowGroupMembership.hpp>
#include <hyprland/src/desktop/view/window/WindowMetadata.hpp>
#include <hyprland/src/desktop/view/window/WindowPresentation.hpp>
#include <hyprland/src/devices/ITouch.hpp>
#include <hyprland/src/event/EventBus.hpp>
#include <hyprland/src/layout/space/Space.hpp>
#include <hyprland/src/managers/SessionLockManager.hpp>
#include <hyprland/protocols/wlr-layer-shell-unstable-v1.hpp>
#include <hyprland/src/output/Monitor.hpp>
#include <hyprland/src/plugins/HookSystem.hpp>
#include <hyprland/src/plugins/PluginAPI.hpp>
#include <hyprland/src/render/Renderer.hpp>
#include <hyprland/src/render/WindowRenderPresentation.hpp>
#include <hyprland/src/render/pass/RectPassElement.hpp>
#include <hyprland/src/render/pass/TexPassElement.hpp>
#include <hyprland/src/state/MonitorState.hpp>

extern "C" {
#include <lauxlib.h>
#include <lua.h>
}

#include "icons.hpp"

using Render::ITexture;

inline HANDLE PHANDLE = nullptr;

typedef void (*origDraw)(CHyprGroupBarDecoration*, Render::CRenderContext&, PHLMONITOR, float const&, const Render::SWindowRenderPresentation&);
typedef bool (*origInput)(CHyprGroupBarDecoration*, const eInputType, const Vector2D&, std::any);

struct SState {
    struct {
        SP<Config::Values::CBoolValue>   borderPhysical, icons;
        SP<Config::Values::CIntValue>    iconSize, iconPadding;
        SP<Config::Values::CFloatValue>  iconInactiveOpacity;
        SP<Config::Values::CStringValue> iconOverrides, menuShortcut;
    } config;

    CFunctionHook*                                drawHook  = nullptr;
    CFunctionHook*                                inputHook = nullptr;

    std::unordered_map<std::string, SP<ITexture>> textures;

    // general:border_size visto no último quadro: o `hyprctl eval` do shell muda a
    // opção sem recarregar a config, e nenhum evento avisa.
    Config::INTEGER                  seenBorderSize = -1;
    wl_event_source*                 idle           = nullptr;

    CBox                             menuAnchor; // o último ⌄ acionado, em coordenadas globais
    std::vector<int32_t>             heldTouches;

    std::vector<CHyprSignalListener> listeners;
};

static UP<SState> g_state;

constexpr Config::INTEGER ICON_TITLE_GAP = 6;

// ── borda ──────────────────────────────────────────────────────────────────

// O valor lógico inteiro cuja espessura desenhada, round(valor * escala), fica mais
// perto de `px`. Em 1.5x: 2 px -> 1, 3 px -> 2. Nem todo valor existe (1 px em 1.5x
// vira 2), porque o Hyprland só aceita bordas lógicas inteiras.
static Config::INTEGER logicalBorder(Config::INTEGER px, float scale) {
    if (px <= 0 || scale <= 0)
        return std::max<Config::INTEGER>(px, 0);

    Config::INTEGER best = 1;
    long            diff = -1;
    for (Config::INTEGER v = 1; v <= std::max<Config::INTEGER>(1, std::ceil(px / scale) + 1); ++v) {
        const long D = std::labs(std::lround(v * scale) - px);
        if (diff < 0 || D < diff) {
            best = v;
            diff = D;
        }
    }
    return best;
}

// true se a borda da janela mudou
static bool applyBorder(const PHLWINDOW& w, bool enable) {
    static auto PBORDERSIZE = CConfigValue<Config::INTEGER>("general:border_size");

    if (!w || !w->m_ruleApplicator)
        return false;

    const auto MONITOR = w->m_monitor.lock();
    const auto BEFORE  = w->presentation().borderSize();

    if (enable && MONITOR)
        w->m_ruleApplicator->borderSize().set(logicalBorder(*PBORDERSIZE, MONITOR->m_scale), Desktop::Types::PRIORITY_LAYOUT);
    else
        w->m_ruleApplicator->borderSize().unset(Desktop::Types::PRIORITY_LAYOUT);

    w->presentation().invalidateBorderSize();
    if (w->presentation().borderSize() == BEFORE)
        return false;

    w->presentation().updateDecorations();
    return true;
}

static void applyAllBorders(bool enable) {
    bool changed = false;
    for (const auto& w : Desktop::windowState()->windows())
        changed = applyBorder(w, enable) || changed;

    if (!changed)
        return;

    for (const auto& m : State::monitorState()->monitors()) {
        if (!m)
            continue;
        if (m->m_activeWorkspace)
            m->m_activeWorkspace->space()->recalculate();
        g_pHyprRenderer->damageMonitor(m);
    }
}

static void onIdle(void*) {
    g_state->idle = nullptr;
    applyAllBorders(g_state->config.borderPhysical->value());
}

// Fora do evento que disparou: quando ele chega, o monitor ou o layout da janela
// ainda pode não ter assentado. A fonte é guardada para o PLUGIN_EXIT a remover.
static void scheduleBorders() {
    if (!g_state->idle)
        g_state->idle = wl_event_loop_add_idle(g_pCompositor->m_wlEventLoop, onIdle, nullptr);
}

// ── groupbar ───────────────────────────────────────────────────────────────

struct SBarMetrics {
    double height  = 0; // altura de uma aba, e o diâmetro do ⌄
    double gap     = 0;
    double outer   = 0;
    bool   stacked = false;
};

static SBarMetrics metrics() {
    static auto PHEIGHT  = CConfigValue<Config::INTEGER>("group:groupbar:height");
    static auto PINNER   = CConfigValue<Config::INTEGER>("group:groupbar:gaps_in");
    static auto POUTER   = CConfigValue<Config::INTEGER>("group:groupbar:gaps_out");
    static auto PSTACKED = CConfigValue<Config::INTEGER>("group:groupbar:stacked");
    return {.height = sc<double>(*PHEIGHT), .gap = sc<double>(*PINNER), .outer = sc<double>(*POUTER), .stacked = *PSTACKED != 0};
}

// Largura que o ⌄ tira das abas; 0 quando ele não aparece.
static double menuWidth(const CHyprGroupBarDecoration* deco) {
    const auto M = metrics();
    if (!g_state->inputHook || g_state->config.menuShortcut->value().empty() || M.stacked || M.height < 8)
        return 0;
    const double W = M.height + M.gap;
    return deco->m_assignedBox.w >= W * 4 ? W : 0;
}

// As abas e o ⌄ na vertical: o mesmo cálculo do draw original, sem a linha indicadora.
static double tabTop(const CBox& bar) {
    static auto PGAP    = CConfigValue<Config::INTEGER>("group:groupbar:indicator_gap");
    static auto PHEIGHT = CConfigValue<Config::INTEGER>("group:groupbar:indicator_height");
    const auto  M       = metrics();
    return bar.y + bar.h - M.outer - *PHEIGHT - *PGAP - M.height;
}

// Imagem centrada num quadrado de px × px. Reduzida no cairo, com filtro bom, para a
// textura sair 1:1 na tela.
static SP<ITexture> squareTexture(cairo_surface_t* source, int px) {
    const double W = cairo_image_surface_get_width(source), H = cairo_image_surface_get_height(source);
    if (W < 1 || H < 1)
        return nullptr;

    const auto   SURFACE = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, px, px);
    const auto   CR      = cairo_create(SURFACE);
    const double SCALE   = px / std::max(W, H);
    cairo_translate(CR, (px - W * SCALE) / 2, (px - H * SCALE) / 2);
    cairo_scale(CR, SCALE, SCALE);
    cairo_set_source_surface(CR, source, 0, 0);
    cairo_pattern_set_filter(cairo_get_source(CR), CAIRO_FILTER_BEST);
    cairo_paint(CR);
    cairo_surface_flush(SURFACE);
    auto tex = g_pHyprRenderer->createTexture(SURFACE);
    cairo_destroy(CR);
    cairo_surface_destroy(SURFACE);
    return tex;
}

// nullptr também fica em cache: uma classe sem ícone não volta ao disco a cada quadro.
static SP<ITexture> iconTexture(const std::string& appID, int px) {
    const auto KEY = std::format("{}|{}", appID, px);
    if (const auto IT = g_state->textures.find(KEY); IT != g_state->textures.end())
        return IT->second;

    SP<ITexture> tex;
    try {
        if (const auto PATH = Icons::pathForClass(appID, px); !PATH.empty()) {
            Hyprgraphics::CImage image(PATH, Vector2D{sc<double>(px), sc<double>(px)});
            if (image.success() && image.cairoSurface())
                tex = squareTexture(image.cairoSurface()->cairo(), px);
            else
                LOG(Log::WARN, "[lume-decor] {}: {}", PATH, image.getError());
        }
    } catch (const std::exception& e) { LOG(Log::WARN, "[lume-decor] icon for {}: {}", appID, e.what()); }

    g_state->textures[KEY] = tex;
    return tex;
}

static SP<ITexture> chevronTexture(int px, const CHyprColor& color) {
    const auto KEY = std::format("\n{}|{:x}", px, color.getAsHex());
    if (const auto IT = g_state->textures.find(KEY); IT != g_state->textures.end())
        return IT->second;

    const auto SURFACE = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, px, px);
    const auto CR      = cairo_create(SURFACE);
    cairo_set_source_rgba(CR, color.r, color.g, color.b, color.a);
    cairo_set_line_width(CR, px * 0.068);
    cairo_set_line_cap(CR, CAIRO_LINE_CAP_ROUND);
    cairo_set_line_join(CR, CAIRO_LINE_JOIN_ROUND);
    cairo_move_to(CR, px * 0.34, px * 0.44);
    cairo_line_to(CR, px * 0.50, px * 0.60);
    cairo_line_to(CR, px * 0.66, px * 0.44);
    cairo_stroke(CR);
    cairo_surface_flush(SURFACE);
    auto tex = g_pHyprRenderer->createTexture(SURFACE);
    cairo_destroy(CR);
    cairo_surface_destroy(SURFACE);

    g_state->textures[KEY] = tex;
    return tex;
}

static void drawIcons(CHyprGroupBarDecoration* deco, Render::CRenderContext& ctx, const PHLMONITOR& monitor, float a, const Vector2D& origin, const CBox& bar) {
    const auto   M       = metrics();
    const double SCALE   = monitor->m_scale;
    const double SIZE    = std::min<double>(g_state->config.iconSize->value(), M.height);
    const double PADDING = g_state->config.iconPadding->value();
    const int    PX      = std::lround(SIZE * SCALE);
    const int    COUNT   = deco->m_dwGroupMembers.size();

    if (PX < 4 || deco->m_barWidth < SIZE + PADDING * 2)
        return;

    for (int i = 0; i < COUNT; ++i) {
        const auto WINDOW = deco->m_dwGroupMembers[M.stacked ? COUNT - i - 1 : i].lock();
        if (!WINDOW)
            continue;

        const auto TEX = iconTexture(WINDOW->metadata().appID(), PX);
        if (!TEX || !TEX->ok())
            continue;

        const double                  X = M.stacked ? 0 : i * (deco->m_barWidth + M.gap);
        const double                  Y = M.stacked ? -i * (M.height + M.outer) : 0;

        CTexPassElement::SRenderData data;
        data.tex = TEX;
        data.box = CBox{std::round((origin.x + bar.x + X + PADDING) * SCALE), std::round((origin.y + tabTop(bar) + Y + (M.height - SIZE) / 2) * SCALE), sc<double>(PX),
                        sc<double>(PX)};
        data.a   = a * (WINDOW == Desktop::focusState()->window() ? 1.F : sc<float>(g_state->config.iconInactiveOpacity->value()));
        g_pHyprRenderer->addPassElement(ctx, makeUnique<CTexPassElement>(std::move(data)));
    }
}

static void drawMenuButton(Render::CRenderContext& ctx, const PHLMONITOR& monitor, float a, const Vector2D& origin, const CBox& bar,
                           const Render::SWindowRenderPresentation& presentation) {
    static auto  PINACTIVE = CConfigValue<Config::IComplexConfigValue>("group:groupbar:col.inactive");
    static auto  PTEXT     = CConfigValue<Config::INTEGER>("group:groupbar:text_color");

    const auto   M     = metrics();
    const double SCALE = monitor->m_scale;
    const int    PX    = std::lround(M.height * SCALE);
    const CBox   BOX   = {std::round((origin.x + bar.x + bar.w - M.height) * SCALE), std::round((origin.y + tabTop(bar)) * SCALE), sc<double>(PX), sc<double>(PX)};

    const auto*  COLORS = sc<Config::CGradientValueData*>(PINACTIVE.ptr());
    if (COLORS && !COLORS->m_colors.empty()) {
        CRectPassElement::SRectData rect;
        rect.box                   = BOX;
        rect.color                 = COLORS->m_colors[0];
        rect.color.a *= a;
        rect.round                 = PX / 2;
        rect.roundingPower         = 2.F;
        rect.workspacePresentation = presentation;
        g_pHyprRenderer->addPassElement(ctx, makeUnique<CRectPassElement>(rect));
    }

    if (const auto TEX = chevronTexture(PX, CHyprColor(*PTEXT)); TEX && TEX->ok()) {
        CTexPassElement::SRenderData data;
        data.tex = TEX;
        data.box = BOX;
        data.a   = a;
        g_pHyprRenderer->addPassElement(ctx, makeUnique<CTexPassElement>(std::move(data)));
    }
}

static void hkDraw(CHyprGroupBarDecoration* self, Render::CRenderContext& ctx, PHLMONITOR monitor, float const& a, const Render::SWindowRenderPresentation& presentation) {
    const auto ORIGINAL = (origDraw)g_state->drawHook->m_original;
    const auto MENU     = menuWidth(self);
    const auto WIDTH    = self->m_assignedBox.w;

    static auto PPADDING  = CConfigValue<Config::INTEGER>("group:groupbar:text_padding");
    static auto PROUNDING = CConfigValue<Config::INTEGER>("group:groupbar:gradient_rounding");
    const auto  PADDING   = *PPADDING;
    const auto  ROUNDING  = *PROUNDING;

    // Só durante o desenho original, que é quem lê estes valores:
    //  - a barra é mais estreita, para caber o ⌄. Ele guarda a largura das abas em
    //    m_barWidth, e é ela que o clique usa, então tudo continua batendo;
    //  - o text_padding sobe para o título não entrar no ícone (a opção para em 22);
    //  - o gradient_rounding acompanha a escala: o Hyprland o usa em pixels físicos, e em
    //    1.5x a pílula perdia o arredondamento.
    if (g_state->config.icons->value())
        *PPADDING.ptr() = std::max(PADDING, g_state->config.iconPadding->value() + g_state->config.iconSize->value() + ICON_TITLE_GAP);
    if (monitor)
        *PROUNDING.ptr() = std::lround(std::min<double>(ROUNDING, metrics().height / 2) * monitor->m_scale);
    self->m_assignedBox.w = WIDTH - MENU;
    ORIGINAL(self, ctx, monitor, a, presentation);
    self->m_assignedBox.w = WIDTH;
    *PROUNDING.ptr()      = ROUNDING;
    *PPADDING.ptr()       = PADDING;

    if (!monitor || !self->m_window || !self->visible())
        return;

    const auto     BAR    = self->assignedBoxGlobal(presentation);
    const Vector2D ORIGIN = presentation.floatingOffset - monitor->m_position;

    if (g_state->config.icons->value())
        drawIcons(self, ctx, monitor, a, ORIGIN, BAR);
    if (MENU > 0)
        drawMenuButton(ctx, monitor, a, ORIGIN, BAR, presentation);
}

static void openMenu(CHyprGroupBarDecoration* deco) {
    const auto WINDOW = deco->m_window.lock();
    if (!WINDOW)
        return;

    const auto M        = metrics();
    const auto BAR      = deco->assignedBoxGlobal();
    g_state->menuAnchor = {BAR.x + BAR.w - M.height, tabTop(BAR), M.height, M.height};

    // o menu age na janela focada
    if (!Desktop::focusState()->isWindowActive(WINDOW))
        Desktop::focusState()->rawWindowFocus(WINDOW, Desktop::FOCUS_REASON_CLICK);

    // `global` manda "apertado" ou "solto" conforme o bind em curso, e aqui não há bind
    auto&      pressed = Config::Actions::state()->m_passPressed;
    const auto BEFORE  = pressed;
    const auto NAME    = g_state->config.menuShortcut->value();
    pressed            = 1;
    (void)Config::Actions::global(NAME);
    pressed = 0;
    (void)Config::Actions::global(NAME);
    pressed = BEFORE;
}

static bool hkInput(CHyprGroupBarDecoration* self, const eInputType type, const Vector2D& pos, std::any data) {
    const auto ORIGINAL = (origInput)g_state->inputHook->m_original;
    const auto MENU     = self->m_window ? menuWidth(self) : 0;
    const auto BAR      = MENU > 0 ? self->assignedBoxGlobal() : CBox{};

    if (MENU <= 0 || pos.x < BAR.x + BAR.w - MENU)
        return ORIGINAL(self, type, pos, std::move(data));

    // Em cima do ⌄ o original calcularia uma aba que não existe.
    switch (type) {
        case INPUT_TYPE_BUTTON: {
            const auto E = std::any_cast<const IPointer::SButtonEvent&>(data);
            if (E.button == BTN_LEFT && E.state == WL_POINTER_BUTTON_STATE_PRESSED)
                openMenu(self);
            return true;
        }
        case INPUT_TYPE_DRAG_START: return false;
        // soltar uma janela ali a põe no fim do grupo, como na última aba
        case INPUT_TYPE_DRAG_END: return ORIGINAL(self, type, Vector2D{BAR.x + BAR.w - MENU - 1, pos.y}, std::move(data));
        default: return ORIGINAL(self, type, pos, std::move(data));
    }
}

// ── toque ──────────────────────────────────────────────────────────────────

// O Hyprland só entrega toque a superfícies, nunca a decorações: sem isto nem as abas
// nem o ⌄ respondem ao dedo. A conta da posição é a do CInputManager::onTouchDown.
static void onTouchDown(const ITouch::SDownEvent& e, Event::SCallbackInfo& info) {
    if (info.cancelled || !g_state->inputHook || !e.device || (g_pSessionLockManager && g_pSessionLockManager->isSessionLocked()))
        return;

    PHLMONITOR monitor;
    if (!e.device->m_boundOutput.empty())
        monitor = State::monitorState()->query().name(e.device->m_boundOutput).run();
    if (!monitor)
        monitor = Desktop::focusState()->monitor();
    if (!monitor)
        return;

    const Vector2D              POS = monitor->m_position + e.pos * monitor->m_size;

    Desktop::CViewHitTester     hit{*Desktop::viewState()};
    Vector2D                    local;
    PHLLS                       layer;
    for (const auto LEVEL : {ZWLR_LAYER_SHELL_V1_LAYER_OVERLAY, ZWLR_LAYER_SHELL_V1_LAYER_TOP}) {
        hit.layerSurfaceAt(POS, &monitor->m_layerSurfaceLayers[LEVEL], &local, &layer);
        if (layer)
            return;
    }

    const auto WINDOW = hit.windowAt(POS, Desktop::View::RESERVED_EXTENTS | Desktop::View::INPUT_EXTENTS | Desktop::View::ALLOW_FLOATING);
    if (!WINDOW || !WINDOW->grouping().group())
        return;

    const auto DECO = WINDOW->presentation().decoration(DECORATION_GROUPBAR);
    if (!DECO)
        return;
    auto* const BAR = sc<CHyprGroupBarDecoration*>(DECO.get());
    if (!BAR->visible() || !BAR->assignedBoxGlobal().containsPoint(POS))
        return;

    info.cancelled = true;
    g_state->heldTouches.emplace_back(e.touchID);
    BAR->onInputOnDeco(INPUT_TYPE_BUTTON, POS, IPointer::SButtonEvent{.timeMs = e.timeMs, .button = BTN_LEFT, .state = WL_POINTER_BUTTON_STATE_PRESSED});
}

// ── Lua ────────────────────────────────────────────────────────────────────

// hl.plugin.lume_decor.menu_anchor() -> x, y, width, height of the last triggered group menu button
// (coordenadas globais), ou nada. O shell abre o menu ali: no toque o cursor não anda.
static int luaMenuAnchor(lua_State* L) {
    const auto& BOX = g_state->menuAnchor;
    if (BOX.w <= 0)
        return 0;
    for (const double V : {BOX.x, BOX.y, BOX.w, BOX.h})
        lua_pushnumber(L, V);
    return 4;
}

// ── carga ──────────────────────────────────────────────────────────────────

static void notifyError(const std::string& text) {
    HyprlandAPI::addNotification(PHANDLE, "[lume-decor] " + text, CHyprColor{1.0, 0.6, 0.2, 1.0}, 8000);
}

// Pelo nome completo: uma função renomeada ou com outra assinatura não é interceptada.
static CFunctionHook* hookExact(const std::string& name, const std::string& demangledStart, const void* destination) {
    for (const auto& fn : HyprlandAPI::findFunctionsByName(PHANDLE, name)) {
        if (!fn.demangled.starts_with(demangledStart))
            continue;
        auto* const HOOK = HyprlandAPI::createFunctionHook(PHANDLE, fn.address, destination);
        return HOOK && HOOK->hook() ? HOOK : nullptr;
    }
    return nullptr;
}

static void onConfigReloaded() {
    g_state->textures.clear();
    Icons::reset(g_state->config.iconOverrides->value());
    scheduleBorders();
}

APICALL EXPORT std::string PLUGIN_API_VERSION() {
    return HYPRLAND_API_VERSION;
}

APICALL EXPORT PLUGIN_DESCRIPTION_INFO PLUGIN_INIT(HANDLE handle) {
    PHANDLE = handle;

    if (std::string{__hyprland_api_get_hash()} != __hyprland_api_get_client_hash()) {
        notifyError("built for a different Hyprland version: run plugins/lume-decor/build.sh");
        throw std::runtime_error("[lume-decor] version mismatch");
    }

    g_state      = makeUnique<SState>();
    auto& config = g_state->config;

    config.borderPhysical = makeShared<Config::Values::CBoolValue>("plugin:lume_decor:border_physical", "Draw general:border_size in physical pixels on every monitor", true);
    config.icons          = makeShared<Config::Values::CBoolValue>("plugin:lume_decor:icons", "Draw the app icon on every groupbar tab", true);
    config.iconSize       = makeShared<Config::Values::CIntValue>("plugin:lume_decor:icon_size", "Size of the tab icon", 16);
    config.iconPadding    = makeShared<Config::Values::CIntValue>("plugin:lume_decor:icon_padding", "Space between the tab's left end and its icon", 9);
    config.iconInactiveOpacity =
        makeShared<Config::Values::CFloatValue>("plugin:lume_decor:icon_inactive_opacity", "Opacity of the icon on the tabs without focus", 0.75F);
    config.iconOverrides = makeShared<Config::Values::CStringValue>("plugin:lume_decor:icon_overrides", "class=icon;class=icon, classes in lowercase", "");
    config.menuShortcut =
        makeShared<Config::Values::CStringValue>("plugin:lume_decor:menu_shortcut", "Global shortcut (appid:name) fired by the groupbar's menu button; empty hides it", "");

    HyprlandAPI::addConfigValueV2(PHANDLE, config.borderPhysical);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.icons);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.iconSize);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.iconPadding);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.iconInactiveOpacity);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.iconOverrides);
    HyprlandAPI::addConfigValueV2(PHANDLE, config.menuShortcut);
    HyprlandAPI::addLuaFunction(PHANDLE, "lume_decor", "menu_anchor", ::luaMenuAnchor);

    g_state->drawHook = hookExact("draw", "CHyprGroupBarDecoration::draw(", (void*)::hkDraw);
    if (g_state->drawHook)
        g_state->inputHook = hookExact("onInputOnDeco", "CHyprGroupBarDecoration::onInputOnDeco(", (void*)::hkInput);
    if (!g_state->drawHook || !g_state->inputHook)
        notifyError("não consegui interceptar o groupbar: abas sem ícone ou sem o botão de menu");

    auto& events = Event::bus()->m_events;
    auto& on     = g_state->listeners;
    on.emplace_back(events.config.reloaded.listen([] { onConfigReloaded(); }));
    on.emplace_back(events.window.open.listen([](PHLWINDOW w) {
        applyBorder(w, g_state->config.borderPhysical->value());
        scheduleBorders();
    }));
    on.emplace_back(events.window.moveToWorkspace.listen([](PHLWINDOW, PHLWORKSPACE) { scheduleBorders(); }));
    on.emplace_back(events.workspace.moveToMonitor.listen([](PHLWORKSPACE, PHLMONITOR) { scheduleBorders(); }));
    on.emplace_back(events.monitor.layoutChanged.listen([] { scheduleBorders(); }));
    on.emplace_back(events.render.pre.listen([](PHLMONITOR) {
        static auto PBORDERSIZE = CConfigValue<Config::INTEGER>("general:border_size");
        if (*PBORDERSIZE == g_state->seenBorderSize)
            return;
        g_state->seenBorderSize = *PBORDERSIZE;
        scheduleBorders();
    }));
    on.emplace_back(events.input.touch.down.listen([](ITouch::SDownEvent e, Event::SCallbackInfo& info) { onTouchDown(e, info); }));
    on.emplace_back(events.input.touch.up.listen([](ITouch::SUpEvent e, Event::SCallbackInfo& info) {
        if (std::erase(g_state->heldTouches, e.touchID) > 0)
            info.cancelled = true;
    }));
    on.emplace_back(events.input.touch.motion.listen([](ITouch::SMotionEvent e, Event::SCallbackInfo& info) {
        if (std::ranges::contains(g_state->heldTouches, e.touchID))
            info.cancelled = true;
    }));
    on.emplace_back(events.input.touch.cancel.listen([](ITouch::SCancelEvent e, Event::SCallbackInfo&) { std::erase(g_state->heldTouches, e.touchID); }));

    // O Hyprland recarrega a config logo depois desta função, e o reload aplica tudo.
    return {"lume-decor", "Physical-pixel borders, app icons and a menu button on the groupbar", "LumeOS", "1.0"};
}

APICALL EXPORT void PLUGIN_EXIT() {
    if (!g_state)
        return;
    g_state->listeners.clear();
    if (g_state->idle)
        wl_event_source_remove(g_state->idle);
    g_state->idle = nullptr;
    // Os hooks saem antes do estado que eles leem.
    for (auto* hook : {g_state->drawHook, g_state->inputHook}) {
        if (hook)
            HyprlandAPI::removeFunctionHook(PHANDLE, hook);
    }
    if (g_pCompositor->m_isShuttingDown) {
        // Bug do Hyprland 0.57.2, sem plugin nenhum: sair com um grupo aberto dá SIGSEGV em
        // ~CGroup, chamado do destrutor da última janela. Desfeitos antes, ele sai limpo.
        const auto GROUPS = Desktop::View::groups(); // cópia: destroy() mexe na lista
        for (const auto& weak : GROUPS) {
            if (const auto GROUP = weak.lock())
                GROUP->destroy();
        }
    } else
        applyAllBorders(false);
    g_state.reset();
}
