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
}

export interface AutopilotVerifyCheck {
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

/** Reopen a saved report copy without the original file. */
export async function reopenReport(reportId: string, department: string): Promise<AutopilotQueue> {
  return invoke<AutopilotQueue>('autopilot_reopen', { reportId, department })
}

/** Persist or clear a manual completion mark. */
export async function setManualMark(reportId: string, docKey: string, marked: boolean): Promise<void> {
  await invoke('autopilot_set_manual', { reportId, docKey, marked })
}

export async function runAutopilot(
  hwnd: number,
  report: unknown,
  journal: string,
): Promise<AutopilotOutcome> {
  return invoke<AutopilotOutcome>('autopilot_run', { hwnd, report, journal })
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
