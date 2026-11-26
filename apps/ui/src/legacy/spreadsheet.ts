/**
 * Port of the original UI spreadsheet.js (verbatim logic).
 * High-Performance Table: debounced search, single delegated listener,
 * chunked 150-row rendering with instant expansion.
 */

export interface PreviewRow {
  num?: number
  name: string
  qty: string
}

export class SpreadsheetMatrix {
  tableHeader: HTMLElement | null
  tableBody: HTMLElement | null
  searchInput: HTMLInputElement | null
  countBadge: HTMLElement | null

  rows: PreviewRow[] = []
  warehouses: string[] = []
  searchQuery = ''
  renderLimit = 150
  pendingRender = false

  constructor() {
    this.tableHeader = document.getElementById('preview-table-header')
    this.tableBody = document.getElementById('preview-table-body')
    this.searchInput = document.getElementById('table-search-input') as HTMLInputElement | null
    this.countBadge = document.getElementById('table-preview-count')

    this.init()
  }

  init() {
    if (this.searchInput) {
      let debounceTimer: ReturnType<typeof setTimeout> | null = null
      this.searchInput.addEventListener('input', (e) => {
        clearTimeout(debounceTimer!)
        debounceTimer = setTimeout(() => {
          this.searchQuery = (e.target as HTMLInputElement).value.trim().toLowerCase()
          this.renderLimit = 150
          this.renderBody()
        }, 120)
      })
    }

    // High performance delegated blur handler (1 listener instead of thousands)
    if (this.tableBody) {
      this.tableBody.addEventListener('blur', (e) => {
        const target = e.target as HTMLElement
        const cell = target.closest?.('[contenteditable="true"]') as HTMLElement | null
        if (!cell) return
        const idx = parseInt(cell.dataset.index ?? '')
        const field = cell.dataset.field as keyof PreviewRow | undefined
        if (field === undefined) return
        const newVal = cell.innerText.trim()

        if (this.rows[idx] && String(this.rows[idx][field] ?? '') !== newVal) {
          ;(this.rows[idx] as unknown as Record<string, unknown>)[field as string] = newVal
          window.dispatchEvent(new CustomEvent('tmz-row-edited', { detail: { index: idx, field, value: newVal } }))
        }
        requestAnimationFrame(() => {
          if (this.pendingRender && this.tableBody && !this.tableBody.contains(document.activeElement)) this.renderBody()
        })
      }, true)
    }
  }

  setWarehouses(warehouses: string[]) {
    this.warehouses = warehouses ?? []
    this.renderHeader()
    this.renderBody()
  }

  setRows(rows: PreviewRow[]) {
    this.rows = rows ?? []
    this.renderLimit = 150
    this.renderBody()
  }

  renderHeader() {
    if (!this.tableHeader) return

    let html = `
      <tr>
        <th style="width: 50px; text-align: center;">№</th>
        <th>Номенклатура материалов (1С)</th>
        <th style="width: 120px; text-align: center;">Остаток 1С</th>
    `

    this.warehouses.forEach(wh => {
      html += `<th style="width: 130px; text-align: center;">${this.escapeHtml(wh)}</th>`
    })

    html += `</tr>`
    this.tableHeader.innerHTML = html
  }

  escapeHtml(value: unknown) {
    return String(value ?? '').replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&#39;')
  }

  renderBody() {
    if (!this.tableBody) return
    // A validation reply may arrive after focus has moved to the next cell.
    // Keep that live editor and its uncommitted keystrokes until it loses focus.
    if (this.tableBody.contains(document.activeElement) && (document.activeElement as HTMLElement).isContentEditable) {
      this.pendingRender = true
      return
    }
    this.pendingRender = false

    const filtered = this.rows.filter(r => {
      if (!this.searchQuery) return true
      return (r.name ?? '').toLowerCase().includes(this.searchQuery)
    })

    const totalCount = this.rows.length
    const matchCount = filtered.length

    if (this.countBadge) {
      if (matchCount > this.renderLimit) {
        this.countBadge.textContent = `Показано: ${this.renderLimit} из ${matchCount} (всего: ${totalCount})`
      } else {
        this.countBadge.textContent = `Показано: ${matchCount} из ${totalCount}`
      }
    }

    if (matchCount === 0) {
      this.tableBody.innerHTML = `
        <tr>
          <td colspan="${3 + this.warehouses.length}" style="text-align: center; padding: 40px 20px; color: var(--text-dim);">
            ${totalCount === 0 ? 'Нет данных для отображения. Вставьте данные из 1С в редакторе.' : 'По запросу «' + this.escapeHtml(this.searchQuery) + '» ничего не найдено.'}
          </td>
        </tr>
      `
      return
    }

    const itemsToRender = filtered.slice(0, this.renderLimit)
    let html = ''
    const hasSearch = Boolean(this.searchQuery)
    const searchRegex = hasSearch ? new RegExp(`(${this.escapeRegExp(this.searchQuery)})`, 'gi') : null

    for (let i = 0; i < itemsToRender.length; i++) {
      const row = itemsToRender[i]
      const rawName = String(row.name ?? '')
      const displayName = searchRegex ? rawName.split(searchRegex).map((part, index) => index % 2 ? '<mark>' + this.escapeHtml(part) + '</mark>' : this.escapeHtml(part)).join('') : this.escapeHtml(rawName)

      html += `
        <tr>
          <td class="col-num">${row.num}</td>
          <td class="col-name" contenteditable="true" data-index="${(row.num ?? 1) - 1}" data-field="name">${displayName}</td>
          <td class="col-qty" contenteditable="true" data-index="${(row.num ?? 1) - 1}" data-field="qty">${this.escapeHtml(row.qty)}</td>
      `

      for (let j = 0; j < this.warehouses.length; j++) {
        html += `<td class="col-wh">—</td>`
      }

      html += `</tr>`
    }

    if (matchCount > this.renderLimit) {
      html += `
        <tr>
          <td colspan="${3 + this.warehouses.length}" style="text-align: center; padding: 14px;">
            <button type="button" class="btn-secondary" id="btn-show-all-rows" style="padding: 6px 18px; font-size: 12px; cursor: pointer;">
              ⚡ Показать все оставшиеся позиции (${matchCount - this.renderLimit} ещё)
            </button>
          </td>
        </tr>
      `
    }

    this.tableBody.innerHTML = html

    const btnShowAll = document.getElementById('btn-show-all-rows')
    if (btnShowAll) {
      btnShowAll.addEventListener('click', () => {
        this.renderLimit = matchCount
        this.renderBody()
      }, { once: true })
    }
  }

  escapeRegExp(string: string) {
    return string.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  }
}
