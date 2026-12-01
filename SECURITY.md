# Security Policy

Gmail Native is a Gmail-only desktop client. It talks to the Gmail REST API over HTTPS and
keeps secrets in your system keyring, so the project treats credential handling, local
storage and HTML rendering as its main attack surface. This document explains what the app
does to protect your account and data, and how to report a problem.

## Supported Versions

| Version | Supported |
| ------- | --------- |
| 0.5.x   | :white_check_mark: |
| < 0.5   | :x: (pre-release milestones, not published as builds) |

Only the latest `0.5.x` tag receives fixes. There is no long-term support branch yet; once
`1.0` ships, this table will be updated with a real support window.

## How the App Protects You

- **No embedded web view.** Sign-in happens in your system browser (OAuth 2.0 Authorization
  Code with PKCE); the app never sees or handles your Google password.
- **Secrets never touch disk.** The OAuth client ID/secret, the refresh token, and the
  per-account local-cache encryption key are stored only in the desktop Secret Service
  (GNOME Keyring / KWallet), each under its own keyring entry so one can be rotated or wiped
  without touching the others. If no Secret Service is reachable, the app refuses to fall
  back to a plain-text file and tells you instead.
- **Encrypted local cache.** Cached mail lives in a SQLCipher-encrypted SQLite database
  (`bundled-sqlcipher-vendored-openssl`, so no system OpenSSL/SQLCipher package is trusted
  at build or run time) keyed by the random, keyring-held cache key. Signing out deletes the
  key before deleting the database file.
- **HTTPS only.** All Gmail API traffic goes through `reqwest` with `rustls` (no OpenSSL in
  the network path); HTTP URLs are rejected in code, not just by convention.
- **Sanitized HTML, not a browser.** Incoming HTML mail is parsed and passed through an
  explicit allow-list sanitizer (`ammonia`) before anything reaches the screen: `<script>`,
  `<style>`, forms, event handlers and non-`http(s)`/`mailto` URLs are stripped. The result is
  laid out by native GTK/Pango widgets, not an HTML/JS engine, so there is no embedded
  renderer to sandbox. Remote images are blocked by default until you explicitly allow them
  for a message.
- **No `unsafe` Rust.** `unsafe_code = "forbid"` is set at the crate level; every dependency
  that would otherwise need `unsafe` FFI (HTML parsing, CSS inlining) was chosen specifically
  because it has a pure-Rust, `unsafe`-free implementation.
- **Minimal OAuth scope and token handling.** Tokens are requested only for Gmail access,
  refreshed in the background, and a legacy plain-text `[oauth]` config section (from older
  builds) is migrated into the keyring and deleted from disk on first start.

## Continuous Security Checks

Every push and pull request runs:

| Workflow | Purpose |
| --- | --- |
| `codeql.yml` | Static analysis of the Rust source (CodeQL) |
| `osv-scanner-pr.yml` / `osv-scanner-scheduled.yml` | Dependency vulnerability scanning (OSV), on every PR and on a schedule |
| `scorecard.yml` | OpenSSF Scorecard (pinned actions, least-privilege workflow tokens, dependency-update automation) |
| `build-optimized.yml` | `cargo fmt`, `cargo clippy -D warnings`, and the full test suite, on every push |

`.github/dependabot.yml` keeps both Cargo and GitHub Actions dependencies up to date
automatically. GitHub Actions steps call external actions by pinned commit SHA, not by
mutable tag, and workflow tokens are scoped to `contents: read` by default with `write`
granted only to the one job/step that needs it.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for a security vulnerability.

1. Use **[GitHub Security Advisories](../../security/advisories/new)** on this repository to
   report privately, or contact the maintainer directly through the contact details on their
   GitHub profile if the advisory form is unavailable.
2. Include: the version/commit you tested, your distribution and GTK/libadwaita versions, a
   minimal reproduction, and the potential impact (credential exposure, memory safety,
   sanitizer bypass, etc.).
3. You should get an initial response within **5 business days**.
4. If the report is confirmed, a fix is prioritized ahead of feature work, and a new release
   is cut. Credit is given in the release notes unless you ask to stay anonymous.
5. If a report is declined (not reproducible, out of scope, or a duplicate), you'll get an
   explanation of why.

### Out of Scope

- Vulnerabilities in GTK4, libadwaita, D-Bus, your keyring daemon, or the Gmail API itself —
  please report these upstream.
- Issues that require a compromised keyring/Secret Service or root access to exploit.
- Missing hardening flags on `cargo build` debug profiles (only the `--release` profile is a
  distributed artifact; see `README.md`).

## Known, Accepted Limitations

- `plocate`/`find`-based mail search and the "Open with…" file-type lookup trust the host
  system's own indexes and MIME associations; Gmail Native does not sandbox what those tools
  return.
- RAR extraction and some archive formats depend on optional system tools (`unrar`, `7z`);
  if you don't trust an archive's source, extract it with a tool you trust instead.
