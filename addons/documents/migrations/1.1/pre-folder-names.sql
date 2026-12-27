-- SPDX-License-Identifier: MIT OR Apache-2.0
-- 1.1 keeps folder names apart per confidentiality and per owner of a private folder. The schema
-- update adds the new index and leaves the older, stricter constraint, which is dropped here.
ALTER TABLE public.documents_folder DROP CONSTRAINT IF EXISTS documents_folder_sibling_name;
