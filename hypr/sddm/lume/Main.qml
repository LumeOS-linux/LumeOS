// LumeOS — SDDM login theme (Qt6 / Quick).
//
// Companion to hyprlock (~/.config/hypr/hyprlock.conf + scripts/hyprlock-gen.sh).
// Uses real backdrop blur behind glass controls via MultiEffect.
//
// Install: sudo ~/.config/hypr/sddm/install.sh
// Test without logging out: sddm-greeter-qt6 --test-mode --theme <this directory>
//
// Custom wallpaper: set Background=/path/to/wallpaper.jpg in theme.conf or copy
// an image to /usr/share/sddm/themes/lume/background.jpg. When no image is
// present, a clean dark gradient fallback is rendered.

import QtQuick
import QtQuick.Window
import QtQuick.Effects

Item {
    id: root
    width: Screen.width
    height: Screen.height

    // Logical scale factor: 1.0 on 1080p/1200p displays, 1.5 on 4K displays.
    readonly property real u: Math.max(1, Math.round(height / 1440 * 2) / 2)
    // Convert typographic points (96 dpi) to scaled Qt pixels.
    function pt(n) { return Math.round(n * 4 / 3 * u) }

    readonly property string fam: config.FontFamily && config.FontFamily !== "" ? config.FontFamily : "Inter"
    readonly property color soft: Qt.rgba(1, 1, 1, 0.85)
    readonly property color glassTint: Qt.rgba(1, 1, 1, 0.20)
    readonly property real dim: config.Dim !== undefined && config.Dim !== "" ? Number(config.Dim) : 0.45

    // ---- user & session -----------------------------------------------------
    property int userIndex: Math.max(0, userModel.lastIndex)
    property int sessionIndex: Math.max(0, sessionModel.lastIndex)

    Instantiator {
        id: users
        model: userModel
        delegate: QtObject {
            property string login: model.name
            property string real: model.realName || ""
            property string icon: model.icon || ""
        }
    }
    Instantiator {
        id: sessions
        model: sessionModel
        delegate: QtObject { property string label: model.name }
    }
    readonly property var currentUser: users.count > 0 ? users.objectAt(userIndex) : null
    readonly property string userLogin: currentUser ? currentUser.login : userModel.lastUser
    readonly property string displayName: {
        const r = currentUser ? currentUser.real : ""
        const n = r !== "" ? r : userLogin
        return n.charAt(0).toUpperCase() + n.slice(1)
    }
    readonly property string sessionLabel: {
        const _c = sessions.count
        const s = _c > 0 ? sessions.objectAt(sessionIndex) : null
        return s ? s.label : ""
    }

    // ---- background ---------------------------------------------------------
    // Fallback gradient when no custom wallpaper is installed or readable.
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
            source: config.Background && config.Background !== "" ? config.Background : ""
            fillMode: Image.PreserveAspectCrop
            asynchronous: false
            smooth: true
            visible: status === Image.Ready
        }
    }

    // Blurred copy sits below the sharp layer so ShaderEffectSource can sample it.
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
    Rectangle {
        anchors.fill: parent
        color: "black"
        opacity: root.dim
    }

    // Frosted glass pill/surface sampling the blurred backdrop.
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
            // mapToItem is not reactive; reading geometry properties forces updates when moved.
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

    // ---- top: date + clock --------------------------------------------------
    property date now: new Date()
    Timer { interval: 1000; running: true; repeat: true; onTriggered: root.now = new Date() }

    Text {
        id: dateText
        anchors.horizontalCenter: parent.horizontalCenter
        y: 130 * u
        text: Qt.locale().toString(root.now, "dddd, MMMM d")
        font.family: root.fam
        font.weight: Font.DemiBold
        font.pixelSize: pt(24)
        color: root.soft
        layer.enabled: true
        layer.effect: MultiEffect { shadowEnabled: true; shadowOpacity: 0.13; shadowBlur: 0.3; shadowVerticalOffset: 1 }
    }
    Text {
        anchors.horizontalCenter: parent.horizontalCenter
        y: 160 * u
        text: Qt.formatTime(root.now, "HH:mm")
        font.family: root.fam
        font.weight: Font.Bold
        font.pixelSize: pt(104)
        color: root.soft
        layer.enabled: true
        layer.effect: MultiEffect { shadowEnabled: true; shadowOpacity: 0.11; shadowBlur: 0.4; shadowVerticalOffset: 2 }
    }

    // ---- bottom: avatar, display name, password -----------------------------
    Glass {
        id: avatar
        width: 72 * u; height: width
        anchors.horizontalCenter: parent.horizontalCenter
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 205 * u

        Image {
            id: face
            anchors.fill: parent
            source: root.currentUser && root.currentUser.icon !== "" ? root.currentUser.icon : ""
            fillMode: Image.PreserveAspectCrop
            visible: status === Image.Ready
        }
        Text {
            anchors.centerIn: parent
            visible: face.status !== Image.Ready
            text: root.displayName.charAt(0)
            font.family: root.fam
            font.weight: Font.Medium
            font.pixelSize: pt(30)
            color: "white"
        }
        MouseArea {
            anchors.fill: parent
            enabled: userModel.count > 1
            onClicked: { root.userIndex = (root.userIndex + 1) % userModel.count; pw.forceActiveFocus() }
        }
    }

    Text {
        anchors.horizontalCenter: parent.horizontalCenter
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 170 * u
        text: root.displayName
        font.family: root.fam
        font.weight: Font.DemiBold
        font.pixelSize: pt(15)
        color: "white"
    }

    Glass {
        id: pill
        width: 200 * u; height: 34 * u
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 120 * u
        x: (root.width - width) / 2 + shakeX
        property real shakeX: 0
        tint: failed ? Qt.rgba(1, 0.27, 0.23, 0.45) : root.glassTint
        property bool failed: false

        SequentialAnimation {
            id: shake
            NumberAnimation { target: pill; property: "shakeX"; to: -10 * u; duration: 50 }
            NumberAnimation { target: pill; property: "shakeX"; to:  10 * u; duration: 70 }
            NumberAnimation { target: pill; property: "shakeX"; to:  -6 * u; duration: 70 }
            NumberAnimation { target: pill; property: "shakeX"; to:   6 * u; duration: 70 }
            NumberAnimation { target: pill; property: "shakeX"; to:   0;     duration: 50 }
        }

        // Plain TextInput avoids pulling QtQuick.Controls style plugins.
        TextInput {
            id: pw
            anchors.fill: parent
            anchors.leftMargin: 14 * u
            anchors.rightMargin: 14 * u
            clip: true
            focus: true
            echoMode: TextInput.Password
            passwordCharacter: "●"
            passwordMaskDelay: 0
            horizontalAlignment: TextInput.AlignHCenter
            verticalAlignment: TextInput.AlignVCenter
            font.family: root.fam
            font.pixelSize: pt(9)
            font.letterSpacing: 2 * u
            color: "white"
            selectionColor: Qt.rgba(1, 1, 1, 0.3)
            cursorVisible: false
            cursorDelegate: Item {}
            enabled: !busy.running
            onTextEdited: pill.failed = false
            onAccepted: if (text.length) { busy.start(); sddm.login(root.userLogin, text, root.sessionIndex) }
            Keys.onEscapePressed: text = ""

            Text {
                anchors.centerIn: parent
                visible: pw.text.length === 0
                text: "Enter Password"
                font.family: root.fam
                font.pixelSize: pt(11)
                color: Qt.rgba(1, 1, 1, 0.65)
            }
        }
        Timer { id: busy; interval: 15000 }
    }

    Text {
        id: hint
        anchors.horizontalCenter: parent.horizontalCenter
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 88 * u
        text: pill.failed ? "Incorrect password"
            : keyboard.capsLock ? "Caps Lock is on"
            : busy.running ? "Signing in…"
            : "Enter password to sign in"
        font.family: root.fam
        font.pixelSize: pt(11)
        color: Qt.rgba(1, 1, 1, 0.67)
    }

    Connections {
        target: sddm
        function onLoginFailed() {
            busy.stop()
            pw.text = ""
            pill.failed = true
            shake.restart()
            pw.forceActiveFocus()
        }
        function onLoginSucceeded() { busy.stop() }
    }

    // ---- footer: session selector (left) and power actions (right) ----------
    component FootButton: Glass {
        id: fb
        property alias label: fbText.text
        signal clicked()
        height: 30 * u
        width: fbText.implicitWidth + 28 * u
        tint: fbMouse.containsMouse ? Qt.rgba(1, 1, 1, 0.30) : root.glassTint
        Text {
            id: fbText
            anchors.centerIn: parent
            font.family: root.fam
            font.weight: Font.Medium
            font.pixelSize: pt(10.5)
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
        anchors.leftMargin: 28 * u
        anchors.bottom: sessionBtn.top
        anchors.bottomMargin: 8 * u
        spacing: 6 * u
        Repeater {
            model: sessionModel
            delegate: FootButton {
                required property int index
                required property string name
                label: (index === root.sessionIndex ? "✓  " : "") + name
                onClicked: { root.sessionIndex = index; sessionMenu.visible = false; pw.forceActiveFocus() }
            }
        }
    }
    FootButton {
        id: sessionBtn
        anchors.left: parent.left
        anchors.leftMargin: 28 * u
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 28 * u
        label: root.sessionLabel + "  ▾"
        visible: sessionModel.rowCount() > 1
        onClicked: sessionMenu.visible = !sessionMenu.visible
    }

    Row {
        anchors.right: parent.right
        anchors.rightMargin: 28 * u
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 28 * u
        spacing: 8 * u
        FootButton { label: "Sleep";     visible: sddm.canSuspend;  onClicked: sddm.suspend() }
        FootButton { label: "Restart";   visible: sddm.canReboot;   onClicked: sddm.reboot() }
        FootButton { label: "Shut Down"; visible: sddm.canPowerOff; onClicked: sddm.powerOff() }
    }

    Component.onCompleted: pw.forceActiveFocus()
}
