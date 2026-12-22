# Contributing to LumeOS

Thank you for your interest in contributing to **LumeOS**! Whether you are fixing a rendering glitch, adding a Settings pane, improving distro packaging, or reporting a bug with clear diagnostics, your help makes LumeOS better for everyone.

All contributors and maintainers are expected to follow our [Code of Conduct](CODE_OF_CONDUCT.md).

---

## 1. Development Setup

1. Install the system build dependencies for your distro (see [`docs/INSTALLATION.md`](docs/INSTALLATION.md)).
2. Ensure you have Rust **1.85+** (Rust 2024 edition) via `rustup`:
   ```bash
   rustup update stable
   rustup component add rustfmt clippy
   ```
3. Clone the repository and verify the workspace builds cleanly:
   ```bash
   git clone https://github.com/gabrielrieger8-cmyk/LumeOS.git
   cd LumeOS
   cargo check --workspace
   cargo test --workspace
   ```

> **Tip:** All patched dependencies live locally inside `third_party/` so you never need external private repositories or special Cargo overrides.

---

## 2. Repository & Crate Layout

```text
LumeOS/
├── apps/
│   ├── lume-bar/            # Layer-shell top bar, Dock, Control Center, Overview, OSDs
│   ├── lume-launcher-ui/    # Spotlight-style launcher overlay
│   ├── lume-launcherd/      # Background indexing & frequency daemon
│   ├── lume-settings/       # Native System Settings app
│   ├── lume-monitor/        # System & process monitor
│   ├── lume-cosmic-theme/   # Synchronized cosmic-theme writer
│   ├── lume-files/          # Native File Manager + XDG Desktop Portal
│   ├── lume-term/           # GPU Terminal
│   ├── lume-edit/           # Text Editor
│   ├── lume-mirror/         # Phone Mirroring
│   ├── lume-player/         # Media Player
│   ├── lume-viewer/         # Image Viewer
│   └── lume-calc/           # Scientific & unit calculator
├── crates/
│   ├── lume-ui/             # Shared glass surfaces, Palette, Motion, Scroll, Icons
│   ├── lume-shell-core/     # Hyprland IPC, D-Bus, Audio, Net, Dock, Notifications
│   ├── lume-settings-core/  # Atomic settings.json store & domain controllers
│   └── lume-resources/      # Embedded SVG & UI resources
├── third_party/             # Vendored upstream COSMIC / iced / cryoglyph crates (see UPSTREAM.md)
├── hypr/                    # Modular Lua Hyprland preset & optional C++ plugins
├── themes/                  # Coordinated GTK3/4, Qt6/Kvantum, xsettingsd & toggle-theme
├── scripts/                 # Icon pipeline & lume-doctor diagnostics
├── packaging/               # Distro packaging (e.g. Arch PKGBUILDs)
└── docs/                    # Architecture, installation, configuration & media guides
```

---

## 3. Coding Style & Quality Checks

Before opening a pull request, please run:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
cargo test --workspace
```

For shell and Python scripts:

```bash
shellcheck install.sh scripts/*.sh
python3 -m py_compile scripts/*.py
```

### Design Guidelines

- **English everywhere in code:** Identifiers, comments, UI labels, error messages, and docs must be clear, natural English.
- **Keep `third_party/` patches minimal:** Avoid adding LumeOS-specific UI code inside `third_party/`. Prefer exposing clean hooks/APIs from upstream backends and building LumeOS chrome in `crates/lume-ui` or `apps/lume-*`. Document any new patch in [`third_party/UPSTREAM.md`](third_party/UPSTREAM.md).
- **Graceful degradation:** Optional integrations (DDC/CI, VPN, Bluetooth battery, voice dictation, Hyprland plugins) must fail silently and stay hidden when unavailable — never crash or spam notifications.
- **No hardcoded user paths or personal data:** Always resolve paths via `$HOME`, `$XDG_CONFIG_HOME`, `$XDG_RUNTIME_DIR`, or standard `dirs` helpers. CI enforces a privacy check on every PR.
- **Atomic configuration writes:** Any write to `~/.config/lumeos/settings.json` must go through `lume-settings-core::store::Store` so unknown keys and concurrent edits are preserved.

---

## 4. Commits & Pull Requests

1. Fork the repository and create a focused feature or fix branch (`git checkout -b fix/dock-autohide-fullscreen`).
2. Keep commits small, self-contained, and descriptive (e.g., `lume-bar: keep dock hidden when active window is fullscreen`).
3. Keep each PR scoped to a single feature, bug fix, or documentation update.
4. For visual or UI changes, attach **before/after screenshots** in both Light and Dark mode (remembering the privacy checklist in [`docs/MEDIA_CHECKLIST.md`](docs/MEDIA_CHECKLIST.md)).
5. Fill out the PR checklist completely so reviewers can test and merge smoothly.

---

## 5. Reporting Bugs

When opening a [Bug Report](https://github.com/gabrielrieger8-cmyk/LumeOS/issues/new/choose):

1. Check existing [Issues](https://github.com/gabrielrieger8-cmyk/LumeOS/issues) and [Discussions](https://github.com/gabrielrieger8-cmyk/LumeOS/discussions) first to avoid duplicates.
2. Run `lume-doctor --markdown` and paste the output into the form's diagnostic section.
3. Include exact steps to reproduce, your Hyprland version, GPU driver, and relevant logs (e.g., `journalctl --user -u lume-launcherd -n 100` or stderr from running the app in a terminal).

Thank you for helping build LumeOS!
