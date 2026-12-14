# Security Policy

## Supported Versions

LumeOS is currently in alpha development. Security fixes are applied to the `main` branch and the latest pre-release tag:

| Version | Supported |
| :--- | :--- |
| `0.1.x` (`main`) | Yes |
| Older snapshots | No |

---

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub Issues or Discussions.**

Instead, please report them privately using **[GitHub Security Advisories](https://github.com/gabrielrieger8-cmyk/LumeOS/security/advisories/new)** on this repository.

When submitting a report, please include:

- A clear description of the vulnerability and the affected component (e.g., `lume-files` portal, `lume-launcherd` socket, `lume-bar` D-Bus handler, `install.sh`, or a vendored crate).
- Steps to reproduce or a minimal proof of concept.
- Potential impact (privilege escalation, sandbox escape, command injection, arbitrary file read/write, denial of service).
- Any suggested fix or mitigation if known.

We aim to acknowledge reports within **72 hours** and work with you on coordinated disclosure once a patch is verified.

---

## Security Architecture & Boundaries

LumeOS is designed around strict local-session boundaries and zero telemetry:

- **Zero Telemetry & Zero Phone-Home:** LumeOS collects no analytics, crash dumps, or usage metrics. No LumeOS binary initiates unsolicited network connections.
- **Unprivileged User Session:** All LumeOS binaries (`lume-bar`, `lume-launcherd`, `lume-settings`, `lume-files`, etc.) run strictly as the logged-in desktop user — never as `root` and never SUID.
- **Polkit for Privileged Actions:** Operations that require elevated privileges (such as system power management, NetworkManager system connections, or disk/mount actions) delegate exclusively to standard system daemons gated by **Polkit** (`polkit-agent`), never via cached `sudo` credentials or custom SUID helpers.
- **D-Bus & Local IPC:** `lume-launcherd` binds only to a user-owned Unix domain socket inside `$XDG_RUNTIME_DIR` (`0700` per-user directory). D-Bus interactions follow standard session/system bus policies (`zbus`).
- **XDG Desktop Portal (`lume-files`):** `lume-files` implements `org.freedesktop.impl.portal.FileChooser` so sandboxed apps (Flatpak, browsers) receive access only to the specific paths explicitly chosen by the user.
- **Atomic Config Persistence:** `~/.config/lumeos/settings.json` is written atomically inside the user's own config directory and never executes arbitrary shell snippets embedded in untrusted external inputs.
- **Upstream Vulnerabilities:** Security advisories affecting vendored upstream crates (`libcosmic`, `iced`, `cosmic-*`, `cryoglyph`, `iced_video_player`) are tracked against their upstream repositories and patched promptly (see [`third_party/UPSTREAM.md`](third_party/UPSTREAM.md)).
