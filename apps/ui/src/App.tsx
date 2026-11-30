import { useEffect, useState } from 'react'
import { bootLegacy } from './legacy/boot'
import { AutopilotConsole } from './autopilot/AutopilotConsole'

/**
 * Phase 1 shell: byte-faithful replica of the original Qt WebEngine shell.
 *
 * React here is a STATIC TEMPLATE — it renders once and never re-renders.
 * All dynamic behavior (validation, gutters, spreadsheet, modals, toasts)
 * lives in the verbatim-ported legacy classes (src/legacy/*) that mutate the
 * DOM imperatively, exactly like the Qt WebView did. React will take over
 * feature by feature as the Rust API lands in later phases.
 *
 * Intentionally dropped vs the original app:
 *   - Cloud/release/conflict modals (cloud is removed in target)
 *   - autopilot tab content (Phase 4, Rust core)
 */
export default function App() {
  const [autopilotOpen, setAutopilotOpen] = useState(false)
  useEffect(() => {
    void bootLegacy()
  }, [])

  return (
    <>
      <canvas id="bg-canvas" aria-hidden="true"></canvas>

      <div className="app-container">
        <header className="site-header">
          <div className="header-brand">
            <button type="button" className="btn-header btn-back-terminal" id="btn-back-to-terminal" title="Вернуться в главное меню TMZ Studio">
              « ⬅ В меню TMZ Studio
            </button>
            <div className="brand-titles">
              <div className="brand-main-title" id="brand-title">
                TMZ STUDIO <span className="brand-region">(Демо-Город)</span> <span className="version-badge">v1.2.0</span>
              </div>
              <div className="brand-sub-title" id="brand-sub">Студия подготовки ведомостей списания ТМЗ (1С:Предприятие)</div>
            </div>
          </div>

          <div className="header-stepper">
            <span className="stepper-step active">① МЕСЯЦ</span>
            <span className="stepper-arrow">➔</span>
            <span className="stepper-step active">② ВСТАВКА 1С</span>
            <span className="stepper-arrow">➔</span>
            <span className="stepper-step active">③ ВАЛИДАЦИЯ</span>
            <span className="stepper-arrow">➔</span>
            <span className="stepper-step active">④ EXCEL А4</span>
          </div>

          <div className="header-actions">
            <button type="button" className="btn-header" id="btn-sound-toggle" title="Включить / выключить звуковые эффекты">
              🔊 Звук: ВКЛ
            </button>
            <button type="button" className="btn-header" id="btn-demo" title="Загрузить демо-пример за Август">
              ⚡ Демо (Август)
            </button>
            <button type="button" className="btn-header" id="btn-history" title="Открыть журнал сформированных ведомостей">
              📜 Журнал
            </button>
            <button type="button" className="btn-header" id="btn-autopilot" title="Пульт автопилота: заполнить документы в 1С из отчёта" onClick={() => setAutopilotOpen(true)}>
              🚀 Автопилот
            </button>

            <div className="window-controls" aria-label="Управление окном">
              <button type="button" className="btn-win-action" id="btn-win-min" title="Свернуть окно">—</button>
              <button type="button" className="btn-win-action" id="btn-win-max" title="Развернуть / Восстановить">□</button>
              <button type="button" className="btn-win-action btn-win-close" id="btn-win-close" title="Закрыть приложение">✕</button>
            </div>
          </div>
        </header>

        <section className="hero-section">
          <div className="hero-banner tilt-card">
            <div className="hero-text-block tilt-card-inner">
              <div className="hero-tags">
                <span className="hero-marker" id="hero-zone-badge">
                  <svg className="hero-marker-triangle" viewBox="0 0 6 6"><polygon points="0,0 6,0 3,6" /></svg> УЧАСТОК «УЧАСТОК 1»
                </span>
                <span className="hero-marker" id="hero-resp-badge">
                  <svg className="hero-marker-triangle" viewBox="0 0 6 6"><polygon points="0,0 6,0 3,6" /></svg> ОТВЕТСТВЕННЫЕ: DEMO
                </span>
                <span className="hero-marker">
                  <span className="pulse-dot"></span> СИСТЕМА АКТИВНА
                </span>
              </div>
              <h1 className="hero-headline glow-text" id="hero-headline">ООО «ДЕМО-ГОРОД» — СПИСАНИЕ ТМЗ</h1>
            </div>

            <div className="org-pills-container">
              <button type="button" className="org-pill-btn active" id="org-pill-gorod">
                🏢 ООО «Демо-Город» (Участок 1)
              </button>
              <button type="button" className="org-pill-btn" id="org-pill-dom">
                🏡 ООО «Демо-Дом» (Участок 2)
              </button>
            </div>
          </div>
        </section>

        <section className="control-bar">
          <div className="control-group">
            <span className="control-label">Период:</span>
            <select className="select-styled" id="select-month" aria-label="Месяц ведомости"></select>
            <select className="select-styled" id="select-year" aria-label="Год ведомости"></select>
          </div>

          <div className="control-group" style={{ flex: 1 }}>
            <span className="control-label">Файл:</span>
            <div className="filename-box" id="filename-preview" title="Целевое имя файла Excel">
              Списание Демо Участок 1 Август.xlsx
            </div>
          </div>

          <button type="button" className="btn-header btn-magnetic" id="btn-open-folder" title="Открыть рабочую папку в Проводнике Windows">
            📂 Папка файлов
          </button>
        </section>

        <section className="hud-grid tilt-card-container">
          <div className="hud-card tilt-card">
            <div className="hud-card-header">
              <span className="hud-card-title">📦 Позиций</span>
              <span className="hud-card-icon">1С</span>
            </div>
            <div className="hud-card-value" id="hud-pos-val">0</div>
            <div className="hud-card-sub">номенклатурных строк</div>
          </div>

          <div className="hud-card tilt-card">
            <div className="hud-card-header">
              <span className="hud-card-title">📊 Суммарный объем</span>
              <span className="hud-card-icon">ОСТАТКИ</span>
            </div>
            <div className="hud-card-value" id="hud-qty-val">0</div>
            <div className="hud-card-sub">суммарное количество</div>
          </div>

          <div className="hud-card tilt-card">
            <div className="hud-card-header">
              <span className="hud-card-title">⚡ Валидация</span>
              <span className="pulse-dot" id="hud-sync-dot"></span>
            </div>
            <div className="hud-card-value" id="hud-sync-val" style={{ fontSize: '20px' }}>ОЖИДАНИЕ</div>
            <div className="hud-card-sub" id="hud-sync-sub">синхронизация колонок</div>
          </div>

          <div className="hud-card tilt-card">
            <div className="hud-card-header">
              <span className="hud-card-title">📑 Расход бумаги</span>
              <span className="hud-card-icon">А4</span>
            </div>
            <div className="hud-card-value" id="hud-paper-val" style={{ fontSize: '19px' }}>~0 стр.</div>
            <div className="hud-card-sub">двусторонняя печать</div>
          </div>
        </section>

        <nav className="tabs-header" aria-label="Разделы программы">
          <button type="button" className="tab-btn active" data-tab="editor">
            ⚡ РЕДАКТОР И ВАЛИДАЦИЯ
          </button>
          <button type="button" className="tab-btn" data-tab="preview">
            📊 ИНТЕРАКТИВНЫЙ ПРЕДПРОСМОТР
          </button>
          <button type="button" className="tab-btn" data-tab="guide">
            ℹ️ РЕГЛАМЕНТ И СПРАВКА
          </button>
          <button type="button" className="tab-btn" id="tab-btn-autopilot" data-tab="autopilot" style={{ borderColor: 'rgba(16, 185, 129, 0.4)', background: 'rgba(16, 185, 129, 0.08)' }}>
            🚀 1С АВТОПИЛОТ (ДЕМО)
          </button>
        </nav>

        <div className="tab-content active" id="tab-editor">
          <div className="workstation-split">
            <div className="column-card">
              <div className="column-header">
                <div className="column-title-group">
                  <span className="column-title">1. Номенклатура материалов</span>
                  <span className="line-count-badge" id="names-count-badge">0 строк</span>
                </div>
                <div className="column-actions">
                  <button type="button" className="btn-small" onClick={() => window.syncedEditors?.pasteFromClipboard('names')}>
                    📋 Вставить из 1С
                  </button>
                  <button type="button" className="btn-small" onClick={() => window.syncedEditors?.clearEditor('names')}>
                    ✕ Очистить
                  </button>
                </div>
              </div>
              <div className="editor-container">
                <div className="editor-gutter" id="names-gutter"></div>
                <textarea className="editor-textarea" id="names-textarea" spellCheck={false} placeholder={'Вставьте столбец с названиями материалов из 1С сюда...\n\nПример:\n11б27п1 Ду 15 Ру 40 кран шаровый\nБанкетка UD_Берта БМ-4 1200\nТруба 32х3,0 ПЭ100...'}></textarea>
              </div>
            </div>

            <div className="column-card">
              <div className="column-header">
                <div className="column-title-group">
                  <span className="column-title">2. Остатки (Количество)</span>
                  <span className="line-count-badge" id="qtys-count-badge">0 строк</span>
                </div>
                <div className="column-actions">
                  <button type="button" className="btn-small" onClick={() => window.syncedEditors?.pasteFromClipboard('qtys')}>
                    📋 Вставить из 1С
                  </button>
                  <button type="button" className="btn-small" onClick={() => window.syncedEditors?.clearEditor('qtys')}>
                    ✕ Очистить
                  </button>
                </div>
              </div>
              <div className="editor-container">
                <div className="editor-gutter" id="qtys-gutter"></div>
                <textarea className="editor-textarea" id="qtys-textarea" spellCheck={false} placeholder={'Вставьте столбец с остатками (количеством) из 1С сюда...\n\nПример:\n12\n10 шт\n8,50 кг...'}></textarea>
              </div>
            </div>
          </div>

          <div className="bottom-bar">
            <div className="clean-options-group">
              <label className="checkbox-custom">
                <input type="checkbox" id="chk-clean-accounts" defaultChecked />
                <span>Авто-очистка счетов 1С (10.01, 10.08, 41...)</span>
              </label>
              <label className="checkbox-custom">
                <input type="checkbox" id="chk-clean-units" defaultChecked />
                <span>Очистка единиц измерения (шт, кг, м, пог.м)</span>
              </label>
              <label className="checkbox-custom">
                <input type="checkbox" id="chk-clean-totals" defaultChecked />
                <span>Исключать итоговые строки («Итого», «Всего»)</span>
              </label>
            </div>

            <div className="val-status-message" id="val-status-message">
              Готов к обработке данных. Вставьте номенклатуру и остатки.
            </div>

            <button type="button" className="btn-primary-generate btn-magnetic" id="btn-generate">
              СГЕНЕРИРОВАТЬ ВЕДОМОСТЬ EXCEL ➔
            </button>
          </div>
        </div>

        <div className="tab-content" id="tab-preview">
          <div className="spreadsheet-container">
            <div className="table-filter-bar">
              <div className="search-input-wrapper">
                <span className="search-icon">🔍</span>
                <input type="text" id="table-search-input" placeholder="Живой поиск по номенклатуре материалов..." aria-label="Поиск по таблице" />
              </div>
              <div className="table-stats-group">
                <span className="line-count-badge" id="table-preview-count">Показано: 0 из 0</span>
              </div>
            </div>
            <div className="table-scroll-stage">
              <table className="spreadsheet-table">
                <thead id="preview-table-header"></thead>
                <tbody id="preview-table-body"></tbody>
              </table>
            </div>
          </div>
        </div>

        <div className="tab-content" id="tab-guide">
          <div className="guide-card">
            <div>
              <h2 style={{ fontFamily: 'var(--font-display)', fontSize: '22px', fontWeight: 900, color: 'var(--text-main)', marginBottom: '6px' }}>
                Пошаговый регламент работы с ведомостями ТМЗ
              </h2>
              <p style={{ color: 'var(--text-muted)', fontSize: '13px' }}>
                Инструкция по формированию остатков ТМЗ в 1С:Предприятие и правилам печати двустраничных бланков для материально ответственных лиц.
              </p>
            </div>

            <div className="guide-step-grid">
              <div className="guide-step-box">
                <div className="guide-step-num">01</div>
                <div className="guide-step-title">Выгрузка из 1С:Предприятие</div>
                <div className="guide-step-desc">
                  Сформируйте ОСВ по счёту 10 (или отчёт «Остатки ТМЗ») по нужной организации за отчётный месяц. Скопируйте столбец «Номенклатура» и столбец «Конечный остаток».
                </div>
              </div>

              <div className="guide-step-box">
                <div className="guide-step-num">02</div>
                <div className="guide-step-title">Вставка и авто-очистка</div>
                <div className="guide-step-desc">
                  Вставьте скопированные столбцы кнопками «📋 Вставить из 1С». Система автоматически удалит субсчета (10.01, 10.08), обрежет единицы измерения и исключит итоги.
                </div>
              </div>

              <div className="guide-step-box">
                <div className="guide-step-num">03</div>
                <div className="guide-step-title">Проверка синхронизации</div>
                <div className="guide-step-desc">
                  Если в блоке валидации горит зелёный статус «✓ СОВПАДАЕТ», строки совпадают на 100%. При расхождении используйте предпросмотр для поиска пропущенной строки.
                </div>
              </div>

              <div className="guide-step-box">
                <div className="guide-step-num">04</div>
                <div className="guide-step-title">Генерация книги Excel</div>
                <div className="guide-step-desc">
                  Нажмите «Сгенерировать ведомость». Создастся файл с двумя идеально настроенными листами: Лист 1 (Альбомный, по складам) и Лист 2 (Книжный, общий бланк) с повторяющимися шапками на каждом листе.
                </div>
              </div>
            </div>
          </div>
        </div>

        <div className="tab-content" id="tab-autopilot">
          <div className="autopilot-hero">
            <div className="autopilot-hero-text">
              <h2>🚀 АВТОПИЛОТ 1С: СПИСАНИЕ «ДЕМО»</h2>
              <p>Раздел переносится на движок Rust и вернётся в одной из следующих фаз миграции.</p>
            </div>
          </div>
        </div>
      </div>

      <details className="appearance"><summary>⚙ Внешний вид</summary><div className="appearance-panel">
        <label>Акцент <input type="color" id="appearance-accent" /></label>
        <label>Фон <input type="color" id="appearance-background" /></label>
        <label>Поверхности <input type="color" id="appearance-surface" /></label>
        <label>Текст <input type="color" id="appearance-text" /></label>
        <label>Размер текста <input type="range" id="appearance-text-size" min="90" max="140" step="5" /><output id="appearance-text-output"></output></label>
        <label>Размер интерфейса <input type="range" id="appearance-ui-size" min="85" max="125" step="5" /><output id="appearance-ui-output"></output></label>
        <small>Для читаемости яркие фоны затемняются, а тёмные текст и акцент осветляются.</small>
        <span id="appearance-save-status" role="status"></span>
        <button type="button" className="btn-small" id="appearance-reset">Исходные значения</button>
      </div></details>

      <div className="modal-overlay" id="modal-success" role="dialog" aria-modal="true">
        <div className="modal-dialog">
          <div className="modal-header">
            <div>
              <span className="modal-badge-success">УСПЕШНО СОЗДАНО</span>
              <h2 className="modal-title">Ведомость списания готова!</h2>
            </div>
          </div>
          <div className="modal-body">
            <div className="modal-info-row">
              <span className="modal-info-label">Файл:</span>
              <span className="modal-info-val" id="modal-fname">—</span>
            </div>
            <div className="modal-info-row">
              <span className="modal-info-label">Позиций обработано:</span>
              <span className="modal-info-val" id="modal-rows">—</span>
            </div>
            <div className="modal-info-row">
              <span className="modal-info-label">Структура книги:</span>
              <span className="modal-info-val" id="modal-sheets">—</span>
            </div>
            <div className="modal-info-row">
              <span className="modal-info-label">Расположение:</span>
              <span className="modal-info-val" id="modal-path" style={{ fontSize: '11px', wordBreak: 'break-all' }}>—</span>
            </div>
          </div>
          <div className="modal-actions">
            <button type="button" className="btn-header" id="btn-modal-folder">
              📁 Показать в папке
            </button>
            <button type="button" className="btn-primary-generate" id="btn-modal-excel" style={{ padding: '10px 24px', fontSize: '13px' }}>
              📊 Открыть в Excel
            </button>
            <button type="button" className="btn-header" id="btn-modal-close">
              Закрыть
            </button>
          </div>
        </div>
      </div>

      <aside className="history-drawer" id="history-drawer" aria-label="Журнал сформированных ведомостей">
        <div className="drawer-header">
          <h3 className="drawer-title">Журнал ведомостей Excel</h3>
          <button type="button" className="btn-small" id="btn-drawer-close">✕</button>
        </div>
        <div className="drawer-list" id="history-list"></div>
      </aside>

      <div className="modal-overlay" id="modal-release-update" role="dialog" aria-modal="true">
        <div className="modal-dialog modal-release-dialog">
          <div className="modal-header">
            <div>
              <span className="modal-badge-release" id="release-version-badge">v1.1.6</span>
              <h2 className="modal-title">Доступно обновление приложения</h2>
              <div className="modal-subtitle" id="release-date">Дата релиза: —</div>
            </div>
            <button type="button" className="btn-small" id="btn-release-close">✕</button>
          </div>

          <div className="modal-body">
            <div className="release-notes-label">Список изменений:</div>
            <div className="release-notes-box" id="release-notes-content"></div>

            <div className="release-progress-wrapper" id="release-progress-box" style={{ display: 'none' }}>
              <div className="progress-meta-row">
                <span className="progress-stage-label" id="release-progress-stage">Скачивание пакета обновления...</span>
                <span className="progress-pct-label font-mono" id="release-progress-pct">0%</span>
              </div>
              <div className="progress-track">
                <div className="progress-fill" id="release-progress-fill" style={{ width: '0%' }}></div>
              </div>
              <div className="progress-details-row">
                <span className="progress-speed" id="release-progress-speed">0.0 МБ/с</span>
                <span className="progress-mb" id="release-progress-mb">0 / 0 МБ</span>
              </div>
            </div>
          </div>

          <div className="modal-actions">
            <button type="button" className="btn-header" id="btn-postpone-update">
              Отложить
            </button>
            <button type="button" className="btn-primary-generate" id="btn-start-install" data-action="download" style={{ padding: '10px 24px', fontSize: '13px' }}>
              ⚡ Скачать и установить
            </button>
          </div>
        </div>
      </div>

      {autopilotOpen && <AutopilotConsole onClose={() => setAutopilotOpen(false)} />}
    </>
  )
}
