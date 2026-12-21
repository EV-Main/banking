// Run with `npm run test` (Node's built-in runner, native type-stripping).
//
// The element reads bodies from a BFF that ships on another release train, so these pin
// what a malformed field turns into rather than the happy path alone.
import assert from "node:assert/strict";
import test from "node:test";

import { parseCompartments, parseWalletBalance, parseWalletHistory, parseWithdrawNetworks } from "./parse.ts";

test("balance fields that are not wire decimals read as zero", () => {
  const balance = parseWalletBalance({
    balance: { available: "12.50", pending_withdrawal: 7, in_compartments: "1.", total: "-3.25" },
  });
  assert.deepEqual(balance, {
    available: "12.50",
    pendingWithdrawal: "0",
    inCompartments: "0",
    total: "-3.25",
  });
});

test("a body without a balance object reads as no balance", () => {
  assert.equal(parseWalletBalance({ balance: "100" }), null);
  assert.equal(parseWalletBalance(null), null);
});

test("an operation amount that is not a wire decimal reads as absent", () => {
  const { operations } = parseWalletHistory({
    operations: [
      { id: "a", amount: "abc" },
      { id: "b", amount: 5 },
      { id: "c", amount: "1,5" },
      { id: "d", amount: "2.5" },
    ],
  });
  assert.deepEqual(
    operations.map((operation) => operation.amount),
    ["", "", "", "2.5"],
  );
});

test("rows without a usable id are dropped", () => {
  const { operations } = parseWalletHistory({
    operations: [{ amount: "1" }, { id: "" }, { id: 42 }, { id: "x".repeat(257) }, null, { id: "kept" }],
  });
  assert.deepEqual(
    operations.map((operation) => operation.id),
    ["kept"],
  );
});

test("created_at is read from the BFF's string seconds and from a plain number", () => {
  const { operations } = parseWalletHistory({
    operations: [
      { id: "s", created_at: "1700000000" },
      { id: "n", created_at: 1700000000.9 },
      { id: "bad", created_at: "yesterday" },
      { id: "neg", created_at: -5 },
    ],
  });
  assert.deepEqual(
    operations.map((operation) => operation.createdAt),
    [1700000000, 1700000000, 0, 0],
  );
});

test("truncated is true only for a literal true", () => {
  assert.equal(parseWalletHistory({ operations: [], truncated: true }).truncated, true);
  assert.equal(parseWalletHistory({ operations: [], truncated: "true" }).truncated, false);
  assert.equal(parseWalletHistory({}).truncated, false);
});

test("withdraw networks are deduplicated and bad ids dropped, in the hub's order", () => {
  const networks = parseWithdrawNetworks({
    withdrawable: [{ network: "tron" }, { network: "eth" }, { network: "tron" }, { network: "Bad Id" }, { network: 7 }, {}, null, { network: "" }],
  });
  assert.deepEqual(networks, ["tron", "eth"]);
});

test("a body without a withdrawable list has no withdraw networks", () => {
  assert.deepEqual(parseWithdrawNetworks({ withdrawable: "tron" }), []);
  assert.deepEqual(parseWithdrawNetworks(null), []);
});

test("a compartment's unit is kept only with a symbol and a positive whole price", () => {
  const units = parseCompartments({
    compartments: [
      { scope: "main", available: "1", unit: null },
      { scope: "sa", display_name: "SA", total: "48", unit: { name: "SA Tokens", symbol: "SAT", usd_micros: "100000" } },
      { scope: "a", unit: { symbol: "A", usd_micros: 0 } },
      { scope: "b", unit: { symbol: "", usd_micros: "5" } },
      { scope: "c", unit: { symbol: "C", usd_micros: "1.5" } },
      { scope: "bad scope", total: "9" },
    ],
  }).map((c) => [c.scope, c.name, c.unit]);
  assert.deepEqual(units, [
    ["main", "main", null],
    ["sa", "SA", { name: "SA Tokens", symbol: "SAT", usdMicros: 100000 }],
    ["a", "a", null],
    ["b", "b", null],
    ["c", "c", null],
  ]);
});

test("the compartment rows' ends and memo read as empty when absent or malformed", () => {
  const [move, charge] = parseWalletHistory({
    operations: [
      { id: "m", kind: "move", scope: "sa", from_scope: "main", to_scope: "sa" },
      { id: "c", kind: "charge", scope: "sa", from_scope: 3, memo: "Lead #4" },
    ],
  }).operations;
  assert.deepEqual([move?.fromScope, move?.toScope, move?.memo], ["main", "sa", ""]);
  assert.deepEqual([charge?.scope, charge?.fromScope, charge?.memo], ["sa", "", "Lead #4"]);
});
