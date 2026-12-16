// What a signed request is signed over (`signed.ts`): the authority it goes to, as the node reads it from the
// request's `Host` header, and the path and query it sends.
import http from "node:http";
import { test } from "node:test";
import assert from "node:assert/strict";
import { addressOf } from "../dist/signed.js";

test("a request to an IPv6 node is signed over the bracketed authority it is sent to", () => {
  assert.deepEqual(addressOf("http://[::1]:7788/v1/do"), { authority: "[::1]:7788", target: "/v1/do" });
  assert.deepEqual(addressOf("https://[2001:db8::1]/v1/do?x=1"), { authority: "[2001:db8::1]:443", target: "/v1/do?x=1" });
  assert.deepEqual(addressOf("http://127.0.0.1:7788/v1/do"), { authority: "127.0.0.1:7788", target: "/v1/do" });
  assert.deepEqual(addressOf("https://Node.Example/v1/do"), { authority: "node.example:443", target: "/v1/do" });
});

test("the signed IPv6 authority and target match the HTTP request", async (t) => {
  const server = http.createServer((req, res) => res.end(JSON.stringify({ authority: req.headers.host, target: req.url })));
  try {
    await new Promise((resolve, reject) => {
      server.once("error", reject);
      server.listen(0, "::1", resolve);
    });
  } catch (e) {
    if (e.code === "EADDRNOTAVAIL" || e.code === "EAFNOSUPPORT") return t.skip("IPv6 loopback unavailable");
    throw e;
  }
  try {
    const url = `http://[::1]:${server.address().port}/v1/routes?q=test%20input`;
    const response = await fetch(url);
    assert.deepEqual(addressOf(url), await response.json());
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
});
