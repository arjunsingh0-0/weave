"""
Weave Nautilus Extension — 1-click encrypted AirDrop directly from GNOME Files.
Install to: ~/.local/share/nautilus-python/extensions/weave_nautilus.py
Requires: python-nautilus (Arch/CachyOS) or python3-nautilus (Ubuntu)
"""

import json
from gi.repository import Gio, GLib, GObject, Nautilus

BUS_NAME = "org.weave.Daemon1"
OBJECT_PATH = "/org/weave/Daemon1"
IFACE_NAME = "org.weave.Daemon1"


class WeaveAirDropProvider(GObject.GObject, Nautilus.MenuProvider):
    def __init__(self):
        super().__init__()
        self._bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)

    def _list_connected_trusted_devices(self):
        try:
            res = self._bus.call_sync(
                BUS_NAME,
                OBJECT_PATH,
                IFACE_NAME,
                "ListDevices",
                None,
                GLib.VariantType("(s)"),
                Gio.DBusCallFlags.NONE,
                300,
                None,
            )
            devices = json.loads(res.unpack()[0])
            return [d for d in devices if d.get("trusted") and d.get("connected")]
        except Exception:
            return []

    def _send_files(self, _menu_item, device_id, file_paths):
        for path in file_paths:
            try:
                self._bus.call(
                    BUS_NAME,
                    OBJECT_PATH,
                    IFACE_NAME,
                    "SendFile",
                    GLib.Variant("(ss)", (device_id, path)),
                    None,
                    Gio.DBusCallFlags.NONE,
                    -1,
                    None,
                    None,
                )
            except Exception:
                pass

    def get_file_items(self, files):
        local_paths = []
        for f in files:
            if f.is_directory() or f.get_uri_scheme() != "file":
                continue
            loc = f.get_location()
            if loc and loc.get_path():
                local_paths.append(loc.get_path())

        if not local_paths:
            return []

        devices = self._list_connected_trusted_devices()
        if not devices:
            return []

        # Single connected device: zero-submenu 1-click AirDrop!
        if len(devices) == 1:
            dev = devices[0]
            item = Nautilus.MenuItem(
                name="Weave::SendSingle",
                label=f"Send via Weave to {dev['device_name']}",
                tip=f"AirDrop {len(local_paths)} file(s) over encrypted local link",
                icon="mail-send-symbolic",
            )
            item.connect("activate", self._send_files, dev["device_id"], local_paths)
            return [item]

        # Multiple connected devices (e.g. Pixel 9 Pro + Ubuntu Desktop): crisp submenu
        top_item = Nautilus.MenuItem(
            name="Weave::SendMenu",
            label="Send via Weave",
            tip="AirDrop selected file(s) to a nearby trusted device",
            icon="mail-send-symbolic",
        )
        submenu = Nautilus.Menu()
        top_item.set_submenu(submenu)

        for idx, dev in enumerate(devices):
            sub_item = Nautilus.MenuItem(
                name=f"Weave::SendDevice{idx}",
                label=dev["device_name"],
                tip=f"Send to {dev['device_name']} ({dev.get('os_name', 'Weave')})",
            )
            sub_item.connect("activate", self._send_files, dev["device_id"], local_paths)
            submenu.append_item(sub_item)

        return [top_item]
