// A sign-off rests on the tested environment's gates having passed on this code (.deploy/signoff.mjs).
import assert from "node:assert/strict";
import { test } from "node:test";

import { evaluate } from "../../../.deploy/signoff.mjs";

const gateLine = (gate) =>
  evaluate({
    tree: "tree1",
    records: [{ env: "staging", tree: "tree1", outcome: "ok", gate, at: "2026-12-17T00:00:00Z", digests: { app: "abc" } }],
    notes: "- a change\n",
    blockers: [],
    quarantine: {},
    today: "2026-12-17",
    tested: "staging",
  })[0];

test("a_gate_count_that_is_not_every_gate_passing_is_not_a_sign_off", () => {
  assert.equal(gateLine("5/5").ok, true);
  for (const gate of ["1/5", "4/5", "6/5", "5", "5/0", "0/0", "five/five", ""]) {
    assert.equal(gateLine(gate).ok, false, `gate ${JSON.stringify(gate)} must not sign off`);
  }
});
