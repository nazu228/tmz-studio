/**
 * Пульт автопилота — компактная панель управления заполнением 1С.
 *
 * Все решения о безопасности (журнал до ввода, одиночные клики, запрет
 * сохранения документа) остаются в движке `chrysaor-uia`. Пульт только
 * выбирает отчёт, показывает очередь и живой прогресс.
 */

import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { houseSvg } from './houseScene'
import {
  autopilotAvailable,
  cancelAutopilot,
  kbArticles,
  kbCatalog,
  kbHouseGroups,
  kbImportCatalog,
  kbImportCatalogFile,
  kbImportHouseGroups,
  kbMaterials,
  kbSetHouseGroup,
  kbTeach,
  kbUndoTeach,
  nextAutopilotStep,
  pauseAutopilot,
  resumeAutopilot,
  setStepMode,
  type AutopilotDocument,
  type AutopilotJob,
  type AutopilotOutcome,
  type AutopilotProgress,
  type AutopilotQueue,
  type AutopilotTarget,
  type AutopilotVerifyCheck,
  type CatalogRow,
  type KbArticles,
  type KbCatalog,
  type KbHouseGroups,
  type MaterialRule,
  listTargets,
  listJobs,
  loadProgress,
  listReports,
  onProgress,
  openConsoleWindow,
  parseReport,
  pickCatalogFile,
  pickReportFile,
  reopenReport,
  resetJournal,
  runAutopilot,
  saveDocReport,
  setManualMark,
  setWindowTitle,
  type SavedReport,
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

interface ReportItem {
  name: string
  raw_name: string
  matched_1c: string
  qty: string
  unit: string
  account: string
}

function reportItems(report: unknown): ReportItem[] {
  const items = (report as { items?: unknown } | null)?.items
  if (!Array.isArray(items)) return []
  return items.map((item) => {
    const value = item as Record<string, unknown>
    const matched = String(value.matched_1c ?? value.raw_name ?? '')
    return {
      name: matched,
      raw_name: String(value.raw_name ?? matched),
      matched_1c: matched,
      qty: String(value.qty ?? ''),
      unit: String(value.unit ?? ''),
      account: String(value.account ?? ''),
    }
  })
}

function reportText(report: unknown, key: string): string {
  const value = (report as Record<string, unknown> | null)?.[key]
  return typeof value === 'string' ? value : ''
}

type EditItem = { name: string; qty: string; unit: string; account: string }

/**
 * Material name input with a live catalog search: the operator types a
 * couple of letters and picks the exact 1C nomenclature name from the
 * suggestions, so the autopilot never receives a typo'd material.
 */
function MaterialInput({
  value,
  onChange,
  onPick,
}: {
  value: string
  onChange: (name: string) => void
  onPick: (name: string, unit: string) => void
}) {
  const [suggests, setSuggests] = useState<CatalogRow[]>([])
  const [open, setOpen] = useState(false)
  const timer = useRef<number | null>(null)

  const search = (next: string) => {
    if (timer.current !== null) window.clearTimeout(timer.current)
    if (!autopilotAvailable() || next.trim().length < 2) {
      setSuggests([])
      return
    }
    timer.current = window.setTimeout(() => {
      kbCatalog(next.trim(), 8)
        .then((data) => setSuggests(data.rows))
        .catch(() => setSuggests([]))
    }, 250)
  }

  return (
    <span className="ap-item-name">
      <input
        value={value}
        placeholder="Материал 1С"
        onFocus={() => setOpen(true)}
        onChange={(event) => {
          onChange(event.target.value)
          setOpen(true)
          search(event.target.value)
        }}
        onKeyDown={(event) => {
          if (event.key === 'Escape') setOpen(false)
          if (event.key === 'Enter' && suggests.length > 0) {
            event.preventDefault()
            onPick(suggests[0].name, suggests[0].unit)
            setOpen(false)
          }
        }}
        onBlur={() => window.setTimeout(() => setOpen(false), 150)}
      />
      {open && suggests.length > 0 && (
        <span className="ap-suggest">
          {suggests.map((row) => (
            <button
              key={`${row.code}-${row.name}`}
              type="button"
              title={row.code ? `${row.name} (${row.code})` : row.name}
              onMouseDown={(event) => {
                event.preventDefault()
                onPick(row.name, row.unit)
                setOpen(false)
              }}
            >
              {row.name}
            </button>
          ))}
        </span>
      )}
    </span>
  )
}

/** Human hints for the machine action codes of `document_issues`. */
const ISSUE_HINTS: Record<string, string> = {
  correct_report: 'исправьте значение в редакторе документа',
  confirm_article: 'подтвердите статью затрат в редакторе документа',
  match_material: 'выберите точную номенклатуру 1С в редакторе документа',
  reload_report: 'повторно загрузите отчёт',
}

/** Row of a name mismatch check: machine key `row.N.name` first, the human
 *  label «Строка N: Номенклатура» as the fallback for older payloads. */
const ROW_NAME_KEY = /^row\.(\d+)\.name$/
const ROW_NAME_LABEL = /^Строка (\d+): Номенклатура$/
function rowNameIndex(check: AutopilotVerifyCheck): number | null {
  const byKey = ROW_NAME_KEY.exec(check.key ?? '')
  if (byKey) return Number(byKey[1]) - 1
  const byLabel = ROW_NAME_LABEL.exec(check.field ?? '')
  if (byLabel) return Number(byLabel[1]) - 1
  return null
}

function nextAction(progress: AutopilotProgress | null, rows: number): string {
  if (!progress) return 'Ожидание запуска'
  if (progress.costs_close_pending) return 'Закрываем «Счета затрат»'
  if (progress.costs_open_pending) return 'Открываем «Счета затрат»'
  if (progress.creation_intent && !progress.form_id) return 'Создаём документ'
  const reference = Object.values(progress.reference_intents ?? {}).find((item) => item.stage !== 'selected')
  if (reference) return `Выбираем «${reference.query}»`
  const added = progress.add_intents?.length ?? 0
  if (added < rows) return `Добавляем строку ${added + 1}`
  const confirmed = progress.confirmed_qty?.length ?? 0
  if (confirmed < rows) return `Строка ${confirmed + 1}: количество`
  return 'Сверка документа'
}

function houseState(
  outcome: AutopilotOutcome | undefined,
  running: RunningState | null,
  doc: AutopilotDocument,
  manual: boolean,
): string {
  if (outcome?.success) return 'state-ok'
  if (outcome && !outcome.success) return 'state-err'
  if (running?.doc.doc_index === doc.doc_index) return 'state-run'
  if (manual) return 'state-muted'
  return 'state-idle'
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
  const [reports, setReports] = useState<SavedReport[]>([])
  const [jobs, setJobs] = useState<AutopilotJob[]>([])
  const [consoleTab, setConsoleTab] = useState<'docs' | 'kb' | 'history'>('docs')
  const [jobProgress, setJobProgress] = useState<{ id: number; confirmed: number; added: number } | null>(null)
  const [expanded, setExpanded] = useState<Record<number, boolean>>({})
  const [editGroup, setEditGroup] = useState('')
  const [editArticle, setEditArticle] = useState('')
  const [editPurpose, setEditPurpose] = useState('')
  const [editItems, setEditItems] = useState<EditItem[]>([])
  const [editError, setEditError] = useState('')
  const [editBusy, setEditBusy] = useState(false)
  const [paused, setPaused] = useState(false)
  const [stepMode, setStepModeState] = useState(false)
  const [notice, setNotice] = useState('')
  const stopAll = useRef(false)
  const [kbTab, setKbTab] = useState<'houses' | 'catalog' | 'articles' | 'materials'>('houses')
  const [kbCatalogData, setKbCatalogData] = useState<KbCatalog | null>(null)
  const [kbCatalogQuery, setKbCatalogQuery] = useState('')
  const [kbArticlesData, setKbArticlesData] = useState<KbArticles | null>(null)
  const [kbHousesData, setKbHousesData] = useState<KbHouseGroups | null>(null)
  const [kbMaterialRules, setKbMaterialRules] = useState<MaterialRule[]>([])
  const [kbNotice, setKbNotice] = useState('')
  const [kbBusy, setKbBusy] = useState(false)
  const [groupDraft, setGroupDraft] = useState<Record<string, string>>({})
  const [houseImportText, setHouseImportText] = useState('')
  const [catalogImportText, setCatalogImportText] = useState('')

  useEffect(() => {
    localStorage.setItem(PROFILE_KEY, JSON.stringify(profile))
    void setWindowTitle(profile.title)
      .then(() => listTargets())
      .then((found) => setTargets(found))
      .catch(() => setTargets([]))
  }, [profile])

  useEffect(() => {
    if (!running) return
    let unlisten: (() => void) | null = null
    let closed = false
    void onProgress((event) => {
      if (!closed) setProgress(event)
    }).then((fn) => {
      if (closed) fn()
      else unlisten = fn
    })
    return () => {
      closed = true
      unlisten?.()
    }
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

  const applyQueue = useCallback((parsed: AutopilotQueue) => {
    setQueue(parsed)
    setResults({})
    setProgress(null)
    setExpanded({})
    setManualDone(
      Object.fromEntries(
        parsed.documents.filter((doc) => doc.manual).map((doc) => [doc.doc_index, true]),
      ),
    )
    if (parsed.documents.length === 0) {
      setNotice('В отчёте нет документов для заполнения.')
    }
  }, [])

  const refreshReports = useCallback(() => {
    if (!autopilotAvailable()) return
    listReports()
      .then((items) => setReports(items))
      .catch(() => setReports([]))
  }, [])

  const refreshJobs = useCallback(() => {
    if (!autopilotAvailable()) return
    listJobs()
      .then((items) => setJobs(items))
      .catch(() => setJobs([]))
  }, [])

  const showJobProgress = useCallback(async (job: AutopilotJob) => {
    if (!job.journal) {
      setNotice('Для этой записи нет журнала прогресса.')
      return
    }
    try {
      const saved = await loadProgress(job.journal)
      setJobProgress({
        id: job.id,
        confirmed: saved?.confirmed_qty.length ?? 0,
        added: saved?.add_intents.length ?? 0,
      })
    } catch (error) {
      setNotice(String(error))
    }
  }, [])

  useEffect(() => {
    refreshReports()
    refreshJobs()
    // Datalists for the inline document editor: 1C group/article/purpose
    // suggestions without opening the knowledge-base block.
    if (autopilotAvailable()) {
      kbHouseGroups().then(setKbHousesData).catch(() => undefined)
      kbArticles().then(setKbArticlesData).catch(() => undefined)
    }
  }, [refreshReports, refreshJobs])

  const loadKbHouses = useCallback(() => {
    kbHouseGroups().then(setKbHousesData).catch((error) => setKbNotice(String(error)))
  }, [])

  const loadKbArticles = useCallback(() => {
    kbArticles().then(setKbArticlesData).catch((error) => setKbNotice(String(error)))
  }, [])

  const loadKbMaterials = useCallback(() => {
    kbMaterials().then(setKbMaterialRules).catch((error) => setKbNotice(String(error)))
  }, [])

  const loadKbCatalog = useCallback((query: string) => {
    kbCatalog(query).then(setKbCatalogData).catch((error) => setKbNotice(String(error)))
  }, [])

  useEffect(() => {
    if (consoleTab !== 'kb' || !autopilotAvailable()) return
    loadKbHouses()
    loadKbArticles()
    loadKbMaterials()
    loadKbCatalog(kbCatalogQuery)
    // The tab data is loaded on first open; explicit buttons refresh it.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [consoleTab])

  const saveHouseGroup = async (doc: AutopilotDocument, value: string) => {
    const group = value.trim()
    if (!group) {
      setKbNotice('Укажи точное название группы.')
      return
    }
    setKbBusy(true)
    try {
      await kbSetHouseGroup(doc.warehouse, doc.house, group)
      setQueue((current) => current && ({
        ...current,
        documents: current.documents.map((item) =>
          item.house === doc.house && item.warehouse === doc.warehouse
            ? {
                ...item,
                group,
                report: {
                  ...(item.report as Record<string, unknown>),
                  nomenclature_group_1c: group,
                },
              }
            : item,
        ),
      }))
      setGroupDraft((current) => ({ ...current, [doc.doc_key]: group }))
      setKbNotice(`Группа сохранена: ${doc.house} → ${group}`)
      loadKbHouses()
    } catch (error) {
      setKbNotice(String(error))
    } finally {
      setKbBusy(false)
    }
  }

  const importHouseGroups = async () => {
    const items = houseImportText.split('\n').map((line) => line.trim()).filter(Boolean)
    if (items.length === 0) {
      setKbNotice('Вставь хотя бы одно название группы.')
      return
    }
    setKbBusy(true)
    try {
      const result = await kbImportHouseGroups(items)
      setHouseImportText('')
      setKbHousesData((current) => ({ groups: result.groups, rules: current?.rules ?? [] }))
      setKbNotice(`Добавлено названий: ${result.added}. Всего в списке: ${result.groups.length}.`)
    } catch (error) {
      setKbNotice(String(error))
    } finally {
      setKbBusy(false)
    }
  }

  const importCatalog = async () => {
    if (!catalogImportText.trim()) {
      setKbNotice('Вставь наименования, по одному в строке.')
      return
    }
    setKbBusy(true)
    try {
      const result = await kbImportCatalog(catalogImportText)
      setCatalogImportText('')
      loadKbCatalog(kbCatalogQuery)
      setKbNotice(`Добавлено: ${result.added}. Всего в справочнике: ${result.total}.`)
    } catch (error) {
      setKbNotice(String(error))
    } finally {
      setKbBusy(false)
    }
  }

  const importCatalogFile = async () => {
    const path = await pickCatalogFile()
    if (!path) return
    setKbBusy(true)
    try {
      const result = await kbImportCatalogFile(path)
      loadKbCatalog(kbCatalogQuery)
      setKbNotice(
        `Файл «${result.filename}»: позиций ${result.submitted}, новых ${result.added}, обновлено ${result.updated}. Всего: ${result.total}.`,
      )
    } catch (error) {
      setKbNotice(String(error))
    } finally {
      setKbBusy(false)
    }
  }

  const forgetRule = async (rule: MaterialRule) => {
    setKbBusy(true)
    try {
      await kbUndoTeach(rule.raw_name, rule.warehouse)
      setKbNotice(`Сопоставление удалено: ${rule.raw_name}`)
      loadKbMaterials()
    } catch (error) {
      setKbNotice(String(error))
    } finally {
      setKbBusy(false)
    }
  }

  const teachCheck = async (doc: AutopilotDocument, check: AutopilotVerifyCheck) => {
    const row = rowNameIndex(check)
    if (row === null) {
      setKbNotice('Запомнить можно только расхождение строки материала.')
      return
    }
    const item = reportItems(doc.report)[row]
    if (!item) {
      setKbNotice('Строка не найдена в отчёте.')
      return
    }
    const actual = String(check.actual ?? item.matched_1c)
    // The taught mapping must keep the row's own account; a hardcoded
    // '10.01' would silently write a wrong account for costed materials.
    const account = item.account || reportText(doc.report, 'account_credit') || '10.01'
    setKbBusy(true)
    try {
      await kbTeach(item.raw_name, actual, doc.warehouse, item.unit, account)
      setKbNotice(`Запомнено: ${item.raw_name} → ${actual}. Применится при следующем разборе.`)
      loadKbMaterials()
    } catch (error) {
      setKbNotice(String(error))
    } finally {
      setKbBusy(false)
    }
  }

  const pickFile = useCallback(async () => {
    setParsing(true)
    setNotice('')
    try {
      const path = await pickReportFile()
      if (!path) return
      const parsed = await parseReport(path, profile.warehouse, profile.department)
      applyQueue(parsed)
      refreshReports()
    } catch (error) {
      // A failed upload must not destroy the queue the operator is working
      // on; the notice explains what went wrong with the new file.
      setNotice(String(error))
    } finally {
      setParsing(false)
    }
  }, [profile.warehouse, profile.department, applyQueue, refreshReports])

  const reopenSaved = useCallback(
    async (report: SavedReport) => {
      setParsing(true)
      setNotice('')
      try {
        const parsed = await reopenReport(report.report_id, profile.department, profile.warehouse)
        applyQueue(parsed)
        refreshReports()
      } catch (error) {
        setNotice(String(error))
      } finally {
        setParsing(false)
      }
    },
    [profile.department, profile.warehouse, applyQueue, refreshReports],
  )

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

  const markManual = useCallback(
    async (doc: AutopilotDocument) => {
      if (!queue) return
      const next = !manualDone[doc.doc_index]
      try {
        await setManualMark(queue.report_id, doc.doc_key, next)
        setManualDone((current) => ({ ...current, [doc.doc_index]: next }))
      } catch (error) {
        setNotice(String(error))
      }
    },
    [queue, manualDone],
  )

  const startEdit = useCallback((doc: AutopilotDocument) => {
    setEditGroup(reportText(doc.report, 'nomenclature_group_1c') || doc.group)
    setEditArticle(reportText(doc.report, 'expense_article_1c') || doc.article)
    setEditPurpose(reportText(doc.report, 'purpose_1c'))
    setEditItems(reportItems(doc.report))
    setEditError('')
  }, [])

  const updateItem = useCallback((index: number, patch: Partial<EditItem>) => {
    setEditItems((current) => current.map((item, i) => (i === index ? { ...item, ...patch } : item)))
  }, [])

  const removeItem = useCallback((index: number) => {
    setEditItems((current) => current.filter((_, i) => i !== index))
  }, [])

  const addItem = useCallback(() => {
    setEditItems((current) => [...current, { name: '', qty: '1', unit: 'шт', account: '' }])
  }, [])

  const saveEdit = useCallback(
    async (doc: AutopilotDocument) => {
      if (!queue) return
      const updatedItems = editItems
        .map((item) => ({ ...item, name: item.name.trim() }))
        .filter((item) => item.name !== '')
      // The operator's «Сохранить» IS the confirmation: every field below was
      // either picked from the live 1C catalog or deliberately typed. The
      // payload must say so, or the engine's gate rejects exactly the
      // documents that needed editing (the v1.4.4 dead end: «Сначала
      // подтвердите все сопоставления в отчёте»).
      const updated = {
        ...(typeof doc.report === 'object' && doc.report !== null ? doc.report : {}),
        status: 'confirmed',
        needs_review: false,
        expense_article_status: 'confirmed',
        nomenclature_group_1c: editGroup.trim(),
        expense_article_1c: editArticle.trim(),
        purpose_1c: editPurpose.trim(),
        items: updatedItems.map((item) => ({
          status: 'confirmed',
          raw_name: item.name,
          matched_1c: item.name,
          qty: item.qty.trim(),
          unit: item.unit.trim() || 'шт',
          // Keep the row's own account so a costed material is not silently
          // re-accounted from the document default on save.
          account: item.account,
        })),
      }
      setEditBusy(true)
      try {
        // One backend call validates with the engine's own gate, persists
        // the edit (it survives a reopen of this report) and returns the
        // re-keyed journal path so a resume never mixes two payloads.
        const saved = await saveDocReport(queue.report_id, updated)
        setQueue((current) => {
          if (!current) return current
          const documents = current.documents.map((item) =>
            item.doc_index === doc.doc_index
              ? {
                  ...item,
                  // doc_key stays the PARSED document identity (house +
                  // article): manual marks are keyed by it. The saved edit is
                  // found on reopen by house + raw section on the backend.
                  report: updated,
                  group: editGroup.trim(),
                  article: editArticle.trim(),
                  items_count: updatedItems.length,
                  ready: true,
                  issues: [],
                  journal: saved.journal,
                }
              : item,
          )
          const ready = documents.filter((item) => item.ready).length
          return { ...current, documents, ready, attention: documents.length - ready }
        })
        // The house-group rule is a convenience for future parses; a failure
        // must be visible instead of silently reverting the group later.
        let ruleWarning = ''
        try {
          await kbSetHouseGroup(doc.warehouse, doc.house, editGroup.trim())
        } catch (error) {
          ruleWarning = `; правило «дом → группа» не сохранено: ${String(error)}`
        }
        setNotice(`Документ «${doc.house}» обновлён${ruleWarning}`)
        setExpanded((current) => ({ ...current, [doc.doc_index]: false }))
        setEditError('')
      } catch (error) {
        setEditError(String(error))
      } finally {
        setEditBusy(false)
      }
    },
    [queue, editGroup, editArticle, editPurpose, editItems],
  )

  const runDocument = useCallback(async (doc: AutopilotDocument): Promise<AutopilotOutcome | null> => {
    if (hwnd === null) {
      setNotice('Сначала выбери окно 1С.')
      return null
    }
    setNotice('')
    setPaused(false)
    setJobProgress(null)
    setConsoleTab('docs')
    setRunning({ doc, rows: doc.items_count })
    void loadProgress(doc.journal)
      .then((existing) => setProgress(existing))
      .catch(() => setProgress(null))
    try {
      const outcome = await runAutopilot(hwnd, doc.report, doc.journal, {
        reportId: queue?.report_id ?? '',
        docKey: doc.doc_key,
        filename: queue?.filename ?? '',
        house: doc.house,
      })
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
      refreshJobs()
    }
  }, [hwnd, queue, refreshJobs])

  /** Forget the previous run's journal and retry the document from scratch.
   *  The engine still refuses a non-empty draft, so this can only start a new
   *  document after the operator closed the old one without saving. */
  const resetAndRetry = useCallback(
    async (doc: AutopilotDocument) => {
      try {
        await resetJournal(doc.journal)
      } catch (error) {
        setNotice(String(error))
        return
      }
      setResults((current) => {
        const next = { ...current }
        delete next[doc.doc_index]
        return next
      })
      await runDocument(doc)
    },
    [runDocument],
  )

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
  const purposeNames = Array.from(
    new Set(
      (kbArticlesData?.mappings ?? [])
        .map((mapping) => mapping.purpose_1c)
        .filter((purpose): purpose is string => Boolean(purpose)),
    ),
  )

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
            <span className="ap-queue-meta" title="Склад, которым keyed текущая очередь">
              {queue.warehouse} · {queue.filename} · готово {queue.ready} / внимание {queue.attention}
            </span>
          )}
        </div>

        {reports.length > 0 && (
          <div className="ap-saved">
            <div className="ap-saved-title">Сохранённые отчёты</div>
            {reports.slice(0, 6).map((report) => (
              <div key={report.report_id} className="ap-saved-row">
                <span className="ap-saved-name" title={report.source_path}>{report.filename}</span>
                <span className="ap-saved-meta">
                  {report.warehouse} · {report.period} · {report.documents_count} док.
                </span>
                <button
                  type="button"
                  className="ap-btn"
                  onClick={() => void reopenSaved(report)}
                  disabled={parsing || running !== null}
                >
                  Открыть
                </button>
              </div>
            ))}
          </div>
        )}

        {notice && <p className="ap-notice">{notice}</p>}

        {running && (
          <div className="ap-progress">
            <div className="ap-progress-line">
              <span
                className="ap-house ap-house-large state-run"
                dangerouslySetInnerHTML={{ __html: houseSvg(running.doc.house, true) }}
                title={running.doc.house}
              />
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
            <p className="ap-next">Сейчас: {nextAction(progress, running.rows)}</p>
            <p className="ap-hotkeys">Esc — остановить · Pause — шаг/пауза</p>
          </div>
        )}

        {results && Object.values(results).some((outcome) => outcome.success) && (
          <p className="ap-done">
            Готово — черновик заполнен и сверен. Закрой его в 1С <b>без сохранения</b>.
          </p>
        )}

        <div className="ap-tabs">
          <button
            type="button"
            className={`ap-tab ${consoleTab === 'docs' ? 'active' : ''}`}
            onClick={() => setConsoleTab('docs')}
          >
            📄 Документы{queue && queue.documents.length > 0 ? ` (${queue.documents.length})` : ''}
          </button>
          <button
            type="button"
            className={`ap-tab ${consoleTab === 'kb' ? 'active' : ''}`}
            onClick={() => setConsoleTab('kb')}
          >
            📚 База знаний
          </button>
          <button
            type="button"
            className={`ap-tab ${consoleTab === 'history' ? 'active' : ''}`}
            onClick={() => setConsoleTab('history')}
          >
            🕘 История{jobs.length > 0 ? ` (${jobs.length})` : ''}
          </button>
        </div>

        {consoleTab === 'docs' && queue && queue.documents.length > 0 && (
          <>
            <div className="ap-summary">
              <span className="ap-summary-name">{queue.filename}</span>
              <span>
                {queue.documents.length} док. ·{' '}
                {queue.documents.reduce((sum, doc) => sum + doc.items_count, 0)} строк
              </span>
              <span className="ap-chip ok">готово {queue.ready}</span>
              {queue.attention > 0 && <span className="ap-chip warn">внимание {queue.attention}</span>}
            </div>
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
              <datalist id="ap-datalist-groups">
                {(kbHousesData?.groups ?? []).map((name) => (
                  <option key={name} value={name} />
                ))}
              </datalist>
              <datalist id="ap-datalist-articles">
                {(kbArticlesData?.articles ?? []).map((name) => (
                  <option key={name} value={name} />
                ))}
              </datalist>
              <datalist id="ap-datalist-purposes">
                {purposeNames.map((name) => (
                  <option key={name} value={name} />
                ))}
              </datalist>
              {queue.documents.map((doc) => {
                const outcome = results[doc.doc_index]
                return (
                  <div key={doc.doc_index} className="ap-doc">
                    <div className="ap-doc-line">
                      <span
                        className={`ap-house ${houseState(outcome, running, doc, Boolean(manualDone[doc.doc_index]))}`}
                        dangerouslySetInnerHTML={{ __html: houseSvg(doc.house) }}
                        title={doc.house}
                      />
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
                        onClick={() => void markManual(doc)}
                        disabled={running !== null}
                        title="Оператор закрыл документ вручную"
                      >
                        {manualDone[doc.doc_index] ? 'Снять отметку' : 'Учтено вручную'}
                      </button>
                      <button
                        type="button"
                        className="ap-btn"
                        disabled={running !== null}
                        title="Изменить материалы, МКД, статью и назначение до запуска"
                        onClick={() => {
                          const next = !expanded[doc.doc_index]
                          setExpanded((current) => ({ ...current, [doc.doc_index]: next }))
                          if (next) startEdit(doc)
                        }}
                      >
                        {expanded[doc.doc_index] ? 'Скрыть' : '✎ Изменить'}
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
                    {expanded[doc.doc_index] && (
                      <div className="ap-doc-editor">
                        <div className="ap-editor-fields">
                          <label>
                            МКД (группа)
                            <input
                              list="ap-datalist-groups"
                              value={editGroup}
                              onChange={(event) => setEditGroup(event.target.value)}
                              placeholder="МКД ..."
                            />
                          </label>
                          <label>
                            Статья затрат
                            <input
                              list="ap-datalist-articles"
                              value={editArticle}
                              onChange={(event) => setEditArticle(event.target.value)}
                              placeholder="Статья"
                            />
                          </label>
                          <label>
                            Назначение
                            <input
                              list="ap-datalist-purposes"
                              value={editPurpose}
                              onChange={(event) => setEditPurpose(event.target.value)}
                              placeholder="Назначение"
                            />
                          </label>
                        </div>
                        <div className="ap-items">
                          {editItems.map((item, index) => (
                            <div className="ap-item-row" key={index}>
                              <input
                                className="ap-item-qty"
                                value={item.qty}
                                title="Количество"
                                onChange={(event) => updateItem(index, { qty: event.target.value })}
                              />
                              <MaterialInput
                                value={item.name}
                                onChange={(name) => updateItem(index, { name })}
                                onPick={(name, unit) => updateItem(index, { name, unit })}
                              />
                              <span className="ap-item-unit" title={item.unit}>{item.unit}</span>
                              <button
                                type="button"
                                className="ap-btn ap-item-remove"
                                title="Убрать материал"
                                onClick={() => removeItem(index)}
                              >
                                ✕
                              </button>
                            </div>
                          ))}
                          <button type="button" className="ap-btn" onClick={addItem}>
                            + Материал
                          </button>
                        </div>
                        <div className="ap-doc-edit-actions">
                          <button
                            type="button"
                            className="ap-btn ap-btn-primary"
                            onClick={() => void saveEdit(doc)}
                            disabled={editBusy}
                          >
                            Сохранить
                          </button>
                          <button
                            type="button"
                            className="ap-btn"
                            onClick={() => {
                              setExpanded((current) => ({ ...current, [doc.doc_index]: false }))
                              setEditError('')
                            }}
                          >
                            Отмена
                          </button>
                        </div>
                        {editError && <p className="ap-doc-error">{editError}</p>}
                      </div>
                    )}
                    {outcome && !outcome.success && outcome.error && (
                      <div className="ap-doc-error-block">
                        <p className="ap-doc-error">{outcome.error}</p>
                        {doc.journal && (
                          <button
                            type="button"
                            className="ap-btn ap-btn-mini"
                            disabled={running !== null}
                            onClick={() => void resetAndRetry(doc)}
                            title="Закрыть черновик в 1С без сохранения, затем сбросить журнал и заполнить заново"
                          >
                            ↺ Сбросить журнал и заполнить заново
                          </button>
                        )}
                      </div>
                    )}
                    {outcome?.verify?.checks && outcome.verify.checks.length > 0 && (
                      <details className="ap-checks">
                        <summary>
                          Проверки: {outcome.verify.checks.filter((check) => check.status === 'ok').length} ок
                          {' / '}
                          {outcome.verify.checks.filter((check) => check.status !== 'ok').length} с замечаниями
                        </summary>
                        <table className="ap-checks-table">
                          <thead>
                            <tr>
                              <th>Поле</th>
                              <th>Статус</th>
                              <th>Ждали</th>
                              <th>В 1С</th>
                            </tr>
                          </thead>
                          <tbody>
                            {outcome.verify.checks.map((check, index) => (
                              <tr key={index} className={check.status === 'ok' ? 'ok' : 'warn'}>
                                <td>{check.field ?? 'проверка'}</td>
                                <td>{check.status ?? '?'}</td>
                                <td>{check.expected !== undefined ? String(check.expected) : ''}</td>
                                <td>
                                  {check.actual !== undefined ? String(check.actual) : ''}
                                  {check.status !== 'ok' && rowNameIndex(check) !== null && (
                                      <button
                                        type="button"
                                        className="ap-btn ap-btn-mini"
                                        disabled={kbBusy || running !== null}
                                        onClick={() => void teachCheck(doc, check)}
                                        title="Запомнить сопоставление для следующих отчётов"
                                      >
                                        Запомнить
                                      </button>
                                    )}
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </details>
                    )}
                    {!doc.ready && doc.issues.length > 0 && (
                      <ul className="ap-issues">
                        {doc.issues.slice(0, 4).map((issue, index) => (
                          <li key={index}>
                            {issue.field}: {ISSUE_HINTS[issue.action] ?? issue.action}
                          </li>
                        ))}
                      </ul>
                    )}
                  </div>
                )
              })}
            </div>
          </>
        )}

        {consoleTab === 'docs' && (!queue || queue.documents.length === 0) && (
          <p className="ap-kb-hint">Выбери отчёт (.xls) сверху — очередь документов появится здесь.</p>
        )}

        {consoleTab === 'kb' && (
          <div className="ap-kb">
            <div className="ap-kb-body">
              <div className="ap-kb-tabs">
                {(['houses', 'catalog', 'articles', 'materials'] as const).map((tab) => (
                  <button
                    key={tab}
                    type="button"
                    className={`ap-kb-tab ${kbTab === tab ? 'active' : ''}`}
                    onClick={() => setKbTab(tab)}
                  >
                    {tab === 'houses' ? 'Дома и группы' : tab === 'catalog' ? 'Справочник' : tab === 'articles' ? 'Статьи' : 'Материалы'}
                  </button>
                ))}
              </div>
              {kbNotice && <p className="ap-kb-hint">{kbNotice}</p>}
              {kbTab === 'houses' && (
                <>
                  <p className="ap-kb-hint">
                    Группа номенклатуры для дома. Сохраняется в базе и применяется при следующем разборе отчёта.
                  </p>
                  <datalist id="ap-house-groups">
                    {kbHousesData?.groups.map((group) => <option key={group} value={group} />)}
                  </datalist>
                  {queue?.documents.map((doc) => (
                    <div className="ap-kb-row" key={doc.doc_key}>
                      <span className="ap-kb-house" title={doc.warehouse}>{doc.house}</span>
                      <input
                        className="ap-kb-input"
                        list="ap-house-groups"
                        value={groupDraft[doc.doc_key] ?? doc.group}
                        onChange={(event) => setGroupDraft((current) => ({ ...current, [doc.doc_key]: event.target.value }))}
                      />
                      <button
                        type="button"
                        className="ap-btn ap-btn-mini"
                        disabled={kbBusy || running !== null}
                        onClick={() => void saveHouseGroup(doc, groupDraft[doc.doc_key] ?? doc.group)}
                      >
                        Сохранить
                      </button>
                    </div>
                  ))}
                  {(!queue || queue.documents.length === 0) && <p className="ap-kb-hint">Открой отчёт — дома появятся здесь.</p>}
                  <textarea
                    className="ap-kb-textarea"
                    placeholder="Новые названия групп, по одному в строке"
                    value={houseImportText}
                    onChange={(event) => setHouseImportText(event.target.value)}
                  />
                  <button type="button" className="ap-btn ap-btn-mini" disabled={kbBusy} onClick={() => void importHouseGroups()}>
                    Добавить названия
                  </button>
                  {kbHousesData && kbHousesData.rules.length > 0 && (
                    <details className="ap-kb-rules">
                      <summary>Сохранённые правила ({kbHousesData.rules.length})</summary>
                      <ul>
                        {kbHousesData.rules.map((rule) => (
                          <li key={`${rule.warehouse}|${rule.house_name}`}>
                            {rule.house_name} → {rule.group_1c}
                          </li>
                        ))}
                      </ul>
                    </details>
                  )}
                </>
              )}
              {kbTab === 'catalog' && (
                <>
                  <div className="ap-kb-row">
                    <input
                      className="ap-kb-input"
                      placeholder="Поиск по названию"
                      value={kbCatalogQuery}
                      onChange={(event) => setKbCatalogQuery(event.target.value)}
                      onKeyDown={(event) => {
                        if (event.key === 'Enter') loadKbCatalog(kbCatalogQuery)
                      }}
                    />
                    <button type="button" className="ap-btn ap-btn-mini" onClick={() => loadKbCatalog(kbCatalogQuery)}>
                      Найти
                    </button>
                    <span className="ap-kb-hint">{kbCatalogData ? `всего ${kbCatalogData.count}` : ''}</span>
                  </div>
                  {kbCatalogData && kbCatalogData.rows.length > 0 && (
                    <table className="ap-kb-table">
                      <thead>
                        <tr><th>Наименование</th><th>Код</th><th>Ед.</th><th>Счёт</th></tr>
                      </thead>
                      <tbody>
                        {kbCatalogData.rows.map((row, index) => (
                          <tr key={`${row.name}-${index}`}>
                            <td>{row.name}</td>
                            <td>{row.code}</td>
                            <td>{row.unit}</td>
                            <td>{row.account}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  )}
                  <div className="ap-kb-file-row">
                    <button
                      type="button"
                      className="ap-btn ap-btn-mini"
                      disabled={kbBusy}
                      onClick={() => void importCatalogFile()}
                      title="Текстовый список или Excel с колонками Код / Наименование / Единица / Счет"
                    >
                      📂 Загрузить файл базы
                    </button>
                    <span className="ap-kb-hint">.txt / .csv список или Excel с колонками код-наименование</span>
                  </div>
                  <textarea
                    className="ap-kb-textarea"
                    placeholder="Добавить номенклатуру в справочник, по одной в строке"
                    value={catalogImportText}
                    onChange={(event) => setCatalogImportText(event.target.value)}
                  />
                  <button type="button" className="ap-btn ap-btn-mini" disabled={kbBusy} onClick={() => void importCatalog()}>
                    Импортировать
                  </button>
                </>
              )}
              {kbTab === 'articles' && (
                <>
                  <p className="ap-kb-hint">Разделы отчёта → статьи затрат 1С.</p>
                  {kbArticlesData?.mappings.map((mapping) => (
                    <div className="ap-kb-row" key={mapping.raw_section}>
                      <span className="ap-kb-house">{mapping.raw_section}</span>
                      <span className="ap-kb-hint">
                        → {mapping.article_1c}{mapping.purpose_1c ? ` · ${mapping.purpose_1c}` : ''}
                      </span>
                    </div>
                  ))}
                  {!kbArticlesData?.mappings.length && <p className="ap-kb-hint">Нет данных.</p>}
                </>
              )}
              {kbTab === 'materials' && (
                <>
                  <p className="ap-kb-hint">
                    Запомненные сопоставления материалов. Применяются при следующем разборе отчёта.
                  </p>
                  {kbMaterialRules.map((rule) => (
                    <div className="ap-kb-row" key={`${rule.raw_name}|${rule.warehouse}`}>
                      <span className="ap-kb-house">{rule.raw_name} → {rule.nomenclature_1c}</span>
                      <span className="ap-kb-hint">{rule.warehouse} · {rule.unit} · {rule.account_1c}</span>
                      <button type="button" className="ap-btn ap-btn-mini" disabled={kbBusy} onClick={() => void forgetRule(rule)}>
                        Забыть
                      </button>
                    </div>
                  ))}
                  {kbMaterialRules.length === 0 && (
                    <p className="ap-kb-hint">Пока пусто. После прогона нажми «Запомнить» у строки с расхождением.</p>
                  )}
                </>
              )}
            </div>
          </div>
        )}

        {consoleTab === 'history' && (
          <div className="ap-history">
            {jobs.length === 0 ? (
              <p className="ap-kb-hint">Запусков пока не было — заполни документ, история появится здесь.</p>
            ) : (
              <div className="ap-history-body">
                {jobs.slice(0, 12).map((job) => (
                  <div key={job.id} className="ap-history-row">
                    <span
                      className={`ap-chip ${
                        job.status === 'success' ? 'ok' : job.status === 'failed' ? 'fail' : 'warn'
                      }`}
                    >
                      {job.status === 'success'
                        ? 'успех'
                        : job.status === 'failed'
                          ? 'ошибка'
                          : job.status === 'cancelled'
                            ? 'остановлен'
                            : 'прерван'}
                    </span>
                    <span className="ap-history-name" title={job.error || job.filename}>
                      {job.filename || job.doc_key}
                    </span>
                    <span className="ap-history-meta">
                      {job.house} · {job.rows} стр. · {Math.round(job.elapsed_ms / 1000)} с ·{' '}
                      {job.started_at.slice(0, 16).replace('T', ' ')}
                    </span>
                    <button type="button" className="ap-btn-mini" onClick={() => void showJobProgress(job)}>
                      Прогресс
                    </button>
                    {job.error && <span className="ap-history-error">{job.error}</span>}
                  </div>
                ))}
                <p className="ap-kb-hint">
                  Продолжить прерванный прогон: открой тот же отчёт из «Сохранённых» и нажми
                  «Заполнить» — движок продолжит с журнала.
                </p>
                {jobProgress && (
                  <p className="ap-kb-hint">
                    Журнал #{jobProgress.id}: подтверждено количеств {jobProgress.confirmed},
                    добавлено строк {jobProgress.added}.
                  </p>
                )}
              </div>
            )}
          </div>
        )}
    </Shell>
  )
}
