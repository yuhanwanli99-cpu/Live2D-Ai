# Security Policy

## Supported versions

Only the latest **Windows 11 x64 native preview** receives best-effort security fixes.
Windows 10, ARM64, 32-bit, and the retired Web release form are **not** supported targets.
Release packages are **unsigned** (disclosed; SmartScreen may warn). Verify downloads
against the published `SHA256SUMS.txt` before running them.

## Reporting a vulnerability

Do not open a public issue containing API keys, access tokens, private conversations, screenshots with personal information, or exploit details. Use GitHub's private vulnerability reporting feature for this repository. If it is unavailable, contact the repository owner through the GitHub profile before disclosing details.

Include the affected version, reproduction steps, expected impact, and a minimally redacted log. Never attach a real secret. Revoke exposed provider keys immediately.

## Security defaults

The host binds loopback by default. LAN access and external text input must be explicitly enabled. Users supply their own provider credentials; the project does not ship shared keys.
Release packages are unsigned and do not auto-update; there is no update server to trust.
