#!/usr/bin/env node
// The week's feedback on one page, to choose what to fix from: what stopped people, what they asked for and did not
// get, whether the last release helped, and what agents reported. Only reads (README, "The weekly digest").
//
//   node digest.mjs            Markdown on stdout (door.mjs says which worker and token)

import { fileURLToPath } from "node:url";

import { ask } from "./door.mjs";

const REPORTS_URL = "https://api.github.com/repos/unbrowse-ai/unbrowse/issues";
const TOP = 10;
const MAX_REPORT_PAGES = 50;
/** Fewer calls than this say nothing about a release. */
export const MIN_CALLS = 50;

const QUESTIONS = {
  period: "period?days=7",
  cohorts: "cohorts",
  friction: "friction",
  unmet: "unmet",
  releases: "releases",
  release_errors: "release_errors",
};

/** A stranger's words as one inert line of Markdown code. */
const quote = (s) => `\`${String(s).replace(/[\p{C}\p{Z}\s]+/gu, " ").replace(/[`|]/g, "'").trim().slice(0, 140)}\``;
const isRow = (r) => r !== null && typeof r === "object" && !Array.isArray(r);
const isText = (v) => typeof v === "string" && v.length > 0;
const isNum = (v) => typeof v === "number" && Number.isFinite(v);
const isCount = (v) => isNum(v) && v >= 0;

const ROW_CHECKS = {
  period: (r) => isRow(r) && isText(r.who) && isText(r.period) && isCount(r.active) && isCount(r.calling) && isCount(r.calls) && isCount(r.ok_calls),
  cohorts: (r) => isRow(r) && isText(r.who) && isText(r.week) && isNum(r.weeks_old) && isCount(r.called) && isCount(r.week_4),
  friction: (r) => isRow(r) && (r.tool == null || isText(r.tool)) && isText(r.error_class) && isCount(r.stuck) && isCount(r.installs) && isCount(r.calls) && isCount(r.installs_before),
  unmet: (r) => isRow(r) && isText(r.intent) && isCount(r.unanswered) && isCount(r.installs) && isCount(r.calls),
  releases: (r) => isRow(r) && isText(r.version) && isText(r.who) && (r.first_hour == null || isNum(r.first_hour)) && isCount(r.calls) && isCount(r.ok_calls),
  release_errors: (r) => isRow(r) && isText(r.version) && isText(r.who) && isText(r.error_class) && isCount(r.calls),
};

const validRows = (key, rows) => Array.isArray(rows) && rows.every(ROW_CHECKS[key]);
const formatVersion = (v) => (parseSemver(v) ? v : quote(v));
const safeToken = (s) => (/^[0-9A-Za-z._+-]+$/.test(s) ? s : quote(s));
const percent = (n, of) => (isNum(n) && isNum(of) && of > 0 ? `${((100 * n) / of).toFixed(1)}%` : "n/a");
const table = (head, rows) => [head, head.map(() => "---"), ...rows].map((r) => `| ${r.join(" | ")} |`).join("\n");

const SEMVER_RE = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/;

function parseSemver(version) {
  if (typeof version !== "string") return null;
  const m = SEMVER_RE.exec(version);
  if (!m) return null;
  return {
    core: [BigInt(m[1]), BigInt(m[2]), BigInt(m[3])],
    pre: m[4] ? m[4].split(".") : null,
  };
}

/** SemVer 2.0.0 precedence: < 0 if a < b, > 0 if a > b, 0 if equal. Valid semver sorts ahead of unparsed strings. */
export function compareSemver(a, b) {
  const pa = parseSemver(a);
  const pb = parseSemver(b);
  if (!pa || !pb) return pa ? 1 : pb ? -1 : 0;
  for (let i = 0; i < 3; i++) {
    if (pa.core[i] !== pb.core[i]) return pa.core[i] < pb.core[i] ? -1 : 1;
  }
  if (!pa.pre && !pb.pre) return 0;
  if (!pa.pre) return 1;
  if (!pb.pre) return -1;
  const n = Math.max(pa.pre.length, pb.pre.length);
  for (let i = 0; i < n; i++) {
    if (i >= pa.pre.length) return -1;
    if (i >= pb.pre.length) return 1;
    const x = pa.pre[i];
    const y = pb.pre[i];
    if (x === y) continue;
    const xn = /^\d+$/.test(x);
    const yn = /^\d+$/.test(y);
    if (xn && yn) {
      const bx = BigInt(x);
      const by = BigInt(y);
      if (bx !== by) return bx < by ? -1 : 1;
      continue;
    }
    if (xn !== yn) return xn ? -1 : 1;
    return x < y ? -1 : 1;
  }
  return 0;
}

/** The two newest releases people really used, newest first (by semantic version). */
export function releasesToCompare(releases) {
  if (!Array.isArray(releases)) return [];
  return releases
    .filter((r) => isRow(r) && r.who === "real" && isCount(r.calls) && r.calls >= MIN_CALLS)
    .sort((a, b) => compareSemver(b.version, a.version) || (b.first_hour ?? 0) - (a.first_hour ?? 0))
    .slice(0, 2);
}

function issuesUrl(base, params) {
  const u = new URL(base);
  for (const [k, v] of Object.entries(params)) u.searchParams.set(k, String(v));
  return u.href;
}

function nextLink(header, currentUrl) {
  if (!header) return null;
  for (const m of header.matchAll(/<([^>]+)>((?:\s*;\s*[^,;]+)*)/g)) {
    if (!/;\s*rel\s*=\s*(?:"next"|'next'|next)(?=\s*;|\s*$)/i.test(m[2])) continue;
    const next = new URL(m[1], currentUrl);
    if (next.origin !== new URL(currentUrl).origin) throw new Error("unexpected GitHub pagination host");
    return next.href;
  }
  return null;
}

async function fetchJsonArray(fetchImpl, url) {
  const r = await fetchImpl(url, { headers: { "user-agent": "unbrowse-telemetry-digest" } });
  if (!r.ok) throw new Error(String(r.status));
  const body = await r.json();
  if (!Array.isArray(body)) throw new Error("unexpected GitHub issues response");
  return { rows: body, next: nextLink(r.headers?.get?.("link"), url) };
}

/** Open `agent-report` issues (paginated) and whether any report was ever filed. */
export async function fetchReports({ fetch: fetchImpl = fetch, url = REPORTS_URL } = {}) {
  const open = [];
  const seenNumbers = new Set();
  const seenUrls = new Set();
  let next = issuesUrl(url, { labels: "agent-report", state: "open", sort: "updated", per_page: 100 });
  let pages = 0;
  while (next) {
    if (seenUrls.has(next)) throw new Error("GitHub pagination loop");
    if (++pages > MAX_REPORT_PAGES) throw new Error(`GitHub pagination exceeded ${MAX_REPORT_PAGES} pages`);
    seenUrls.add(next);
    const page = await fetchJsonArray(fetchImpl, next);
    for (const issue of page.rows) {
      if (!isRow(issue) || issue.pull_request || issue.state === "closed") continue;
      const num = Number(issue.number);
      if (!Number.isSafeInteger(num) || num <= 0 || typeof issue.title !== "string" || seenNumbers.has(num)) continue;
      seenNumbers.add(num);
      open.push(issue);
    }
    next = page.next;
  }
  if (open.length > 0) return { open, everFiled: true };
  // Separate all-state existence check so 0 open reports after closed ones never triggers the never-filed warning.
  let everFiled = false;
  let checkNext = issuesUrl(url, { labels: "agent-report", state: "all", per_page: 1 });
  let checkPages = 0;
  const seenCheckUrls = new Set();
  while (checkNext && !everFiled) {
    if (seenCheckUrls.has(checkNext)) throw new Error("GitHub pagination loop");
    if (++checkPages > MAX_REPORT_PAGES) throw new Error(`GitHub pagination exceeded ${MAX_REPORT_PAGES} pages`);
    seenCheckUrls.add(checkNext);
    const page = await fetchJsonArray(fetchImpl, checkNext);
    everFiled = page.rows.some((i) => isRow(i) && !i.pull_request);
    checkNext = everFiled ? null : page.next;
  }
  return { open, everFiled };
}

/** The page. Each value is a question's rows, or null when it could not be read; `reports` is `{ open, everFiled }`. */
export function digest({ period, cohorts, friction, unmet, releases, release_errors, reports } = {}) {
  const out = ["# Unbrowse feedback, last 7 days"];
  const section = (title, value, write) => {
    let body = "Could not be read.";
    if (value != null) {
      try {
        body = write(value);
      } catch {
        body = "Could not be read.";
      }
    }
    out.push(`## ${title}`, body);
  };

  section("How it is going", validRows("period", period) ? period : null, (rows) => {
    const [now, before] = ["current", "previous"].map((p) => rows.find((r) => r.who === "real" && r.period === p));
    if (!now) return "No real install was active.";
    const line = (r) => (r ? [r.active, r.calling, r.calls, percent(r.ok_calls, r.calls)] : ["0", "0", "0", "n/a"]);
    return table(["", "Active installs", "Calling a tool", "Calls", "Answered ok"], [["Last 7 days", ...line(now)], ["7 days before", ...line(before)]]);
  });
  // Week 4 is over once the cohort is 5 weeks old: a younger one would read as people who left.
  const cohort = (validRows("cohorts", cohorts) ? cohorts : []).filter((r) => r.who === "real" && r.weeks_old >= 5).sort((a, b) => a.weeks_old - b.weeks_old)[0];
  if (cohort) out.push(`Week-4 return: ${cohort.week_4} of ${cohort.called} installs that called a tool (${percent(cohort.week_4, cohort.called)}), first seen the week of ${safeToken(cohort.week)}.`);

  section("Fix first", validRows("friction", friction) ? friction : null, (rows) => {
    const live = rows.filter((r) => r.calls > 0).slice(0, TOP);
    if (!live.length) return "Nothing broke for a real install.";
    return table(["Tool", "Error", "Stuck installs", "Installs", "Calls", "Installs, 7 days before"],
      live.map((r) => [quote(r.tool ?? "none"), quote(r.error_class), r.stuck, r.installs, r.calls, r.installs_before]));
  });

  section("Asked for and not answered", validRows("unmet", unmet) ? unmet : null, (rows) => rows.length
    ? table(["Use case", "Installs unanswered", "Installs asking", "Calls"], rows.slice(0, TOP).map((r) => [quote(r.intent), r.unanswered, r.installs, r.calls]))
    : "Every use case was answered for everyone who asked it.");

  section("Did the last release help", validRows("releases", releases) && validRows("release_errors", release_errors) ? { releases, release_errors } : null, () => {
    const [now, before] = releasesToCompare(releases);
    if (!before) return `Not enough use yet: this needs two releases with ${MIN_CALLS} calls each.`;
    const errors = (r) => new Map(release_errors.filter((e) => e.who === "real" && e.version === r.version).map((e) => [e.error_class, e.calls]));
    const [a, b] = [errors(now), errors(before)];
    const change = (c) => (a.get(c) ?? 0) / now.calls - (b.get(c) ?? 0) / before.calls;
    const classes = [...new Set([...a.keys(), ...b.keys()])].sort((x, y) => change(y) - change(x));
    return table(["Share of calls", formatVersion(before.version), `${formatVersion(now.version)} (newest)`], [
      ["answered ok", percent(before.ok_calls, before.calls), percent(now.ok_calls, now.calls)],
      ...classes.map((c) => [quote(c), percent(b.get(c) ?? 0, before.calls), percent(a.get(c) ?? 0, now.calls)]),
    ]);
  });

  const validIssue = (i) => isRow(i) && Number.isSafeInteger(Number(i.number)) && Number(i.number) > 0 && typeof i.title === "string";
  const reportInfo = Array.isArray(reports)
    ? reports.every(isRow)
      ? { open: reports.filter((i) => i.state === "open" && !i.pull_request && validIssue(i)), everFiled: reports.some((i) => !i.pull_request) }
      : null
    : isRow(reports) && Array.isArray(reports.open) && reports.open.every(validIssue)
      ? { open: reports.open, everFiled: Boolean(reports.everFiled || reports.open.length) }
      : null;

  section("Agents' reports", reportInfo, ({ open, everFiled }) => {
    if (!everFiled) return "**None was ever filed.** Check that the relay has its `GITHUB_TOKEN` (README, \"Turning on bug reports\"): without it nodes drop a report after a week.";
    return [`${open.length} open.`, ...open.slice(0, TOP).map((i) => `- [#${Number(i.number)}](https://github.com/unbrowse-ai/unbrowse/issues/${Number(i.number)}) ${quote(i.title)}`)].join("\n");
  });
  return out.join("\n\n") + "\n";
}

/** Reads every telemetry question and GitHub reports; returns `{ page, failed, data }`. */
export async function runDigest({ ask: askQuestion = ask, fetch: fetchImpl = fetch, reportsUrl = REPORTS_URL } = {}) {
  const failed = [];
  const read = async (key, name) => {
    let r;
    try {
      r = await askQuestion(name);
    } catch (e) {
      failed.push(`${name}: ${e instanceof Error ? e.message : String(e)}`);
      return null;
    }
    if (!r || !r.ok) {
      failed.push(`${name}: ${r?.status ?? "no response"}`);
      return null;
    }
    if (!validRows(key, r.body?.rows)) {
      failed.push(`${name}: invalid response`);
      return null;
    }
    return r.body.rows;
  };
  const data = {};
  for (const [key, name] of Object.entries(QUESTIONS)) data[key] = await read(key, name);
  data.reports = await fetchReports({ fetch: fetchImpl, url: reportsUrl })
    .catch((e) => (failed.push(`GitHub issues: ${e instanceof Error ? e.message : String(e)}`), null));
  return { page: digest(data), failed, data };
}

export async function main(opts = {}) {
  const { stdout = process.stdout, stderr = process.stderr, ...rest } = opts;
  const { page, failed } = await runDigest(rest);
  stdout.write(page);
  if (failed.length) {
    stderr.write(`could not be read: ${failed.join(", ")} (404 is a wrong token, or a worker deployed before the question)\n`);
    return 1;
  }
  return 0;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  process.exitCode = await main().catch((e) => {
    console.error(e.message);
    return 2;
  });
}
