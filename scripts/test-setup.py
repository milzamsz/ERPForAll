#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Offline tests of the private setup manager, without access to Docker or customer data."""

import http.client
import importlib.util
import json
import secrets
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("manager", Path(__file__).parent / "setup/manager.py")
manager = importlib.util.module_from_spec(spec)
spec.loader.exec_module(manager)


def form(**changes):
    return {
        "name": "test",
        "action": "create",
        "company": "Contoh",
        "industry": "services",
        "mode": "simple",
        "demo": False,
        "zone": "UTC",
        "port": 18069,
        **changes,
    }


class SetupTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.app = manager.Manager(Path(temporary.name))

    def test_presets_and_automatic_bridges(self):
        addons = Path(__file__).resolve().parents[1] / "addons"
        for key in manager.PRESETS:
            selected = manager.plan(form(industry=key))["modules"]
            self.assertEqual(selected[0], "contacts")
            self.assertEqual(len(selected), len(set(selected)))
        selected = manager.plan(form(mode="advanced", modules=list(manager.APPS)))["modules"]
        apps = manager.install_modules(selected).split(",")
        self.assertTrue({"sale_stock", "purchase_stock", "sale_crm", "helpdesk_timesheet"} <= set(apps))
        for name in apps:
            self.assertTrue((addons / name / "manifest.toml").is_file(), name)

    def test_simple_ignores_unselected_extras_and_defaults_to_empty(self):
        selected = manager.plan(form(industry="custom", modules=["ai_base"]))
        self.assertEqual(selected["modules"], ["contacts"])
        self.assertFalse(selected["demo"])
        self.assertEqual(selected["postgres"], 18)
        advanced = manager.plan(form(mode="advanced", modules=["pos_restaurant"], demo=True, postgres=19))
        self.assertEqual(advanced["postgres"], 19)
        self.assertIn("point_of_sale", advanced["modules"])

    def test_invalid_plans(self):
        for changes in [
            {"mode": "advanced", "modules": ["--help"]},
            {"postgres": 17},
            {"zone": "../ UTC"},
            {"mode": "unknown"},
            {"demo": "false"},
            {"company": " "},
            {"industry": "other"},
        ]:
            with self.subTest(changes=changes), self.assertRaises(manager.Refused):
                manager.plan(form(**changes))

    def test_rejects_unsafe_or_duplicate_ids_and_unconfirmed_removal(self):
        root = self.app.dbs / "test"
        root.mkdir()
        manager.save(root / "setup.json", {"ready": True, "port": 18069})
        for changes in [
            {"name": "../danger"},
            {},
            {"action": "remove", "confirm": "different"},
            {"name": "other", "port": False},
            {"action": "start", "name": "not-installed"},
        ]:
            with self.subTest(changes=changes), self.assertRaises(manager.Refused):
                self.app.change(form(**changes), lambda _: None)
        self.assertTrue(root.exists())

    def test_backup_requires_stopped_services_and_restore_checks_digest_before_copy(self):
        with patch.object(manager, "compose", return_value="running"), self.assertRaises(manager.Refused):
            self.app.backup(self.app.dbs / "test", {"ready": True})
        source = self.app.copies / "20260430T123456Z-12345678"
        source.mkdir()
        manager.save(source / "info.json", {"digest": "invalid"})
        (source / "volumes.tar").write_bytes(b"corrupted")
        with (
            patch.object(self.app, "status", return_value={"entries": []}),
            patch.object(manager.socket, "socket"),
            self.assertRaisesRegex(manager.Refused, "integrity"),
        ):
            self.app.change(form(action="restore", name="copy", backup=source.name), lambda _: None)
        self.assertFalse((self.app.dbs / "copy").exists())

    def test_company_and_administrator_get_the_chosen_time_zone(self):
        folder = self.app.dbs / "test"
        (folder / "private").mkdir(parents=True)
        (folder / "private/admin-password").write_text(secrets.token_urlsafe(16))
        saved = {}

        class Connection:
            def __init__(self, *_, **__):
                pass

            def request(self, _method, path, data, _headers):
                self.status, self.headers, self.body = 200, [], "{}"
                if path == "/erp/login" and data is None:
                    self.body = '{"csrf":"token"}'
                elif path == "/erp":
                    self.body = '{"logout":"token"}'
                elif path in ("/erp/login", "/erp/session/logout"):
                    self.status, self.headers = 303, [("Set-Cookie", "session_id=test")]
                else:
                    model, method = path.removeprefix("/erp/json/2/").split("/")
                    body = json.loads(data)
                    key = (model, body["ids"][0])
                    if method == "write":
                        saved[key] = body["vals"]
                    else:
                        self.body = json.dumps([{"id": key[1], **saved[key]}])

            def getresponse(self):
                return self

            def getheaders(self):
                return self.headers

            def read(self):
                return self.body.encode()

            def close(self):
                pass

        def compose(_folder, *args):
            return "127.0.0.1:18069" if args[0] == "port" else "1|5|2"

        with (
            patch.object(manager, "compose", side_effect=compose),
            patch.object(manager.http.client, "HTTPConnection", Connection),
        ):
            manager.company_setup(folder, form(zone="Asia/Jakarta"))
        self.assertEqual(
            saved,
            {
                ("res.company", 1): {"name": "Contoh", "tz": "Asia/Jakarta"},
                ("res.partner", 5): {"name": "Contoh"},
                ("res.users", 2): {"tz": "Asia/Jakarta"},
            },
        )

    def test_removal_aborts_before_deleting_storage_if_configuration_is_incomplete(self):
        path = self.app.dbs / "test"
        path.mkdir()
        manager.save(path / "setup.json", {"ready": True})
        with (
            patch.object(manager, "compose", return_value="") as compose,
            self.assertRaisesRegex(manager.Refused, "incomplete"),
        ):
            self.app.change(form(action="remove", confirm="test"), lambda _: None)
        compose.assert_called_once_with(path / "instance", "ps", "--status", "running", "-q")
        self.assertTrue(path.exists())

    def test_manager_requires_exact_host_origin_and_header(self):
        server = manager.ThreadingHTTPServer(("127.0.0.1", 0), manager.Handler)
        server.host = f"127.0.0.1:{server.server_port}"
        server.manager = self.app
        server.key = secrets.token_urlsafe(32)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        headers = {
            "Host": server.host,
            "Origin": "http://" + server.host,
            "X-Setup-Key": server.key,
            "Content-Type": "application/json",
        }
        with patch.object(self.app, "status", return_value={"docker": False}):
            for field in ("Host", "Origin", "X-Setup-Key", "Content-Type", None):
                req = dict(headers)
                if field:
                    req[field] = "invalid"
                conn = http.client.HTTPConnection(server.host, timeout=5)
                conn.request("POST", "/manage", json.dumps({"action": "status"}), req)
                reply = conn.getresponse()
                self.assertEqual(reply.status, 403 if field else 200)
                self.assertEqual(reply.getheader("Cache-Control"), "no-store")
                if not field:
                    self.assertEqual(json.loads(reply.read()), {"state": {"docker": False}})
                conn.close()


if __name__ == "__main__":
    unittest.main()
