# SPDX-License-Identifier: MIT OR Apache-2.0
import unittest
from email.message import EmailMessage

from mailbox_worker import parse_message, provider, MailError


class Messages(unittest.TestCase):
    def email(self):
        mail = EmailMessage()
        mail["From"] = "A customer <reporter@example.org>"
        mail["Subject"] = "Scanner unavailable"
        mail["Message-ID"] = "<first@example.org>"
        mail.set_content("The scanner has stopped responding.")
        return mail

    def test_plain_body_preferred_and_thread_ids_preserved(self):
        mail = self.email()
        mail["In-Reply-To"] = "<prior@erpforall.invalid>"
        mail.add_alternative("<p>HTML version</p>", subtype="html")
        result = parse_message(mail.as_bytes())
        self.assertEqual(result["sender"], "reporter@example.org")
        self.assertIn("scanner has stopped", result["body"])
        self.assertEqual(result["references"], ["prior@erpforall.invalid"])
        self.assertEqual(result["message_id"], "first@example.org")

    def test_incomplete_messages_stay_in_triage(self):
        mail = self.email()
        mail.add_attachment(b"X" * (384 * 1024 + 1), maintype="application", subtype="octet-stream", filename="log.dat")
        result = parse_message(mail.as_bytes())
        self.assertTrue(result["review"])
        self.assertIn("attachment", result["reason"].lower())

    def test_requires_trusted_receiving_server_and_matching_from_domain(self):
        mail = self.email()
        mail["Authentication-Results"] = "mx.example.net; dmarc=pass (p=none) header.from=example.org"
        self.assertTrue(parse_message(mail.as_bytes(), "mx.example.net")["sender_verified"])
        self.assertFalse(parse_message(mail.as_bytes())["sender_verified"])
        self.assertFalse(parse_message(mail.as_bytes(), "other.example.net")["sender_verified"])
        mail.replace_header("Authentication-Results", "mx.example.net; dmarc=pass header.from=other.org")
        self.assertFalse(parse_message(mail.as_bytes(), "mx.example.net")["sender_verified"])
        mail.replace_header("Authentication-Results", "mx.example.net; dmarc=fail header.from=example.org")
        self.assertFalse(parse_message(mail.as_bytes(), "mx.example.net")["sender_verified"])

    def test_small_attachment_preserved(self):
        mail = self.email()
        mail.add_attachment(b"log", maintype="text", subtype="plain", filename="device.txt")
        result = parse_message(mail.as_bytes())
        self.assertFalse(result["review"])
        self.assertEqual(result["attachments"], [{"filename":"device.txt","content":"bG9n"}])

    def test_a_file_that_does_not_fit_is_named_and_the_others_go_along(self):
        mail = self.email()
        for name in ("front.jpg", "back.jpg"):
            mail.add_attachment(b"X" * (300 * 1024), maintype="image", subtype="jpeg", filename=name)
        result = parse_message(mail.as_bytes())
        self.assertTrue(result["review"])
        self.assertEqual([a["filename"] for a in result["attachments"]], ["front.jpg"])
        self.assertIn("Files left out: back.jpg (300 KiB)", result["reason"])

    def test_controls_and_long_message_ids_do_not_block_delivery(self):
        mail = self.email()
        mail.replace_header("Subject", "Scanner" + chr(127) + "offline")
        mail.replace_header("Message-ID", "<" + "x" * 520 + "@example.org>")
        message = parse_message(mail.as_bytes())
        self.assertEqual(message["subject"], "Scanner offline")
        self.assertTrue(message["message_id"].endswith("@content.invalid"))
        mail.add_attachment(b"log", maintype="text", subtype="plain", filename="trace" + chr(127) + ".txt")
        self.assertTrue(parse_message(mail.as_bytes())["review"])

    def test_multiple_authors_never_auto_route(self):
        mail = self.email()
        mail.replace_header("From", "first@example.org, second@example.org")
        self.assertTrue(parse_message(mail.as_bytes())["review"])

    def test_provider_rejects_arbitrary_authority(self):
        with self.assertRaises(MailError):
            provider({"provider": "microsoft", "tenant": "//untrusted.invalid"})
        self.assertIn("google.com", provider({"provider": "google"})[0])


if __name__ == "__main__":
    unittest.main()
