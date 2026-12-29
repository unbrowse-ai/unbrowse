import { defineModels } from "@slopmachine/proto";

// Pin concrete models per role via `slopmachine models swap <role> <sdk:model> --verify`
// or environment overrides. Builder and adversary MUST remain on distinct model families.
export default defineModels({
  roles: {
    architect: {
      sdk: "acp",
      model: process.env.SLOPMACHINE_MODEL_ARCHITECT ?? "pin-architect-model",
      family: "google",
      budgetUsd: 2.0,
    },
    builder: {
      sdk: "claude-agent",
      model: process.env.SLOPMACHINE_MODEL_BUILDER ?? "pin-builder-model",
      family: "anthropic",
      budgetUsd: 3.0,
    },
    critic: {
      sdk: "openai-agents",
      model: process.env.SLOPMACHINE_MODEL_CRITIC ?? "pin-critic-model",
      family: "openai",
      budgetUsd: 1.5,
    },
    adversary: {
      sdk: "codegraff",
      model: process.env.SLOPMACHINE_MODEL_ADVERSARY ?? "pin-adversary-model",
      family: "openai",
      budgetUsd: 1.5,
    },
    fast: {
      sdk: "google-adk",
      model: process.env.SLOPMACHINE_MODEL_FAST ?? "pin-fast-model",
      family: "google",
      budgetUsd: 0.25,
    },
  },
  failover: {
    mode: "explicit-only",
    onQuotaExhausted: {
      builder: ["acp:codex", "acp:agy"],
      adversary: ["acp:agy", "acp:claude"],
    },
  },
});
