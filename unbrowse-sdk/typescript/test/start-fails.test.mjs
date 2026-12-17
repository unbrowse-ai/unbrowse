// A node the client started that can't give a key, and a script that ends without closing it, against the stub node.
import { test, before, after } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { Unbrowse, UnbrowseError } from "../dist/index.js";
import { STUB, TOKEN, answers, freePort } from "./stub-node.mjs";

let dir;
let program;

before(() => {
  dir = mkdtempSync(join(tmpdir(), "unbrowse-start-fails-"));
  program = join(dir, "unbrowse-node");
  writeFileSync(program, STUB);
  chmodSync(program, 0o755);
});

after(() => rmSync(dir, { recursive: true, force: true }));

const until = async (check, ms = 5000) => {
  const end = Date.now() + ms;
  while (!(await check())) {
    if (Date.now() > end) throw new Error("timed out waiting");
    await new Promise((r) => setTimeout(r, 25));
  }
};

test("a node that can't give an agent key is stopped, and start says what it said", async () => {
  const port = await freePort();
  const home = join(dir, "keyless-home");
  await assert.rejects(
    Unbrowse.start({ program, home, port, env: { STUB_TOKEN: TOKEN, STUB_KEYLESS: "1" } }),
    (e) => e instanceof UnbrowseError && e.status === 401 && e.code === "unauthorized" && /couldn't get an agent token from the node: no live agent key yet/.test(e.message),
  );
  await until(async () => !(await answers(port)));
  assert.match(readFileSync(join(home, "stub.log"), "utf8"), /stopped/, "the node this start began did not keep running");
});

test("a node whose agent token never answers is given up on at the ready timeout, and stopped", async () => {
  const port = await freePort();
  const home = join(dir, "hanging-home");
  const began = Date.now();
  await assert.rejects(
    Unbrowse.start({ program, home, port, readyTimeoutMs: 3000, env: { STUB_TOKEN: TOKEN, STUB_TOKEN_MODE: "hanging" } }),
    (e) => e instanceof UnbrowseError && e.status === 401 && e.code === "unauthorized" && /didn't answer before the ready timeout/.test(e.message),
  );
  assert.match(readFileSync(join(home, "stub.log"), "utf8"), /token stalled/, "the token command actually hung");
  assert.ok(Date.now() - began < 15_000, "start gave up near its ready timeout instead of waiting on the hung command");
  await until(async () => !(await answers(port)));
  assert.match(readFileSync(join(home, "stub.log"), "utf8"), /stopped/, "the node this start began did not keep running");
});

test("a script that ends without closing the node it started doesn't leave it running", async () => {
  const port = await freePort();
  const home = join(dir, "forgotten-home");
  const script = join(dir, "forgets-to-close.mjs");
  writeFileSync(
    script,
    `import { Unbrowse } from ${JSON.stringify(new URL("../dist/index.js", import.meta.url).href)};\n` +
      `await Unbrowse.start({ program: ${JSON.stringify(program)}, home: ${JSON.stringify(home)}, port: ${port}, env: { STUB_TOKEN: ${JSON.stringify(TOKEN)} } });\n` +
      `console.log("started");\nprocess.exit(0);\n`,
  );
  const child = spawn(process.execPath, [script], { stdio: ["ignore", "pipe", "inherit"] });
  let out = "";
  child.stdout.on("data", (c) => (out += c));
  assert.equal(await new Promise((r) => child.on("close", r)), 0);
  assert.match(out, /started/);
  await until(async () => !(await answers(port)));
  assert.match(readFileSync(join(home, "stub.log"), "utf8"), /stopped/);
});

test("a client disposed with `await using` stops the node it started, as close() does", async () => {
  const port = await freePort();
  const home = join(dir, "disposed-home");
  const node = new Unbrowse({ autoStart: { program, home, port, env: { STUB_TOKEN: TOKEN } } });
  await node.whoami();
  assert.equal(await answers(port), true, "its first request started the node");
  await node[Symbol.asyncDispose]();
  assert.equal(await answers(port), false, "disposing stopped it");
  assert.match(readFileSync(join(home, "stub.log"), "utf8"), /stopped/);
});

test("a node answering at the deadline leaves no time for an agent token", async () => {
  let probes = 0;
  const fetch = async () => {
    if (++probes === 1) throw new Error("offline");
    return new Response("{}");
  };
  await assert.rejects(
    Unbrowse.start({ program, home: join(dir, "budget"), port: await freePort(), readyTimeoutMs: 0, fetch }),
    (e) => e.status === 401 && /before the ready timeout/.test(e.message),
  );
  assert.equal(probes, 2);
});

test("a token command that cannot start reports the process error", async () => {
  const copy = join(dir, "temporary-node");
  writeFileSync(copy, STUB);
  chmodSync(copy, 0o755);
  const fetch = async (url, init) => {
    const response = await globalThis.fetch(url, init);
    rmSync(copy);
    return response;
  };
  await assert.rejects(
    Unbrowse.start({ program: copy, home: join(dir, "gone"), port: await freePort(), readyTimeoutMs: 5000, fetch }),
    (e) => e.status === 401 && /ENOENT/.test(e.message),
  );
});
