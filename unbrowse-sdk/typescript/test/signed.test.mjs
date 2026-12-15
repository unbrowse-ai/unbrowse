// What a signed request is signed over (`signed.ts`): the authority it goes to, as the node reads it from the
// request's `Host` header, and the path and query it sends.
import { test } from "node:test";
import assert from "node:assert/strict";
import { addressOf } from "../dist/signed.js";

test("a request to an IPv6 node is signed over the bracketed authority it is sent to", () => {
  assert.deepEqual(addressOf("http://[::1]:7788/v1/do"), { authority: "[::1]:7788", target: "/v1/do" });
  assert.deepEqual(addressOf("https://[2001:db8::1]/v1/do?x=1"), { authority: "[2001:db8::1]:443", target: "/v1/do?x=1" });
  assert.deepEqual(addressOf("http://127.0.0.1:7788/v1/do"), { authority: "127.0.0.1:7788", target: "/v1/do" });
  assert.deepEqual(addressOf("https://Node.Example/v1/do"), { authority: "node.example:443", target: "/v1/do" });
});
