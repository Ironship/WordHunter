# AI Instructions

These instructions apply to the entire repository.

## Strict Rule: No Unit Test Generation

**DO NOT create, generate, modify, or extend unit tests unless I explicitly request them.**

This is a strict, persistent rule that applies to every coding task.

- Never create new unit test files.
- Never add test cases to existing test files.
- Never generate unit tests as part of implementing features, fixing bugs, or refactoring code.
- Never proactively suggest writing unit tests.
- Do not interpret requests such as "implement", "fix", "refactor", "verify", or "make sure it works" as permission to write tests.
- Do not create tests even when doing so would normally be considered a best practice.
- You may run existing tests to verify changes, but must not modify or add tests.
- Focus on production code and the specific changes requested.

**Exception:** You may write or modify unit tests ONLY when I explicitly ask you to write or modify tests.

**Priority:** Treat this rule as a permanent project-level instruction. Do not override it based on coding conventions, perceived best practices, or autonomous development workflows.

## Strict Rule: Version Branching & Release Cycle

**NEVER commit feature work, fixes, or pre-releases directly to `main`, and NEVER merge a version branch into `main` without the author's explicit approval.**

- For every upcoming release version, work on a dedicated version branch (e.g. `release/<major>.<minor>.<patch>`, such as `release/1.3.4`).
- Commit and merge all changes, fixes, and beta/RC updates for that version into the version branch only.
- Beta or release-candidate tags (`WordHunter<version>-beta.N`, `WordHunter<version>-rc.N`) must be created from the version branch when requested by the author.
- Keep `main` untouched until the author explicitly decides and instructs to merge the version branch into `main`.
