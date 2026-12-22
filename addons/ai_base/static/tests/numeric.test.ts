/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test } from "vitest";
import { compareNumeric, numberFormatter } from "../src/canvas/numeric.js";
import { renderRichTable } from "../src/canvas/canvas-table.js";

test("currency labels remain readable and a missing value never becomes zero", () => {
  const table = renderRichTable({lang:"id_ID", columns:["id","currency_id","total"],
    formats:{total:{kind:"monetary", currency_field:"currency_id"}},
    records:[{id:123456,currency_id:[7,"IDR"],total:"34567.50"},{id:123457,currency_id:[8,false],total:false}]});
  expect([...table.querySelectorAll("td")].map(cell => cell.textContent))
    .toEqual(["123456", "IDR", "IDR\u00a034.567,50", "123457", "—", "—"]);
});

test("localized decimals sort by raw value and digit-only codes keep their zeros", () => {
  const rows = [["00123", "10.05"], ["00121", "2.100"]];
  const table = renderRichTable({lang:"id_ID", columns:["code","amount"], rows,
    formats:{amount:{kind:"decimal"}}});
  table.querySelector<HTMLElement>("thead th:last-child")!.click();
  expect([...table.querySelectorAll("td")].map(cell => cell.textContent))
    .toEqual(["00121", "2,100", "00123", "10,05"]);
  expect(rows[0]).toEqual(["00123", "10.05"]);
});

test("ERP monetary text keeps all digits and groups according to the user's locale", () => {
  const value = "123456789012345678901234.5670";
  const money = {kind: "monetary", scale: 2};
  expect(numberFormatter("id_ID")(value, money)).toBe("123.456.789.012.345.678.901.234,5670");
  expect(numberFormatter("en_US")(value, money)).toBe("123,456,789,012,345,678,901,234.5670");
  expect(numberFormatter("en_IN")("12345678.9", money)).toBe("1,23,45,678.90");
});

test("only monetary cells with a readable currency code include that code", () => {
  const show = numberFormatter("id_ID");
  const money = {kind: "monetary", scale: 2};
  expect(show("1234.5670", money, [2, "IDR"])).toBe("IDR\u00a01.234,5670");
  expect(show("-0.5", money, "USD")).toBe("USD\u00a0-0,50");
  for (const invalid of [undefined, false, 2, [false, "USD"], [1, "IDR", "USD"], "usd", "IDR ", "Rp", "US$"]) {
    expect(show("1234", money, invalid)).toBe("1.234,00");
  }
  expect(show("1234", {kind: "decimal"}, "USD")).toBe("1.234");
  expect(show(null, money, "USD")).toBe("—");
});

test("display scale pads, never rounds, and keeps the sign of negative fractions", () => {
  const show = numberFormatter("id_ID");
  expect(show("-0.07", {kind: "decimal", scale: 4})).toBe("-0,0700");
  expect(show(-1234.56789, {kind: "float", scale: 2})).toBe("-1.234,56789");
  expect(show("12000", {kind: "integer"})).toBe("12.000");
  expect(show(0, {kind: "monetary", scale: 2})).toBe("0,00");
  expect(show(1e-8)).toBe("0,00000001");
  expect(show(1e21)).toBe("1.000.000.000.000.000.000.000");
});

test("codes stay verbatim without numeric metadata, and missing is distinct from zero", () => {
  const show = numberFormatter("en_US");
  expect(show("000123456")).toBe("000123456");
  expect(show("1234.560", {kind: "char"})).toBe("1234.560");
  expect(show(1234)).toBe("1,234");
  for (const absent of [null, undefined, false]) expect(show(absent, {kind: "integer"})).toBe("—");
  expect(() => show("1,234", {kind: "decimal"})).toThrow();
  expect(() => show(1, {kind: "float", scale: 1e9})).toThrow();
});

test("numeric ordering retains precision beyond JS numbers and compares signed magnitudes", () => {
  expect(compareNumeric("9007199254740993.00001", "9007199254740993.00002")).toBe(-1);
  expect(compareNumeric("9007199254740993", "9007199254740992")).toBe(1);
  expect(compareNumeric("-100.2", -9)).toBe(-1);
  expect(compareNumeric("-0.01", "-0.0101")).toBe(1);
  expect(compareNumeric("-0.000", 0)).toBe(0);
  expect(compareNumeric("0002.500", 2.5)).toBe(0);
  expect(compareNumeric(-1e-7, "0")).toBe(-1);
  expect(compareNumeric(1e-7, "0.0000001")).toBe(0);
  for (const invalid of [NaN, Infinity, false, "1e7", "", "SO/101", null]) {
    expect(compareNumeric(invalid, 1)).toBeUndefined();
    expect(compareNumeric(1, invalid)).toBeUndefined();
  }
});
