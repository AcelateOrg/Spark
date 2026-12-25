<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/spark-logo-white.png">
    <img src="docs/assets/spark-logo-dark.png" alt="Spark" width="280">
  </picture>
</h1>

<p align="center">
  <a href="README.md">English</a> ·
  <a href="#установка-из-архива">Установка</a> ·
  <a href="#сборка-из-исходников">Сборка из исходников</a> ·
  <a href="docs/README.md">Документация</a> ·
  <a href="examples/README.md">Примеры</a>
</p>

**Spark создан для разработки 2D- и 3D-игр на ПК.** Движок написан на Rust.
Пишите игровую логику на Luau, собирайте уровни в Spark Editor и упаковывайте
игру вместе с ресурсами в один исполняемый файл. Игрокам не нужно
устанавливать ни Spark, ни Rust.

- **Уровни в Git.** Сцены и префабы хранятся в
  [текстовых файлах](docs/SCENE_FORMAT.md). В истории изменений видно,
  какой объект переместили и какие его свойства поменялись.
  В [редакторе](crates/spark-editor/README.md) можно поставить игру на паузу
  и разобрать движение объекта по кадрам.
- **Редактирование 2D-уровней.** Нарисуйте платформу
  на карте Tiled в формате JSON и попробуйте на неё запрыгнуть прямо в редакторе.
  [Столкновения и соединения тел](docs/api/physics-2d.md) в 2D работают
  независимо от физики в 3D.
- **Подгрузка 3D-мира.** Загружайте [ближайшие участки](docs/api/world-streaming.md)
  по мере движения камеры. Импортируйте [модели glTF с анимацией](docs/api/animation.md)
  и PBR-материалами. Рендерер на wgpu поддерживает динамические тени,
  трассировку лучей на видеокартах с ray queries, модели из миллионов
  треугольников и [шейдеры на WGSL](docs/SPARK_SHADERS.md).
- **Игра по сети.** [Сетевые игры](docs/api/networking.md) синхронизируют объекты
  через зашифрованные соединения. Друзья могут подключиться к хосту
  за домашним роутером.
- **Правки на ходу.** Сохраните шейдер или модуль Luau, который возвращает
  таблицу, и [изменения появятся в запущенной игре](docs/api/game-structure.md).
  Сохранение `main.luau` перезапускает игру.
- **Работа из терминала.** В каждом новом проекте есть описания типов Luau
  и справочник API. Команда `spark api search camera` работает без интернета.
  Сцену можно посмотреть в JSON, а к тем же инструментам
  [подключить ИИ-агента](docs/MCP.md).

**Spark 1.0.2 Preview.** [Что нового](CHANGELOG.md). Основная платформа: Windows 10/11 x64
(Vulkan и Direct3D 12). Версия для Linux x64 (Vulkan) подходит для разработки.
Графику, звук и ввод ещё нужно проверить на реальном оборудовании.
Версия для macOS (Apple Silicon, Metal) собирается из тех же исходников, её тоже
нужно проверить на реальном Mac. Игры работают и в [браузерах с WebGPU](docs/api/save-misc.md#web).

## Первая сцена

Если Spark ещё не установлен, [соберите его из исходников](#сборка-из-исходников).
Поместите `spark` и `spark-editor` в одну папку и добавьте её в `PATH`.
Создайте проект и откройте его уровень:

```sh
spark new spin --template 3d
spark editor spin/scenes/main.scene
```

1. Нажмите **F5**. Оранжевый ящик начнёт вращаться. Остановите игру
   сочетанием **Shift+F5**.
2. Выберите **Crate**. В инспекторе измените параметр скрипта `speed`
   с `1.0` на `-2.0`. Сохраните сцену (**Ctrl+S**) и снова нажмите **F5**.
3. Теперь ящик вращается вдвое быстрее и в другую сторону. Откройте
   `spin/src/spinner.luau`, чтобы увидеть, как скрипт читает скорость из сцены:

```lua
function Spinner:update(dt)
    self.object:rotate_y(self.speed * dt)
end
```

Ещё раз нажмите **Shift+F5**. В том же терминале запустите игру в отдельном
окне. Закройте его, чтобы выполнить две оставшиеся команды.

```sh
spark spin
spark check spin
spark build spin
```

По умолчанию `spark check` запускает игру на 60 кадров без окна.
Команда `spark map spin --json` покажет новое значение `speed` в сохранённой сцене.

После сборки в `spin/dist/` появятся исполняемый файл и архив. Собирайте
игру на Windows, чтобы получить `spin.exe` и `spin.zip`, или на Linux,
чтобы получить `spin` и `spin.tar.gz`.
Команда `spark build spin --for linux` делает сборку для другой системы,
а `spark build --web spin` создаёт папку для сайта.

`spark new mygame` создаёт сцену с кубом на площадке. Для 2D используйте `spark new mygame --template 2d`.
Все шаблоны покажет команда `spark new --list-templates`.

## Установка

Скачайте [Spark Editor для своей системы](https://github.com/AcelateOrg/Spark/releases).

- **Windows x64** — запустите `Spark-Editor-x64.msi` с правами администратора. Редактор появится в меню «Пуск». Удалить его можно через «Установленные приложения».
- **Ubuntu 22.04+ x64 (экспериментально)** — выполните `sudo apt install ./spark-editor_amd64.deb`. Запускайте редактор из меню приложений. Для удаления выполните `sudo apt remove spark-editor`.
- **macOS на Apple Silicon (экспериментально)** — откройте `Spark-Editor-arm64.dmg` и перетащите **Spark Editor** в «Программы». Приложение не заверено Apple: первый запуск разрешите в системных настройках, в разделе «Конфиденциальность и безопасность».

Откройте новый терминал и проверьте `spark --version`. Если запускается старая переносимая версия, уберите её каталог из PATH. У предварительных сборок нет цифровой подписи.

### Установка из архива

Если у вас есть доверенный архив движка, используйте его. Если в загрузке
есть примеры или отчёты, нужен **внутренний** архив движка. Перед распаковкой
сверьте SHA-256 со значением из доверенного источника. На Windows выполните
`Get-FileHash -LiteralPath .\spark-windows-x64.zip -Algorithm SHA256`,
на Linux — `sha256sum spark-linux-x64.tar.gz`. Остановитесь, если контрольная
сумма неизвестна или не совпадает. SHA-256 сверяет байты, но не заменяет подпись.

Извлеките установщик из проверенного архива и положите рядом с архивом.
При установке из локального файла сами установщики **не сверяют SHA-256**.

**Windows PowerShell**

```powershell
$env:SPARK_ZIP = (Resolve-Path -LiteralPath '.\spark-windows-x64.zip').Path
.\install.ps1
```

**Linux**

```sh
SPARK_ARCHIVE="$PWD/spark-linux-x64.tar.gz" sh ./install.sh
```

Укажите `SPARK_BIN`, чтобы выбрать другую папку. При `SPARK_NO_PATH=1`
установщик не меняет PATH пользователя Windows, а на Linux не печатает
подсказку про PATH. После установки проверьте `spark --version --json`
и `spark editor --version --json`. Если доверенного архива нет, соберите
движок из исходников.

## Сборка из исходников

Клонируйте репозиторий или скачайте ZIP нужной ветки и распакуйте его.
Установите [rustup](https://rustup.rs) и перейдите в корень репозитория.
Cargo будет использовать [версию Rust из проекта](rust-toolchain.toml).

**Windows:** установите Visual Studio Build Tools с компонентами
**«Разработка классических приложений на C++»**, MSVC для x64 и Windows SDK.
Откройте Developer PowerShell.

**Linux:** для запуска нужны сеанс X11 или Wayland и драйвер Vulkan.

<details>
<summary>Пакеты для сборки на Linux</summary>

Debian / Ubuntu:

```sh
sudo apt install build-essential pkg-config \
  libasound2-dev libudev-dev libxkbcommon-dev \
  libdbus-1-dev libwayland-dev libffi-dev
```

Fedora:

```sh
sudo dnf install gcc-c++ pkgconf-pkg-config \
  alsa-lib-devel systemd-devel libxkbcommon-devel \
  dbus-devel wayland-devel libffi-devel
```

</details>

Соберите обе программы из одной копии репозитория:

```sh
cargo build --locked --release -p spark-cli -p spark-editor
```

Добавьте папку с программами в `PATH` текущего терминала и
[откройте первую сцену](#первая-сцена).

```powershell
# Windows PowerShell
$env:Path = "$PWD\target\release;$env:Path"
```

```sh
# Linux
export PATH="$PWD/target/release:$PATH"
```

Если окно игры не открывается, команда `spark doctor` покажет, какую
видеокарту и какой графический API нашёл движок.

## Стартовые проекты

[Четыре шаблона](examples/README.md) доступны через редактор и CLI. Попробуйте `spark examples/3d` или `spark examples/app`.

## Документация

- **Разработка игр:** [API Luau](docs/SPARK_API.md), [рецепты](docs/GAME_RECIPES.md),
  [частые ошибки](docs/PITFALLS.md) и [руководство для ИИ-агента](docs/AI_GUIDE.md).
- **Обновление:** [сравните описания типов Luau](docs/migration/LUAU_PREVIEW_MIGRATION.md)
  перед запуском `spark docs .` в папке игры. Команда `spark update` обновляет
  только пакеты проекта. Самообновление движка в Preview отключено.
- **Работа над движком:** [как внести вклад](CONTRIBUTING.md),
  [архитектура](docs/dev/ARCHITECTURE.md), [планы](docs/dev/ROADMAP.md)
  и [подготовка релиза](docs/dev/RELEASING.md).

## Лицензия и авторы

Spark разрабатывают [Acelate](https://acelate.com/spark) и участники проекта.
Движок распространяется по [Mozilla Public License 2.0](LICENSE).
См. [лицензии зависимостей](THIRD_PARTY_LICENSES.md),
[источники ресурсов](ASSETS.md) и [лицензию Noto Sans](crates/spark-ui/assets/fonts/OFL.txt).
