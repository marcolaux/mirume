# 09. Foundation crates

Researched 2026-12-12. Versions, latest-release dates and licences come from the crates.io API (`/api/v1/crates/<name>`): "last release" is the publish date of the newest version listed. Feature-level claims (for example, how a client trusts a custom root certificate) are from prior knowledge and were not checked against docs.rs; they are marked where relevant.

## 1. HTTP client and TLS

| Crate | Version | Last release | Licence | Verdict |
|---|---|---|---|---|
| reqwest | 0.13.5 | 2026-09-08 | MIT OR Apache-2.0 | **Chosen.** Async, streaming bodies, multipart, rustls option. |
| ureq | 3.6.0 | 2026-12-05 | MIT OR Apache-2.0 | Small blocking client. Good for CLIs; weaker fit for streaming multipart and concurrent downloads. |
| hyper | 1.13.1 | 2026-12-07 | MIT | Too low-level; we would rebuild reqwest. |
| isahc | 2.0.2 | 2026-10-21 | MIT | Wraps libcurl (C dependency). Avoid for a small binary. |
| rustls | 0.23.49 | 2026-12-11 | Apache-2.0 OR ISC OR MIT | **Chosen TLS backend.** Pure Rust, no system OpenSSL, identical on all three desktop OSes. |
| native-tls | 0.2.18 | 2026-02-18 | MIT OR Apache-2.0 | Uses Secure Transport / SChannel / OpenSSL. Only needed if corporate trust stores must be honoured automatically. |

Recommendation: reqwest with the rustls backend and default features off except what we need (json, multipart, stream). Trust a user-supplied self-signed certificate by loading the PEM the user pinned and adding it as a root (`Certificate::from_pem` plus `add_root_certificate`), so verification stays on. Keep `danger_accept_invalid_certs` out of the default path; if offered at all, scope it to one server profile and show a warning. Streaming download with progress uses `bytes_stream()` and writes to a temp file in the cache directory, then renames. Immich needs the `x-api-key` header, JSON bodies and multipart uploads, all covered by reqwest. Caveat: the `reqwest` feature names changed across 0.12 to 0.13 — check the feature list before pinning.

## 2. JSON and serialisation

| Crate | Version | Last release | Licence | Verdict |
|---|---|---|---|---|
| serde | 1.0.230 | 2026-12-08 | MIT OR Apache-2.0 | **Chosen.** De facto standard. |
| serde_json | 1.0.157 | 2026-12-07 | MIT OR Apache-2.0 | **Chosen.** Default JSON backend. |
| simd-json | 0.19.0 | 2026-10-27 | Apache-2.0 OR MIT | SIMD parser; mutates input buffer and adds build complexity. Only if profiling shows JSON parsing matters. |
| sonic-rs | 0.5.12 | 2026-11-19 | Apache-2.0 | Fast SIMD parser from ByteDance/CloudWeGo; less mature ecosystem. Same verdict as simd-json. |

Recommendation: serde plus serde_json. Immich responses are small metadata JSON; network latency over a 100 Mbit NAS or internet dominates parsing cost. Revisit only with a measured bottleneck. Use `#[serde(rename_all = "camelCase")]` on Immich DTOs and `deny_unknown_fields` only in tests.

## 3. Error handling

| Crate | Version | Last release | Licence | Verdict |
|---|---|---|---|---|
| thiserror | 2.0.21 | 2026-09-23 | MIT OR Apache-2.0 | **Chosen for library crates.** Typed enums. |
| anyhow | 1.0.105 | 2026-11-23 | MIT OR Apache-2.0 | **Chosen for the app and binaries.** Context chains at the top level. |
| eyre | 0.6.14 | 2026-08-11 | MIT OR Apache-2.0 | Viable alternative to anyhow with custom report handlers. Not needed. |
| color-eyre | 0.6.5 | 2025-05-30 | MIT OR Apache-2.0 | Pretty backtraces. Last release is seven months old; not worth the extra dependency tree in a GUI app. |
| snafu | 0.9.2 | 2026-07-21 | MIT OR Apache-2.0 | Context-selector style. Capable but less common; thiserror is simpler to read. |

Recommendation: thiserror in each library crate (typed errors the UI can match on, such as "Immich unauthorised" or "certificate untrusted"), anyhow in the application shell and CLI tools. Do not expose anyhow across library boundaries.

## 4. Logging

| Crate | Version | Last release | Licence | Verdict |
|---|---|---|---|---|
| tracing | 0.1.44 | 2025-12-18 | MIT | **Chosen.** Structured spans and events. |
| tracing-subscriber | 0.3.23 | 2026-03-13 | MIT | **Chosen.** Filters (`EnvFilter`) and formatting. |
| tracing-appender | 0.2.5 | 2026-04-17 | MIT | **Chosen for rotating files.** Non-blocking writer plus daily/hourly rotation. |
| log | 0.4.35 | 2026-10-30 | MIT OR Apache-2.0 | Facade only; `tracing` can consume it via `tracing-log`. |
| fern | 0.7.1 | 2024-12-15 | MIT | Simple but stale. |
| flexi_logger | 0.32.1 | 2026-12-09 | MIT OR Apache-2.0 | Active, with size-based rotation and cleanup. Good fallback if size-based rotation is required. |

Recommendation: tracing, tracing-subscriber and tracing-appender. Spans on scan and sync make it easy to see where NAS time goes. Keep file logging off by default, matching the Swift app's "debug logs when that setting is on" rule. Size-based cap: tracing-appender only rotates by time, so if we need a size cap, add a small cleanup task that deletes old files, or use flexi_logger.

## 5. Localisation

| Crate | Version | Last release | Licence | Verdict |
|---|---|---|---|---|
| fluent-bundle | 0.16.0 | 2025-05-22 | Apache-2.0 OR MIT | **Chosen core.** Mozilla Fluent message format; plurals and selectors. |
| fluent | 0.17.0 | 2025-05-23 | Apache-2.0 OR MIT | Higher-level wrapper over fluent-bundle; use if its API suits. |
| i18n-embed | 0.16.0 | 2025-07-09 | MIT | Embeds Fluent files and picks the language; pairs with fluent. |
| rust-i18n | 4.2.4 | 2026-09-29 | MIT | `t!` macro with YAML/JSON/TOML sources. Simpler, but plural handling is weaker than Fluent. |
| icu | 2.4.0 | 2026-10-22 | Unicode-3.0 | **Chosen for number, date and plural-rule formatting.** Data is compiled in or loaded in a data blob; check binary-size impact. |
| sys-locale | 0.3.2 | 2024-11-01 | MIT OR Apache-2.0 | **Chosen for OS language.** Tiny and stable, but not updated since 2024. |

Recommendation: Fluent (via i18n-embed for embedding and language negotiation) for strings, with icu for numbers, dates and CLDR plural categories used by Fluent. This matches the Swift app's String Catalogs model (English base, German maintained alongside) and makes adding more languages a file-drop. Check that icu's compiled data does not bloat the binary beyond budget; if it does, trim to the locales shipped. The sys-locale age is not a blocker, since the crate is small and platform-API based.

## 6. Dates and time zones

| Crate | Version | Last release | Licence | Verdict |
|---|---|---|---|---|
| jiff | 1.1.1 | 2026-12-09 | Unlicense OR MIT | **Chosen.** Keeps the UTC offset in `Zoned`, has strftime and a bundled or system tz database. |
| chrono | 0.4.46 | 2026-12-10 | MIT OR Apache-2.0 | Mature and widely used. Offsets are fixed unless paired with chrono-tz. |
| chrono-tz | 0.10.4 | 2025-07-11 | MIT OR Apache-2.0 | Compile-time tz database; adds size. |
| time | 0.3.55 | 2026-08-01 | MIT OR Apache-2.0 | Good, but time-zone support needs extra work. |

Recommendation: jiff. Capture times in EXIF/XMP carry an offset, and jiff's `Zoned` preserves it while sorting uses an absolute `Timestamp`. Where the file system date is the fallback, use the modification date, never the creation date, as the Swift app does. Verify the chosen tz feature (system or bundled) in a Linux and Windows build, since the default may differ.

## 7. Settings, app directories and secrets

| Crate | Version | Last release | Licence | Verdict |
|---|---|---|---|---|
| dirs | 7.0.0 | 2026-09-05 | MIT OR Apache-2.0 | **Chosen for app directories.** Maintained; hosted on Codeberg. |
| directories | 6.0.0 | 2025-01-12 | MIT OR Apache-2.0 | Works, but dirs is newer. |
| etcetera | 0.11.0 | 2025-10-28 | MIT OR Apache-2.0 | Uses XDG on all platforms; not the macOS/Windows native layout. |
| confy | 2.0.0 | 2025-10-27 | MIT/X11 OR Apache-2.0 | Convenience wrapper over serde; fine but hides the file format. |
| figment | 0.10.19 | 2024-05-17 | MIT OR Apache-2.0 | Layered config. Stale since mid-2024 and more than we need. |
| keyring | 4.2.0 | 2026-08-29 | MIT OR Apache-2.0 | **Chosen for the API key.** Uses Keychain, Credential Manager and Secret Service. |

Recommendation: dirs for paths and serde with a small TOML file for settings, with no layered config crate. Store the Immich API key with keyring, never in the settings file. Verify keyring's per-platform backends on Linux (Secret Service needs a running daemon; provide a clear error and fall back to prompting) and check its v4 API, since the major version jumped.

## 8. IDs and hashing

| Crate | Version | Last release | Licence | Verdict |
|---|---|---|---|---|
| uuid | 1.29.3 | 2026-11-17 | Apache-2.0 OR MIT | **Chosen for IDs.** Enable v7 (time-ordered) for database keys. |
| ulid | 3.0.0 | 2026-07-16 | MIT | Good alternative; uuid is more standard for interop. |
| blake3 | 1.8.9 | 2026-12-01 | CC0-1.0 OR Apache-2.0 | **Chosen for content hashing.** Very fast, parallel, and supports mmap or streaming. |
| sha2 | 0.11.3 | 2026-11-30 | MIT OR Apache-2.0 | Use where an external format needs SHA-256 (for example, Immich checksums). |
| xxhash-rust | 0.8.21 | 2026-11-15 | BSL-1.0 | Non-cryptographic checksum for cache keys if blake3 is too slow; licence is permissive. |

Recommendation: uuid v7 for record IDs, blake3 for content identity and cache keys, sha2 only where an API demands it. Compute hashes on a streaming reader, not from a full-file read on NAS.

## 9. Command-line tools

| Crate | Version | Last release | Licence | Verdict |
|---|---|---|---|---|
| clap | 4.6.10 | 2026-11-24 | MIT OR Apache-2.0 | **Chosen.** Derive API, help and completions. |
| argh | 0.1.19 | 2026-03-16 | BSD-3-Clause | Smaller, Google-maintained; fewer features. |
| lexopt | 0.3.2 | 2026-02-28 | MIT | Minimal parser; manual help. Good if binary size is the only concern. |

Recommendation: clap with the derive feature for scanbench-style probes. Disable default features that pull in colour and suggestions if the binary budget matters. The probes are not shipped to end users, so this matters little.

## 10. Testing and benchmarking

| Crate | Version | Last release | Licence | Verdict |
|---|---|---|---|---|
| insta | 1.49.0 | 2026-10-03 | Apache-2.0 | **Chosen for snapshots** (metadata, Immich DTOs, UI text). |
| proptest | 1.12.0 | 2026-10-10 | MIT OR Apache-2.0 | **Chosen for property tests** (path mapping, sort order, date parsing). |
| criterion | 0.8.2 | 2026-02-04 | Apache-2.0 OR MIT | **Chosen for benchmarks.** Statistical reports. |
| divan | 0.1.21 | 2025-04-10 | MIT OR Apache-2.0 | Lighter benchmark harness; stale since April 2025. |
| tempfile | 3.27.0 | 2026-03-11 | MIT OR Apache-2.0 | **Chosen for temp directories** in tests. |
| cargo-nextest | 0.9.152 | 2026-11-13 | Apache-2.0 OR MIT | Recommended runner for faster parallel tests. |

Recommendation: insta, proptest, criterion and tempfile, with cargo-nextest as the runner. Benchmark the NAS scan path with a fixture-based harness, mirroring `scanbench`.

## 11. Small utilities

| Crate | Version | Last release | Licence | Verdict |
|---|---|---|---|---|
| zerocopy | 0.8.66 | 2026-11-25 | BSD-2-Clause OR Apache-2.0 OR MIT | **Chosen** over bytemuck where derive-checked zero-copy is needed. |
| bytemuck | 1.25.2 | 2026-07-19 | Zlib OR Apache-2.0 OR MIT | Equally valid; pick one, not both. |
| smallvec | 1.16.6 | 2026-12-11 | MIT | Use only in hot paths with measured benefit. |
| parking_lot | 0.13.0 | 2026-10-21 | MIT OR Apache-2.0 | Not needed; std `Mutex` and `RwLock` are now fast enough. |
| once_cell | 1.21.4 | 2026-03-12 | MIT OR Apache-2.0 | Not needed; std `OnceLock` and `LazyLock` cover it. |
| bitflags | 2.13.2 | 2026-09-10 | MIT OR Apache-2.0 | **Chosen** for flag sets such as capabilities. |
| itertools | 0.15.0 | 2026-06-16 | MIT OR Apache-2.0 | Use sparingly; std iterators cover most needs. |
| memmap2 | 0.9.12 | 2026-10-21 | MIT OR Apache-2.0 | Use only with care: a truncated file on a NAS can crash the process with SIGBUS. Prefer streaming reads. |

Recommendation: standardise on zerocopy, bitflags, and std for synchronisation and lazy statics. Avoid memmap2 for NAS-hosted files.

## Chosen set

| Topic | Choice |
|---|---|
| HTTP | reqwest 0.13 (rustls, json, multipart, stream) |
| TLS | rustls 0.23 |
| JSON | serde 1.0, serde_json 1.0 |
| Errors | thiserror 2 (libraries), anyhow 1 (app and CLI) |
| Logging | tracing, tracing-subscriber, tracing-appender |
| i18n | fluent-bundle 0.16 with i18n-embed 0.16; icu 2.4; sys-locale 0.3 |
| Dates | jiff 1.1 |
| App dirs and settings | dirs 7.0; serde with TOML |
| Secrets | keyring 4.2 |
| IDs and hashes | uuid 1.29 (v7), blake3 1.8, sha2 0.11 where required |
| CLI | clap 4.6 (derive) |
| Testing | insta 1.49, proptest 1.12, criterion 0.8, tempfile 3.27, cargo-nextest (unverified) |
| Utilities | zerocopy 0.8, bitflags 2.13 |

## Unverified or open

- cargo-nextest, and the Linux Secret Service and Windows keyring backends, were not checked against their own repositories.
- Feature names and default features were not confirmed on docs.rs.
- Binary-size impact of icu data and jiff's tz database was not measured.
- Stale-release crates (sys-locale, figment, divan, color-eyre, fern) were not checked for open security advisories.

## Source URLs

- https://crates.io/api/v1/crates/<name> for each crate above (queried 2026-12-12)
- https://github.com/seanmonstar/reqwest
- https://github.com/algesten/ureq
- https://github.com/hyperium/hyper
- https://github.com/sagebind/isahc
- https://github.com/rustls/rustls
- https://github.com/rust-native-tls/rust-native-tls
- https://github.com/serde-rs/serde
- https://github.com/serde-rs/json
- https://github.com/simd-lite/simd-json
- https://github.com/cloudwego/sonic-rs
- https://github.com/dtolnay/thiserror
- https://github.com/dtolnay/anyhow
- https://github.com/eyre-rs/eyre
- https://github.com/shepmaster/snafu
- https://github.com/tokio-rs/tracing
- https://github.com/rust-lang/log
- https://github.com/daboross/fern
- https://github.com/emabee/flexi_logger
- https://github.com/projectfluent/fluent-rs
- https://github.com/kellpossible/cargo-i18n
- https://github.com/longbridge/rust-i18n
- https://github.com/unicode-org/icu4x
- https://github.com/1Password/sys-locale
- https://github.com/BurntSushi/jiff
- https://github.com/chronotope/chrono
- https://github.com/time-rs/time
- https://codeberg.org/dirs/dirs-rs
- https://github.com/soc/directories-rs
- https://github.com/lunacookies/etcetera
- https://github.com/rust-cli/confy
- https://github.com/SergioBenitez/Figment
- https://github.com/open-source-cooperative/keyring-rs
- https://github.com/uuid-rs/uuid
- https://github.com/dylanhart/ulid-rs
- https://github.com/BLAKE3-team/BLAKE3
- https://github.com/RustCrypto/hashes
- https://github.com/DoumanAsh/xxhash-rust
- https://github.com/clap-rs/clap
- https://github.com/google/argh
- https://github.com/blyxxyz/lexopt
- https://github.com/mitsuhiko/insta
- https://github.com/proptest-rs/proptest
- https://github.com/criterion-rs/criterion.rs
- https://github.com/nvzqz/divan
- https://github.com/Stebalien/tempfile
- https://github.com/Lokathor/bytemuck
- https://github.com/google/zerocopy
- https://github.com/smallvec/smallvec
- https://github.com/Amanieu/parking_lot
- https://github.com/matklad/once_cell
- https://github.com/bitflags/bitflags
- https://github.com/rust-itertools/itertools
- https://github.com/RazrFalcon/memmap2-rs
