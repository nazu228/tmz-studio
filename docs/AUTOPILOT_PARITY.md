# Autopilot parity matrix

Reference: the legacy PySide6 application (operator console + autopilot
controller + Windows backend + `/api/autopilot/*`). Goal: every
operator-visible function in the Tauri app.

**Excluded by user decision (30.11.2026): document posting and saving.**
The app never posts or saves a 1C document. The legacy approve/post/reconcile
flow, posted-report links and posted history are therefore not ported.

Status legend: **Done** — ported and tested; **Partial** — core exists, some
operator functions missing; **Missing** — not ported yet.

## 1. Runtime / queue

| Function | Legacy reference | Status | Notes |
|---|---|---|---|
| List 1C targets | `Autopilot1CDriver.list_targets` | Done | `autopilot_targets` |
| Bind target | `bind_target` / `POST /bind` | Partial | run takes `hwnd`; no explicit bind |
| Parse report into queue | `MolodezhkaReportParser`, `/load` | Done | `autopilot_parse` |
| Queue by house/article, ready/attention chips | `/queue` | Done | console queue |
| Start single document | `start_queue(single_only=True)` | Done | per-doc button |
| Start all ready documents | `start_queue(ready_only=True)` | Done | bulk button |
| Start from an index | `start_queue(start_index=...)` | Missing | no queue-level session |
| Step-by-step mode | `step_by_step` | Done | pause/step control |
| Pause / resume | `Controller.pause/resume` | Done | `autopilot_pause/resume` |
| Next step | `trigger_next_step`, Pause hotkey | Done | `autopilot_next_step` |
| Retry document | console retry button | Partial | manual re-run works |
| Stop | `stop`, Esc hotkey | Partial | stop after row; no global Esc |
| Manual completion («Учтено вручную») | `manual_completed` journal state (94 uses) | Done | persisted `autopilot_set_manual` marks |
| Manual skip | `manual_skip_indices` | Missing | |
| Source guard (report file digest / queue identity) | `verify_report_source`, `source_guard` | Partial | report copy keyed by sha256; engine still checks expected digest only |
| Single-session lease | `_SessionLease` | Done | Tauri single process |

## 2. Journal / history / recovery

| Function | Legacy reference | Status | Notes |
|---|---|---|---|
| Per-document intents + digest | `FileJournal` | Done | JSON journal, atomic writes |
| Resume in the same draft | journal stages | Done | proven live (test B) |
| Global job history | `Journal` SQLite (`jobs`, `events`, 137 jobs) | Done | `autopilot_jobs` + «История запусков» |
| Screen progress history | `screen_progress` events (10132) | Partial | journal JSON per document, no event log |
| Recover queue (restore costs/headers, lost form, confirmed loss) | `recover_queue` | Partial | resume via stable journal + UI hint; no restore dialog |
| Manual journal conflicts | `manual_journal_conflicts` | Missing | manual marks + queue resume exist |
| Queue identity / linked records | `queue_identity`, `linked_records` | Posting excluded | posting links excluded |

## 3. Report workspace

| Function | Legacy reference | Status | Notes |
|---|---|---|---|
| Reports list | `GET /autopilot/reports` | Done | `autopilot_reports` saved workspace |
| Upload report | `POST /autopilot/upload` | Done | picker copies into the workspace |
| Load report | `POST /autopilot/load` | Done | `autopilot_parse` |
| Reopen saved report | `POST /autopilot/reopen` | Done | `autopilot_reopen` from the saved copy |
| Save report copy | `save_path_as` | Done | automatic copy under `autopilot/reports/<sha>` |
| Report summary | `POST /autopilot/report-summary` | Done | queue summary + per-document counts |
| Report rows view | `POST /autopilot/report-view` | Done | expandable rows (name/qty/unit) |
| Manual marks | `manual_marks.py`, `/manual-marks` | Done | persisted `autopilot_manual_marks` |

## 4. Knowledge base / management

| Function | Legacy reference | Status | Notes |
|---|---|---|---|
| Catalog snapshot | `GET /autopilot/catalog` | Done | searchable `kb_1c_catalog`, count |
| Known articles / purposes | `GET /autopilot/articles` | Done | read-only mappings tab |
| House-group catalog | `GET /autopilot/house-groups` | Done | datalist + saved rules |
| Teach material mapping | `POST /autopilot/teach` | Done | mismatch row → «Запомнить» |
| Undo teach | `POST /autopilot/undo-teach` | Done | «Забыть» in Materials tab |
| Import 1C catalog | `POST /autopilot/import-catalog` | Done | line-by-line names |
| Edit house group for a document | `POST /autopilot/house-group` | Done | per-document group editor, parser rule |
| Import house groups | `POST /autopilot/house-groups/import` | Done | names textarea |
| Edit queue fields (group/article/purpose) | `save_edits` | Done | inline editor + policy revalidation |

## 5. Console UI / UX

| Function | Legacy reference | Status | Notes |
|---|---|---|---|
| Compact operator panel | `SaraConsole` | Done | tab + separate window |
| Always-on-top separate window | `_apply_toolwindow_style` | Done | `autopilot-console` window |
| Progress (rows / materials) | `_material_progress` | Done | from journal intents |
| Verify checks table | `ChecksModel` | Done | field/status/expected/actual table |
| Per-document errors | state `error` | Done | |
| «Почему?» / «Что дальше?» | `explain_blocker/next` | Done | journal-derived «Сейчас: …» line |
| Quiet mode | `toggle_quiet` | N/A | new console has no sounds |
| Pause/resume buttons | `pause_button` | Done | |
| Retry / manual next / approve | console buttons | Partial | retry/step/manual done; approve excluded |
| Editable group/article/purpose | `edit_group/article/purpose` | Done | inline queue editor |
| House scene animation (MiniHouse/HouseScene) | `district_geometry` | Done | isometric mini-house per document + state dot; full district map not ported |
| Material icons / glow animation | `_draw_material_icon` | Missing | |
| Checks table model | `ChecksModel` | Done | `ap-checks-table` |
| Auto-hide when 1C not foreground | `ForegroundMonitor` | N/A | legacy config used `always_visible=True`; window is always-on-top |
| Drag bar / position persistence | `DragBar`, `sara.ini` | Done | `tauri-plugin-window-state` |
| Expand / collapse | `set_expanded` | Done | rows/KB/history/checks |
| Global hotkeys (Esc stop, Pause step) | `_hotkeys` | Done | registered only while a run is active |
| Operator state colors/phrases | `_phrase`, state colors | Partial | |

## 6. Excluded (safety)

| Function | Legacy reference | Reason |
|---|---|---|
| Approve/posting | `WindowsBackend.post`, `approve` | User decision: never post |
| Posted reconciliation | `reconcile`, `/reconcile` | Posting excluded |
| Link/unlink posted reports | `link_posted_report` | Posting excluded |
| Last confirmed posted document | `last_sara_post` | Posting excluded |
| Clear/posted history views | `posted_history` | Posting excluded |

## 7. Internal legacy mechanisms intentionally not copied

- Pixel-based active-row detection (`find_active_row_yellow_y`) — the Tauri
  engine uses UIA focus/selection instead.
- Clipboard-based text entry — `SendInput` Unicode is used.
- PySide6 painting — React/CSS equivalents.

## Order of work

1. Runtime controls: pause/resume, next step, step mode, manual completion,
   global hotkeys (foundation for the console).
2. Report workspace: reports list/upload/save/reopen/summary/view, manual marks.
3. Knowledge base: catalog/articles/house groups/teach/undo/import, queue edits.
4. Journal: global job history and recovery dialog.
5. Console parity: checks table, why/next, quiet, editable fields, house scene,
   auto-hide, position persistence, expand/collapse.
