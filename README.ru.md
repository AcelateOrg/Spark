<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/spark-logo-white.png">
    <img src="docs/assets/spark-logo-dark.png" alt="SPARK" width="520">
  </picture>
</p>

<p align="center">
  <b>Модульный code-first игровой движок, созданный с нуля специально под разработку игр с помощью нейросетей.</b><br>
  Ядро на Rust + wgpu &middot; код игры на Luau &middot; нативные exe, без браузера.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MPL--2.0-blue" alt="License: MPL-2.0"></a>
</p>

<p align="center">
  <a href="README.md">English</a> &middot; Русский
</p>

---
> Spark 1.0.0 — предварительная версия для Windows 10/11 x64, поставляемая «как есть».
> Сборка для Linux x64 включает CLI и редактор. Проверка на реальном оборудовании ещё не завершена.
> Выпуск для macOS отложен. См. [Платформы](#платформы) и [Статус](#статус).

## Зачем

Современные модели уже умеют генерировать рабочие игры: лоу-поли визуал, спрайты, процедурный звук, игровую логику.
Но почти всегда — в связке HTML + JS / Three.js в браузере. А браузер для игр — сплошная боль:

- **Просадки и плохая оптимизация.** Заставить Three.js или Pixi работать без микрофризов на любом железе — ад.
- **Никаких нативных билдов.** Браузер заперт в песочнице: нет нормальных `.exe`, работы с памятью и прямого доступа к железу.
- **Проблемы с дистрибуцией.** Игру на HTML сложно упаковать для Steam или itch.io. Скидываешь билд другу —
  у одного лагает Chromium, у другого ломается рендер в Firefox.

**SPARK** решает это на корню: даёт ИИ нативную быструю среду исполнения с кодовой базой на **Luau** — языке,
который нейросети понимают и генерируют отлично. Главная цель: ИИ-агент сам собирает готовый проект —
от ассетов до геймплея, а ты получаешь нативное окно и один exe, который можно скинуть кому угодно.
Ну и, само собой, писать игры руками никто не запрещает.

SPARK не пытается тягаться с Unity, Unreal Engine или Godot. У него другая задача: быть лучшей платформой
для игр, которые пишет ИИ.

## Сделан под ИИ-агентов

- **Маленький прямолинейный API, один способ сделать вещь.** [docs/AI_GUIDE.md](docs/AI_GUIDE.md) — короткое начало для модели
  с рабочим циклом. [Руководство по API](docs/SPARK_API.md) описывает подсистемы, а [рецепты](docs/GAME_RECIPES.md) показывают готовые примеры.
- **Документация живёт в каждом проекте.** `spark new` кладёт в папку игры `AGENTS.md` и справку по API именно
  этой версии движка — любой агент (Claude Code, Codex, Cursor, ...) сразу знает правила игры.
- **Агент видит, что наделал.** Headless-запуск рендерит кадры в PNG и выгружает сцену текстом
  (`--headless --frames N --screenshot shot.png --dump-scene`) — без окна и без человека.
- **Ошибки сразу говорят, как чинить.** Неизвестные ключи, опции и имена падают с `file:line`, списком допустимых
  значений и подсказкой. Headless-запуск с ошибкой завершается с кодом 1.
- **Горячая перезагрузка.** Сохранил модуль или шейдер — он подменяется в запущенной игре; сохранение `main.luau` перезапускает игру.
- **Сценарные тесты.** `spark test` проигрывает игру headless со скриптовым вводом (`test.tap`, `test.wait`,
  `test.find`, снимки мира) — агент доказывает баг и его исправление, а не гадает.
- **Код или сцены.** Игра может быть целиком кодом или держать уровни в текстовых файлах (`.scene`, `.prefab`), которые одинаково читают
  и пишут агент, git и [Spark Editor](#spark-editor).

## Возможности

| Модуль | Что умеет |
|---|---|
| **Render** | wgpu (Vulkan / DirectX 12 / Metal). 3D-меши и примитивы, модели glTF 2.0 со скелетом и анимациями, солнце / точечные и прожекторные источники света, PBR-материалы по желанию (metallic / roughness, карты нормалей, свечение), LOD мешей, небо (градиент или кубмапа) с освещением от неба (IBL), туман, HDR-сцена, встроенные пост-эффекты (bloom, тонмаппинг, SSAO, глубина резкости, motion blur, цветокоррекция, FXAA, виньетка, зерно, хроматическая аберрация; по умолчанию выключены), свои WGSL-шейдеры поверхностей и пост-процессинга с горячей перезагрузкой ([docs/SPARK_SHADERS.md](docs/SPARK_SHADERS.md)), низкое внутреннее разрешение для слабых ПК |
| **2D** | immediate-mode отрисовка: спрайты и спрайт-листы, текст любым TTF/OTF-шрифтом, фигуры, трансформации, слои UI и сцены, immediate-mode UI-виджеты (кнопки, слайдеры, чекбоксы, панели, прогресс-бары) |
| **Script** | рантайм Luau с горячей перезагрузкой, модули (`require`), таймеры, задачи-корутины с `wait`, твины |
| **Input** | полная клавиатура (пунктуация, numpad, F1-F24), ввод текста с IME, автоповтор, мышь с боковыми кнопками и захватом для FPS, геймпады с горячим подключением |
| **Audio** | wav / ogg / mp3 / flac, 3D-звук, фейды, шины микширования (music / sfx / ui ...), многослойная музыка |
| **Events** | события с приоритетами, одноразовые подписчики, события объектов, отложенные события, столкновения |
| **Physics** | rapier3d: динамические / кинематические / статические тела, слои столкновений, соединения, контроллер персонажа, рейкасты, запросы перекрытия и протягивания формы, события столкновений, пикинг по отрисованным мешам, навигация (сетка проходимости, пути, агенты) |
| **Ship** | `spark build` упаковывает игру в **один exe** (+ zip). Сохранения, полноэкранный режим, иконка окна, сплэш |
| **Tools** | `spark check` (headless-отчёт об ошибках, `--json`), `spark test` (сценарные тесты со снимками), `spark new --list-templates`, `spark screenshot / inspect / diagnose / map / logs / profile / bench / golden / diff / state-diff / replay / assets / import / schema`, `spark mcp` (инструменты для ИИ-агентов), `spark docs`, [Spark Editor](#spark-editor), Discord Rich Presence |

## Установка

Сейчас Spark распространяется [в исходниках](#сборка-из-исходников). Чтобы собрать архив для Windows, запусти
[desktop-гейт](docs/dev/RELEASING.md). После успешного прогона `--public --snapshot` в `target/release-gate/public/` появятся
`spark-windows-x64.zip` и его контрольная сумма. Проверь архив в PowerShell.

```powershell
Get-FileHash .\spark-windows-x64.zip -Algorithm SHA256
```

Сравни результат с первым полем в `spark-windows-x64.zip.sha256`. Если контрольной суммы нет или она отличается,
не устанавливай архив. Та же проверка на Linux — `sha256sum <архив>`, на macOS — `shasum -a 256 <архив>`.
Архивы Linux и macOS пока не прошли нативную релизную приёмку. Используйте сборку из исходников ([Платформы](#платформы)).

Распакуй архив, например в `%LOCALAPPDATA%\Spark\bin` (на Windows) или `~/.local/bin`, если собрал его на Linux или
macOS, и добавь папку в свой `PATH`. `spark` и `spark-editor` (на Windows оба с расширением `.exe`) должны лежать в ней вместе.

Если используешь установщик, он сверит версии и ревизии CLI и редактора до замены файлов. У старых сборок без
ревизий сравниваются только версии. Для архива без редактора задай `SPARK_CLI_ONLY=1` и выбери через `SPARK_BIN`
папку, в которой нет установленного редактора.

Команда `spark update` обновляет пакеты проекта. Самообновление движка (`spark update --self`) отключено. Для обновления проверь и распакуй новый архив в отдельную
папку, затем поменяй `PATH`. Так прежняя версия останется доступной. Контрольная сумма выявляет повреждение
архива, но не подмену релиза. Бинарники не подписаны, поэтому система может предупредить о неизвестном издателе.

Открой новый терминал:

```
spark new mygame          # рабочая игра в рекомендуемой структуре (spark new --list-templates)
spark mygame              # запуск; правишь любой файл — игра перезагружается
spark check mygame        # найти ошибки в скриптах без окна (скрипты / ИИ-агенты; --json)
spark test mygame         # сценарные тесты tests/*.luau, headless
spark build mygame        # dist/mygame(.exe) — один файл, всё внутри
spark editor              # открыть Spark Editor
```

`spark --version` показывает версию движка и SHA коммита в сборках desktop-гейта.
`spark new --list-templates` выводит шаблоны, доступные в этой сборке.
О работе в редакторе см. [Spark Editor](#spark-editor).

### Платформы

| ОС | Статус | Графика | Примечания |
|---|---|---|---|
| Windows 10/11 x64 | поддерживаемая цель для десктопа; для этого коммита в репозитории нет записанного прогона desktop-гейта (см. [Статус](#статус)) | DirectX 12 / Vulkan | сборки для игроков без окна консоли |
| Linux x64 (X11 и Wayland) | сборка для разработки, проверка десктопной версии не завершена | Vulkan | сборка из исходников; нужны ALSA, libudev, D-Bus (`libdbus-1.so.3`) и libstdc++ |
| macOS 11+ Apple Silicon | выпуск отложен | Metal | сборка из исходников; `spark build --app` дополнительно делает `.app` |
| остальные (Linux arm64, Intel Mac, ...) | не поставляется | | сборка из исходников |

CLI из предварительной сборки `43db394` для Linux x64 прошёл проверку на Debian 13.
Обоим исполняемым файлам нужны символы glibc 2.38 и libstdc++ (`GLIBCXX_3.4.29`). Это минимальные
версии символов для данной сборки, а не гарантия работы редактора на любом дистрибутиве с такими библиотеками.

Шейдер освещения использует 19 текстур на стадию. Текущий бэкенд OpenGL в wgpu предоставляет
только 16, поэтому не подходит как запасной вариант. При ошибке `SPK-1501` сбрось переменную
`WGPU_BACKEND`, проверь драйвер видеокарты и запусти `spark doctor`.

`spark build` собирает исполняемый файл для той ОС, на которой запущен: `Name.exe` + `Name.zip` на Windows, `Name`
(с флагом исполнения) + `Name.tar.gz` на Linux, `Name` + `Name.zip` (и по желанию `Name.app`) на macOS. Чтобы выпустить
игру на все три системы, запусти `spark build` на каждой.

Для быстрой проверки исходников из последнего коммита запусти `python tools/verify.py --public --quick`.
Чтобы собрать и проверить [предварительный архив](docs/dev/RELEASING.md#public-preview), замени `--quick`
на `--snapshot`. Ручная проверка в Windows добавляет `--windows-graphics`: Vulkan и DX12 сравниваются с одними
и теми же эталонами. Проверки запускаются локально. Для установки в
[чистой виртуальной машине или на втором ПК](docs/dev/RELEASING.md#second-desktop-test-the-actual-archive-without-a-checkout)
нужны архив и соответствующий ему комплект проверки. Виртуальная машина без аппаратной графики не заменяет
приёмку на реальных устройствах. См. [границы выпуска](docs/dev/RELEASING.md#current-preview-scope),
[открытые риски](docs/dev/ROADMAP.md#open-risks) и [ограничения платформ](docs/dev/ROADMAP.md#external-blockers).
Результат проверки относится только к сборке, указанной в отчёте.

### Сборка из исходников

Для движка и команды `spark` нужен [Rust](https://rustup.rs) 1.89+ (для Spark Editor — 1.95+, см. ниже).
В Windows установи рабочую нагрузку «Разработка классических приложений на C++» из Visual Studio Build Tools
с заголовками и библиотеками MSVC x64 и Windows SDK. Если Cargo не находит инструменты, запусти x64 Developer PowerShell.
В Linux установи пакеты для сборки и инструменты для проверок без графического сеанса:

```sh
# Debian / Ubuntu
sudo apt install libasound2-dev libudev-dev libxkbcommon-dev libdbus-1-dev libwayland-dev \
    pkg-config mesa-vulkan-drivers xvfb xauth
# Fedora
sudo dnf install alsa-lib-devel systemd-devel libxkbcommon-devel dbus-devel wayland-devel \
    pkgconf-pkg-config mesa-vulkan-drivers xorg-x11-server-Xvfb
```

Если собирать тесты `spark-script` отдельно, библиотека клиента Wayland нужна даже в X11. Проверь
параметры сборки командой `pkg-config --cflags --libs wayland-client`. Запускать сеанс Wayland для этого не нужно.

```
git clone https://github.com/dimskoff/Spark.git
cd Spark
cargo build --release -p spark-cli
target/release/spark new mygame
```

## Spark Editor

Необязательное десктопное приложение для работы над игрой (egui).

![Редактор сцен](docs/assets/scene-editor.png)

- редактор сцен `.scene` / `.prefab`: иерархия, гизмо, инспектор, префабы с переопределениями, отмена, черновики после сбоя; правки
  доходят до запущенной игры ([crates/spark-editor/README.md](crates/spark-editor/README.md))
- менеджер проектов (недавние проекты, новая игра из шаблона, открыть папку), интерфейс на русском и английском
- стыкуемые панели: проводник, редактор кода с подсветкой Luau, консоль, проблемы (`spark check`), отладчик,
  дерево сцены и вьюпорт, который рисует игру на GPU редактора (свободная камера, Play / Pause / Step / Stop)
- предпросмотр картинок (зум, перемещение, пипетка), звуков (форма волны, воспроизведение) и моделей glTF (орбитальный вид, анимации)
- F5 запускает игру внутри редактора. Для отладки в отдельном процессе выбери запуск в отдельном окне. Живая связь (`spark-devtools`, TCP на localhost)
  показывает статистику и сцену запущенной игры, умеет ставить на паузу, шагать и перезагружать

Это отдельная программа рядом с `spark` (в релизных архивах она есть): `spark editor [path/to/game]` её запускает.
Чтобы собрать из исходников, нужен Rust 1.95+:

```
cargo build --release -p spark-cli -p spark-editor
target/release/spark editor mygame
```

## Быстрый старт

Минимальная игра (`main.luau`):

```lua
local cube

function start()
    spawn(Mesh.plane(20), "green")
    cube = spawn(Mesh.cube(), "orange", { position = vec3(0, 0.5, 0) })
end

function update(dt)
    local speed = if input.down("space") or input.pad_down("a") then 4 else 1
    cube:rotate_y(dt * speed)
end
```

Примеры в репозитории (см. [examples/README.md](examples/README.md); агентам: `spark api search <слово>`, `spark mcp`, `spark doctor`):

```
target/release/spark examples/2d                 # Проведите воздушного змея сквозь три кольца
target/release/spark examples/3d                 # Доставьте посылку по канатной дороге
target/release/spark examples/games/owl-shift    # Спланируйте перелёты совы по крышам
target/release/spark examples/games/moonwake     # Направьте журавлика к колокольчикам
cargo run --locked -p hello                      # Игра на Rust: зажгите пять фонарей одной клавишей
```

## Как работать с ИИ-агентом

1. `spark new mygame` и открыть папку в своём агенте.
2. Описать игру. Агент начинает с `AGENTS.md` и короткого руководства внутри папки игры, затем ищет нужный API.
   См. [оглавление документации](docs/README.md). По MCP `spark mcp` отдаёт все инструменты, нужные для этого цикла:
   [docs/MCP.md](docs/MCP.md) описывает каждый с аргументами и рабочим вызовом. Ошибки, которые стоят агенту больше
   всего времени, и команда, которая каждую из них показывает, — в [docs/PITFALLS.md](docs/PITFALLS.md).
3. Он сам проверяет себя: `spark check . --json` (ошибки как `file:line`), `spark test .` (сценарные тесты: сначала
   воспроизвести баг, потом чинить) и `spark . --headless --frames 120 --screenshot shot.png` — и смотрит на картинку.
   Редакторы с luau-lsp проверяют типы по `docs/spark.d.luau`.
4. Ты играешь через `spark .` — сохранение перезагружает игру.
5. `spark build .` — и у тебя один `.exe`, который можно скинуть друзьям или залить на itch.io.

После обновления движка `spark docs mygame` обновит справку по API внутри игры.

## Командная строка

`spark --help` печатает этот обзор со всеми флагами. Запуск, разработка, сборка:

```
spark path/to/game [флаги]              запустить игру (папка с main.luau или файл .luau)
spark editor [path/to/game]             открыть Spark Editor (игру или экран приветствия)
spark new path/to/game                  новая игра в рекомендуемой структуре: main.luau, src/, assets/, game.toml, AGENTS.md, docs/
      [--template NAME]   шаблон (по умолчанию 3d)
spark docs path/to/game                 записать справку по API + AGENTS.md (для ИИ-агентов) в игру
spark serve path/to/game [--port N] [--public]   запустить игру выделенным сервером (без окна и GPU)
spark build path/to/game [--out DIR] [--loose] [--no-zip] [--json]   один исполняемый файл, всё внутри (+ .zip / .tar.gz)
      [--app] [--skip-check] [--allow-broken] [--check-frames N]     .app для macOS; упаковать без проверки; упаковать с ошибками; проверить N кадров
spark build --web path/to/game [--out DIR] [--json]   экспериментальный экспорт под WebGPU: папка для раздачи по HTTP (нужен исходник движка)
```

Проверка и измерения:

```
spark check path/to/game [--frames N] [--seed N] [--json] [--replay FILE] [--types]   ошибки в скриптах без окна и GPU
spark bake-gi path/to/game --out assets/rooms.sparkgi [--frames N] [--json]   заранее рассчитать освещение неподвижных сеток на CPU
spark test path/to/game [NAME...] [--update] [--json] [--max-time SECONDS]   сценарные тесты (tests/*.luau), снимки в tests/snapshots/
spark diagnose path/to/game [--frames N] [--seed N] [--input FILE] [--size WxH] [--object NAME] [--json]   почему объект невидим, стоит или сломан (коды SPK-)
spark profile path/to/game [--frames N] [--json]   время CPU по системам за headless-запуск (по умолчанию 60 кадров)
spark bench path/to/game [--frames N] [--size WxH] [--json]   время кадра на многих кадрах, p50 / p95 / p99 / max
spark golden path/to/game [--update] [--tolerance T] [--json]   сравнить рендер с tests/golden.png
spark diff a.png b.png [--tolerance T] [--out diff.png] [--json]   сравнить две картинки
```

Посмотреть на запуск:

```
spark screenshot path/to/game [--frames N] [--size WxH] [--seed N] [--input FILE] [--out FILE] [--json] [--replay FILE]   отрендерить PNG без окна
spark inspect path/to/game [--frames N] [--seed N] [--input FILE] [--size WxH] [--screenshot FILE] [--json] [--replay FILE]   выгрузить сцену после N кадров
spark map path/to/game [--frames N] [--summary] [--json]   сцена для агента: объекты по ролям, скрипты, префабы
spark logs path/to/game [--tail N] [--json]   что записал последний запуск: error.log и другие *.log, от новых к старым
spark state-diff a.json b.json [--json]   что изменилось между двумя отчётами "spark inspect --json" (код выхода 1, если отличаются)
spark replay record path/to/game --out FILE [--frames N] [--seed N] [--size WxH] [--input FILE] [--screenshot FILE] [--fixed-dt S] [--json]
spark replay verify FILE [--game DIR] [--json]   повторить запуск и сравнить хеши состояния и картинки (0 — воспроизведено, 1 — отличается, 2 — это не файл повтора)
```

Справка и поддержка файлов в актуальном состоянии:

```
spark api search <слова> | show <имя> | list [--json]   поиск по API Luau
spark schema [--json]                   машиночитаемый контракт: компоненты (тип, единица, по умолчанию), события, глобальные функции
spark doctor [path/to/game] [--json]    проверить машину (GPU, редактор, luau-lsp) и документацию игры
spark migrate <путь>... [--check] [--json]   привести файлы .scene / .prefab (или папку с ними) к текущему формату
spark world split <сцена> [--cell МЕТРЫ] [--out ПАПКА] [--json]   разбить сцену на cell_X_Z.scene + world.toml
spark assets [path/to/game] [--update] [--check] [--json]   id ассетов, SHA-256, кто что использует, битые ссылки
spark import [path/to/game] [--bc3 | --bc7] [--bc5 | --no-bc5] [--lod] [--force | --check] [--json]   офлайн-подготовка текстур и glTF
```

Пакеты, агенты, лицензии:

```
spark add <имя> --path DIR | --git URL   добавить пакет (общий код Luau) в packages/; require("@pkg/<имя>")
spark remove <имя>                        удалить пакет
spark install [--locked | --recover]      разложить пакеты из game.toml или восстановить, не обновляя источник
spark packages [--json]                   список пакетов и совпадают ли они со spark.lock
spark mcp                                 сервер Model Context Protocol (stdio) для ИИ-агентов
spark licenses                            уведомления о сторонних лицензиях
spark update [NAME]                       обновить пакеты проекта
spark update --self [version]                    самообновление отключено в предварительной версии; ставь релиз вручную
spark --version
```

`spark <команда> --help` печатает использование одной команды (`new`, `docs`, `api`, `migrate`, `update`).

`spark = "1.0"` в `game.toml` игры — версия движка, под которую она сделана; при другой мажорной версии
или если движок старше, чем просит игра, движок предупредит и подскажет, что делать (`spark check` пишет это
в разделе `notes`, `spark doctor` тоже сообщает).

Флаги любой игры: `--headless`, `--frames N`, `--screenshot PATH`, `--screenshot-every N`, `--dump-scene`,
`--dump-scene-json PATH`, `--input FILE`, `--bench` (время кадров как JSON при выходе), `--timeout S`, `--size WxH`,
`--fixed-dt S`, `--max-fps N`, `--mute`, `--seed N`, `--no-vsync`, `--splash` / `--no-splash`, `--fullscreen`,
`--windowed`, `--serve` (выделенный сервер: без окна, GPU и звука; вместе с `--port N`, `--public`),
`--devtools ADDR` (ставит Spark Editor), `--licenses`, `--help`.
В окне: F1 — отладочный оверлей, F12 — скриншот, F11 / Alt+Enter — полный экран. Переменные окружения: `RUST_LOG=debug`, `WGPU_BACKEND=dx12|vulkan|metal`.
Коды выхода: 0 — штатное завершение (quit, закрытие окна, `--frames`), 1 — ошибка или `--timeout`, 2 — неверные флаги, 124 — зависший кадр, убитый сторожевым таймером.

## Архитектура

| Крейт | Роль |
|---|---|
| `spark` | фасад: `App`, prelude, реэкспорты — его подключать из Rust |
| `spark-core` | данные мира без GPU: сцена, ассеты, материалы, небо, состояние UI-виджетов, ввод, время, события, планировщик, очередь звука, виртуальная файловая система, WGSL-прелюдии шейдеров |
| `spark-render` | рендер на wgpu: шейдеры поверхностей и пост-процесса, PBR, небо, встроенные пост-эффекты, 2D-канва, окно и headless, скриншоты. Модули: `renderer` (API, поверхность, восстановление), `init`, `assets`, `scene`, `lighting` (тени), `scene_target`, `post`, `canvas`, `shaders`, `capture` |
| `spark-window` | окно и ввод через winit, геймпады (gilrs) |
| `spark-audio` | звук на kira |
| `spark-physics` | физика на rapier3d |
| `spark-script` | Luau API, модули, горячая перезагрузка (`ScriptGame`), рантайм сценарных тестов `spark test` |
| `spark-scene` | файлы `.scene` / `.prefab`: чтение, каноническая запись, префабы с переопределениями, миграции |
| `spark-reflect`, `spark-reflect-derive` | реестр типов: на нём построены инспектор, файлы сцен, команды и генерируемая документация |
| `spark-api` | реестр Luau API: читает `docs/spark.d.luau`, генерирует справку, `api.json`, `llms.txt`, поиск |
| `spark-discord` | Discord Rich Presence через локальный IPC в отдельном потоке (опциональная фича `discord` у `spark-script`, включена по умолчанию) |
| `spark-project` | проекты игр, общие для CLI и редактора: манифест `game.toml`, определение «это игра Spark?», шаблоны `spark new` и документация, которая кладётся в каждую игру |
| `spark-devtools` | живая связь запущенной игры со Spark Editor: JSON-строки по TCP на localhost, версионируемый протокол |
| `spark-editor` | Spark Editor, исполняемый файл `spark-editor` (egui / eframe; Rust 1.95+) |
| `spark-cli` | исполняемый файл `spark`: всё из раздела «Командная строка» и MCP-сервер |

Подробнее: [docs/dev/ARCHITECTURE.md](docs/dev/ARCHITECTURE.md). Планы и известные проблемы: [дорожная карта](docs/dev/ROADMAP.md).

Соглашения: Y вверх, правая система координат, 1 единица = 1 метр, объекты смотрят вдоль -Z, радианы (FOV в градусах),
цвета в sRGB.

## Статус

Предварительная сборка для Windows сообщает версию движка **1.0.0** (`spark --version`). Гарантия совместимости
стабильной версии 1.x не распространяется на исправления ранних сборок. До замены определений Luau
[сравни их с новыми](docs/migration/LUAU_PREVIEW_MIGRATION.md). Команда `spark docs .` обновляет
справку по API и создаёт `AGENTS.md`, только если его нет. Инструкции проекта сохраняются.
При несовпадении версии в `game.toml` команда `spark check` сообщает об этом в разделе `notes`;
`spark doctor` тоже показывает предупреждение.

Предварительный выпуск рассчитан на Windows 10/11 x64. Проверка Linux на реальном оборудовании ещё
не завершена, macOS отложена. См. [платформы](#платформы) и [XPLAT-01](docs/dev/ROADMAP.md#open-risks).

## Лицензия

[Mozilla Public License 2.0](LICENSE). Spark можно использовать в любых проектах, включая закрытые и коммерческие
игры; изменения в файлах самого движка должны оставаться открытыми под MPL. Код и ассеты твоей игры остаются твоими.

Встроенный шрифт: Noto Sans, [SIL Open Font License](crates/spark-ui/assets/fonts/OFL.txt).

Уведомления о сторонних лицензиях лежат в [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md); они поставляются с релизами и с каждым результатом `spark build`; `spark licenses` и `игра --licenses` выводят их. Происхождение ассетов: [ASSETS.md](ASSETS.md).

---

<p align="center">Developed by <b>Acelate</b>, specially for AI &middot; <a href="https://acelate.com/spark">acelate.com/spark</a></p>
