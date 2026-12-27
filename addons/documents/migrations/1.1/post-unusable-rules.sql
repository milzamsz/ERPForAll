-- SPDX-License-Identifier: MIT OR Apache-2.0
-- 1.1 refuses a rule that moves files to a private or archived folder or across the confidentiality
-- level. A stored rule like that refuses every matching upload, so it is switched off: the files stay
-- in the folder they were sent to until a manager corrects the rule. A second run changes nothing.
UPDATE public.documents_rule AS rule
   SET active = false
  FROM public.documents_folder AS origin, public.documents_folder AS target
 WHERE rule.active
   AND origin.id = rule.folder_id
   AND target.id = rule.destination_id
   AND origin.id <> target.id
   AND (target.active IS NOT TRUE
        OR origin.private IS TRUE
        OR target.private IS TRUE
        OR coalesce(origin.confidential, false) <> coalesce(target.confidential, false));
