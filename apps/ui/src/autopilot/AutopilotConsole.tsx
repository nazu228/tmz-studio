/**
 * Пульт автопилота — компактная панель управления заполнением 1С.
 *
 * Все решения о безопасности (журнал до ввода, одиночные клики, запрет
 * сохранения документа) остаются в движке `chrysaor-uia`. Пульт только
 * выбирает отчёт, показывает очередь и живой прогресс.
 */

import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import {
  autopilotAvailable,
  cancelAutopilot,
  nextAutopilotStep,
  pauseAutopilot,
  resumeAutopilot,
  setStepMode,
  type AutopilotDocument,
  type AutopilotOutcome,
  type AutopilotProgress,
  type AutopilotQueue,
  type AutopilotTarget,
  listTargets,
  loadProgress,
  onProgress,
  openConsoleWindow,
  parseReport,
  pickReportFile,
  runAutopilot,
  setWindowTitle,
} from './ipc'

interface Profile {
  title: string
  department: string
  warehouse: string
}

interface RunningState {
  doc: AutopilotDocument
  rows: number
}

const PROFILE_KEY = 'tmz.autopilot.profile'
const DEFAULT_PROFILE: Profile = {
  title: 'Demo 1C',
  department: 'Демо',
  warehouse: 'Основной склад',
}

function loadProfile(): Profile {
  try {
    const raw = localStorage.getItem(PROFILE_KEY)
    if (raw) return { ...DEFAULT_PROFILE, ...JSON.parse(raw) as Partial<Profile> }
  } catch {
    // fresh profile
  }
  return DEFAULT_PROFILE
}

function Shell({ embedded, children }: { embedded: boolean; children: ReactNode }) {
  if (embedded) {
    return <div className="autopilot-panel autopilot-panel-embedded">{children}</div>
  }
  return (
    <div className="autopilot-overlay">
      <div className="autopilot-panel">{children}</div>
    </div>
  )
}

export function AutopilotConsole({ onClose, embedded = false, standalone = false }: { onClose?: () => void; embedded?: boolean; standalone?: boolean }) {
  const [profile, setProfile] = useState<Profile>(loadProfile)
  const [targets, setTargets] = useState<AutopilotTarget[]>([])
  const [hwnd, setHwnd] = useState<number | null>(null)
  const [queue, setQueue] = useState<AutopilotQueue | null>(null)
  const [parsing, setParsing] = useState(false)
  const [running, setRunning] = useState<RunningState | null>(null)
  const [progress, setProgress] = useState<AutopilotProgress | null>(null)
  const [results, setResults] = useState<Record<number, AutopilotOutcome>>({})
  const [manualDone, setManualDone] = useState<Record<number, boolean>>({})
  const [paused, setPaused] = useState(false)
  const [stepMode, setStepModeState] = useState(false)
  const [notice, setNotice] = useState('')
  const stopAll = useRef(false)

  useEffect(() => {
    localStorage.setItem(PROFILE_KEY, JSON.stringify(profile))
    void setWindowTitle(profile.title)
      .then(() => listTargets())
      .then((found) => setTargets(found))
      .catch(() => setTargets([]))
  }, [profile])

  useEffect(() => {
    if (!running) return
    let closed = false
    void onProgress((event) => {
      if (!closed) setProgress(event)
    }).then((unlisten) => {
      if (closed) unlisten()
      else return () => { closed = true; unlisten() }
    })
    return () => { closed = true }
  }, [running])

  const refreshTargets = useCallback(() => {
    listTargets()
      .then((found) => {
        setTargets(found)
        if (found.length === 0) {
          setNotice(`Окно с заголовком «${profile.title}» не найдено. Проверь точный заголовок базы 1С.`)
        } else {
          setNotice('')
        }
      })
      .catch((error) => setNotice(String(error)))
  }, [profile.title])

  const pickFile = useCallback(async () => {
    setParsing(true)
    setNotice('')
    try {
      const path = await pickReportFile()
      if (!path) return
      const parsed = await parseReport(path, profile.warehouse, profile.department)
      setQueue(parsed)
      if (parsed.documents.length === 0) {
        setNotice('В отчёте нет документов для заполнения.')
      }
    } catch (error) {
      setQueue(null)
      setNotice(String(error))
    } finally {
      setParsing(false)
    }
  }, [profile.warehouse, profile.department])

  const togglePause = useCallback(async () => {
    try {
      if (paused) {
        await resumeAutopilot()
        setPaused(false)
      } else {
        await pauseAutopilot()
        setPaused(true)
      }
    } catch (error) {
      setNotice(String(error))
    }
  }, [paused])

  const toggleStepMode = useCallback(async () => {
    const next = !stepMode
    try {
      await setStepMode(next)
      setStepModeState(next)
    } catch (error) {
      setNotice(String(error))
    }
  }, [stepMode])

  const nextStep = useCallback(async () => {
    try {
      await nextAutopilotStep()
    } catch (error) {
      setNotice(String(error))
    }
  }, [])

  const stopRun = useCallback(async () => {
    stopAll.current = true
    try {
      await cancelAutopilot()
    } catch (error) {
      setNotice(String(error))
    }
  }, [])

  const markManual = useCallback((doc: AutopilotDocument) => {
    setManualDone((current) => ({ ...current, [doc.doc_index]: true }))
  }, [])

  const runDocument = useCallback(async (doc: AutopilotDocument): Promise<AutopilotOutcome | null> => {
    if (hwnd === null) {
      setNotice('Сначала выбери окно 1С.')
      return null
    }
    setNotice('')
    setPaused(false)
    setRunning({ doc, rows: doc.items_count })
    void loadProgress(doc.journal)
      .then((existing) => setProgress(existing))
      .catch(() => setProgress(null))
    try {
      const outcome = await runAutopilot(hwnd, doc.report, doc.journal)
      setResults((current) => ({ ...current, [doc.doc_index]: outcome }))
      if (!outcome.success && outcome.error) {
        setNotice(outcome.error)
      }
      return outcome
    } catch (error) {
      setNotice(String(error))
      return null
    } finally {
      setRunning(null)
    }
  }, [hwnd])

  const runReadyQueue = useCallback(async () => {
    if (!queue) return
    stopAll.current = false
    for (const doc of queue.documents) {
      if (stopAll.current) break
      const done = results[doc.doc_index]
      if (!doc.ready || done?.success || manualDone[doc.doc_index]) continue
      // eslint-disable-next-line no-await-in-loop
      const outcome = await runDocument(doc)
      if (!outcome?.success) break
    }
  }, [queue, results, manualDone, runDocument])

  useEffect(() => {
    return () => { stopAll.current = true }
  }, [])

  if (!autopilotAvailable()) {
    return (
      <Shell embedded={embedded}>
        <div className="ap-header">
          <span className="ap-title">🚀 Пульт автопилота 1С</span>
          {!embedded && onClose && (
            <button type="button" className="ap-close" onClick={onClose}>✕</button>
          )}
        </div>
        <p className="ap-notice">Пульт работает только внутри приложения TMZ Studio.</p>
      </Shell>
    )
  }

  const rowsDone = progress ? progress.add_intents.length : 0

  return (
    <Shell embedded={embedded}>
        <div className="ap-header">
          <span className="ap-title">🚀 Пульт автопилота 1С</span>
          <div className="ap-header-actions">
            {!standalone && (
              <button
                type="button"
                className="ap-btn"
                onClick={() => {
                  void openConsoleWindow().catch((error) => setNotice(String(error)))
                }}
              >
                🪟 В окне
              </button>
            )}
            {!embedded && onClose && (
              <button type="button" className="ap-close" onClick={onClose} disabled={running !== null}>✕</button>
            )}
          </div>
        </div>

        <p className="ap-supervised">
          Заполнение идёт в живой базе 1С под твоим присмотром. Документ
          <b> НЕ сохраняется и НЕ проводится</b> — черновик закрой вручную и проверь.
        </p>

        <div className="ap-grid">
          <label className="ap-field">
            <span>Заголовок окна 1С</span>
            <input
              value={profile.title}
              onChange={(event) => setProfile({ ...profile, title: event.target.value })}
              placeholder="точный заголовок базы"
            />
          </label>
          <label className="ap-field">
            <span>Подразделение</span>
            <input
              value={profile.department}
              onChange={(event) => setProfile({ ...profile, department: event.target.value })}
            />
          </label>
          <label className="ap-field">
            <span>Склад</span>
            <input
              value={profile.warehouse}
              onChange={(event) => setProfile({ ...profile, warehouse: event.target.value })}
            />
          </label>
        </div>

        <div className="ap-row">
          <button type="button" className="ap-btn" onClick={refreshTargets}>Обновить окна</button>
          <select
            className="ap-select"
            value={hwnd ?? ''}
            onChange={(event) => setHwnd(event.target.value === '' ? null : Number(event.target.value))}
          >
            <option value="">— окно 1С —</option>
            {targets.map((target) => (
              <option key={target.hwnd} value={target.hwnd}>
                {target.title} ({target.hwnd})
              </option>
            ))}
          </select>
          <button type="button" className="ap-btn" onClick={() => void pickFile()} disabled={parsing}>
            {parsing ? 'Читаю отчёт…' : '📂 Выбрать отчёт'}
          </button>
          {queue && (
            <span className="ap-queue-meta">
              {queue.filename} · готово {queue.ready} / внимание {queue.attention}
            </span>
          )}
        </div>

        {notice && <p className="ap-notice">{notice}</p>}

        {queue && queue.documents.length > 0 && (
          <>
            <div className="ap-row">
              <button
                type="button"
                className="ap-btn ap-btn-primary"
                onClick={() => void runReadyQueue()}
                disabled={running !== null || hwnd === null}
              >
                ▶ Заполнить все готовые
              </button>
              <button
                type="button"
                className="ap-btn"
                onClick={() => void toggleStepMode()}
                disabled={running !== null}
              >
                По шагам: {stepMode ? 'вкл' : 'выкл'}
              </button>
            </div>

            <div className="ap-queue">
              {queue.documents.map((doc) => {
                const outcome = results[doc.doc_index]
                return (
                  <div key={doc.doc_index} className="ap-doc">
                    <div className="ap-doc-line">
                      <span className="ap-doc-house">{doc.house || `Документ ${doc.doc_index}`}</span>
                      <span className="ap-doc-meta">{doc.doc_date} · позиций: {doc.items_count}</span>
                      <span className={`ap-chip ${doc.ready ? 'ok' : 'warn'}`}>
                        {doc.ready ? 'готов' : (doc.needs_review ? 'проверь' : doc.status)}
                      </span>
                      {outcome && (
                        <span className={`ap-chip ${outcome.success ? 'ok' : 'err'}`}>
                          {outcome.success ? 'заполнено ✓' : `ошибка (${outcome.code ?? '?'})`}
                        </span>
                      )}
                      {manualDone[doc.doc_index] && <span className="ap-chip ok">учтено вручную</span>}
                      <button
                        type="button"
                        className="ap-btn"
                        onClick={() => markManual(doc)}
                        disabled={running !== null || outcome?.success === true || manualDone[doc.doc_index] === true}
                        title="Оператор закрыл документ вручную"
                      >
                        Учтено вручную
                      </button>
                      <button
                        type="button"
                        className="ap-btn ap-btn-run"
                        onClick={() => void runDocument(doc)}
                        disabled={running !== null || !doc.ready}
                      >
                        ▶ Заполнить
                      </button>
                    </div>
                    {outcome && !outcome.success && outcome.error && (
                      <p className="ap-doc-error">{outcome.error}</p>
                    )}
                    {outcome?.verify?.checks && outcome.verify.checks.length > 0 && (
                      <details className="ap-checks">
                        <summary>
                          Проверки: {outcome.verify.checks.filter((check) => check.status === 'ok').length} ок
                          {' / '}
                          {outcome.verify.checks.filter((check) => check.status !== 'ok').length} с замечаниями
                        </summary>
                        <ul>
                          {outcome.verify.checks.map((check, index) => (
                            <li key={index} className={check.status === 'ok' ? 'ok' : 'warn'}>
                              {check.field ?? 'проверка'}: {check.status ?? '?'}
                              {check.status !== 'ok' && check.expected !== undefined && (
                                <> — ждали {String(check.expected)}, в 1С {String(check.actual)}</>
                              )}
                            </li>
                          ))}
                        </ul>
                      </details>
                    )}
                    {!doc.ready && doc.issues.length > 0 && (
                      <ul className="ap-issues">
                        {doc.issues.slice(0, 4).map((issue, index) => (
                          <li key={index}>{issue.code}: {issue.action}</li>
                        ))}
                      </ul>
                    )}
                  </div>
                )
              })}
            </div>
          </>
        )}

        {running && (
          <div className="ap-progress">
            <div className="ap-progress-line">
              <span>{running.doc.house || `Документ ${running.doc.doc_index}`}</span>
              <span className="font-mono">строка {rowsDone} / {running.rows}</span>
              <button type="button" className="ap-btn" onClick={() => void togglePause()}>
                {paused ? '▶ Продолжить' : '⏸ Пауза'}
              </button>
              {stepMode && (
                <button type="button" className="ap-btn" onClick={() => void nextStep()}>
                  ⏭ Следующий шаг
                </button>
              )}
              <button type="button" className="ap-btn" onClick={() => void stopRun()}>
                ⏹ Остановить
              </button>
            </div>
            <div className="progress-track">
              <div
                className="progress-fill"
                style={{ width: `${running.rows > 0 ? Math.round((rowsDone / running.rows) * 100) : 0}%` }}
              />
            </div>
          </div>
        )}

        {results && Object.values(results).some((outcome) => outcome.success) && (
          <p className="ap-done">
            Готово — черновок заполнен и сверен. Закрой его в 1С <b>без сохранения</b>.
          </p>
        )}
    </Shell>
  )
}
