/**
 * Boot sequence mirroring the legacy <script> order at the end of index.html:
 * audio.js → editor_sync.js → spreadsheet.js → app.js.
 * The token bridge must be installed before TMZApp so its first /api/config
 * call already carries X-TMZ-Token.
 */
import { bootstrapApiToken } from '../api/token'
import { SoundEngine } from './audio'
import { SyncedEditors } from './editor_sync'
import { SpreadsheetMatrix } from './spreadsheet'
import { TMZApp } from './tmz_app'

export async function bootLegacy(): Promise<void> {
  await bootstrapApiToken()
  window.soundEngine = new SoundEngine()
  window.syncedEditors = new SyncedEditors()
  window.spreadsheetMatrix = new SpreadsheetMatrix()
  window.tmzApp = new TMZApp()
}
