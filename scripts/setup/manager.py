#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Loopback-only first install and lifecycle operations for managed Compose projects."""

import argparse
import fcntl
import hashlib
import hmac
import http.client
import json
import os
import re
import secrets
import shutil
import socket
import subprocess
import threading
import webbrowser
from http.cookies import SimpleCookie
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from time import gmtime, strftime
from urllib.parse import urlencode
from zoneinfo import available_timezones

HERE = Path(__file__).resolve().parent
INSTALL = HERE.parent / "install-docker.sh"
APPS = {
    "contacts": "Contacts",
    "crm": "CRM",
    "sale_management": "Sales",
    "purchase": "Purchase",
    "stock": "Inventory",
    "stock_barcode": "Barcodes",
    "point_of_sale": "Point of Sale",
    "pos_restaurant": "Restaurant",
    "mrp_planning": "Production Planning",
    "account_reporting": "Accounting & Reports",
    "project": "Projects",
    "hr_timesheet": "Timesheets",
    "helpdesk": "Helpdesk",
    "hr": "Employees",
    "hr_recruitment": "Recruitment",
    "hr_expense": "Expenses",
    "hr_leave": "Time Off",
    "approvals": "Approvals",
    "documents": "Documents",
    "sign": "Sign",
    "calendar": "Calendar",
    "mass_mailing": "Email Marketing",
    "web_map": "Map",
    "web_grid": "Period Grid",
    "ai_base": "AI Assistant",
}
PRESETS = {
    "services": (
        "Professional services",
        ["crm", "sale_management", "project", "hr_timesheet", "account_reporting"],
    ),
    "retail": ("Retail", ["point_of_sale", "stock", "purchase", "stock_barcode", "account_reporting"]),
    "distribution": (
        "Distribution",
        ["sale_management", "purchase", "stock", "web_map", "account_reporting"],
    ),
    "manufacturing": (
        "Manufacturing",
        ["mrp_planning", "purchase", "stock", "sale_management", "account_reporting"],
    ),
    "hospitality": ("Food & beverage", ["point_of_sale", "pos_restaurant", "stock", "purchase"]),
    "custom": ("Start small", []),
}
ZONES = sorted(available_timezones() | {"UTC"})
NAME = re.compile(r"[a-z][a-z0-9_-]{1,39}")
VOLUMES = ("pgdata", "pgsecret", "runtime")
COMPOSE = ["docker", "compose", "-f", "compose.yaml"]


class Refused(Exception):
    """Safe to show in the browser."""


def require(ok, reason):
    if not ok:
        raise Refused(reason)


def plan(body):
    industry = body.get("industry")
    require(isinstance(industry, str) and industry in PRESETS, "Select an industry.")
    mode = body.get("mode")
    require(mode in ("simple", "advanced"), "Choose Simple or Advanced.")
    modules = PRESETS[industry][1] if mode == "simple" else body.get("modules")
    require(
        isinstance(modules, list)
        and len(modules) <= len(APPS)
        and all(isinstance(m, str) and m in APPS for m in modules),
        "Check the application selection.",
    )
    modules = list(dict.fromkeys(["contacts", *modules]))
    if "pos_restaurant" in modules and "point_of_sale" not in modules:
        modules.append("point_of_sale")
    company = body.get("company")
    require(
        isinstance(company, str) and company.isprintable() and 0 < len(company.strip()) <= 100,
        "Enter a company name of up to 100 characters.",
    )
    zone = body.get("zone")
    require(zone in ZONES, "Choose a valid business time zone.")
    require(type(body.get("demo")) is bool, "Choose whether to include sample data.")
    major = body.get("postgres", 18)
    require(
        type(major) is int and (major == 18 or (mode == "advanced" and major == 19)),
        "Choose PostgreSQL 18 or 19.",
    )
    return {
        "company": company.strip(),
        "industry": industry,
        "zone": zone,
        "modules": modules,
        "demo": body["demo"],
        "postgres": major,
    }


def install_modules(modules):
    requested = ["web", *modules]
    for a, b, bridge in [
        ("sale_management", "stock", "sale_stock"),
        ("purchase", "stock", "purchase_stock"),
        ("sale_management", "crm", "sale_crm"),
        ("helpdesk", "hr_timesheet", "helpdesk_timesheet"),
    ]:
        if a in modules and b in modules:
            requested.append(bridge)
    return ",".join(requested)


def read(path):
    return path.read_text().strip()


def save(path, value):
    temp = path.with_suffix(".tmp")
    temp.write_text(json.dumps(value, ensure_ascii=False))
    temp.replace(path)


def run(where, *args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE):
    result = subprocess.run(
        args, cwd=where, stdin=stdin, stdout=stdout, stderr=subprocess.DEVNULL, check=True
    )
    return result.stdout.decode().strip() if result.stdout is not None else ""


def compose(folder, *args):
    project = read(folder / "project")
    require(re.fullmatch("erpforall-[0-9a-f]{16}", project), "Unrecognized installation.")
    return run(folder, *COMPOSE, "-p", project, *args)


def company_setup(folder, spec):
    # Resolve the actual bootstrap company. All changes go through the same ORM as the browser.
    require(
        compose(folder, "port", "app", "8080") == f"127.0.0.1:{spec['port']}",
        "Could not confirm the new application port.",
    )
    company_id, partner_id, admin_id = map(
        int,
        compose(
            folder,
            "exec",
            "-T",
            "db",
            "psql",
            "-XAtqw",
            "-U",
            "postgres",
            "-d",
            "erpforall",
            "-c",
            "SELECT c.id,c.partner_id,(SELECT id FROM res_users WHERE login='admin') FROM res_company c "
            "JOIN ir_model_data d ON d.res_id=c.id AND d.model='res.company' "
            "WHERE d.module='base' AND d.name='main_company'",
        ).split("|"),
    )
    origin = f"http://127.0.0.1:{spec['port']}"
    cookies = SimpleCookie()

    def request(path, data=None, form=False):
        headers = {
            "Origin": origin,
            "Sec-Fetch-Site": "same-origin",
            "Cookie": "; ".join(m.OutputString(attrs=[]) for m in cookies.values()),
        }
        if data is not None:
            headers["Content-Type"] = "application/x-www-form-urlencoded" if form else "application/json"
            data = urlencode(data) if form else json.dumps(data)
        conn = http.client.HTTPConnection("127.0.0.1", spec["port"], timeout=45)
        try:
            conn.request("GET" if data is None else "POST", path, data, headers)
            reply = conn.getresponse()
            for name, value in reply.getheaders():
                if name.lower() == "set-cookie":
                    cookies.load(value)
            require(
                reply.status in ((302, 303) if form else (200,)),
                "Company setup failed. Check the local ERP logs.",
            )
            return reply.read().decode()
        finally:
            conn.close()

    csrf = re.search(r'"csrf":"([^"]+)"', request("/erp/login"))
    require(csrf, "Cannot verify the sign-in page.")
    request(
        "/erp/login",
        {
            "db": "erpforall",
            "login": "admin",
            "csrf_token": csrf[1],
            "password": read(folder / "private/admin-password"),
        },
        True,
    )
    require("session_id" in cookies, "Could not verify the local administrator.")
    logout = re.search(r'"logout":"([^"]+)"', request("/erp"))
    require(logout, "Could not confirm the setup session.")
    try:
        for model, record, values in [
            ("res.company", company_id, {"name": spec["company"], "tz": spec["zone"]}),
            ("res.partner", partner_id, {"name": spec["company"]}),
            # The administrator was made before the company had its time zone.
            ("res.users", admin_id, {"tz": spec["zone"]}),
        ]:
            url = f"/erp/json/2/{model}/"
            request(url + "write", {"ids": [record], "vals": values})
            rows = json.loads(request(url + "read", {"ids": [record], "fields": list(values)}))
            require(
                len(rows) == 1 and all(rows[0].get(k) == v for k, v in values.items()),
                "The saved company details did not match the setup form.",
            )
    finally:
        request("/erp/session/logout", {"csrf_token": logout[1]}, True)


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def volumes(folder, archive, restore=False):
    # Cold snapshots preserve the cluster, roles and filestore together. Never unpack on the host.
    project = read(folder / "project")
    major = read(folder / "pg-version")
    require(
        re.fullmatch("erpforall-[0-9a-f]{16}", project) and re.fullmatch(r"[0-9]+", major),
        "Invalid database identity.",
    )
    args = ["docker", "run", "--rm", "-i", "--network", "none", "--read-only"]
    for name in VOLUMES:
        volume = f"{project}_{name}"
        owner = run(
            folder,
            "docker",
            "volume",
            "inspect",
            "-f",
            '{{ index .Labels "com.docker.compose.project" }}',
            volume,
        )
        require(owner == project, "Storage belongs to another project.")
        args.extend(
            [
                "--mount",
                f"type=volume,source={volume},target=/snapshot/{name}" + ("" if restore else ",readonly"),
            ]
        )
    args.extend(["--entrypoint", "tar", f"postgres:{major}", "-C", "/snapshot"])
    if restore:
        with archive.open("rb") as data:
            run(folder, *args, "-xpf", "-", stdin=data, stdout=subprocess.DEVNULL)
    else:
        with archive.open("xb") as data:
            run(folder, *args, "-cpf", "-", *VOLUMES, stdout=data)


class Manager:
    def __init__(self, root):
        self.root = root
        self.dbs = root / "databases"
        self.copies = root / "backups"
        for path in (root, self.dbs, self.copies):
            path.mkdir(mode=0o700, parents=True, exist_ok=True)
            require(
                not path.is_symlink()
                and path.stat().st_uid == os.getuid()
                and not path.stat().st_mode & 0o077,
                "Choose a private state directory (mode 700).",
            )
        self.busy = threading.Lock()

    def status(self):
        entries = []
        try:
            live = set(
                run(
                    self.root,
                    "docker",
                    "ps",
                    "--format",
                    '{{.Label "com.docker.compose.project"}}:{{.Label "com.docker.compose.service"}}',
                ).splitlines()
            )
            run(self.root, "docker", "compose", "version")
            available = True
        except (OSError, subprocess.CalledProcessError):
            live, available = set(), False
        for path in sorted(self.dbs.iterdir()):
            if path.is_symlink() or not NAME.fullmatch(path.name) or not (path / "setup.json").is_file():
                continue
            spec = json.loads(read(path / "setup.json"))
            folder = path / "instance"
            running = (folder / "project").exists() and read(folder / "project") + ":app" in live
            entries.append(dict(spec, name=path.name, running=running))
        copies = [
            dict(json.loads(read(p / "info.json")), key=p.name)
            for p in sorted(self.copies.iterdir(), reverse=True)
            if not p.is_symlink() and (p / "info.json").is_file()
        ]
        return {
            "docker": available,
            "entries": entries,
            "backups": copies,
            "apps": APPS,
            "presets": PRESETS,
            "zones": ZONES,
            "directory": str(self.root),
            "busy": self.busy.locked(),
        }

    def backup(self, path, spec):
        folder = path / "instance"
        require(
            spec["ready"] and not compose(folder, "ps", "--status", "running", "-q"),
            "Stop the database before making a consistent backup.",
        )
        for filename in (
            "image",
            "pg-version",
            "db-identity",
            "initialized",
            "private/admin-password",
            "private/runtime/owner-url",
            "private/runtime/request-url",
            "private/runtime/node-url",
        ):
            file = folder / filename
            require(
                file.is_file() and (filename == "initialized" or file.stat().st_size),
                "Installation files are incomplete. Restore the missing files before backing up or removing.",
            )
        key = strftime("%Y%m%dT%H%M%SZ", gmtime()) + "-" + secrets.token_hex(4)
        target = self.copies / key
        target.mkdir()
        try:
            shutil.copytree(
                folder, target / "instance", ignore=shutil.ignore_patterns("*.log", ".installing")
            )
            data = target / "volumes.tar"
            volumes(folder, data)
            info = dict(spec, source=path.name, size=data.stat().st_size, digest=digest(data))
            save(target / "info.json", info)
        except Exception:
            shutil.rmtree(target)
            raise
        return key

    def restore(self, source, path, port):
        folder = path / "instance"
        shutil.copytree(source / "instance", folder)
        project = "erpforall-" + secrets.token_hex(8)
        (folder / "project").write_text(project)
        (folder / "port").write_text(str(port))
        (folder / "configure-copy").touch()
        (folder / ".env").write_text(
            f"COMPOSE_PROJECT_NAME={project}\nERP_DOCKER_IMAGE={read(folder / 'image')}\nERP_DOCKER_PORT={port}\n"
        )
        compose(folder, "create", "--pull", "missing")
        volumes(folder, source / "volumes.tar", True)

    def change(self, body, report):
        action, name = body.get("action"), body.get("name")
        require(
            isinstance(name, str) and NAME.fullmatch(name),
            "Use 2–40 lowercase letters, digits, - or _ for the database ID.",
        )
        path = self.dbs / name
        require(not path.is_symlink(), "Invalid database directory.")
        folder, manifest = path / "instance", path / "setup.json"
        if action in ("create", "restore"):
            require(not path.exists(), "That database ID is in use.")
            port = body.get("port")
            require(type(port) is int and 1024 <= port <= 65535, "Enter a port from 1024 to 65535.")
            require(
                all(entry["port"] != port for entry in self.status()["entries"]), "Port already assigned."
            )
            with socket.socket() as test:
                try:
                    test.bind(("127.0.0.1", port))
                except OSError as exc:
                    raise Refused("Port unavailable. Try a different one.") from exc
            if action == "restore":
                key = body.get("backup")
                require(
                    isinstance(key, str) and re.fullmatch("[0-9]{8}T[0-9]{6}Z-[0-9a-f]{8}", key),
                    "Invalid backup.",
                )
                source = self.copies / key
                require(not source.is_symlink() and (source / "info.json").is_file(), "Backup not found.")
                report("Checking backup integrity")
                info = json.loads(read(source / "info.json"))
                require(
                    hmac.compare_digest(digest(source / "volumes.tar"), info["digest"]),
                    "Backup integrity check failed.",
                )
                spec = {k: info[k] for k in ("company", "industry", "zone", "modules", "demo")}
                spec["postgres"] = info.get("postgres", 18)
            else:
                spec = plan(body)
            path.mkdir()
            spec.update(port=port, ready=False, restored=action == "restore")
            save(manifest, spec)
            if action == "restore":
                report("Restoring isolated storage")
                self.restore(source, path, port)
                spec["ready"] = True
                save(manifest, spec)
                return "Copy restored and stopped. Review integrations before starting."
        else:
            require(manifest.is_file(), "Unknown database.")
            spec = json.loads(read(manifest))
            if action == "stop":
                report("Stopping services")
                compose(folder, "stop", "-t", "60")
                return "Stopped. Data and attachments are preserved."
            if action == "backup":
                report("Saving database and attachments")
                self.backup(path, spec)
                return "Backup saved. Restore it to create a separate copy."
            if action == "remove":
                require(body.get("confirm") == name, "Type the exact database ID to confirm.")
                report("Creating a backup before removal")
                self.backup(path, spec)
                compose(folder, "down", "--volumes")
                shutil.rmtree(path)
                return "Removed. A private backup was retained."
            require(action == "start" and (spec["ready"] or not spec["restored"]), "Invalid operation.")
        report("Preparing your workspace")
        command = [
            "bash",
            str(INSTALL),
            "--state-dir",
            str(folder),
            "--port",
            str(spec["port"]),
            "--pg-version",
            str(spec.get("postgres", 18)),
            "--modules",
            install_modules(spec["modules"]),
        ]
        if not spec["demo"]:
            command.append("--without-demo")
        with subprocess.Popen(
            command,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            errors="replace",
            stdin=subprocess.DEVNULL,
        ) as job:
            for line in job.stdout:
                if line.startswith("==> "):
                    report(line[4:].strip())
            require(
                job.wait() == 0,
                "Installation stopped. Check Docker, network and available space, then retry.",
            )
        if not spec["ready"]:
            report("Saving company details")
            company_setup(folder, spec)
            spec["ready"] = True
            save(manifest, spec)
        return "Your workspace is ready."


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        super().setup()
        self.connection.settimeout(15)

    def log_message(self, *_):
        pass

    def headers_for(self, mime, code=200):
        self.send_response(code)
        self.send_header("Content-Type", mime)
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header(
            "Content-Security-Policy",
            "default-src 'self'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'none'",
        )
        self.end_headers()

    def do_GET(self):
        files = {
            "/logo.svg": (
                HERE.parents[1] / "crates/erp-server/brand/erpforall-logo.svg",
                "image/svg+xml",
            ),
            "/": ("index.html", "text/html; charset=utf-8"),
            "/setup.js": ("setup.js", "text/javascript"),
            "/setup.css": ("setup.css", "text/css"),
            "/city.svg": ("city.svg", "image/svg+xml"),
        }
        if self.headers.get("Host") != self.server.host or self.path not in files:
            self.headers_for("text/plain", 404)
            return
        file, mime = files[self.path]
        self.headers_for(mime)
        self.wfile.write((HERE / file).read_bytes())

    def do_POST(self):
        if (
            self.path != "/manage"
            or self.headers.get("Host") != self.server.host
            or self.headers.get("Origin") != "http://" + self.server.host
            or self.headers.get("Content-Type") != "application/json"
            or not hmac.compare_digest(
                self.headers.get("X-Setup-Key", "").encode(), self.server.key.encode()
            )
        ):
            self.headers_for("text/plain", 403)
            return
        try:
            size = int(self.headers["Content-Length"])
            if not 0 < size <= 8192:
                raise ValueError
            body = json.loads(self.rfile.read(size))
            if not isinstance(body, dict):
                raise TypeError
        except (ValueError, TypeError, RecursionError):
            self.headers_for("text/plain", 400)
            return
        self.headers_for("application/x-ndjson")
        manager = self.server.manager

        def send(**data):
            try:
                self.wfile.write((json.dumps(data) + "\n").encode())
            except OSError:
                pass  # An install must finish even when its browser disconnects.

        try:
            if body.get("action") == "status":
                send(state=manager.status())
                return
            require(manager.busy.acquire(blocking=False), "Another operation is in progress.")
            try:
                message = manager.change(body, lambda text: send(progress=text))
            finally:
                manager.busy.release()
            send(message=message)
        except Refused as error:
            send(error=str(error))
        except (OSError, ValueError, subprocess.SubprocessError, http.client.HTTPException):
            send(
                error="Operation stopped. Verify the managed installation and Docker services before retrying."
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--state-dir", type=Path, default=Path.home() / ".erpforall" / "manager")
    parser.add_argument(
        "--port", type=int, default=0, help="Loopback manager port (default chooses a free port)"
    )
    parser.add_argument("--no-open", action="store_true")
    args = parser.parse_args()
    os.umask(0o077)
    manager = Manager(args.state_dir.absolute())
    with (manager.root / ".lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            parser.error("The manager is already running for this directory.")
        with ThreadingHTTPServer(("127.0.0.1", args.port), Handler) as server:
            server.daemon_threads = False
            server.host = f"127.0.0.1:{server.server_port}"
            server.key = secrets.token_urlsafe(32)
            server.manager = manager
            launch = manager.root / "open.html"
            launch.unlink(missing_ok=True)
            launch.write_text(
                f'<meta http-equiv="refresh" content="0;url=http://{server.host}/#{server.key}">'
            )
            print(f"Open {launch.as_uri()} to manage local databases. Press Ctrl+C to quit.", flush=True)
            try:
                if not args.no_open:
                    webbrowser.open(launch.as_uri())
                server.serve_forever()
            except KeyboardInterrupt:
                pass
            finally:
                launch.unlink(missing_ok=True)


if __name__ == "__main__":
    main()
