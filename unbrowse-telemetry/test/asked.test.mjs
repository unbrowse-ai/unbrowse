// UNB-354: every unbrowse.ai production deploy rolled back from 30 Nov 2026 because /admin asked the production
// telemetry worker questions it didn't have (days, weeks, cohorts, releases, ours, period ...) and it answered 404.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";

import { handle } from "../src/index.js";
import { client } from "../src/sql.js";
import { fakeStore } from "./d1.mjs";
import { ASKED_BY_THE_SITE } from "../asked.mjs";

const TOKEN = "an-admin-token-of-length";

test("every unbrowse.ai production deploy rolls back: the telemetry worker answered 404", async () => {
  const db = new DatabaseSync(":memory:");
  db.exec(readFileSync(new URL("../schema.sql", import.meta.url), "utf8"));
  const env = { TELEMETRY_DB: client(fakeStore(db)), QUERIES: readFileSync(new URL("../queries.sql", import.meta.url), "utf8"), ADMIN_TOKEN: TOKEN };
  const missing = [];
  for (const q of ASKED_BY_THE_SITE) {
    const r = await handle(new Request(`https://t/v1/stats/${q}`, { headers: { authorization: `Bearer ${TOKEN}` } }), env, Date.UTC(2026, 11, 2, 6));
    if (r.status !== 200) missing.push(`${q}: ${r.status}`);
  }
  assert.deepEqual(missing, [], "questions unbrowse.ai's /admin asks that this worker doesn't answer");
});
