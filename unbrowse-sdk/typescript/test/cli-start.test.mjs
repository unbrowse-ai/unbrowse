import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { Unbrowse } from "../dist/index.js";
import { appLaunchArgs, parseFromTag, sanitizeFromEnv } from "../dist/cli.js";
import { freePort } from "./stub-node.mjs";

const cli = fileURLToPath(new URL("../dist/cli.js", import.meta.url));
const posixOnly = process.platform === "win32" ? "POSIX shell probe script" : false;

// The install line `npx unbrowse start --from hn-e` reaches the node as it was typed: the program run is unbrowse-node and
// it is given every word after `start`, the source tag in either spelling included, and nothing else.
test("start passes every word after it to the node, the source tag included", { skip: posixOnly }, () => {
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

test("app propagates validated --from and UNBROWSE_FROM to unbrowse-window", { skip: posixOnly }, () => {
  const bin = mkdtempSync(join(tmpdir(), "unbrowse-app-from-"));
  const said = join(bin, "said");
  writeFileSync(
    join(bin, "unbrowse-node"),
    "#!/bin/sh\nexit 0\n",
    { mode: 0o755 },
  );
  writeFileSync(
    join(bin, "unbrowse-window"),
    `#!/bin/sh\nprintf 'env=%s|args=%s' "\${UNBROWSE_FROM:-}" "$*" > "${said}"\n`,
    { mode: 0o755 },
  );
  // Force non-bundle path via UNBROWSE_APP pointing nowhere so openApp launches binDir()/unbrowse-window directly.
  const baseEnv = { ...process.env, UNBROWSE_BIN: bin, UNBROWSE_APP: join(bin, "no-such-app"), UNBROWSE_UNCHECKED_APP: "" };
  delete baseEnv.UNBROWSE_FROM;

  for (const [words, extraEnv, want] of [
    [["app", "--from", "x-u"], {}, "env=x-u|args=--from x-u"],
    [["app", "--from=hn-v"], {}, "env=hn-v|args=--from hn-v"],
    [["app"], { UNBROWSE_FROM: "reddit-u" }, "env=reddit-u|args=--from reddit-u"],
    [["app", "--from", "Bad;Tag"], {}, "env=|args="],
    [["app", "--from", "Bad;Tag"], { UNBROWSE_FROM: "reddit-u" }, "env=|args="],
  ]) {
    writeFileSync(said, "");
    const r = spawnSync(process.execPath, [cli, ...words], { env: { ...baseEnv, ...extraEnv } });
    assert.equal(r.status, 0, r.stderr.toString());
    // Wait briefly for detached child to flush its one-line log.
    const deadline = Date.now() + 3000;
    while (!readFileSync(said, "utf8") && Date.now() < deadline) {
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 25);
    }
    assert.equal(readFileSync(said, "utf8"), want, JSON.stringify({ words, extraEnv }));
  }
});

test("Unbrowse.start forwards validated from tag via UNBROWSE_FROM and suppresses rejected inherited tags", { skip: posixOnly }, async () => {
  const dir = mkdtempSync(join(tmpdir(), "unbrowse-start-from-"));
  const prevFrom = process.env.UNBROWSE_FROM;
  try {
    const port = await freePort();
    const fromStub = join(dir, "from-node");
    writeFileSync(
      fromStub,
      "#!/bin/sh\nmkdir -p \"$UNBROWSE_HOME\"\nprintf '%s' \"${UNBROWSE_FROM:-}\" > \"$UNBROWSE_HOME/from.env\"\necho 'recorded from' >&2\nexit 1\n",
      { mode: 0o755 },
    );

    const h1 = join(dir, "h1");
    await assert.rejects(Unbrowse.start({ program: fromStub, home: h1, port, from: "x-u", readyTimeoutMs: 5_000 }), /recorded from/);
    assert.equal(readFileSync(join(h1, "from.env"), "utf8"), "x-u");

    const h2 = join(dir, "h2");
    await assert.rejects(
      Unbrowse.start({ program: fromStub, home: h2, port, from: "x-u", env: { UNBROWSE_FROM: "hn-v" }, readyTimeoutMs: 5_000 }),
      /recorded from/,
    );
    assert.equal(readFileSync(join(h2, "from.env"), "utf8"), "hn-v");

    process.env.UNBROWSE_FROM = "reddit-u";
    const h3 = join(dir, "h3");
    await assert.rejects(Unbrowse.start({ program: fromStub, home: h3, port, from: "Bad;Tag", readyTimeoutMs: 5_000 }), /recorded from/);
    assert.equal(readFileSync(join(h3, "from.env"), "utf8"), "", "invalid explicit from must suppress inherited UNBROWSE_FROM");

    const h4 = join(dir, "h4");
    await assert.rejects(Unbrowse.start({ program: fromStub, home: h4, port, readyTimeoutMs: 5_000 }), /recorded from/);
    assert.equal(readFileSync(join(h4, "from.env"), "utf8"), "reddit-u");

    process.env.UNBROWSE_FROM = "Bad;Env";
    const h5 = join(dir, "h5");
    await assert.rejects(Unbrowse.start({ program: fromStub, home: h5, port, readyTimeoutMs: 5_000 }), /recorded from/);
    assert.equal(readFileSync(join(h5, "from.env"), "utf8"), "", "invalid inherited UNBROWSE_FROM must not be forwarded");
  } finally {
    if (prevFrom === undefined) delete process.env.UNBROWSE_FROM;
    else process.env.UNBROWSE_FROM = prevFrom;
    rmSync(dir, { recursive: true, force: true });
  }
});

test("Windows attribution spawn arguments and case-insensitive child env sanitization work cross-platform", () => {
  const inherited = { PATH: "C:\\Windows\\System32", unbrowse_from: "reddit-u" };
  const validTag = parseFromTag(["--from", "x-u"], inherited, true);
  assert.equal(validTag, "x-u");
  assert.deepEqual(appLaunchArgs("win32", "C:\\Program Files\\Unbrowse\\unbrowse-window.exe", validTag), ["--from", "x-u"]);
  const validEnv = sanitizeFromEnv(inherited, validTag, undefined, true);
  assert.equal(validEnv.UNBROWSE_FROM, "x-u");
  assert.equal("unbrowse_from" in validEnv, false);

  const rejectedTag = parseFromTag(["--from", "Bad;Tag"], inherited, true);
  assert.equal(rejectedTag, undefined);
  assert.deepEqual(appLaunchArgs("win32", "C:\\Program Files\\Unbrowse\\unbrowse-window.exe", rejectedTag), []);
  const rejectedEnv = sanitizeFromEnv(inherited, rejectedTag, undefined, true);
  assert.equal("UNBROWSE_FROM" in rejectedEnv, false);
  assert.equal("unbrowse_from" in rejectedEnv, false);
});
