import type { SoundEngine } from './legacy/audio'
import type { SyncedEditors } from './legacy/editor_sync'
import type { SpreadsheetMatrix } from './legacy/spreadsheet'
import type { TMZApp } from './legacy/tmz_app'

type ToastType = 'success' | 'error' | 'warning' | 'info'

declare global {
  interface Window {
    soundEngine?: SoundEngine
    syncedEditors?: SyncedEditors
    spreadsheetMatrix?: SpreadsheetMatrix
    tmzApp?: TMZApp
    showToast?: (msg: string, type?: ToastType) => void
    ToastManager?: Record<ToastType, (message: string) => void>
    autopilot?: { isSessionActive?: () => boolean }
    qt?: { webChannelTransport?: unknown }
    /** Pre-set by the parity driver / Tauri shell when the API server has
     *  no static UI route to inject the token into (Rust backend). */
    __TMZ_TOKEN__?: string
  }
}

export {}
