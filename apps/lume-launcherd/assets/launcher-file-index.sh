#!/usr/bin/env bash
# Launcher file index: build / search / recent, for the launcher's "/" mode.
#
#   launcher-file-index.sh build  <index> <ttl-seconds> [exclude...]
#   launcher-file-index.sh search <index> <query>       [exclude...]
#   launcher-file-index.sh recent <index>               [exclude...]
#   launcher-file-index.sh list   <directory>
#
# `list` is the live half of path browsing (a query like "~/Documents/rel"):
# ONE directory, one level, straight from the filesystem — no index, so
# hidden entries, repo subfolders and excluded trees are all reachable by
# path. Prints "<name>\0" per entry, directories as "<name>/"; exit 3 when
# the argument is not a directory.
#
# <exclude> (settings.json key `launcher_files_exclude`):
#   - a bare NAME ("Backups") leaves out every directory with that name, at
#     any depth;
#   - anything with a slash is a PATH, absolute or relative to $HOME
#     ("Work/Data/exports", "~/projects/releases").
#
# Inside a git repo only FILES are indexed: the repo root is one directory
# entry, its subdirectories are not. A large monorepo alone can have ~1,500
# source folders (src/, app/, components/...), so any query naming a common
# word listed folders nobody opens from a launcher; a repo is opened by its
# root, a file by its name.
#
# Every path printed (index, search, recent) is RELATIVE to $HOME, without a
# leading "./" — the launcher puts $HOME back. Absolute paths cost 14 bytes
# per entry and, worse, every query was also matched against the $HOME
# prefix itself: "home" or the user name matched the whole index.
#
# Why it is built this way (measured 2026-10-16):
#  - The old index walked the whole visible $HOME: 1.27M paths, 116 MB in
#    tmpfs. fzf took ~280 ms per keystroke and the inline rebuild every 60 s
#    another ~600 ms. Most of those paths were DUPLICATE CHECKOUTS (git
#    worktrees, folders holding hundreds of task clones) plus backups.
#  - Skipping duplicates and the configured excludes: ~150k paths, ~15 MB,
#    walk ~55 ms, fzf ~25 ms.
#  - A search NEVER waits for a rebuild (stale-while-revalidate). It only
#    builds when there is no index at all; refreshing is `build`, which the
#    shell runs niced in the background.
#  - The index lives in $XDG_CACHE_HOME (page cache: reclaimable, survives a
#    reboot) instead of $XDG_RUNTIME_DIR (tmpfs: pinned RAM, empty at boot).
#
# And why it regressed (2026-10-29): the home was reorganized under
# ~/Documents, and two rules were silently tied to the OLD layout. User
# excludes were always anchored at $HOME, so "Backups" stopped matching
# ~/Documents/Backups (520k paths of home copies and venvs); and the
# worktree scan stopped at depth 6, so worktrees one level deeper
# (~/Development/<forge>/<group>/wt/<name>) were indexed in full.
# The index was back at 1.04M paths / 130 MB, fzf at 0.5-1.8 s per key. Both
# rules are now layout-independent: bare names match at any depth, and each
# repo's own worktree list is read (git knows where its worktrees are, at
# any depth, wherever they live).

set -u
cmd=${1:-}
L=${2:-}
[ -n "$cmd" ] && [ -n "$L" ] || exit 2
shift 2

H=$HOME
# Relative output: fd prints paths relative to the cwd.
cd "$H" || exit 1

# A directory holding this many separate git checkouts is a clone farm
# (task/agent clones: dozens of copies of the same repos), not your code.
FARM_MIN=40
# How deep the duplicate scan looks for .git. Worktrees found through their
# repo (below) are excluded at any depth; this only bounds where repos and
# orphan worktrees are discovered.
DUP_DEPTH=9

# Directory names never worth indexing, at any depth. The $HOME walk already
# skips hidden entries and whatever the repos .gitignore, so this is what is
# visible AND committed or outside git: vendored dependencies and Python
# virtualenvs (a venv's site-packages is thousands of files nobody opens).
JUNK=(node_modules __pycache__ vendor venv site-packages)

# Directory names pruned inside ~/.config: browser/Electron profile junk.
CONFIG_PRUNE=(Cache Cache_Data CachedData GPUCache "Code Cache" Partitions
              storage mozilla chromium BraveSoftware google-chrome Code
              discord Slack blender vivaldi net.imput.helium chrome-spotify
              google-chrome-headless "Service Worker" IndexedDB
              "Local Storage" "Session Storage" WebStorage blob_storage
              Crashpad DawnCache DawnGraphiteCache DawnWebGPUCache
              GrShaderCache ShaderCache)

# Escapes fd/gitignore glob metachars in $1 into G. No subshell on purpose:
# it runs once per duplicate checkout (hundreds).
glob_escape() {
    local p=$1
    p=${p//\\/\\\\}; p=${p//\*/\\*}; p=${p//\?/\\?}
    p=${p//\[/\\[};  p=${p//\]/\\]}; p=${p//\{/\\{}; p=${p//\}/\\\}}
    G=$p
}

# Sets A to `p` as an fd --exclude glob anchored at $HOME. `p` is absolute
# or relative to $HOME. Returns 1 for paths outside $HOME (never walked).
anchor() {
    local p=${1%/}
    case $p in
        "$H"/*) p=${p#"$H"/} ;;
        /*|"") return 1 ;;
    esac
    glob_escape "$p"
    A="/$G"
}

# One user exclude → A (a bare name stays unanchored, a path is anchored).
user_exclude() {
    local e=${1%/}
    case $e in "~/"*) e=$H/${e#"~/"} ;; esac
    case $e in
        "") return 1 ;;
        */*) anchor "$e" ;;
        *) glob_escape "$e"; A=$G ;;
    esac
}

# Fills EX with every --exclude for the $HOME walk: generic junk, the user's
# excludes ("$@"), and — unless $1 is "--no-dups" — the duplicate checkouts.
# Also fills RX ("/<repo>/*" per repo root, same scan) for the directory walk
# of `build`: the root stays, everything under it is pruned.
collect_excludes() {
    local scan_dups=1
    if [ "${1:-}" = "--no-dups" ]; then scan_dups=0; shift; fi
    local e
    local -a uex=()
    for e in "$@"; do
        user_exclude "$e" && uex+=(--exclude "$A")
    done
    EX=()
    RX=()
    for e in "${JUNK[@]}"; do EX+=(--exclude "$e"); done
    EX+=(--exclude /go/pkg "${uex[@]}")
    [ "$scan_dups" = 1 ] || return 0

    # ONE hidden walk finds both kinds of .git. A DIRECTORY is a repo: its
    # .git/worktrees/*/gitdir files name every worktree it has, wherever it
    # lives. A FILE whose gitdir points into .../worktrees/ is a worktree
    # seen directly (covers a worktree whose repo is outside the walk).
    # --prune keeps fd out of every .git directory.
    local g line parent wt
    local -A farm=() seen=()
    while IFS= read -r -d '' g; do
        g=${g%/}
        if [ -f "$g" ]; then
            IFS= read -r line < "$g" || true
            case $line in
                gitdir:*/worktrees/*) wt=${g%/.git} ;;
                *) continue ;;
            esac
            [ -n "${seen[$wt]:-}" ] && continue
            seen[$wt]=1
            anchor "$wt" && EX+=(--exclude "$A")
        else
            for line in "$g"/worktrees/*/gitdir; do
                [ -f "$line" ] || continue
                IFS= read -r wt < "$line" || continue
                # worktree.useRelativePaths writes it relative to this file.
                case $wt in /*) ;; *) wt=$(realpath -m -- "${line%/*}/$wt") ;; esac
                wt=${wt%/.git}
                [ -n "${seen[$wt]:-}" ] && continue
                seen[$wt]=1
                anchor "$wt" && EX+=(--exclude "$A")
            done
            parent=${g%/.git}
            anchor "$parent" && RX+=(--exclude "$A/*")
            parent=${parent%/*}
            farm[$parent]=$(( ${farm[$parent]:-0} + 1 ))
        fi
    done < <(fd -H -I --max-depth "$DUP_DEPTH" --prune -0 \
                --exclude .cache --exclude .local --exclude .config \
                --exclude .npm --exclude .cargo --exclude .rustup \
                --exclude .var "${EX[@]}" '^\.git$' "$H" 2>/dev/null)
    for parent in "${!farm[@]}"; do
        if [ "${farm[$parent]}" -ge "$FARM_MIN" ]; then
            anchor "$parent" && EX+=(--exclude "$A")
        fi
    done
}

build() {
    local dir=${L%/*}
    mkdir -p "$dir" || exit 1
    collect_excludes "$@"
    local cfg=() d
    for d in "${CONFIG_PRUNE[@]}"; do cfg+=(--exclude "$d"); done
    local T="$L.$$"
    {
        # Two walks: files everywhere, directories only outside repos (RX
        # prunes below each root, so this walk skips the repos' insides).
        fd -t f --print0 --strip-cwd-prefix "${EX[@]}"
        fd -t d --print0 --strip-cwd-prefix "${EX[@]}" "${RX[@]}"
        [ -d .config ] && fd -t f -t d --hidden --print0 "${cfg[@]}" . .config
        [ -d .local/bin ] && fd -t f -t d --hidden --print0 . .local/bin
    } > "$T" 2>/dev/null
    if [ -s "$T" ]; then mv -f "$T" "$L"; else rm -f "$T"; fi
    # The exclude set, for `recent` (same walk rules without re-scanning).
    printf '%s\0' "${EX[@]}" > "$L.excl.$$" && mv -f "$L.excl.$$" "$L.excl"
    # The pre-2026-10-16 index lived in tmpfs (116 MB of pinned RAM).
    rm -f "${XDG_RUNTIME_DIR:-/tmp}/lume-launcher-files" \
          "${XDG_RUNTIME_DIR:-/tmp}/lume-launcher-files.stamp" 2>/dev/null
}

case $cmd in
    build)
        ttl=${1:-300}; shift || true
        mkdir -p "${L%/*}" || exit 1
        exec 9>"$L.lock"
        # Another build is running: it will produce the same index.
        flock -n 9 || exit 0
        if [ -s "$L" ]; then
            mt=$(stat -c %Y "$L" 2>/dev/null || echo 0)
            [ $(( EPOCHSECONDS - mt )) -lt "$ttl" ] && exit 0
        fi
        build "$@"
        ;;
    search)
        q=${1:-}; shift || true
        if [ ! -s "$L" ]; then
            # First use (no index at all): wait for a running build, or
            # build now. Every later search reads the existing index.
            mkdir -p "${L%/*}" || exit 1
            exec 9>"$L.lock"
            flock 9
            [ -s "$L" ] || build "$@"
            exec 9>&-
        fi
        # -i: case-INSENSITIVE, not fzf's smart case (2026-11-11). Smart case
        # made any capital letter case-sensitive — "Relatorio" missed
        # relatorio.pdf — which is a terminal habit, not a launcher's (Raycast,
        # Spotlight). Accents are already folded by fzf's own normalization.
        fzf --filter="$q" -i --read0 --print0 --scheme=path \
            --tiebreak=end,length < "$L" 2>/dev/null | head -z -n 60
        ;;
    list)
        # $L is the directory here. Capped: a launcher row list is no place
        # for a 50k-entry folder, and the cap bounds the stat()s.
        [ -d "$L" ] || exit 3
        shopt -s nullglob dotglob
        n=0
        for p in "$L"/*; do
            if [ -d "$p" ]; then printf '%s/\0' "${p##*/}"; else printf '%s\0' "${p##*/}"; fi
            n=$((n + 1))
            [ "$n" -ge 5000 ] && break
        done
        ;;
    recent)
        if [ -s "$L.excl" ]; then
            mapfile -d '' EX < "$L.excl"
        else
            collect_excludes --no-dups "$@"
        fi
        # LC_ALL=C: the locale-aware sort of ~45k stamped paths cost 320 ms;
        # bytewise on the numeric key it is 18 ms. (No parallel stat: several
        # writers on one pipe can split a record across their buffer flushes.)
        fd -t f --changed-within 14d --print0 --strip-cwd-prefix "${EX[@]}" 2>/dev/null \
            | xargs -0 -r stat --printf '%Y\t%n\0' 2>/dev/null \
            | LC_ALL=C sort -zrn -k1,1 | head -z -n 30 | cut -z -f2-
        ;;
    *)
        exit 2
        ;;
esac
