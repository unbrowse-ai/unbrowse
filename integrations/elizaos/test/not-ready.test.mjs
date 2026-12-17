// An action whose token is gone when its handler runs: answered as text, as the handler promises, not thrown.
import { test } from "node:test";
import assert from "node:assert/strict";
import { UnbrowseService, doAction } from "../dist/index.js";

test("an action run with no agent token answers instead of throwing, without asking the model", async () => {
  const settings = { UNBROWSE_NODE: "http://127.0.0.1:1" };
  const services = new Map();
  let modelCalls = 0;
  const rt = {
    agentId: "agent-1",
    character: { name: "Ada" },
    getSetting: (k) => settings[k] ?? null,
    getService: (t) => services.get(t) ?? null,
    composeState: async () => ({ values: { agentName: "Ada", recentMessages: "" }, data: {}, text: "" }),
    useModel: async () => {
      modelCalls++;
      return "<response><goal>search stories</goal></response>";
    },
  };
  services.set(UnbrowseService.serviceType, await UnbrowseService.start(rt));
  const message = { id: "m-1", entityId: "u-1", roomId: "r-1", content: { text: "find stories", source: "test" } };
  assert.equal(await doAction.validate(rt, message), false, "no token: the action is off");

  const said = [];
  const result = await doAction.handler(rt, message, undefined, {}, async (c) => (said.push(c), []));
  assert.equal(result.success, false);
  assert.match(result.error, /UNBROWSE_AGENT_TOKEN/);
  assert.match(said[0].text, /UNBROWSE_AGENT_TOKEN/);
  assert.equal(modelCalls, 0, "parameters are not read for an action that is off");
});
