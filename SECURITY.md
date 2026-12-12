# Security Policy

Gmail Native is a Gmail-only desktop client for Linux, Windows and macOS. It talks to the Gmail
REST API over HTTPS and keeps secrets in your operating system's keyring, so the project treats
credential handling, local storage and HTML rendering as its main attack surface. This document
explains what the app does to protect your account and data, what it deliberately does not do,
and how to report a problem.

## How the app protects you

- **No embedded web view.** Sign-in happens in your system browser (OAuth 2.0 Authorization Code
  with PKCE); the app never sees your Google password.
- **Secrets never touch disk.** The OAuth client, the refresh token and the per-account cache
  encryption key are stored only in the OS keyring (Secret Service on Linux, Credential Manager on
  Windows, Keychain on macOS), each under its own entry. If no keyring is reachable the app
  refuses to fall back to a plain-text file and tells you instead.
- **Encrypted local cache.** Cached mail lives in a SQLCipher-encrypted SQLite database
  (`bundled-sqlcipher-vendored-openssl`, so no system SQLite, SQLCipher or OpenSSL is trusted at
  build or run time), keyed by the random, keyring-held cache key. Signing out deletes the key
  before the database file.
- **Private files.** Files the app writes (settings, cache, saved attachments) are created
  readable by the owner only where the platform supports it.
- **HTTPS only.** All Gmail traffic goes through `reqwest` with `rustls`; plain HTTP URLs are
  rejected in code.
- **Sanitized HTML, not a browser.** Incoming HTML is parsed and passed through an explicit
  allow-list sanitizer (`ammonia`) before anything reaches the screen: scripts, styles from
  outside, forms, event handlers and any URL scheme other than `http(s)`/`mailto` are removed.
  The default renderer is a small native layout engine, not an HTML/JS engine. Remote images are
  blocked until you allow them for a message.
- **Optional Blitz rich view is isolated.** When built with `--features blitz`, the Blitz engine
  runs only in a separate, short-lived child process that has no keyring, account or database
  access and no network provider. It receives HTML that is sanitized again with images and
  `url(...)` removed, and the parent enforces input/output size limits and a 15 s time limit. See
  `src/rich_render.rs`. This reduces, but does not eliminate, the risk of a bug in a young CSS
  engine: the child is a normal unprivileged process, not an OS-level sandbox.
- **No `unsafe` Rust in this crate** (`unsafe_code = "forbid"`), and release builds keep
  arithmetic overflow checks on, so a malformed message ends in a controlled abort rather than a
  silently wrong length or index.
- **Minimal OAuth scope.** Tokens are requested only for Gmail access.

## What it does not do

- It does not sandbox itself at the operating-system level (no seccomp, AppContainer or macOS
  sandbox profile).
- Release binaries are not code-signed or notarised, so Windows SmartScreen and macOS Gatekeeper
  may warn. Verify the published SHA-256 sums, or build from source.
- On a machine where another process of your own user can read your session, a keyring unlocked
  by you is readable by that process too. That is how every desktop keyring works.
- Attachments are saved where you choose and never opened automatically; treat them as you would
  any download.

## Continuous security checks

| Workflow | Purpose |
| --- | --- |
| `codeql.yml` | Static analysis of the Rust source (CodeQL) |
| `osv-scanner-pr.yml` / `osv-scanner-scheduled.yml` | Dependency vulnerability scanning (OSV) on pull requests and on a schedule |
| `scorecard.yml` | OpenSSF Scorecard (pinned actions, least-privilege tokens, dependency updates) |
| `build-optimized.yml` | `cargo fmt` and `clippy --fix` (auto-committed) then `clippy -D warnings`, tests on Linux/Windows/macOS, release builds with SHA-256 sums |

`.github/dependabot.yml` keeps Cargo and GitHub Actions dependencies current. Actions are pinned
by commit SHA and workflow tokens default to `contents: read`. Only the `format` job (commits
`rustfmt`/Clippy fixes to branches) and the tag-triggered `release` job can write.

## Reporting a vulnerability

Please **do not** open a public issue for a security vulnerability.

1. Use **[GitHub Security Advisories](../../security/advisories/new)** on this repository to
   report privately, or use the contact details on the maintainer's GitHub profile.
2. Include the version or commit, your operating system, a minimal reproduction and the
   potential impact (credential exposure, memory safety, sanitizer bypass, …).
3. You should get an initial response within **5 business days**.
4. Confirmed reports are fixed ahead of feature work and shipped in a new release. Credit is
   given in the release notes unless you prefer to stay anonymous.
5. Declined reports (not reproducible, out of scope, duplicate) get an explanation.

### Out of scope

- Vulnerabilities in your operating system, keyring daemon, browser or the Gmail API itself;
  please report those upstream.
- Issues that need a compromised keyring or administrator/root access to exploit.
- Debug builds; only `--release` builds are distributed.
