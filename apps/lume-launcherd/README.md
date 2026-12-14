# lume-launcher

Search backend of the [lumeos](../lumeos) launcher. The launcher's window is QML and lives
in the shell; this daemon (`lume-launcherd`) answers what it shows: app ranking, fuzzy file search,
path browsing, recent files and open windows. It also hands the window each app icon as a PNG
file (see Icons).

## Build and install

    cargo build --release
    cp target/release/lume-launcherd ~/.local/bin/lume-launcherd.new
    mv -f ~/.local/bin/lume-launcherd.new ~/.local/bin/lume-launcherd
    pkill -x lume-launcherd      # the shell starts the new build on its next connect

The shell starts it on demand (`services/LauncherBackend.qml`) and falls back to its own JS search
while the daemon is unreachable. The switch is `launcherDaemon` in the shell's `common/Config.qml`.

## Use from a terminal

    lume-launcherd query apps code            # one answer, no daemon needed
    lume-launcherd query files "launcher qml" --json
    lume-launcherd query files "~/Documents/"
    lume-launcherd bench files relatorio 30   # average time of 30 answers
    lume-launcherd score "cd -" < lines.txt   # the matcher's sort key per line
    lume-launcherd icons                      # each icon name, its file in the theme, its PNG
    lume-launcherd icons --render             # the same, rendering what is missing

## Protocol

One JSON object per line on `$XDG_RUNTIME_DIR/lume-launcher.sock`, each answered by one line with
the same `id`:

| Request | Answer |
|---|---|
| `{"id":1,"op":"query","mode":"apps"\|"files"\|"running","q":"text"}` | `rows`, `parent` (path queries), `ms` |
| `{"op":"opened","kind":"apps"\|"files","key":".."}` | records one open (the shell still does this itself) |
| `{"op":"prewarm"}` | refreshes the file index and the recents in the background |
| `{"op":"shell_entries","entries":[..]}` | the launcher's synthetic entries (Settings) |
| `{"op":"icon_theme","name":".."}` | the icon theme the shell paints with (default: `QS_ICON_THEME` of the daemon's environment) |
| `{"op":"stats"}` | apps, icon theme and icon files, indexed files, queries served, index age |

An app or shell row carries `iconFile` when its icon has a PNG on disk.

## What it shares with the shell

- The file index `~/.cache/lumeos/launcher-files`, built by `assets/launcher-file-index.sh`
  (a copy of the shell's script, embedded in the binary; keep the two in step).
- The frequency file `~/.local/state/lumeos/launcher-usage.json` (read here, written by the shell).
- `launcher_files_exclude` from `~/.config/lumeos/settings.json`.

## Icons

The shell paints a theme icon through Qt's `image://icon/<name>`, an SVG rendered on demand at the
row's size times the scale of the screen. Decoded icons are then good for one scale only: opening
the launcher on a screen of another scale rendered every icon again, and the rows on screen got
theirs last (0.45 to 0.95 s, measured). A PNG file is loaded at the same size on every screen.

So `src/icons.rs` resolves each icon name through the theme's inheritance chain (exact names only;
Qt's dash fallback and unthemed pixmaps stay with the shell) and reports a PNG for it: the file
itself when the theme has a PNG, or a 256 px render of the SVG in
`~/.cache/lumeos/launcher-icons/`, made once with `rsvg-convert` (or `resvg`) and named after
the SVG's real path, mtime and size. A pass runs at start, when the apps or the theme change, and
on the first apps query after 30 s; the first one ever takes about two seconds of a niced core,
the others about 50 ms, all off the request path. Without either tool, or without a theme name,
no row carries `iconFile` and the shell paints as before.

Checked against Qt over the 118 icon names of this machine: same artwork for all of them. Two
differ on purpose, `virt-manager` and `herdr-app`, which Qt's SVG renderer draws wrong.

## Fidelity

`src/fzf.rs` is a port of fzf v0.75.0's matcher (MIT, Junegunn Choi), fixed to
`--filter -i --scheme=path --tiebreak=end,length`. `scripts/parity-fzf.py` compares it with the real
fzf over the live index; every query must return the same 60 paths in the same order.

    python3 scripts/parity-fzf.py target/release/lume-launcherd
