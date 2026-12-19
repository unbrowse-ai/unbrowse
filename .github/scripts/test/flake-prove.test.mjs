// flake.mjs prove: a fix is proven by the command passing --runs times in a row (at least 20), and by nothing else.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const flake = join(resolve(dirname(fileURLToPath(import.meta.url)), "../../.."), ".deploy/flake.mjs");
const prove = (...args) => spawnSync(process.execPath, [flake, "prove", ...args], { encoding: "utf8" });

test("a prove run count that is not a whole number is refused, not a fix proven in no runs", () => {
  for (const args of [["--runs", "abc", "--", "false"], ["--runs", "--", "false"], ["--runs", "20.5", "--", "false"]]) {
    const r = prove(...args);
    assert.notEqual(r.status, 0, args.join(" "));
    assert.doesNotMatch(`${r.stdout}${r.stderr}`, /FLAKE_FIXED/, args.join(" "));
  }
});

test("a prove count under the floor still runs the command the floor's times", () => {
  const r = prove("--runs", "2", "--", "true");
  assert.equal(r.status, 0, r.stderr);
  assert.match(r.stdout, /FLAKE_FIXED runs=20 in a row/);
});
