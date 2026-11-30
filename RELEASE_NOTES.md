# TMZ Studio 1.2.0

The autopilot is now part of the app.

- 🚀 **Пульт автопилота 1С**: a compact in-app console. Pick a report
  workbook, choose the 1C window, and fill documents with live progress
  (rows, references, quantities) and a stop-after-current-row button.
- Live engine safety is unchanged and non-negotiable: journal-first
  intents, single-shot inputs, exact window identity, supervised mode.
  The document is **never saved or posted** — the draft stays open for
  manual review.
- Desktop profile: the 1C base window title, department and warehouse are
  per-deployment settings stored locally; the engine still matches the
  window title exactly.
- Reports are parsed with the same offline pipeline that generates the
  statements (catalog, houses, articles come from the local database).
- Auto-update from 1.1.6: the updater offers 1.2.0 automatically.
