// The gateway's residential exit, for a member node that has none of its own.
//
//   GET /<network>/<pass>/proxy  ->  { proxy, expires }
//
// A wall's pass — Cloudflare's `cf_clearance`, DataDome's cookie — belongs to the IP and UA that solved it, so a node
// that has no proxy to solve from walks through this one: it is the same exit the node's browser and the solver use
// (`src/captcha.js`). Held here as a secret (`UNBROWSE_PROXY`), never in the config or a log. Kept apart from the
// Worker, as `gate.js` and `captcha.js` are, so the tests run it under plain node.

/** How long a node may keep the address it was given: the exit itself outlives it, and the answer says what it is. */
export const EXPIRES = 600;

/** The shape the node's own proxy pin takes: an address it can hand its browser (`unbrowse-node` `proxy::pinned`). */
const A_PROXY = /^(https?|socks5h?):\/\/[^\s/]+$/i;

/** The exit this gateway holds, or null when it holds none (or a line that isn't a proxy address). */
export function exitOf(env) {
  const line = String((env && env.UNBROWSE_PROXY) || "").trim();
  return A_PROXY.test(line) ? line : null;
}

/** What a member node is told: the exit, and when to ask again. */
export function answer(env, nowS) {
  const proxy = exitOf(env);
  return proxy ? { proxy, expires: nowS + EXPIRES, note: "walk and solve through it: a wall's cookie belongs to the IP and UA that earned it" } : null;
}
