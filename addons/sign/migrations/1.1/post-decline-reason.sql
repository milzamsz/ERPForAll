-- SPDX-License-Identifier: MIT OR Apache-2.0
-- The reason of an earlier decline was kept only in the evidence.
UPDATE sign_request r SET decline_reason = e.details::jsonb->>'reason'
  FROM sign_evidence e
 WHERE e.request_id = r.id AND e.name = 'declined'
   AND r.state = 'declined' AND r.decline_reason IS NULL;
