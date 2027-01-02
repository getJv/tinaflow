#!/usr/bin/env python3
"""X11 StatusNotifier host and screenshot checks for the E2E harness."""

import argparse
import json
import os
import queue
import sys
import threading
import time
import traceback
from pathlib import Path

PANEL_HEIGHT = 28
WATCHER_NAME = "org.kde.StatusNotifierWatcher"
WATCHER_PATH = "/StatusNotifierWatcher"
WATCHER_INTERFACE = "org.kde.StatusNotifierWatcher"
SNI_PATH = "/StatusNotifierItem"
SNI_IFACE = "org.kde.StatusNotifierItem"
MENU_IFACE = "com.canonical.dbusmenu"


def write_json(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")
    temporary.replace(path)


def remove_file(path):
    try:
        Path(path).unlink()
    except FileNotFoundError:
        pass


def run_host(state_dir):
    import dbus
    import dbus.mainloop.glib
    import dbus.service
    import tkinter as tk
    from gi.repository import GLib

    state_dir = Path(state_dir)
    state_dir.mkdir(parents=True, exist_ok=True)
    events = queue.Queue()
    dbus_ready = threading.Event()

    class StatusNotifierWatcher(dbus.service.Object):
        def __init__(self, bus):
            self.items = []
            self.host_registered = True
            name = dbus.service.BusName(WATCHER_NAME, bus=bus, do_not_queue=True)
            super().__init__(name, WATCHER_PATH)

        def _properties(self):
            return {
                "RegisteredStatusNotifierItems": dbus.Array(self.items, signature="s"),
                "IsStatusNotifierHostRegistered": dbus.Boolean(self.host_registered),
                "ProtocolVersion": dbus.Int32(0),
            }

        @dbus.service.method("org.freedesktop.DBus.Properties", in_signature="ss", out_signature="v")
        def Get(self, interface, prop):
            if interface != WATCHER_INTERFACE or prop not in self._properties():
                raise dbus.exceptions.DBusException(
                    "Unknown property", name="org.freedesktop.DBus.Error.UnknownProperty"
                )
            return self._properties()[prop]

        @dbus.service.method("org.freedesktop.DBus.Properties", in_signature="s", out_signature="a{sv}")
        def GetAll(self, interface):
            if interface != WATCHER_INTERFACE:
                return {}
            return self._properties()

        @dbus.service.method(WATCHER_INTERFACE, in_signature="s", out_signature="")
        def RegisterStatusNotifierItem(self, service):
            service = str(service)
            if service not in self.items:
                self.items.append(service)
                self.StatusNotifierItemRegistered(service)
            events.put(("item-registered", service))

        @dbus.service.method(WATCHER_INTERFACE, in_signature="s", out_signature="")
        def RegisterStatusNotifierHost(self, service):
            self.host_registered = True
            self.StatusNotifierHostRegistered()

        @dbus.service.signal(WATCHER_INTERFACE, signature="s")
        def StatusNotifierItemRegistered(self, service):
            pass

        @dbus.service.signal(WATCHER_INTERFACE, signature="s")
        def StatusNotifierItemUnregistered(self, service):
            pass

        @dbus.service.signal(WATCHER_INTERFACE, signature="")
        def StatusNotifierHostRegistered(self):
            pass

        @dbus.service.signal(WATCHER_INTERFACE, signature="")
        def StatusNotifierHostUnregistered(self):
            pass

    def watcher_main():
        try:
            dbus.mainloop.glib.threads_init()
            mainloop = dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
            bus = dbus.SessionBus(mainloop=mainloop)
            StatusNotifierWatcher(bus)
            loop = GLib.MainLoop()
            GLib.idle_add(lambda: (dbus_ready.set(), False)[1])
            loop.run()
        except Exception:
            traceback.print_exc()
            events.put(("fatal", traceback.format_exc()))

    def layout_item(layout):
        item_id = int(layout[0])
        properties = layout[1]
        children = layout[2]
        return {
            "id": item_id,
            "label": str(properties.get("label", properties.get("Label", ""))),
            "enabled": bool(properties.get("enabled", properties.get("Enabled", True))),
            "children": [layout_item(child) for child in children],
        }

    class Panel:
        def __init__(self):
            self.root = tk.Tk()
            self.root.title("Tinaflow E2E Top Panel")
            self.width = self.root.winfo_screenwidth()
            self.root.geometry(f"{self.width}x{PANEL_HEIGHT}+0+0")
            self.root.wm_attributes("-type", "dock")
            self.root.wm_attributes("-topmost", True)
            self.root.configure(background="#171d29")
            self.canvas = tk.Canvas(
                self.root,
                width=self.width,
                height=PANEL_HEIGHT,
                highlightthickness=0,
                bd=0,
                bg="#171d29",
            )
            self.canvas.pack(fill="both", expand=True)
            self.canvas.create_text(
                12,
                PANEL_HEIGHT // 2,
                anchor="w",
                text="Tinaflow E2E panel",
                fill="#aeb8ca",
                font=("TkDefaultFont", 9),
            )
            self.icon_x = self.width - 24
            self.icon_y = PANEL_HEIGHT // 2
            self.icon_items = [
                self.canvas.create_oval(
                    self.icon_x - 9,
                    self.icon_y - 9,
                    self.icon_x + 9,
                    self.icon_y + 9,
                    fill="#626975",
                    outline="#d5dce8",
                    width=1,
                    tags=("tray-icon",),
                ),
                self.canvas.create_text(
                    self.icon_x,
                    self.icon_y,
                    text="T",
                    fill="#111722",
                    font=("TkDefaultFont", 8, "bold"),
                    tags=("tray-icon",),
                ),
            ]
            self.canvas.tag_bind("tray-icon", "<Button-1>", self.toggle_menu)
            self.service = None
            self.menu_path = "/MenuBar"
            self.menu_items = []
            self.menu = None
            self.client_bus = None
            self.menu_interface = None
            self.ready_written = False
            self.root.after(30, self.poll)
            self.root.after(150, self.apply_strut)

        def apply_strut(self):
            try:
                from Xlib import Xatom, display

                connection = display.Display()
                window = connection.create_resource_object("window", self.root.winfo_id())
                parent = window.query_tree().parent
                if parent and parent.id != connection.screen().root.id:
                    window = parent
                window_type = connection.intern_atom("_NET_WM_WINDOW_TYPE")
                dock = connection.intern_atom("_NET_WM_WINDOW_TYPE_DOCK")
                strut = connection.intern_atom("_NET_WM_STRUT")
                strut_partial = connection.intern_atom("_NET_WM_STRUT_PARTIAL")
                window.change_property(window_type, Xatom.ATOM, 32, [dock])
                window.change_property(strut, Xatom.CARDINAL, 32, [0, 0, PANEL_HEIGHT, 0])
                window.change_property(
                    strut_partial,
                    Xatom.CARDINAL,
                    32,
                    [0, 0, PANEL_HEIGHT, 0, 0, 0, 0, 0, 0, self.width - 1, 0, 0],
                )
                connection.sync()
            except Exception:
                traceback.print_exc()

        def poll(self):
            while True:
                try:
                    kind, value = events.get_nowait()
                except queue.Empty:
                    break
                if kind == "item-registered":
                    self.register_item(value)
            if dbus_ready.is_set() and not self.ready_written:
                self.ready_written = True
                write_json(
                    state_dir / "host-ready.json",
                    {
                        "pid": os.getpid(),
                        "screen_width": self.width,
                        "panel_height": PANEL_HEIGHT,
                        "icon_x": self.icon_x,
                        "icon_y": self.icon_y,
                    },
                )
            self.root.after(30, self.poll)

        def private_bus(self):
            if self.client_bus is None:
                self.client_bus = dbus.bus.BusConnection(os.environ["DBUS_SESSION_BUS_ADDRESS"])
            return self.client_bus

        def register_item(self, service):
            try:
                bus = self.private_bus()
                sni_object = bus.get_object(service, SNI_PATH)
                properties = dbus.Interface(sni_object, "org.freedesktop.DBus.Properties").GetAll(SNI_IFACE)
                self.service = service
                self.menu_path = str(properties.get("Menu", "/MenuBar"))
                menu_object = bus.get_object(service, self.menu_path)
                self.menu_interface = dbus.Interface(menu_object, MENU_IFACE)
                self.load_menu()
                self.canvas.itemconfigure(self.icon_items[0], fill="#9aa0a6")
                write_json(
                    state_dir / "item-ready.json",
                    {
                        "service": service,
                        "title": str(properties.get("Title", "")),
                        "menu_path": self.menu_path,
                        "items": self.menu_items,
                    },
                )
            except Exception:
                traceback.print_exc()
                write_json(state_dir / "host-error.json", {"error": traceback.format_exc()})

        def load_menu(self):
            revision, layout = self.menu_interface.GetLayout(0, -1, dbus.Array([], signature="s"))
            root_item = layout_item(layout)
            items = []

            def walk(item):
                if item["id"] != 0 and item["label"]:
                    items.append(
                        {"id": item["id"], "label": item["label"], "enabled": item["enabled"]}
                    )
                for child in item["children"]:
                    walk(child)

            for child in root_item["children"]:
                walk(child)
            self.menu_items = items
            print(f"dbus menu revision {revision}: {[item['label'] for item in items]}", flush=True)

        def toggle_menu(self, _event):
            if self.menu is not None:
                self.close_menu()
                return
            if not self.menu_items:
                print("tray icon clicked before a menu was registered", flush=True)
                return
            menu = tk.Menu(
                self.root,
                tearoff=False,
                bg="#202636",
                fg="#eef2fc",
                activebackground="#3e4d67",
                activeforeground="#ffffff",
                disabledforeground="#70798c",
                bd=1,
                relief="solid",
            )
            for item in self.menu_items:
                menu.add_command(
                    label=item["label"],
                    state="normal" if item["enabled"] else "disabled",
                    command=lambda item_id=item["id"]: self.activate_item(item_id),
                )
            self.menu = menu
            x = max(0, self.width - 245)
            menu.tk_popup(x, PANEL_HEIGHT)
            self.root.update_idletasks()
            self.write_menu_geometry(menu)
            print("tray menu posted", flush=True)

        def write_menu_geometry(self, menu):
            entries = []
            try:
                root_x = menu.winfo_rootx()
                root_y = menu.winfo_rooty()
                width = menu.winfo_width()
                count = len(self.menu_items)
                total_height = menu.winfo_height()
                for index, item in enumerate(self.menu_items):
                    top = menu.yposition(index)
                    if index + 1 < count:
                        bottom = menu.yposition(index + 1)
                    else:
                        bottom = total_height
                    entries.append(
                        {
                            "id": item["id"],
                            "label": item["label"],
                            "x": root_x + width // 2,
                            "y": root_y + (top + bottom) // 2,
                            "x0": root_x,
                            "x1": root_x + width,
                            "y0": root_y + top,
                            "y1": root_y + bottom,
                        }
                    )
                if not entries or any(entry["y1"] <= entry["y0"] for entry in entries):
                    raise RuntimeError("invalid menu geometry")
            except Exception:
                entries = []
                for index, item in enumerate(self.menu_items):
                    height = 28
                    entries.append(
                        {
                            "id": item["id"],
                            "label": item["label"],
                            "x": max(0, self.width - 245) + 100,
                            "y": PANEL_HEIGHT + index * height + height // 2,
                            "x0": max(0, self.width - 245),
                            "x1": self.width,
                            "y0": PANEL_HEIGHT + index * height,
                            "y1": PANEL_HEIGHT + (index + 1) * height,
                        }
                    )
            write_json(state_dir / "menu.json", {"entries": entries})

        def close_menu(self):
            if self.menu is not None:
                try:
                    self.menu.unpost()
                except Exception:
                    pass
                self.menu = None
            remove_file(state_dir / "menu.json")

        def activate_item(self, item_id):
            label = next((item["label"] for item in self.menu_items if item["id"] == item_id), "?")
            print(f"menu item clicked: {label} ({item_id})", flush=True)
            self.close_menu()
            try:
                self.menu_interface.Event(
                    dbus.Int32(item_id),
                    dbus.String("clicked"),
                    dbus.String("", variant_level=1),
                    dbus.UInt32(int(time.time())),
                )
                try:
                    self.menu_interface.Event(
                        dbus.Int32(0),
                        dbus.String("closed"),
                        dbus.String("", variant_level=1),
                        dbus.UInt32(int(time.time())),
                    )
                except Exception:
                    pass
            except Exception:
                traceback.print_exc()
                write_json(state_dir / "host-error.json", {"error": traceback.format_exc()})

    watcher_thread = threading.Thread(target=watcher_main, name="sni-watcher", daemon=True)
    watcher_thread.start()
    panel = Panel()
    try:
        panel.root.mainloop()
    finally:
        remove_file(state_dir / "host-ready.json")
        remove_file(state_dir / "item-ready.json")
        remove_file(state_dir / "menu.json")


def close_enough(pixel, target, tolerance=8):
    return all(abs(int(pixel[index]) - target[index]) <= tolerance for index in range(3))


def check_image(args):
    from PIL import Image

    image = Image.open(args.image).convert("RGB")
    x, y, width, height = args.x, args.y, args.width, args.height
    crop = image.crop((x, y, x + width, y + height))
    pixels = list(crop.getdata())
    total = max(1, len(pixels))
    panel = (20, 23, 31)
    surface = (27, 31, 42)
    text = (240, 243, 249)
    red = (185, 50, 59)
    accent = (43, 116, 228)

    panel_count = sum(1 for pixel in pixels if close_enough(pixel, panel, 8))
    text_count = sum(1 for pixel in pixels if close_enough(pixel, text, 18))
    panel_ratio = panel_count / total
    failures = []
    if panel_ratio < 0.22:
        failures.append(f"{args.page}: window looks partially rendered (panel coverage {panel_ratio:.2%})")
    if text_count < 8:
        failures.append(f"{args.page}: little or no visible text was rendered ({text_count} text pixels)")

    row_bands = 0
    footer_red_pixels = 0
    if args.page == "uninstall":
        inset_x = max(6, min(28, width // 12))
        rows = []
        for row in range(height):
            samples = [crop.getpixel((column, row)) for column in range(inset_x, width - inset_x, 3)]
            if samples:
                rows.append(sum(1 for pixel in samples if close_enough(pixel, accent, 10)))
            else:
                rows.append(0)
        in_band = False
        band_start = 0
        bands = []
        for row, count in enumerate(rows + [0]):
            if count >= 2 and not in_band:
                in_band = True
                band_start = row
            elif count < 2 and in_band:
                in_band = False
                if row - band_start >= 5:
                    bands.append((band_start, row))
        row_bands = len(bands)
        footer_top = max(0, height - 110)
        footer_red_pixels = sum(
            1
            for row in range(footer_top, height)
            for column in range(width)
            if close_enough(crop.getpixel((column, row)), red, 16)
        )
        if row_bands < 6:
            failures.append(f"uninstall: only {row_bands} of 6 checked component rows appear visible")
        if footer_red_pixels < 12:
            failures.append("uninstall: footer buttons are not visible inside the window")

    result = {
        "page": args.page,
        "panel_ratio": panel_ratio,
        "text_pixels": text_count,
        "uninstall_row_bands": row_bands,
        "footer_red_pixels": footer_red_pixels,
        "failures": failures,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    for failure in failures:
        print(failure)
    return 1 if failures else 0


def main():
    parser = argparse.ArgumentParser()
    subcommands = parser.add_subparsers(dest="command", required=True)
    host = subcommands.add_parser("host")
    host.add_argument("--state-dir", required=True, type=Path)
    check = subcommands.add_parser("check-image")
    check.add_argument("--image", required=True, type=Path)
    check.add_argument("--output", required=True, type=Path)
    check.add_argument("--page", required=True, choices=["hotkey", "history", "uninstall"])
    for name in ["x", "y", "width", "height"]:
        check.add_argument(f"--{name}", required=True, type=int)
    args = parser.parse_args()
    if args.command == "host":
        run_host(args.state_dir)
        return 0
    return check_image(args)


if __name__ == "__main__":
    sys.exit(main())
