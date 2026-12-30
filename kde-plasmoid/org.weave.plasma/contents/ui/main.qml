import QtQuick
import QtQuick.Layouts
import org.kde.plasma.plasmoid
import org.kde.plasma.core as PlasmaCore
import org.kde.plasma.components as PlasmaComponents
import org.kde.plasma.extras as PlasmaExtras
import org.kde.plasma.plasma5support as Plasma5Support
import org.kde.kirigami as Kirigami

PlasmoidItem {
    id: root

    // Titanium & Mint Brand Design System Tokens
    readonly property color colBg: "#131315"
    readonly property color colSurface: "#1B1B1F"
    readonly property color colCard: "#222227"
    readonly property color colCardHover: "#2A2A30"
    readonly property color colBorder: Qt.rgba(1, 1, 1, 0.09)
    readonly property color colMint: "#14B8A6"
    readonly property color colMintLight: "#2DD4BF"
    readonly property color colEmerald: "#30D158"
    readonly property color colAmber: "#F59E0B"
    readonly property color colCoral: "#FF453A"
    readonly property color colText: "#F4F4F6"
    readonly property color colMuted: "#9A9AA6"

    property var devices: []
    property var audioStatus: ({ active: false, peer_id: "", peer_name: "", direction: "", mode: "exclusive", volume_percent: 100 })
    property var cameraStatus: ({ active: false, peer_id: "", peer_name: "", direction: "", slots: [] })
    property var deskflowStatus: ({ active: false, role: "off", peer_id: "", peer_name: "", edge: "", capturing: false })
    property var clipboardVault: []
    property string selectedAudioMode: "exclusive"
    property bool daemonOnline: false

    property int connectedCount: {
        var n = 0;
        for (var i = 0; i < devices.length; i++) {
            if (devices[i].connected && devices[i].trusted) n++;
        }
        return n;
    }

    property var firstLinuxPeer: {
        for (var i = 0; i < devices.length; i++) {
            if (devices[i].connected && devices[i].trusted && devices[i].kind !== "phone")
                return devices[i];
        }
        return null;
    }

    property var firstOnlinePeer: {
        for (var i = 0; i < devices.length; i++) {
            if (devices[i].connected && devices[i].trusted)
                return devices[i];
        }
        return null;
    }

    switchWidth: Kirigami.Units.gridUnit * 15
    switchHeight: Kirigami.Units.gridUnit * 15

    Plasmoid.icon: Qt.resolvedUrl("../icons/weave-symbolic.svg")

    toolTipMainText: "Weave Continuity"
    toolTipSubText: {
        if (!daemonOnline) return "Daemon offline — start weaved";
        if (deskflowStatus.active) return "Mouse & KB active • " + (deskflowStatus.peer_name || "PC");
        if (audioStatus.active) return "Audio Relay • " + audioStatus.peer_name + " (" + (audioStatus.volume_percent || 100) + "%)";
        if (cameraStatus.active) return "Camera Live • " + cameraStatus.peer_name;
        if (connectedCount === 0) return "Ready • Scanning LAN & BLE";
        return connectedCount + (connectedCount === 1 ? " device linked (E2EE)" : " devices linked (E2EE)");
    }

    function shellQuote(s) {
        return "'" + String(s).replace(/'/g, "'\\''") + "'";
    }

    function runCmd(cmd) {
        if (cmd.indexOf("qdbus6 ") === 0) {
            cmd = "PATH=\"$PATH:/usr/lib/qt6/bin:/usr/lib64/qt6/bin\"; $(command -v qdbus6 || command -v qdbus-qt6 || command -v qdbus || echo qdbus6) " + cmd.slice(7);
        }
        execSource.connectSource(cmd);
    }

    function refreshAll() {
        runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.GetStatusSnapshot");
    }

    function startAudioWithMode(deviceId, mode) {
        root.selectedAudioMode = mode;
        runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.StartAudioRelayMode "
            + root.shellQuote(deviceId) + " send_to_peer " + root.shellQuote(mode));
    }

    function copyTextToMesh(text) {
        runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.PushClipboard " + root.shellQuote(text));
    }

    Plasma5Support.DataSource {
        id: execSource
        engine: "executable"
        connectedSources: []
        onNewData: function(sourceName, data) {
            var out = (data["stdout"] || "").trim();
            var exitCode = data["exit code"];
            if (sourceName.indexOf("GetStatusSnapshot") !== -1) {
                if (exitCode === 0 && out.length > 0) {
                    try {
                        var snap = JSON.parse(out);
                        root.devices = snap.devices || [];
                        if (snap.audio) {
                            root.audioStatus = snap.audio;
                            if (snap.audio.mode && snap.audio.mode.length > 0)
                                root.selectedAudioMode = snap.audio.mode;
                        }
                        if (snap.camera) root.cameraStatus = snap.camera;
                        if (snap.deskflow) root.deskflowStatus = snap.deskflow;
                        root.clipboardVault = snap.clipboard || [];
                        root.daemonOnline = true;
                    } catch (e) {}
                } else {
                    root.daemonOnline = false;
                    root.devices = [];
                }
            } else if (sourceName.indexOf("SetAudioRelayVolume") === -1) {
                refreshTimer.restart();
            }
            disconnectSource(sourceName);
        }
    }

    // Zero-waste polling (STABILITY.md): 3s ONLY while popup is expanded; 30s collapsed
    Timer {
        id: pollTimer
        interval: root.expanded ? 3000 : 30000
        running: true
        repeat: true
        triggeredOnStart: true
        onTriggered: root.refreshAll()
    }

    Timer {
        id: refreshTimer
        interval: 450
        running: false
        repeat: false
        onTriggered: root.refreshAll()
    }

    onExpandedChanged: {
        if (expanded) root.refreshAll();
    }

    fullRepresentation: Item {
        Layout.preferredWidth: 348
        Layout.preferredHeight: Math.min(540, Math.max(360, mainCol.implicitHeight + 28))
        Layout.minimumWidth: 310
        Layout.minimumHeight: 320

        Rectangle {
            anchors.fill: parent
            color: root.colSurface
            radius: 14
            border.color: root.colBorder
            border.width: 1
        }

        Flickable {
            anchors.fill: parent
            anchors.margins: 12
            contentWidth: width
            contentHeight: mainCol.implicitHeight
            clip: true
            boundsBehavior: Flickable.StopAtBounds

            ColumnLayout {
                id: mainCol
                width: parent.width
                spacing: 10

                // ----------------------------------------------------------
                // 1. Sleek Apple-Style Brand Header (Tri-Mesh Knot Squircle)
                // ----------------------------------------------------------
                RowLayout {
                    Layout.fillWidth: true
                    spacing: 10

                    Rectangle {
                        width: 30
                        height: 30
                        radius: 8
                        gradient: Gradient {
                            GradientStop { position: 0.0; color: root.colMintLight }
                            GradientStop { position: 1.0; color: "#0D9488" }
                        }
                        Image {
                            anchors.centerIn: parent
                            width: 19
                            height: 19
                            source: Qt.resolvedUrl("../icons/weave-symbolic.svg")
                            smooth: true
                        }
                    }

                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 0
                        Text {
                            text: "Weave"
                            color: root.colText
                            font.pixelSize: 14
                            font.weight: Font.DemiBold
                        }
                        Text {
                            color: root.connectedCount > 0 ? root.colEmerald : root.colMuted
                            font.pixelSize: 11
                            text: root.daemonOnline
                                ? (root.connectedCount > 0 ? "● " + root.connectedCount + " connected · E2EE" : "Scanning LAN & BLE…")
                                : "Daemon offline"
                        }
                    }

                    // Circular Refresh & Settings Pills
                    Rectangle {
                        width: 28; height: 28; radius: 14
                        color: refMa.containsMouse ? root.colCardHover : root.colCard
                        border.color: root.colBorder; border.width: 1
                        Kirigami.Icon {
                            anchors.centerIn: parent
                            width: 14; height: 14
                            source: "view-refresh-symbolic"
                            color: root.colText
                        }
                        MouseArea {
                            id: refMa
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: root.refreshAll()
                        }
                    }

                    Rectangle {
                        width: 28; height: 28; radius: 14
                        color: cfgMa.containsMouse ? root.colCardHover : root.colCard
                        border.color: root.colBorder; border.width: 1
                        Kirigami.Icon {
                            anchors.centerIn: parent
                            width: 14; height: 14
                            source: "configure-symbolic"
                            color: root.colText
                        }
                        MouseArea {
                            id: cfgMa
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: root.runCmd("weave-settings &")
                        }
                    }
                }

                // ----------------------------------------------------------
                // 2. macOS Control Center 2x2 Quick Feature Tiles
                // ----------------------------------------------------------
                GridLayout {
                    Layout.fillWidth: true
                    columns: 2
                    rowSpacing: 8
                    columnSpacing: 8

                    // Tile 1: Universal Mouse & KB
                    Rectangle {
                        Layout.fillWidth: true
                        height: 68
                        radius: 14
                        color: root.deskflowStatus.active
                            ? root.colMint
                            : (tileMouseMa.containsMouse ? root.colCardHover : root.colCard)
                        border.color: root.deskflowStatus.active ? Qt.rgba(1,1,1,0.22) : root.colBorder
                        border.width: 1

                        ColumnLayout {
                            anchors.fill: parent
                            anchors.margins: 10
                            spacing: 2
                            RowLayout {
                                Layout.fillWidth: true
                                Rectangle {
                                    width: 24; height: 24; radius: 12
                                    color: root.deskflowStatus.active ? Qt.rgba(0,0,0,0.22) : Qt.rgba(1,1,1,0.08)
                                    Kirigami.Icon {
                                        anchors.centerIn: parent; width: 13; height: 13
                                        source: "input-mouse-symbolic"
                                        color: "#FFFFFF"
                                    }
                                }
                                Item { Layout.fillWidth: true }
                                Text {
                                    text: root.deskflowStatus.active ? "ON" : "Off"
                                    font.pixelSize: 10
                                    font.weight: Font.Bold
                                    color: root.deskflowStatus.active ? "#071715" : root.colMuted
                                }
                            }
                            Text {
                                text: "Universal Mouse"
                                font.pixelSize: 12
                                font.weight: Font.DemiBold
                                color: root.deskflowStatus.active ? "#071715" : root.colText
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                            }
                            Text {
                                text: root.deskflowStatus.active
                                    ? ("Glide " + (root.deskflowStatus.edge || "TOP").toUpperCase())
                                    : (root.firstLinuxPeer ? root.firstLinuxPeer.device_name : "No PC linked")
                                font.pixelSize: 10
                                color: root.deskflowStatus.active ? Qt.rgba(0,0,0,0.72) : root.colMuted
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                            }
                        }
                        MouseArea {
                            id: tileMouseMa
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                if (root.deskflowStatus.active) {
                                    root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.StopDeskflow");
                                } else if (root.firstLinuxPeer) {
                                    root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.StartDeskflow "
                                        + root.shellQuote(root.firstLinuxPeer.device_id) + " ''");
                                }
                            }
                        }
                    }

                    // Tile 2: Audio Relay
                    Rectangle {
                        Layout.fillWidth: true
                        height: 68
                        radius: 14
                        color: root.audioStatus.active
                            ? root.colMint
                            : (tileAudioMa.containsMouse ? root.colCardHover : root.colCard)
                        border.color: root.audioStatus.active ? Qt.rgba(1,1,1,0.22) : root.colBorder
                        border.width: 1

                        ColumnLayout {
                            anchors.fill: parent
                            anchors.margins: 10
                            spacing: 2
                            RowLayout {
                                Layout.fillWidth: true
                                Rectangle {
                                    width: 24; height: 24; radius: 12
                                    color: root.audioStatus.active ? Qt.rgba(0,0,0,0.22) : Qt.rgba(1,1,1,0.08)
                                    Kirigami.Icon {
                                        anchors.centerIn: parent; width: 13; height: 13
                                        source: "audio-speakers-symbolic"
                                        color: "#FFFFFF"
                                    }
                                }
                                Item { Layout.fillWidth: true }
                                Text {
                                    text: root.audioStatus.active ? "LIVE" : "Off"
                                    font.pixelSize: 10
                                    font.weight: Font.Bold
                                    color: root.audioStatus.active ? "#071715" : root.colMuted
                                }
                            }
                            Text {
                                text: "Audio Relay"
                                font.pixelSize: 12
                                font.weight: Font.DemiBold
                                color: root.audioStatus.active ? "#071715" : root.colText
                            }
                            Text {
                                text: root.audioStatus.active
                                    ? root.audioStatus.peer_name
                                    : (root.selectedAudioMode === "both" ? "Both Devices" : root.selectedAudioMode === "virtual_only" ? "Per-App Sink" : "Peer Only")
                                font.pixelSize: 10
                                color: root.audioStatus.active ? Qt.rgba(0,0,0,0.72) : root.colMuted
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                            }
                        }
                        MouseArea {
                            id: tileAudioMa
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                if (root.audioStatus.active) {
                                    root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.StopAudioRelay");
                                } else if (root.firstOnlinePeer) {
                                    root.startAudioWithMode(root.firstOnlinePeer.device_id, root.selectedAudioMode);
                                }
                            }
                        }
                    }

                    // Tile 3: Continuity Cameras (Auto-On in Meet)
                    Rectangle {
                        Layout.fillWidth: true
                        height: 68
                        radius: 14
                        color: root.cameraStatus.active
                            ? root.colAmber
                            : (tileCamMa.containsMouse ? root.colCardHover : root.colCard)
                        border.color: root.cameraStatus.active ? Qt.rgba(1,1,1,0.22) : root.colBorder
                        border.width: 1

                        ColumnLayout {
                            anchors.fill: parent
                            anchors.margins: 10
                            spacing: 2
                            RowLayout {
                                Layout.fillWidth: true
                                Rectangle {
                                    width: 24; height: 24; radius: 12
                                    color: root.cameraStatus.active ? Qt.rgba(0,0,0,0.20) : Qt.rgba(1,1,1,0.08)
                                    Kirigami.Icon {
                                        anchors.centerIn: parent; width: 13; height: 13
                                        source: "camera-web-symbolic"
                                        color: "#FFFFFF"
                                    }
                                }
                                Item { Layout.fillWidth: true }
                                Text {
                                    text: root.cameraStatus.active
                                        ? "LIVE"
                                        : ((root.cameraStatus.slots && root.cameraStatus.slots.length > 0) ? "Auto" : "Off")
                                    font.pixelSize: 10
                                    font.weight: Font.Bold
                                    color: root.cameraStatus.active
                                        ? "#131315"
                                        : ((root.cameraStatus.slots && root.cameraStatus.slots.length > 0) ? root.colMintLight : root.colMuted)
                                }
                            }
                            Text {
                                text: "Cameras"
                                font.pixelSize: 12
                                font.weight: Font.DemiBold
                                color: root.cameraStatus.active ? "#131315" : root.colText
                            }
                            Text {
                                text: root.cameraStatus.active
                                    ? root.cameraStatus.peer_name
                                    : ((root.cameraStatus.slots && root.cameraStatus.slots.length > 0)
                                        ? (root.cameraStatus.slots.length + " ready for Meet")
                                        : "Standby on connect")
                                font.pixelSize: 10
                                color: root.cameraStatus.active ? Qt.rgba(0,0,0,0.72) : root.colMuted
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                            }
                        }
                        MouseArea {
                            id: tileCamMa
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                if (root.cameraStatus.active) {
                                    root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.StopCamera");
                                } else {
                                    root.runCmd("weave-settings &");
                                }
                            }
                        }
                    }

                    // Tile 4: Weave Devices Files Mount
                    Rectangle {
                        Layout.fillWidth: true
                        height: 68
                        radius: 14
                        color: tileFilesMa.containsMouse ? root.colCardHover : root.colCard
                        border.color: root.colBorder
                        border.width: 1

                        ColumnLayout {
                            anchors.fill: parent
                            anchors.margins: 10
                            spacing: 2
                            RowLayout {
                                Layout.fillWidth: true
                                Rectangle {
                                    width: 24; height: 24; radius: 12
                                    color: Qt.rgba(1,1,1,0.08)
                                    Kirigami.Icon {
                                        anchors.centerIn: parent; width: 13; height: 13
                                        source: "folder-symbolic"
                                        color: root.colMintLight
                                    }
                                }
                                Item { Layout.fillWidth: true }
                                Text {
                                    text: "FUSE"
                                    font.pixelSize: 10
                                    font.weight: Font.Bold
                                    color: root.colEmerald
                                }
                            }
                            Text {
                                text: "Weave Files"
                                font.pixelSize: 12
                                font.weight: Font.DemiBold
                                color: root.colText
                            }
                            Text {
                                text: "~/Weave"
                                font.pixelSize: 10
                                color: root.colMuted
                            }
                        }
                        MouseArea {
                            id: tileFilesMa
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: root.runCmd("xdg-open \"$HOME/Weave\"")
                        }
                    }
                }

                // ----------------------------------------------------------
                // 3. Inline Audio Volume & Output Mode Control (When Live)
                // ----------------------------------------------------------
                Rectangle {
                    visible: root.audioStatus.active
                    Layout.fillWidth: true
                    implicitHeight: audioCtrlCol.implicitHeight + 18
                    radius: 14
                    color: root.colCard
                    border.color: Qt.rgba(0.18, 0.83, 0.75, 0.35)
                    border.width: 1

                    ColumnLayout {
                        id: audioCtrlCol
                        anchors.fill: parent
                        anchors.margins: 9
                        spacing: 6

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            Kirigami.Icon {
                                source: volSlider.value === 0 ? "audio-volume-muted-symbolic" : "audio-volume-high-symbolic"
                                width: 14; height: 14
                                color: root.colMintLight
                            }
                            PlasmaComponents.Slider {
                                id: volSlider
                                Layout.fillWidth: true
                                from: 0; to: 150; stepSize: 5
                                value: root.audioStatus.volume_percent !== undefined ? root.audioStatus.volume_percent : 100
                                onMoved: root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.SetAudioRelayVolume " + Math.round(value))
                            }
                            Text {
                                text: Math.round(volSlider.value) + "%"
                                color: root.colText
                                font.pixelSize: 11
                                font.family: "monospace"
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 4
                            Repeater {
                                model: [
                                    { key: "exclusive", label: "Peer Only" },
                                    { key: "both", label: "Both" },
                                    { key: "virtual_only", label: "Per-App" }
                                ]
                                delegate: Rectangle {
                                    Layout.fillWidth: true
                                    height: 24
                                    radius: 8
                                    color: root.selectedAudioMode === modelData.key ? root.colMint : Qt.rgba(1,1,1,0.06)
                                    Text {
                                        anchors.centerIn: parent
                                        text: modelData.label
                                        font.pixelSize: 10
                                        font.weight: Font.DemiBold
                                        color: root.selectedAudioMode === modelData.key ? "#071715" : root.colMuted
                                    }
                                    MouseArea {
                                        anchors.fill: parent
                                        cursorShape: Qt.PointingHandCursor
                                        onClicked: {
                                            root.selectedAudioMode = modelData.key;
                                            if (root.audioStatus.peer_id)
                                                root.startAudioWithMode(root.audioStatus.peer_id, modelData.key);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // ----------------------------------------------------------
                // 4. Clean Titanium Device List (With Battery & Compact Actions)
                // ----------------------------------------------------------
                Text {
                    text: "DEVICES"
                    color: root.colMuted
                    font.pixelSize: 10
                    font.weight: Font.Bold
                    font.letterSpacing: 1.0
                    Layout.topMargin: 2
                }

                Repeater {
                    model: root.devices
                    delegate: Rectangle {
                        required property var modelData
                        readonly property bool isOnline: Boolean(modelData.connected && modelData.trusted)
                        Layout.fillWidth: true
                        implicitHeight: devCol.implicitHeight + 18
                        radius: 14
                        color: root.colCard
                        border.color: root.colBorder
                        border.width: 1

                        ColumnLayout {
                            id: devCol
                            anchors.fill: parent
                            anchors.margins: 10
                            spacing: 8

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 8

                                Rectangle {
                                    width: 28; height: 28; radius: 8
                                    color: isOnline ? Qt.rgba(0.18, 0.83, 0.75, 0.14) : Qt.rgba(1,1,1,0.06)
                                    Kirigami.Icon {
                                        anchors.centerIn: parent
                                        width: 15; height: 15
                                        source: modelData.kind === "phone" ? "smartphone-symbolic" : "computer-symbolic"
                                        color: isOnline ? root.colMintLight : root.colMuted
                                    }
                                }

                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 1
                                    Text {
                                        text: modelData.device_name
                                        color: root.colText
                                        font.pixelSize: 13
                                        font.weight: Font.DemiBold
                                        elide: Text.ElideRight
                                        Layout.fillWidth: true
                                    }
                                    Text {
                                        color: root.colMuted
                                        font.pixelSize: 11
                                        elide: Text.ElideRight
                                        Layout.fillWidth: true
                                        text: (modelData.os_name || "Device") + (isOnline ? " · Connected" : " · Offline")
                                    }
                                }

                                // Live Status Dot & Battery Badge
                                Rectangle {
                                    visible: modelData.battery_percent !== null && modelData.battery_percent !== undefined
                                    height: 20
                                    width: batText.implicitWidth + 12
                                    radius: 10
                                    color: (modelData.battery_percent <= 15)
                                        ? Qt.rgba(1.0, 0.27, 0.23, 0.18)
                                        : Qt.rgba(1, 1, 1, 0.07)
                                    Text {
                                        id: batText
                                        anchors.centerIn: parent
                                        text: modelData.battery_percent + "%"
                                        font.pixelSize: 10
                                        font.weight: Font.Bold
                                        color: (modelData.battery_percent <= 15) ? root.colCoral : root.colText
                                    }
                                }

                                Rectangle {
                                    width: 8; height: 8; radius: 4
                                    color: isOnline ? root.colEmerald : Qt.rgba(1,1,1,0.22)
                                }
                            }

                            // Compact Action Pills (Online Trusted Devices Only)
                            Flow {
                                visible: isOnline
                                Layout.fillWidth: true
                                spacing: 5

                                Repeater {
                                    model: {
                                        var arr = [
                                            { id: "files", label: modelData.kind === "phone" ? "Photos" : "Files" },
                                            { id: "audio", label: "Play Audio" }
                                        ];
                                        if (modelData.kind !== "phone")
                                            arr.push({ id: "mouse", label: "Mouse & KB" });
                                        arr.push({ id: "ring", label: "Ring" });
                                        return arr;
                                    }
                                    delegate: Rectangle {
                                        height: 25
                                        width: pillLbl.implicitWidth + 16
                                        radius: 8
                                        color: actMa.containsMouse ? Qt.rgba(0.18, 0.83, 0.75, 0.22) : Qt.rgba(1,1,1,0.07)
                                        border.color: actMa.containsMouse ? root.colMintLight : Qt.rgba(1,1,1,0.08)
                                        border.width: 1
                                        Text {
                                            id: pillLbl
                                            anchors.centerIn: parent
                                            text: modelData.label
                                            font.pixelSize: 11
                                            font.weight: Font.Medium
                                            color: root.colText
                                        }
                                        MouseArea {
                                            id: actMa
                                            anchors.fill: parent
                                            hoverEnabled: true
                                            cursorShape: Qt.PointingHandCursor
                                            onClicked: {
                                                var dev = parent.parent.parent.parent.modelData;
                                                if (modelData.id === "files") {
                                                    root.runCmd("xdg-open \"$HOME/Weave/" + dev.device_name.replace(/"/g, "") + "\" 2>/dev/null || xdg-open \"$HOME/Weave\"");
                                                } else if (modelData.id === "audio") {
                                                    root.startAudioWithMode(dev.device_id, root.selectedAudioMode);
                                                } else if (modelData.id === "mouse") {
                                                    root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.StartDeskflow " + root.shellQuote(dev.device_id) + " ''");
                                                } else if (modelData.id === "ring") {
                                                    root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.RingDevice " + root.shellQuote(dev.device_id));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // ----------------------------------------------------------
                // 5. Latest Synced Clipboard / 2FA Quick-Copy Pill
                // ----------------------------------------------------------
                Rectangle {
                    visible: root.clipboardVault && root.clipboardVault.length > 0
                    Layout.fillWidth: true
                    height: 44
                    radius: 12
                    color: clipMa.containsMouse ? root.colCardHover : root.colCard
                    border.color: (root.clipboardVault.length > 0 && root.clipboardVault[0].is_otp)
                        ? root.colMintLight : root.colBorder
                    border.width: 1

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: 10
                        anchors.rightMargin: 10
                        spacing: 8

                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 0
                            Text {
                                text: (root.clipboardVault.length > 0 && root.clipboardVault[0].is_otp)
                                    ? ("2FA CODE · " + root.clipboardVault[0].from_device)
                                    : ("CLIPBOARD · " + (root.clipboardVault.length > 0 ? root.clipboardVault[0].from_device : ""))
                                font.pixelSize: 10
                                font.weight: Font.Bold
                                color: (root.clipboardVault.length > 0 && root.clipboardVault[0].is_otp) ? root.colMintLight : root.colMuted
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                            }
                            Text {
                                text: root.clipboardVault.length > 0 ? root.clipboardVault[0].text : ""
                                font.pixelSize: 12
                                color: root.colText
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                            }
                        }

                        Text {
                            text: "Copy"
                            font.pixelSize: 11
                            font.weight: Font.DemiBold
                            color: root.colMintLight
                        }
                    }

                    MouseArea {
                        id: clipMa
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: {
                            if (root.clipboardVault.length > 0)
                                root.copyTextToMesh(root.clipboardVault[0].text);
                        }
                    }
                }
            }
        }
    }
}
