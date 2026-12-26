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

    property var devices: []
    property var audioStatus: ({ active: false, peer_id: "", peer_name: "", direction: "", mode: "exclusive", volume_percent: 100 })
    property var cameraStatus: ({ active: false, peer_id: "", peer_name: "", direction: "" })
    property var deskflowStatus: ({ active: false, role: "off", peer_id: "", peer_name: "", edge: "", capturing: false })
    property string selectedAudioMode: "exclusive"
    property bool daemonOnline: false
    property int connectedCount: {
        var n = 0;
        for (var i = 0; i < devices.length; i++) {
            if (devices[i].connected && devices[i].trusted) n++;
        }
        return n;
    }

    switchWidth: Kirigami.Units.gridUnit * 14
    switchHeight: Kirigami.Units.gridUnit * 14

    Plasmoid.icon: audioStatus.active
        ? "audio-speakers-symbolic"
        : (connectedCount > 0 ? "smartphone-symbolic" : "network-wireless-signal-excellent-symbolic")

    toolTipMainText: "Weave Continuity"
    toolTipSubText: {
        if (!daemonOnline) return "Daemon offline — start weaved";
        if (audioStatus.active) return "Audio Relay active • " + audioStatus.peer_name + " (" + (audioStatus.volume_percent || 100) + "%)";
        if (connectedCount === 0) return "Searching for nearby devices…";
        return connectedCount + (connectedCount === 1 ? " device linked (E2EE)" : " devices linked (E2EE)");
    }

    function shellQuote(s) {
        return "'" + String(s).replace(/'/g, "'\\''") + "'";
    }

    function runCmd(cmd) {
        execSource.connectSource(cmd);
    }

    function refreshAll() {
        runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.ListDevices");
        runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.GetAudioRelayStatus");
        runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.GetCameraStatus");
        runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.GetDeskflowStatus");
    }

    function startAudioWithMode(deviceId, mode) {
        root.selectedAudioMode = mode;
        runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.StartAudioRelayMode "
            + root.shellQuote(deviceId) + " send_to_peer " + root.shellQuote(mode));
    }

    Plasma5Support.DataSource {
        id: execSource
        engine: "executable"
        connectedSources: []
        onNewData: function(sourceName, data) {
            var out = (data["stdout"] || "").trim();
            var exitCode = data["exit code"];
            if (sourceName.indexOf("ListDevices") !== -1) {
                if (exitCode === 0 && out.length > 0) {
                    try {
                        root.devices = JSON.parse(out);
                        root.daemonOnline = true;
                    } catch (e) {}
                } else {
                    root.daemonOnline = false;
                    root.devices = [];
                }
            } else if (sourceName.indexOf("GetAudioRelayStatus") !== -1) {
                if (exitCode === 0 && out.length > 0) {
                    try {
                        root.audioStatus = JSON.parse(out);
                        if (root.audioStatus.mode && root.audioStatus.mode.length > 0) {
                            root.selectedAudioMode = root.audioStatus.mode;
                        }
                    } catch (e) {}
                }
            } else if (sourceName.indexOf("GetCameraStatus") !== -1) {
                if (exitCode === 0 && out.length > 0) {
                    try {
                        root.cameraStatus = JSON.parse(out);
                    } catch (e) {}
                }
            } else if (sourceName.indexOf("GetDeskflowStatus") !== -1) {
                if (exitCode === 0 && out.length > 0) {
                    try {
                        root.deskflowStatus = JSON.parse(out);
                    } catch (e) {}
                }
            } else if (sourceName.indexOf("SetAudioRelayVolume") === -1) {
                refreshTimer.restart();
            }
            disconnectSource(sourceName);
        }
    }

    Timer {
        id: pollTimer
        interval: 3500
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

    fullRepresentation: PlasmaExtras.Representation {
        Layout.preferredWidth: Kirigami.Units.gridUnit * 24
        Layout.preferredHeight: Kirigami.Units.gridUnit * 25
        Layout.minimumWidth: Kirigami.Units.gridUnit * 19
        Layout.minimumHeight: Kirigami.Units.gridUnit * 16

        header: PlasmaExtras.PlasmoidHeading {
            RowLayout {
                anchors.fill: parent
                spacing: Kirigami.Units.smallSpacing

                Kirigami.Icon {
                    source: "network-wireless-signal-excellent-symbolic"
                    Layout.preferredWidth: Kirigami.Units.iconSizes.smallMedium
                    Layout.preferredHeight: Kirigami.Units.iconSizes.smallMedium
                }

                ColumnLayout {
                    spacing: 0
                    Layout.fillWidth: true
                    PlasmaExtras.Heading {
                        level: 3
                        text: "Weave"
                    }
                    PlasmaComponents.Label {
                        font.pointSize: Kirigami.Theme.smallFont.pointSize
                        opacity: 0.72
                        text: root.daemonOnline
                            ? (root.connectedCount > 0 ? root.connectedCount + " connected • E2EE Mesh" : "Ready • Scanning LAN")
                            : "weaved daemon offline"
                    }
                }

                PlasmaComponents.ToolButton {
                    icon.name: "view-refresh-symbolic"
                    PlasmaComponents.ToolTip.text: "Refresh"
                    PlasmaComponents.ToolTip.visible: hovered
                    onClicked: root.refreshAll()
                }
                PlasmaComponents.ToolButton {
                    icon.name: "configure-symbolic"
                    PlasmaComponents.ToolTip.text: "Weave Settings"
                    PlasmaComponents.ToolTip.visible: hovered
                    onClicked: root.runCmd("weave-settings &")
                }
            }
        }

        contentItem: PlasmaComponents.ScrollView {
            contentWidth: availableWidth

            ColumnLayout {
                width: parent.width
                spacing: Kirigami.Units.smallSpacing

                // Audio Output Routing Mode Bar (Peer Only / Both / Per-App)
                RowLayout {
                    visible: root.daemonOnline && root.connectedCount > 0
                    Layout.fillWidth: true
                    Layout.leftMargin: Kirigami.Units.smallSpacing
                    Layout.rightMargin: Kirigami.Units.smallSpacing
                    Layout.topMargin: Kirigami.Units.smallSpacing
                    spacing: 4

                    PlasmaComponents.Label {
                        text: "Audio:"
                        font.pointSize: Kirigami.Theme.smallFont.pointSize
                        opacity: 0.78
                    }
                    PlasmaComponents.Button {
                        text: "Peer Only"
                        checkable: true
                        checked: root.selectedAudioMode === "exclusive"
                        Layout.fillWidth: true
                        PlasmaComponents.ToolTip.text: "Silence laptop speakers & play only on selected device (laptop volume controls it)"
                        PlasmaComponents.ToolTip.visible: hovered
                        onClicked: {
                            root.selectedAudioMode = "exclusive";
                            if (root.audioStatus.active && root.audioStatus.peer_id) {
                                root.startAudioWithMode(root.audioStatus.peer_id, "exclusive");
                            }
                        }
                    }
                    PlasmaComponents.Button {
                        text: "Both"
                        checkable: true
                        checked: root.selectedAudioMode === "both"
                        Layout.fillWidth: true
                        PlasmaComponents.ToolTip.text: "Play audio on both laptop speakers and selected device simultaneously"
                        PlasmaComponents.ToolTip.visible: hovered
                        onClicked: {
                            root.selectedAudioMode = "both";
                            if (root.audioStatus.active && root.audioStatus.peer_id) {
                                root.startAudioWithMode(root.audioStatus.peer_id, "both");
                            }
                        }
                    }
                    PlasmaComponents.Button {
                        text: "Per-App"
                        checkable: true
                        checked: root.selectedAudioMode === "virtual_only"
                        Layout.fillWidth: true
                        PlasmaComponents.ToolTip.text: "Create a 'Weave' virtual output sink so you can route individual apps in Plasma Volume"
                        PlasmaComponents.ToolTip.visible: hovered
                        onClicked: {
                            root.selectedAudioMode = "virtual_only";
                            if (root.audioStatus.active && root.audioStatus.peer_id) {
                                root.startAudioWithMode(root.audioStatus.peer_id, "virtual_only");
                            }
                        }
                    }
                }

                // Active Audio Relay Banner + Live Volume Slider
                Rectangle {
                    visible: root.audioStatus.active
                    Layout.fillWidth: true
                    Layout.margins: Kirigami.Units.smallSpacing
                    implicitHeight: audioBannerCol.implicitHeight + Kirigami.Units.largeSpacing
                    radius: Kirigami.Units.cornerRadius
                    color: Qt.rgba(Kirigami.Theme.highlightColor.r, Kirigami.Theme.highlightColor.g, Kirigami.Theme.highlightColor.b, 0.20)
                    border.color: Kirigami.Theme.highlightColor
                    border.width: 1

                    ColumnLayout {
                        id: audioBannerCol
                        anchors.fill: parent
                        anchors.margins: Kirigami.Units.smallSpacing
                        spacing: Kirigami.Units.smallSpacing

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Kirigami.Units.smallSpacing

                            Kirigami.Icon {
                                source: "audio-speakers-symbolic"
                                Layout.preferredWidth: Kirigami.Units.iconSizes.smallMedium
                                Layout.preferredHeight: Kirigami.Units.iconSizes.smallMedium
                            }

                            ColumnLayout {
                                Layout.fillWidth: true
                                spacing: 0
                                PlasmaComponents.Label {
                                    font.bold: true
                                    text: "Audio Relay Live"
                                }
                                PlasmaComponents.Label {
                                    font.pointSize: Kirigami.Theme.smallFont.pointSize
                                    opacity: 0.85
                                    elide: Text.ElideRight
                                    Layout.fillWidth: true
                                    text: {
                                        var modeLbl = root.audioStatus.mode === "both" ? "Both" : (root.audioStatus.mode === "virtual_only" ? "Per-App" : "Peer Only");
                                        return root.audioStatus.direction === "send_to_peer"
                                            ? (root.audioStatus.peer_name + " • " + modeLbl)
                                            : ("Listening to " + root.audioStatus.peer_name);
                                    }
                                }
                            }

                            PlasmaComponents.Button {
                                text: "Stop"
                                icon.name: "media-playback-stop-symbolic"
                                onClicked: root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.StopAudioRelay")
                            }
                        }

                        RowLayout {
                            visible: root.audioStatus.direction === "send_to_peer"
                            Layout.fillWidth: true
                            spacing: Kirigami.Units.smallSpacing

                            Kirigami.Icon {
                                source: volSlider.value === 0 ? "audio-volume-muted-symbolic" : "audio-volume-high-symbolic"
                                Layout.preferredWidth: Kirigami.Units.iconSizes.small
                                Layout.preferredHeight: Kirigami.Units.iconSizes.small
                            }

                            PlasmaComponents.Slider {
                                id: volSlider
                                Layout.fillWidth: true
                                from: 0
                                to: 150
                                stepSize: 5
                                value: root.audioStatus.volume_percent !== undefined ? root.audioStatus.volume_percent : 100
                                onMoved: {
                                    root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.SetAudioRelayVolume " + Math.round(value));
                                }
                            }

                            PlasmaComponents.Label {
                                text: Math.round(volSlider.value) + "%"
                                font.pointSize: Kirigami.Theme.smallFont.pointSize
                                Layout.minimumWidth: Kirigami.Units.gridUnit * 2
                            }
                        }
                    }
                }

                // Active Camera / Webcam Banner with 1-click Stop button
                Rectangle {
                    visible: root.cameraStatus.active
                    Layout.fillWidth: true
                    Layout.margins: Kirigami.Units.smallSpacing
                    implicitHeight: camBannerRow.implicitHeight + Kirigami.Units.largeSpacing
                    radius: Kirigami.Units.cornerRadius
                    color: Qt.rgba(Kirigami.Theme.positiveTextColor.r, Kirigami.Theme.positiveTextColor.g, Kirigami.Theme.positiveTextColor.b, 0.18)
                    border.color: Kirigami.Theme.positiveTextColor
                    border.width: 1

                    RowLayout {
                        id: camBannerRow
                        anchors.fill: parent
                        anchors.margins: Kirigami.Units.smallSpacing
                        spacing: Kirigami.Units.smallSpacing

                        Kirigami.Icon {
                            source: "camera-web-symbolic"
                            Layout.preferredWidth: Kirigami.Units.iconSizes.smallMedium
                            Layout.preferredHeight: Kirigami.Units.iconSizes.smallMedium
                        }

                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 0
                            PlasmaComponents.Label {
                                font.bold: true
                                text: "Camera / Webcam Live"
                            }
                            PlasmaComponents.Label {
                                font.pointSize: Kirigami.Theme.smallFont.pointSize
                                opacity: 0.85
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                                text: root.cameraStatus.direction === "sending"
                                    ? ("Sharing webcam → " + root.cameraStatus.peer_name)
                                    : ("Live from " + root.cameraStatus.peer_name + " (/dev/video10)")
                            }
                        }

                        PlasmaComponents.Button {
                            text: "Stop"
                            icon.name: "media-playback-stop-symbolic"
                            onClicked: root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.StopCamera")
                        }
                    }
                }

                // Active Deskflow Mouse & Keyboard Banner
                Rectangle {
                    visible: root.deskflowStatus.active
                    Layout.fillWidth: true
                    Layout.margins: Kirigami.Units.smallSpacing
                    implicitHeight: dfBannerRow.implicitHeight + Kirigami.Units.largeSpacing
                    radius: Kirigami.Units.cornerRadius
                    color: Qt.rgba(Kirigami.Theme.highlightColor.r, Kirigami.Theme.highlightColor.g, Kirigami.Theme.highlightColor.b, 0.16)
                    border.color: Kirigami.Theme.highlightColor
                    border.width: 1

                    RowLayout {
                        id: dfBannerRow
                        anchors.fill: parent
                        anchors.margins: Kirigami.Units.smallSpacing
                        spacing: Kirigami.Units.smallSpacing

                        Kirigami.Icon {
                            source: "input-mouse-symbolic"
                            Layout.preferredWidth: Kirigami.Units.iconSizes.smallMedium
                            Layout.preferredHeight: Kirigami.Units.iconSizes.smallMedium
                        }

                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 0
                            PlasmaComponents.Label {
                                font.bold: true
                                text: "Deskflow Mouse & KB Active"
                            }
                            PlasmaComponents.Label {
                                font.pointSize: Kirigami.Theme.smallFont.pointSize
                                opacity: 0.85
                                elide: Text.ElideRight
                                Layout.fillWidth: true
                                text: root.deskflowStatus.role === "server"
                                    ? ("Glide " + (root.deskflowStatus.edge || "top").toUpperCase() + " → " + root.deskflowStatus.peer_name)
                                    : "Receiving mouse & keyboard"
                            }
                        }

                        PlasmaComponents.Button {
                            text: "Stop"
                            icon.name: "media-playback-stop-symbolic"
                            onClicked: root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.StopDeskflow")
                        }
                    }
                }

                // Empty State
                PlasmaExtras.PlaceholderMessage {
                    visible: root.devices.length === 0
                    Layout.fillWidth: true
                    Layout.topMargin: Kirigami.Units.gridUnit * 2
                    iconName: root.daemonOnline ? "network-wireless-symbolic" : "dialog-warning-symbolic"
                    text: root.daemonOnline ? "No nearby devices yet" : "Weave daemon is not running"
                    explanation: root.daemonOnline
                        ? "Open Weave on your Android phone or Ubuntu desktop on the same Wi-Fi."
                        : "Start the background service with: systemctl --user start weaved"
                }

                // Device Cards
                Repeater {
                    model: root.devices
                    delegate: Rectangle {
                        required property var modelData
                        Layout.fillWidth: true
                        Layout.leftMargin: Kirigami.Units.smallSpacing
                        Layout.rightMargin: Kirigami.Units.smallSpacing
                        implicitHeight: cardCol.implicitHeight + Kirigami.Units.largeSpacing
                        radius: Kirigami.Units.cornerRadius
                        color: Qt.rgba(Kirigami.Theme.textColor.r, Kirigami.Theme.textColor.g, Kirigami.Theme.textColor.b, 0.06)
                        border.color: modelData.connected
                            ? Qt.rgba(Kirigami.Theme.positiveTextColor.r, Kirigami.Theme.positiveTextColor.g, Kirigami.Theme.positiveTextColor.b, 0.45)
                            : Qt.rgba(Kirigami.Theme.textColor.r, Kirigami.Theme.textColor.g, Kirigami.Theme.textColor.b, 0.12)
                        border.width: 1

                        ColumnLayout {
                            id: cardCol
                            anchors.fill: parent
                            anchors.margins: Kirigami.Units.smallSpacing * 1.5
                            spacing: Kirigami.Units.smallSpacing

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: Kirigami.Units.smallSpacing

                                Kirigami.Icon {
                                    source: modelData.kind === "phone"
                                        ? "smartphone-symbolic"
                                        : (modelData.kind === "desktop" ? "computer-symbolic" : "computer-laptop-symbolic")
                                    Layout.preferredWidth: Kirigami.Units.iconSizes.medium
                                    Layout.preferredHeight: Kirigami.Units.iconSizes.medium
                                }

                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 1
                                    PlasmaComponents.Label {
                                        font.bold: true
                                        text: modelData.device_name
                                        elide: Text.ElideRight
                                        Layout.fillWidth: true
                                    }
                                    PlasmaComponents.Label {
                                        font.pointSize: Kirigami.Theme.smallFont.pointSize
                                        opacity: 0.75
                                        text: {
                                            var bat = (modelData.battery_percent !== null && modelData.battery_percent !== undefined)
                                                ? (" • " + modelData.battery_percent + "%")
                                                : "";
                                            var st = (modelData.connected && modelData.trusted) ? "Connected"
                                                : (modelData.pairing_pending ? ("Verify [" + (modelData.sas_code || "") + "]")
                                                : (modelData.trusted ? "Offline" : "Nearby"));
                                            return modelData.os_name + bat + " — " + st;
                                        }
                                        elide: Text.ElideRight
                                        Layout.fillWidth: true
                                    }
                                }
                            }

                            // Action Row for Pairing
                            RowLayout {
                                visible: modelData.pairing_pending || !modelData.trusted
                                Layout.fillWidth: true
                                spacing: Kirigami.Units.smallSpacing

                                PlasmaComponents.Button {
                                    visible: modelData.pairing_pending
                                    text: "Trust & Pair"
                                    icon.name: "dialog-ok-apply-symbolic"
                                    Layout.fillWidth: true
                                    onClicked: root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.AcceptPair " + root.shellQuote(modelData.device_id))
                                }
                                PlasmaComponents.Button {
                                    visible: !modelData.pairing_pending && !modelData.trusted
                                    text: "Pair Device"
                                    icon.name: "network-connect-symbolic"
                                    Layout.fillWidth: true
                                    onClicked: root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.RequestPair " + root.shellQuote(modelData.device_id))
                                }
                            }

                            // Action Row for Connected Trusted Devices
                            Flow {
                                visible: modelData.connected && modelData.trusted
                                Layout.fillWidth: true
                                spacing: Kirigami.Units.smallSpacing

                                PlasmaComponents.Button {
                                    text: "Files"
                                    icon.name: "folder-pictures-symbolic"
                                    onClicked: root.runCmd("xdg-open \"$HOME/Weave/\"" + root.shellQuote(modelData.device_name))
                                }

                                PlasmaComponents.Button {
                                    text: "Play Audio"
                                    icon.name: "audio-speakers-symbolic"
                                    PlasmaComponents.ToolTip.text: "Play this PC's audio on " + modelData.device_name + " (" + root.selectedAudioMode + ")"
                                    PlasmaComponents.ToolTip.visible: hovered
                                    onClicked: root.startAudioWithMode(modelData.device_id, root.selectedAudioMode)
                                }

                                PlasmaComponents.Button {
                                    visible: modelData.kind !== "phone"
                                    text: "Listen"
                                    icon.name: "audio-headphones-symbolic"
                                    PlasmaComponents.ToolTip.text: "Hear " + modelData.device_name + "'s audio on this PC"
                                    PlasmaComponents.ToolTip.visible: hovered
                                    onClicked: root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.StartAudioRelayMode " + root.shellQuote(modelData.device_id) + " receive_from_peer " + root.shellQuote(root.selectedAudioMode))
                                }

                                PlasmaComponents.Button {
                                    visible: modelData.kind !== "phone"
                                    text: "Mouse & KB"
                                    icon.name: "input-mouse-symbolic"
                                    PlasmaComponents.ToolTip.text: "Enable Deskflow seamless screen-edge control with " + modelData.device_name
                                    PlasmaComponents.ToolTip.visible: hovered
                                    onClicked: root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.StartDeskflow " + root.shellQuote(modelData.device_id) + " ''")
                                }

                                PlasmaComponents.Button {
                                    text: modelData.kind === "phone" ? "Camera" : "Webcam"
                                    icon.name: "camera-web-symbolic"
                                    PlasmaComponents.ToolTip.text: "Use " + modelData.device_name + "'s camera as a virtual webcam here"
                                    PlasmaComponents.ToolTip.visible: hovered
                                    onClicked: root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.ControlCamera " + root.shellQuote(modelData.device_id) + " start rear_wide false true")
                                }

                                PlasmaComponents.Button {
                                    text: "Ring"
                                    icon.name: "notifications-symbolic"
                                    onClicked: root.runCmd("qdbus6 org.weave.Daemon1 /org/weave/Daemon1 org.weave.Daemon1.RingDevice " + root.shellQuote(modelData.device_id))
                                }
                            }
                        }
                    }
                }
            }
        }

        footer: PlasmaExtras.PlasmoidHeading {
            RowLayout {
                anchors.fill: parent
                PlasmaComponents.Button {
                    text: "Weave Devices"
                    icon.name: "system-file-manager-symbolic"
                    flat: true
                    onClicked: root.runCmd("xdg-open \"$HOME/Weave\"")
                }
                Item { Layout.fillWidth: true }
                PlasmaComponents.Button {
                    text: "Settings"
                    icon.name: "configure-symbolic"
                    flat: true
                    onClicked: root.runCmd("weave-settings &")
                }
            }
        }
    }
}
