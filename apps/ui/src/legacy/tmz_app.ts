/**
 * Port of the original UI app.js (verbatim logic, lightly typed).
 * State management, reactive API communications, HUD rendering, modals, toasts.
 */

import { notifyIfNewerRelease } from '../updater/updater'

export function tmzEscapeHtml(value: unknown) {
  return String(value ?? '').replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&#39;')
}

interface OrgConfig {
  name: string
  label: string
  short_name: string
  badge_zone: string
  responsible: string
  file_prefix: string
  warehouses: string[]
  dir_path: string
}

interface AppConfig {
  version?: string
  months: string[]
  years: string[]
  organizations: Record<string, OrgConfig>
}

interface PreviewRow {
  num: number
  name: string
  qty: string
}

interface ValidationData {
  success: boolean
  names_count: number
  qtys_count: number
  total_qty_sum: number
  est_pages: number
  is_synced: boolean
  diff: number
  preview_rows: PreviewRow[]
  validation_errors?: string[]
}

interface GenerateData {
  success: boolean
  filename: string
  filepath: string
  target_dir?: string
  rows_count: number
  sheet1_name: string
  sheet2_name: string
}

interface HistoryItem {
  filepath: string
  filename: string
  org_name: string
  mtime: number
  size_bytes: number
}

interface AppearanceState {
  accent: string
  background: string
  surface: string
  text: string
  textSize: number
  uiSize: number
}

type FontRule =
  | { selector: string; size: number; important: string }
  | { condition: string; kind: string; children: FontRule[] }

export class TMZApp {
  config: AppConfig | null = null
  currentTheme: string
  currentOrgKey: string
  currentMonth = 'Август'
  currentYear = '2026'

  valDebounceTimer: ReturnType<typeof setTimeout> | null = null
  lastValData: ValidationData | null = null
  validationRequestId = 0
  generating = false
  lastGeneratedPath: string | null = null
  lastGeneratedDir: string | null = null

  // Brand & Hero
  brandTitle: HTMLElement | null = null
  brandSub: HTMLElement | null = null
  heroHeadline: HTMLElement | null = null
  heroZoneBadge: HTMLElement | null = null
  heroRespBadge: HTMLElement | null = null

  // Controls
  orgPillGorod: HTMLElement | null = null
  orgPillDom: HTMLElement | null = null
  selectMonth: HTMLSelectElement | null = null
  selectYear: HTMLSelectElement | null = null
  filenamePreview: HTMLElement | null = null
  btnOpenFolder: HTMLElement | null = null

  // HUD Cards
  hudPos: HTMLElement | null = null
  hudQty: HTMLElement | null = null
  hudSync: HTMLElement | null = null
  hudSyncSub: HTMLElement | null = null
  hudPaper: HTMLElement | null = null

  // Clean Checkboxes
  chkAccounts: HTMLInputElement | null = null
  chkUnits: HTMLInputElement | null = null
  chkTotals: HTMLInputElement | null = null
  valMessage: HTMLElement | null = null

  // Action Buttons
  btnGenerate: HTMLElement | null = null
  btnDemo: HTMLElement | null = null
  btnSound: HTMLElement | null = null
  btnHistory: HTMLElement | null = null

  // Floating Theme Switch
  themeTrack: HTMLElement | null = null
  labelCobalt: HTMLElement | null = null
  labelGold: HTMLElement | null = null

  // Modals & Drawer
  modalSuccess: HTMLElement | null = null
  modalFname: HTMLElement | null = null
  modalPath: HTMLElement | null = null
  modalRows: HTMLElement | null = null
  modalSheets: HTMLElement | null = null
  btnModalExcel: HTMLElement | null = null
  btnModalFolder: HTMLElement | null = null
  btnModalClose: HTMLElement | null = null

  historyDrawer: HTMLElement | null = null
  historyList: HTMLElement | null = null
  btnDrawerClose: HTMLElement | null = null

  // Window Controls
  btnWinMin: HTMLElement | null = null
  btnWinMax: HTMLElement | null = null
  btnWinClose: HTMLElement | null = null

  // Tabs (assigned in domElements(), invoked from the constructor)
  tabButtons!: NodeListOf<HTMLButtonElement>
  tabContents!: NodeListOf<HTMLElement>

  constructor() {
    this.currentTheme = localStorage.getItem('tmz_theme') || 'cobalt'
    this.currentOrgKey = localStorage.getItem('tmz_org') || 'gorod'

    this.domElements()
    this.bindEvents()
    this.initDesktopBridge()
    void this.init()
  }

  domElements() {
    this.brandTitle = document.getElementById('brand-title')
    this.brandSub = document.getElementById('brand-sub')
    this.heroHeadline = document.getElementById('hero-headline')
    this.heroZoneBadge = document.getElementById('hero-zone-badge')
    this.heroRespBadge = document.getElementById('hero-resp-badge')

    this.orgPillGorod = document.getElementById('org-pill-gorod')
    this.orgPillDom = document.getElementById('org-pill-dom')
    this.selectMonth = document.getElementById('select-month') as HTMLSelectElement | null
    this.selectYear = document.getElementById('select-year') as HTMLSelectElement | null
    this.filenamePreview = document.getElementById('filename-preview')
    this.btnOpenFolder = document.getElementById('btn-open-folder')

    this.hudPos = document.getElementById('hud-pos-val')
    this.hudQty = document.getElementById('hud-qty-val')
    this.hudSync = document.getElementById('hud-sync-val')
    this.hudSyncSub = document.getElementById('hud-sync-sub')
    this.hudPaper = document.getElementById('hud-paper-val')

    this.chkAccounts = document.getElementById('chk-clean-accounts') as HTMLInputElement | null
    this.chkUnits = document.getElementById('chk-clean-units') as HTMLInputElement | null
    this.chkTotals = document.getElementById('chk-clean-totals') as HTMLInputElement | null
    this.valMessage = document.getElementById('val-status-message')

    this.btnGenerate = document.getElementById('btn-generate')
    this.btnDemo = document.getElementById('btn-demo')
    this.btnSound = document.getElementById('btn-sound-toggle')
    this.btnHistory = document.getElementById('btn-history')

    this.themeTrack = document.getElementById('theme-toggle-track')
    this.labelCobalt = document.getElementById('theme-label-cobalt')
    this.labelGold = document.getElementById('theme-label-gold')

    this.modalSuccess = document.getElementById('modal-success')
    this.modalFname = document.getElementById('modal-fname')
    this.modalPath = document.getElementById('modal-path')
    this.modalRows = document.getElementById('modal-rows')
    this.modalSheets = document.getElementById('modal-sheets')
    this.btnModalExcel = document.getElementById('btn-modal-excel')
    this.btnModalFolder = document.getElementById('btn-modal-folder')
    this.btnModalClose = document.getElementById('btn-modal-close')

    this.historyDrawer = document.getElementById('history-drawer')
    this.historyList = document.getElementById('history-list')
    this.btnDrawerClose = document.getElementById('btn-drawer-close')

    this.btnWinMin = document.getElementById('btn-win-min')
    this.btnWinMax = document.getElementById('btn-win-max')
    this.btnWinClose = document.getElementById('btn-win-close')

    this.tabButtons = document.querySelectorAll<HTMLButtonElement>('.tab-btn')
    this.tabContents = document.querySelectorAll<HTMLElement>('.tab-content')
  }

  async sendWindowAction(action: string) {
    window.soundEngine?.playClick()
    try {
      const resp = await fetch('/api/window-action', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ action }),
      })
      const result = await resp.json() as { success?: boolean; error?: string }
      if (!resp.ok || !result.success) throw new Error(result.error || 'Команда окна недоступна')
    } catch (err) {
      console.warn('Window action dispatch failed', err)
      window.showToast?.((err as Error).message || 'Не удалось выполнить команду окна', 'error')
    }
  }

  initDesktopBridge() {
    window.addEventListener('tmz-window-state', event => {
      const detail = (event as CustomEvent<{ maximized: boolean }>).detail
      if (this.btnWinMax) {
        this.btnWinMax.textContent = detail.maximized ? '❐' : '□'
        this.btnWinMax.title = detail.maximized ? 'Восстановить размер окна' : 'Развернуть окно'
      }
    })
    if (!window.qt?.webChannelTransport) return
    type QWebChannelCtor = new (transport: unknown, callback: (channel: { objects: { desktop: { startDrag(): void; publishState(): void } } }) => void) => unknown
    const QWebChannel = (globalThis as { QWebChannel?: QWebChannelCtor }).QWebChannel
    if (!QWebChannel) return
    const script = document.createElement('script')
    script.src = 'qrc:///qtwebchannel/qwebchannel.js'
    script.onload = () => new QWebChannel(window.qt?.webChannelTransport, channel => {
      const bridge = channel.objects.desktop
      let start: { x: number; y: number } | null = null
      document.addEventListener('mousedown', event => {
        start = event.button === 0 && (event.target as HTMLElement).closest('.brand-titles') &&
          !(event.target as HTMLElement).closest('button,a,input,select,textarea,[contenteditable]') ? { x: event.clientX, y: event.clientY } : null
      })
      document.addEventListener('mousemove', event => {
        if (start && (event.buttons & 1) && Math.hypot(event.clientX - start.x, event.clientY - start.y) >= 6) {
          start = null
          bridge.startDrag()
        }
      })
      document.addEventListener('mouseup', () => { start = null })
      window.addEventListener('blur', () => { start = null })
      document.querySelector('.brand-titles')?.addEventListener('dblclick', () => this.sendWindowAction('maximize'))
      bridge.publishState()
    })
    document.head.appendChild(script)
  }

  async init() {
    this.initAppearance()
    this.updateSoundButtonUI()

    try {
      const res = await fetch('/api/config')
      this.config = await res.json() as AppConfig
      this.setupControls()
      this.switchOrganization(this.currentOrgKey)
      // GitHub-only auto-update: silent unless a newer release exists.
      void notifyIfNewerRelease(String(this.config.version ?? ''))
    } catch (e) {
      console.warn('API offline or local fallback mode', e)
    }

    // Demo data is loaded only by the explicit Demo button.
  }

  setupControls() {
    if (!this.config) return

    this.selectMonth!.innerHTML = ''
    this.config.months.forEach(m => {
      const opt = document.createElement('option')
      opt.value = m
      opt.textContent = m
      if (m === this.currentMonth) opt.selected = true
      this.selectMonth!.appendChild(opt)
    })

    this.selectYear!.innerHTML = ''
    this.config.years.forEach(y => {
      const opt = document.createElement('option')
      opt.value = y
      opt.textContent = y
      if (y === this.currentYear) opt.selected = true
      this.selectYear!.appendChild(opt)
    })

    this.updateFilenamePreview()
  }

  bindEvents() {
    if (this.themeTrack) {
      this.themeTrack.addEventListener('click', () => {
        const next = this.currentTheme === 'cobalt' ? 'gold' : 'cobalt'
        this.applyTheme(next, true)
      })
    }
    this.labelCobalt?.addEventListener('click', () => this.applyTheme('cobalt', true))
    this.labelGold?.addEventListener('click', () => this.applyTheme('gold', true))

    this.orgPillGorod?.addEventListener('click', () => this.switchOrganization('gorod'))
    this.orgPillDom?.addEventListener('click', () => this.switchOrganization('dom'))

    this.selectMonth?.addEventListener('change', (e) => {
      this.currentMonth = (e.target as HTMLSelectElement).value
      this.updateFilenamePreview()
    })
    this.selectYear?.addEventListener('change', (e) => {
      this.currentYear = (e.target as HTMLSelectElement).value
      this.updateFilenamePreview()
    })

    this.btnOpenFolder?.addEventListener('click', () => this.openFolder())

    for (const chk of [this.chkAccounts, this.chkUnits, this.chkTotals]) {
      chk?.addEventListener('change', () => this.runValidation())
    }

    this.btnDemo?.addEventListener('click', () => this.loadDemoData(false))

    this.btnSound?.addEventListener('click', () => {
      const muted = window.soundEngine!.toggleMute()
      this.updateSoundButtonUI()
      window.showToast?.(muted ? 'Звук отключен' : 'Звуковые эффекты включены', 'info')
    })

    this.btnHistory?.addEventListener('click', () => this.openHistoryDrawer())
    this.btnDrawerClose?.addEventListener('click', () => this.closeHistoryDrawer())

    this.btnGenerate?.addEventListener('click', () => this.triggerGeneration())

    const btnBackTerminal = document.getElementById('btn-back-to-terminal')
    btnBackTerminal?.addEventListener('click', () => {
      void this.sendWindowAction('back_to_terminal')
    })

    this.btnWinMin?.addEventListener('click', (e) => {
      e.stopPropagation()
      void this.sendWindowAction('minimize')
    })
    this.btnWinMax?.addEventListener('click', (e) => {
      e.stopPropagation()
      void this.sendWindowAction('maximize')
    })
    this.btnWinClose?.addEventListener('click', (e) => {
      e.stopPropagation()
      void this.sendWindowAction('close')
    })

    this.btnModalClose?.addEventListener('click', () => this.closeModal())
    this.btnModalExcel?.addEventListener('click', () => {
      if (this.lastGeneratedPath) this.openFile(this.lastGeneratedPath)
    })
    this.btnModalFolder?.addEventListener('click', () => {
      if (this.lastGeneratedDir) this.openFolder(this.lastGeneratedDir)
    })

    for (const btn of this.tabButtons) {
      btn.addEventListener('click', () => {
        const target = btn.dataset.tab
        if (target) this.switchTab(target)
        window.soundEngine?.playClick()
      })
    }

    window.addEventListener('tmz-editors-updated', () => {
      clearTimeout(this.valDebounceTimer!)
      this.valDebounceTimer = setTimeout(() => this.runValidation(), 180)
    })

    window.addEventListener('tmz-row-edited', (e) => {
      this.handleRowEdited((e as CustomEvent<{ index: number; field: 'name' | 'qty'; value: string }>).detail)
    })

    window.addEventListener('keydown', (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
        if (document.querySelector('.modal-overlay.active, .history-drawer.active') ||
            !document.querySelector('#tab-editor.active, #tab-preview.active') || window.autopilot?.isSessionActive?.()) return
        e.preventDefault()
        void this.triggerGeneration()
      } else if (e.key === 'Escape') {
        this.closeModal()
        this.closeHistoryDrawer()
      }
    })
  }

  applyTheme(_theme: string, _persist: boolean) {
    // Theme toggle track was replaced by the appearance panel; kept for parity
    // of event wiring. The appearance engine below owns actual theming.
  }

  initAppearance() {
    const defaults: AppearanceState = { accent: '#3b82f6', background: '#0b0f17', surface: '#111827', text: '#f8fafc', textSize: 100, uiSize: 100 }
    let saved: Partial<AppearanceState> | null = null
    try { saved = JSON.parse(localStorage.getItem('tmz_appearance') || 'null') as Partial<AppearanceState> | null } catch (_) { /* corrupted localStorage */ }
    if (!saved && localStorage.getItem('tmz_theme') === 'gold') saved = { accent: '#f59e0b' }
    let state: AppearanceState = { ...defaults, ...(saved && typeof saved === 'object' ? saved : {}) }
    let revision = 0
    let saveTimer: ReturnType<typeof setTimeout> | null = null
    let saveChain: Promise<void> = Promise.resolve()
    const ids: Record<keyof AppearanceState, string> = { accent: 'appearance-accent', background: 'appearance-background', surface: 'appearance-surface', text: 'appearance-text', textSize: 'appearance-text-size', uiSize: 'appearance-ui-size' }
    const status = document.getElementById('appearance-save-status')
    const style = document.createElement('style')
    style.id = 'appearance-text-rules'
    document.head.appendChild(style)
    // The application uses pixel sizes in existing component styles. Preserve each
    // component's hierarchy while scaling its declared text size.
    const collectFontRules = (rules: CSSRuleList): FontRule[] => [...rules].map(rule => {
      if (rule instanceof CSSStyleRule && rule.style && /^(?:\d+(?:\.\d+)?)px$/.test(rule.style.fontSize)) {
        return { selector: rule.selectorText, size: parseFloat(rule.style.fontSize), important: rule.style.getPropertyPriority('font-size') }
      }
      if ('cssRules' in rule && 'conditionText' in rule) {
        const cond = rule as CSSMediaRule | CSSSupportsRule
        return { condition: cond.conditionText, kind: rule.constructor.name, children: collectFontRules(cond.cssRules) }
      }
      return null
    }).filter((r): r is FontRule => r !== null)
    const fontRules: FontRule[] = []
    for (const sheet of document.styleSheets) {
      if (sheet.ownerNode === style) continue
      try { fontRules.push(...collectFontRules(sheet.cssRules)) } catch (_) { /* cross-origin sheets are skipped */ }
    }
    const fontCss = (rules: FontRule[], scale: number): string => rules.map(r => 'selector' in r
      ? `${r.selector}{font-size:${(r.size * scale).toFixed(2)}px${r.important ? ' !important' : ''}}`
      : r.kind === 'CSSMediaRule' ? `@media ${r.condition}{${fontCss(r.children, scale)}}`
      : r.kind === 'CSSSupportsRule' ? `@supports ${r.condition}{${fontCss(r.children, scale)}}` : '').join('\n')
    const rgb = (value: string) => value.match(/[0-9a-f]{2}/gi)!.map(x => parseInt(x, 16))
    const hex = (values: number[]) => '#' + values.map(x => Math.round(Math.max(0, Math.min(255, x))).toString(16).padStart(2, '0')).join('')
    const luminance = (color: string) => rgb(color).map(v => { v /= 255; return v <= .04045 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4 }).reduce((sum, v, i) => sum + v * [.2126, .7152, .0722][i], 0)
    // Existing components and status badges use a dark palette. Keep custom hues,
    // while making background and text lightness compatible with that palette.
    const normalize = () => {
      for (const k of ['accent', 'background', 'surface', 'text'] as const) if (typeof state[k] !== 'string' || !/^#[0-9a-f]{6}$/i.test(state[k])) state[k] = defaults[k]
      for (const k of ['background', 'surface'] as const) { const c = rgb(state[k]); const max = Math.max(...c); if (max > 65) state[k] = hex(c.map(x => x * 65 / max)) }
      { const c = rgb(state.text); const min = Math.min(...c); if (min < 190) state.text = hex(c.map(x => 190 + (x / 255) * 65)) }
      { const target = Math.max(luminance(state.background), luminance(state.surface), luminance('#202638')); let c = rgb(state.accent); for (let i = 0; i < 30 && (luminance(hex(c)) + .05) / (target + .05) < 4.5; i++) c = c.map(x => x + (255 - x) * .12); state.accent = hex(c) }
      state.textSize = Math.max(90, Math.min(140, Number(state.textSize) || 100))
      state.uiSize = Math.max(85, Math.min(125, Number(state.uiSize) || 100))
    }
    const apply = () => {
      normalize()
      const root = document.documentElement
      root.dataset.theme = 'cobalt'
      const color = rgb(state.accent)
      const gold = color[0] > color[2] * 1.4
      root.dataset.accent = gold ? 'gold' : 'cobalt'
      document.getElementById('district-accent-cobalt')?.setAttribute('aria-pressed', String(!gold))
      document.getElementById('district-accent-gold')?.setAttribute('aria-pressed', String(gold))
      root.style.setProperty('--accent', state.accent)
      root.style.setProperty('--border-focus', state.accent)
      root.style.setProperty('--bg', state.background)
      root.style.setProperty('--bg-secondary', state.background)
      root.style.setProperty('--card-bg', state.surface)
      root.style.setProperty('--card-bg-solid', state.surface)
      root.style.setProperty('--text-main', state.text)
      const blend = (left: string, right: string, f: number) => hex(rgb(left).map((v, i) => v * (1 - f) + rgb(right)[i] * f))
      root.style.setProperty('--district-panel', blend(state.surface, '#25314a', .5))
      root.style.setProperty('--district-card', blend(state.surface, '#30405a', .5))
      root.style.setProperty('--district-board', blend(state.surface, '#4c5268', .6))
      root.style.setProperty('--district-highlight', blend(state.accent, '#ffffff', .48))
      const lum = luminance(state.accent)
      root.style.setProperty('--accent-text', lum > .179 ? '#10131a' : '#ffffff')
      root.style.setProperty('--district-height', Math.round(390 * state.textSize / 100) + 'px')
      root.style.setProperty('--district-cell-height', Math.round(110 * state.textSize / 100) + 'px')
      root.style.setProperty('--district-compact-height', Math.round(180 * state.textSize / 100) + 'px')
      root.style.setProperty('--district-compact-cell-height', Math.round(38 * state.textSize / 100) + 'px')
      root.style.setProperty('--district-detail-height', Math.round(300 * state.textSize / 100) + 'px')
      document.body.style.zoom = String(state.uiSize / 100)
      style.textContent = state.textSize === 100 ? '' : fontCss(fontRules, state.textSize / 100)
      for (const [key, id] of Object.entries(ids)) (document.getElementById(id) as HTMLInputElement).value = String(state[key as keyof AppearanceState])
      document.getElementById('appearance-text-output')!.textContent = state.textSize + '%'
      document.getElementById('appearance-ui-output')!.textContent = state.uiSize + '%'
      try { localStorage.setItem('tmz_appearance', JSON.stringify(state)) } catch (_) { /* storage unavailable */ }
    }
    const persist = () => {
      const data = JSON.stringify(state)
      clearTimeout(saveTimer!)
      if (status) status.textContent = 'Сохранение…'
      saveTimer = setTimeout(() => {
        const save = async () => {
          const response = await fetch('/api/appearance', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: data })
          if (!response.ok) throw new Error('Сохранение недоступно')
        }
        saveChain = saveChain.catch(() => {}).then(save)
        saveChain.then(() => { if (data === JSON.stringify(state) && status) status.textContent = 'Сохранено' }, () => { if (status) status.textContent = 'Не удалось сохранить настройки' })
      }, 250)
    }
    for (const [key, id] of Object.entries(ids)) document.getElementById(id)!.addEventListener('input', e => {
      state[key as keyof AppearanceState] = (e.target as HTMLInputElement).value as never
      revision++
      apply()
      persist()
    })
    for (const mode of ['cobalt', 'gold'] as const) document.getElementById('district-accent-' + mode)?.addEventListener('click', () => {
      state.accent = mode === 'gold' ? '#f59e0b' : '#3b82f6'
      revision++
      apply()
      persist()
    })
    document.getElementById('appearance-reset')!.addEventListener('click', () => {
      state = { ...defaults }
      revision++
      apply()
      persist()
    })
    apply()
    void fetch('/api/appearance').then(response => {
      if (!response.ok) throw new Error('Чтение недоступно')
      return response.json() as Promise<{ appearance?: Partial<AppearanceState> }>
    }).then(data => {
      if (revision) return
      if (data.appearance) { state = { ...defaults, ...data.appearance }; apply(); if (status) status.textContent = 'Сохранено' } else persist()
    }).catch(() => { if (status) status.textContent = 'Настройки доступны только в этом окне' })
  }

  switchOrganization(orgKey: string) {
    this.currentOrgKey = orgKey
    localStorage.setItem('tmz_org', orgKey)

    this.orgPillGorod?.classList.toggle('active', orgKey === 'gorod')
    this.orgPillDom?.classList.toggle('active', orgKey === 'dom')
    const gorod = this.config?.organizations.gorod
    const dom = this.config?.organizations.dom
    if (this.orgPillGorod && gorod) this.orgPillGorod.textContent = gorod.label
    if (this.orgPillDom && dom) this.orgPillDom.textContent = dom.label

    const org = this.config ? this.config.organizations[orgKey] : null
    if (org) {
      if (this.brandTitle) this.brandTitle.innerHTML = `TMZ STUDIO <span style="font-weight:600; font-size:13px; color:#38BDF8;">(${tmzEscapeHtml(org.short_name)})</span> <span class="version-badge">v${tmzEscapeHtml(this.config?.version ?? '')}</span>`
      if (this.heroHeadline) this.heroHeadline.textContent = `${org.name} — СПИСАНИЕ ТМЗ`
      if (this.heroZoneBadge) this.heroZoneBadge.innerHTML = `<svg class="hero-marker-triangle" viewBox="0 0 6 6"><polygon points="0,0 6,0 3,6"/></svg> ${tmzEscapeHtml(org.badge_zone)}`
      if (this.heroRespBadge) this.heroRespBadge.innerHTML = `<svg class="hero-marker-triangle" viewBox="0 0 6 6"><polygon points="0,0 6,0 3,6"/></svg> ${tmzEscapeHtml('ОТВЕТСТВЕННЫЕ: ' + org.responsible)}`

      this.updateFilenamePreview()

      if (window.spreadsheetMatrix) {
        window.spreadsheetMatrix.setWarehouses(org.warehouses)
      }
    }

    void this.runValidation()
  }

  updateFilenamePreview() {
    if (!this.config) return
    const org = this.config.organizations[this.currentOrgKey]
    if (org && this.filenamePreview) {
      const fname = `${org.file_prefix} ${this.currentMonth} ${this.currentYear}.xlsx`
      this.filenamePreview.textContent = fname
    }
  }

  updateSoundButtonUI() {
    if (!this.btnSound) return
    const isMuted = window.soundEngine!.isMuted
    this.btnSound.innerHTML = isMuted ? '🔇 Звук: ВЫКЛ' : '🔊 Звук: ВКЛ'
  }

  switchTab(tabId: string) {
    this.tabButtons.forEach(btn => btn.classList.toggle('active', btn.dataset.tab === tabId))
    this.tabContents.forEach(c => c.classList.toggle('active', c.id === `tab-${tabId}`))
  }

  async runValidation(): Promise<ValidationData | null> {
    const requestId = this.validationRequestId = this.validationRequestId + 1
    const rawNames = (document.getElementById('names-textarea') as HTMLTextAreaElement).value
    const rawQtys = (document.getElementById('qtys-textarea') as HTMLTextAreaElement).value

    const payload = {
      raw_names: rawNames,
      raw_qtys: rawQtys,
      clean_accounts: this.chkAccounts!.checked,
      clean_units: this.chkUnits!.checked,
      clean_totals: this.chkTotals!.checked,
    }

    try {
      const res = await fetch('/api/validate', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload),
      })
      const data = await res.json() as ValidationData
      if (requestId !== this.validationRequestId) return null
      if (data.success) {
        this.renderValidationHUD(data)
        this.lastValData = data
        if (window.spreadsheetMatrix) {
          window.spreadsheetMatrix.setRows(data.preview_rows)
        }
        return data
      }
      return null
    } catch (e) {
      console.error('Validation failed', e)
      return null
    }
  }

  renderValidationHUD(data: ValidationData) {
    this.animateNumber(this.hudPos, data.names_count)
    this.animateNumber(this.hudQty, data.total_qty_sum, true)

    const estDouble = Math.ceil(data.est_pages / 2)
    if (this.hudPaper) this.hudPaper.textContent = `~${data.est_pages} стр. (двуст.: ${estDouble} л.)`

    if (data.names_count === 0 && data.qtys_count === 0) {
      if (this.hudSync) { this.hudSync.textContent = 'ОЖИДАНИЕ'; this.hudSync.style.color = 'var(--text-dim)' }
      if (this.hudSyncSub) this.hudSyncSub.textContent = 'вставьте данные из 1С'
      if (this.valMessage) { this.valMessage.className = 'val-status-message'; this.valMessage.textContent = 'Готов к обработке данных. Вставьте номенклатуру и остатки.' }
    } else if (data.is_synced) {
      if (this.hudSync) { this.hudSync.textContent = '✓ СОВПАДАЕТ'; this.hudSync.style.color = 'var(--success)' }
      if (this.hudSyncSub) this.hudSyncSub.textContent = '100% синхронизация'
      if (this.valMessage) { this.valMessage.className = 'val-status-message success'; this.valMessage.textContent = `✓ Строки идеально синхронизированы (${data.names_count} позиций). Все проверки пройдены!` }
    } else {
      if (this.hudSync) { this.hudSync.textContent = `⚠️ РАСХОЖДЕНИЕ (${data.diff})`; this.hudSync.style.color = 'var(--danger)' }
      if (this.hudSyncSub) this.hudSyncSub.textContent = 'проверьте пропуски'
      if (this.valMessage) {
        this.valMessage.className = 'val-status-message danger'
        this.valMessage.textContent = (data.validation_errors || []).slice(0, 3).join(' · ') || `Проверьте номенклатуру и количество. Разница: ${data.diff} строк.`
      }
      if (data.diff === 0 && this.hudSync) this.hudSync.textContent = '⚠️ ОШИБКА ДАННЫХ'
      window.soundEngine?.playWarning()
    }
  }

  animateNumber(el: HTMLElement | null, target: number, isFloat = false) {
    if (!el) return
    el.textContent = isFloat
      ? target.toLocaleString('ru-RU', { minimumFractionDigits: 1, maximumFractionDigits: 2 })
      : Math.round(target).toLocaleString('ru-RU')
  }

  async loadDemoData(isInitial = false) {
    try {
      const res = await fetch('/api/demo')
      const data = await res.json() as { names: string; qtys: string; month?: string; count: number }

      ;(document.getElementById('names-textarea') as HTMLTextAreaElement).value = data.names
      ;(document.getElementById('qtys-textarea') as HTMLTextAreaElement).value = data.qtys
      this.currentMonth = data.month || 'Август'
      if (this.selectMonth) this.selectMonth.value = this.currentMonth
      this.updateFilenamePreview()

      window.syncedEditors?.updateGutters()

      void this.runValidation()

      if (!isInitial) {
        window.soundEngine?.playSuccess()
        window.showToast?.(`⚡ Демо-данные за Август загружены (${data.count} позиций)`, 'success')
      }
    } catch (e) {
      console.error('Demo loading failed', e)
    }
  }

  async triggerGeneration() {
    if (this.generating) return
    this.generating = true
    if (this.btnGenerate) (this.btnGenerate as HTMLButtonElement).disabled = true
    try {
      if ((document.activeElement as HTMLElement | null)?.isContentEditable) (document.activeElement as HTMLElement).blur()
      clearTimeout(this.valDebounceTimer!)
      const validated = await this.runValidation()
      if (!validated || !validated.is_synced) {
        window.showToast?.((validated?.validation_errors || []).slice(0, 3).join(' · ') || 'Проверьте данные перед формированием ведомости.', 'warning')
        return
      }
      const payload = {
        org_key: this.currentOrgKey,
        month: this.currentMonth,
        year: this.currentYear,
        names: validated.preview_rows.map(row => row.name),
        qtys: validated.preview_rows.map(row => row.qty),
      }
      const response = await fetch('/api/generate', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(payload) })
      const data = await response.json() as GenerateData
      if (!response.ok || !data.success) throw new Error((data as { error?: string }).error || 'Не удалось сформировать ведомость')
      this.lastGeneratedPath = data.filepath
      this.lastGeneratedDir = data.target_dir ?? null
      window.soundEngine?.playSuccess()
      this.showSuccessModal(data)
    } catch (error) {
      window.showToast?.('Ошибка формирования: ' + (error as Error).message, 'error')
    } finally {
      this.generating = false
      if (this.btnGenerate) (this.btnGenerate as HTMLButtonElement).disabled = false
    }
  }

  showSuccessModal(data: GenerateData) {
    if (this.modalFname) this.modalFname.textContent = data.filename
    if (this.modalPath) this.modalPath.textContent = data.filepath
    if (this.modalRows) this.modalRows.textContent = `${data.rows_count} строк`
    if (this.modalSheets) this.modalSheets.textContent = `2 листа (${data.sheet1_name} + ${data.sheet2_name})`

    this.modalSuccess?.classList.add('active')
  }

  closeModal() {
    this.modalSuccess?.classList.remove('active')
  }

  async openFile(filepath: string) {
    try {
      const response = await fetch('/api/open-file', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ filepath }) })
      const data = await response.json() as { success?: boolean; error?: string }
      if (!response.ok || !data.success) throw new Error(data.error || 'Операция не выполнена')
      window.showToast?.('Файл открыт в Excel', 'success')
    } catch (error) { window.showToast?.((error as Error).message, 'error') }
  }

  async openFolder(dirpath?: string) {
    const dir = dirpath || (this.config ? this.config.organizations[this.currentOrgKey].dir_path : '')
    try {
      const response = await fetch('/api/open-folder', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ dirpath: dir }) })
      const data = await response.json() as { success?: boolean; error?: string }
      if (!response.ok || !data.success) throw new Error(data.error || 'Операция не выполнена')
      window.showToast?.('Папка открыта в Проводнике', 'success')
    } catch (error) { window.showToast?.((error as Error).message, 'error') }
  }

  async openHistoryDrawer() {
    if (this.historyDrawer) {
      this.historyDrawer.classList.add('active')
      if (this.historyList) this.historyList.innerHTML = '<div style="color: var(--text-dim); text-align: center; padding: 20px;">Загрузка истории...</div>'

      try {
        const res = await fetch('/api/history')
        const data = await res.json() as { history?: HistoryItem[] }
        this.renderHistoryList(data.history || [])
      } catch (e) {
        if (this.historyList) this.historyList.innerHTML = '<div style="color: var(--danger); text-align: center; padding: 20px;">Не удалось загрузить историю</div>'
      }
    }
  }

  closeHistoryDrawer() {
    this.historyDrawer?.classList.remove('active')
  }

  renderHistoryList(items: HistoryItem[]) {
    if (!this.historyList) return
    if (items.length === 0) {
      this.historyList.innerHTML = '<div style="color: var(--text-dim); text-align: center; padding: 20px;">Нет созданных файлов</div>'
      return
    }

    let html = ''
    items.forEach(item => {
      const date = new Date(item.mtime * 1000).toLocaleString('ru-RU')
      const kb = Math.round(item.size_bytes / 1024)
      html += `
        <div class="history-item" data-path="${tmzEscapeHtml(item.filepath)}">
          <div class="history-item-fname">${tmzEscapeHtml(item.filename)}</div>
          <div class="history-item-meta">
            <span>${tmzEscapeHtml(item.org_name)}</span>
            <span>${date} · ${kb} КБ</span>
          </div>
        </div>
      `
    })

    this.historyList.innerHTML = html

    this.historyList.querySelectorAll('.history-item').forEach(el => {
      el.addEventListener('click', () => {
        const path = (el as HTMLElement).dataset.path
        if (path) void this.openFile(path)
      })
    })
  }

  handleRowEdited({ index, field, value }: { index: number; field: 'name' | 'qty'; value: string }) {
    if (!this.lastValData || !this.lastValData.preview_rows[index]) return
    this.lastValData.preview_rows[index][field] = value

    const names = this.lastValData.preview_rows.map(r => r.name)
    const qtys = this.lastValData.preview_rows.map(r => r.qty)

    ;(document.getElementById('names-textarea') as HTMLTextAreaElement).value = names.join('\n')
    ;(document.getElementById('qtys-textarea') as HTMLTextAreaElement).value = qtys.join('\n')

    window.syncedEditors?.updateGutters()
    void this.runValidation()
  }
}

// Global Toast Notifications (installed at module load, like legacy app.js)
window.showToast = function (msg: string, type: 'success' | 'error' | 'warning' | 'info' = 'success') {
  let container = document.querySelector('.toast-container') as HTMLElement | null
  if (!container) {
    container = document.createElement('div')
    container.className = 'toast-container'
    document.body.appendChild(container)
  }

  const toast = document.createElement('div')
  toast.className = `toast-item ${type}`
  toast.innerHTML = `<span>${type === 'success' ? '✓' : (type === 'error' ? '✕' : 'ℹ')}</span> <span>${tmzEscapeHtml(msg)}</span>`
  container.appendChild(toast)

  setTimeout(() => {
    toast.style.opacity = '0'
    toast.style.transform = 'translateY(15px)'
    setTimeout(() => toast.remove(), 350)
  }, 3500)
}

// The autopilot uses this notification interface; keep one shared renderer.
window.ToastManager = Object.fromEntries(['success', 'error', 'warning', 'info'].map(type =>
  [type, (message: string) => window.showToast?.(message, type as 'success' | 'error' | 'warning' | 'info')])) as Record<'success' | 'error' | 'warning' | 'info', (message: string) => void>
