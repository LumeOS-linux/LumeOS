// Per-monitor view for lume-greeter (Quickshell).
// Matches the LumeOS SDDM theme layout and hyprlock aesthetic.

import QtQuick
import QtQuick.Effects
import Quickshell
import Quickshell.Wayland
import Quickshell.Hyprland

PanelWindow {
    id: win

    required property var modelData     // ShellScreen
    required property var state         // ShellRoot from shell.qml
    readonly property var st: state

    screen: modelData
    visible: !st.hidden
    anchors { top: true; bottom: true; left: true; right: true }
    exclusionMode: ExclusionMode.Ignore
    color: "black"
    WlrLayershell.layer: WlrLayer.Overlay
    WlrLayershell.namespace: "lume_greeter"
    WlrLayershell.keyboardFocus: active ? WlrKeyboardFocus.Exclusive : WlrKeyboardFocus.None

    readonly property bool active: {
        const f = Hyprland.focusedMonitor
        return f ? f.name === modelData.name : Quickshell.screens[0] === modelData
    }
    onActiveChanged: if (active) pw.forceActiveFocus()

    Item {
        id: root
        anchors.fill: parent
        focus: true

        readonly property real u: Math.max(1, Math.round(height / 1440 * 2) / 2)
        function pt(n) { return Math.round(n * 4 / 3 * u) }

        readonly property string fam: "Inter"
        readonly property color soft: Qt.rgba(1, 1, 1, 0.85)
        readonly property color glassTint: Qt.rgba(1, 1, 1, 0.20)
        readonly property real dim: 0.45

        // ---- background (wallpaper with dark gradient fallback) -------------
        Item {
            id: bgSource
            anchors.fill: parent
            visible: false

            Rectangle {
                anchors.fill: parent
                gradient: Gradient {
                    GradientStop { position: 0.0; color: "#0f172a" }
                    GradientStop { position: 0.5; color: "#1e1b4b" }
                    GradientStop { position: 1.0; color: "#090d16" }
                }
            }

            Image {
                id: wall
                anchors.fill: parent
                source: Qt.resolvedUrl("background.jpg")
                fillMode: Image.PreserveAspectCrop
                sourceSize.width: win.width * 1.5
                smooth: true
                visible: status === Image.Ready
            }
        }
        MultiEffect {
            id: blurred
            anchors.fill: parent
            source: bgSource
            autoPaddingEnabled: false
            blurEnabled: true
            blur: 1.0
            blurMax: 64
            blurMultiplier: 1.2
        }
        MultiEffect {
            anchors.fill: parent
            source: bgSource
            autoPaddingEnabled: false
        }
        Rectangle { anchors.fill: parent; color: "black"; opacity: root.dim }

        component Glass: Item {
            id: g
            property real radius: Math.min(width, height) / 2
            property color tint: root.glassTint
            layer.enabled: true
            layer.effect: MultiEffect {
                maskEnabled: true
                maskSource: gMask
                maskThresholdMin: 0.5
                maskSpreadAtMin: 1.0
            }
            ShaderEffectSource {
                anchors.fill: parent
                sourceItem: blurred
                live: true
                readonly property point p: {
                    g.x; g.y; g.width; g.height; g.visible
                    if (g.parent) { g.parent.x; g.parent.y; g.parent.visible }
                    return g.mapToItem(root, 0, 0)
                }
                sourceRect: Qt.rect(p.x, p.y, g.width, g.height)
            }
            Rectangle { anchors.fill: parent; color: "black"; opacity: root.dim }
            Rectangle { anchors.fill: parent; color: g.tint; Behavior on color { ColorAnimation { duration: 150 } } }
            Item {
                id: gMask
                anchors.fill: parent
                layer.enabled: true
                visible: false
                Rectangle { anchors.fill: parent; radius: g.radius; color: "black" }
            }
        }

        // ---- top: date + clock ----------------------------------------------
        property date now: new Date()
        Timer { interval: 1000; running: true; repeat: true; onTriggered: root.now = new Date() }

        Text {
            anchors.horizontalCenter: parent.horizontalCenter
            y: 130 * root.u
            text: Qt.locale().toString(root.now, "dddd, MMMM d")
            font.family: root.fam
            font.weight: Font.DemiBold
            font.pixelSize: root.pt(24)
            color: root.soft
            layer.enabled: true
            layer.effect: MultiEffect { shadowEnabled: true; shadowOpacity: 0.13; shadowBlur: 0.3; shadowVerticalOffset: 1 }
        }
        Text {
            anchors.horizontalCenter: parent.horizontalCenter
            y: 160 * root.u
            text: Qt.formatTime(root.now, "HH:mm")
            font.family: root.fam
            font.weight: Font.Bold
            font.pixelSize: root.pt(104)
            color: root.soft
            layer.enabled: true
            layer.effect: MultiEffect { shadowEnabled: true; shadowOpacity: 0.11; shadowBlur: 0.4; shadowVerticalOffset: 2 }
        }

        // ---- bottom: avatar, name, password (active monitor only) -----------
        Item {
            id: form
            anchors.fill: parent
            visible: win.active

            Glass {
                width: 72 * root.u; height: width
                anchors.horizontalCenter: parent.horizontalCenter
                anchors.bottom: parent.bottom
                anchors.bottomMargin: 205 * root.u

                Text {
                    anchors.centerIn: parent
                    text: st.displayName.charAt(0)
                    font.family: root.fam
                    font.weight: Font.Medium
                    font.pixelSize: root.pt(30)
                    color: "white"
                }
                MouseArea {
                    anchors.fill: parent
                    enabled: st.users.length > 1
                    onClicked: { st.userIdx = (st.userIdx + 1) % st.users.length; pw.forceActiveFocus() }
                }
            }

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                anchors.bottom: parent.bottom
                anchors.bottomMargin: 170 * root.u
                text: st.displayName
                font.family: root.fam
                font.weight: Font.DemiBold
                font.pixelSize: root.pt(15)
                color: "white"
            }

            Glass {
                id: pill
                width: 200 * root.u; height: 34 * root.u
                anchors.bottom: parent.bottom
                anchors.bottomMargin: 120 * root.u
                x: (root.width - width) / 2 + shakeX
                property real shakeX: 0
                tint: st.failed ? Qt.rgba(1, 0.27, 0.23, 0.45) : root.glassTint

                SequentialAnimation {
                    id: shake
                    NumberAnimation { target: pill; property: "shakeX"; to: -10 * root.u; duration: 50 }
                    NumberAnimation { target: pill; property: "shakeX"; to:  10 * root.u; duration: 70 }
                    NumberAnimation { target: pill; property: "shakeX"; to:  -6 * root.u; duration: 70 }
                    NumberAnimation { target: pill; property: "shakeX"; to:   6 * root.u; duration: 70 }
                    NumberAnimation { target: pill; property: "shakeX"; to:   0;          duration: 50 }
                }
                Connections {
                    target: st
                    function onFailureCountChanged() { shake.restart(); if (win.active) pw.forceActiveFocus() }
                }

                TextInput {
                    id: pw
                    anchors.fill: parent
                    anchors.leftMargin: 14 * root.u
                    anchors.rightMargin: 14 * root.u
                    clip: true
                    focus: true
                    echoMode: TextInput.Password
                    passwordCharacter: "●"
                    passwordMaskDelay: 0
                    horizontalAlignment: TextInput.AlignHCenter
                    verticalAlignment: TextInput.AlignVCenter
                    font.family: root.fam
                    font.pixelSize: root.pt(9)
                    font.letterSpacing: 2 * root.u
                    color: "white"
                    selectionColor: Qt.rgba(1, 1, 1, 0.3)
                    cursorVisible: false
                    cursorDelegate: Item {}
                    readOnly: st.busy
                    text: st.password
                    onTextEdited: { st.password = text; st.failed = false; st.notice = "" }
                    onAccepted: st.signIn()
                    Keys.onEscapePressed: st.password = ""
                    Keys.onPressed: e => {
                        if (st.testMode && e.key === Qt.Key_Q && (e.modifiers & Qt.ControlModifier)) Qt.quit()
                    }

                    Text {
                        anchors.centerIn: parent
                        visible: pw.text.length === 0
                        text: "Enter Password"
                        font.family: root.fam
                        font.pixelSize: root.pt(11)
                        color: Qt.rgba(1, 1, 1, 0.65)
                    }
                }
            }

            Text {
                anchors.horizontalCenter: parent.horizontalCenter
                anchors.bottom: parent.bottom
                anchors.bottomMargin: 88 * root.u
                text: st.failed ? "Incorrect password"
                    : st.notice !== "" ? st.notice
                    : st.capsLock ? "Caps Lock is on"
                    : st.busy ? "Signing in…"
                    : st.testMode ? "Test mode: Ctrl+Q to exit"
                    : "Enter password to sign in"
                font.family: root.fam
                font.pixelSize: root.pt(11)
                color: Qt.rgba(1, 1, 1, 0.67)
            }

            // ---- footer: session (left) and power (right) -------------------
            component FootButton: Glass {
                id: fb
                property alias label: fbText.text
                signal clicked()
                height: 30 * root.u
                width: fbText.implicitWidth + 28 * root.u
                tint: fbMouse.containsMouse ? Qt.rgba(1, 1, 1, 0.30) : root.glassTint
                Text {
                    id: fbText
                    anchors.centerIn: parent
                    font.family: root.fam
                    font.weight: Font.Medium
                    font.pixelSize: root.pt(10.5)
                    color: "white"
                }
                MouseArea {
                    id: fbMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: fb.clicked()
                }
            }

            Column {
                id: sessionMenu
                visible: false
                anchors.left: parent.left
                anchors.leftMargin: 28 * root.u
                anchors.bottom: sessionBtn.top
                anchors.bottomMargin: 8 * root.u
                spacing: 6 * root.u
                Repeater {
                    model: st.sessions
                    delegate: FootButton {
                        required property int index
                        required property var modelData
                        label: (index === st.sessionIdx ? "✓  " : "") + modelData.name
                        onClicked: { st.sessionIdx = index; sessionMenu.visible = false; pw.forceActiveFocus() }
                    }
                }
            }
            FootButton {
                id: sessionBtn
                anchors.left: parent.left
                anchors.leftMargin: 28 * root.u
                anchors.bottom: parent.bottom
                anchors.bottomMargin: 28 * root.u
                label: (st.currentSession ? st.currentSession.name : "") + "  ▾"
                visible: st.sessions.length > 1
                onClicked: sessionMenu.visible = !sessionMenu.visible
            }

            Row {
                anchors.right: parent.right
                anchors.rightMargin: 28 * root.u
                anchors.bottom: parent.bottom
                anchors.bottomMargin: 28 * root.u
                spacing: 8 * root.u
                FootButton { label: "Sleep";     onClicked: st.power("suspend") }
                FootButton { label: "Restart";   onClicked: st.power("reboot") }
                FootButton { label: "Shut Down"; onClicked: st.power("poweroff") }
            }
        }
    }

    Component.onCompleted: if (active) pw.forceActiveFocus()
}
