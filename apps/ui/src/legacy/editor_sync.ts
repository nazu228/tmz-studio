/**
 * Port of the original UI editor_sync.js (verbatim logic).
 * Line number gutters, sub-pixel synchronized scrolling, clipboard paste, drag & drop.
 */

interface LineStats { total: number; filled: number }

export class SyncedEditors {
  namesArea: HTMLTextAreaElement | null
  namesGutter: HTMLElement | null
  namesBadge: HTMLElement | null
  qtysArea: HTMLTextAreaElement | null
  qtysGutter: HTMLElement | null
  qtysBadge: HTMLElement | null
  isSyncingScroll = false

  constructor() {
    this.namesArea = document.getElementById('names-textarea') as HTMLTextAreaElement | null
    this.namesGutter = document.getElementById('names-gutter')
    this.namesBadge = document.getElementById('names-count-badge')
    this.qtysArea = document.getElementById('qtys-textarea') as HTMLTextAreaElement | null
    this.qtysGutter = document.getElementById('qtys-gutter')
    this.qtysBadge = document.getElementById('qtys-count-badge')
    this.init()
  }

  init() {
    if (!this.namesArea || !this.qtysArea) return

    this.namesArea.addEventListener('scroll', () => this.syncScroll(this.namesArea!, this.qtysArea!, this.namesGutter!))
    this.qtysArea.addEventListener('scroll', () => this.syncScroll(this.qtysArea!, this.namesArea!, this.qtysGutter!))

    this.namesArea.addEventListener('input', () => {
      this.updateGutters()
      this.triggerChange()
    })

    this.qtysArea.addEventListener('input', () => {
      this.updateGutters()
      this.triggerChange()
    })

    this.namesArea.addEventListener('click', () => this.updateActiveLine(this.namesArea!, this.namesGutter!))
    this.namesArea.addEventListener('keyup', () => this.updateActiveLine(this.namesArea!, this.namesGutter!))
    this.qtysArea.addEventListener('click', () => this.updateActiveLine(this.qtysArea!, this.qtysGutter!))
    this.qtysArea.addEventListener('keyup', () => this.updateActiveLine(this.qtysArea!, this.qtysGutter!))

    this.setupDragAndDrop(this.namesArea)
    this.setupDragAndDrop(this.qtysArea)

    this.updateGutters()
  }

  syncScroll(source: HTMLTextAreaElement, target: HTMLTextAreaElement, gutter: HTMLElement | null) {
    if (this.isSyncingScroll) return
    this.isSyncingScroll = true

    requestAnimationFrame(() => {
      target.scrollTop = source.scrollTop
      if (gutter) {
        gutter.scrollTop = source.scrollTop
      }
      const targetGutter = source === this.namesArea ? this.qtysGutter : this.namesGutter
      if (targetGutter) {
        targetGutter.scrollTop = source.scrollTop
      }
      this.isSyncingScroll = false
    })
  }

  countLinesAndFilled(text: string): LineStats {
    if (!text) return { total: 1, filled: 0 }
    let total = 1
    let filled = 0
    let hasContent = false
    for (let i = 0; i < text.length; i++) {
      const code = text.charCodeAt(i)
      if (code === 10) {
        total++
        if (hasContent) filled++
        hasContent = false
      } else if (code > 32) {
        hasContent = true
      }
    }
    if (hasContent) filled++
    return { total, filled }
  }

  updateGutters() {
    const namesStats = this.countLinesAndFilled(this.namesArea?.value ?? '')
    const qtysStats = this.countLinesAndFilled(this.qtysArea?.value ?? '')
    const maxLines = Math.max(namesStats.total, qtysStats.total, 1)

    this.renderGutter(this.namesGutter, maxLines)
    this.renderGutter(this.qtysGutter, maxLines)

    if (this.namesBadge) {
      this.namesBadge.textContent = `${namesStats.filled} строк`
    }
    if (this.qtysBadge) {
      this.qtysBadge.textContent = `${qtysStats.filled} строк`
    }
  }

  renderGutter(gutterEl: HTMLElement | null, count: number) {
    if (!gutterEl) return
    if ((gutterEl as HTMLElement & { _lastCount?: number })._lastCount === count) return
    ;(gutterEl as HTMLElement & { _lastCount?: number })._lastCount = count

    let html = ''
    for (let i = 1; i <= count; i++) {
      html += `<div class="gutter-num" data-line="${i}">${i}</div>`
    }
    gutterEl.innerHTML = html
    ;(gutterEl as HTMLElement & { _currentActiveLine?: number | null })._currentActiveLine = null
  }

  updateActiveLine(area: HTMLTextAreaElement, gutter: HTMLElement | null) {
    if (!gutter) return
    const textUntilCursor = area.value.substring(0, area.selectionStart)
    let lineNum = 1
    for (let i = 0; i < textUntilCursor.length; i++) {
      if (textUntilCursor.charCodeAt(i) === 10) lineNum++
    }

    const state = gutter as HTMLElement & { _currentActiveLine?: number | null }
    if (state._currentActiveLine === lineNum) return
    if (state._currentActiveLine) {
      const prev = gutter.querySelector(`.gutter-num[data-line="${state._currentActiveLine}"]`)
      prev?.classList.remove('active')
    }
    const current = gutter.querySelector(`.gutter-num[data-line="${lineNum}"]`)
    current?.classList.add('active')
    state._currentActiveLine = lineNum
  }

  setupDragAndDrop(area: HTMLTextAreaElement) {
    area.addEventListener('dragover', (e) => {
      e.preventDefault()
      if (area.parentElement) area.parentElement.style.borderColor = 'var(--accent)'
    })

    area.addEventListener('dragleave', () => {
      if (area.parentElement) area.parentElement.style.borderColor = ''
    })

    area.addEventListener('drop', (e) => {
      e.preventDefault()
      if (area.parentElement) area.parentElement.style.borderColor = ''

      const dataTransfer = (e as DragEvent).dataTransfer
      if (dataTransfer?.files && dataTransfer.files.length > 0) {
        const file = dataTransfer.files[0]
        const reader = new FileReader()
        reader.onload = (event) => {
          area.value = String((event.target as FileReader).result)
          this.updateGutters()
          this.triggerChange()
          window.soundEngine?.playClick()
        }
        reader.readAsText(file, 'utf-8')
      }
    })
  }

  async pasteFromClipboard(targetName: 'names' | 'qtys') {
    const area = targetName === 'names' ? this.namesArea : this.qtysArea
    if (!area) return
    let text = ''
    try {
      if (navigator.clipboard && navigator.clipboard.readText) {
        text = await navigator.clipboard.readText()
      }
    } catch (_) { /* headless / denied — fall through to server clipboard */ }

    if (!text) {
      try {
        const res = await fetch('/api/clipboard')
        const data = await res.json() as { text?: string }
        text = data.text ?? ''
      } catch (_) { /* clipboard unavailable */ }
    }

    if (text) {
      area.value = text
      this.updateGutters()
      this.triggerChange()

      area.parentElement?.classList.add('pulse-border')
      setTimeout(() => area.parentElement?.classList.remove('pulse-border'), 1000)

      window.soundEngine?.playClick()
      window.showToast?.('✓ Данные успешно вставлены из буфера обмена', 'success')
    } else {
      window.showToast?.('Буфер обмена пуст или недоступен', 'error')
    }
  }

  clearEditor(targetName: 'names' | 'qtys') {
    const area = targetName === 'names' ? this.namesArea : this.qtysArea
    if (area?.value) {
      area.value = ''
      this.updateGutters()
      this.triggerChange()
      window.soundEngine?.playClick()
    }
  }

  triggerChange() {
    window.dispatchEvent(new CustomEvent('tmz-editors-updated'))
  }
}
