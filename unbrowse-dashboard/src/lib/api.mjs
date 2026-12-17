// The Worker's HTTP doors besides the page: CI posts a run (signed), anyone reads the runs.
import { listRuns, listSites, saveRun } from "./db.mjs";
import { checkRecord } from "./record.mjs";
import { verify } from "./sign.mjs";

const json = (body, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", "cache-control": "no-store" } });

const MAX_INGEST_BYTES = 1_000_000;

/** The request's body as text, or null when it is longer than `limit` bytes: read no more of it than the
    limit allows, so a body of any size is refused without being kept whole first. */
async function readCapped(request, limit) {
  const declared = Number(request.headers.get("content-length"));
  if (Number.isFinite(declared) && declared > limit) return null;
  if (!request.body) return "";
  const reader = request.body.getReader();
  const chunks = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > limit) {
      await reader.cancel();
      return null;
    }
    chunks.push(value);
  }
  const all = new Uint8Array(size);
  let at = 0;
  for (const c of chunks) {
    all.set(c, at);
    at += c.byteLength;
  }
  return new TextDecoder().decode(all);
}

export const isBranch = (b) => typeof b === "string" && /^[\w./-]{1,100}$/.test(b);

export async function handleApi(request, env) {
  const url = new URL(request.url);
  if (url.pathname === "/healthz") {
    const row = await env.DB.prepare("SELECT COUNT(*) AS n, MAX(received_at) AS last FROM runs").first();
    return json({ ok: true, runs: row?.n ?? 0, last_received: row?.last ?? null });
  }
  if (url.pathname === "/api/ingest") {
    if (request.method !== "POST") return json({ error: "POST only" }, 405);
    const body = await readCapped(request, MAX_INGEST_BYTES);
    if (body === null) return json({ error: "too large" }, 413);
    const refused = await verify(env.INGEST_KEY, body, request.headers.get("x-dashboard-time"), request.headers.get("x-dashboard-signature"));
    if (refused) return json({ error: refused }, 401);
    let parsed;
    try {
      parsed = JSON.parse(body);
    } catch {
      return json({ error: "not JSON" }, 400);
    }
    const { record, error } = checkRecord(parsed);
    if (error) return json({ error }, 400);
    await saveRun(env.DB, record);
    return json({ ok: true, run_id: record.run_id });
  }
  if (url.pathname === "/api/runs" && request.method === "GET") {
    const branch = isBranch(url.searchParams.get("branch")) ? url.searchParams.get("branch") : "staging";
    const days = Math.min(Math.max(Number(url.searchParams.get("days")) || 60, 1), 365);
    return json({ runs: await listRuns(env.DB, { branch, days }) });
  }
  if (url.pathname === "/api/sites" && request.method === "GET") {
    const run = Number(url.searchParams.get("run"));
    if (!Number.isSafeInteger(run)) return json({ error: "run" }, 400);
    return json({ sites: await listSites(env.DB, run) });
  }
  return null;
}
