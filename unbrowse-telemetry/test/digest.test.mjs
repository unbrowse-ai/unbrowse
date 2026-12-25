import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { ask } from "../door.mjs";
import { compareSemver, digest, fetchReports, main, MIN_CALLS, releasesToCompare, runDigest } from "../digest.mjs";

const EMPTY = { period: [], cohorts: [], friction: [], unmet: [], releases: [], release_errors: [], reports: { open: [], everFiled: false } };
const release = (version, first_hour, over = {}) => ({ version, first_hour, who: "real", calls: 100, ok_calls: 80, ...over });

function githubFake(issues) {
  // Simulates GitHub's /issues endpoint: filters by state, sorts by updated desc, paginates with Link headers.
  const sorted = [...issues].sort((a, b) => b.updated - a.updated);
  const calls = [];
  const fetchImpl = async (rawUrl) => {
    const u = new URL(rawUrl);
    calls.push(u.search);
    const state = u.searchParams.get("state") || "open";
    const perPage = Number(u.searchParams.get("per_page") || 30);
    const page = Number(u.searchParams.get("page") || 1);
    const matching = state === "all" ? sorted : sorted.filter((i) => i.state === state);
    const start = (page - 1) * perPage;
    const slice = matching.slice(start, start + perPage);
    const headers = new Headers();
    if (start + perPage < matching.length) {
      const next = new URL(u.href);
      next.searchParams.set("page", String(page + 1));
      headers.set("link", `<${next.href}>; rel="next", <${u.href}>; rel="last"`);
    }
    return new Response(JSON.stringify(slice), { status: 200, headers });
  };
  return { fetchImpl, calls };
}

test("what broke keeps the worker's order, and a problem that has stopped is not one to fix", () => {
  const row = (error_class, over) => ({ tool: "unbrowse_do", error_class, stuck: 0, installs: 1, calls: 1, installs_before: 0, ...over });
  const page = digest({ ...EMPTY, friction: [row("site", { stuck: 4 }), row("internal"), row("conflict", { calls: 0, installs: 0, installs_before: 3 })] });
  assert.ok(page.indexOf("`site`") > 0 && page.indexOf("`site`") < page.indexOf("`internal`"));
  assert.ok(!page.includes("conflict"));
});

test("a release is judged against the one before it, on real use only and as a share of calls", () => {
  const releases = [release("1.0.0", 1), release("1.1.0", 2, { calls: 200, ok_calls: 180 }), release("1.2.0", 3, { calls: MIN_CALLS - 1 }), release("9.9.9", 4, { who: "ours" })];
  assert.deepEqual(releasesToCompare(releases).map((r) => r.version), ["1.1.0", "1.0.0"]);
  const e = (version, calls, who = "real") => ({ version, who, error_class: "site", calls });
  const page = digest({ ...EMPTY, releases, release_errors: [e("1.0.0", 20), e("1.1.0", 20), e("1.1.0", 99, "ours")] });
  assert.ok(page.includes("| `site` | 20.0% | 10.0% |"), page);
});

test("an older release first seen later never outranks a newer semantic version", () => {
  const releases = [
    release("1.9.0", 500, { calls: 100, ok_calls: 95 }),
    release("1.10.0", 100, { calls: 100, ok_calls: 70 }),
    release("1.10.0-rc.10", 600, { calls: 100, ok_calls: 85 }),
    release("1.10.0-rc.2", 700, { calls: 100, ok_calls: 90 }),
    release("2.0.0", 50, { calls: MIN_CALLS - 1 }),
    release("9.0.0", 900, { who: "ours" }),
  ];
  assert.deepEqual(releasesToCompare(releases).map((r) => r.version), ["1.10.0", "1.10.0-rc.10"]);
  assert.ok(compareSemver("1.10.0", "1.9.0") > 0);
  assert.ok(compareSemver("1.10.0", "1.10.0-rc.10") > 0);
  assert.ok(compareSemver("1.10.0-rc.10", "1.10.0-rc.2") > 0);

  const olderLater = [
    release("1.0.0", 900, { calls: 100, ok_calls: 90 }),
    release("1.1.0", 100, { calls: 100, ok_calls: 60 }),
  ];
  const errors = [
    { version: "1.0.0", who: "real", error_class: "site", calls: 10 },
    { version: "1.1.0", who: "real", error_class: "site", calls: 40 },
  ];
  const page = digest({ ...EMPTY, releases: olderLater, release_errors: errors });
  assert.ok(page.includes("| Share of calls | 1.0.0 | 1.1.0 (newest) |"), page);
  assert.ok(page.includes("| `site` | 10.0% | 40.0% |"), page);
});

test("week-4 return waits until week 4 is over", () => {
  const c = (weeks_old, week_4) => ({ who: "real", week: `w${weeks_old}`, weeks_old, called: 10, week_4 });
  const page = digest({ ...EMPTY, cohorts: [c(4, 0), c(5, 3), c(6, 9)] });
  assert.ok(page.includes("3 of 10") && page.includes("w5"), page);
});

test("no report ever filed is a warning, not good news; a question that failed is never read as no problems", () => {
  assert.match(digest(EMPTY), /None was ever filed/);
  const page = digest({ ...EMPTY, friction: null, reports: null });
  assert.equal(page.match(/Could not be read/g).length, 2);
  assert.ok(!page.includes("Nothing broke") && !page.includes("None was ever filed"));
});

test("an older open agent report hidden behind 100 newer closed reports is still found", async () => {
  const closed = Array.from({ length: 105 }, (_, i) => ({
    number: i + 2,
    state: "closed",
    title: `closed report ${i + 2}`,
    updated: 1000 + i,
  }));
  const olderOpen = { number: 1, state: "open", title: "still broken", updated: 1 };
  const { fetchImpl, calls } = githubFake([...closed, olderOpen]);
  const reports = await fetchReports({ fetch: fetchImpl });
  assert.equal(reports.everFiled, true);
  assert.deepEqual(reports.open.map((i) => i.number), [1]);
  assert.equal(calls.length, 1);
  const page = digest({ ...EMPTY, reports });
  assert.ok(page.includes("1 open."), page);
  assert.ok(page.includes("[#1]") && page.includes("`still broken`"), page);
  assert.ok(!page.includes("None was ever filed"), page);
});

test("open agent reports paginate for an accurate count, and 0 open checks all-state before warning", async () => {
  const manyOpen = Array.from({ length: 125 }, (_, i) => ({
    number: i + 1,
    state: "open",
    title: `open bug ${i + 1}`,
    updated: i + 1,
  }));
  const paginated = githubFake(manyOpen);
  const res = await fetchReports({ fetch: paginated.fetchImpl });
  assert.equal(res.open.length, 125);
  assert.equal(paginated.calls.length, 2);
  const pageMany = digest({ ...EMPTY, reports: res });
  assert.ok(pageMany.includes("125 open."), pageMany);
  assert.ok(pageMany.includes("[#125]") && !pageMany.includes("[#1]"), pageMany);

  const onlyClosed = githubFake([{ number: 9, state: "closed", title: "fixed", updated: 10 }]);
  const resClosed = await fetchReports({ fetch: onlyClosed.fetchImpl });
  assert.deepEqual(resClosed, { open: [], everFiled: true });
  assert.equal(onlyClosed.calls.length, 2);
  const pageClosed = digest({ ...EMPTY, reports: resClosed });
  assert.ok(pageClosed.includes("0 open."), pageClosed);
  assert.ok(!pageClosed.includes("None was ever filed"), pageClosed);

  const noneEver = githubFake([]);
  const resNone = await fetchReports({ fetch: noneEver.fetchImpl });
  assert.deepEqual(resNone, { open: [], everFiled: false });
  assert.match(digest({ ...EMPTY, reports: resNone }), /None was ever filed/);

  const failingCheck = async (rawUrl) => {
    const state = new URL(rawUrl).searchParams.get("state");
    if (state === "open") return new Response("[]", { status: 200 });
    return new Response("down", { status: 503 });
  };
  await assert.rejects(fetchReports({ fetch: failingCheck }), /503/);
  const { page: pageFail, failed: failedCheck } = await runDigest({
    ask: async () => ({ status: 200, ok: true, body: { rows: [] } }),
    fetch: failingCheck,
  });
  assert.ok(pageFail.includes("## Agents' reports\n\nCould not be read."), pageFail);
  assert.ok(!pageFail.includes("None was ever filed"), pageFail);
  assert.deepEqual(failedCheck, ["GitHub issues: 503"]);
});

test("malformed successful worker responses and rejected requests degrade per section without suppressing healthy ones", async () => {
  const healthyPeriod = [{ who: "real", period: "current", active: 5, calling: 4, calls: 20, ok_calls: 18 }];
  const healthyUnmet = [{ intent: "find flights", installs: 2, unanswered: 1, calls: 3 }];
  const askFake = async (name) => {
    if (name === "period?days=7") return { status: 200, ok: true, body: { rows: healthyPeriod } };
    if (name === "cohorts") return { status: 200, ok: true, body: {} }; // e.g. invalid JSON parsed to {} by ask()
    if (name === "friction") throw new Error("socket hang up");
    if (name === "unmet") return { status: 200, ok: true, body: { rows: healthyUnmet } };
    if (name === "releases") return { status: 200, ok: true, body: { rows: "not-an-array" } };
    if (name === "release_errors") return { status: 200, ok: true, body: { rows: [] } };
    throw new Error(`unexpected question: ${name}`);
  };
  const gh = githubFake([{ number: 42, state: "open", title: "real bug", updated: 50 }]);

  let out = "";
  let err = "";
  const code = await main({
    ask: askFake,
    fetch: gh.fetchImpl,
    stdout: { write: (s) => { out += s; } },
    stderr: { write: (s) => { err += s; } },
  });
  assert.equal(code, 1);
  assert.ok(out.includes("| Last 7 days | 5 | 4 | 20 | 90.0% |"), out);
  assert.ok(out.includes("`find flights`"), out);
  assert.ok(out.includes("1 open.") && out.includes("[#42]"), out);
  assert.ok(out.includes("## Fix first\n\nCould not be read."), out);
  assert.ok(out.includes("## Did the last release help\n\nCould not be read."), out);
  assert.match(err, /cohorts: invalid response/);
  assert.match(err, /friction: socket hang up/);
  assert.match(err, /releases: invalid response/);
});

test("door.ask with HTTP 200 invalid JSON and missing rows renders remaining sections and reports failure", async () => {
  const server = createServer((req, res) => {
    const path = new URL(req.url, "http://127.0.0.1").pathname;
    if (path === "/v1/stats/friction") {
      res.writeHead(200, { "content-type": "application/json" });
      res.end("{not json");
      return;
    }
    if (path === "/v1/stats/unmet") {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ ok: true }));
      return;
    }
    if (path === "/v1/stats/cohorts") {
      req.socket.destroy();
      return;
    }
    const rows = path === "/v1/stats/period"
      ? [{ who: "real", period: "current", active: 3, calling: 2, calls: 10, ok_calls: 9 }]
      : [];
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify({ rows }));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  const prevUrl = process.env.TELEMETRY_URL;
  const prevToken = process.env.ADMIN_TOKEN;
  process.env.TELEMETRY_URL = `http://127.0.0.1:${port}`;
  process.env.ADMIN_TOKEN = "test-token";
  try {
    const gh = githubFake([]);
    const { page, failed } = await runDigest({ ask, fetch: gh.fetchImpl });
    assert.ok(page.includes("| Last 7 days | 3 | 2 | 10 | 90.0% |"), page);
    assert.ok(page.includes("## Fix first\n\nCould not be read."), page);
    assert.ok(page.includes("## Asked for and not answered\n\nCould not be read."), page);
    assert.ok(page.includes("Not enough use yet"), page);
    assert.ok(failed.some((f) => f === "friction: invalid response"), failed.join(", "));
    assert.ok(failed.some((f) => f === "unmet: invalid response"), failed.join(", "));
    assert.ok(failed.some((f) => f.startsWith("cohorts: ")), failed.join(", "));
  } finally {
    if (prevUrl === undefined) delete process.env.TELEMETRY_URL;
    else process.env.TELEMETRY_URL = prevUrl;
    if (prevToken === undefined) delete process.env.ADMIN_TOKEN;
    else process.env.ADMIN_TOKEN = prevToken;
    await new Promise((resolve) => server.close(resolve));
  }
});

test("strangers' words stay one inert line of code", () => {
  const nasty = "a`b | c\n## Heading\u202e @someone";
  const page = digest({ ...EMPTY, unmet: [{ intent: nasty, installs: 1, unanswered: 1, calls: 1 }], reports: [{ number: 7, state: "open", title: nasty }] });
  assert.equal(page.split("`a'b ' c ## Heading @someone`").length, 3, page);
});

test("malformed rows in a worker response mark only that section unreadable and exit 1 while printing healthy sections", async () => {
  const healthyPeriod = [{ who: "real", period: "current", active: 8, calling: 6, calls: 40, ok_calls: 36 }];
  const healthyUnmet = [{ intent: "check train times", installs: 3, unanswered: 2, calls: 5 }];
  const askFake = async (name) => {
    if (name === "period?days=7") return { status: 200, ok: true, body: { rows: healthyPeriod } };
    if (name === "cohorts") return { status: 200, ok: true, body: { rows: [{ who: "real", week: "w5", weeks_old: 5 }] } }; // missing called/week_4 (would be NaN%)
    if (name === "friction") return { status: 200, ok: true, body: { rows: [null] } };
    if (name === "unmet") return { status: 200, ok: true, body: { rows: healthyUnmet } };
    if (name === "releases") return { status: 200, ok: true, body: { rows: [{ version: "1.0.0", who: "real" }] } }; // missing calls/ok_calls
    if (name === "release_errors") return { status: 200, ok: true, body: { rows: [] } };
    throw new Error(`unexpected question: ${name}`);
  };
  const gh = githubFake([{ number: 12, state: "open", title: "still failing", updated: 50 }]);

  let out = "";
  let err = "";
  const code = await main({
    ask: askFake,
    fetch: gh.fetchImpl,
    stdout: { write: (s) => { out += s; } },
    stderr: { write: (s) => { err += s; } },
  });
  assert.equal(code, 1);
  assert.ok(out.includes("| Last 7 days | 8 | 6 | 40 | 90.0% |"), out);
  assert.ok(out.includes("`check train times`"), out);
  assert.ok(out.includes("1 open.") && out.includes("[#12]"), out);
  assert.ok(out.includes("## Fix first\n\nCould not be read."), out);
  assert.ok(out.includes("## Did the last release help\n\nCould not be read."), out);
  assert.ok(!out.includes("NaN%"), out);
  assert.ok(!out.includes("Nothing broke"), out);
  assert.ok(!out.includes("Not enough use yet"), out);
  assert.match(err, /cohorts: invalid response/);
  assert.match(err, /friction: invalid response/);
  assert.match(err, /releases: invalid response/);

  // Direct digest() calls with missing required fields or null rows also degrade per section without NaN% or throwing.
  const direct = digest({
    ...EMPTY,
    period: [{ who: "real", period: "current", active: 5, calling: 4, calls: 20 }], // missing ok_calls
    friction: [{ tool: "unbrowse_do", error_class: "site" }], // missing calls/stuck/installs/installs_before
    unmet: healthyUnmet,
    releases: [null],
  });
  assert.ok(direct.includes("## How it is going\n\nCould not be read."), direct);
  assert.ok(direct.includes("## Fix first\n\nCould not be read."), direct);
  assert.ok(direct.includes("`check train times`"), direct);
  assert.ok(direct.includes("## Did the last release help\n\nCould not be read."), direct);
  assert.ok(!direct.includes("NaN%"), direct);
  assert.ok(!direct.includes("Nothing broke"), direct);
});

test("unparsed release versions with newlines or Markdown syntax are quoted and cannot alter the release table", () => {
  const nasty = "bad | [click](https://evil.test)\n## Injected\u202e `x`";
  const releases = [
    release("1.2.0", 200, { calls: 100, ok_calls: 90 }),
    release(nasty, 100, { calls: 100, ok_calls: 80 }),
  ];
  const errors = [
    { version: nasty, who: "real", error_class: "site", calls: 20 },
    { version: "1.2.0", who: "real", error_class: "site", calls: 10 },
  ];
  const page = digest({ ...EMPTY, releases, release_errors: errors });
  const expected = "`bad ' [click](https://evil.test) ## Injected 'x'`";
  assert.ok(page.includes(`| Share of calls | ${expected} | 1.2.0 (newest) |`), page);
  assert.ok(!page.includes("\n## Injected"), page);

  const bothMalformed = digest({
    ...EMPTY,
    releases: [
      release("old | [a](https://a.test)\n## One", 100, { calls: 100, ok_calls: 75 }),
      release("new | [b](https://b.test)\n## Two", 200, { calls: 100, ok_calls: 85 }),
    ],
  });
  assert.ok(bothMalformed.includes("| Share of calls | `old ' [a](https://a.test) ## One` | `new ' [b](https://b.test) ## Two` (newest) |"), bothMalformed);
  assert.ok(!bothMalformed.includes("\n## One") && !bothMalformed.includes("\n## Two"), bothMalformed);
});

// PR #39 review: parseSemver must validate full SemVer 2.0.0 grammar so malformed versions cannot displace genuine releases.
test("malformed SemVer strings cannot displace genuine releases, while valid edge cases and unparsed fallback still work", () => {
  const malformed = [
    "099.0.0",
    "1.010.0",
    "1.9.09",
    "00.0.0",
    "2.0.0-01",
    "2.0.0-00",
    "2.0.0-rc.01",
    "2.0.0-",
    "2.0.0-.1",
    "2.0.0-rc.",
    "2.0.0-rc..1",
    "2.0.0-+build",
    "2.0.0+",
    "2.0.0+.1",
    "2.0.0+1.",
    "2.0.0+1..2",
    "2.0.0-rc.1+",
    "2.0.0+a+b",
    "v9.0.0",
    "2.0",
    "2.0.0.1",
  ];
  for (const bad of malformed) {
    assert.equal(compareSemver(bad, "1.9.0"), -1, `${bad} must sort behind valid semver`);
    assert.equal(compareSemver("1.9.0", bad), 1, `valid semver must sort ahead of ${bad}`);
    assert.equal(compareSemver(bad, "099.0.0"), 0, `${bad} and 099.0.0 are both unparsed`);
  }

  // Valid SemVer 2.0.0 edge cases: zero components, alphanumeric prerelease with leading zero, build metadata with leading zero.
  assert.equal(compareSemver("0.0.0", "099.0.0"), 1);
  assert.equal(compareSemver("1.0.0-0", "1.0.0-1"), -1);
  assert.equal(compareSemver("1.0.0-01a", "1.0.0-1"), 1);
  assert.equal(compareSemver("1.0.0-0-1", "1.0.0-0"), 1);
  assert.equal(compareSemver("1.10.0+001", "1.10.0"), 0);
  assert.equal(compareSemver("1.10.0+exp.sha.001", "1.9.0"), 1);
  assert.equal(compareSemver("1.10.0-rc.1+001", "099.0.0"), 1);

  // Eligible malformed releases with newer first_hour must not displace two genuine releases.
  const releases = [
    release("1.9.0", 100, { calls: 100, ok_calls: 80 }),
    release("1.10.0", 200, { calls: 100, ok_calls: 90 }),
    release("099.0.0", 900, { calls: 100, ok_calls: 50 }),
    release("2.0.0-01", 850, { calls: 100, ok_calls: 50 }),
    release("2.0.0-rc..1", 800, { calls: 100, ok_calls: 50 }),
    release("2.0.0+", 750, { calls: 100, ok_calls: 50 }),
    release("2.0.0+1..2", 700, { calls: 100, ok_calls: 50 }),
  ];
  assert.deepEqual(releasesToCompare(releases).map((r) => r.version), ["1.10.0", "1.9.0"]);
  const page = digest({
    ...EMPTY,
    releases,
    release_errors: [
      { version: "1.9.0", who: "real", error_class: "site", calls: 20 },
      { version: "1.10.0", who: "real", error_class: "site", calls: 10 },
      { version: "099.0.0", who: "real", error_class: "internal", calls: 50 },
    ],
  });
  assert.ok(page.includes("| Share of calls | 1.9.0 | 1.10.0 (newest) |"), page);
  assert.ok(page.includes("| `site` | 20.0% | 10.0% |"), page);
  assert.ok(!page.includes("099.0.0"), page);

  // Fallback: one valid release beats malformed releases; malformed ones tie-break by first_hour and render quoted.
  const oneValid = [
    release("1.10.0", 100, { calls: 100, ok_calls: 90 }),
    release("099.0.0", 500, { calls: 100, ok_calls: 80 }),
    release("2.0.0-01", 300, { calls: 100, ok_calls: 70 }),
  ];
  assert.deepEqual(releasesToCompare(oneValid).map((r) => r.version), ["1.10.0", "099.0.0"]);
  const oneValidPage = digest({ ...EMPTY, releases: oneValid });
  assert.ok(oneValidPage.includes("| Share of calls | `099.0.0` | 1.10.0 (newest) |"), oneValidPage);

  // Fallback: when no valid SemVer releases exist, unparsed releases still order by first_hour and render quoted.
  const allUnparsed = [
    release("099.0.0", 100, { calls: 100, ok_calls: 75 }),
    release("2.0.0-01", 200, { calls: 100, ok_calls: 85 }),
  ];
  assert.deepEqual(releasesToCompare(allUnparsed).map((r) => r.version), ["2.0.0-01", "099.0.0"]);
  const allUnparsedPage = digest({ ...EMPTY, releases: allUnparsed });
  assert.ok(allUnparsedPage.includes("| Share of calls | `099.0.0` | `2.0.0-01` (newest) |"), allUnparsedPage);
});

// PR #39 review: malformed admin tokens must never leak via fetch header validation errors or CLI stderr.
test("malformed admin tokens are rejected without leaking credentials in ask(), digest stderr, or stats CLI stderr", async () => {
  const sentinelA = "sentinel-alpha-token";
  const sentinelB = "sentinel-beta-token";
  const multiline = `${sentinelA}\n${sentinelB}`;
  const assertNoSentinel = (text, label) => {
    assert.ok(!text.includes(sentinelA), `${label} leaked sentinelA: ${text}`);
    assert.ok(!text.includes(sentinelB), `${label} leaked sentinelB: ${text}`);
  };

  const prevUrl = process.env.TELEMETRY_URL;
  const prevToken = process.env.ADMIN_TOKEN;
  process.env.TELEMETRY_URL = "http://127.0.0.1:1";
  try {
    // Direct ask() calls with multiline and other invalid HTTP header values in ADMIN_TOKEN.
    for (const bad of [
      multiline,
      `${sentinelA}\r${sentinelB}`,
      `${sentinelA}\x01${sentinelB}`,
      `${sentinelA}\x7f${sentinelB}`,
      `${sentinelA} ${sentinelB}`,
      `${sentinelA}\t${sentinelB}`,
      `${sentinelA}\u0100${sentinelB}`,
      "   ",
    ]) {
      process.env.ADMIN_TOKEN = bad;
      let fetchCalled = false;
      let thrown = null;
      try {
        await ask("installs", { fetch: async () => { fetchCalled = true; return new Response("{}"); } });
      } catch (e) {
        thrown = e;
      }
      assert.equal(fetchCalled, false, `fetch should not be called for invalid token ${JSON.stringify(bad)}`);
      assert.ok(thrown instanceof Error, `expected ask() to reject for ${JSON.stringify(bad)}`);
      assertNoSentinel(thrown.message, `ask() message for ${JSON.stringify(bad)}`);
      assertNoSentinel(String(thrown.stack || ""), `ask() stack for ${JSON.stringify(bad)}`);
      if (thrown.cause) assertNoSentinel(String(thrown.cause), `ask() cause for ${JSON.stringify(bad)}`);
    }

    // digest.mjs main() stderr must not leak the multiline sentinel across telemetry questions.
    process.env.ADMIN_TOKEN = multiline;
    const gh = githubFake([]);
    let out = "";
    let err = "";
    const code = await main({
      ask,
      fetch: gh.fetchImpl,
      stdout: { write: (s) => { out += s; } },
      stderr: { write: (s) => { err += s; } },
    });
    assert.equal(code, 1);
    assert.ok(err.length > 0, "expected digest stderr to report failure");
    assertNoSentinel(out, "digest stdout");
    assertNoSentinel(err, "digest stderr");

    // stats.mjs CLI stderr must not leak the multiline sentinel.
    const statsPath = fileURLToPath(new URL("../stats.mjs", import.meta.url));
    const cli = spawnSync(process.execPath, [statsPath, "installs"], {
      env: { ...process.env, TELEMETRY_URL: "http://127.0.0.1:1", ADMIN_TOKEN: multiline },
      encoding: "utf8",
    });
    assert.equal(cli.status, 2);
    assert.ok(cli.stderr.length > 0, "expected stats CLI stderr to report failure");
    assertNoSentinel(cli.stdout, "stats CLI stdout");
    assertNoSentinel(cli.stderr, "stats CLI stderr");

    // Multiline and NUL-containing tokens stored in the config file must also fail without leaking.
    const fakeHome = mkdtempSync(join(tmpdir(), "unbrowse-door-test-"));
    try {
      const cfgDir = join(fakeHome, ".config", "unbrowse");
      mkdirSync(cfgDir, { recursive: true });
      const fileEnv = { ...process.env, HOME: fakeHome, USERPROFILE: fakeHome, TELEMETRY_URL: "http://127.0.0.1:1" };
      delete fileEnv.ADMIN_TOKEN;
      for (const [label, content] of [["multiline", `${multiline}\n`], ["nul", `${sentinelA}\0${sentinelB}\n`]]) {
        writeFileSync(join(cfgDir, "telemetry-admin-token-staging"), content, "utf8");
        const fileCli = spawnSync(process.execPath, [statsPath, "installs"], {
          env: fileEnv,
          encoding: "utf8",
        });
        assert.equal(fileCli.status, 2, `expected exit 2 for ${label} token file`);
        assert.ok(fileCli.stderr.length > 0, `expected stats CLI stderr for ${label} token file`);
        assertNoSentinel(fileCli.stdout, `stats CLI stdout (${label} file)`);
        assertNoSentinel(fileCli.stderr, `stats CLI stderr (${label} file)`);
      }

      // Empty/whitespace-only token file reports missing token cleanly.
      writeFileSync(join(cfgDir, "telemetry-admin-token-staging"), "  \n", "utf8");
      const emptyCli = spawnSync(process.execPath, [statsPath, "installs"], {
        env: fileEnv,
        encoding: "utf8",
      });
      assert.equal(emptyCli.status, 2);
      assert.match(emptyCli.stderr, /no token:/);
    } finally {
      rmSync(fakeHome, { recursive: true, force: true });
    }

    // Defense-in-depth: if fetch itself throws an error echoing the Authorization header or token, ask() scrubs it.
    const validSentinel = "sentinel-valid-secret-value";
    process.env.ADMIN_TOKEN = validSentinel;
    let scrubbed = null;
    try {
      await ask("installs", {
        fetch: async (_url, init) => {
          throw new TypeError(`Headers.append: "${init.headers.authorization}" is an invalid header value.`, {
            cause: new Error(`leaked ${validSentinel}`),
          });
        },
      });
    } catch (e) {
      scrubbed = e;
    }
    assert.ok(scrubbed instanceof Error);
    assert.ok(!scrubbed.message.includes(validSentinel), `sanitized error leaked token: ${scrubbed.message}`);
    assert.ok(!String(scrubbed.cause || "").includes(validSentinel), `sanitized cause leaked token: ${scrubbed.cause}`);
  } finally {
    if (prevUrl === undefined) delete process.env.TELEMETRY_URL;
    else process.env.TELEMETRY_URL = prevUrl;
    if (prevToken === undefined) delete process.env.ADMIN_TOKEN;
    else process.env.ADMIN_TOKEN = prevToken;
  }
});
