// System One requests served by Cloudflare Workers AI. A member names the model: `clef` (27B) or `clef-flash` (9B,
// about 3x faster per decision). Nodes browse on Flash (`decide.rpc-clef-browse`, Lewis, 9 December 2026).
export const CLEF_SCOPE = "clef";
export const MODELS = { clef: "@cf/cloudflare/clef", "clef-flash": "@cf/cloudflare/clef-flash" };
export const MAX_BODY_BYTES = 512 * 1024;
const MAX_QUESTIONS = 64;
const QUESTION_TYPES = new Set(["choice", "noul", "score"]);

const isMap = (value) => value && typeof value === "object" && !Array.isArray(value);

export async function readClefInput(request) {
  if (Number(request.headers.get("content-length")) > MAX_BODY_BYTES) {
    return { status: 413, error: "System One request exceeds maximum size" };
  }
  const reader = request.body?.getReader();
  if (!reader) return { status: 400, error: "expected a bounded Clef System One JSON body" };

  const decoder = new TextDecoder("utf-8", { fatal: true });
  let bytes = 0;
  let text = "";
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      bytes += value.length;
      if (bytes > MAX_BODY_BYTES) {
        await reader.cancel();
        return { status: 413, error: "System One request exceeds maximum size" };
      }
      text += decoder.decode(value, { stream: true });
    }

    const body = JSON.parse(text + decoder.decode());
    if (!isMap(body) || !Object.hasOwn(MODELS, body.model) || body.state == null || !isMap(body.questions)) {
      return { status: 400, error: `expected a bounded Clef System One request with model ${Object.keys(MODELS).map((m) => `"${m}"`).join(" or ")}` };
    }
    const entries = Object.entries(body.questions);
    if (entries.length === 0 || entries.length > MAX_QUESTIONS ||
        entries.some(([, question]) => !isMap(question) || !QUESTION_TYPES.has(question.type))) {
      return { status: 400, error: "expected 1 to 64 questions of type choice, noul, or score" };
    }
    // A choice with one possible answer is already answered. The model refuses a choice with fewer than two criteria,
    // and that refusal fails the whole decision, so the gateway answers it and asks the model the rest.
    const asked = {};
    const settled = {};
    for (const [name, question] of entries) {
      if (question.type !== "choice") { asked[name] = question; continue; }
      const options = isMap(question.criteria) ? Object.keys(question.criteria) : [];
      if (options.length === 0) return { status: 400, error: `choice question "${name}" names no answer` };
      if (options.length === 1) {
        settled[name] = { type: "choice", choice: options[0], probabilities: { [options[0]]: 1 }, confidence: 1 };
      } else {
        asked[name] = question;
      }
    }
    return { model: body.model, workersModel: MODELS[body.model], input: { model: body.model, state: body.state, questions: asked }, settled };
  } catch {
    // Stop reading after a bad chunk or a stream error.
    await reader.cancel().catch(() => {});
    return { status: 400, error: "expected a valid UTF-8 JSON Clef System One request" };
  } finally {
    reader.releaseLock();
  }
}

/** Ask the model the questions it can answer, and put the gateway's own answers beside its. A refusal is thrown with
 *  the model's reason. */
export async function answerClef(ai, read) {
  const order = (answers) => Object.fromEntries(
    Object.keys({ ...read.settled, ...read.input.questions }).map((name) => [name, answers[name]]).filter(([, v]) => v !== undefined),
  );
  if (Object.keys(read.input.questions).length === 0) {
    return { model: read.model, answers: order(read.settled), usage: { input_tokens: 0, output_tokens: 0 } };
  }
  const reply = await ai.run(read.workersModel, read.input);
  if (!isMap(reply)) return reply;
  return { ...reply, answers: { ...read.settled, ...(isMap(reply.answers) ? reply.answers : {}) } };
}

/** What a caller is told when the model did not answer: that, and the model's own reason. */
export function clefRefusal(error) {
  const why = String(error?.message ?? error ?? "").replace(/\s+/g, " ").trim().slice(0, 600);
  return why ? `Clef did not answer: ${why}` : "Clef did not answer";
}
