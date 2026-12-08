// 4 Dec 2026 fresh-install benchmark (UNB-374): npm install -g unbrowse works on npm 10 and npm 11
// (with install scripts skipped), exposes both `unbrowse` and `unb`, installs the skill lazily on first run,
// and prints one plain actionable line (no stack trace) when a platform package is missing or mismatched.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import * as cliMod from "../dist/cli.js";

const pkgPath = fileURLToPath(new URL("../package.json", import.meta.url));
const cli = fileURLToPath(new URL("../dist/cli.js", import.meta.url));
const tmp = (what) => mkdtempSync(join(tmpdir(), `unbrowse-npm-${what}-`));

function clean(extra = {}) {
  const env = { ...process.env };
  for (const k of [
    "UNBROWSE_BIN",
    "UNBROWSE_APP",
    "UNBROWSE_UNCHECKED_APP",
    "UNBROWSE_AGENT_TOKEN",
    "UNBROWSE_NODE",
  ]) delete env[k];
  return { ...env, ...extra };
}

test("npm_11_install_does_not_rely_on_postinstall_and_exposes_both_bins", () => {
  // 4 Dec 2026 fresh-install benchmark: npm 11 warns on and blocks postinstall scripts by default,
  // and 13.22.0 shipped without the `unb` bin.
  const pkg = JSON.parse(readFileSync(pkgPath, "utf8"));
  assert.equal(pkg.scripts?.postinstall, undefined, "package.json must not declare a postinstall script (npm 11 warns/skips it)");
  assert.deepEqual(pkg.bin, { unbrowse: "dist/cli.js", unb: "dist/cli.js" }, "both unbrowse and unb bins must be exposed");
});

test("first_cli_run_installs_skill_lazily_when_install_scripts_were_skipped", () => {
  // 4 Dec 2026 fresh-install benchmark: with `--ignore-scripts` / npm 11 defaults, postinstall never runs;
  // running `unbrowse` once must install ~/.claude/skills/unbrowse lazily without corrupting stdout,
  // and must respect subsequent user edits instead of clobbering them on later runs.
  const home = tmp("lazy-home");
  mkdirSync(join(home, ".claude"), { recursive: true });
  const to = join(home, ".claude", "skills", "unbrowse");
  assert.equal(existsSync(join(to, "SKILL.md")), false, "starts without the skill installed");

  const first = spawnSync(process.execPath, [cli, "where"], {
    env: clean({ HOME: home, USERPROFILE: home }),
    encoding: "utf8",
  });
  assert.equal(first.status, 0, first.stderr);
  assert.equal(first.stdout.trim(), "on PATH", "stdout stays clean for scripting");
  assert.equal(existsSync(join(to, "SKILL.md")), true, "first CLI run lazily installs the skill");

  // User customizes their installed skill; a second CLI run for the same skill version must keep their edit.
  writeFileSync(join(to, "SKILL.md"), "my custom unbrowse rules\n");
  const second = spawnSync(process.execPath, [cli, "where"], {
    env: clean({ HOME: home, USERPROFILE: home }),
    encoding: "utf8",
  });
  assert.equal(second.status, 0, second.stderr);
  assert.equal(readFileSync(join(to, "SKILL.md"), "utf8"), "my custom unbrowse rules\n", "second run preserves user edit");
});

test("missing_or_mismatched_platform_package_prints_one_plain_line_without_stack_trace", () => {
  // 4 Dec 2026 fresh-install benchmark: linux-x64, linux-arm64, darwin-arm64, darwin-x64, win32-x64
  // must each give one plain line saying what to do, never a stack trace or misleading advice.
  assert.equal(typeof cliMod.missingPlatformMessage, "function", "missingPlatformMessage must be exported");

  const supported = [
    ["linux", "x64"],
    ["linux", "arm64"],
    ["darwin", "arm64"],
    ["win32", "x64"],
  ];
  for (const [platform, arch] of supported) {
    const msg = cliMod.missingPlatformMessage("unb", { platform, arch, installedPackages: [] });
    assert.ok(!msg.includes("\n"), `${platform}-${arch} missing message must be one line: ${msg}`);
    assert.ok(msg.includes(`@unbrowse/${platform}-${arch}`), `${platform}-${arch} must name expected package: ${msg}`);
    assert.match(msg, /--include=optional|UNBROWSE_BIN/, `${platform}-${arch} must say what to do: ${msg}`);
  }

  // Unsupported Intel Mac (darwin-x64): must say darwin-x64 is unsupported and list supported platforms.
  const intelMac = cliMod.missingPlatformMessage("unb", { platform: "darwin", arch: "x64", installedPackages: [] });
  assert.ok(!intelMac.includes("\n"), `darwin-x64 message must be one line: ${intelMac}`);
  assert.match(intelMac, /darwin-x64/, intelMac);
  assert.match(intelMac, /darwin-arm64/, intelMac);
  assert.match(intelMac, /UNBROWSE_BIN|from source/, intelMac);

  // Mismatched platform package installed (e.g. @unbrowse/darwin-arm64 copied onto linux-x64):
  const mismatch = cliMod.missingPlatformMessage("unb", {
    platform: "linux",
    arch: "x64",
    installedPackages: ["@unbrowse/darwin-arm64"],
  });
  assert.ok(!mismatch.includes("\n"), `mismatch message must be one line: ${mismatch}`);
  assert.match(mismatch, /@unbrowse\/linux-x64/, mismatch);
  assert.match(mismatch, /@unbrowse\/darwin-arm64/, mismatch);
  assert.match(mismatch, /npm install -g unbrowse/, mismatch);

  // Installed package whose binary failed to spawn (e.g. ENOENT on musl or ENOEXEC):
  const spawnFailed = cliMod.missingPlatformMessage("unb", {
    platform: "linux",
    arch: "x64",
    installedPackages: ["@unbrowse/linux-x64"],
    packageDir: "/fake/node_modules/@unbrowse/linux-x64",
    spawnError: "ENOEXEC",
  });
  assert.ok(!spawnFailed.includes("\n"), `spawnError message must be one line: ${spawnFailed}`);
  assert.doesNotMatch(spawnFailed, /isn't installed/, "must not claim package isn't installed when it is");
  assert.match(spawnFailed, /ENOEXEC/, spawnFailed);

  // Subprocess check with empty PATH: one plain line, exit 127, no stack trace.
  const home = tmp("missing-sub");
  const r = spawnSync(process.execPath, [cli, "whoami"], {
    env: clean({ HOME: home, PATH: "" }),
    encoding: "utf8",
  });
  assert.equal(r.status, 127);
  const errLines = r.stderr.trim().split("\n");
  assert.equal(errLines.length, 1, `expected 1 plain line on stderr, got:\n${r.stderr}`);
  assert.doesNotMatch(r.stderr, /\bat\s+\S+:\d+/, "must not print a stack trace");

  // installedPlatformPackages detects sibling @unbrowse/<platform> dirs while ignoring updates and browser-* add-ons.
  const fakePkgRoot = tmp("pkgroot");
  mkdirSync(join(fakePkgRoot, "node_modules", "@unbrowse", "darwin-arm64"), { recursive: true });
  mkdirSync(join(fakePkgRoot, "node_modules", "@unbrowse", "browser-darwin-arm64"), { recursive: true });
  mkdirSync(join(fakePkgRoot, "node_modules", "@unbrowse", "updates"), { recursive: true });
  assert.deepEqual(cliMod.installedPlatformPackages(fakePkgRoot), ["@unbrowse/darwin-arm64"]);

  // ensureSkillInstalled handles unwritable ~/.claude/skills cleanly without throwing or failing the command.
  const badHome = tmp("bad-claude");
  mkdirSync(join(badHome, ".claude"), { recursive: true });
  writeFileSync(join(badHome, ".claude", "skills"), "not-a-directory");
  const badRun = spawnSync(process.execPath, [cli, "where"], {
    env: clean({ HOME: badHome, USERPROFILE: badHome }),
    encoding: "utf8",
  });
  assert.equal(badRun.status, 0, "skill write failure must never fail the CLI command");
  assert.match(badRun.stderr, /the skill wasn't put in ~\/\.claude\/skills\/unbrowse/);

  // `unbrowse skill <unwritable>` exits 1 with one plain line, not a JS stack trace.
  const badSkill = spawnSync(process.execPath, [cli, "skill", join(badHome, ".claude", "skills", "unbrowse")], {
    env: clean({ HOME: badHome, USERPROFILE: badHome }),
    encoding: "utf8",
  });
  assert.equal(badSkill.status, 1);
  assert.match(badSkill.stderr, /couldn't install the skill/);
  assert.doesNotMatch(badSkill.stderr, /\bat\s+\S+:\d+/);
});

test("cli_entrypoint_matches_symlinked_and_windows_case_differing_paths", () => {
  // 4 Dec 2026 fresh-install benchmark: Windows drive-letter casing and macOS /var -> /private/var symlinks
  // must still execute main() when invoked via npm bin shims.
  assert.equal(typeof cliMod.isMainModule, "function", "isMainModule must be exported");
  const dir = tmp("main-entry");
  const realFile = join(dir, "cli.js");
  const linkFile = join(dir, "unbrowse-link");
  writeFileSync(realFile, "// stub\n");
  symlinkSync(realFile, linkFile);
  assert.equal(cliMod.isMainModule(linkFile, pathToFileURL(realFile).href), true, "symlinked argv1 matches real metaUrl");
  assert.equal(cliMod.isMainModule(realFile, pathToFileURL(linkFile).href), true, "real argv1 matches symlinked metaUrl");
  assert.equal(cliMod.isMainModule(join(dir, "does-not-exist.js"), pathToFileURL(realFile).href), false, "missing argv1 returns false without throwing");
  assert.equal(cliMod.isMainModule(undefined, pathToFileURL(realFile).href), false);
  // Case-insensitive comparison on Windows (e.g. c:\... vs C:\...)
  assert.equal(
    cliMod.isMainModule("c:\\Users\\Runner\\dist\\cli.js", "file:///C:/Users/Runner/dist/cli.js", "win32", (p) => p),
    true,
    "Windows drive-letter case difference still matches",
  );
});
