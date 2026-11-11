# CLAUDE.md

Guidance for AI agents working in this repository.

## What this is

A native Rust rewrite of CrossPaste Desktop. The Kotlin original lives at `~/crosspaste-desktop` (GitHub: CrossPaste/crosspaste-desktop) and is the source of truth for behavior. Read `docs/REWRITE.md` first: it has the ground rules, the Kotlin → Rust map, and progress.

## Rules

- **Wire compatibility is mandatory.** Every serialized type must match the Kotlin output byte for byte, verified by golden fixtures (`crates/crosspaste-core/tests/fixtures/kotlin_golden.json`). Do not hand-write expected JSON; generate it from Kotlin (see `docs/REWRITE.md`).
- When porting a Kotlin type, update the map in `docs/REWRITE.md`. Record any deliberate behavior difference under "Known, intentional divergences".
- Struct field order is wire order. Do not reorder fields of serialized types.
- Port the Kotlin tests that cover logic (not just serialization) as Rust unit tests.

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
