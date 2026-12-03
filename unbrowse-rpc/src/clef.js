// System One requests for the same Clef Flash model used by the Zig learner.
export const CLEF_SCOPE = "clef";
export const CLEF_MODEL = "@cf/cloudflare/clef-flash";
const MODEL = "clef-flash";
const MAX_BODY_BYTES = 512 * 1024;
const MAX_QUESTIONS = 64;
const QUESTION_TYPES = new Set(["choice", "noul", "score"]);

const isMap = (value) => value && typeof value === "object" && !Array.isArray(value);

export async function readClefInput(request) {
  if (Number(request.headers.get("content-length")) > MAX_BODY_BYTES) return { status: 413 };
  const reader = request.body?.getReader();
  if (!reader) return { status: 400 };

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
        return { status: 413 };
      }
      text += decoder.decode(value, { stream: true });
    }

    const body = JSON.parse(text + decoder.decode());
    if (!isMap(body) || body.model !== MODEL || body.state == null || !isMap(body.questions)) {
      return { status: 400 };
    }
    const questions = Object.values(body.questions);
    if (questions.length === 0 || questions.length > MAX_QUESTIONS ||
        questions.some((question) => !isMap(question) || !QUESTION_TYPES.has(question.type))) {
      return { status: 400 };
    }
    return { input: { model: MODEL, state: body.state, questions: body.questions } };
  } catch {
    // Stop reading after a bad chunk or a stream error.
    await reader.cancel().catch(() => {});
    return { status: 400 };
  } finally {
    reader.releaseLock();
  }
}
