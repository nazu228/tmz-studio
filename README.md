# TMZ Studio

Desktop application for preparing material write-off statements for
1C:Enterprise. Windows-only. The UI is React 19, the domain engine is Rust,
and the desktop shell is Tauri 2.

The repository contains **synthetic demo data only**. Never commit a real
database, report, customer name, warehouse list, catalog, or 1C connection
detail.

## Safety

- The 1C autopilot works with UI Automation and sends keyboard/mouse input.
  Use it only in supervised mode with a person at the screen.
- It must never post or save a 1C document. Drafts are closed without saving.
- The local API binds to `127.0.0.1` and requires a per-boot token.
- The database lives in `%LOCALAPPDATA%\Chrysaor`; updates never replace it.
  See [docs/UPDATE_SAFETY.md](docs/UPDATE_SAFETY.md).

## Build and run

Prerequisites: Windows 10/11, Rust stable, Node.js 22+, WebView2 runtime.

```powershell
npm --prefix apps/ui ci
npm --prefix apps/ui run build
cargo test --workspace
cargo run -p chrysaor-tauri
```

The full gate:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\verify.ps1
```

The Tauri shell starts the Rust server on an ephemeral `127.0.0.1` port, serves
the built UI from the same origin, and injects the session token. The server
can also be run standalone for API development:

```powershell
cargo run -p chrysaor-server -- --port 8765 --token dev-token --static-dir apps/ui/dist
```

## 1C profile

The exact 1C window title is intentionally not hardcoded in the public build.
Set `TMZ_1C_TITLE` before launching the autopilot:

```powershell
$env:TMZ_1C_TITLE = "Your 1C window title"
```

The demo organizations, warehouses, and houses are placeholders in
`crates/chrysaor-core/src/config.rs` and `molodezhka.rs`. Replace them for your
own installation, or import your existing database (see below).

## Data and updates

- Database: `%LOCALAPPDATA%\Chrysaor\database\database.sqlite`
- Backups: `%LOCALAPPDATA%\Chrysaor\backups`
- On first launch, the app can import the previous installed database from
  `Programs\TMZ_Studio\database\database.sqlite` read-only, with validation
  and a backup. An existing target is never overwritten.
- Schema migrations are versioned and always create a backup first.
- Updating from GitHub (fresh machine, in-app updater, manual fallback):
  see [docs/UPDATING.md](docs/UPDATING.md).

## Releases

See [docs/RELEASING.md](docs/RELEASING.md). Official installers are signed with
minisign and delivered through GitHub Releases. A fork must generate its own
key and change the updater endpoint.

## License

MIT. Third-party notices are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
