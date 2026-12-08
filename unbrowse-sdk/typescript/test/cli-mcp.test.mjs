import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const cli = fileURLToPath(new URL("../dist/cli.js", import.meta.url));

test("an MCP server that names its agent goes to unb, which reads the key by name: no token on a command line", () => {
  const bin = mkdtempSync(join(tmpdir(), "unbrowse-bin-"));
  const said = join(bin, "said");
  writeFileSync(join(bin, "unb"), `#!/bin/sh\necho "unb $*" > "${said}"\nexit 0\n`, { mode: 0o644 });
  const env = { ...process.env, UNBROWSE_BIN: bin };
  delete env.UNBROWSE_AGENT_TOKEN;
  const r = spawnSync(process.execPath, [cli, "mcp", "--agent", "first"], { env, input: "" });
  assert.equal(r.status, 0);
  assert.equal(readFileSync(said, "utf8").trim(), "unb mcp --agent first");
});

test("an entry an older Unbrowse wrote goes to unb with its flags, which unb ignores: the hosted sign-in is never read", () => {
  const bin = mkdtempSync(join(tmpdir(), "unbrowse-bin-"));
  const said = join(bin, "said");
  writeFileSync(join(bin, "unb"), `#!/bin/sh\necho "unb $*" >> "${said}"\nexit 0\n`, { mode: 0o644 });
  const env = { ...process.env, UNBROWSE_BIN: bin };
  delete env.UNBROWSE_AGENT_TOKEN;
  delete env.UNBROWSE_NODE;
  // `npx -y unbrowse mcp`, and `node …/dist/cli.js mcp --account x`, as 12.x configs hold them.
  for (const args of [["mcp"], ["mcp", "--account", "x", "--base-url", "https://unbrowse.ai"]]) {
    const r = spawnSync(process.execPath, [cli, ...args], { env, input: "" });
    assert.equal(r.status, 0, r.stderr.toString());
  }
  assert.deepEqual(readFileSync(said, "utf8").trim().split("\n"), ["unb mcp", "unb mcp --account x --base-url https://unbrowse.ai"]);
});
