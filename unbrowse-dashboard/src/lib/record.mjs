// One CI run as the dashboard keeps it. The collector builds it, the Worker checks it before it is stored.

export const METRICS = [
  "slice_right", "slice_aside", "slice_wrong", "slice_fail", "slice_error", "slice_tasks",
  "full_right", "full_aside", "full_wrong", "full_fail", "full_error", "full_tasks",
  "qa_pass", "qa_checks_pass", "qa_checks_total",
  "cost_usd",
  "coverage_pct", "coverage_covered", "coverage_total",
  "bank_pass", "bank_total",
  "hard_right", "hard_wrong", "hard_browser", "hard_walled", "hard_unknown",
];
export const HARD_LABELS = ["right", "wrong", "needs a browser", "walled", "unknown"];
const CONCLUSIONS = ["success", "failure", "cancelled", "skipped", "timed_out", "neutral", "action_required", "stale", "startup_failure"];

const isIso = (s) => typeof s === "string" && !Number.isNaN(Date.parse(s));

// Returns { record } with only known fields, or { error }.
export function checkRecord(input) {
  if (!input || typeof input !== "object") return { error: "not an object" };
  const r = input;
  if (!Number.isSafeInteger(r.run_id) || r.run_id <= 0) return { error: "run_id" };
  for (const k of ["workflow", "branch", "sha", "event"]) {
    if (typeof r[k] !== "string" || !r[k] || r[k].length > 200) return { error: k };
  }
  if (!/^[0-9a-f]{7,40}$/.test(r.sha)) return { error: "sha" };
  if (!CONCLUSIONS.includes(r.conclusion)) return { error: "conclusion" };
  if (!isIso(r.started_at) || !isIso(r.finished_at)) return { error: "times" };
  if (r.metrics != null && (typeof r.metrics !== "object" || Array.isArray(r.metrics))) return { error: "metrics" };
  const metrics = {};
  for (const [k, v] of Object.entries(r.metrics ?? {})) {
    if (!METRICS.includes(k)) return { error: `metric ${k}` };
    // A count is a whole number of things, a pass is 0 or 1, a percentage is in 0..100 and a cost is not
    // negative: a value no run could have is junk, however well-formed a number it is.
    const fits =
      k === "cost_usd"
        ? Number.isFinite(v) && v >= 0
        : k === "coverage_pct"
          ? Number.isFinite(v) && v >= 0 && v <= 100
          : Number.isSafeInteger(v) && v >= 0 && (k !== "qa_pass" || v <= 1);
    if (typeof v !== "number" || !fits) return { error: `metric ${k}` };
    metrics[k] = v;
  }
  for (const [part, whole] of [["qa_checks_pass", "qa_checks_total"], ["bank_pass", "bank_total"], ["coverage_covered", "coverage_total"]]) {
    if (metrics[part] !== undefined && metrics[whole] !== undefined && metrics[part] > metrics[whole]) return { error: `metric ${part}` };
  }
  if (r.sites != null && !Array.isArray(r.sites)) return { error: "sites" };
  const sites = [];
  for (const s of r.sites ?? []) {
    if (typeof s?.site !== "string" || !s.site || s.site.length > 200) return { error: "site" };
    // One row per site in a run is all the store keeps (sites' primary key): a second listing of the same
    // site is refused here, where every other malformed field is, not by the store mid-ingest.
    if (sites.some((kept) => kept.site === s.site)) return { error: "site" };
    if (!HARD_LABELS.includes(s.label)) return { error: "site label" };
    sites.push({ site: s.site, label: s.label, seconds: Number.isFinite(s.seconds) && s.seconds >= 0 ? s.seconds : null });
  }
  if (sites.length > 100) return { error: "sites" };
  const wall = (Date.parse(r.finished_at) - Date.parse(r.started_at)) / 1000;
  return {
    record: {
      run_id: r.run_id,
      attempt: Number.isSafeInteger(r.attempt) && r.attempt > 0 ? r.attempt : 1,
      workflow: r.workflow,
      branch: r.branch,
      sha: r.sha,
      event: r.event,
      conclusion: r.conclusion,
      started_at: new Date(r.started_at).toISOString(),
      finished_at: new Date(r.finished_at).toISOString(),
      wall_s: wall >= 0 ? Math.round(wall) : null,
      metrics,
      sites,
    },
  };
}
