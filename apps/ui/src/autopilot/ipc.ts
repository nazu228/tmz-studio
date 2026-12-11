/**
 * Typed IPC for the autopilot console — the ONLY place that talks to the
 * Tauri commands (mirrors the single typed-IPC-module rule). Every wrapper
 * degrades gracefully outside the Tauri shell (browser preview).
 */

export interface AutopilotTarget {
  hwnd: number
  pid: number
  title: string
  exe: string
}

export interface AutopilotIssue {
  code: string
  field: string
  action: string
  item_index: number | null
}

export interface AutopilotDocument {
  doc_index: number
  doc_key: string
  house: string
  doc_date: string
  article: string
  group: string
  warehouse: string
  items_count: number
  needs_review: boolean
  status: string
  issues: AutopilotIssue[]
  ready: boolean
  manual: boolean
  journal: string
  report: unknown
}

export interface AutopilotQueue {
  report_id: string
  file: string
  filename: string
  warehouse: string
  period: string
  total_docs: number
  ready: number
  attention: number
  documents: AutopilotDocument[]
  saved_path: string
  saved_at: string
}

export interface SavedReport {
  report_id: string
  filename: string
  warehouse: string
  period: string
  doc_date: string
  size_bytes: number
  source_path: string
  saved_path: string
  documents_count: number
  ready_count: number
  attention_count: number
  opened_at: string
}

export interface AutopilotProgress {
  expected_digest: string
  form_id: number[] | null
  fill_intents: Record<string, string>
  add_intents: number[]
  reference_intents: Record<string, { query: string; stage: string }>
  resolved_references: string[]
  confirmed_qty: string[]
  navigation_intents: string[]
  creation_intent: boolean
  costs_open_pending?: boolean
  costs_close_pending?: boolean
}

/** One run from the local autopilot history (legacy `journal.history()`). */
export interface AutopilotJob {
  id: number
  report_id: string
  doc_key: string
  filename: string
  house: string
  journal: string
  status: 'running' | 'success' | 'failed' | 'cancelled' | string
  rows: number
  elapsed_ms: number
  verify_ok: boolean | null
  error: string
  started_at: string
  finished_at: string
}

export interface AutopilotVerifyCheck {
  /** Machine key (e.g. `row.3.name`); the human label is in `field`. */
  key?: string
  field?: string
  expected?: unknown
  actual?: unknown
  status?: string
  source?: string
}

export interface AutopilotOutcome {
  success: boolean
  code?: number
  error?: string
  rows?: number
  costs?: string
  verify?: { ok?: boolean; checks?: AutopilotVerifyCheck[] }
  elapsed_ms?: number
}

const inTauri = '__TAURI_INTERNALS__' in window

async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (!inTauri) {
    throw new Error('Пульт доступен только в приложении (Tauri).')
  }
  const { invoke } = await import('@tauri-apps/api/core')
  return invoke<T>(command, args)
}

export function autopilotAvailable(): boolean {
  return inTauri
}

export async function getWindowTitle(): Promise<string> {
  return invoke<string>('autopilot_window_title')
}

export async function setWindowTitle(title: string): Promise<string> {
  return invoke<string>('autopilot_set_window_title', { title })
}

export async function openConsoleWindow(): Promise<void> {
  await invoke('autopilot_open_console')
}

export async function listTargets(): Promise<AutopilotTarget[]> {
  return invoke<AutopilotTarget[]>('autopilot_targets')
}

export async function parseReport(
  path: string,
  warehouse: string,
  department: string,
): Promise<AutopilotQueue> {
  return invoke<AutopilotQueue>('autopilot_parse', { path, warehouse, department })
}

/** Recent saved reports (legacy `GET /autopilot/reports`). */
export async function listReports(): Promise<SavedReport[]> {
  return invoke<SavedReport[]>('autopilot_reports')
}

/** Re-validate a queue document after inline edits (pure policy check). */
export async function validateReport(
  report: unknown,
): Promise<{ success: boolean; ready: boolean; error: string | null; digest?: string }> {
  return invoke('autopilot_validate', { report })
}

/** Reopen a saved report copy without the original file. The current profile
 *  warehouse re-keys the parse; an empty value keeps the stored one. */
export async function reopenReport(
  reportId: string,
  department: string,
  warehouse?: string,
): Promise<AutopilotQueue> {
  return invoke<AutopilotQueue>('autopilot_reopen', { reportId, department, warehouse })
}

export interface SavedDocReport {
  success: boolean
  ready: boolean
  doc_key: string
  digest: string
  journal: string
}

/** Persist the operator's confirmed edits of one queue document. The
 *  backend validates the document with the engine's own gate, stores it as
 *  a per-document override (it survives a reopen) and returns the re-keyed
 *  journal path for a clean resume. */
export async function saveDocReport(
  reportId: string,
  report: unknown,
): Promise<SavedDocReport> {
  return invoke<SavedDocReport>('autopilot_save_doc', { reportId, report })
}

/** Forget the crash-recovery journal of one document (the operator closed the
 *  draft and wants a fresh start). Only app-data journal files are touched. */
export async function resetJournal(journal: string): Promise<void> {
  if (!journal) return
  await invoke('autopilot_reset_journal', { journal })
}

/** Persist or clear a manual completion mark. */
export async function setManualMark(reportId: string, docKey: string, marked: boolean): Promise<void> {
  await invoke('autopilot_set_manual', { reportId, docKey, marked })
}

export async function runAutopilot(
  hwnd: number,
  report: unknown,
  journal: string,
  context?: { reportId: string; docKey: string; filename: string; house: string },
): Promise<AutopilotOutcome> {
  return invoke<AutopilotOutcome>('autopilot_run', {
    hwnd,
    report,
    journal,
    reportId: context?.reportId,
    docKey: context?.docKey,
    filename: context?.filename,
    house: context?.house,
  })
}

/** Recent autopilot runs, newest first. */
export async function listJobs(limit = 30): Promise<AutopilotJob[]> {
  const response = await invoke<{ success: boolean; jobs: AutopilotJob[] }>('autopilot_jobs', { limit })
  return response.jobs ?? []
}

export async function cancelAutopilot(): Promise<void> {
  await invoke('autopilot_cancel')
}

export interface AutopilotControlState {
  running: boolean
  paused: boolean
  step: boolean
}

export async function pauseAutopilot(): Promise<void> {
  await invoke('autopilot_pause')
}

export async function resumeAutopilot(): Promise<void> {
  await invoke('autopilot_resume')
}

export async function nextAutopilotStep(): Promise<void> {
  await invoke('autopilot_next_step')
}

export async function setStepMode(enabled: boolean): Promise<void> {
  await invoke('autopilot_set_step_mode', { enabled })
}

export async function getControlState(): Promise<AutopilotControlState> {
  return invoke<AutopilotControlState>('autopilot_control_state')
}

export async function loadProgress(journal: string): Promise<AutopilotProgress | null> {
  return invoke<AutopilotProgress | null>('autopilot_progress', { journal })
}

/** Live engine journal saves → progress events (one per journal write). */
export async function onProgress(listener: (progress: AutopilotProgress) => void): Promise<() => void> {
  if (!inTauri) return () => {}
  const { listen } = await import('@tauri-apps/api/event')
  const unlisten = await listen<AutopilotProgress>('autopilot-progress', (event) => {
    listener(event.payload)
  })
  return unlisten
}

/** Native file picker restricted to report workbooks. */
export async function pickReportFile(): Promise<string | null> {
  if (!inTauri) return null
  const { open } = await import('@tauri-apps/plugin-dialog')
  const picked = await open({
    title: 'Отчёт для автопилота',
    multiple: false,
    filters: [{ name: 'Отчёты', extensions: ['xls', 'xlsx'] }],
  })
  return typeof picked === 'string' ? picked : null
}

// -- knowledge base --------------------------------------------------------

export interface CatalogRow {
  name: string
  code: string
  unit: string
  account: string
}

export interface KbCatalog {
  count: number
  rows: CatalogRow[]
}

export interface KbArticleMapping {
  raw_section: string
  article_1c: string
  purpose_1c: string | null
}

export interface KbArticles {
  articles: string[]
  mappings: KbArticleMapping[]
}

export interface KbHouseGroupRule {
  warehouse: string
  house_name: string
  group_1c: string
}

export interface KbHouseGroups {
  groups: string[]
  rules: KbHouseGroupRule[]
}

export interface MaterialRule {
  raw_name: string
  warehouse: string
  nomenclature_1c: string
  unit: string
  account_1c: string
  user_confirmed: boolean
  confidence: number
}

export async function kbCatalog(query: string, limit = 60): Promise<KbCatalog> {
  return invoke<KbCatalog>('autopilot_kb_catalog', { query, limit })
}

export async function kbArticles(): Promise<KbArticles> {
  return invoke<KbArticles>('autopilot_kb_articles')
}

export async function kbHouseGroups(): Promise<KbHouseGroups> {
  return invoke<KbHouseGroups>('autopilot_kb_house_groups')
}

export async function kbImportHouseGroups(items: string[]): Promise<{ added: number; groups: string[] }> {
  return invoke<{ added: number; groups: string[] }>('autopilot_kb_import_house_groups', { items })
}

export async function kbSetHouseGroup(warehouse: string, houseName: string, group: string): Promise<void> {
  await invoke('autopilot_kb_set_house_group', { warehouse, houseName, group })
}

export async function kbMaterials(): Promise<MaterialRule[]> {
  return invoke<MaterialRule[]>('autopilot_kb_materials')
}

export async function kbTeach(
  rawName: string,
  nomenclature: string,
  warehouse: string,
  unit?: string,
  account?: string,
): Promise<void> {
  await invoke('autopilot_kb_teach', { rawName, nomenclature, warehouse, unit, account })
}

export async function kbUndoTeach(rawName: string, warehouse: string): Promise<void> {
  await invoke('autopilot_kb_undo_teach', { rawName, warehouse })
}

export async function kbImportCatalog(text: string): Promise<{ added: number; total: number }> {
  return invoke<{ added: number; total: number }>('autopilot_kb_import_catalog', { text })
}

export interface KbImportResult {
  success: boolean
  file: string
  filename: string
  submitted: number
  unique: number
  added: number
  updated: number
  total: number
}

/** Native file picker restricted to materials-base files. */
export async function pickCatalogFile(): Promise<string | null> {
  if (!inTauri) return null
  const { open } = await import('@tauri-apps/plugin-dialog')
  const picked = await open({
    title: 'Файл базы материалов',
    multiple: false,
    filters: [
      { name: 'База материалов', extensions: ['txt', 'csv', 'xls', 'xlsx', 'xlsm', 'ods', 'xlsb'] },
    ],
  })
  return typeof picked === 'string' ? picked : null
}

export async function kbImportCatalogFile(path: string): Promise<KbImportResult> {
  return invoke<KbImportResult>('autopilot_kb_import_catalog_file', { path })
}
