#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Synchronize a single IMAP inbox into its authorized ERPForAll Helpdesk mailbox."""
import argparse
import base64
from contextlib import closing
from email import policy
from email.parser import BytesParser
import fcntl
import hashlib
from html.parser import HTMLParser
import http.client
import imaplib
import json
import os
from pathlib import Path
import re
import ssl
import sys
import time
import tomllib
import unicodedata
from urllib.parse import urlsplit

from oauth_mailbox import MailError, bearer, connect, provider, save_private, secret

MAX_RAW = 2 * 1024 * 1024
BATCH = 50


class PlainText(HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts = []
        self.hidden = 0

    def handle_starttag(self, tag, attrs):
        if tag in {"style", "script", "head"}:
            self.hidden += 1
        if tag in {"p", "br", "div", "li", "tr"}:
            self.parts.append("\n")

    def handle_endtag(self, tag):
        if tag in {"style", "script", "head"}:
            self.hidden = max(0, self.hidden - 1)

    def handle_data(self, value):
        if not self.hidden:
            self.parts.append(value)


def bounded(text, limit):
    return text.encode("utf-8", "replace")[:limit].decode("utf-8", "ignore").replace("\0", "")


def safe_header(text):
    return all(unicodedata.category(ch) != "Cc" for ch in text)


def message_ids(header):
    return [item for item in re.findall(r"<([^<>\s]+)>", header)
            if safe_header(item) and len(item.encode("utf-8", "replace")) <= 500]


def review(reason):
    return dict(subject="Email requires review", body="", sender="", message_id="",
                references=[], attachments=[], sender_verified=False, review=True, reason=reason)


def verified_author(mail, sender, authserv_id):
    """Use the receiving MTA's first Authentication-Results header only.

    Administrators configure an authserv-id only for an MTA which removes inbound
    impersonations of that identifier and stamps all deliveries to this inbox.
    Accept a simple DMARC pass for the exact From domain. Complex or ambiguous
    method output goes to operator review.
    """
    if not authserv_id or "@" not in sender:
        return False
    header = str(mail.get("Authentication-Results", ""))
    sections = header.split(";")
    if sections[0].strip().lower() != authserv_id.lower():
        return False
    domain = sender.rsplit("@", 1)[1].lower()
    results = [s.strip() for s in sections[1:] if re.match(r"\s*dmarc\s*=", s, re.I)]
    if len(results) != 1:
        return False
    # Remove flat comments, rejecting nested/unbalanced comments and quoted values.
    method = re.sub(r"\([^()]*\)", " ", results[0])
    if any(ch in method for ch in '()"'):
        return False
    parts = method.lower().split()
    return (parts[:1] == ["dmarc=pass"]
            and [s for s in parts[1:] if s.startswith("header.from=")] == ["header.from=" + domain])


def parse_message(raw, authserv_id=None):
    if len(raw) > MAX_RAW:
        return review("Message exceeds the import limit. Review the original in the mailbox.")
    mail = BytesParser(policy=policy.default).parsebytes(raw)
    result = review("")
    subject = "".join(ch if safe_header(ch) else " " for ch in str(mail.get("Subject", "")))
    result["subject"] = bounded(" ".join(subject.split()) or "Support request", 512)
    authors = [a for h in mail.get_all("From", []) for a in h.addresses]
    if len(authors) == 1 and authors[0].username and authors[0].domain:
        result["sender"] = authors[0].addr_spec
    if not re.fullmatch(r"[\x21-\x7e]{1,254}", result["sender"]):
        result["sender"] = ""
    result["sender_verified"] = verified_author(mail, result["sender"], authserv_id)
    ids = message_ids(str(mail.get("Message-ID", "")))
    result["message_id"] = ids[0] if len(ids) == 1 else hashlib.sha256(raw).hexdigest() + "@content.invalid"
    headers = " ".join(str(h) for name in ("References", "In-Reply-To") for h in mail.get_all(name, []))
    result["references"] = list(dict.fromkeys(message_ids(headers)))[-32:]
    part = mail.get_body(preferencelist=("plain", "html"))
    text = part.get_content() if part else ""
    if text and part.get_content_type() == "text/html":
        parser = PlainText()
        parser.feed(text)
        text = "".join(parser.parts)
    result["body"] = bounded(text.strip(), 65536)
    attachments = []
    left_out = []
    total = 0
    for attachment in mail.iter_attachments():
        filename = attachment.get_filename() or ""
        content = attachment.get_payload(decode=True)
        if (not filename.strip() or len(filename.encode()) > 200
                or not safe_header(filename) or any(ch in "/\\\\" for ch in filename)
                or not content or len(attachments) >= 4
                or total + len(content) > 384 * 1024):
            name = "".join(ch if safe_header(ch) else " " for ch in filename).strip() or "unnamed file"
            left_out.append(f"{name} ({len(content or b'') // 1024} KiB)")
            continue
        total += len(content)
        attachments.append(dict(filename=filename, content=base64.b64encode(content).decode("ascii")))
    if left_out:
        result["reason"] = "Review the attachment in the source mailbox."
    if not result["sender"] or not result["body"] or mail.defects:
        result["reason"] = "Incomplete sender, body or message structure."
    elif len(text.strip().encode("utf-8", "replace")) > 65536:
        result["reason"] = "Review the complete message or attachment in the source mailbox."
    elif headers and not result["references"]:
        result["reason"] = "Invalid thread reference."
    elif str(mail.get("Auto-Submitted", "no")).lower() != "no" or mail.get_content_type() == "multipart/report":
        result["reason"] = "Automatic response or delivery report."
    if left_out:
        result["reason"] = bounded(result["reason"] + " Files left out: " + ", ".join(left_out) + ".", 512)
    result["review"] = bool(result["reason"])
    result["attachments"] = attachments
    return result


def rpc(c, method, **fields):
    origin = urlsplit(c["origin"])
    if origin.username or origin.password or origin.path not in {"", "/"} or origin.query or origin.fragment:
        raise MailError("Specify only the ERP origin.")
    if origin.scheme == "https":
        connection = http.client.HTTPSConnection(origin.hostname, origin.port, timeout=30)
    elif origin.scheme == "http" and origin.hostname in {"127.0.0.1", "::1", "localhost"}:
        connection = http.client.HTTPConnection(origin.hostname, origin.port, timeout=30)
    else:
        raise MailError("ERP requires HTTPS or a loopback HTTP origin.")
    with closing(connection):
        fields.update(ids=[c["mailbox_id"]], context={"allowed_company_ids": [c["company_id"]]})
        connection.request("POST", "/json/2/helpdesk.mailbox/" + method, json.dumps(fields),
                           {"Authorization": "Bearer " + secret(c["api_key_file"]).decode(),
                            "X-ERP-Database": c["database"], "Content-Type": "application/json"})
        resp = connection.getresponse()
        if resp.status != 200:
            raise MailError(f"Mailbox RPC returned HTTP {resp.status}.")
        resp.read(4096)


def session(c):
    host = provider(c)[3] if c["provider"] != "password" else c["host"]
    context = ssl.create_default_context(cafile=c.get("ca_file"))
    client = imaplib.IMAP4_SSL(host, int(c.get("port", 993)), ssl_context=context, timeout=30)
    try:
        if c["provider"] == "password":
            client.login(c["user"], secret(c["password_file"]).decode())
        else:
            token = bearer(c)
            client.authenticate("XOAUTH2", lambda challenge: (
                f"user={c['user']}\x01auth=Bearer {token}\x01\x01".encode() if not challenge else b""))
        if client.select("INBOX", readonly=True)[0] != "OK":
            raise MailError("Could not open the inbox.")
        return client
    except BaseException:
        c.pop("_imap_access", None)
        client.shutdown()
        raise


def uid_number(value):
    n = int(value)
    if not 0 < n <= 2**32 - 1:
        raise MailError("Invalid UID in mailbox response.")
    return n


def retrieve(box, uid, authserv_id=None):
    result, items = box.uid("FETCH", str(uid), "(RFC822.SIZE)")
    if result != "OK":
        raise MailError("IMAP size lookup failed.")
    size = re.search(rb"RFC822\.SIZE (\d+)", b" ".join(i for i in items if isinstance(i, bytes)))
    if not size and not any(items):
        return None  # Expunged between SEARCH and FETCH.
    if not size:
        raise MailError("IMAP returned an invalid message size.")
    if int(size[1]) > MAX_RAW:
        return review("Message exceeds the import limit. Review the original in the mailbox.")
    result, parts = box.uid("FETCH", str(uid), f"(BODY.PEEK[]<0.{MAX_RAW+1}>)")
    if result != "OK":
        raise MailError("IMAP message fetch failed.")
    for value in parts:
        if isinstance(value, tuple) and isinstance(value[1], bytes):
            try:
                return parse_message(value[1], authserv_id)
            except (AttributeError, KeyError, ValueError, LookupError, RecursionError):
                return review("Unable to decode MIME. Review the original in the mailbox.")
    if not any(parts):
        return None
    raise MailError("IMAP message fetch returned no content.")


def snapshot(c, box):
    def position(name):
        data = box.response(name)[1]
        if data and data[0]:
            return uid_number(data[0])
        result, values = box.status("INBOX", f"({name})")
        match = re.search(name.encode() + rb" (\d+)", values[0] or b"") if result == "OK" and values else None
        if not match:
            raise MailError("IMAP did not provide the inbox UID state.")
        return uid_number(match[1])

    epoch = position("UIDVALIDITY")
    last_uid = position("UIDNEXT") - 1
    cursor_path = Path(c["cursor_file"])
    # Bind a cursor to its source and destination. Accidental reuse must not skip messages.
    keys = [c.get(k) for k in ("origin", "database", "mailbox_id", "company_id", "provider", "host", "user", "tenant", "port")]
    binding = hashlib.sha256(json.dumps(keys).encode()).hexdigest()
    cursor = json.loads(secret(cursor_path)) if cursor_path.exists() else {}
    if cursor and cursor.get("binding") != binding:
        raise MailError("Cursor belongs to a different mailbox binding.")
    after = int(cursor["uid"]) if cursor.get("epoch") == epoch else 0
    # Only submit new mail on first activation; changing UIDVALIDITY replays available rows
    # through the ERP's durable Message-ID deduplicator.
    if not cursor and not c.get("import_existing", False):
        after = last_uid
        save_private(cursor_path, json.dumps(dict(binding=binding, epoch=epoch, uid=after)).encode())
    upper = min(last_uid, after + 8192)
    if after < upper:
        status, data = box.uid("SEARCH", None, "UID", f"{after+1}:{upper}")
        if status != "OK":
            raise MailError("IMAP search failed.")
        uids = sorted({n for raw in data[0].split() if after < (n := uid_number(raw)) <= upper})
        for uid in uids[:BATCH]:
            message = retrieve(box, uid, c.get("trusted_authserv_id"))
            if message is not None:
                message["delivery_key"] = f"{epoch}/{uid}"
                rpc(c, "receive_v1", payload=json.dumps(message, ensure_ascii=False))
            save_private(cursor_path, json.dumps(dict(binding=binding, epoch=epoch, uid=uid)).encode())
        if len(uids) < BATCH:
            save_private(cursor_path, json.dumps(dict(binding=binding, epoch=epoch, uid=upper)).encode())
    rpc(c, "connection_v1", status="synced")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("connect", "test", "sync", "run"))
    parser.add_argument("config", type=Path)
    args = parser.parse_args()
    with args.config.open("rb") as f:
        c = tomllib.load(f)
    os.umask(0o077)
    with open(str(c["cursor_file"]) + ".lock", "a", encoding="ascii") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.mode == "connect":
            connect(c)
            return
        while True:
            try:
                box = session(c)
                try:
                    if args.mode == "test":
                        rpc(c, "connection_v1", status="connected")
                    else:
                        snapshot(c, box)
                finally:
                    box.logout()
            except (MailError, OSError, imaplib.IMAP4.error, ValueError) as exc:
                status = "reconnect_required" if str(exc) == "Reconnect the mailbox." else "connection_failed"
                try:
                    rpc(c, "connection_v1", status=status)
                except (MailError, OSError):
                    print("ERP could not record mailbox status.", file=sys.stderr)
                print("Mailbox sync failed:", status, file=sys.stderr)
                if args.mode != "run":
                    raise MailError("Mailbox operation failed.") from None
            if args.mode != "run":
                return
            time.sleep(max(5, int(c.get("interval_seconds", 60))))


if __name__ == "__main__":
    try:
        main()
    except Exception as failure:
        sys.exit(str(failure) if isinstance(failure, MailError) else
                 f"Mailbox configuration or connection failed ({type(failure).__name__}).")
