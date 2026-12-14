# Portable section headings

ADR 0043 requires each authored H2/H3 to have an empty `<a id="ascii-id"></a>`
immediately before it (a blank line between them is permitted by Markdown).
The adapter consumes that anchor, including CommonMark's paragraph wrapper,
and puts its ID on the heading. Anchor IDs match `[a-z0-9][a-z0-9-]*` and are
unique per page. Nonempty links are not section anchors.

H1 is the page title; H4–H6 are prose subdivisions outside section navigation.
Astro may assign them text-derived IDs; they have no stable section-ID contract.
The site ToC is limited to H2/H3. Use H2/H3
for a linkable section. Only `file.data.astro.headings` holds the adapter's
section entries (`depth`, plain `text`, explicit `slug`); no second inventory key
is maintained. Astro refreshes that collection after this adapter, preserving explicit H2/H3 IDs.
The Starlight fixture build checks the final rendered heading
IDs and table-of-contents links, after the generator's own plugins run.
