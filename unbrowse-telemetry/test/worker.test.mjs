import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import worker, { handle, hourOf } from "../src/index.js";
import * as schema from "../src/schema.js";

const ID = "0123456789abcdef0123456789abcdef";
const event = (over = {}) => ({
  event: "tool_call",
  version: "1.4.2",
  os: "macos",
  install_id: ID,
  tool: "unbrowse_do",
  outcome: "ok",
  duration_ms: 120,
  ...over,
});

/** A D1 stand-in that keeps each inserted row (the batch's expiry DELETE inserts none). */
function fakeDb({ fails = false } = {}) {
  const rows = [];
  return {
    rows,
    prepare(sql) {
      return { sql, bind: (...values) => ({ sql, values }) };
    },
    async batch(statements) {
      if (fails) throw new Error("D1 is down");
      for (const s of statements) if (s.sql.startsWith("INSERT")) rows.push(s.values);
      return statements.map(() => ({ success: true }));
    },
  };
}

function post(body, headers = {}) {
  return new Request("https://telemetry.unbrowse.ai/v1/events", {
    method: "POST",
    headers: { "content-type": "application/json", ...headers },
    body: typeof body === "string" ? body : JSON.stringify(body),
  });
}

test("a valid batch is kept, one row per event, with its fields and the hour", async () => {
  const db = fakeDb();
  const now = Date.UTC(2026, 9, 29, 13, 47, 12);
  const r = await handle(post({ events: [event(), event({ event: "node_start", tool: undefined, duration_ms: undefined })] }), { TELEMETRY_DB: db }, now);
  assert.equal(r.status, 204);
  assert.equal(db.rows.length, 2);
  assert.deepEqual(db.rows[0], [hourOf(now), "tool_call", "1.4.2", "macos", ID, "unbrowse_do", "ok", 120, null, null, null, null, null]);
  assert.deepEqual(db.rows[1], [hourOf(now), "node_start", "1.4.2", "macos", ID, null, "ok", null, null, null, null, null, null]);
  assert.equal(hourOf(now), Date.UTC(2026, 9, 29, 13) / 1000);
});

test("a field not on the list refuses the batch, and nothing is kept", async () => {
  for (const field of ["url", "host", "ip", "cookie", "body", "user", "name"]) {
    const db = fakeDb();
    const r = await handle(post({ events: [event(), event({ [field]: "x" })] }), { TELEMETRY_DB: db });
    assert.equal(r.status, 400, field);
    assert.equal((await r.json()).error, `event 1: field not allowed: ${field}`);
    assert.equal(db.rows.length, 0, field);
  }
  const db = fakeDb();
  const r = await handle(post({ events: [event()], ip: "1.2.3.4" }), { TELEMETRY_DB: db });
  assert.equal(r.status, 400);
  assert.equal(db.rows.length, 0);
});

test("a value that looks like an address is refused", async () => {
  for (const v of [
    "https://hn.algolia.com/?q=rust",
    "hn.algolia.com",
    "www.example.co.uk",
    "localhost:7788",
    "10.0.0.1",
    "::1",
    "lewis@unbrowse.ai",
    "/v1/routes/abc?x=1",
    "a b",
  ]) {
    assert.ok(schema.urlLike(v), v);
    for (const field of ["tool", "event", "outcome", "error_class", "os", "version", "install_id"]) {
      const db = fakeDb();
      const r = await handle(post({ events: [event({ [field]: v })] }), { TELEMETRY_DB: db });
      assert.equal(r.status, 400, `${field}=${v}`);
      assert.equal((await r.json()).error, `event 0: ${field} looks like an address`);
      assert.equal(db.rows.length, 0);
    }
  }
  for (const v of ["1.4.2", "1.0.0-rc.1", "/v1/routes/{id}/call", "unbrowse_do", ID]) assert.ok(!schema.urlLike(v), v);
});

test("values off their lists, or of the wrong shape, are refused", () => {
  const bad = [
    { tool: "unbrowse_vault" },
    { event: "page_view" },
    { outcome: "maybe" },
    { error_class: "timeout_at_example" },
    { os: "ios" },
    { version: "latest" },
    { install_id: "not-hex" },
    { install_id: ID.toUpperCase() },
    { duration_ms: -1 },
    { duration_ms: 1.5 },
    { duration_ms: schema.MAX_DURATION_MS + 1 },
    { duration_ms: "120" },
    { tool: 7 },
  ];
  for (const over of bad) assert.ok(schema.check(event(over)), JSON.stringify(over));
  const missing = event();
  delete missing.install_id;
  assert.equal(schema.check(missing), "missing field: install_id");
  assert.equal(schema.check(event()), null);
});

test("a batch is bounded in events and in bytes", async () => {
  const db = fakeDb();
  let r = await handle(post({ events: Array.from({ length: schema.MAX_EVENTS + 1 }, () => event()) }), { TELEMETRY_DB: db });
  assert.equal(r.status, 400);
  r = await handle(post({ events: [] }), { TELEMETRY_DB: db });
  assert.equal(r.status, 400);
  r = await handle(post(" ".repeat(schema.MAX_BODY_BYTES + 1)), { TELEMETRY_DB: db });
  assert.equal(r.status, 413);
  assert.equal(db.rows.length, 0);
});

test("the caller's address and headers are never kept", async () => {
  const db = fakeDb();
  const r = await handle(
    post({ events: [event()] }, { "cf-connecting-ip": "203.0.113.9", "x-forwarded-for": "203.0.113.9", "user-agent": "unbrowse-node/1.4.2 (host-a)" }),
    { TELEMETRY_DB: db },
  );
  assert.equal(r.status, 204);
  const kept = JSON.stringify(db.rows);
  assert.ok(!kept.includes("203.0.113.9"));
  assert.ok(!kept.includes("host-a"));
  assert.equal(db.rows[0].length, 13, "the hour and the twelve fields, nothing more");
  // The worker reads no header but the body's type and length, and a report's key and signature; the stats door alone reads the admin's token.
  const src = readFileSync(new URL("../src/index.js", import.meta.url), "utf8");
  const door = src.slice(src.indexOf("async function stats("), src.indexOf("export default {"));
  const outside = src.replace(door, "");
  const read = (s) => [...s.matchAll(/headers\.get\("([^"]+)"\)/g)].map((m) => m[1]).sort();
  assert.deepEqual(read(outside), ["content-length", "content-type", "x-unbrowse-key", "x-unbrowse-signature"]);
  assert.deepEqual(read(door), ["authorization"]);
});

test("only POST /v1/events with JSON is answered", async () => {
  const env = { TELEMETRY_DB: fakeDb() };
  assert.equal((await worker.fetch(new Request("https://telemetry.unbrowse.ai/"), env)).status, 404);
  assert.equal((await handle(new Request("https://telemetry.unbrowse.ai/v1/events"), env)).status, 405);
  assert.equal((await handle(post("{", {}), env)).status, 400);
  assert.equal((await handle(post({ events: [event()] }, { "content-type": "text/plain" }), env)).status, 415);
  for (const type of ["application/jsonx", "application/json2", "application/json-patch"]) {
    assert.equal((await handle(post({ events: [event()] }, { "content-type": type }), env)).status, 415, type);
  }
  assert.equal((await handle(post({ events: [event()] }, { "content-type": "Application/JSON ; charset=utf-8" }), env)).status, 204);
});

test("a store that's down refuses the batch; the node drops it", async () => {
  const r = await handle(post({ events: [event()] }), { TELEMETRY_DB: fakeDb({ fails: true }) });
  assert.equal(r.status, 503);
});

test("the worker's lists are the shared schema's", () => {
  const shared = JSON.parse(readFileSync(new URL("../schema.json", import.meta.url), "utf8"));
  assert.deepEqual(schema.FIELDS, shared.fields);
  assert.deepEqual(schema.REQUIRED, shared.required);
  assert.deepEqual(schema.EVENTS, shared.events);
  assert.deepEqual(schema.TOOLS, shared.tools);
  assert.deepEqual(schema.OUTCOMES, shared.outcomes);
  assert.deepEqual(schema.ERROR_CLASSES, shared.error_classes);
  assert.deepEqual(schema.OSES, shared.oses);
  assert.equal(schema.MAX_DURATION_MS, shared.max_duration_ms);
  assert.equal(schema.MAX_EVENTS, shared.max_events);
  assert.equal(schema.MAX_BODY_BYTES, shared.max_body_bytes);
  assert.equal(schema.FROM_EVENT, shared.from.event);
  assert.equal(schema.FROM_PATTERN.source, shared.from.pattern);
});

test("a source tag rides on node_start only, in its one shape, and is kept as from_tag", async () => {
  const start = (from) => event({ event: "node_start", tool: undefined, duration_ms: undefined, from });
  for (const ok of ["hn", "hn-e", "0", "ai-chatgpt-b", "a".repeat(40)]) assert.equal(schema.check(JSON.parse(JSON.stringify(start(ok)))), null, ok);
  for (const [bad, why] of [
    ["hn.example.com", "from looks like an address"],
    ["me@home", "from looks like an address"],
    ["https://x.com/?q=1", "from looks like an address"],
    ["HN", "from is not an allowed value"],
    ["-hn", "from is not an allowed value"],
    ["hn_e", "from is not an allowed value"],
    ["", "from is not an allowed value"],
    ["a".repeat(41), "from is not an allowed value"],
  ]) {
    assert.equal(schema.check(JSON.parse(JSON.stringify(start(bad)))), why, bad);
  }
  assert.equal(schema.check(JSON.parse(JSON.stringify(start(7)))), "from is a string");
  for (const ev of ["tool_call", "route_failed", "fetch_failed"]) {
    assert.equal(schema.check(event({ event: ev, from: "hn-e" })), "from goes on node_start only", ev);
  }
  const db = fakeDb();
  const now = Date.UTC(2026, 10, 17, 6);
  const r = await handle(post({ events: [JSON.parse(JSON.stringify(start("hn-e")))] }), { TELEMETRY_DB: db }, now);
  assert.equal(r.status, 204);
  assert.deepEqual(db.rows[0], [hourOf(now), "node_start", "1.4.2", "macos", ID, null, "ok", null, null, "hn-e", null, null, null]);
  const bad = await handle(post({ events: [event({ from: "hn-e" })] }), { TELEMETRY_DB: db });
  assert.equal(bad.status, 400, "a tag on a tool call refuses the batch");
  assert.equal(db.rows.length, 1);
});

test("how many routes a node holds rides on node_start only, as a count, and is kept as routes", async () => {
  const start = (routes) => event({ event: "node_start", tool: undefined, duration_ms: undefined, from: "hn-e", routes });
  for (const ok of [0, 1, 37, schema.ROUTES_MAX]) assert.equal(schema.check(JSON.parse(JSON.stringify(start(ok)))), null, String(ok));
  for (const bad of [-1, 1.5, schema.ROUTES_MAX + 1, "37", null]) {
    assert.equal(schema.check(JSON.parse(JSON.stringify(start(bad)))), `routes is a whole number up to ${schema.ROUTES_MAX}`, String(bad));
  }
  for (const ev of ["tool_call", "route_failed", "fetch_failed", "telemetry_choice"]) {
    assert.equal(schema.check(event({ event: ev, routes: 3 })), "routes goes on node_start only", ev);
  }
  const db = fakeDb();
  const now = Date.UTC(2026, 11, 9, 6);
  const r = await handle(post({ events: [JSON.parse(JSON.stringify(start(37)))] }), { TELEMETRY_DB: db }, now);
  assert.equal(r.status, 204);
  assert.deepEqual(db.rows[0], [hourOf(now), "node_start", "1.4.2", "macos", ID, null, "ok", null, null, "hn-e", null, 37, null]);
  const bad = await handle(post({ events: [event({ routes: 37 })] }), { TELEMETRY_DB: db });
  assert.equal(bad.status, 400, "a count on a tool call refuses the batch");
  assert.equal(db.rows.length, 1);
});

test("the owner's choice rides on telemetry_choice only, on or off, and is kept as choice", async () => {
  const told = (choice) => ({ event: "telemetry_choice", version: "1.4.2", os: "macos", install_id: ID, outcome: "ok", choice });
  for (const ok of schema.CHOICES) assert.equal(schema.check(JSON.parse(JSON.stringify(told(ok)))), null, ok);
  for (const bad of ["ON", "yes", "", "off!"]) {
    assert.equal(schema.check(JSON.parse(JSON.stringify(told(bad)))), "choice is not an allowed value", String(bad));
  }
  assert.equal(schema.check(JSON.parse(JSON.stringify(told(1)))), "choice is a string");
  for (const ev of ["node_start", "tool_call", "route_failed", "fetch_failed"]) {
    assert.equal(schema.check(event({ event: ev, choice: "off" })), "choice goes on telemetry_choice only", ev);
  }
  const db = fakeDb();
  const now = Date.UTC(2026, 11, 9, 6);
  const r = await handle(post({ events: [JSON.parse(JSON.stringify(told("off")))] }), { TELEMETRY_DB: db }, now);
  assert.equal(r.status, 204);
  assert.deepEqual(db.rows[0], [hourOf(now), "telemetry_choice", "1.4.2", "macos", ID, null, "ok", null, null, null, null, null, "off"]);
  const bad = await handle(post({ events: [event({ choice: "off" })] }), { TELEMETRY_DB: db });
  assert.equal(bad.status, 400, "a choice on a tool call refuses the batch");
  assert.equal(db.rows.length, 1);
});

test("a use case rides on tool_call only, in its one shape, and is kept as intent", async () => {
  const call = (intent) => event({ intent });
  for (const ok of ["find flights to tokyo", "search hn stories by date", "a", "a".repeat(140)]) {
    assert.equal(schema.check(JSON.parse(JSON.stringify(call(ok)))), null, ok);
  }
  for (const bad of ["https://x.com", "example.com flights", "10.0.0.1 is down", "lewis@unbrowse.ai", "a:b", "", "a".repeat(141), "line\nbreak"]) {
    assert.equal(
      schema.check(JSON.parse(JSON.stringify(call(bad)))),
      "intent is 1 to 140 plain characters and not an address",
      JSON.stringify(bad),
    );
  }
  assert.equal(schema.check(JSON.parse(JSON.stringify(call(7)))), "intent is a string");
  for (const ev of ["node_start", "route_failed", "fetch_failed"]) {
    assert.equal(schema.check(event({ event: ev, intent: "find flights" })), "intent goes on tool_call only", ev);
  }
  const db = fakeDb();
  const now = Date.UTC(2026, 10, 17, 6);
  const r = await handle(post({ events: [JSON.parse(JSON.stringify(call("find flights to tokyo")))] }), { TELEMETRY_DB: db }, now);
  assert.equal(r.status, 204);
  assert.deepEqual(db.rows[0], [hourOf(now), "tool_call", "1.4.2", "macos", ID, "unbrowse_do", "ok", 120, null, null, "find flights to tokyo", null, null]);
  const bad = await handle(post({ events: [event({ event: "node_start", tool: undefined, intent: "find flights" })] }), { TELEMETRY_DB: db });
  assert.equal(bad.status, 400, "a use case on a start refuses the batch");
  assert.equal(db.rows.length, 1);
});
