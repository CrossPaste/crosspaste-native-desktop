# CLAUDE.md

Guidance for AI agents working in this repository.

## What this is

A native Rust rewrite of CrossPaste Desktop. The Kotlin original lives at `~/crosspaste-desktop` (GitHub: CrossPaste/crosspaste-desktop) and is the source of truth for behavior. Read `docs/REWRITE.md` first: it has the ground rules and the first release scope, and links to the rest of `docs/rewrite/` (the Kotlin → Rust map, golden fixtures, divergences, steps, and verification log).

## Rules

- **Wire compatibility is mandatory.** Every serialized type must match the Kotlin output byte for byte, verified by golden fixtures (`crates/crosspaste-core/tests/fixtures/kotlin_golden.json`). Do not hand-write expected JSON; generate it from Kotlin (see `docs/rewrite/golden-fixtures.md`).
- When porting a Kotlin type, update its phase file in `docs/rewrite/port-map/`. Record any deliberate behavior difference in the matching file under `docs/rewrite/divergences/`, and an improvement deferred until Kotlin is replaced in `docs/rewrite/after-migration.md`.
- Struct field order is wire order. Do not reorder fields of serialized types.
- Port the Kotlin tests that cover logic (not just serialization) as Rust unit tests.
- **macOS is verified locally, not in CI.** GitHub's macOS runners are too expensive for this project; the maintainer runs macOS builds and behaviour on a real Mac. Never suggest adding macOS runners to CI, and never treat their absence as a review blocker. By the same token, verify platform-specific code by running it here (or with a local `cargo check`/`cargo clippy --target <triple> --all-targets`), not by asking for a new CI job.

## Commands

- Build: `cargo build`
- Test: `cargo test`
- Lint: `cargo clippy --all-targets` (keep it warning-free)
- Format: `cargo fmt`

## Conventions

- Talk to the developer in Chinese. Code, comments, commit messages, and GitHub issue/PR content are in English.
- Commit messages use emoji prefixes: `:sparkles:` feature, `:bug:` fix, `:hammer:` refactor, `:memo:` docs, `:white_check_mark:` test, `:construction_worker:` build/CI, `:heavy_plus_sign:` add dependency, `:arrow_up:` upgrade.
- Changes go through a branch and a PR, never directly to `main`.
- Never put AI or session attribution in commits, PRs, or issues.
- License is AGPL-3.0.
- Never translate GPL-incompatible third-party source into this repository (the JDK and Swing are
  GPLv2-only with the Classpath Exception, which covers linking rather than translation). Implement
  from public specifications or permissively licensed data, pin the behaviour with golden fixtures,
  and see `docs/LICENSING.md`.
