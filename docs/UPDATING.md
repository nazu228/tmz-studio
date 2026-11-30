# Updating TMZ Studio from GitHub

All official releases live at
<https://github.com/nazu228/tmz-studio/releases>. Installers are signed with
minisign; the app verifies every update before installing it.

## Case A — a computer without TMZ Studio (fresh install)

1. Open <https://github.com/nazu228/tmz-studio/releases/latest>.
2. Download `TMZ.Studio_<version>_x64-setup.exe` (the file without `.sig`).
3. Run it. The app installs per-user into `%LOCALAPPDATA%\TMZ Studio` and
   creates the desktop shortcut `TMZ Studio`. No admin rights required.
4. Launch **TMZ Studio**. On first start the app creates (or imports the old
   installed) database under `%LOCALAPPDATA%\Chrysaor`.
5. Open the **🚀 Автопилот** tab and set the profile for your 1C:
   window title, department, warehouse. The profile is stored per-machine.

## Case B — a computer with TMZ Studio 1.2.1 or newer

Nothing to download. Just launch the app:

- at boot it silently checks `releases/latest/download/latest.json`;
- if a newer version exists, the release modal opens;
- press **Установить** — the package downloads, the minisign signature is
  verified, the installer runs and the app restarts into the new version.

If the modal does not appear right after a release, wait a few minutes
(GitHub CDN caches `latest.json`) and relaunch the app.

> Versions 1.1.x contain a corrupted updater key and can never verify an
> update. On such a machine do one manual install (Case A), after that the
> in-app updater works.

## Case C — manual update (fallback)

1. Download the new `TMZ.Studio_<version>_x64-setup.exe` from the latest
   release.
2. Run it. It updates the same `%LOCALAPPDATA%\TMZ Studio` in place; the
   desktop shortcut stays valid. Settings and data are untouched.

## Data safety

- User data lives in `%LOCALAPPDATA%\Chrysaor` (database, reports, autopilot
  journals, knowledge base). Updates NEVER touch this folder.
- Every schema migration creates a backup first in
  `%LOCALAPPDATA%\Chrysaor\backups`.
- To move your data to another computer, close the app and copy the whole
  `%LOCALAPPDATA%\Chrysaor` folder; on first launch the app picks it up.
  Alternatively use **База знаний → Справочник → 📂 Загрузить файл базы** to
  import a materials catalog from a `.txt`/`.csv`/Excel file.

## Verifying a download manually (optional)

The `.exe.sig` file next to the installer is its minisign signature. From a
checkout of this repository:

```powershell
cargo run -p update-verify -- TMZ.Studio_<version>_x64-setup.exe TMZ.Studio_<version>_x64-setup.exe.sig
```

---

## Инструкция на русском (кратко)

**Новый компьютер (приложение не установлено):**
1. Открой <https://github.com/nazu228/tmz-studio/releases/latest>.
2. Скачай `TMZ.Studio_<версия>_x64-setup.exe` и запусти — установится в
   `%LOCALAPPDATA%\TMZ Studio`, появится ярлык на рабочем столе.
3. Запусти приложение, вкладка **🚀 Автопилот**, заполни профиль
   (титул окна 1С, подразделение, склад) — он хранится на этом компьютере.

**Компьютер с версией 1.2.1 и выше:** просто запусти приложение — при старте
оно само проверит обновления, покажет окно «Доступна новая версия» →
**Установить** → скачает, проверит подпись, обновится и перезапустится.
Если окно не появилось сразу после релиза — подожди пару минут (кэш GitHub)
и перезапусти приложение.

**Ручное обновление (запасной путь):** скачай новый установщик из последнего
релиза и запусти — он обновит ту же папку, данные и настройки не тронет.

**Данные:** всё пользовательское лежит в `%LOCALAPPDATA%\Chrysaor` — обновления
его не трогают, перед каждой миграцией базы создаётся копия в
`Chrysaor\backups`. Перенос базы на другой компьютер: закрыть приложение и
скопировать целиком папку `%LOCALAPPDATA%\Chrysaor`, либо загрузить справочник
через **База знаний → Справочник → 📂 Загрузить файл базы**.

**Важно для версий 1.1.x:** в них зашит битый ключ обновления, автообновление
не сработает никогда — один раз поставь вручную (скачай установщик и запусти),
дальше всё обновляется само.
