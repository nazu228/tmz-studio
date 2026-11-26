# Database and update safety

The local database is the user's data. An application update must never
replace, reset, or silently re-seed it.

## Location

- Data root: `%LOCALAPPDATA%\Chrysaor`
- Database: `%LOCALAPPDATA%\Chrysaor\database\database.sqlite`
- Backups: `%LOCALAPPDATA%\Chrysaor\backups`

The data root is outside the installation directory. The NSIS installer and
the Tauri updater write program files under a separate directory, so an update
or uninstall does not touch the database.

`CHRYSAOR_APP_DIR` is a development/parity override. The desktop shell must not
set it in production. The database path is resolved once through
`chrysaor_core::config::app_data_dir()` and is never derived from the current
working directory.

## Schema versions and migrations

- The schema version is stored in SQLite `PRAGMA user_version`.
- Current version: `1`.
- A database with a newer version is refused without modifying the file.
- Before migrating an existing database, the app writes a consistent snapshot
  to `backups/database-v<from>-to-v<to>-<timestamp>.sqlite` using
  `VACUUM INTO`, then runs the migration in a transaction.
- If the migration fails, the original file is left in place and the error
  message names the backup.
- `PRAGMA quick_check` runs after migration.

Future schema changes must add a new migration step and bump the version.
Never rewrite the baseline in a way that changes an existing user database.

## Seeding

- A database is seeded only when its file is genuinely new.
- Existing databases are never re-seeded, even if a table is empty.
- Imported legacy databases are not seeded.

## Legacy import

On first launch of the desktop app, if the new database does not exist, the
app looks for the previous installed app's database at the known
`Programs\TMZ_Studio\database\database.sqlite` locations.

The import:

1. opens the source read-only;
2. copies it through SQLite `VACUUM INTO` into `backups/legacy-import-*.sqlite`;
3. validates `quick_check` and the required tables;
4. copies the validated backup to the new database path and renames it
   atomically;
5. records `legacy_source` and `legacy_imported_at` in `sync_metadata`.

The source database is never modified. An existing target database is never
overwritten. Running the import twice is a no-op.

## Restore

1. Close the application.
2. Copy the newest `backups/database-*.sqlite` over
   `database/database.sqlite`.
3. Delete `database/database.sqlite-wal` and `database/database.sqlite-shm`
   if they exist.
4. Start the application.

## Tests

`cargo test -p chrysaor-core` covers:

- reopen preserves custom rows and does not re-seed emptied tables;
- a legacy schema is backed up, migrated, and keeps its rows;
- a newer schema is refused without changing the file;
- legacy import is read-only, validated, backed up, and idempotent.

An NSIS upgrade/uninstall test must be run before a public release; the
database must remain present and unchanged after both operations.
