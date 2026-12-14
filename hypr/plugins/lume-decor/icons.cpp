#include "icons.hpp"

#include <algorithm>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <limits>
#include <optional>
#include <unordered_map>
#include <unordered_set>
#include <vector>

namespace fs = std::filesystem;

// Roda dentro do compositor: todo acesso a disco usa std::error_code ou streams
// que não lançam, e o resultado fica em cache até o próximo reload da config.
namespace {
    struct SThemeDir {
        std::string path;
        int         size     = 0;
        bool        scalable = false;
    };

    struct STheme {
        std::vector<fs::path>    roots; // a mesma pasta de tema pode existir em mais de uma base
        std::vector<SThemeDir>   dirs;
        std::vector<std::string> inherits;
    };

    struct SState {
        bool                                         loaded = false;
        std::vector<fs::path>                        dataDirs;
        std::vector<STheme>                          themes;         // na ordem de busca
        std::unordered_map<std::string, std::string> byWMClass;      // StartupWMClass -> Icon
        std::unordered_map<std::string, std::string> byID;           // id do .desktop -> Icon
        std::unordered_map<std::string, std::string> byIDTail;       // org.kde.dolphin -> dolphin
        std::unordered_map<std::string, std::string> overrides;
    } state;

    std::string lower(std::string s) {
        std::ranges::transform(s, s.begin(), [](unsigned char c) { return std::tolower(c); });
        return s;
    }

    std::string_view trim(std::string_view s) {
        const auto A = s.find_first_not_of(" \t\r");
        if (A == std::string_view::npos)
            return {};
        return s.substr(A, s.find_last_not_of(" \t\r") - A + 1);
    }

    std::vector<std::string> split(std::string_view s, char sep) {
        std::vector<std::string> out;
        while (!s.empty()) {
            const auto POS  = s.find(sep);
            const auto PART = trim(s.substr(0, POS));
            if (!PART.empty())
                out.emplace_back(PART);
            if (POS == std::string_view::npos)
                break;
            s.remove_prefix(POS + 1);
        }
        return out;
    }

    // Chama fn(seção, chave, valor) para cada linha de um arquivo estilo INI.
    template <typename F>
    bool readIni(const fs::path& path, F&& fn) {
        std::ifstream file(path);
        if (!file)
            return false;

        std::string line, section;
        while (std::getline(file, line)) {
            const auto L = trim(line);
            if (L.empty() || L.front() == '#' || L.front() == ';')
                continue;
            if (L.front() == '[') {
                section = std::string{L.substr(1, L.find(']') - 1)};
                continue;
            }
            const auto EQ = L.find('=');
            if (EQ != std::string_view::npos)
                fn(section, trim(L.substr(0, EQ)), trim(L.substr(EQ + 1)));
        }
        return true;
    }

    int toInt(std::string_view s) {
        return std::atoi(std::string{s}.c_str());
    }

    bool isFile(const fs::path& p) {
        std::error_code ec;
        return fs::is_regular_file(p, ec);
    }

    std::string home() {
        const char* H = std::getenv("HOME");
        return H ? H : "";
    }

    std::vector<fs::path> dataDirs() {
        std::vector<fs::path> out;
        const char*           DATAHOME = std::getenv("XDG_DATA_HOME");
        out.emplace_back(DATAHOME && *DATAHOME ? fs::path{DATAHOME} : fs::path{home()} / ".local/share");

        const char* DIRS = std::getenv("XDG_DATA_DIRS");
        for (const auto& d : split(DIRS && *DIRS ? DIRS : "/usr/local/share:/usr/share", ':')) {
            if (std::ranges::find(out, fs::path{d}) == out.end())
                out.emplace_back(d);
        }
        if (std::ranges::find(out, fs::path{"/usr/share"}) == out.end())
            out.emplace_back("/usr/share");
        return out;
    }

    // O toggle-theme grava aqui a variante clara/escura antes de recarregar o Hyprland.
    std::string currentTheme() {
        std::string theme = "hicolor";
        readIni(fs::path{home()} / ".config/gtk-3.0/settings.ini", [&](const auto&, std::string_view key, std::string_view value) {
            if (key == "gtk-icon-theme-name")
                theme = std::string{value};
        });
        return theme;
    }

    void loadTheme(const std::string& name, std::unordered_set<std::string>& seen) {
        if (name.empty() || name.contains('/') || !seen.insert(name).second)
            return;

        STheme theme;
        bool   indexed = false;
        for (const auto& base : state.dataDirs) {
            const auto      ROOT = base / "icons" / name;
            std::error_code ec;
            if (!fs::is_directory(ROOT, ec))
                continue;
            theme.roots.emplace_back(ROOT);
            if (indexed)
                continue;

            std::vector<std::string>                   order;
            std::unordered_map<std::string, SThemeDir> sections;
            indexed = readIni(ROOT / "index.theme", [&](const std::string& section, std::string_view key, std::string_view value) {
                if (section == "Icon Theme") {
                    if (key == "Inherits")
                        theme.inherits = split(value, ',');
                    else if (key == "Directories" || key == "ScaledDirectories") {
                        for (auto& d : split(value, ','))
                            order.emplace_back(std::move(d));
                    }
                    return;
                }
                auto& dir = sections[section];
                if (key == "Size")
                    dir.size = toInt(value);
                else if (key == "Type")
                    dir.scalable = value == "Scalable";
            });
            for (const auto& d : order) {
                if (d.contains("symbolic"))
                    continue;
                auto dir = sections[d];
                dir.path = d;
                theme.dirs.emplace_back(std::move(dir));
            }
        }

        const auto INHERITS = theme.inherits;
        if (!theme.roots.empty())
            state.themes.emplace_back(std::move(theme));
        for (const auto& parent : INHERITS) {
            if (parent != "hicolor") // sempre o último
                loadTheme(parent, seen);
        }
    }

    void loadDesktopFiles() {
        for (const auto& base : state.dataDirs) {
            std::error_code ec;
            for (auto it = fs::directory_iterator(base / "applications", ec); !ec && it != fs::directory_iterator(); it.increment(ec)) {
                const auto& PATH = it->path();
                if (PATH.extension() != ".desktop")
                    continue;

                std::string icon, wmclass;
                readIni(PATH, [&](const std::string& section, std::string_view key, std::string_view value) {
                    if (section != "Desktop Entry")
                        return;
                    if (key == "Icon")
                        icon = std::string{value};
                    else if (key == "StartupWMClass")
                        wmclass = lower(std::string{value});
                });
                if (icon.empty())
                    continue;

                // try_emplace: a base do usuário vem antes e ganha da do sistema
                const auto ID = lower(PATH.stem().string());
                if (!wmclass.empty())
                    state.byWMClass.try_emplace(wmclass, icon);
                state.byID.try_emplace(ID, icon);
                if (const auto DOT = ID.rfind('.'); DOT != std::string::npos)
                    state.byIDTail.try_emplace(ID.substr(DOT + 1), icon);
            }
        }
    }

    void ensureLoaded() {
        if (state.loaded)
            return;
        state.loaded   = true;
        state.dataDirs = dataDirs();
        std::unordered_set<std::string> seen;
        loadTheme(currentTheme(), seen);
        loadTheme("hicolor", seen);
        loadDesktopFiles();
    }

    // Menor é melhor: vetor escalável, depois o menor tamanho que não precise ampliar.
    int score(const SThemeDir& dir, bool svg, int px) {
        if (svg && (dir.scalable || dir.path.contains("scalable")))
            return 0;
        if (dir.size >= px)
            return 1 + dir.size - px;
        return 100000 + px - dir.size;
    }

    std::string findIcon(const std::string& name, int px) {
        if (name.empty())
            return "";
        if (name.front() == '/')
            return isFile(name) ? name : "";
        if (name.contains('/'))
            return "";

        for (const auto& theme : state.themes) {
            int         best = std::numeric_limits<int>::max();
            std::string found;
            for (const auto& dir : theme.dirs) {
                for (const bool SVG : {true, false}) {
                    const int SCORE = score(dir, SVG, px);
                    if (SCORE >= best)
                        continue;
                    for (const auto& root : theme.roots) {
                        auto path = root / dir.path / (name + (SVG ? ".svg" : ".png"));
                        if (!isFile(path))
                            continue;
                        best  = SCORE;
                        found = path.string();
                        break;
                    }
                }
            }
            if (!found.empty())
                return found;
        }

        for (const auto& base : state.dataDirs) {
            for (const char* sub : {"icons", "pixmaps"}) {
                for (const char* ext : {".svg", ".png"}) {
                    const auto PATH = base / sub / (name + ext);
                    if (isFile(PATH))
                        return PATH.string();
                }
            }
        }
        return "";
    }
}

void Icons::reset(std::string_view overrides) {
    state = {};
    for (const auto& pair : split(overrides, ';')) {
        if (const auto EQ = pair.find('='); EQ != std::string::npos)
            state.overrides[lower(pair.substr(0, EQ))] = pair.substr(EQ + 1);
    }
}

std::string Icons::pathForClass(const std::string& appID, int px) {
    ensureLoaded();

    const auto               KEY = lower(appID);
    std::vector<std::string> names;
    if (const auto IT = state.overrides.find(KEY); IT != state.overrides.end())
        names.emplace_back(IT->second);
    names.emplace_back(appID);
    names.emplace_back(KEY);
    for (const auto* map : {&state.byWMClass, &state.byID, &state.byIDTail}) {
        if (const auto IT = map->find(KEY); IT != map->end())
            names.emplace_back(IT->second);
    }
    names.emplace_back("application-x-executable");

    for (const auto& name : names) {
        if (auto path = findIcon(name, px); !path.empty())
            return path;
    }
    return "";
}
