-- SPDX-License-Identifier: MIT OR Apache-2.0
-- Rows called "sent" were only written to this log. No email or text message left the system.
UPDATE stock_delivery_notification SET state = 'logged' WHERE state = 'sent';
