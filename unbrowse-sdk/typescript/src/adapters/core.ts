// What every framework adapter shares: which tools to give, and running one against the node. Each adapter
// (ai-sdk.ts, langchain.ts, mastra.ts, openai-agents.ts) only wraps these in its framework's tool type.
import { UnbrowseNode, type UnbrowseNodeOptions } from "../client.js";
import { UnbrowseError } from "../http.js";
import type { AgentPrimitives, PrimitiveArgs } from "../generated.js";
import { TOOLS, type ToolName, type ToolSpec } from "./tools.js";

export { TOOLS, type ToolName, type ToolSpec, type InputSchema } from "./tools.js";

/**
 * The tools an adapter gives when `include` is left out. `browse` (driving the node's browser by hand) and `report`
 * come only when `include` names them.
 */
export const DEFAULT_TOOLS: readonly ToolName[] = ["do", "search", "call", "logins", "whoami"];

export type UnbrowseToolsOptions = {
  /**
   * Which tools to give, by name with or without `unbrowse_`: `["do", "search"]`. Defaults to `DEFAULT_TOOLS`. Add
   * `"browse"` for pages that need clicks or typing: `[...DEFAULT_TOOLS, "browse"]`.
   */
  include?: readonly (ToolName | `unbrowse_${ToolName}`)[];
};

/** A failed tool call, as the MCP server answers one (`{ error }`), with the client's `code` for it. */
export type ToolError = { error: string; code: string; hint?: string };

/** The client the tools use: the one given, one made from the options given, or `new Unbrowse()` (env). */
export function nodeOf(node?: UnbrowseNode | UnbrowseNodeOptions): UnbrowseNode {
  return node instanceof UnbrowseNode ? node : new UnbrowseNode(node ?? {});
}

/** The tools `include` asks for, in the order it names them; an unknown name throws, naming the ones there are. */
export function chosen(opts: UnbrowseToolsOptions = {}): ToolSpec[] {
  const names = opts.include ?? DEFAULT_TOOLS;
  return names.map((n) => {
    const short = (n.startsWith("unbrowse_") ? n.slice("unbrowse_".length) : n) as ToolName;
    // Own keys only: "constructor"/"toString" are inherited from Object.prototype, not tools.
    const spec = Object.hasOwn(TOOLS, short) ? TOOLS[short] : undefined;
    if (!spec) throw new Error(`no Unbrowse tool ${n}: there are ${Object.keys(TOOLS).join(", ")}`);
    return spec;
  });
}

// A node without a browser can still call the routes it has and other contributors' routes; only walking a page it
// hasn't learned needs one. A node that has the browser add-on names the case itself (`code: "browser_missing"` in its
// answer, which an SDK that knows the code raises as BrowserMissingError and an older one as a 422) and says how to get
// the browser (`install`, a command for a script); the model is told the app's way, never a command to type, since its
// person may have no terminal. An older node says it only in its words, which the pattern catches.
const NO_BROWSER = /has no browser|downloading its browser/i;
const STILL = "unbrowse_do still calls the routes the node has, and routes other contributors list for the site";

function browserHint(e: UnbrowseError): string {
  const said = (e.body ?? {}) as { browser?: unknown; install?: unknown };
  if (said.browser === "installing") return `The node is fetching its browser now: try again in a minute. Meanwhile ${STILL}.`;
  return `This node has no browser, so it can't walk a page it hasn't learned. ${STILL}; ask the owner to install Chrome, or to download Chrome for Testing in the Unbrowse app's Settings, for the rest.`;
}

/** A thrown error as the tool's answer, so the model reads what went wrong instead of the run crashing. */
export function toolError(e: unknown): ToolError {
  if (e instanceof UnbrowseError) {
    const named = (e.body as { code?: unknown } | undefined)?.code === "browser_missing";
    const missing = named || e.name === "BrowserMissingError" || e.code === "browser_missing" || NO_BROWSER.test(e.message);
    return { error: e.message, code: missing ? "browser_missing" : e.code, ...(missing && { hint: browserHint(e) }) };
  }
  return { error: e instanceof Error ? e.message : String(e), code: "error" };
}

/** A string-valued map (a route's inputs): the node takes strings, and a model may send a number or a boolean.
 * A value that is itself an object or a list goes as its JSON text, as the Python adapter sends it, never as
 * `[object Object]`. */
const isStringMap = (s: Record<string, unknown> | undefined) =>
  s?.type === "object" && (s.additionalProperties as { type?: string } | undefined)?.type === "string";

/**
 * An argument as its schema says: a string-valued map's values as strings, and a list of records (a batch's
 * pages) with only each record's own arguments, theirs read the same way, so a page's own inputs are strings as
 * the call's are.
 */
function asSchema(s: Record<string, unknown> | undefined, v: unknown): unknown {
  if (isStringMap(s) && typeof v === "object" && v !== null && !Array.isArray(v)) {
    // Missing inputs use the route defaults. Nulls inside a JSON value remain part of that value.
    return Object.fromEntries(
      Object.entries(v)
        .filter(([, x]) => x !== null && x !== undefined)
        .map(([n, x]) => [n, asText(x)]),
    );
  }
  const props = (s?.items as { properties?: Record<string, Record<string, unknown>> } | undefined)?.properties;
  if (props && Array.isArray(v)) {
    return v.map((page) =>
      typeof page === "object" && page !== null && !Array.isArray(page)
        ? Object.fromEntries(
            Object.entries(page as object)
              .filter(([n, x]) => Object.hasOwn(props, n) && x !== null && x !== undefined)
              .map(([n, x]) => [n, asSchema(props[n], x)]),
          )
        : page,
    );
  }
  return v;
}

/**
 * Runs one tool against the node and answers what the MCP server would: the node's own JSON, in its snake case, or
 * `{ error, code }` when the call fails. It never throws for a failed call. A caller that gives up on the call
 * (`signal`, as a framework hands its tools when the run is cancelled) ends it instead: the abort is the caller's,
 * so it is thrown, never answered as the tool's own failure.
 */
export async function runTool(node: UnbrowseNode, spec: ToolSpec, input: unknown, signal?: AbortSignal): Promise<unknown> {
  try {
    const args: Record<string, unknown> = {};
    for (const [k, v] of Object.entries((input ?? {}) as Record<string, unknown>)) {
      // A model in non-strict mode may send null for an argument it leaves out.
      if (!Object.hasOwn(spec.inputSchema.properties, k) || v === null || v === undefined) continue;
      args[k] = asSchema(spec.inputSchema.properties[k], v);
    }
    // As the MCP server answers a call missing an argument it needs.
    const absent = (k: string) => args[k] === undefined || args[k] === "";
    const missing = spec.inputSchema.required.find(absent);
    if (missing) return { error: `${spec.name} needs ${missing}`, code: "bad_request" } satisfies ToolError;
    // And one of the argument sets the call takes one of in full (a goal, or an ask to collect): with none, the first
    // set's first missing name, as the MCP server says it.
    const groups = spec.needsOneOf ?? [];
    if (groups.length && !groups.some((g) => g.every((k) => !absent(k)))) {
      return { error: `${spec.name} needs ${groups[0].find(absent)}`, code: "bad_request" } satisfies ToolError;
    }
    // Every page this client opens is in its own session, as the MCP server keeps each client's: a session the model
    // names is one of this client's.
    if ("session" in spec.inputSchema.properties) args.session = args.session ? `${node.session}:${args.session}` : node.session;
    const tool = spec.name as keyof AgentPrimitives;
    return await node.primitive(tool, args as PrimitiveArgs<typeof tool>, signal);
  } catch (e) {
    if (signal?.aborted) throw e;
    return toolError(e);
  }
}

/** The answer as text, for frameworks whose tools answer a string. */
export function asText(v: unknown): string {
  return typeof v === "string" ? v : JSON.stringify(v ?? null);
}
