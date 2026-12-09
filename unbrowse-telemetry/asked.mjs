// The questions unbrowse.ai's /admin asks this worker's stats door (unbrowse-landing worker/index.js, nodeFunnel and
// NODE_TRENDS), each as the path after /v1/stats/. The site and the worker ship from two repositories: when the site
// asks one the deployed worker doesn't have, the worker answers 404 and every unbrowse.ai deploy rolls back on its
// /admin gate (UNB-354, 30 Nov - 2 Dec 2026). The unit test asks each through the worker; the deploy gate asks each of
// the deployed worker. A question the site starts asking is added here, and to queries.sql, before the site ships it.
export const ASKED_BY_THE_SITE = [
  "funnel",
  "funnel_by_from",
  "arms",
  "versions",
  `install?id=${"0".repeat(32)}`,
  "days",
  "weeks",
  "cohorts",
  "releases",
  "release_errors",
  "tool_weeks",
  "error_weeks",
  "arm_weeks",
  "ours",
  // how much of the network each source tag's installs carry, and how they chose telemetry: the dash's two new panels
  "routes",
  "choices",
  "period?days=7",
  "period?days=30",
  "period?days=90",
];
