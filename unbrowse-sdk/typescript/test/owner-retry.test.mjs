// This file owns its timer mocks so they cannot capture timers from the HTTP tests.
import { test } from "node:test";
import assert from "node:assert/strict";
import { UnbrowseOwner } from "../dist/index.js";

test("short streams back off, a lasting stream resets the wait, and close cancels the retry", async (t) => {
  let now = 0;
  let opens = 0;
  const pending = new Map();
  t.mock.method(performance, "now", () => now);
  t.mock.method(globalThis, "setTimeout", (callback, ms) => {
    pending.set(callback, ms);
    return callback;
  });
  t.mock.method(globalThis, "clearTimeout", (callback) => pending.delete(callback));
  const empty = async () => new Response("", { headers: { "content-type": "text/event-stream" } });
  const stream = new UnbrowseOwner({ baseUrl: "http://127.0.0.1:7788", fetch: empty }).events();
  stream.on("open", () => {
    opens++;
    if (opens === 8) now += 1000;
  });
  try {
    for (const expected of [500, 1000, 2000, 4000, 8000, 10000, 10000, 500]) {
      await new Promise((resolve) => setImmediate(resolve));
      assert.deepEqual([...pending.values()], [expected]);
      if (opens === 8) break;
      const retry = pending.keys().next().value;
      pending.delete(retry);
      now += expected;
      retry();
    }
    assert.equal(opens, 8);
  } finally {
    stream.close();
  }
  assert.equal(pending.size, 0);
});
