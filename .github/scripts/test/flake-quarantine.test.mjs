import assert from "node:assert/strict";
import { test } from "node:test";
import { quarantineProblems } from "../../../.deploy/flake.mjs";

test("a quarantine until a day no calendar has is no quarantine end date", () => {
  const entry = (until) => ({ "flaky test": { reason: "fails one run in five, being fixed", issue: "#123", until } });
  for (const until of ["2026-13-40", "2026-02-30", "2026-00-10"])
    assert.match(quarantineProblems(entry(until), "2026-02-01").join("\n"), /not a day on the calendar/, until);
  assert.deepEqual(quarantineProblems(entry("2026-02-20"), "2026-02-01"), []);
});
