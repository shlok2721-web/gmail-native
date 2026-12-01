# Security & lint fixes (work in progress)

## Vulnerabilities (OSV scan)
| Finding | Status | Change |
|---|---|---|
| CVE-2026-119375 (libsqlite3-sys 0.30.1, SQLite < 3.54.0) | Fixed | `rusqlite` 0.32 -> 0.43 (libsqlite3-sys 0.40.0, sqlcipher-src 420.0.0 = SQLCipher 4.20 / SQLite 3.54.1). Note: rusqlite 0.41 would NOT have fixed it with SQLCipher (bundled SQLite 3.53.4). |
| RUSTSEC-2026-0370/0371/0372 (zvariant, zbus_names, zvariant_derive) | Fixed | `keyring` 3 -> `keyring-core` 1 + `dbus-secret-service-keyring-store` 1 (libdbus, crypto-rust). New `src/secret_store.rs`; call sites in `gmail/token_store.rs`, `gmail/credential_store.rs`, `db/key.rs` updated. zbus 4 chain no longer in Cargo.lock. (These crates were never compiled, only locked.) |
| RUSTSEC-2026-0543 (chrono unmaintained) | Fixed | Migrated to `jiff` 1.x. `DateTime<Utc>` storage fields -> `jiff::Timestamp`; `DateTime<Local>`/display/arithmetic -> `jiff::ZonedDateTime` + `jiff::tz::TimeZone::system()`; `FixedOffset` (reply/forward attribution) -> `jiff::tz::Offset`. DST-sensitive preset/custom-time logic in `models/snooze.rs` rewritten on `jiff::civil::Date`/`Time` with checked (non-truncating) conversions from user input. Touched: `models/{message,thread,draft,notify,snooze}.rs`, `gmail/threads.rs`, `db/{cache,profiles}.rs`, `sync.rs`, `ui/snooze.rs`, `ui/window.rs`, `ui/inbox/{list,row}.rs`, `ui/conversation/{view,message_card}.rs`. |

## OpenSSF Scorecard findings (code-level)
| Finding | Status | Change |
|---|---|---|
| Pinned-Dependencies (11 unpinned `uses:` refs across 5 workflows) | Fixed | Every action/reusable-workflow reference pinned to a verified commit SHA (via `git ls-remote`, including correct peeling of annotated tags), with the original tag kept as a trailing comment. |
| Token-Permissions (top-level `write` scopes in 4 workflows) | Fixed | Moved `contents: write` / `security-events: write` down to job-level `permissions:` blocks, restating any `read` scopes a job still needs (a job-level block replaces rather than merges with the workflow-level one). |
| Dependency-Update-Tool (none configured) | Fixed | Added `.github/dependabot.yml` for both the `cargo` and `github-actions` ecosystems; the latter also keeps the `dtolnay/rust-toolchain` SHA pin (which carries no version tag of its own) from going stale. |
| Branch-Protection, Code-Review, Maintained (repo age), CII-Best-Practices, Security-Policy content, License file | Not addressed | Account/process settings or non-code artifacts, not fixable by a source change. |

## Clippy (-D warnings) errors fixed
- `mail/outgoing.rs`: `is_multiple_of`, `as_chunks`
- `ui/header.rs`: `is_none_or`
- `ui/icons.rs`: redundant deref
- `ui/window.rs`: `match` -> `if let`

`cargo fmt` applied.

## Verification
- `cargo check --all-targets`: passes after dependency changes (rusqlite/keyring migration, prior to the chrono->jiff work below).
- `cargo fmt --check`: passes.
- `cargo clippy --all-targets --all-features -- -D warnings` and `cargo test`: re-run was still in progress when this zip was made; not yet confirmed.
- Not tested at runtime (no GUI / Secret Service in sandbox).
- **chrono -> jiff migration: NOT compiled.** The sandbox used for this change had rustc/cargo 1.97 available (via apt), one version short of this project's declared `rust-version = "1.98"` (needed by `mail-parser` 1.0.2, unrelated to this change), and no path to install 1.98 offline. Every jiff API call was instead verified by pulling jiff 1.0.3's actual source from crates.io into the local registry cache and reading the real method signatures (not from training-data memory), and every changed function signature was cross-checked against every call site by hand. This is a reasonable substitute but is not the same as a real `cargo check`/`cargo test` pass — please run both before merging.
- The workflow-file changes (action pinning, permission scoping, `dependabot.yml`) were validated with `yaml.safe_load` (structurally valid YAML) but not by an actual GitHub Actions run.
