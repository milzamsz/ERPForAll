---
schema: 1
id: user/report-barcodes
title: "Barcodes in printed reports"
description: "Print report barcodes, understand full-ASCII and GS1 modes, and resolve rendering errors."
audience: functional
kind: task
module: web
version: next
lang: en
models: []
rpc: []
spec_ids: ["SPEC-RPTBARCODE-029", "SPEC-RPTBARCODE-037", "SPEC-RPTBARCODE-038", "SPEC-RPTBARCODE-039"]
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Barcodes in printed reports

Report templates choose the code type. Data Matrix and QR are different formats: a Data Matrix
request prints a square ECC200 symbol, including when the template calls it `ECC200DataMatrix`.
The renderer does not replace a failed code with another format. Available report and label
choices depend on the installed addons; encoder support does not add a label-printing wizard.

<a id="printing"></a>
## Print and scan

Print at actual size and keep the blank margin around the symbol clear. Data Matrix includes a
one-module margin and no text caption. Ask the report author to match the template's printer
resolution to your printer. If the code does not fit, enlarge its box; do not stretch the PDF.

Use a scanner configured for Data Matrix. Ordinary codes can carry Unicode, but scanner handling
of character encoding varies. Check the scanned value against the original record on your own
printer and scanner before using a label layout operationally. Hardware compatibility is not
established by the report encoder.

<a id="gs1"></a>
## GS1 labels

GS1 Data Matrix and GS1-128 require an explicit template option; a numeric prefix alone does not enable it.
The report author supplies the GS1 element string, validates its application identifiers and check
digits, and places any group separators. The encoder adds the GS1 marker and preserves the supplied
data. It accepts printable ASCII and group separators in this mode; other characters fail.

<a id="linear"></a>
## Linear codes

Extended39 carries lowercase letters and other ASCII characters. Configure your scanner for full-ASCII
Code39; ordinary Code39 remains limited to its standard alphabet. Control characters appear as visible
hexadecimal escapes in the printed caption, while the code retains the original data.

ITF14 includes top and bottom bearer bars. The report author can set their thickness from 2 to 10 narrow
modules. They fit inside the code's box; if the box is too short, rendering stops with an error. This
supports non-plate printing. Confirm the physical label dimensions required by your trading partner;
encoder support alone does not certify a label for every GS1 application.

<a id="errors"></a>
## When a code cannot print

An unsupported value, excessive length or a box too small stops rendering with an error. Give the
report author the error and the affected record so they can correct the value or template. The
renderer does not silently shorten the value or switch to QR, Code 128 or plain text.
