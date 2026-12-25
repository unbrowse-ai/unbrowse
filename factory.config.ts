import { defineFactory } from "@slopmachine/proto";

export default defineFactory({
  name: "unbrowse",
  mode: "repo-factory",
  integrationBranch: "staging",
  stack: {
    data: "sqlite-wal",
    ui: "headless",
    runtime: "native-journal",
    agents: ["claude-agent", "openai-agents", "google-adk", "codegraff", "acp"],
  },
  budgets: {
    dailyCapUsd: 25,
    perPrCapUsd: 5,
    perCiRunCapUsd: 2,
    maxFixRounds: 2,
    maxRebases: 3,
  },
  pstackRoot: "$HOME/.local/share/pstack/skills",
  pinnedSkills: [
    "poteto-mode",
    "architect",
    "tdd",
    "unslop",
    "principle-attack-the-premise",
    "principle-encode-lessons-in-structure",
    "principle-make-operations-idempotent",
    "principle-prove-it-works",
  ],
  compute: ["mac-native", "linux-ci", "sandbox-ephemeral", "acp-fleet"],
  ci: {
    forge: "gitea",
    runner: "access-linux",
    automergeStaging: true,
  },
  deploy: {
    channels: ["dev-preview", "docker-compose"],
    devPreviewFirst: true,
  },
  qa: {
    requiredClasses: [
      "regression",
      "semantic-behavioral",
      "type-boundary",
      "adversarial-chaos",
      "live-surface",
      "formal-mutant",
    ],
  },
});
