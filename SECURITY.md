# Security Policy

## Supported versions

Only the latest GitHub release is supported. Please reproduce issues on the
latest release before reporting them.

## Reporting a vulnerability

Use GitHub's private vulnerability reporting for this repository
(Security -> Advisories -> Report a vulnerability). Do not open a public issue
for a vulnerability.

Please include:

- the affected version and Windows version;
- a minimal reproduction without real customer data, databases, reports,
  credentials, or personal paths;
- the expected and actual behavior.

## Scope notes

- The desktop server binds to `127.0.0.1` only and requires a per-boot token.
  Do not expose it on a public interface.
- Release packages are signed with minisign and verified by the Tauri updater.
  The private signing key is never part of the repository.
- The 1C autopilot is a UI automation tool. It can send keyboard and mouse
  input to the active 1C window. Run it only in supervised mode with a person
  at the screen; never let it post or save a document.

## Out of scope

- Vulnerabilities in 1C:Enterprise itself.
- Issues that require the attacker to already control the local Windows
  session or the user's signing key.
- Data loss caused by manually deleting or replacing the application database.
