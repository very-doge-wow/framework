export default {
  extends: ["@commitlint/config-angular"],
  rules: {
    // Angular's types plus `chore`, which Renovate uses for dependency updates.
    "type-enum": [
      2,
      "always",
      ["build", "chore", "ci", "docs", "feat", "fix", "perf", "refactor", "revert", "style", "test"],
    ],
  },
};
