#!/usr/bin/env node
// Reads one of the named questions in queries.sql from the deployed worker and prints its rows as a table.
//
//   node stats.mjs                 the names
//   node stats.mjs installs        active installs a day (also: calls, breaks, times, versions, gate, funnel,
//                                  funnel_by_from, arms)
//
// TELEMETRY_URL (default https://telemetry.unbrowse.ai) picks the worker. The token is ADMIN_TOKEN, or the file
// ~/.config/unbrowse/telemetry-admin-token (production) / telemetry-admin-token-staging (any other URL).

import { ask } from "./door.mjs";

const { status, ok, body } = await ask(process.argv[2] || "").catch((e) => {
  console.error(e.message);
  process.exit(2);
});
if (!ok) {
  console.error(`${status} ${body.error || ""}`.trim());
  process.exit(1);
}
if (body.names) console.log(body.names.join("\n"));
else if (!body.rows.length) console.log("(no rows)");
else console.table(body.rows);
