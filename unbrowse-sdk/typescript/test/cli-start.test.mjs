import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const cli = fileURLToPath(new URL("../dist/cli.js", import.meta.url));

// The install line `npx unbrowse start --from hn-e` reaches the node as it was typed: the program run is unbrowse-node and
// it is given every word after `start`, the source tag in either spelling included, and nothing else.
test("start passes every word after it to the node, the source tag included", () => {
  const bin = mkdtempSync(join(tmpdir(), "unbrowse-bin-"));
  const said = join(bin, "said");
  for (const p of ["unbrowse-node", "unb"]) {
    writeFileSync(join(bin, p), `#!/bin/sh\nprintf '%s|' "${p}" "$@" > "${said}"\n`, { mode: 0o755 });
  }
  const env = { ...process.env, UNBROWSE_BIN: bin };
  for (const [words, got] of [
    [["start", "--from", "hn-e"], "unbrowse-node|--from|hn-e|"],
    [["start", "--from=hn-e"], "unbrowse-node|--from=hn-e|"],
    [["start", "--from", "Not A Tag"], "unbrowse-node|--from|Not A Tag|"],
  ]) {
    const r = spawnSync(process.execPath, [cli, ...words], { env });
    assert.equal(r.status, 0, r.stderr.toString());
    assert.equal(readFileSync(said, "utf8"), got, words.join(" "));
  }
});
