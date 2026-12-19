import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { TASKS, CS_TASKS, CAPSOLVER, vendorOf, vendorOfId, csId, taskRefusal, taskIdOf, forSolver, overCap, MAX_TASKS_PER_USER_A_DAY, MAX_TASKS_A_DAY, solverError } from "../src/captcha.js";

const page = { websiteURL: "https://shop.example/punish", websiteKey: "6Lc-site-key" };
const UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36";

test("a token task for the page's check is relayed, and the task the node already sends is one", () => {
  assert.equal(taskRefusal({ task: { type: "RecaptchaV2EnterpriseTaskProxyless", ...page } }), null);
  assert.equal(taskRefusal({ task: { type: "TurnstileTaskProxyless", ...page } }), null);
  // The node's createTask body (`solver.rs` `create_task_body`) names this type: it must stay relayed.
  const node = readFileSync(new URL("../../unbrowse-node/app/src/solver.rs", import.meta.url), "utf8");
  for (const [, t] of node.matchAll(/"type":\s*"([A-Za-z0-9]+)"/g)) assert.ok(TASKS.has(t) || CS_TASKS.has(t), `the node sends ${t}`);
});

test("a picture task carries its picture", () => {
  assert.equal(taskRefusal({ task: { type: "CoordinatesTask", body: "iVBORw0KGgo" } }), null);
  assert.match(taskRefusal({ task: { type: "GridTask" } }), /picture/);
});

test("any other task, a proxied one, or one with no page or key is refused", () => {
  assert.match(taskRefusal({}), /carries a task/);
  assert.match(taskRefusal({ task: [] }), /carries a task/);
  assert.match(taskRefusal({ task: { type: "RecaptchaV2Task", ...page } }), /isn't relayed/, "the proxied variant");
  assert.match(taskRefusal({ task: { type: "ImageToTextTask", body: "x" } }), /isn't relayed/);
  assert.match(taskRefusal({ task: { type: "RecaptchaV2TaskProxyless", ...page, proxyAddress: "1.2.3.4" } }), /no proxy/);
  assert.match(taskRefusal({ task: { type: "RecaptchaV2TaskProxyless", websiteKey: "k" } }), /websiteURL/);
  assert.match(taskRefusal({ task: { type: "RecaptchaV2TaskProxyless", websiteURL: "javascript:1", websiteKey: "k" } }), /websiteURL/);
  assert.match(taskRefusal({ task: { type: "RecaptchaV2TaskProxyless", websiteURL: page.websiteURL } }), /websiteKey/);
});

test("the solver is sent the node's task or task id and Unbrowse's key, and nothing else the node said", () => {
  const task = { type: "RecaptchaV2TaskProxyless", ...page };
  assert.deepEqual(forSolver("createTask", { clientKey: "the node's", callbackUrl: "https://x.example/ping", task }, "KEY"), { clientKey: "KEY", task });
  assert.deepEqual(forSolver("getTaskResult", { clientKey: "the node's", taskId: "81234" }, "KEY"), { clientKey: "KEY", taskId: 81234 });
});

test("a task id is a positive whole number, as a number or its digits", () => {
  assert.equal(taskIdOf({ taskId: 72345678 }), "72345678");
  assert.equal(taskIdOf({ taskId: "72345678" }), "72345678");
  for (const bad of [{}, { taskId: 0 }, { taskId: -1 }, { taskId: 1.5 }, { taskId: "1 OR 1" }, { taskId: null }, { taskId: "0" }, { taskId: "000" }, { taskId: "9007199254740993" }, { taskId: "99999999999999999999" }]) assert.equal(taskIdOf(bad), null, JSON.stringify(bad));
});

test("an account's nodes, and every member together, start at most so many tasks a day", () => {
  assert.equal(overCap(0, 0), null);
  assert.equal(overCap(MAX_TASKS_PER_USER_A_DAY - 1, MAX_TASKS_A_DAY - 1), null);
  assert.match(overCap(MAX_TASKS_PER_USER_A_DAY, 0), /a Privy account/);
  assert.match(overCap(0, MAX_TASKS_A_DAY), /spent/);
});

test("a refusal made here reads like the solver's own", () => {
  assert.deepEqual(solverError("ERROR_DAILY_CAP", "why"), { errorId: 1, errorCode: "ERROR_DAILY_CAP", errorDescription: "why" });
});

const dd = { type: "DatadomeSliderTask", captchaUrl: "https://geo.captcha-delivery.com/captcha/?initialCid=x&t=fe", proxy: "1.2.3.4:5001:user:pass", userAgent: UA };
const cf = { type: "AntiCloudflareTask", websiteURL: "https://www.britannica.com/article/x", proxy: "1.2.3.4:5001:user:pass" };

test("the walls 2captcha does not take — DataDome's slider, Cloudflare's interstitial — go to CapSolver", () => {
  assert.equal(taskRefusal({ task: dd }), null);
  assert.equal(taskRefusal({ task: cf }), null);
  assert.equal(taskRefusal({ task: { ...cf, html: "<!DOCTYPE html><title>Just a moment...</title>" } }), null, "the challenge page's own html rides along");
  assert.equal(vendorOf({ task: dd }), "capsolver");
  assert.equal(vendorOf({ task: cf }), "capsolver");
  assert.equal(vendorOf({ task: { type: "TurnstileTaskProxyless", ...page } }), "twocaptcha");
  assert.equal(vendorOf({}), null);
  assert.equal(CAPSOLVER, "https://api.capsolver.com");
});

test("a CapSolver task names the node's own proxy and UA: its answer is a cookie bound to the IP it solved from", () => {
  assert.match(taskRefusal({ task: { ...dd, proxy: undefined } }), /proxy/, "DataDome without a proxy");
  assert.match(taskRefusal({ task: { ...dd, userAgent: undefined } }), /userAgent/, "DataDome without a UA");
  assert.match(taskRefusal({ task: { ...cf, proxy: undefined } }), /proxy/, "the CF challenge without a proxy");
  assert.match(taskRefusal({ task: { ...cf, userAgent: "not a browser" } }), /userAgent/, "a UA CapSolver only accepts a browser's");
  assert.match(taskRefusal({ task: { type: "DatadomeSliderTask", proxy: dd.proxy, userAgent: UA } }), /captchaUrl/);
  assert.match(taskRefusal({ task: { type: "AntiCloudflareTask", proxy: cf.proxy, websiteURL: "javascript:1" } }), /websiteURL/);
  assert.match(taskRefusal({ task: { type: "RecaptchaV2Task", ...page } }), /isn't relayed/, "an unknown type still is");
});

test("a CapSolver task id is the gateway's cs- prefix on CapSolver's uuid, and routes back to it", () => {
  const uuid = "61138bb6-19fb-11ec-a9c8-0242ac110006";
  assert.equal(taskIdOf({ taskId: csId(uuid) }), csId(uuid));
  assert.equal(vendorOfId(csId(uuid)), "capsolver");
  assert.equal(vendorOfId("81234"), "twocaptcha");
  assert.equal(vendorOfId(uuid), null, "a bare uuid is not one this gateway minted");
  assert.equal(vendorOfId("cs-not-a-uuid"), null);
  assert.deepEqual(forSolver("getTaskResult", { taskId: csId(uuid) }, "CSKEY"), { clientKey: "CSKEY", taskId: uuid }, "CapSolver gets the bare uuid");
  assert.deepEqual(forSolver("getTaskResult", { taskId: "81234" }, "KEY"), { clientKey: "KEY", taskId: 81234 }, "2captcha its number, as before");
  assert.deepEqual(forSolver("createTask", { task: cf }, "CSKEY"), { clientKey: "CSKEY", task: cf });
});

test("a task id with leading zeros normalizes to its stored numeric string (#392)", () => {
  assert.equal(taskIdOf({ taskId: "072345678" }), "72345678");
  assert.equal(taskIdOf({ taskId: "0" }), null);
  assert.equal(taskIdOf({ taskId: "9007199254740993" }), null);
});
