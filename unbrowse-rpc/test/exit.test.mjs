import { test } from "node:test";
import assert from "node:assert/strict";
import { EXPIRES, exitOf, answer } from "../src/exit.js";

const URL_ = "http://lewis:secret@us.rapidproxy.io:5001";

test("the exit is read from the gateway's own secret, and only when it is a proxy address", () => {
  assert.equal(exitOf({ UNBROWSE_PROXY: URL_ }), URL_);
  assert.equal(exitOf({ UNBROWSE_PROXY: `  ${URL_}  ` }), URL_, "trimmed");
  assert.equal(exitOf({ UNBROWSE_PROXY: "socks5h://127.0.0.1:7890" }), "socks5h://127.0.0.1:7890");
  for (const bad of [{}, { UNBROWSE_PROXY: "" }, { UNBROWSE_PROXY: "us.rapidproxy.io:5001" }, { UNBROWSE_PROXY: "http://" }]) {
    assert.equal(exitOf(bad), null, JSON.stringify(bad));
  }
});

test("a node is told the exit and when to ask again", () => {
  const said = answer({ UNBROWSE_PROXY: URL_ }, 1_800_000_000);
  assert.equal(said.proxy, URL_);
  assert.equal(said.expires, 1_800_000_000 + EXPIRES);
  assert.match(said.note, /belongs to the IP/);
  assert.equal(answer({}, 1_800_000_000), null, "no exit held, nothing said");
});
