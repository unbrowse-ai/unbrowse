"""Check the three responses saved during an agent-driven replay in order."""
import json
from pathlib import Path

def response(name):
    return json.loads((Path(".contract-runs/replay") / (name + ".json")).read_text())

first, second, unknown = map(response, ["replay", "replay2", "wrong"])
assert first["ok"] and second["ok"] and first["data"] != second["data"]
assert not unknown.get("ok") and "query" in str(unknown.get("error")), "unknown input did not produce a correction"
print("REPLAY_AGENT_OK distinct_answers=2 correction=query")
