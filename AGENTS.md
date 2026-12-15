# Spark — с чего начать

Spark — игровой движок на Rust (wgpu) со скриптами на Luau. Игра — это папка с `main.luau`, сценами `.scene` и
`assets/`; движок — это этот репозиторий.

**Тебя попросили сделать игру?** Читай только `docs/AI_GUIDE.md` (5 минут) и работай циклом:

```sh
spark new mygame --template 3d     # или 2d, platformer, fps ... (spark --help)
spark check mygame --json          # компиляция + 60 кадров headless
spark test mygame --json           # сценарии из tests/*.luau
spark screenshot mygame --out shot.png   # посмотри картинку
spark diagnose mygame --why --object Hero --json   # почему объект не виден / не двигается
```

Нет команды `spark`? Собери её из репозитория: `cargo install --path crates/spark-cli --locked`.

API ищи командой `spark api search <слово>` / `spark api show <имя>`, а не по памяти. Остальные файлы в `docs/`
открывай, только когда AI_GUIDE на них сошлётся. `docs/dev/` — про разработку движка, для игры не нужен.

**Тебя попросили менять сам движок?** Правила ниже.

# Spark — правила для разработки движка

- Язык: Rust + wgpu + Luau. Общайся кратко и по делу.
- Работай напрямую, без армии субагентов (субагент — максимум 1 и только если реально нужен поиск по большой базе).
- Ориентируйся на реальный код, `docs/dev/ARCHITECTURE.md` и `docs/dev/ROADMAP.md`.
- Не плоди `.md`-дневники и статусы: правь документацию только если изменился публичный API, CLI/MCP или архитектура.

## Инварианты перед коммитом
1. `cargo fmt --all -- --check` и `cargo clippy --workspace --all-targets -- -D warnings` — 0 ошибок.
2. Запускай таргетные тесты изменённых крейтов (`cargo test -p <crate>`), в конце задачи — `python tools/verify.py --quick --jobs 2`.
3. Никогда не ослабляй существующие тесты и пороги под баг — чини код.
4. Новые коды ошибок `SPK-*` регистрируй в `crates/spark-api/src/codes.rs`: сначала номера по возрастанию, затем мнемоники по алфавиту. Проверь код и подсказку в `spark schema --json` свежей сборки и добавь регрессионный тест там, где возникает ошибка.
5. 1 задача = 1 чистый логический коммит (код + тесты + нужные доки вместе).

## Правила кода и API
- Публичный Luau API и `game.toml` не ломать без записи в `CHANGELOG.md` и deprecation.
- Меняешь биндинг — обнови `docs/spark.d.luau` и описание в `docs/api/_guide.md`. Не правь сгенерированный `docs/SPARK_API.md` вручную: задай `SPARK_BLESS=1` только для `cargo test --locked -p spark-api --lib generated_files_are_current` и проверь изменения.
- Не добавлять второй скриптовый язык, вторую UI-систему или вторую систему ввода.
- `spark-core` не знает про GPU, окно, звук и Luau VM. Ошибки, VFS, числа из Luau — см. `CONTRIBUTING.md`.
- Тесты: баг-фикс = один тест, падающий до фикса; фича = тесты публичного поведения + один сценарий «как в игре».
- Не собирай два cargo-билда параллельно: на 16 GiB машина падает с `os error 1455`.

## Где что
| Нужно | Файл |
|---|---|
| Как устроен движок | `docs/dev/ARCHITECTURE.md`, `docs/dev/adr/` |
| Ограничения и риски | [Лимиты](docs/dev/ARCHITECTURE.md#hard-limits), [риски](docs/dev/ROADMAP.md#open-risks) |
| Что делать дальше | `docs/dev/ROADMAP.md` |
| Полный релизный гейт | `python tools/verify.py --snapshot`, `docs/dev/RELEASING.md` |
