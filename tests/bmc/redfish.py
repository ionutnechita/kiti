#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Minimal Redfish BMC emulator for the bare-metal lab (test use only).

Each system is a QEMU/KVM machine. "Power on" starts QEMU with the boot
device currently requested (network or disk) and the boot mode (Legacy:
SeaBIOS, UEFI: OVMF); "power off" stops it. Implements what Ironic's
`redfish` hardware type uses: service root, Systems (power state, boot
override, reset actions), Managers and Chassis, with HTTP Basic auth.
Standard library only.
"""

import argparse
import base64
import hmac
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

OVMF_CODE = "/usr/share/OVMF/OVMF_CODE_4M.fd"
OVMF_VARS = "/usr/share/OVMF/OVMF_VARS_4M.fd"
RESET_TYPES = ["On", "ForceOff", "GracefulShutdown", "ForceRestart", "GracefulRestart", "PushPowerButton"]
TARGETS = ["None", "Pxe", "Hdd"]
ENABLED = ["Disabled", "Once", "Continuous"]
MODES = ["Legacy", "UEFI"]


def log(msg):
    print(time.strftime("%H:%M:%S"), msg, flush=True)


class Machine:
    def __init__(self, index, name, mac, args):
        self.index = index
        self.name = name
        self.mac = mac
        self.memory = args.memory
        self.cpus = args.cpus
        self.state = os.path.join(args.state, name)
        self.disk = os.path.join(self.state, "disk.qcow2")
        self.vars = os.path.join(self.state, "OVMF_VARS.fd")
        self.qmp = os.path.join(self.state, "qmp.sock")
        self.console = os.path.join(self.state, "console.log")
        self.tap = f"tap{index}"
        self.uuid = str(uuid.uuid5(uuid.NAMESPACE_DNS, f"{name}.kiti-lab"))
        self.boot = {"enabled": "Disabled", "target": "None", "mode": args.boot_mode}
        self.proc = None
        self.lock = threading.RLock()
        os.makedirs(self.state, exist_ok=True)
        if not os.path.exists(self.disk):
            subprocess.run(["qemu-img", "create", "-q", "-f", "qcow2", self.disk, f"{args.disk}G"], check=True)
        if not os.path.exists(self.vars):
            shutil.copyfile(OVMF_VARS, self.vars)
        subprocess.run(["ip", "tuntap", "add", self.tap, "mode", "tap"], check=False, capture_output=True)
        subprocess.run(["ip", "link", "set", self.tap, "master", "br0", "up"], check=True)

    def powered(self):
        with self.lock:
            return self.proc is not None and self.proc.poll() is None

    def start(self):
        with self.lock:
            if self.powered():
                return
            target = self.boot["target"] if self.boot["enabled"] != "Disabled" else "None"
            if target == "Pxe":
                nic, disk = ",bootindex=1", ",bootindex=2"
            elif target == "Hdd":
                nic, disk = "", ",bootindex=1"
            else:
                nic, disk = ",bootindex=2", ",bootindex=1"
            if self.boot["enabled"] == "Once":
                self.boot["enabled"] = "Disabled"
            cmd = [
                "qemu-system-x86_64", "-name", self.name, "-enable-kvm", "-machine", "q35",
                "-cpu", "host", "-smp", str(self.cpus), "-m", str(self.memory),
                "-uuid", self.uuid, "-smbios", f"type=1,serial={self.name},uuid={self.uuid}",
                "-drive", f"file={self.disk},if=none,id=disk0,format=qcow2,cache=unsafe,discard=unmap",
                "-device", f"virtio-blk-pci,drive=disk0{disk}",
                "-netdev", f"tap,id=net0,ifname={self.tap},script=no,downscript=no",
                "-device", f"virtio-net-pci,netdev=net0,mac={self.mac}{nic}",
                "-display", "none", "-vga", "std",
                "-serial", f"file:{self.console}",
                "-qmp", f"unix:{self.qmp},server=on,wait=off",
            ]
            if self.boot["mode"] == "UEFI":
                cmd += [
                    "-drive", f"if=pflash,format=raw,readonly=on,file={OVMF_CODE}",
                    "-drive", f"if=pflash,format=raw,file={self.vars}",
                ]
            with open(self.console, "ab") as c:
                c.write(f"\n=== power on ({target}, {self.boot['mode']}) {time.ctime()} ===\n".encode())
            log(f"{self.name}: power on, boot {target} ({self.boot['mode']})")
            self.proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL)

    def stop(self):
        with self.lock:
            if not self.powered():
                return
            log(f"{self.name}: power off")
            self.proc.terminate()
            try:
                self.proc.wait(10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()

    def powerdown(self):
        """ACPI power button; the guest decides."""
        if not self.powered():
            return
        log(f"{self.name}: ACPI power button")
        try:
            with socket.socket(socket.AF_UNIX) as s:
                s.settimeout(5)
                s.connect(self.qmp)
                f = s.makefile("rw")
                f.readline()
                for c in ("qmp_capabilities", "system_powerdown"):
                    f.write(json.dumps({"execute": c}) + "\n")
                    f.flush()
                    f.readline()
        except OSError as e:
            log(f"{self.name}: QMP: {e}")

    def reset(self, kind):
        if kind == "On":
            self.start()
        elif kind == "ForceOff":
            self.stop()
        elif kind in ("GracefulShutdown", "PushPowerButton"):
            self.powerdown()
        elif kind in ("ForceRestart", "GracefulRestart"):
            # Restart with the boot device requested now, as firmware would.
            self.stop()
            self.start()
        else:
            raise ValueError(kind)

    def system(self):
        sid = f"/redfish/v1/Systems/{self.name}"
        return {
            "@odata.type": "#ComputerSystem.v1_10_0.ComputerSystem",
            "@odata.id": sid,
            "Id": self.name,
            "Name": self.name,
            "UUID": self.uuid,
            "SerialNumber": self.name,
            "Manufacturer": "kiti lab",
            "Model": "QEMU q35",
            "SystemType": "Physical",
            "PowerState": "On" if self.powered() else "Off",
            "Status": {"State": "Enabled", "Health": "OK"},
            "ProcessorSummary": {"Count": self.cpus, "Status": {"State": "Enabled"}},
            "MemorySummary": {"TotalSystemMemoryGiB": self.memory / 1024, "Status": {"State": "Enabled"}},
            "Boot": {
                "BootSourceOverrideEnabled": self.boot["enabled"],
                "BootSourceOverrideTarget": self.boot["target"],
                "BootSourceOverrideTarget@Redfish.AllowableValues": TARGETS,
                "BootSourceOverrideMode": self.boot["mode"],
                "BootSourceOverrideMode@Redfish.AllowableValues": MODES,
            },
            "EthernetInterfaces": {"@odata.id": f"{sid}/EthernetInterfaces"},
            "Links": {
                "Chassis": [{"@odata.id": f"/redfish/v1/Chassis/{self.name}"}],
                "ManagedBy": [{"@odata.id": f"/redfish/v1/Managers/{self.name}"}],
            },
            "Actions": {
                "#ComputerSystem.Reset": {
                    "target": f"{sid}/Actions/ComputerSystem.Reset",
                    "ResetType@Redfish.AllowableValues": RESET_TYPES,
                }
            },
        }

    def nic(self):
        return {
            "@odata.type": "#EthernetInterface.v1_4_0.EthernetInterface",
            "@odata.id": f"/redfish/v1/Systems/{self.name}/EthernetInterfaces/nic0",
            "Id": "nic0",
            "Name": "nic0",
            "MACAddress": self.mac,
            "PermanentMACAddress": self.mac,
            "LinkStatus": "LinkUp",
            "Status": {"State": "Enabled", "Health": "OK"},
        }

    def manager(self):
        return {
            "@odata.type": "#Manager.v1_5_0.Manager",
            "@odata.id": f"/redfish/v1/Managers/{self.name}",
            "Id": self.name,
            "Name": f"{self.name} BMC",
            "ManagerType": "BMC",
            "UUID": self.uuid,
            "Status": {"State": "Enabled", "Health": "OK"},
            "Links": {
                "ManagerForServers": [{"@odata.id": f"/redfish/v1/Systems/{self.name}"}],
                "ManagerForChassis": [{"@odata.id": f"/redfish/v1/Chassis/{self.name}"}],
            },
        }

    def chassis(self):
        return {
            "@odata.type": "#Chassis.v1_8_0.Chassis",
            "@odata.id": f"/redfish/v1/Chassis/{self.name}",
            "Id": self.name,
            "Name": self.name,
            "ChassisType": "RackMount",
            "PowerState": "On" if self.powered() else "Off",
            "Status": {"State": "Enabled", "Health": "OK"},
            "Links": {
                "ComputerSystems": [{"@odata.id": f"/redfish/v1/Systems/{self.name}"}],
                "ManagedBy": [{"@odata.id": f"/redfish/v1/Managers/{self.name}"}],
            },
        }


def collection(kind, odata_type, members):
    return {
        "@odata.type": f"#{odata_type}",
        "@odata.id": f"/redfish/v1/{kind}",
        "Name": f"{kind} Collection",
        "Members@odata.count": len(members),
        "Members": [{"@odata.id": m} for m in members],
    }


class Handler(BaseHTTPRequestHandler):
    server_version = "kiti-lab-bmc/1"
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *a):
        if os.environ.get("BMC_DEBUG"):
            log(fmt % a)

    def reply(self, code, body=None):
        data = b"" if body is None else json.dumps(body).encode()
        self.send_response(code)
        if body is not None:
            self.send_header("Content-Type", "application/json")
            self.send_header("OData-Version", "4.0")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def error(self, code, msg):
        self.reply(code, {"error": {"code": "Base.1.0.GeneralError", "message": msg}})

    def authorized(self):
        want = self.server.auth
        got = self.headers.get("Authorization", "")
        return hmac.compare_digest(got.encode(), want.encode())

    def route(self):
        path = self.path.split("?")[0].rstrip("/")
        if path in ("/redfish", "/redfish/v1"):
            return path, []
        if not self.authorized():
            self.send_response(401)
            self.send_header("WWW-Authenticate", 'Basic realm="kiti-lab"')
            self.send_header("Content-Length", "0")
            self.end_headers()
            return None, None
        return path, path.split("/")[3:]

    def body(self):
        n = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(n) if n else b"{}"
        try:
            return json.loads(raw or b"{}")
        except ValueError:
            return None

    def machine(self, name):
        return self.server.machines.get(name)

    def do_GET(self):
        path, parts = self.route()
        if path is None:
            return
        ms = self.server.machines
        if path == "/redfish":
            return self.reply(200, {"v1": "/redfish/v1/"})
        if path == "/redfish/v1":
            return self.reply(200, {
                "@odata.type": "#ServiceRoot.v1_5_0.ServiceRoot",
                "@odata.id": "/redfish/v1",
                "Id": "RootService",
                "Name": "kiti lab BMC",
                "RedfishVersion": "1.6.0",
                "UUID": str(uuid.uuid5(uuid.NAMESPACE_DNS, "kiti-lab")),
                "Systems": {"@odata.id": "/redfish/v1/Systems"},
                "Managers": {"@odata.id": "/redfish/v1/Managers"},
                "Chassis": {"@odata.id": "/redfish/v1/Chassis"},
            })
        kinds = {
            "Systems": ("ComputerSystemCollection.ComputerSystemCollection", Machine.system),
            "Managers": ("ManagerCollection.ManagerCollection", Machine.manager),
            "Chassis": ("ChassisCollection.ChassisCollection", Machine.chassis),
        }
        if len(parts) == 1 and parts[0] in kinds:
            t, _ = kinds[parts[0]]
            return self.reply(200, collection(parts[0], t, [f"{path}/{n}" for n in ms]))
        if len(parts) == 2 and parts[0] in kinds and self.machine(parts[1]):
            return self.reply(200, kinds[parts[0]][1](self.machine(parts[1])))
        if len(parts) >= 3 and parts[0] == "Systems" and parts[2] == "EthernetInterfaces" and self.machine(parts[1]):
            m = self.machine(parts[1])
            if len(parts) == 3:
                return self.reply(200, collection(
                    f"Systems/{m.name}/EthernetInterfaces",
                    "EthernetInterfaceCollection.EthernetInterfaceCollection",
                    [f"{path}/nic0"]))
            if len(parts) == 4 and parts[3] == "nic0":
                return self.reply(200, m.nic())
        self.error(404, f"{path} not found")

    def do_PATCH(self):
        path, parts = self.route()
        if path is None:
            return
        if len(parts) != 2 or parts[0] != "Systems" or not self.machine(parts[1]):
            return self.error(404, f"{path} not found")
        m = self.machine(parts[1])
        body = self.body()
        if body is None:
            return self.error(400, "malformed JSON")
        boot = body.get("Boot", {})
        checks = [("BootSourceOverrideEnabled", "enabled", ENABLED),
                  ("BootSourceOverrideTarget", "target", TARGETS),
                  ("BootSourceOverrideMode", "mode", MODES)]
        with m.lock:
            for key, field, allowed in checks:
                if key in boot and boot[key] not in allowed:
                    return self.error(400, f"{key}: {boot[key]} not in {allowed}")
            for key, field, _ in checks:
                if key in boot:
                    m.boot[field] = boot[key]
            if "BootSourceOverrideTarget" in boot and "BootSourceOverrideEnabled" not in boot \
                    and m.boot["enabled"] == "Disabled" and boot["BootSourceOverrideTarget"] != "None":
                m.boot["enabled"] = "Once"
        log(f"{m.name}: boot override {m.boot}")
        self.reply(204)

    def do_POST(self):
        path, parts = self.route()
        if path is None:
            return
        if len(parts) == 4 and parts[0] == "Systems" and parts[2:] == ["Actions", "ComputerSystem.Reset"] \
                and self.machine(parts[1]):
            body = self.body() or {}
            kind = body.get("ResetType")
            if kind not in RESET_TYPES:
                return self.error(400, f"ResetType {kind!r} not in {RESET_TYPES}")
            self.machine(parts[1]).reset(kind)
            return self.reply(204)
        self.error(404, f"{path} not found")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--listen", default="0.0.0.0")
    p.add_argument("--port", type=int, default=8000)
    p.add_argument("--user", default="admin")
    p.add_argument("--password-file", required=True)
    p.add_argument("--machine", action="append", default=[], help="NAME=MAC")
    p.add_argument("--memory", type=int, default=3072, help="MiB")
    p.add_argument("--cpus", type=int, default=2)
    p.add_argument("--disk", type=int, default=20, help="GiB")
    p.add_argument("--boot-mode", choices=MODES, default="Legacy")
    p.add_argument("--state", default="/var/lib/bmc")
    args = p.parse_args()

    with open(args.password_file) as f:
        password = f.read().strip()
    token = base64.b64encode(f"{args.user}:{password}".encode()).decode()
    machines = {}
    for i, spec in enumerate(args.machine, start=1):
        name, mac = spec.split("=", 1)
        machines[name] = Machine(i, name, mac, args)

    srv = ThreadingHTTPServer((args.listen, args.port), Handler)
    srv.daemon_threads = True
    srv.machines = machines
    srv.auth = f"Basic {token}"

    def shutdown(*_):
        for m in machines.values():
            m.stop()
        sys.exit(0)

    signal.signal(signal.SIGTERM, shutdown)
    signal.signal(signal.SIGINT, shutdown)
    log(f"Redfish on {args.listen}:{args.port}: {', '.join(machines)}")
    srv.serve_forever()


if __name__ == "__main__":
    main()
