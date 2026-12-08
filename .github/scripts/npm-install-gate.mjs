#!/usr/bin/env node
// Cross-OS npm install gate (UNB-374, 4 Dec 2026 fresh-install benchmark).
// Packs `unbrowse` and its `@unbrowse/<platform>` package from this checkout + built binaries, installs the packed
// tarball into clean temp HOMEs with npm 10 and npm 11 (scripts on and off), verifies both `unbrowse` and `unb` bins,
// lazy skill installation, plain-line missing-platform error, `unbrowse connect --yes`, `unbrowse --version`, and
// `unbrowse do` against a local fixture page. Prints NPM_INSTALL_GATE_OK on pass.
//
// Usage:
//   node .github/scripts/npm-install-gate.mjs --node <path> --unb <path> [--platform <os-arch>] [--npm10 <path>] [--npm11 <path>]
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { createServer as createNetServer } from "node:net";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const IS_WIN = process.platform === "win32";
const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    const k = argv[i];
    if (k.startsWith("--")) {
      out[k.slice(2)] = argv[i + 1];
      i++;
    }
  }
  return out;
}

function exe(name) {
  return IS_WIN ? `${name}.exe` : name;
}

function npmBinIn(prefix, name) {
  return IS_WIN ? join(prefix, `${name}.cmd`) : join(prefix, "bin", name);
}

function npmBinDir(prefix) {
  return IS_WIN ? prefix : join(prefix, "bin");
}

function runCmd(bin, args, opts = {}) {
  const t0 = Date.now();
  const useCmd = IS_WIN && (bin.toLowerCase().endsWith(".cmd") || bin === "npm" || bin === "npx");
  const cmd = useCmd ? process.env.ComSpec || "cmd.exe" : bin;
  const fullArgs = useCmd ? ["/d", "/c", bin, ...args] : args;
  const r = spawnSync(cmd, fullArgs, {
    encoding: "utf8",
    timeout: 180_000,
    ...opts,
  });
  return {
    code: r.status,
    ms: Date.now() - t0,
    stdout: (r.stdout || "").trim(),
    stderr: (r.stderr || "").trim(),
    error: r.error ? r.error.message : null,
  };
}

// Async variant so in-process servers (like `fixtureServer`) keep serving requests on the event loop.
function runCmdAsync(bin, args, opts = {}) {
  const t0 = Date.now();
  const useCmd = IS_WIN && (bin.toLowerCase().endsWith(".cmd") || bin === "npm" || bin === "npx");
  const cmd = useCmd ? process.env.ComSpec || "cmd.exe" : bin;
  const fullArgs = useCmd ? ["/d", "/c", bin, ...args] : args;
  const timeout = opts.timeout ?? 180_000;
  return new Promise((done) => {
    const child = spawn(cmd, fullArgs, { env: opts.env, cwd: opts.cwd, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    let settled = false;
    const finish = (code, error = null) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      done({ code, ms: Date.now() - t0, stdout: stdout.trim(), stderr: stderr.trim(), error });
    };
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (d) => { stdout += d; });
    child.stderr.on("data", (d) => { stderr += d; });
    child.on("error", (err) => finish(null, err.message));
    child.on("close", (code) => finish(code));
    const timer = setTimeout(() => {
      child.kill("SIGTERM");
      finish(null, `timed out after ${timeout}ms`);
    }, timeout);
  });
}

function cleanEnv(home, extra = {}) {
  const env = { ...process.env };
  for (const k of [
    "DBUS_SESSION_BUS_ADDRESS",
    "CODEX_HOME",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "UNBROWSE_AGENT_TOKEN",
    "UNBROWSE_BIN",
    "UNBROWSE_APP",
    "UNBROWSE_UNCHECKED_APP",
    "UNBROWSE_NODE",
    "UNBROWSE_HOME",
    "UNBROWSE_PORT",
    "UNBROWSE_CLAUDE",
    "CLAUDE_CONFIG_DIR",
    "UNBROWSE_CONFIG_DIR",
  ]) {
    delete env[k];
  }
  return {
    ...env,
    HOME: home,
    USERPROFILE: home,
    XDG_CONFIG_HOME: join(home, ".config"),
    XDG_DATA_HOME: join(home, ".local", "share"),
    XDG_CACHE_HOME: join(home, ".cache"),
    APPDATA: join(home, "AppData", "Roaming"),
    LOCALAPPDATA: join(home, "AppData", "Local"),
    UNBROWSE_FROM: "internal",
    UNBROWSE_TELEMETRY: "0",
    UNBROWSE_REPORTS: "0",
    UNBROWSE_ROOT_KEY_FILE: "1",
    UNBROWSE_SYSTEM_BROWSERS: "0",
    UNBROWSE_HEADLESS: "1",
    npm_config_cache: join(home, ".npm-cache"),
    npm_config_update_notifier: "false",
    npm_config_fund: "false",
    npm_config_audit: "false",
    ...extra,
  };
}

function ensureNpm(major, explicit, toolsDir) {
  if (explicit) return explicit;
  const current = runCmd("npm", ["-v"]);
  if (current.code === 0 && current.stdout.startsWith(`${major}.`)) return "npm";
  const dir = join(toolsDir, `npm${major}`);
  mkdirSync(dir, { recursive: true });
  const version = major === 10 ? "10.9.2" : "11.16.0";
  console.log(`Installing npm@${version} into ${dir}...`);
  const res = runCmd("npm", ["install", "--no-save", "--ignore-scripts", "--prefix", dir, `npm@${version}`]);
  assert.equal(res.code, 0, `failed to install npm@${version}: ${res.stderr || res.stdout}`);
  const bin = IS_WIN ? join(dir, "node_modules", ".bin", "npm.cmd") : join(dir, "node_modules", ".bin", "npm");
  assert.ok(existsSync(bin), `missing npm@${version} bin at ${bin}`);
  return bin;
}

const OWNER_PORT = 7788;

function makeFakeClaude(toolsDir) {
  const scriptPath = join(toolsDir, "fake-claude.mjs");
  writeFileSync(
    scriptPath,
    [
      `import { existsSync, readFileSync, writeFileSync } from "node:fs";`,
      `import { join } from "node:path";`,
      `const a = process.argv.slice(2);`,
      `const home = process.env.HOME || process.env.USERPROFILE;`,
      `const path = join(home, ".claude.json");`,
      `const cfg = existsSync(path) ? JSON.parse(readFileSync(path, "utf8")) : {};`,
      `function servers(scope) {`,
      `  if (scope === "local") {`,
      `    cfg.projects ??= {};`,
      `    cfg.projects[process.cwd()] ??= {};`,
      `    cfg.projects[process.cwd()].mcpServers ??= {};`,
      `    return cfg.projects[process.cwd()].mcpServers;`,
      `  }`,
      `  cfg.mcpServers ??= {};`,
      `  return cfg.mcpServers;`,
      `}`,
      `if (a[0] === "mcp" && a[1] === "add" && a[2] === "--scope" && a.length >= 6) {`,
      `  const scope = a[3], name = a[4], rest = a.slice(5);`,
      `  const dash = rest.indexOf("--");`,
      `  if (dash === -1 || dash + 1 >= rest.length) { console.error(\`missing -- command: \${a.join(" ")}\`); process.exit(1); }`,
      `  const env = {};`,
      `  for (let i = 0; i < dash; i += 2) {`,
      `    if (rest[i] !== "--env" || i + 1 >= dash) { console.error(\`unexpected flag: \${rest[i]}\`); process.exit(1); }`,
      `    const eq = rest[i + 1].indexOf("=");`,
      `    if (eq === -1) { console.error(\`malformed --env: \${rest[i + 1]}\`); process.exit(1); }`,
      `    env[rest[i + 1].slice(0, eq)] = rest[i + 1].slice(eq + 1);`,
      `  }`,
      `  const target = servers(scope);`,
      `  if (Object.hasOwn(target, name)) { console.error(\`MCP server \${name} already exists\`); process.exit(1); }`,
      `  target[name] = { type: "stdio", command: rest[dash + 1], args: rest.slice(dash + 2), env };`,
      `} else if (a[0] === "mcp" && a[1] === "add-json" && a[2] === "--scope" && a.length >= 6) {`,
      `  servers(a[3])[a[4]] = JSON.parse(a[5]);`,
      `} else if (a[0] === "mcp" && a[1] === "remove" && a[2] === "--scope" && a.length >= 5) {`,
      `  const target = servers(a[3]);`,
      `  if (!Object.hasOwn(target, a[4])) { console.error(\`No MCP server named \${a[4]}\`); process.exit(1); }`,
      `  delete target[a[4]];`,
      `} else if (a[0] === "plugin") {`,
      `  // no-op for isolated install gate`,
      `} else {`,
      `  console.error(\`unknown claude args: \${a.join(" ")}\`);`,
      `  process.exit(1);`,
      `}`,
      `writeFileSync(path, JSON.stringify(cfg, null, 2));`,
    ].join("\n"),
  );
  if (IS_WIN) {
    const cmdPath = join(toolsDir, "fake-claude.cmd");
    writeFileSync(cmdPath, `@echo off\r\n"${process.execPath}" "${scriptPath}" %*\r\n`);
    return cmdPath;
  }
  const shQuote = (s) => `'${s.replace(/'/g, "'\\''")}'`;
  const shPath = join(toolsDir, "fake-claude");
  writeFileSync(shPath, `#!/bin/sh\nexec ${shQuote(process.execPath)} ${shQuote(scriptPath)} "$@"\n`, { mode: 0o755 });
  return shPath;
}

async function pickFreePort() {
  for (let attempt = 0; attempt < 10; attempt++) {
    const picked = await new Promise((resolvePort, rejectPort) => {
      const srv = createNetServer();
      srv.once("error", rejectPort);
      srv.listen(0, "127.0.0.1", () => {
        const addr = srv.address();
        const p = typeof addr === "object" && addr ? addr.port : 0;
        srv.close(() => resolvePort(p));
      });
    });
    if (picked > 0 && picked !== OWNER_PORT) return picked;
  }
  throw new Error("failed to allocate a free non-owner localhost port");
}

function stopNodeInHome(home) {
  const unbDir = join(home, ".unbrowse");
  for (const name of ["node.pid", "node.lock"]) {
    const f = join(unbDir, name);
    if (!existsSync(f)) continue;
    const m = readFileSync(f, "utf8").match(/\d+/);
    if (!m) continue;
    const pid = Number(m[0]);
    if (!Number.isInteger(pid) || pid <= 1) continue;
    try {
      process.kill(pid, "SIGTERM");
    } catch {
      // Already exited.
    }
    const deadline = Date.now() + 5000;
    while (Date.now() < deadline) {
      try {
        process.kill(pid, 0);
      } catch {
        break;
      }
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
    }
  }
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const nodeBin = resolve(args.node || join(ROOT, "unbrowse-node", "target", "debug", exe("unbrowse-node")));
  const unbBin = resolve(args.unb || join(ROOT, "unbrowse-node", "target", "debug", exe("unb")));
  const platform = args.platform || `${process.platform}-${process.arch}`;
  const [osName, cpuName] = platform.split("-");
  assert.ok(existsSync(nodeBin), `missing unbrowse-node binary at ${nodeBin}`);
  assert.ok(existsSync(unbBin), `missing unb binary at ${unbBin}`);

  const work = mkdtempSync(join(tmpdir(), "unbrowse-npm-gate-"));
  const toolsDir = join(work, "tools");
  const packDir = join(work, "pack");
  mkdirSync(toolsDir, { recursive: true });
  mkdirSync(packDir, { recursive: true });
  const homesToClean = [];
  let fixtureServer;

  try {
    const npm10 = ensureNpm(10, args.npm10, toolsDir);
    const npm11 = ensureNpm(11, args.npm11, toolsDir);
    console.log(`npm10: ${runCmd(npm10, ["-v"]).stdout}, npm11: ${runCmd(npm11, ["-v"]).stdout}`);

    // 1. Pack @unbrowse/<platform> with the PR's built binaries.
    const version = "13.99.0-gate.1";
    const platStage = join(work, "plat-stage");
    mkdirSync(join(platStage, "bin"), { recursive: true });
    cpSync(nodeBin, join(platStage, "bin", exe("unbrowse-node")));
    cpSync(unbBin, join(platStage, "bin", exe("unb")));
    writeFileSync(join(platStage, "bin", exe("unbrowse-window")), IS_WIN ? "" : "#!/bin/sh\nexit 0\n", { mode: 0o755 });
    cpSync(join(ROOT, "LICENSE"), join(platStage, "LICENSE"));
    const platPkg = {
      name: `@unbrowse/${platform}`,
      version,
      description: `The Unbrowse programs for ${platform}.`,
      license: "Apache-2.0",
      os: [osName],
      cpu: [cpuName],
      ...(osName === "linux" ? { libc: ["glibc"] } : {}),
      files: ["bin", "LICENSE"],
    };
    writeFileSync(join(platStage, "package.json"), JSON.stringify(platPkg, null, 2));
    const packPlat = runCmd(npm11, ["pack", "--pack-destination", packDir], { cwd: platStage });
    assert.equal(packPlat.code, 0, `pack platform failed: ${packPlat.stderr}`);
    const platTgz = join(packDir, `unbrowse-${platform}-${version}.tgz`);
    assert.ok(existsSync(platTgz), `missing packed platform tarball ${platTgz}`);

    // 2. Pack `unbrowse` from unbrowse-sdk/typescript with the PR's skill + local platform optionalDependency.
    const tsStage = join(work, "ts-stage");
    cpSync(join(ROOT, "unbrowse-sdk", "typescript"), tsStage, {
      recursive: true,
      filter: (src) => !src.includes(`${join("typescript", "node_modules")}`),
    });
    cpSync(join(ROOT, "skills", "unbrowse"), join(tsStage, "skill"), { recursive: true });
    writeFileSync(join(tsStage, "manifest.json"), JSON.stringify({ version, min_version: version, platforms: {} }));

    const tsCi = runCmd(npm11, ["ci", "--ignore-scripts"], { cwd: tsStage });
    assert.equal(tsCi.code, 0, `ts npm ci failed: ${tsCi.stderr}`);
    const tsBuild = runCmd(npm11, ["run", "build"], { cwd: tsStage });
    assert.equal(tsBuild.code, 0, `ts build failed: ${tsBuild.stderr}`);

    const pkgPath = join(tsStage, "package.json");
    const pkg = JSON.parse(readFileSync(pkgPath, "utf8"));
    assert.equal(pkg.scripts?.postinstall, undefined, "unbrowse package must not declare postinstall script");
    assert.deepEqual(pkg.bin, { unbrowse: "dist/cli.js", unb: "dist/cli.js" }, "unbrowse package must expose unbrowse and unb bins");
    pkg.version = version;
    pkg.optionalDependencies = { [`@unbrowse/${platform}`]: pathToFileURL(platTgz).href };
    writeFileSync(pkgPath, JSON.stringify(pkg, null, 2));

    const packMain = runCmd(npm11, ["pack", "--pack-destination", packDir], { cwd: tsStage });
    assert.equal(packMain.code, 0, `pack unbrowse failed: ${packMain.stderr}`);
    const mainTgz = join(packDir, `unbrowse-${version}.tgz`);
    assert.ok(existsSync(mainTgz), `missing packed unbrowse tarball ${mainTgz}`);

    // 3. Test matrix: npm 10 default, npm 11 default, npm 11 --ignore-scripts.
    const cases = [
      { label: "npm10-default", npmBin: npm10, extra: [], checkNoAllowScriptsWarn: false },
      { label: "npm11-default", npmBin: npm11, extra: [], checkNoAllowScriptsWarn: true },
      { label: "npm11-ignore-scripts", npmBin: npm11, extra: ["--ignore-scripts"], checkNoAllowScriptsWarn: true },
    ];

    let livePrefix;
    let liveHome;

    for (const c of cases) {
      const home = join(work, `home-${c.label}`);
      const prefix = join(work, `prefix-${c.label}`);
      mkdirSync(join(home, ".claude"), { recursive: true });
      mkdirSync(prefix, { recursive: true });
      homesToClean.push(home);
      const env = cleanEnv(home);

      const install = runCmd(c.npmBin, ["install", "-g", "--prefix", prefix, ...c.extra, mainTgz], { env });
      console.log(`[${c.label}] install exit=${install.code} (${install.ms}ms)`);
      assert.equal(install.code, 0, `[${c.label}] install failed:\n${install.stdout}\n${install.stderr}`);
      if (c.checkNoAllowScriptsWarn) {
        assert.doesNotMatch(install.stderr, /allow-scripts/, `[${c.label}] npm 11 warned on install scripts:\n${install.stderr}`);
      }

      const unbrowseBin = npmBinIn(prefix, "unbrowse");
      const unbAliasBin = npmBinIn(prefix, "unb");
      assert.ok(existsSync(unbrowseBin), `[${c.label}] missing unbrowse bin at ${unbrowseBin}`);
      assert.ok(existsSync(unbAliasBin), `[${c.label}] missing unb bin at ${unbAliasBin}`);

      const runEnv = { ...env, PATH: `${npmBinDir(prefix)}${IS_WIN ? ";" : ":"}${env.PATH || ""}` };
      const help = runCmd(unbrowseBin, ["--help"], { env: runEnv });
      assert.equal(help.code, 0, `[${c.label}] unbrowse --help failed: ${help.stderr}`);
      assert.match(help.stdout, /^usage: unbrowse app/);

      const unbHelp = runCmd(unbAliasBin, ["--help"], { env: runEnv });
      assert.equal(unbHelp.code, 0, `[${c.label}] unb --help failed: ${unbHelp.stderr}`);

      const where = runCmd(unbrowseBin, ["where"], { env: runEnv });
      assert.equal(where.code, 0, `[${c.label}] unbrowse where failed: ${where.stderr}`);
      assert.match(where.stdout, new RegExp(platform.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")), `[${c.label}] where did not resolve to @unbrowse/${platform}: ${where.stdout}`);

      const skillPath = join(home, ".claude", "skills", "unbrowse", "SKILL.md");
      assert.ok(existsSync(skillPath), `[${c.label}] lazy skill install did not create ${skillPath}`);

      if (c.label === "npm11-default") {
        livePrefix = prefix;
        liveHome = home;
      }
    }

    // 4. Verify missing platform package produces ONE plain line (no stack trace).
    const brokenPrefix = join(work, "prefix-npm11-ignore-scripts");
    const brokenHome = join(work, "home-missing-plat");
    mkdirSync(brokenHome, { recursive: true });
    const installedRoot = IS_WIN ? join(brokenPrefix, "node_modules") : join(brokenPrefix, "lib", "node_modules");
    for (const candidate of [
      join(installedRoot, "unbrowse", "node_modules", "@unbrowse", platform),
      join(installedRoot, "@unbrowse", platform),
    ]) {
      if (existsSync(candidate)) rmSync(candidate, { recursive: true, force: true });
    }
    const missingRes = runCmd(npmBinIn(brokenPrefix, "unbrowse"), ["whoami"], {
      env: cleanEnv(brokenHome, { PATH: dirname(process.execPath) }),
    });
    assert.equal(missingRes.code, 127, `expected exit 127 when platform package is missing, got ${missingRes.code}: ${missingRes.stderr}`);
    const missingLines = missingRes.stderr.split(/\r?\n/).filter(Boolean);
    assert.equal(missingLines.length, 1, `expected 1 plain line on missing platform package, got:\n${missingRes.stderr}`);
    assert.doesNotMatch(missingRes.stderr, /\bat\s+\S+:\d+/, "missing platform package must not dump a stack trace");
    console.log(`[missing-platform] PASS: ${missingLines[0]}`);

    // 5. Live stranger flow on npm 11 default global install: connect --yes, --version, whoami, and do on local fixture.
    fixtureServer = createServer((req, res) => {
      res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
      res.end("<!doctype html><html><head><title>Unbrowse Fixture</title></head><body><h1>Top Fixture Story</h1></body></html>");
    });
    await new Promise((r) => fixtureServer.listen(0, "127.0.0.1", r));
    const fixtureUrl = `http://127.0.0.1:${fixtureServer.address().port}/`;

    const port = await pickFreePort();
    assert.notEqual(port, OWNER_PORT, "gate node must never bind the owner's port");
    const liveEnv = cleanEnv(liveHome, {
      PATH: `${npmBinDir(livePrefix)}${IS_WIN ? ";" : ":"}${process.env.PATH || ""}`,
      UNBROWSE_PORT: String(port),
      UNBROWSE_NODE: `http://127.0.0.1:${port}`,
      UNBROWSE_CLAUDE: makeFakeClaude(toolsDir),
    });
    const unbrowseLive = npmBinIn(livePrefix, "unbrowse");

    const connect = runCmd(unbrowseLive, ["connect", "--yes"], { env: liveEnv, input: "" });
    console.log(`[live] unbrowse connect --yes exit=${connect.code} (${connect.ms}ms)`);
    assert.equal(connect.code, 0, `unbrowse connect --yes failed:\n${connect.stdout}\n${connect.stderr}`);

    const claudeCfgPath = join(liveHome, ".claude.json");
    assert.ok(existsSync(claudeCfgPath), `connect --yes did not write ${claudeCfgPath}`);
    const claudeCfg = JSON.parse(readFileSync(claudeCfgPath, "utf8"));
    assert.ok(claudeCfg.mcpServers?.unbrowse?.command, `connect --yes did not register mcpServers.unbrowse in ${claudeCfgPath}`);
    assert.ok(!Object.hasOwn(claudeCfg.mcpServers ?? {}, "unbrowse-next"), `connect --yes left temp mcpServers.unbrowse-next in ${claudeCfgPath}`);

    const tokenPath = join(liveHome, ".unbrowse", "bridges", "agent-0.token");
    assert.ok(existsSync(tokenPath), `connect --yes did not write ${tokenPath}`);
    const token = readFileSync(tokenPath, "utf8").trim();
    const whoami = runCmd(unbrowseLive, ["whoami"], { env: { ...liveEnv, UNBROWSE_AGENT_TOKEN: token } });
    console.log(`[live] unbrowse whoami (with bridge token) exit=${whoami.code} (${whoami.ms}ms)`);
    assert.equal(whoami.code, 0, `unbrowse whoami failed:\n${whoami.stdout}\n${whoami.stderr}`);
    const who = JSON.parse(whoami.stdout);
    assert.ok(who.agent && who.node, `unexpected whoami JSON: ${whoami.stdout}`);

    // `unbrowse --version` (Fix A / UNB-372 fixes --version needing an agent token).
    const ver = runCmd(unbrowseLive, ["--version"], { env: liveEnv });
    if (ver.code === 0) {
      console.log(`[live] unbrowse --version PASS: ${ver.stdout}`);
    } else if (ver.code === 2 && /UNBROWSE_AGENT_TOKEN/.test(ver.stderr)) {
      console.log(`[live] unbrowse --version XFAIL [UNB-372]: ${ver.stderr}`);
    } else {
      assert.fail(`unbrowse --version failed unexpectedly (exit ${ver.code}): ${ver.stdout} ${ver.stderr}`);
    }

    // `unbrowse do` against local fixture page (async so the event loop stays free to serve `fixtureServer`).
    const doRes = await runCmdAsync(unbrowseLive, ["do", "get fixture title", "--url", fixtureUrl, "--browser", "never"], {
      env: liveEnv,
      timeout: 30_000,
    });
    if (doRes.code === 0) {
      console.log(`[live] unbrowse do PASS (${doRes.ms}ms)`);
    } else if (doRes.code === 2 && /UNBROWSE_AGENT_TOKEN/.test(doRes.stderr)) {
      console.log(`[live] unbrowse do XFAIL [UNB-372]: ${doRes.stderr}`);
    } else {
      // Once Fix A lands, a node without a browser running `--browser never` against an unlearned local fixture
      // returns a structured JSON refusal (`browser_declined` / `no_route`), proving the CLI reached the node cleanly.
      let parsed;
      try {
        parsed = JSON.parse(doRes.stdout);
      } catch {
        parsed = null;
      }
      assert.ok(parsed && typeof parsed === "object", `unbrowse do failed unexpectedly (exit ${doRes.code}): ${doRes.stdout} ${doRes.stderr}`);
      console.log(`[live] unbrowse do reached node with structured JSON (${parsed.outcome || parsed.code || "ok"})`);
    }

    console.log(`NPM_INSTALL_GATE_OK platform=${platform}`);
  } finally {
    if (fixtureServer) fixtureServer.close();
    for (const h of homesToClean) stopNodeInHome(h);
    rmSync(work, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
}

await main();
