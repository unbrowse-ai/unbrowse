// The captcha relay: a member node's createTask / getTaskResult, sent on to the solver Unbrowse pays for with
// Unbrowse's key put in, so a node whose owner signed in on unbrowse.ai can meet a check without a solver of its own.
//
//   POST /<network>/<pass>/createTask       { task }            -> the solver's answer ({ errorId, taskId })
//   POST /<network>/<pass>/getTaskResult    { taskId }          -> the solver's answer ({ errorId, status, solution })
//
// The node speaks the de-facto createTask / getTaskResult protocol (`unbrowse-node/app/src/solver.rs`); this side
// holds the key (SOLVER_KEY, a secret) and how much of it a member may spend. Kept apart from the Worker, as gate.js
// is, so the tests run it under plain node.

/** Where the tasks go. The key is never in it: it travels in the body, put there here. */
export const SOLVER = "https://api.2captcha.com";

/** The second solver, for the walls 2captcha does not take: DataDome's slider and Cloudflare's interstitial JS
 *  challenge. Its answer is a cookie bound to the IP it solved from, so a task here names the node's own proxy. */
export const CAPSOLVER = "https://api.capsolver.com";

/** The tasks relayed: a token for a check the page shows (the solver uses its own network), or where to click on a
 *  picture of one. A task that would send the solver through a proxy, or any other kind, is not. */
export const TASKS = new Set([
  "RecaptchaV2TaskProxyless",
  "RecaptchaV2EnterpriseTaskProxyless",
  "RecaptchaV3TaskProxyless",
  "TurnstileTaskProxyless",
  "GeeTestTaskProxyless",
  "CoordinatesTask",
  "GridTask",
]);

/** The tasks CapSolver takes, relayed when the gateway holds its key: the DataDome slider and Cloudflare's
 *  interstitial JS challenge, the two walls 2captcha does not serve at all. Each names the node's own proxy and
 *  browser UA, because the cookie it answers with only works from the IP and UA that solved it. */
export const CS_TASKS = new Set(["DatadomeSliderTask", "AntiCloudflareTask"]);

/** A task id this gateway minted for a CapSolver task: its prefix on CapSolver's uuid, so the answer routes back. */
const CS_ID = /^cs-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** Wrap a CapSolver uuid as the id the node sees, and unwrap it again on the way back. */
export const csId = (uuid) => `cs-${uuid}`;
const csIdUnwrap = (id) => id.slice(3);

/** Which solver a createTask body is for, or null when no relayed task names it. */
export function vendorOf(body) {
  const task = body && body.task;
  if (!task || typeof task !== "object" || Array.isArray(task)) return null;
  if (CS_TASKS.has(task.type)) return "capsolver";
  if (TASKS.has(task.type)) return "twocaptcha";
  return null;
}

/** Which solver a task id came from, or null when it is not one this gateway minted. */
export function vendorOfId(id) {
  if (typeof id !== "string") return null;
  if (CS_ID.test(id)) return "capsolver";
  if (/^\d{1,20}$/.test(id)) return "twocaptcha";
  return null;
}

/** How many tasks one Privy user's nodes may start a day, together, and every member together: a check is met once
 *  and its clearance then carries many calls, so a node that needs more is a loop, not a site. */
export const MAX_TASKS_PER_USER_A_DAY = 50;
export const MAX_TASKS_A_DAY = 1000;

/** The largest body taken: a picture task carries the picture (the solver takes up to 600 kB of image). */
export const MAX_BODY_BYTES = 1_000_000;

/** The two calls relayed, by the last piece of the path. */
export const CALLS = new Set(["createTask", "getTaskResult"]);

/** Why a createTask body isn't relayed, or null when it is. */
export function taskRefusal(body) {
  const task = body && body.task;
  if (!task || typeof task !== "object" || Array.isArray(task)) return "a createTask body carries a task";
  if (CS_TASKS.has(task.type)) return csRefusal(task);
  if (!TASKS.has(task.type)) return `a ${String(task.type)} task isn't relayed: ${[...TASKS, ...CS_TASKS].join(", ")}`;
  if (Object.keys(task).some((k) => /^proxy/i.test(k))) return "a task here names no proxy: the solver uses its own network";
  const isPicture = task.type === "CoordinatesTask" || task.type === "GridTask";
  if (isPicture) {
    if (typeof task.body !== "string" || !task.body) return `a ${task.type} carries the picture as body`;
  } else {
    if (typeof task.websiteURL !== "string" || !/^https?:\/\//i.test(task.websiteURL)) return "a token task names the page's websiteURL";
    if (typeof task.websiteKey !== "string" || !task.websiteKey) return "a token task names the check's websiteKey";
  }
  return null;
}

/** Why a CapSolver task isn't relayed, or null when it is: its answer is a cookie bound to an IP and a UA, so the
 *  task must name the proxy the node's browser exits through. DataDome checks the UA against the cookie's, so a
 *  DatadomeSliderTask must name it; Cloudflare's challenge takes it when given, and must be a browser's when given. */
function csRefusal(task) {
  if (typeof task.proxy !== "string" || !task.proxy) return `a ${task.type} task names the node's proxy: its answer is a cookie bound to the IP that solves it`;
  if (task.userAgent != null && (typeof task.userAgent !== "string" || !/^Mozilla\/5\.0 /.test(task.userAgent))) return `a ${task.type} task names the browser's userAgent, as it exits`;
  if (task.type === "DatadomeSliderTask" && typeof task.userAgent !== "string") return "a DatadomeSliderTask names the browser's userAgent: DataDome checks it against the cookie's";
  if (task.html != null && typeof task.html !== "string") return "a task's html is the challenge page's own text";
  if (task.type === "DatadomeSliderTask") {
    if (typeof task.captchaUrl !== "string" || !/^https?:\/\//i.test(task.captchaUrl)) return "a DatadomeSliderTask names the challenge's captchaUrl";
  } else if (typeof task.websiteURL !== "string" || !/^https?:\/\//i.test(task.websiteURL)) {
    return "an AntiCloudflareTask names the page's websiteURL";
  }
  return null;
}

/** The task id a getTaskResult body asks about, as text, or null. */
export function taskIdOf(body) {
  const id = body && body.taskId;
  if (typeof id === "string" && CS_ID.test(id)) return id;
  if (typeof id === "number" && Number.isSafeInteger(id) && id > 0) return String(id);
  // A string id is sent on as a number (forSolver), so it must name the same
  // positive safe integer the numeric form requires: "0" is no task, and a
  // 17+ digit id would round to a different task when converted.
  if (typeof id === "string" && /^\d{1,20}$/.test(id) && BigInt(id) > 0n && BigInt(id) <= BigInt(Number.MAX_SAFE_INTEGER)) return String(BigInt(id));
  return null;
}

/** What is sent to the solver for `call`: only the task (or the task id) the node sent, and the key. Anything else in
 *  the node's body (its own clientKey, a callbackUrl the solver would ping) stays here. A CapSolver answer goes back
 *  to CapSolver as the bare uuid; 2captcha's as its number. */
export function forSolver(call, body, key) {
  if (call !== "createTask") {
    const id = taskIdOf(body);
    return typeof id === "string" && CS_ID.test(id) ? { clientKey: key, taskId: csIdUnwrap(id) } : { clientKey: key, taskId: Number(id) };
  }
  return { clientKey: key, task: body.task };
}

/** Why a member may not start a task now, or null when they may: `mine` tasks their nodes started today, `all` every
 *  member's. */
export function overCap(mine, all) {
  if (mine >= MAX_TASKS_PER_USER_A_DAY) return `a Privy account's nodes start at most ${MAX_TASKS_PER_USER_A_DAY} captcha tasks a day`;
  if (all >= MAX_TASKS_A_DAY) return "the members' captcha tasks for today are spent";
  return null;
}

/** An answer in the protocol's own shape, for a refusal made here: the node reads `errorId` and `errorCode` the same
 *  whether the solver or the gateway said no. */
export const solverError = (code, description) => ({ errorId: 1, errorCode: code, errorDescription: description });

const PROXY_SCHEMES = new Set(["http", "https", "socks4", "socks5"]);

/** Parses CapSolver's single-string proxy (`host:port`, `host:port:user:pass`, `type:host:port[:user:pass]`, or
 *  `http://[user:pass@]host:port`) into 2Captcha's structured `{ proxyType, proxyAddress, proxyPort, proxyLogin?, proxyPassword? }`. */
export function parseProxy(raw) {
  if (typeof raw !== "string") return null;
  const s = raw.trim();
  if (!s) return null;

  if (/^[a-z0-9]+:\/\//i.test(s)) {
    let u;
    try {
      u = new URL(s);
    } catch {
      return null;
    }
    const scheme = u.protocol.replace(/:$/, "").toLowerCase();
    if (!PROXY_SCHEMES.has(scheme)) return null;
    const proxyType = scheme === "https" ? "http" : scheme;
    const proxyAddress = u.hostname;
    const portNum = u.port ? Number(u.port) : scheme === "https" ? 443 : scheme === "http" ? 80 : 0;
    if (!proxyAddress || !Number.isInteger(portNum) || portNum < 1 || portNum > 65535) return null;
    const out = { proxyType, proxyAddress, proxyPort: portNum };
    if (u.username) out.proxyLogin = decodeURIComponent(u.username);
    if (u.password) out.proxyPassword = decodeURIComponent(u.password);
    return out;
  }

  const parts = s.split(":");
  let proxyType = "http";
  let idx = 0;
  if (PROXY_SCHEMES.has(parts[0].toLowerCase())) {
    proxyType = parts[0].toLowerCase() === "https" ? "http" : parts[0].toLowerCase();
    idx = 1;
  }
  const rest = parts.slice(idx);
  if (rest.length < 2) return null;
  const proxyAddress = rest[0].trim();
  if (!proxyAddress || !/^\d{1,5}$/.test(rest[1])) return null;
  const proxyPort = Number(rest[1]);
  if (proxyPort < 1 || proxyPort > 65535) return null;
  const out = { proxyType, proxyAddress, proxyPort };
  if (rest.length >= 3 && rest[2] !== "") out.proxyLogin = rest[2];
  if (rest.length >= 4) out.proxyPassword = rest.slice(3).join(":");
  return out;
}

const TWOCAPTCHA_TO_CAPSOLVER = {
  RecaptchaV2TaskProxyless: "ReCaptchaV2TaskProxyLess",
  RecaptchaV2EnterpriseTaskProxyless: "ReCaptchaV2EnterpriseTaskProxyLess",
  RecaptchaV3TaskProxyless: "ReCaptchaV3TaskProxyLess",
  GeeTestTaskProxyless: "GeeTestTaskProxyLess",
};

/** Translates a validated `createTask` body to the alternate vendor's task shape for failover, or `null` when no
 *  drop-in fallback exists (`AntiCloudflareTask`, `CoordinatesTask`, `GridTask`, or unparseable proxy). */
export function fallbackFor(body) {
  const task = body && body.task;
  if (!task || typeof task !== "object" || Array.isArray(task)) return null;

  if (task.type === "DatadomeSliderTask") {
    if (typeof task.websiteURL !== "string" || !/^https?:\/\//i.test(task.websiteURL)) return null;
    const proxy = parseProxy(task.proxy);
    if (!proxy) return null;
    return {
      vendor: "twocaptcha",
      task: {
        type: "DataDomeSliderTask",
        websiteURL: task.websiteURL,
        captchaUrl: task.captchaUrl,
        userAgent: task.userAgent,
        ...proxy,
      },
    };
  }

  if (task.type === "TurnstileTaskProxyless") {
    const out = {
      type: "AntiTurnstileTaskProxyLess",
      websiteURL: task.websiteURL,
      websiteKey: task.websiteKey,
    };
    const metadata = {};
    if (typeof task.action === "string" && task.action) metadata.action = task.action;
    if (typeof task.data === "string" && task.data) metadata.cdata = task.data;
    if (Object.keys(metadata).length > 0) out.metadata = metadata;
    return { vendor: "capsolver", task: out };
  }

  const csType = TWOCAPTCHA_TO_CAPSOLVER[task.type];
  if (csType) {
    return { vendor: "capsolver", task: { ...task, type: csType } };
  }

  return null;
}

/** Whether a `createTask` response from the primary solver should fail over to the secondary vendor. */
export function shouldFailover(httpStatus, answer) {
  if (!httpStatus || httpStatus < 200 || httpStatus >= 300) return true;
  if (!answer || typeof answer !== "object") return true;
  if (answer.errorId !== 0) return true;
  if (answer.taskId == null || answer.taskId === "") return true;
  return false;
}
