# Contributing

Thanks for considering a contribution. This project automates data entry in
1C:Enterprise through Windows UI Automation, so safety and predictable behavior
matter more than clever shortcuts.

## Ground rules

- Never commit real databases, customer reports, screenshots with customer
  data, personal paths, credentials, signing keys, or 1C connection details.
- The 1C autopilot is supervised-only. It must never post or save a document.
  Test input changes only with a person at the screen.
- Do not weaken the local API guard, the intent journal, or the rule that
  observations may be retried but inputs and clicks are never replayed.
- Keep the data directory outside the installation directory and preserve
  existing user databases across updates.

## Build and test

Prerequisites: Windows 10/11, Rust stable, Node.js 22+, WebView2 runtime.
Python 3.12+ is only needed for the optional parity harness.

```powershell
npm --prefix apps/ui ci
npm --prefix apps/ui run build
cargo test --workspace
cargo run -p chrysaor-tauri
```

The full gate is:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\verify.ps1
```

## Pull requests

- Target `main`.
- Keep changes focused; add tests for behavior changes.
- Explain any change to 1C input sequencing, data paths, or update behavior.
- Do not include generated `apps/ui/dist`, `target`, or local logs.
- By contributing, you agree that your contribution is licensed under the MIT
  license in `LICENSE`.

## Security

Do not report security issues in a public issue. See `SECURITY.md`.
