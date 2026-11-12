# fixture-gen

`ScratchRustFixtureGenTest.kt` generates the golden fixtures from the Kotlin implementation. It runs inside crosspaste-desktop; see "Golden fixtures" in `docs/REWRITE.md`.

- `generate` writes `crates/crosspaste-core/tests/fixtures/kotlin_golden.json` (`CROSSPASTE_FIXTURE_OUT`).
- `generateCrypto` writes `crates/crosspaste-crypto/tests/fixtures/kotlin_crypto_golden.json` (`CROSSPASTE_CRYPTO_FIXTURE_OUT`). Keys and IVs are random, so every run changes the whole file.
- `generateSchema` writes `crates/crosspaste-storage/tests/fixtures/kotlin_schema.json` (`CROSSPASTE_SCHEMA_FIXTURE_OUT`): `sqlite_master` and `user_version` of a new Kotlin database.
