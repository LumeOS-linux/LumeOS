// lume-greeter — Quickshell greetd login screen.
//
// Companion to the LumeOS SDDM theme (../../sddm/lume/Main.qml) and hyprlock.
// Renders one window per monitor (ScreenView.qml); the login form appears on
// the active monitor while secondary monitors show the clock and wallpaper.
//
// Runs as the `greeter` user inside a minimal Hyprland (../hyprland.lua),
// launched by ../lume-greeter.
// Test without greetd: ../test/run.sh

//@ pragma Env QS_NO_RELOAD_POPUP=1

import QtQuick
import Quickshell
import Quickshell.Io
import Quickshell.Services.Greetd

ShellRoot {
    id: root

    readonly property bool testMode: Quickshell.env("LUME_GREETER_TEST") === "1"
    readonly property bool hidden: Quickshell.env("LUME_GREETER_HIDDEN") === "1"
    readonly property string stateDir: Quickshell.env("LUME_GREETER_STATE") || "/var/cache/lume-greeter"

    // ---- shared state across monitors ---------------------------------------
    property string password: ""
    property bool busy: false
    property bool failed: false
    property int failureCount: 0
    property string notice: ""
    property bool responded: false
    property bool capsLock: false

    property var users: []       // [{login, name, shell}]
    property int userIdx: 0
    property var sessions: []    // [{file, name, exec, desktops}]
    property int sessionIdx: 0

    readonly property var currentUser: users.length ? users[Math.min(userIdx, users.length - 1)] : null
    readonly property var currentSession: sessions.length ? sessions[Math.min(sessionIdx, sessions.length - 1)] : null
    readonly property string displayName: {
        const n = currentUser ? (currentUser.name || currentUser.login) : ""
        return n.charAt(0).toUpperCase() + n.slice(1)
    }

    property string lastUser: ""
    property string lastSession: "hyprland"

    // ---- login flow ---------------------------------------------------------
    function signIn() {
        if (busy || password.length === 0 || !currentUser) return
        if (!Greetd.available) { notice = "greetd unavailable"; return }
        failed = false
        notice = ""
        responded = false
        busy = true
        watchdog.restart()
        Greetd.createSession(currentUser.login)
    }

    function fail(msg) {
        watchdog.stop()
        busy = false
        password = ""
        if (msg !== undefined) { notice = msg; failed = false }
        else { failed = true; failureCount++ }
    }

    function buildCommand() {
        const exec = currentSession.exec.split(/\s+/).filter(p => p.length && !p.startsWith("%"))
        const sh = currentUser.shell || ""
        if (/\/(zsh|bash)$/.test(sh))
            return [sh, "--login", "-c", 'exec "$@"', "-"].concat(exec)
        return ["/bin/sh", "-c", '[ -f /etc/profile ] && . /etc/profile; [ -f "$HOME/.profile" ] && . "$HOME/.profile"; exec "$@"', "-"].concat(exec)
    }

    function buildEnv() {
        const names = currentSession.desktops.split(";").filter(s => s.length)
        return [
            "XDG_SESSION_TYPE=wayland",
            "XDG_CURRENT_DESKTOP=" + (names.join(":") || currentSession.name),
            "XDG_SESSION_DESKTOP=" + (names[0] || currentSession.file),
            "DESKTOP_SESSION=" + currentSession.file,
        ]
    }

    Timer {
        id: watchdog
        interval: 25000
        onTriggered: { Greetd.cancelSession(); root.fail("Authentication timed out") }
    }

    Connections {
        target: Greetd
        function onAuthMessage(message, error, responseRequired, echoResponse) {
            if (responseRequired) {
                if (!root.responded) {
                    root.responded = true
                    Greetd.respond(root.password)
                } else {
                    Greetd.cancelSession()
                    root.fail(message || "Additional authentication prompt not supported")
                }
            } else if (message) {
                root.notice = message
            }
        }
        function onAuthFailure(message) { root.fail() }
        function onError(error) { root.fail(error) }
        function onReadyToLaunch() {
            watchdog.stop()
            root.saveState()
            Greetd.launch(root.buildCommand(), root.buildEnv())
        }
    }

    // ---- users, sessions, and persisted state -------------------------------
    Process {
        running: true
        command: ["getent", "passwd"]
        stdout: StdioCollector {
            onStreamFinished: {
                const list = []
                for (const line of text.split("\n")) {
                    const c = line.split(":")
                    if (c.length < 7) continue
                    const uid = Number(c[2])
                    if (uid < 1000 || uid > 60000 || /(nologin|false)$/.test(c[6])) continue
                    list.push({ login: c[0], name: c[4].split(",")[0], shell: c[6] })
                }
                root.users = list
                root.selectUser()
            }
        }
    }

    Process {
        running: true
        command: ["sh", "-c", "for f in /usr/share/wayland-sessions/*.desktop; do "
            + "awk -F= -v f=\"$(basename \"$f\" .desktop)\" '"
            + "/^\\[/{s=($0==\"[Desktop Entry]\")} "
            + "s&&$1==\"Name\"&&n==\"\"{n=substr($0,6)} "
            + "s&&$1==\"Exec\"&&e==\"\"{e=substr($0,6)} "
            + "s&&$1==\"DesktopNames\"{d=substr($0,14)} "
            + "s&&($1==\"Hidden\"||$1==\"NoDisplay\")&&$2==\"true\"{h=1} "
            + "END{if(!h&&e!=\"\")printf \"%s\\t%s\\t%s\\t%s\\n\",f,n,e,d}' \"$f\"; done"]
        stdout: StdioCollector {
            onStreamFinished: {
                const list = []
                for (const line of text.split("\n")) {
                    const c = line.split("\t")
                    if (c.length < 4) continue
                    list.push({ file: c[0], name: c[1] || c[0], exec: c[2], desktops: c[3] })
                }
                root.sessions = list
                root.selectSession()
            }
        }
    }

    FileView {
        id: stateFile
        path: root.stateDir + "/state.json"
        onLoaded: {
            try {
                const j = JSON.parse(text())
                root.lastUser = j.user || ""
                root.lastSession = j.session || "hyprland"
            } catch (e) {}
            root.selectUser()
            root.selectSession()
        }
    }

    function selectUser() {
        const i = users.findIndex(u => u.login === lastUser)
        userIdx = Math.max(0, i)
    }
    function selectSession() {
        const i = sessions.findIndex(s => s.file === lastSession)
        sessionIdx = Math.max(0, i)
    }

    function saveState() {
        stateFile.setText(JSON.stringify({ user: currentUser.login, session: currentSession.file }) + "\n")
        okFlag.setText("1\n")
    }
    FileView { id: okFlag; path: root.stateDir + "/ok"; blockLoading: false; printErrors: false }

    // ---- Caps Lock LED via sysfs --------------------------------------------
    property string capsLed: ""
    Process {
        running: true
        command: ["sh", "-c", "for l in /sys/class/leds/*::capslock; do [ -e \"$l\" ] && echo \"$l/brightness\" && break; done"]
        stdout: StdioCollector { onStreamFinished: root.capsLed = text.trim() }
    }
    FileView {
        id: capsView
        path: root.capsLed
        printErrors: false
        onLoaded: root.capsLock = text().trim() !== "0"
    }
    Timer { interval: 300; repeat: true; running: root.capsLed !== ""; onTriggered: capsView.reload() }

    // ---- per-monitor views --------------------------------------------------
    Variants {
        model: Quickshell.screens
        ScreenView { state: root }
    }

    // ---- power actions ------------------------------------------------------
    function power(action) {
        if (testMode) { console.log("test: systemctl " + action + " (skipped)"); notice = "test: " + action; return }
        Quickshell.execDetached(["systemctl", action])
    }

    // ---- test-only IPC ------------------------------------------------------
    IpcHandler {
        target: "greeter"
        enabled: root.testMode
        function signIn(pw: string): void { root.password = pw; root.signIn() }
        function setSession(file: string): void { root.lastSession = file; root.selectSession() }
        function getState(): string {
            return JSON.stringify({
                greetd: Greetd.available, state: GreetdState.toString(Greetd.state),
                user: root.currentUser, session: root.currentSession, busy: root.busy,
                failed: root.failed, failureCount: root.failureCount, notice: root.notice,
                capsLock: root.capsLock, screens: Quickshell.screens.length,
                command: root.currentUser && root.currentSession ? root.buildCommand() : null,
                env: root.currentSession ? root.buildEnv() : null,
            })
        }
        function quit(): void { Qt.quit() }
    }
    Timer { interval: 300000; running: root.testMode; onTriggered: Qt.quit() }
}
