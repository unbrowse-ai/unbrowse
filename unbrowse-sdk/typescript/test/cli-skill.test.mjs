// Skill install launches the entry point several times. Give it its own Node test file timeout.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { cpSync, existsSync, lstatSync, mkdtempSync, mkdirSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { oldCopyAt, onlyOursAt } from "../dist/cli.js";

const cli = fileURLToPath(new URL("../dist/cli.js", import.meta.url));

test("puts the skill where it's asked", () => {
  const to = join(mkdtempSync(join(tmpdir(), "unbrowse-skill-")), "skills", "unbrowse");
  const r = spawnSync(process.execPath, [cli, "skill", to]);
  assert.equal(r.status, 0, r.stderr.toString());
  assert.match(readFileSync(join(to, "SKILL.md"), "utf8"), /^---\nname: unbrowse\n/);
});

test("replaces an earlier skill of the same name whole", () => {
  const to = join(mkdtempSync(join(tmpdir(), "unbrowse-skill-")), "skills", "unbrowse");
  mkdirSync(join(to, "references"), { recursive: true });
  writeFileSync(join(to, "references", "old.md"), "an earlier skill's page");
  assert.equal(spawnSync(process.execPath, [cli, "skill", to]).status, 0);
  assert.ok(!existsSync(join(to, "references")));
  assert.ok(existsSync(join(to, "SKILL.md")));
});

const keptIn = (to) => join(dirname(dirname(to)), "unbrowse-kept");
const asides = (to) => {
  // Never in the skills folder itself, where the agent would load it as a second skill.
  assert.deepEqual(readdirSync(dirname(to)).filter((n) => n.includes(".before-unbrowse-")), [], "nothing kept in the skills folder");
  return existsSync(keptIn(to)) ? readdirSync(keptIn(to)).filter((n) => n.startsWith(`${basename(to)}.before-unbrowse-`)) : [];
};
/** A skill's place under a skills folder of its own, so what is kept lands in the scratch folder too. */
const skillAt = () => {
  const to = join(mkdtempSync(join(tmpdir(), "unbrowse-skill-")), "skills", "unbrowse");
  mkdirSync(dirname(to), { recursive: true });
  return to;
};
const newSkill = (to) => assert.match(readFileSync(join(to, "SKILL.md"), "utf8"), /^---\nname: unbrowse\n/);

test("a folder the owner added inside an installed skill is kept, not deleted", () => {
  const to = skillAt();
  assert.equal(spawnSync(process.execPath, [cli, "skill", to]).status, 0);
  mkdirSync(join(to, "notes"));
  assert.ok(!onlyOursAt(to), "a folder added");
  assert.equal(spawnSync(process.execPath, [cli, "skill", to]).status, 0);
  const [kept] = asides(to);
  assert.ok(existsSync(join(keptIn(to), kept, "notes")), "the added folder is kept with the copy it was in");
  newSkill(to);
});

test("an added file named __proto__ is kept on reinstall", () => {
  const to = skillAt();
  assert.equal(spawnSync(process.execPath, [cli, "skill", to]).status, 0);
  writeFileSync(join(to, "__proto__"), "mine");
  assert.ok(!onlyOursAt(to));
  assert.equal(spawnSync(process.execPath, [cli, "skill", to]).status, 0);
  const [kept] = asides(to);
  assert.equal(readFileSync(join(keptIn(to), kept, "__proto__"), "utf8"), "mine");
  newSkill(to);
});

test("an empty record cannot identify an installed skill", () => {
  const to = skillAt();
  mkdirSync(to);
  writeFileSync(join(to, ".unbrowse-installed.json"), "{}");
  assert.ok(!onlyOursAt(to));
});

test("an install replaces its own unchanged copy, and moves anything else aside, never deleting it", () => {
  const home = mkdtempSync(join(tmpdir(), "unbrowse-home-"));
  const to = join(home, ".claude", "skills", "unbrowse");
  mkdirSync(join(home, ".claude"), { recursive: true });
  const install = () => spawnSync(process.execPath, [cli, "postinstall"], { env: { ...process.env, HOME: home, npm_config_global: "true" } });
  assert.equal(install().status, 0);
  assert.ok(existsSync(join(to, "SKILL.md")), "nothing there: the skill goes in");
  assert.equal(install().status, 0);
  newSkill(to);
  assert.deepEqual(asides(to), [], "its own copy, untouched: replaced, nothing kept");
  // The owner's edit, or a page they added, is theirs: kept beside, as it was, and the new skill goes in.
  writeFileSync(join(to, "SKILL.md"), "the owner's own words");
  const r = install();
  assert.equal(r.status, 0, "an install never fails for it");
  const [kept] = asides(to);
  assert.match(kept, /^unbrowse\.before-unbrowse-\d{14}$/);
  assert.match(r.stderr.toString(), /kept what was at .*\.claude\/skills\/unbrowse as .*\.claude\/unbrowse-kept\/unbrowse\.before-unbrowse-\d{14}, as it was/);
  assert.equal(readFileSync(join(keptIn(to), kept, "SKILL.md"), "utf8"), "the owner's own words");
  newSkill(to);
  // The owner's own command does the same.
  writeFileSync(join(to, "SKILL.md"), "edited again");
  assert.equal(spawnSync(process.execPath, [cli, "skill", to]).status, 0);
  newSkill(to);
  assert.equal(asides(to).length, 2, "the second edit is kept too");
});

test("an older Unbrowse's skill, as it was published, is replaced (R-I3); an edited one is moved aside", () => {
  const old = fileURLToPath(new URL("fixtures/skill-12.5.0", import.meta.url));
  const to = skillAt();
  cpSync(old, to, { recursive: true });
  assert.ok(oldCopyAt(to), "the 12.5.0 copy is known by its hashes");
  assert.ok(!onlyOursAt(to), "it has no record of an install's");
  assert.equal(spawnSync(process.execPath, [cli, "skill", to]).status, 0);
  newSkill(to);
  assert.deepEqual(asides(to), [], "the old copy was ours: replaced, nothing kept");
  assert.ok(!existsSync(join(to, "references", "tools.json")), "no file the old copy left reads as part of the new one");
  // The same old copy with the owner's line added is theirs.
  rmSync(to, { recursive: true });
  cpSync(old, to, { recursive: true });
  writeFileSync(join(to, "SKILL.md"), readFileSync(join(to, "SKILL.md"), "utf8") + "\nmy own rule\n");
  assert.ok(!oldCopyAt(to));
  assert.equal(spawnSync(process.execPath, [cli, "skill", to]).status, 0);
  const [kept] = asides(to);
  assert.match(readFileSync(join(keptIn(to), kept, "SKILL.md"), "utf8"), /my own rule\n$/);
  assert.ok(existsSync(join(keptIn(to), kept, "references", "tools.json")));
  newSkill(to);
  // A page the owner added beside an unchanged old copy is theirs too.
  rmSync(to, { recursive: true });
  cpSync(old, to, { recursive: true });
  writeFileSync(join(to, "notes.md"), "mine");
  assert.ok(!oldCopyAt(to));
});

test("a link to the owner's own skill is moved aside; what it points at is untouched", () => {
  const dir = mkdtempSync(join(tmpdir(), "unbrowse-skill-"));
  const mine = join(dir, "my-checkout");
  mkdirSync(mine);
  writeFileSync(join(mine, "SKILL.md"), "my checkout's skill");
  const to = join(dir, "skills", "unbrowse");
  mkdirSync(dirname(to));
  symlinkSync("../my-checkout", to);
  assert.equal(spawnSync(process.execPath, [cli, "skill", to]).status, 0);
  assert.ok(!lstatSync(to).isSymbolicLink());
  newSkill(to);
  const [kept] = asides(to);
  assert.ok(lstatSync(join(keptIn(to), kept)).isSymbolicLink());
  assert.equal(readFileSync(join(keptIn(to), kept, "SKILL.md"), "utf8"), "my checkout's skill", "a relative link still points at it");
  assert.equal(readFileSync(join(mine, "SKILL.md"), "utf8"), "my checkout's skill");
  assert.deepEqual(readdirSync(mine), ["SKILL.md"]);
});
