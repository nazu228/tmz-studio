/**
 * GitHub-only auto-update.
 *
 * In the Tauri shell the real signed updater is used: `check()` loads the
 * Tauri manifest from the latest GitHub release and `downloadAndInstall()`
 * streams the NSIS package while the modal shows `#release-progress-*`.
 * In a plain browser (Vite parity harness) the legacy manifest fallback is
 * kept, but the install button stays informational because there is no
 * updater runtime.
 */
import { isNewerVersion, parseReleaseManifest, type ReleaseManifest } from './manifest'
import type { Update } from '@tauri-apps/plugin-updater'

const UPDATES_URL = 'https://github.com/nazu228/tmz-studio/releases/latest/download/latest.json'
const CHECK_TIMEOUT_MS = 10_000

let modalBound = false
let pendingUpdate: Update | null = null
let installing = false

function inTauri(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}

export async function fetchLatestRelease(): Promise<ReleaseManifest | null> {
  const controller = new AbortController()
  const timer = setTimeout(() => controller.abort(), CHECK_TIMEOUT_MS)
  try {
    const response = await fetch(UPDATES_URL, { signal: controller.signal, redirect: 'follow' })
    if (!response.ok) return null
    return parseReleaseManifest(await response.json())
  } catch {
    return null
  } finally {
    clearTimeout(timer)
  }
}

export async function notifyIfNewerRelease(currentVersion: string): Promise<void> {
  if (inTauri()) {
    await notifyFromTauri(currentVersion)
    return
  }
  const manifest = await fetchLatestRelease()
  if (!manifest || !isNewerVersion(currentVersion, manifest.appVersion)) return
  showReleaseModal(manifest)
}

async function notifyFromTauri(currentVersion: string): Promise<void> {
  try {
    const { check } = await import('@tauri-apps/plugin-updater')
    const update = await check({ timeout: CHECK_TIMEOUT_MS })
    if (!update) return
    if (!isNewerVersion(currentVersion, update.version)) {
      await update.close()
      return
    }
    if (pendingUpdate) {
      await pendingUpdate.close().catch(() => undefined)
    }
    pendingUpdate = update
    showReleaseModal({
      appSlug: 'chrysaor',
      appName: 'TMZ Studio — Списание ТМЗ',
      appVersion: update.version,
      releaseDate: update.date ? new Date(update.date).toLocaleDateString('ru-RU') : '',
      minSupportedVersion: '',
      releaseNotes: update.body ?? '',
      package: null,
    })
  } catch {
    // Offline, no release yet, or a placeholder public key: stay silent,
    // exactly like the legacy boot check.
  }
}

export function showReleaseModal(manifest: ReleaseManifest): void {
  bindReleaseModal()
  const badge = document.getElementById('release-version-badge')
  if (badge) badge.textContent = `v${manifest.appVersion}`
  const date = document.getElementById('release-date')
  if (date) date.textContent = manifest.releaseDate ? `Дата релиза: ${manifest.releaseDate}` : 'Дата релиза: —'
  const notes = document.getElementById('release-notes-content')
  if (notes) notes.textContent = manifest.releaseNotes
  document.getElementById('modal-release-update')?.classList.add('active')
}

function closeReleaseModal(): void {
  document.getElementById('modal-release-update')?.classList.remove('active')
}

function bindReleaseModal(): void {
  if (modalBound) return
  modalBound = true
  document.getElementById('btn-release-close')?.addEventListener('click', closeReleaseModal)
  document.getElementById('btn-postpone-update')?.addEventListener('click', closeReleaseModal)
  document.getElementById('btn-start-install')?.addEventListener('click', () => {
    void installPendingUpdate()
  })
}

async function installPendingUpdate(): Promise<void> {
  if (installing) return
  if (!pendingUpdate) {
    closeReleaseModal()
    window.showToast?.(
      'Обновление недоступно. Перезапустите приложение и проверьте снова.',
      'error',
    )
    return
  }

  installing = true
  const update = pendingUpdate
  setButtonsDisabled(true)
  const box = document.getElementById('release-progress-box')
  if (box) box.style.display = 'flex'
  updateProgress(0, 0, 0, 'Скачивание обновления...')

  let total = 0
  let downloaded = 0
  const started = Date.now()

  try {
    await update.downloadAndInstall((event) => {
      if (event.event === 'Started') {
        total = event.data.contentLength ?? 0
        updateProgress(0, total, 0, 'Скачивание обновления...')
        return
      }
      if (event.event === 'Progress') {
        downloaded += event.data.chunkLength
        updateProgress(downloaded, total, Date.now() - started, 'Скачивание обновления...')
        return
      }
      updateProgress(total || downloaded, total, Date.now() - started, 'Установка обновления...')
    })
  } catch (error) {
    installing = false
    setButtonsDisabled(false)
    const message = error instanceof Error ? error.message : String(error)
    updateProgress(downloaded, total, Date.now() - started, 'Не удалось установить обновление')
    window.showToast?.(`Ошибка обновления: ${message}`, 'error')
  }
}

function setButtonsDisabled(disabled: boolean): void {
  for (const id of ['btn-release-close', 'btn-postpone-update', 'btn-start-install']) {
    const button = document.getElementById(id) as HTMLButtonElement | null
    if (button) button.disabled = disabled
  }
}

function updateProgress(downloaded: number, total: number, elapsedMs: number, stage: string): void {
  const percent = total > 0 ? Math.min(100, Math.round((downloaded / total) * 100)) : 0
  const fill = document.getElementById('release-progress-fill')
  if (fill) fill.style.width = `${percent}%`
  const pct = document.getElementById('release-progress-pct')
  if (pct) pct.textContent = `${percent}%`
  const stageLabel = document.getElementById('release-progress-stage')
  if (stageLabel) stageLabel.textContent = stage
  const speed = document.getElementById('release-progress-speed')
  if (speed) {
    const bytesPerSecond = elapsedMs > 0 ? (downloaded / elapsedMs) * 1000 : 0
    speed.textContent = `${formatBytes(bytesPerSecond)}/с`
  }
  const mb = document.getElementById('release-progress-mb')
  if (mb) {
    mb.textContent = total > 0
      ? `${formatBytes(downloaded)} / ${formatBytes(total)}`
      : formatBytes(downloaded)
  }
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 Б'
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} МБ`
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} КБ`
  return `${Math.round(bytes)} Б`
}
