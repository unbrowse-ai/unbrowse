// Command routing and the names used by the node, its usage text, and the docs.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { route, platformPackage, appLaunchArgs, parseFromTag, sanitizeFromEnv } from "../dist/cli.js";

test("start and the node's own commands go to the node; the rest to unb", () => {
  assert.deepEqual(route(["start"]), { program: "unbrowse-node", args: [] });
  // The install line's source tag reaches the node as it was typed: `unbrowse-node --from <tag>` starts it with the tag.
  assert.deepEqual(route(["start", "--from", "hn-e"]), { program: "unbrowse-node", args: ["--from", "hn-e"] });
  assert.deepEqual(route(["start", "--from=hn-e"]), { program: "unbrowse-node", args: ["--from=hn-e"] });
  assert.deepEqual(route(["wallet", "show"]), { program: "unbrowse-node", args: ["wallet", "show"] });
  // Bounties and route coins are the owner's, signed by the node's key: `unbrowse bounty post shop.example 2000`.
  assert.deepEqual(route(["bounty", "post", "shop.example", "2000"]), { program: "unbrowse-node", args: ["bounty", "post", "shop.example", "2000"] });
  assert.deepEqual(route(["coin", "stake", "0xE", "60"]), { program: "unbrowse-node", args: ["coin", "stake", "0xE", "60"] });
  // Imports run on the node from a shell, with no window: passwords under vault, cookies under session, passkeys under passkey.
  assert.deepEqual(route(["vault", "import", "export.csv"]), { program: "unbrowse-node", args: ["vault", "import", "export.csv"] });
  assert.deepEqual(route(["session", "import", "github.com", "--from", "cookies.txt"]), {
    program: "unbrowse-node",
    args: ["session", "import", "github.com", "--from", "cookies.txt"],
  });
  assert.deepEqual(route(["terms", "accept"]), { program: "unbrowse-node", args: ["terms", "accept"] });
  // The browser add-on is the node's to fetch and keep.
  assert.deepEqual(route(["browser", "install"]), { program: "unbrowse-node", args: ["browser", "install"] });
  assert.deepEqual(route(["browser", "remove", "--chromium"]), { program: "unbrowse-node", args: ["browser", "remove", "--chromium"] });
  assert.deepEqual(route(["network", "off"]), { program: "unbrowse-node", args: ["network", "off"] });
  assert.deepEqual(route(["share", "used"]), { program: "unbrowse-node", args: ["share", "used"] });
  assert.deepEqual(route(["sign-in"]), { program: "unbrowse-node", args: ["sign-in"] });
  assert.deepEqual(route(["sign-up"]), { program: "unbrowse-node", args: ["sign-up"] });
  assert.deepEqual(route(["login"]), { program: "unbrowse-node", args: ["login"] });
  assert.deepEqual(route(["onboard", "--skip-sign-in"]), { program: "unbrowse-node", args: ["onboard", "--skip-sign-in"] });
  // Which chain the node runs on, and deploying the shared contracts to it, are the node's.
  assert.deepEqual(route(["chain", "arc-testnet"]), { program: "unbrowse-node", args: ["chain", "arc-testnet"] });
  assert.deepEqual(route(["chain", "deploy"]), { program: "unbrowse-node", args: ["chain", "deploy"] });
  assert.deepEqual(route(["passkey", "import", "bitwarden.json"]), { program: "unbrowse-node", args: ["passkey", "import", "bitwarden.json"] });
  assert.deepEqual(route(["passkey", "list"]), { program: "unbrowse-node", args: ["passkey", "list"] });
  assert.deepEqual(route(["session", "import", "github.com"]), { program: "unbrowse-node", args: ["session", "import", "github.com"] });
  assert.deepEqual(route(["telemetry", "off"]), { program: "unbrowse-node", args: ["telemetry", "off"] });
  assert.deepEqual(route(["reports", "off"]), { program: "unbrowse-node", args: ["reports", "off"] });
  // The commands the node tells its owner to run.
  assert.deepEqual(route(["update"]), { program: "unbrowse-node", args: ["update"] });
  assert.deepEqual(route(["update", "channel", "canary"]), { program: "unbrowse-node", args: ["update", "channel", "canary"] });
  assert.deepEqual(route(["restart"]), { program: "unbrowse-node", args: ["restart"] });
  // The most the node pays to fetch one route is the owner's setting, shown or set on the node.
  assert.deepEqual(route(["max-fetch"]), { program: "unbrowse-node", args: ["max-fetch"] });
  assert.deepEqual(route(["max-fetch", "0.1"]), { program: "unbrowse-node", args: ["max-fetch", "0.1"] });
  assert.deepEqual(route(["domain", "status", "shop.example"]), { program: "unbrowse-node", args: ["domain", "status", "shop.example"] });
  assert.deepEqual(route(["do", "search", "--url", "https://x.test"]), {
    program: "unb",
    args: ["do", "search", "--url", "https://x.test"],
  });
  assert.equal(platformPackage("darwin", "arm64"), "@unbrowse/darwin-arm64");
});

test("app --from and UNBROWSE_FROM validate tags and build macOS/desktop launch arguments", () => {
  assert.equal(parseFromTag(["--from", "x-u"], {}), "x-u");
  assert.equal(parseFromTag(["--from=hn-2026-12-launch-v"], {}), "hn-2026-12-launch-v");
  assert.equal(parseFromTag([], { UNBROWSE_FROM: "reddit-u" }), "reddit-u");
  assert.equal(parseFromTag(["--from", "hn-v"], { UNBROWSE_FROM: "reddit-u" }), "hn-v");
  assert.equal(parseFromTag(["--from", "Bad;Tag"], { UNBROWSE_FROM: "reddit-u" }), undefined);
  assert.equal(parseFromTag([], { UNBROWSE_FROM: "x-u;id" }), undefined);
  assert.deepEqual(appLaunchArgs("darwin", "/Applications/Unbrowse.app", "x-u"), ["/Applications/Unbrowse.app", "--args", "--from", "x-u"]);
  assert.deepEqual(appLaunchArgs("darwin", "/Applications/Unbrowse.app", undefined), ["/Applications/Unbrowse.app"]);
  assert.deepEqual(appLaunchArgs("linux", "/opt/unbrowse-window", "x-u"), ["--from", "x-u"]);
  assert.deepEqual(appLaunchArgs("win32", "C:\\unbrowse-window.exe", undefined), []);

  // Windows case-insensitive environment handling: mixed-case inherited keys are recognized and stripped cleanly.
  const winBase = { PATH: "C:\\Windows", unbrowse_from: "reddit-u", Unbrowse_From: "hn-v" };
  assert.equal(parseFromTag([], { unbrowse_from: "reddit-u" }, true), "reddit-u");
  assert.equal(parseFromTag(["--from", "Bad;Tag"], winBase, true), undefined);
  const winStripped = sanitizeFromEnv(winBase, undefined, undefined, true);
  assert.equal("unbrowse_from" in winStripped, false);
  assert.equal("Unbrowse_From" in winStripped, false);
  assert.equal("UNBROWSE_FROM" in winStripped, false);
  assert.equal(winStripped.PATH, "C:\\Windows");
  const winOverride = sanitizeFromEnv(winBase, "x-u", { UNBROWSE_FROM: "github-v" }, true);
  assert.equal("unbrowse_from" in winOverride, false);
  assert.equal("Unbrowse_From" in winOverride, false);
  assert.equal(winOverride.UNBROWSE_FROM, "github-v");
});

// The node's own source, read as the shipped programs are built from it: the first words `unbrowse-node` runs a command
// for (its `main`), the words its usage line names, and the commands `unb` knows.
const repo = fileURLToPath(new URL("../../../", import.meta.url));
const nodeMain = readFileSync(join(repo, "unbrowse-node/app/src/main.rs"), "utf8");
const mainBody = nodeMain.slice(nodeMain.indexOf("\nfn main() {"), nodeMain.indexOf("\n}\n", nodeMain.indexOf("\nfn main() {")));
const nodeRuns = [...new Set([...mainBody.matchAll(/args\.get\(1\)\.map\(String::as_str\) == Some\("([a-z-]+)"\)/g)].map((m) => m[1]))];
const usageNames = new Set(
  [...nodeMain.match(/const NODE_COMMAND_WORDS: \[&str; \d+\] = \[([\s\S]*?)\];/)[1].matchAll(/"([^"]+)"/g)].map((m) => m[1].split(" ")[0]),
);
const unbKnows = new Set([...readFileSync(join(repo, "unbrowse-node/app/src/bin/unb.rs"), "utf8").matchAll(/Some\("([a-z]+)"\)/g)].map((m) => m[1]));

// `unbrowse` is the one command an owner has: every command the node runs is reached through it, and its usage line
// names each one. A node command sent to unb instead fails there as a command unb doesn't have.
test("every command the node runs is reached through unbrowse and named in its usage", () => {
  assert.ok(nodeRuns.length > 20, `read the node's commands: ${nodeRuns}`);
  assert.deepEqual(nodeRuns.filter((w) => route([w]).program !== "unbrowse-node"), [], "node commands `unbrowse` sends to unb");
  assert.deepEqual(nodeRuns.filter((w) => !usageNames.has(w)), [], "node commands its usage line leaves out");
});

// The docs name the programs that are built (`unbrowse`, `unbrowse-node`, `unb`) and only commands those programs have:
// `unbrowse <word>` reaches a program that runs <word>, as `unbrowse-node <word>` and `unb <word>` do. Old skills kept as
// test fixtures are left out: they are kept to test that an install replaces them.
test("the docs name only commands the built programs have", () => {
  const own = new Set(["app", "start", "where", "skill", "help", "mcp", "postinstall"]);
  const has = { "unbrowse-node": (w) => nodeRuns.includes(w), unb: (w) => unbKnows.has(w) };
  has.unbrowse = (w) => own.has(w) || has[route([w]).program](w);
  const docs = spawnSync("git", ["ls-files", "*.md"], { cwd: repo, encoding: "utf8" })
    .stdout.split("\n")
    .filter((f) => f && !/^unbrowse-browser\/|\/test\/fixtures\/|CHANGELOG/.test(f));
  assert.ok(docs.length > 20, `found the docs: ${docs.length}`);
  const wrong = [];
  for (const f of docs) {
    readFileSync(join(repo, f), "utf8").split("\n").forEach((line, i) => {
      for (const [, program, word] of line.matchAll(/`(unbrowse-node|unbrowse|unb) ([a-z][a-z-]*)/g)) {
        if (!has[program](word)) wrong.push(`${f}:${i + 1} ${program} ${word}`);
      }
    });
  }
  assert.deepEqual(wrong, []);
});
