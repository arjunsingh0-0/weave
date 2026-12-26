import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Meta from 'gi://Meta';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as MessageTray from 'resource:///org/gnome/shell/ui/messageTray.js';
import * as ModalDialog from 'resource:///org/gnome/shell/ui/modalDialog.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import * as QuickSettings from 'resource:///org/gnome/shell/ui/quickSettings.js';

const BUS_NAME = 'org.weave.Daemon1';
const OBJECT_PATH = '/org/weave/Daemon1';

const WEAVE_IFACE_XML = `
<node>
  <interface name="org.weave.Daemon1">
    <method name="GetLocalDevice"><arg type="s" direction="out"/></method>
    <method name="ListDevices"><arg type="s" direction="out"/></method>
    <method name="RequestPair"><arg type="s" direction="in"/><arg type="s" direction="out"/></method>
    <method name="AcceptPair"><arg type="s" direction="in"/><arg type="b" direction="out"/></method>
    <method name="RejectPair"><arg type="s" direction="in"/><arg type="b" direction="out"/></method>
    <method name="PushClipboard"><arg type="s" direction="in"/><arg type="b" direction="out"/></method>
    <method name="AcceptTransfer"><arg type="s" direction="in"/><arg type="b" direction="out"/></method>
    <method name="RejectTransfer"><arg type="s" direction="in"/><arg type="b" direction="out"/></method>
    <method name="SetDnd"><arg type="b" direction="in"/><arg type="b" direction="out"/></method>
    <method name="RingDevice"><arg type="s" direction="in"/><arg type="b" direction="out"/></method>
    <method name="ReplyNotification">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <method name="DismissNotification">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <method name="SendCallAction">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <method name="PushClipboardImage">
      <arg type="s" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <method name="ControlCamera">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="b" direction="in"/>
      <arg type="b" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <method name="RequestHotspot">
      <arg type="s" direction="in"/>
      <arg type="b" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <method name="ProximityCheck">
      <arg type="s" direction="in"/>
      <arg type="b" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <method name="StartAudioRelay">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <method name="StartAudioRelayMode">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="b" direction="out"/>
    </method>
    <method name="StopAudioRelay">
      <arg type="b" direction="out"/>
    </method>
    <method name="StopCamera">
      <arg type="b" direction="out"/>
    </method>
    <method name="StartDeskflow">
      <arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
      <arg type="s" direction="out"/>
    </method>
    <method name="StopDeskflow">
      <arg type="b" direction="out"/>
    </method>
    <signal name="DevicesChanged"/>
    <signal name="PairingRequested">
      <arg type="s" name="device_id"/>
      <arg type="s" name="device_name"/>
      <arg type="s" name="sas_code"/>
    </signal>
    <signal name="ClipboardReceived">
      <arg type="s" name="from_device_id"/>
      <arg type="s" name="from_device_name"/>
      <arg type="s" name="text"/>
      <arg type="s" name="otp_code"/>
    </signal>
    <signal name="FileOfferReceived">
      <arg type="s" name="transfer_id"/>
      <arg type="s" name="from_device_id"/>
      <arg type="s" name="from_device_name"/>
      <arg type="s" name="file_name"/>
      <arg type="t" name="size_bytes"/>
    </signal>
    <signal name="TransferProgress">
      <arg type="s" name="transfer_id"/>
      <arg type="s" name="file_name"/>
      <arg type="y" name="percent"/>
      <arg type="s" name="direction"/>
    </signal>
    <signal name="TransferCompleted">
      <arg type="s" name="transfer_id"/>
      <arg type="s" name="file_name"/>
      <arg type="s" name="saved_path"/>
      <arg type="s" name="direction"/>
    </signal>
    <signal name="HandoffUpdated">
      <arg type="s" name="from_device_id"/>
      <arg type="s" name="from_device_name"/>
      <arg type="s" name="app_id"/>
      <arg type="s" name="title"/>
      <arg type="s" name="uri"/>
    </signal>
    <signal name="DndChanged">
      <arg type="s" name="from_device_name"/>
      <arg type="b" name="enabled"/>
    </signal>
    <signal name="RingReceived">
      <arg type="s" name="from_device_name"/>
      <arg type="s" name="reason"/>
    </signal>
    <signal name="NotificationReceived">
      <arg type="s" name="from_device_id"/>
      <arg type="s" name="from_device_name"/>
      <arg type="s" name="notification_id"/>
      <arg type="s" name="app_name"/>
      <arg type="s" name="title"/>
      <arg type="s" name="body"/>
      <arg type="b" name="can_reply"/>
    </signal>
    <signal name="NotificationDismissed">
      <arg type="s" name="notification_id"/>
    </signal>
    <signal name="CallStateChanged">
      <arg type="s" name="from_device_id"/>
      <arg type="s" name="from_device_name"/>
      <arg type="s" name="call_id"/>
      <arg type="s" name="caller_name"/>
      <arg type="s" name="caller_number"/>
      <arg type="s" name="state"/>
      <arg type="s" name="audio_device"/>
    </signal>
    <signal name="ClipboardImageReceived">
      <arg type="s" name="from_device_id"/>
      <arg type="s" name="from_device_name"/>
      <arg type="s" name="mime_type"/>
      <arg type="s" name="data_b64"/>
    </signal>
    <signal name="CameraStatusChanged">
      <arg type="s" name="from_device_id"/>
      <arg type="s" name="from_device_name"/>
      <arg type="b" name="active"/>
      <arg type="s" name="lens"/>
      <arg type="b" name="torch"/>
    </signal>
    <signal name="HotspotStatusChanged">
      <arg type="s" name="from_device_id"/>
      <arg type="s" name="from_device_name"/>
      <arg type="b" name="active"/>
      <arg type="s" name="ssid"/>
      <arg type="s" name="network_type"/>
      <arg type="y" name="signal_bars"/>
    </signal>
    <signal name="ProximityChanged">
      <arg type="s" name="device_id"/>
      <arg type="s" name="device_name"/>
      <arg type="b" name="nearby"/>
      <arg type="n" name="rssi_dbm"/>
    </signal>
  </interface>
</node>
`;

const WeaveProxy = Gio.DBusProxy.makeProxyWrapper(WEAVE_IFACE_XML);

function iconForKind(kind) {
    switch (kind) {
    case 'phone':
        return 'phone-symbolic';
    case 'desktop':
        return 'computer-symbolic';
    case 'tablet':
        return 'tablet-symbolic';
    default:
        return 'laptop-symbolic';
    }
}

function formatBytes(bytes) {
    if (bytes < 1024)
        return `${bytes} B`;
    if (bytes < 1024 * 1024)
        return `${(bytes / 1024).toFixed(1)} KB`;
    if (bytes < 1024 * 1024 * 1024)
        return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function formatTimer(secs) {
    const m = String(Math.floor(secs / 60)).padStart(2, '0');
    const s = String(secs % 60).padStart(2, '0');
    return `${m}:${s}`;
}

const WeaveReplyDialog = GObject.registerClass(
class WeaveReplyDialog extends ModalDialog.ModalDialog {
    _init(appName, title, body, onSend) {
        super._init({styleClass: 'weave-reply-dialog'});
        this._onSend = onSend;

        const box = new St.BoxLayout({vertical: true, style_class: 'weave-reply-dialog'});
        box.add_child(new St.Label({text: `Reply via ${appName} — ${title}`, style: 'font-weight: 700; font-size: 14px;'}));
        if (body)
            box.add_child(new St.Label({text: body, style: 'opacity: 0.78; font-size: 12px;'}));

        this._entry = new St.Entry({
            hint_text: 'Type your reply…',
            can_focus: true,
            style_class: 'weave-reply-entry',
        });
        this._entry.clutter_text.connect('activate', () => this._submit());
        box.add_child(this._entry);
        this.contentLayout.add_child(box);

        this.addButton({label: 'Cancel', action: () => this.close(), key: Clutter.KEY_Escape});
        this.addButton({label: 'Send Reply', action: () => this._submit(), default: true});
    }

    open() {
        super.open();
        this._entry.grab_key_focus();
    }

    _submit() {
        const text = this._entry.get_text().trim();
        this.close();
        if (text.length > 0)
            this._onSend(text);
    }
});

const WeaveCallPill = GObject.registerClass(
class WeaveCallPill extends PanelMenu.Button {
    _init(extension) {
        super._init(0.5, 'Weave Active Call', false);
        this._extension = extension;
        this._activeCall = null;
        this._muted = false;
        this._seconds = 0;
        this._timerId = 0;

        this._pillBox = new St.BoxLayout({style_class: 'weave-call-pill'});
        this._icon = new St.Icon({icon_name: 'call-start-symbolic', icon_size: 14});
        this._label = new St.Label({text: '00:00', y_align: Clutter.ActorAlign.CENTER});
        this._pillBox.add_child(this._icon);
        this._pillBox.add_child(this._label);
        this.add_child(this._pillBox);

        this._callerItem = new PopupMenu.PopupMenuItem('Active Call');
        this._callerItem.sensitive = false;
        this._audioItem = new PopupMenu.PopupMenuItem('PipeWire Audio');
        this._audioItem.sensitive = false;

        this._muteItem = new PopupMenu.PopupMenuItem('Mute Microphone');
        this._muteItem.connect('activate', () => this._toggleMute());

        this._handoffItem = new PopupMenu.PopupMenuItem('Hand Off to Phone');
        this._handoffItem.connect('activate', () => {
            if (this._activeCall)
                this._extension.sendCallAction(this._activeCall.deviceId, this._activeCall.callId, 'handoff_to_phone', '');
        });

        this._hangupItem = new PopupMenu.PopupMenuItem('End Call');
        this._hangupItem.connect('activate', () => {
            if (this._activeCall)
                this._extension.sendCallAction(this._activeCall.deviceId, this._activeCall.callId, 'hangup', '');
        });

        this.menu.addMenuItem(this._callerItem);
        this.menu.addMenuItem(this._audioItem);
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        this.menu.addMenuItem(this._muteItem);
        this.menu.addMenuItem(this._handoffItem);
        this.menu.addMenuItem(this._hangupItem);

        this.visible = false;
    }

    startCall(deviceId, deviceName, callId, callerName, audioDevice) {
        this.stopCall();
        this._activeCall = {deviceId, deviceName, callId, callerName};
        this._muted = false;
        this._seconds = 0;
        this._callerItem.label.text = `${callerName} • ${deviceName}`;
        this._audioItem.label.text = `Audio: ${audioDevice || 'PipeWire'}`;
        this._muteItem.label.text = 'Mute Microphone';
        this._updateLabel();
        this.visible = true;

        this._timerId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 1, () => {
            this._seconds += 1;
            this._updateLabel();
            return GLib.SOURCE_CONTINUE;
        });
    }

    _updateLabel() {
        const who = this._activeCall?.callerName?.split(' ')[0] || 'Call';
        const muteTag = this._muted ? ' (Muted)' : '';
        this._label.text = `${formatTimer(this._seconds)} • ${who}${muteTag}`;
    }

    _toggleMute() {
        if (!this._activeCall)
            return;
        this._muted = !this._muted;
        this._muteItem.label.text = this._muted ? 'Unmute Microphone' : 'Mute Microphone';
        this._updateLabel();
        this._extension.sendCallAction(
            this._activeCall.deviceId,
            this._activeCall.callId,
            this._muted ? 'mute' : 'unmute',
            ''
        );
    }

    stopCall() {
        if (this._timerId) {
            GLib.Source.remove(this._timerId);
            this._timerId = 0;
        }
        this._activeCall = null;
        this.visible = false;
    }

    destroy() {
        this.stopCall();
        super.destroy();
    }
});

const WeaveCameraPill = GObject.registerClass(
class WeaveCameraPill extends PanelMenu.Button {
    _init(extension) {
        super._init(0.5, 'Weave Continuity Camera', false);
        this._extension = extension;
        this._deviceId = null;
        this._lens = 'rear_wide';
        this._torch = false;

        const box = new St.BoxLayout({style_class: 'weave-cam-pill'});
        box.add_child(new St.Icon({icon_name: 'camera-video-symbolic', icon_size: 14}));
        this._label = new St.Label({text: 'Phone Cam', y_align: Clutter.ActorAlign.CENTER});
        box.add_child(this._label);
        this.add_child(box);

        this._header = new PopupMenu.PopupMenuItem('Continuity Camera (PipeWire)');
        this._header.sensitive = false;
        this.menu.addMenuItem(this._header);
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        const wide = new PopupMenu.PopupMenuItem('Rear Wide Lens');
        wide.connect('activate', () => this._configure('rear_wide', this._torch));
        const desk = new PopupMenu.PopupMenuItem('Desk View (Ultra-Wide)');
        desk.connect('activate', () => this._configure('rear_ultrawide', this._torch));
        const front = new PopupMenu.PopupMenuItem('Front Camera');
        front.connect('activate', () => this._configure('front', this._torch));
        this._torchItem = new PopupMenu.PopupMenuItem('Studio Light: Off');
        this._torchItem.connect('activate', () => this._configure(this._lens, !this._torch));
        const stop = new PopupMenu.PopupMenuItem('Stop Continuity Camera');
        stop.connect('activate', () => {
            if (this._deviceId)
                this._extension.controlCamera(this._deviceId, 'stop', this._lens, false);
            this.visible = false;
        });

        this.menu.addMenuItem(wide);
        this.menu.addMenuItem(desk);
        this.menu.addMenuItem(front);
        this.menu.addMenuItem(this._torchItem);
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        this.menu.addMenuItem(stop);

        this.visible = false;
    }

    updateState(deviceId, deviceName, active, lens, torch) {
        this._deviceId = deviceId;
        this._lens = lens || 'rear_wide';
        this._torch = Boolean(torch);
        this._header.label.text = `${deviceName} • PipeWire Camera`;
        this._torchItem.label.text = `Studio Light: ${this._torch ? 'On' : 'Off'}`;
        this.visible = Boolean(active);
    }

    _configure(lens, torch) {
        if (!this._deviceId)
            return;
        this._lens = lens;
        this._torch = torch;
        this._torchItem.label.text = `Studio Light: ${this._torch ? 'On' : 'Off'}`;
        this._extension.controlCamera(this._deviceId, 'configure', lens, torch);
    }
});

const WeaveMenuToggle = GObject.registerClass(
class WeaveMenuToggle extends QuickSettings.QuickMenuToggle {
    _init(extension) {
        super._init({
            title: 'Weave',
            subtitle: 'Starting…',
            iconName: 'network-wireless-signal-excellent-symbolic',
            toggleMode: false,
        });

        this._extension = extension;
        this.menu.setHeader('network-wireless-signal-excellent-symbolic', 'Weave Continuity', 'Encrypted device mesh');

        this._devicesSection = new PopupMenu.PopupMenuSection();
        this.menu.addMenuItem(this._devicesSection);
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        const settingsItem = new PopupMenu.PopupMenuItem('Weave Settings…');
        settingsItem.connect('activate', () => {
            this.menu.close();
            this._extension.launchSettingsApp();
        });
        this.menu.addMenuItem(settingsItem);

        this.connect('clicked', () => this.menu.open());
    }

    updateDevices(devices, daemonOnline) {
        this._devicesSection.removeAll();

        if (!daemonOnline) {
            this.checked = false;
            this.subtitle = 'Daemon offline';
            const item = new PopupMenu.PopupMenuItem('Start weaved service to connect');
            item.sensitive = false;
            this._devicesSection.addMenuItem(item);
            return;
        }

        const connected = devices.filter(d => d.connected && d.trusted);
        this.checked = connected.length > 0;
        if (connected.length === 1)
            this.subtitle = connected[0].device_name;
        else if (connected.length > 1)
            this.subtitle = `${connected.length} devices`;
        else if (devices.length > 0)
            this.subtitle = `${devices.length} nearby`;
        else
            this.subtitle = 'No devices';

        if (devices.length === 0) {
            const empty = new PopupMenu.PopupMenuItem('Searching for nearby devices…');
            empty.sensitive = false;
            this._devicesSection.addMenuItem(empty);
            return;
        }

        for (const dev of devices) {
            const bat = dev.battery_percent !== null && dev.battery_percent !== undefined
                ? ` • ${dev.battery_percent}%`
                : '';
            const statusText = dev.connected && dev.trusted
                ? 'Connected'
                : dev.pairing_pending
                    ? `Verify [${dev.sas_code ?? ''}]`
                    : dev.trusted
                        ? 'Offline'
                        : 'Nearby';

            const sub = new PopupMenu.PopupSubMenuMenuItem(
                `${dev.device_name}${bat}`,
                true
            );
            sub.icon.icon_name = iconForKind(dev.kind);

            const statusRow = new PopupMenu.PopupMenuItem(`${dev.os_name} — ${statusText}`);
            statusRow.sensitive = false;
            sub.menu.addMenuItem(statusRow);

            if (dev.pairing_pending) {
                const acceptItem = new PopupMenu.PopupMenuItem(`Trust & Pair (${dev.sas_code ?? ''})`);
                acceptItem.connect('activate', () => this._extension.acceptPair(dev.device_id));
                sub.menu.addMenuItem(acceptItem);
            } else if (!dev.trusted) {
                const pairItem = new PopupMenu.PopupMenuItem('Pair Device');
                pairItem.connect('activate', () => this._extension.requestPair(dev.device_id));
                sub.menu.addMenuItem(pairItem);
            } else if (dev.connected) {
                const filesItem = new PopupMenu.PopupMenuItem(dev.kind === 'phone' ? 'Open Phone in Files' : 'Open PC Files');
                filesItem.connect('activate', () => this._extension.openPhoneInFiles(dev.device_name));
                sub.menu.addMenuItem(filesItem);

                const camItem = new PopupMenu.PopupMenuItem(dev.kind === 'phone' ? 'Continuity Camera (PipeWire)' : 'Use Remote PC Webcam');
                camItem.connect('activate', () => this._extension.controlCamera(dev.device_id, 'start', 'rear_wide', false));
                sub.menu.addMenuItem(camItem);

                const stopCamItem = new PopupMenu.PopupMenuItem('Stop Camera / Webcam');
                stopCamItem.connect('activate', () => this._extension.stopCamera());
                sub.menu.addMenuItem(stopCamItem);

                if (dev.kind === 'phone') {
                    const hsItem = new PopupMenu.PopupMenuItem('Instant Hotspot');
                    hsItem.connect('activate', () => this._extension.requestHotspot(dev.device_id, true));
                    sub.menu.addMenuItem(hsItem);
                } else {
                    const ctrlItem = new PopupMenu.PopupMenuItem('Start Seamless Mouse & Keyboard (Deskflow)');
                    ctrlItem.connect('activate', () => this._extension.startDeskflow(dev.device_id));
                    sub.menu.addMenuItem(ctrlItem);

                    const stopCtrlItem = new PopupMenu.PopupMenuItem('Stop Seamless Mouse & Keyboard');
                    stopCtrlItem.connect('activate', () => this._extension.stopDeskflow());
                    sub.menu.addMenuItem(stopCtrlItem);
                }

                const audioExclItem = new PopupMenu.PopupMenuItem('Play PC Audio Here (Peer Only)');
                audioExclItem.connect('activate', () => this._extension.startAudioRelayMode(dev.device_id, 'send_to_peer', 'exclusive'));
                sub.menu.addMenuItem(audioExclItem);

                const audioBothItem = new PopupMenu.PopupMenuItem('Play PC Audio on Both Devices');
                audioBothItem.connect('activate', () => this._extension.startAudioRelayMode(dev.device_id, 'send_to_peer', 'both'));
                sub.menu.addMenuItem(audioBothItem);

                const audioStopItem = new PopupMenu.PopupMenuItem('Stop Audio Relay');
                audioStopItem.connect('activate', () => this._extension.stopAudioRelay());
                sub.menu.addMenuItem(audioStopItem);

                const ringItem = new PopupMenu.PopupMenuItem('Ring Device');
                ringItem.connect('activate', () => this._extension.ringDevice(dev.device_id));
                sub.menu.addMenuItem(ringItem);
            }

            this._devicesSection.addMenuItem(sub);
        }
    }
});

const WeaveQuickIndicator = GObject.registerClass(
class WeaveQuickIndicator extends QuickSettings.SystemIndicator {
    _init(extension) {
        super._init();
        this._indicator = this._addIndicator();
        this._indicator.icon_name = 'phone-symbolic';
        this._indicator.visible = false;

        this.toggle = new WeaveMenuToggle(extension);
        this.quickSettingsItems.push(this.toggle);
    }

    setConnectedPhoneVisible(visible) {
        this._indicator.visible = visible;
    }
});

const WeaveLivePillButton = GObject.registerClass(
class WeaveLivePillButton extends PanelMenu.Button {
    _init(onActivate) {
        super._init(0.5, 'Weave Live Activity', true);
        this._onActivate = onActivate;
        this._box = new St.BoxLayout({style_class: 'weave-live-pill weave-handoff-pill'});
        this._label = new St.Label({text: '', y_align: Clutter.ActorAlign.CENTER});
        this._box.add_child(this._label);
        this.add_child(this._box);
        this.visible = false;
        this.connect('button-press-event', () => {
            this._onActivate();
            return Clutter.EVENT_STOP;
        });
    }

    showHandoff(title, fromName) {
        this._box.set_style_class_name('weave-live-pill weave-handoff-pill');
        this._label.text = `Resume: ${title} (${fromName})`;
        this.visible = true;
    }

    showTransfer(fileName, percent, direction) {
        this._box.set_style_class_name('weave-live-pill weave-transfer-pill');
        const verb = direction === 'outgoing' ? 'Sending' : 'Receiving';
        this._label.text = `${verb} ${fileName} ${percent}%`;
        this.visible = true;
    }

    clear() {
        this.visible = false;
    }
});

export default class WeaveExtension extends Extension {
    enable() {
        this._proxy = null;
        this._signalIds = [];
        this._ignoreNextClipboard = null;
        this._ignoreNextDnd = false;
        this._activeHandoff = null;
        this._handoffTimeoutId = 0;
        this._phoneNotifications = new Map();
        this._ringingNotification = null;

        this._quickIndicator = new WeaveQuickIndicator(this);
        Main.panel.statusArea.quickSettings.addExternalIndicator(this._quickIndicator);

        this._livePill = new WeaveLivePillButton(() => this._openActiveHandoff());
        Main.panel.addToStatusArea('weave-live-pill', this._livePill, 1, 'right');

        this._callPill = new WeaveCallPill(this);
        Main.panel.addToStatusArea('weave-call-pill', this._callPill, 1, 'right');

        this._camPill = new WeaveCameraPill(this);
        Main.panel.addToStatusArea('weave-cam-pill', this._camPill, 1, 'right');

        this._setupClipboardWatch();
        this._setupDndSync();
        this._connectDaemon();
    }

    disable() {
        if (this._handoffTimeoutId) {
            GLib.Source.remove(this._handoffTimeoutId);
            this._handoffTimeoutId = 0;
        }
        if (this._selectionSignalId) {
            global.display.get_selection().disconnect(this._selectionSignalId);
            this._selectionSignalId = 0;
        }
        if (this._notifSettings && this._dndSignalId) {
            this._notifSettings.disconnect(this._dndSignalId);
            this._dndSignalId = 0;
        }
        this._notifSettings = null;
        this._phoneNotifications.clear();
        this._ringingNotification = null;

        if (this._proxy) {
            for (const id of this._signalIds)
                this._proxy.disconnectSignal(id);
            if (this._ownerSignalId)
                this._proxy.disconnect(this._ownerSignalId);
            this._proxy = null;
        }
        this._signalIds = [];

        if (this._camPill) {
            this._camPill.destroy();
            this._camPill = null;
        }
        if (this._callPill) {
            this._callPill.destroy();
            this._callPill = null;
        }
        if (this._livePill) {
            this._livePill.destroy();
            this._livePill = null;
        }
        if (this._quickIndicator) {
            this._quickIndicator.quickSettingsItems.forEach(item => item.destroy());
            this._quickIndicator.destroy();
            this._quickIndicator = null;
        }
    }

    _connectDaemon() {
        this._proxy = new WeaveProxy(
            Gio.DBus.session,
            BUS_NAME,
            OBJECT_PATH,
            (_proxy, error) => {
                if (error) {
                    this._quickIndicator?.toggle.updateDevices([], false);
                    return;
                }
                this._refreshDevices();
            }
        );

        this._ownerSignalId = this._proxy.connect('notify::g-name-owner', () => {
            this._refreshDevices();
        });

        this._signalIds.push(
            this._proxy.connectSignal('DevicesChanged', () => this._refreshDevices()),
            this._proxy.connectSignal('PairingRequested', (_p, _s, [deviceId, deviceName, sasCode]) => {
                this._notifyWithActions(
                    `Pair with ${deviceName}?`,
                    `Verify encrypted code: ${sasCode}`,
                    [
                        {label: 'Trust & Pair', cb: () => this.acceptPair(deviceId)},
                        {label: 'Decline', cb: () => this.rejectPair(deviceId)},
                    ]
                );
                this._refreshDevices();
            }),
            this._proxy.connectSignal('ClipboardReceived', (_p, _s, [_id, fromName, text, otp]) => {
                this._ignoreNextClipboard = text;
                St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, text);
                const subtitle = otp
                    ? `2FA code ${otp} ready to paste (${fromName})`
                    : `Synced from ${fromName}`;
                Main.notify('Weave Clipboard', subtitle);
            }),
            this._proxy.connectSignal('FileOfferReceived', (_p, _s, [transferId, _id, fromName, fileName, sizeBytes]) => {
                this._notifyWithActions(
                    `AirDrop from ${fromName}`,
                    `${fileName} (${formatBytes(Number(sizeBytes))})`,
                    [
                        {label: 'Accept', cb: () => this._proxy?.AcceptTransferRemote(transferId)},
                        {label: 'Decline', cb: () => this._proxy?.RejectTransferRemote(transferId)},
                    ]
                );
            }),
            this._proxy.connectSignal('TransferProgress', (_p, _s, [_tid, fileName, percent, direction]) => {
                this._livePill?.showTransfer(fileName, Number(percent), direction);
            }),
            this._proxy.connectSignal('TransferCompleted', (_p, _s, [_tid, fileName, savedPath, direction]) => {
                this._livePill?.clear();
                if (direction === 'incoming') {
                    this._notifyWithActions(
                        'AirDrop Received',
                        `Saved ${fileName}`,
                        [{
                            label: 'Open File',
                            cb: () => Gio.AppInfo.launch_default_for_uri(`file://${savedPath}`, null),
                        }]
                    );
                } else {
                    Main.notify('AirDrop Sent', `Delivered ${fileName}`);
                }
            }),
            this._proxy.connectSignal('HandoffUpdated', (_p, _s, [_id, fromName, _appId, title, uri]) => {
                this._activeHandoff = {fromName, title, uri};
                this._livePill?.showHandoff(title, fromName);
                if (this._handoffTimeoutId)
                    GLib.Source.remove(this._handoffTimeoutId);
                this._handoffTimeoutId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 45, () => {
                    this._activeHandoff = null;
                    this._livePill?.clear();
                    this._handoffTimeoutId = 0;
                    return GLib.SOURCE_REMOVE;
                });
            }),
            this._proxy.connectSignal('DndChanged', (_p, _s, [fromName, enabled]) => {
                if (!this._notifSettings)
                    return;
                this._ignoreNextDnd = true;
                this._notifSettings.set_boolean('show-banners', !enabled);
                Main.notify('Weave Focus Sync', `${enabled ? 'Enabled' : 'Disabled'} from ${fromName}`);
            }),
            this._proxy.connectSignal('RingReceived', (_p, _s, [fromName, reason]) => {
                Main.notify(`Find My Device • ${fromName}`, reason);
            }),
            this._proxy.connectSignal('NotificationReceived', (_p, _s, [deviceId, fromName, notifId, appName, title, body, canReply]) => {
                const actions = [];
                if (canReply) {
                    actions.push({
                        label: 'Reply',
                        cb: () => {
                            const dlg = new WeaveReplyDialog(appName, title, body, replyText => {
                                this._proxy?.ReplyNotificationRemote(deviceId, notifId, replyText, () => {});
                            });
                            dlg.open();
                        },
                    });
                }
                actions.push({
                    label: 'Dismiss',
                    cb: () => this._proxy?.DismissNotificationRemote(deviceId, notifId, () => {}),
                });

                const n = this._notifyWithActions(`${appName} • ${fromName}`, `${title}: ${body}`, actions);
                if (n)
                    this._phoneNotifications.set(notifId, n);
            }),
            this._proxy.connectSignal('NotificationDismissed', (_p, _s, [notifId]) => {
                const n = this._phoneNotifications.get(notifId);
                if (n) {
                    n.destroy(MessageTray.NotificationDestroyedReason.DISMISSED);
                    this._phoneNotifications.delete(notifId);
                }
            }),
            this._proxy.connectSignal('CallStateChanged', (_p, _s, [deviceId, fromName, callId, callerName, callerNumber, state, audioDevice]) => {
                if (state === 'ringing') {
                    this._ringingNotification = this._notifyWithActions(
                        `Incoming Call • ${callerName}`,
                        `${callerNumber} via ${fromName} • Audio: ${audioDevice}`,
                        [
                            {label: 'Answer', cb: () => this.sendCallAction(deviceId, callId, 'answer', '')},
                            {label: 'Decline', cb: () => this.sendCallAction(deviceId, callId, 'decline', '')},
                            {label: 'Reply Busy', cb: () => this.sendCallAction(deviceId, callId, 'quick_reply_sms', 'In a meeting, calling you right back.')},
                        ]
                    );
                } else if (state === 'answered') {
                    if (this._ringingNotification) {
                        this._ringingNotification.destroy(MessageTray.NotificationDestroyedReason.DISMISSED);
                        this._ringingNotification = null;
                    }
                    this._callPill?.startCall(deviceId, fromName, callId, callerName, audioDevice);
                } else if (state === 'ended' || state === 'missed') {
                    if (this._ringingNotification) {
                        this._ringingNotification.destroy(MessageTray.NotificationDestroyedReason.DISMISSED);
                        this._ringingNotification = null;
                    }
                    this._callPill?.stopCall();
                }
            }),
            this._proxy.connectSignal('ClipboardImageReceived', (_p, _s, [_id, fromName, mimeType, dataB64]) => {
                try {
                    const bytes = GLib.base64_decode(dataB64);
                    this._ignoreNextImage = true;
                    St.Clipboard.get_default().set_content(
                        St.ClipboardType.CLIPBOARD,
                        mimeType || 'image/png',
                        new GLib.Bytes(bytes)
                    );
                    Main.notify('Weave Clipboard', `Image synced from ${fromName}`);
                } catch (_e) {}
            }),
            this._proxy.connectSignal('CameraStatusChanged', (_p, _s, [deviceId, fromName, active, lens, torch]) => {
                this._camPill?.updateState(deviceId, fromName, active, lens, torch);
                if (active)
                    Main.notify('Continuity Camera', `${fromName} mounted as a PipeWire webcam`);
            }),
            this._proxy.connectSignal('HotspotStatusChanged', (_p, _s, [_id, fromName, active, ssid, netType]) => {
                Main.notify(
                    'Weave Instant Hotspot',
                    active ? `Connecting to ${fromName} (${netType} • ${ssid})` : `Disconnected from ${fromName} hotspot`
                );
            }),
            this._proxy.connectSignal('ProximityChanged', (_p, _s, [_id, fromName, nearby]) => {
                Main.notify(
                    'Weave Proximity',
                    nearby ? `Unlocked via ${fromName}` : `${fromName} moved out of range`
                );
            })
        );
    }

    _setupClipboardWatch() {
        const selection = global.display.get_selection();
        this._selectionSignalId = selection.connect('owner-changed', (_sel, selectionType) => {
            if (selectionType !== Meta.SelectionType.SELECTION_CLIPBOARD)
                return;
            if (!this._proxy || !this._proxy.g_name_owner)
                return;

            St.Clipboard.get_default().get_text(St.ClipboardType.CLIPBOARD, (_clip, text) => {
                if (text && text.length > 0) {
                    if (this._ignoreNextClipboard === text) {
                        this._ignoreNextClipboard = null;
                        return;
                    }
                    this._proxy?.PushClipboardRemote(text, () => {});
                    return;
                }
                // Phase 5: Also sync copied PNG images / screenshots across GNOME devices!
                if (this._ignoreNextImage) {
                    this._ignoreNextImage = false;
                    return;
                }
                St.Clipboard.get_default().get_content(St.ClipboardType.CLIPBOARD, 'image/png', (_c, bytes) => {
                    if (!bytes)
                        return;
                    const arr = bytes.get_data();
                    if (!arr || arr.length === 0 || arr.length > 5 * 1024 * 1024)
                        return;
                    const b64 = GLib.base64_encode(arr);
                    this._proxy?.PushClipboardImageRemote(b64, () => {});
                });
            });
        });
    }

    _setupDndSync() {
        this._notifSettings = new Gio.Settings({schema_id: 'org.gnome.desktop.notifications'});
        this._dndSignalId = this._notifSettings.connect('changed::show-banners', () => {
            if (this._ignoreNextDnd) {
                this._ignoreNextDnd = false;
                return;
            }
            if (!this._proxy || !this._proxy.g_name_owner)
                return;
            const dndEnabled = !this._notifSettings.get_boolean('show-banners');
            this._proxy.SetDndRemote(dndEnabled, () => {});
        });
    }

    _refreshDevices() {
        if (!this._proxy || !this._proxy.g_name_owner) {
            this._quickIndicator?.toggle.updateDevices([], false);
            this._quickIndicator?.setConnectedPhoneVisible(false);
            return;
        }
        this._proxy.ListDevicesRemote(([json], err) => {
            if (err) {
                this._quickIndicator?.toggle.updateDevices([], false);
                return;
            }
            try {
                const devices = JSON.parse(json);
                this._quickIndicator?.toggle.updateDevices(devices, true);
                const hasConnectedPhone = devices.some(d => d.connected && d.trusted && d.kind === 'phone');
                this._quickIndicator?.setConnectedPhoneVisible(hasConnectedPhone);
            } catch (_e) {
                this._quickIndicator?.toggle.updateDevices([], false);
            }
        });
    }

    _openActiveHandoff() {
        if (!this._activeHandoff)
            return;
        let {uri} = this._activeHandoff;
        this._activeHandoff = null;
        this._livePill?.clear();
        uri = (uri || '').trim();
        if (!uri)
            return;
        if (!/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//.test(uri))
            uri = `https://${uri}`;
        try {
            const ctx = global.create_app_launch_context(0, -1);
            Gio.AppInfo.launch_default_for_uri(uri, ctx);
        } catch (_e) {
            try {
                Gio.Subprocess.new(['xdg-open', uri], Gio.SubprocessFlags.NONE);
            } catch (e2) {
                Main.notify('Weave Handoff Error', String(e2));
            }
        }
    }

    _notifyWithActions(title, body, actions) {
        try {
            const source = MessageTray.getSystemSource();
            const notification = new MessageTray.Notification({
                source,
                title,
                body,
                isTransient: false,
            });
            for (const act of actions)
                notification.addAction(act.label, act.cb);
            source.addNotification(notification);
            return notification;
        } catch (_e) {
            Main.notify(title, body);
            return null;
        }
    }

    requestPair(deviceId) {
        this._proxy?.RequestPairRemote(deviceId, ([sas], err) => {
            if (!err && sas)
                Main.notify('Weave Pairing Requested', `Verify code on peer device: ${sas}`);
        });
    }

    acceptPair(deviceId) {
        this._proxy?.AcceptPairRemote(deviceId, () => this._refreshDevices());
    }

    rejectPair(deviceId) {
        this._proxy?.RejectPairRemote(deviceId, () => this._refreshDevices());
    }

    ringDevice(deviceId) {
        this._proxy?.RingDeviceRemote(deviceId, () => {});
    }

    sendCallAction(deviceId, callId, action, smsText) {
        this._proxy?.SendCallActionRemote(deviceId, callId, action, smsText || '', () => {});
    }

    controlCamera(deviceId, action, lens, torch) {
        this._proxy?.ControlCameraRemote(deviceId, action, lens || 'rear_wide', Boolean(torch), true, () => {});
    }

    requestHotspot(deviceId, enable) {
        this._proxy?.RequestHotspotRemote(deviceId, Boolean(enable), () => {});
    }

    startAudioRelayMode(deviceId, direction, mode) {
        this._proxy?.StartAudioRelayModeRemote(deviceId, direction || 'send_to_peer', mode || 'exclusive', (_r, err) => {
            if (err)
                Main.notify('Weave Audio Relay Error', err.message);
            else
                Main.notify('Weave Audio Relay', `Audio Relay active (${mode || 'exclusive'})`);
        });
    }

    stopAudioRelay() {
        this._proxy?.StopAudioRelayRemote(() => {
            Main.notify('Weave Audio Relay', 'Audio Relay stopped — restored default speaker');
        });
    }

    stopCamera() {
        this._proxy?.StopCameraRemote(() => {
            Main.notify('Weave Camera', 'Camera / Webcam stopped');
        });
    }

    startDeskflow(deviceId) {
        this._proxy?.StartDeskflowRemote(deviceId, '', ([msg], err) => {
            if (err)
                Main.notify('Weave Deskflow Error', err.message);
            else
                Main.notify('Weave Deskflow', msg || 'Seamless mouse & keyboard active');
        });
    }

    stopDeskflow() {
        this._proxy?.StopDeskflowRemote(() => {
            Main.notify('Weave Deskflow', 'Seamless mouse & keyboard stopped');
        });
    }

    launchSettingsApp() {
        try {
            Gio.Subprocess.new(['weave-settings'], Gio.SubprocessFlags.NONE);
        } catch (_e) {
            Main.notify('Weave Settings', 'Run weave-settings from your application menu or terminal.');
        }
    }

    openPhoneInFiles(deviceName) {
        const home = GLib.get_home_dir();
        const target = deviceName
            ? `${home}/Weave/${deviceName}/Photos`
            : `${home}/Weave`;
        try {
            Gio.Subprocess.new(['nautilus', target], Gio.SubprocessFlags.NONE);
        } catch (_e) {
            try {
                Gio.Subprocess.new(['xdg-open', target], Gio.SubprocessFlags.NONE);
            } catch (_e2) {}
        }
    }
}
