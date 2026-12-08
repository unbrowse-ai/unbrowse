import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const cli = fileURLToPath(new URL("../dist/cli.js", import.meta.url));

test("invoking via an unb bin symlink runs mcp and never self-recurses when no native binary dir exists", () => {
  chmodSync(cli, 0o755);
  const shimDir = mkdtempSync(join(tmpdir(), "unbrowse-shim-"));
  const unbLink = join(shimDir, "unb");
  symlinkSync(cli, unbLink);

  const bin = mkdtempSync(join(tmpdir(), "unbrowse-bin-"));
  const said = join(bin, "said");
  writeFileSync(join(bin, "unb"), `#!/bin/sh\necho "native-unb $*" > "${said}"\nexit 0\n`, { mode: 0o755 });
  const envOk = { ...process.env, UNBROWSE_BIN: bin, PATH: `${shimDir}:${process.env.PATH}` };
  delete envOk.UNBROWSE_AGENT_TOKEN;
  const ok = spawnSync(unbLink, ["mcp", "--agent", "first"], { env: envOk, input: "" });
  assert.equal(ok.status, 0, ok.stderr.toString());
  assert.equal(readFileSync(said, "utf8").trim(), "native-unb mcp --agent first");

  // With no UNBROWSE_BIN and only the npm `unb` wrapper symlink on PATH, it must exit 127 instead of recursing.
  const envMissing = { ...process.env, PATH: shimDir };
  delete envMissing.UNBROWSE_BIN;
  delete envMissing.UNBROWSE_APP;
  delete envMissing.UNBROWSE_UNCHECKED_APP;
  delete envMissing.UNBROWSE_AGENT_TOKEN;
  const missing = spawnSync(process.execPath, [unbLink, "mcp"], { env: envMissing, input: "" });
  assert.equal(missing.status, 127, missing.stderr.toString());
  assert.match(missing.stderr.toString(), /can't run unb/);
});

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
