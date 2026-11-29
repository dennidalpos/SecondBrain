---
name: security-review
description: Reviews code and configuration for security issues, organised on the OWASP Top 10 and ASVS. Use when asked for a security review, or when changing authentication, input handling, secrets, file or network access.
---

# Security review

Scope first: list the entry points (HTTP, CLI, files, IPC, queues, database, webhooks) and what each can reach. Review the changed code and everything it trusts.

## Checklist (OWASP Top 10:2021, ASVS chapters in brackets)

1. Broken access control (V4): authorization on every entry point and object (IDOR), deny by default, no client-side-only checks, CORS and path traversal, forced browsing, missing function-level checks.
2. Cryptographic failures (V6, V9): TLS everywhere, no secrets or personal data in clear text or logs, vetted libraries and modern algorithms, passwords hashed with Argon2, scrypt or bcrypt, no hard-coded keys or IVs.
3. Injection (V5): parameterised queries, no shell built from input (pass argument arrays), output encoding against XSS, safe template and path handling, validate type, length and format on the server.
4. Insecure design (V1): abuse cases, rate limits, trust boundaries, secure defaults, no business-logic bypass (skipped steps, replay, race conditions).
5. Security misconfiguration (V14): debug off, default accounts removed, security headers, least-privilege CI tokens and workflow permissions, no verbose errors, no open storage or ports.
6. Vulnerable and outdated components (V14): run the ecosystem audit (`npm audit`, `pip-audit`, `cargo audit`, `govulncheck`, `dotnet list package --vulnerable`, `composer audit`), pin versions, lockfiles committed, trusted sources only.
7. Identification and authentication failures (V2, V3): brute-force limits, MFA where it matters, session ids rotated on login and invalidated on logout, tokens with expiry and scope, no credentials in URLs.
8. Software and data integrity failures (V10): no unsafe deserialization, signed or checksummed updates and artifacts, pinned third-party actions, protected CI and release pipeline.
9. Logging and monitoring failures (V7): security events logged (login, access denied, admin actions) without secrets or personal data, log injection prevented, alerts reachable.
10. SSRF (V12): allow-list outbound targets, block internal address ranges and metadata endpoints, no raw user URLs fetched server-side.

## Also

- Secrets: none in code, config, logs, history or fixtures; read from the environment or a secret store; rotate anything that leaked. Run `sb check` before any push.
- Files and processes: least privilege, temporary files created safely, atomic writes, no world-writable paths.
- Client-side rules never replace server-side validation.

## Report

By severity (critical, high, medium, low), each with file and line, the exploit scenario, the fix and the matching category above. Separate confirmed issues from suspicions. Do not run exploits against systems you do not own.
