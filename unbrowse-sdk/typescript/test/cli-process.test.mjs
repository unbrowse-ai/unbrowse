import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const cli = fileURLToPath(new URL("../dist/cli.js", import.meta.url));

test("runs the program it finds, with the caller's arguments and exit code", () => {
  const bin = mkdtempSync(join(tmpdir(), "unbrowse-bin-"));
  const said = join(bin, "said");
  for (const p of ["unbrowse-node", "unb"]) {
    writeFileSync(join(bin, p), `#!/bin/sh\necho "${p} $*" > "${said}"\nexit 3\n`, { mode: 0o644 });
  }
  const r = spawnSync(process.execPath, [cli, "do", "search", "hn"], { env: { ...process.env, UNBROWSE_BIN: bin } });
  assert.equal(r.status, 3);
  assert.equal(readFileSync(said, "utf8").trim(), "unb do search hn");
  spawnSync(process.execPath, [cli, "start"], { env: { ...process.env, UNBROWSE_BIN: bin } });
  assert.equal(readFileSync(said, "utf8").trim(), "unbrowse-node");
});

test("a missing program is said plainly", () => {
  const r = spawnSync(process.execPath, [cli, "whoami"], { env: { ...process.env, UNBROWSE_BIN: join(tmpdir(), "nowhere") } });
  assert.equal(r.status, 127);
  assert.match(r.stderr.toString(), /can't run unb/);
  assert.ok(!existsSync(join(tmpdir(), "nowhere")));
});
