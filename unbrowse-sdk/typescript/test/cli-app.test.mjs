import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { appBundle, binDir, newestApp, appVersion, trustedApp, teamOf, pinnedTeam, namedApp, uncheckedApp } from "../dist/cli.js";

const cli = fileURLToPath(new URL("../dist/cli.js", import.meta.url));

/** A stand-in Unbrowse.app: the window and the programs in Contents/MacOS, each writing what it was run with. */
function fakeApp() {
  const app = join(mkdtempSync(join(tmpdir(), "unbrowse-app-")), "Unbrowse.app");
  const bin = join(app, "Contents", "MacOS");
  mkdirSync(bin, { recursive: true });
  const said = join(app, "said");
  for (const p of ["unbrowse-window", "unbrowse-node", "unb"]) {
    writeFileSync(join(bin, p), `#!/bin/sh\necho "${p} $*" > "${said}"\nexit 3\n`, { mode: 0o644 });
  }
  return { app, bin, said };
}

/** The environment for running the command with no programs to find but those a test names: none on PATH. */
function bare(extra) {
  const env = { ...process.env, PATH: "", ...extra };
  delete env.UNBROWSE_BIN;
  delete env.UNBROWSE_APP;
  delete env.UNBROWSE_UNCHECKED_APP;
  return { ...env, ...extra };
}

test("the programs run from inside the app, an unchecked one only by the loud opt-in that says so on every run", () => {
  const { app, bin, said } = fakeApp();
  process.env.UNBROWSE_UNCHECKED_APP = app;
  try {
    assert.equal(appBundle(), app);
    assert.equal(binDir(), bin);
  } finally {
    delete process.env.UNBROWSE_UNCHECKED_APP;
  }
  for (let i = 0; i < 2; i++) {
    const r = spawnSync(process.execPath, [cli, "whoami"], { env: bare({ UNBROWSE_UNCHECKED_APP: app }) });
    assert.equal(r.status, 3, r.stderr.toString());
    assert.equal(readFileSync(said, "utf8").trim(), "unb whoami");
    assert.match(r.stderr.toString(), /WARNING: signature checks are OFF/, "said on every run");
    assert.ok(r.stderr.toString().includes(app));
  }
  // Its value must be the app's own absolute path: a switch, or a path that is no app, turns nothing off.
  for (const value of ["1", "true", "Unbrowse.app", join(tmpdir(), "no-such", "Unbrowse.app")]) {
    assert.equal(uncheckedApp({ UNBROWSE_UNCHECKED_APP: value }).app, undefined, value);
    assert.match(uncheckedApp({ UNBROWSE_UNCHECKED_APP: value }).said, /ignoring it/);
  }
  assert.deepEqual(uncheckedApp({}), {});
});

test("an app UNBROWSE_APP names is held to the vendor's team like any app found elsewhere", () => {
  const { app, said } = fakeApp();
  // Unsigned, named by an inherited variable: it doesn't run, and nothing it carries is run in its place.
  process.env.UNBROWSE_APP = app;
  try {
    assert.equal(appBundle(), undefined);
  } finally {
    delete process.env.UNBROWSE_APP;
  }
  const r = spawnSync(process.execPath, [cli, "whoami"], { env: bare({ UNBROWSE_APP: app }) });
  assert.notEqual(r.status, 3);
  assert.ok(!existsSync(said), "the named app's programs never ran");
  assert.match(r.stderr.toString(), /isn't run/);
  assert.match(r.stderr.toString(), /UNBROWSE_UNCHECKED_APP=<its absolute path>/, "the way to run one's own build is named, and is loud");
  assert.doesNotMatch(r.stderr.toString(), /set UNBROWSE_APP/);

  const own = fakeApp(), ours = fakeApp(), planted = fakeApp();
  const teams = new Map([[ours.app, "OURTEAM123"], [planted.app, "OTHERTEAM1"]]);
  const team = (a) => teams.get(a);
  // The pinned team: only an app it signed runs.
  assert.equal(namedApp(ours.app, undefined, "OURTEAM123", team), ours.app);
  assert.equal(namedApp(planted.app, undefined, "OURTEAM123", team), undefined);
  assert.equal(namedApp(app, undefined, "OURTEAM123", team), undefined, "unsigned");
  // Nothing pinned: the package app's team, and with no signed package app, no team, so none runs.
  assert.equal(namedApp(planted.app, own.app, undefined, team), undefined);
  assert.equal(namedApp(ours.app, own.app, undefined, team), undefined);
  teams.set(own.app, "OURTEAM123");
  assert.equal(namedApp(ours.app, own.app, undefined, team), ours.app);
  assert.equal(namedApp(planted.app, own.app, undefined, team), undefined);
  // The package's own app, named, is the package's: trusted as the package is.
  teams.delete(own.app);
  assert.equal(namedApp(own.app, own.app, undefined, team), own.app);
  assert.equal(namedApp(join(tmpdir(), "no-such", "Unbrowse.app"), own.app, "OURTEAM123", team), undefined);
});

test("the newest app wins over the one the platform package brought", () => {
  const plist = (v) => `<?xml version="1.0"?><plist><dict><key>CFBundleShortVersionString</key><string>${v}</string></dict></plist>`;
  const old = fakeApp(), cur = fakeApp(), none = fakeApp();
  writeFileSync(join(old.app, "Contents", "Info.plist"), plist("13.0.1"));
  writeFileSync(join(cur.app, "Contents", "Info.plist"), plist("13.9.0-dev"));
  assert.deepEqual(appVersion(cur.app), [13, 9, 0]);
  assert.deepEqual(appVersion(none.app), []);
  assert.equal(newestApp([old.app, cur.app]), cur.app);
  assert.equal(newestApp([cur.app, old.app]), cur.app);
  assert.equal(newestApp([none.app, old.app]), old.app);
  assert.equal(newestApp([old.app, join(tmpdir(), "no-such", "Unbrowse.app")]), old.app);
  assert.equal(newestApp([]), undefined);
});

test("an app found elsewhere runs instead of the package's only when its signature is the package app's team", () => {
  const plist = (v) => `<?xml version="1.0"?><plist><dict><key>CFBundleShortVersionString</key><string>${v}</string></dict></plist>`;
  const own = fakeApp(), ours = fakeApp(), planted = fakeApp(), unsigned = fakeApp();
  writeFileSync(join(own.app, "Contents", "Info.plist"), plist("13.0.0"));
  for (const a of [ours, planted, unsigned]) writeFileSync(join(a.app, "Contents", "Info.plist"), plist("99.0.0"));
  const teams = new Map([[own.app, "OURTEAM"], [ours.app, "OURTEAM"], [planted.app, "OTHERTEAM"]]);
  const team = (a) => teams.get(a);
  // A newer app signed by the package app's team is an update the owner installed: it runs.
  assert.equal(trustedApp(own.app, [ours.app], undefined, team), ours.app);
  // One that says a higher version and is another team's, or unsigned, never runs in the package's app's place.
  assert.equal(trustedApp(own.app, [planted.app, unsigned.app], undefined, team), own.app);
  // A package app that isn't signed (a build of one's own) has no team: only it runs.
  teams.delete(own.app);
  assert.equal(trustedApp(own.app, [ours.app, planted.app], undefined, team), own.app);
  // A folder with no signature has no team, wherever this runs.
  assert.equal(teamOf(unsigned.app), undefined);
});

test("an app signed by somebody is not the vendor's: with no pinned team none found elsewhere runs", () => {
  const plist = (v) => `<?xml version="1.0"?><plist><dict><key>CFBundleShortVersionString</key><string>${v}</string></dict></plist>`;
  const ours = fakeApp(), planted = fakeApp(), unsigned = fakeApp();
  for (const a of [ours, planted, unsigned]) writeFileSync(join(a.app, "Contents", "Info.plist"), plist("99.0.0"));
  const teams = new Map([[ours.app, "OURTEAM123"], [planted.app, "OTHERTEAM1"]]);
  const team = (a) => teams.get(a);
  // No app from the package and no pinned team: a validly signed app of any team, ours included, does not run.
  assert.equal(trustedApp(undefined, [planted.app], undefined, team), undefined);
  assert.equal(trustedApp(undefined, [ours.app, planted.app, unsigned.app], undefined, team), undefined);
  // With the vendor's team pinned, only an app signed by that team runs; another team's never, whatever it says.
  assert.equal(trustedApp(undefined, [planted.app, unsigned.app], "OURTEAM123", team), undefined);
  assert.equal(trustedApp(undefined, [planted.app, ours.app], "OURTEAM123", team), ours.app);
  // The pin holds over the package app's own team when both are there.
  const own = fakeApp();
  writeFileSync(join(own.app, "Contents", "Info.plist"), plist("13.0.0"));
  teams.set(own.app, "OTHERTEAM1");
  assert.equal(trustedApp(own.app, [planted.app], "OURTEAM123", team), own.app);
  assert.equal(trustedApp(own.app, [ours.app], "OURTEAM123", team), ours.app);
});

test("the pinned team is read from the package's own metadata, and only a Team ID counts", () => {
  const dir = mkdtempSync(join(tmpdir(), "unbrowse-pkg-"));
  const pkg = join(dir, "package.json");
  writeFileSync(pkg, JSON.stringify({ name: "unbrowse", unbrowseAppTeam: "ABCDE12345" }));
  assert.equal(pinnedTeam(pkg), "ABCDE12345");
  for (const bad of ["", "not a team", "abcde12345", 1234567890, null]) {
    writeFileSync(pkg, JSON.stringify({ name: "unbrowse", unbrowseAppTeam: bad }));
    assert.equal(pinnedTeam(pkg), undefined);
  }
  writeFileSync(pkg, JSON.stringify({ name: "unbrowse" }));
  assert.equal(pinnedTeam(pkg), undefined);
  assert.equal(pinnedTeam(join(dir, "none.json")), undefined);
});

test("unbrowse app says plainly when there's no app to open", () => {
  const env = { ...process.env, UNBROWSE_APP: join(tmpdir(), "no-such", "Unbrowse.app") };
  const r = spawnSync(process.execPath, [cli, "app"], { env });
  assert.equal(r.status, 1);
  assert.match(r.stderr.toString(), /no Unbrowse app here/);
});

test("without an app bundle, unbrowse app starts the window beside the programs, as on Linux and Windows", async () => {
  const bin = mkdtempSync(join(tmpdir(), "unbrowse-bin-"));
  const said = join(bin, "said");
  writeFileSync(join(bin, "unbrowse-window"), `#!/bin/sh\necho "unbrowse-window $*" > "${said}.tmp" && mv "${said}.tmp" "${said}"\n`, { mode: 0o644 });
  const env = { ...process.env, UNBROWSE_APP: join(tmpdir(), "no-such", "Unbrowse.app"), UNBROWSE_BIN: bin };
  const r = spawnSync(process.execPath, [cli, "app"], { env });
  assert.equal(r.status, 0, r.stderr.toString());
  // The window runs on its own, after the command has returned.
  for (let i = 0; i < 300 && !existsSync(said); i++) await new Promise((ok) => setTimeout(ok, 50));
  assert.equal(readFileSync(said, "utf8").trim(), "unbrowse-window");
});
