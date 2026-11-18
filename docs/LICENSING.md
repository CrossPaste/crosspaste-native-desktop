# Licensing and third-party provenance

CrossPaste Native Desktop is AGPL-3.0. That licence is incompatible with code derived from
GPLv2-only sources, so this repository does not translate such sources into Rust.

## Rules for matching another implementation

- Do not translate GPL-incompatible source. The JDK and Swing are GPLv2-only with the Classpath
  Exception, and the exception covers linking, not translation. AGPL-3.0 cannot absorb the result.
- Implement from the specifications (RFCs, format specifications) or from permissively licensed
  data, and pin the behaviour with the golden fixtures.
- Where the specification leaves room, derive the behaviour by asking the reference implementation
  as a black box, and record it in the fixture or in a test that says where the value came from.
- Unmatched behaviour goes in "Known, intentional divergences" in [`REWRITE.md`](REWRITE.md), with
  the concrete input.
- Record the provenance of ported or generated data (the source and its licence) next to the file.

## Current state

- `crosspaste-core::net::java_url` is implemented from RFC 2396/3986, RFC 2732, and the JVM's
  documented and observable behaviour. It reuses no JDK source text, structure, or masks, and is
  checked against `kotlin_pasteboard_golden.json` `urls` and by differential testing against JBR
  25 (the JVM CrossPaste ships).
- `crosspaste-core::rtf` (and the character tables in `rtf/charsets.rs`) is still a close port of
  Swing's `RTFParser`/`RTFReader` and of the JDK's `charsets/*.txt` tables. It has to be
  reimplemented from the RTF specification (and the tables regenerated from the Unicode
  Consortium's mapping data, with its notice) before the first binary release.
