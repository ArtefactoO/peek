# peek

peek строит карту кода и проверяет документацию, архитектуру, интерфейс, локализацию и наличие навыков для AI-агентов. Он индексирует Go, TypeScript, TSX, Python и Rust, читает миграции SQL, OpenAPI JSON и ADR.

## Подключение

```sh
mkdir -p scripts
curl -fsSL https://raw.githubusercontent.com/ArtefactoO/peek/v0.2.0/wrapper/peek -o scripts/peek
chmod +x scripts/peek
./scripts/peek init
./scripts/peek sync
./scripts/peek audit
```

Обертка скачивает бинарник под вашу систему, сверяет SHA-256 архива с `SHA256SUMS.txt` и хранит бинарник в `${XDG_CACHE_HOME:-$HOME/.cache}/peek/`. Для запуска нужны Git и стандартные утилиты оболочки. Для первой загрузки также нужен curl. Версию можно задать через `PEEK_VERSION`.

`init` создает `.peek.toml`, инструкции для агентов, файлы Stop-хуков и [карту кода](docs/CODEMAP.md). Команда также распознает каталоги `dev-mock` и настройки onboarding-туров. Проверьте конфигурацию перед добавлением файлов в Git.

Бинарник можно собрать из исходников.

```sh
cargo build --release --locked
./target/release/peek --help
```

## Команды

| Команда | Действие |
| --- | --- |
| `peek status [--base <ref>] [--format text\|json]` | Показывает изменения Git, применимые инструкции и следующий шаг. |
| `peek codemap [--check]` | Создает или проверяет карту кода. |
| `peek check [--fix] [--base <ref>]` | Проверяет карту и запускает правила из конфигурации. С `--fix` обновляет карту. |
| `peek sync [--base <ref>] [--ratchet]` | Обновляет карту и запускает проверки. С `--ratchet` уменьшает индивидуальные лимиты размера файлов. |
| `peek doc-lint` | Проверяет ссылки, пути, якоря, ссылки на номера строк и лимиты AGENTS.md. |
| `peek arch-lint [--base <ref>]` | Проверяет архитектурные правила. |
| `peek summary --report <путь>` | Читает краткую сводку из сохраненного JSON-отчета. |
| `peek ratchet [--check]` | Ужесточает лимиты размера файлов. С `--check` сообщает о возможных правках и выходит с ненулевым кодом. |
| `peek audit` | Показывает пробелы в настройке CI, хуков, инструкций и архитектурных правил. |
| `peek impact [--base <ref>] [--brief]` | Показывает измененные модули и их потребителей. С `--brief` формирует отчет для ревью. |
| `peek impact --affected [--affected-format raw\|go\|vitest\|pytest]` | Печатает пути затронутых тестовых целей. |
| `peek symbols <query>` | Ищет символы по имени. |
| `peek doctor` | Проверяет инструменты и навыки из конфигурации. |

## Состояние проекта

```sh
peek status
peek status --base main --format json
```

`status` ищет ближайшую `.peek.toml` от текущего каталога до корня Git. Глобальный
`--config` указывает файл явно, а его каталог задает корень проекта и область
выборки. В Git-репозитории без настройки команда показывает локальные сведения и
предлагает `peek init`. Для отсутствующего явно указанного файла и поврежденной
конфигурации команда возвращает ошибку.

Без `--base` выборка состоит из локальных изменений. С `--base` peek разрешает
ревизию локально и добавляет пути из сравнения общего предка с `HEAD`.
Изменения только на стороне базы в выборку не входят. Переименование
представлено старым и новым путем. В текстовом выводе показаны до трех путей
из каждого списка и число оставшихся. Длинные пути сокращаются.

JSON содержит один объект со `schema_version: 1` и `status: "ok"`. Поля
`project` и `head` содержат имя, абсолютный корень проекта, имя файла настройки,
ветку и SHA. `project.config` равен `null` без настройки, `head.branch` при
detached HEAD, `head.sha` до первого коммита. `working_tree.clean` относится
только к локальному состоянию в выбранном проекте. Списки `staged`, `unstaged`,
`untracked` и `conflicts` в `working_tree`, а также `committed` и `affected`
имеют поля `count` и `paths`. Пути отсортированы, заданы относительно корня
проекта и встречаются в `affected` по одному разу. Поле `base` содержит
`requested`, `sha` и `merge_base`. Без параметра `--base` поля `base` и
`committed` равны `null`.

`instructions` содержит пути существующих обычных файлов `AGENTS.md` от корня
проекта к каталогам затронутых путей. На чистом дереве без затронутых путей
проверяется корневой `AGENTS.md`. `next_step` содержит код действия `action`
и подсказку `message`. `readiness` имеет значение `"unknown"`: команда
собирает сведения без запуска проверок. Нулевой код означает успешный сбор.
Ошибки сбора, включая недоступную локальную базу или общего предка, дают
ненулевой код и JSON-объект со `schema_version: 1`, `status: "error"` и
`error.message`.

Команда читает рабочее дерево и локальную историю Git без загрузки объектов
и построения карты кода. Рабочие файлы и содержимое индекса сохраняются.
В режиме split index Git может обновлять время модификации файла
`sharedindex.*`. Учитываются staged и committed изменения
ссылок на подмодули. Содержимое рабочих деревьев подмодулей и их локальные HEAD
не проверяются. Внешние фильтры Git отключены, поэтому локальный статус файлов
с таким фильтром может отличаться от обычного `git status`. Симлинки в пути к
настройке запрещены, а симлинки на инструкции пропускаются. Пути должны быть
представимы в UTF-8.

## Политика UI

```toml
[ui_policy]
enabled = true
include = ["src/**/*.tsx", "src/**/*.ts"]
exclude = ["**/*.test.tsx", "**/*.spec.tsx"]
forbid_packages = ["antd", "@mui/material"]
forbid_raw_elements = ["select", "dialog"]
forbid_savebar_with_manual_actions = true
forbid_button_in_column_def = true
forbid_delete_in_drawer_footer = true
severity = "error"
max_violations = 0
# policy_file = "ui-policy.json"
# standards_dir_env = "PEEK_STANDARDS_DIR"
```

`check` и `sync` ищут импорты пакетов и их подпутей, запрещенные JSX-теги, ручные действия submit и cancel в файле с `SaveBar`, текстовые `Button` в рендерах ячеек и действия delete или remove в `DrawerFooter` или свойстве `footer` у `Drawer`. Комментарий `// ui-ok: причина` или `{/* ui-ok: причина */}` на той же или предыдущей строке разрешает исключение.

Опциональный JSON-файл содержит те же списки запретов и булевы правила, а также `allowed_ui_packages` для исключений из запретов импорта. Списки из файла и TOML объединяются. Явное булево значение в TOML имеет приоритет. Если относительного файла нет в репозитории, peek ищет его в каталоге из переменной `standards_dir_env`. Можно задать переменную на уровне конфигурации для обеих проверок или в секции каждой проверки.

Без `max_violations` статус находок задает `severity`. С бюджетом допустимое число находок попадает в сводку, а превышение приводит к ошибке даже при `severity = "warn"`.

## Каскад CSS

```toml
[arch_lint.css_cascade]
enabled = true
entry_files = ["src/index.css"]
required_layer_order = ["theme", "base", "platform-ui", "components", "utilities"]
forbid_data_slot_overrides = true
allow_data_slot_files = ["src/styles/overrides.css"]

[[arch_lint.css_cascade.required_layer_imports]]
package = "@example/ui/styles.css"
layer = "platform-ui"
```

В каждом входном файле первые объявления и импорты обязательных слоев верхнего уровня должны идти в указанном порядке. Дополнительные слои могут стоять между обязательными. Каждый обязательный импорт с `layer(...)` должен встречаться хотя бы в одном входном файле. Размещайте импорты до блоков стилей и остальных правил, кроме простых деклараций `@layer` и `@charset`. Для исключения отдельного селектора с атрибутом `data-slot` добавьте `/* ui-slot-ok: причина */` на той же или предыдущей строке. Проверка селекторов учитывает исключения карты кода и Git.

## Локализация

```toml
[i18n_lint]
enabled = true
check_key_symmetry = true
check_placeholders = true
forbid_cyrillic_locales = ["uz", "en"]
typography_preset = "ru-basic"
glossary_file = "glossary.toml"
standards_dir_env = "PEEK_STANDARDS_DIR"
severity = "error"
ignore_keys = ["example.literal"]

[i18n_lint.locales]
ru = "src/i18n/ru.ts"
en = "src/i18n/en.json"
uz = "src/i18n/uz.js"
```

Словарь может быть плоским или вложенным JSON-объектом либо экспортируемым объектным литералом в TypeScript или JavaScript. Ключи вложенных объектов проверяются в виде `section.key`. Сверяются наборы ключей и имен плейсхолдеров `{{name}}` и `{name}`. Пресет `ru-basic` отмечает двойные пробелы между словами и пробел перед знаком препинания в русских строках.

Глоссарий читается из указанного файла. Для относительного пути локальный файл имеет приоритет над каталогом из переменной окружения. Если файл указан, peek сообщает об ошибке чтения с настроенной серьезностью. `terms` сверяет целые слова или фразы без учета регистра, а `rules` применяет регулярное выражение. Без `locales` правило действует для всех языков.

```toml
[[terms]]
forbid = "сабмит"
prefer = "отправить"
locales = ["ru"]
note = "Используйте привычный глагол"

[[rules]]
pattern = '(?i)\bdev-mock\b'
message = "Уберите техническое имя из текста"
locales = ["ru", "en", "uz"]
```

Исключения задаются через точные ключи в `ignore_keys` или комментарий `// i18n-ok: причина` рядом со строкой в TypeScript или JavaScript.

## Заметки к выпуску

```toml
[release_notes]
path = "src/release-notes.json"
locales = ["ru", "en"]
require_on_change = true
ignore_paths = ["docs/**"]
missing_behavior = "warn"
max_new_entries_per_branch = 1
forbid_terms = ["dev-mock", "Mock SSO"]
```

Файл содержит JSON-массив записей с уникальным `id` в kebab-case, датой `YYYY-MM-DD` и необязательной версией. Для каждого языка укажите непустой текст. В одной записи используйте одинаковую форму для всех языков. Поддерживаются строки, массивы строк и объекты с полями `title`, `description` и `items`.

`require_on_change` требует новый ID и новый текст, если меняются файлы вне `ignore_paths`, карты и самих заметок. `max_new_entries_per_branch` ограничивает число новых ID относительно `--base` или HEAD даже при `require_on_change = false`. Этот лимит применяется при наличии Git-базы. `forbid_terms` ищет подстроки без учета регистра во всех настроенных языках.

## Навыки агента

```toml
[skills]
required = ["dual-agent-delivery", "ponytail", "git-change-delivery"]
dirs = []
strict = false
```

`doctor` печатает статус каждого навыка и путь найденного файла `SKILL.md`. `check`, `sync` и Stop-хуки добавляют сводку. С `strict = true` отсутствие навыка приводит к ошибке. По умолчанию поиск идет по `.agents/skills`, `~/.agents/skills`, `~/.codex/skills`, `~/.claude/skills`, `~/.gemini/config/skills` и `$CODEX_HOME/skills` при заданной переменной. Непустой список `dirs` задает собственные каталоги. Имена навыков указываются одним компонентом пути.

## Карта и другие проверки

- `codemap` задает корни исходников, исключения, вывод, OpenAPI, миграции, ADR и другие источники карты. `sync` сохраняет рукописный файл карты и карту с заголовком repokit. Если у карты repokit совпадает тело, `check` сообщает о необходимости миграции. При расхождении тела `audit` и Stop-хуки отмечают это отдельно. Для явной замены запустите `peek codemap`.
- `doc_lint` проверяет пути, ссылки, якоря и размер инструкций. Для намеренной ссылки с номером строки добавьте `<!-- ref-line-ok -->`.
- `arch_lint.rules` проверяет границы импорта и регулярные выражения. Секция `arch_lint` также настраивает циклы зависимостей, размер файлов, дубли, комментарии, примеры переменных окружения, SQL-миграции, задержки в тестах, проверку секретов, React Query, синхронизацию enum и защиту маршрутов.
- `onboarding_tours` сверяет literal-цели `data-tour` и селекторы из конфигурации туров. `prop_names` добавляет свойства компонентов, `allow_missing` и `allow_unused` задают исключения, `message_paths` выбирает строки интерфейса для проверки. `[[onboarding_tours.helpers]]` извлекает ID из вызовов функций по `arg` или `variadic_from` с заданным префиксом или суффиксом.
- `only_changed = true` включает проверки по измененным файлам или строкам там, где правило поддерживает этот режим. `--base` включает изменения в коммитах после общей базы. У заметок к выпуску сравнение ID и текста идет с указанной ревизией.

Примеры настроек для [Go и React](examples/go-ts.toml), [FastAPI и React Native](examples/python-tsx.toml) и [Rust и TypeScript](examples/rust-ts.toml).

`audit` учитывает точные относительные пути в `package.json` для прямого запуска
файла (`./script.ts`, `node ./script.mjs`, `tsx ./script.ts`) и конфигурации
Vite (`vite preview --config ./vite.config.ts`). Путь считается от каталога
манифеста. Прямой вызов `node` может передавать параметры вроде `--port "$PORT"`
после пути к скрипту. Для оберток, цепочек команд и вычисляемых путей укажите каталог
модуля явно в `audit.allow_orphan_modules`.

## Git и агенты

`peek install-hooks` создает `.githooks/pre-commit` и задает `core.hooksPath`. Хук использует исполняемый `scripts/peek` или бинарник из `PATH`. С `--sync` он обновляет карту по рабочим файлам и добавляет ее в индекс после всех проверок. При частичном добавлении изменений используйте обычный режим проверки.

`init` подключает Stop-хуки для Antigravity, Claude Code и Codex. Команда `peek hook-stop --format agy|claude|codex --sync` обновляет сгенерированную карту и проверяет измененный рабочий каталог. Ошибки блокируют завершение в Claude Code и Codex. Antigravity получает замечания в ответе `continue`. При корректном формате хук всегда возвращает один JSON-объект и код 0. Решение передается в JSON.

Для merge driver добавьте в `.gitattributes` строку

```gitattributes
docs/CODEMAP.md merge=peek-codemap
```

```sh
git config merge.peek-codemap.driver './scripts/peek merge-codemap %O %A %B'
```

Драйвер принимает совпадающие карты. При конфликте разрешите изменения в исходниках и перегенерируйте карту через `peek sync`.

## Отчеты и CI

`check`, `sync`, `doc-lint` и `arch-lint` поддерживают `--format text|json|github|gitlab`. JSON включает сводку и диагностику, GitHub выводит аннотации Actions, GitLab формирует Code Quality JSON. С `--report-out` отчет записывается в файл атомарно. Ошибки дают ненулевой код завершения, предупреждения остаются в отчете.

Для `ui-policy/forbid-raw-elements` JSON содержит `id`, который также служит
fingerprint в GitLab. Вставка комментария сохраняет ID и обновляет строку
диагностики. ID учитывает путь от корня проекта, именованные определения,
имя тега и литеральные атрибуты от `id` и `name` до `data-testid` и `data-tour`.
Для `key` учитывается также запись числового литерала или статическая шаблонная строка.
Пробелы и комментарии между знаком и числом сохраняют ID.
При совпадении признаков каждой записи присваивается суффикс, а в JSON
появляется `ambiguous: true`. Суффиксы различают записи в одном отчете.
Переименование файла, определения или изменение атрибута может изменить ID.

```sh
peek check --format json --report-out peek-report.json
peek summary --report peek-report.json
```

`summary` читает полный JSON от этих четырех команд, в том числе отчеты
без ID. Проект, Git и `.peek.toml` для чтения не нужны. Сводка показывает
все ошибки и предупреждения в итоговых числах, до восьми групп по правилу
и уровню и до двух адресов в каждой группе. Длинные подписи сокращаются.
У длинного пути к полному отчету показан конец. В выводе указано число находок без примеров.
Код 0 означает успешное чтение. Результат исходной проверки указан отдельно,
повторная проверка не запускается. Ошибки чтения и формата, включая повтор
известного поля JSON, дают ненулевой код.

Для сравнения с целевой веткой получите ее историю в CI и передайте SHA базы. В правилах, которые поддерживают `only_changed`, задайте `false` для проверки всех файлов.

### GitHub Actions

```yaml
on: pull_request

jobs:
  peek:
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@v5
        with:
          fetch-depth: 0
      - run: ./scripts/peek check --base "$BASE_SHA" --format github
        env:
          BASE_SHA: ${{ github.event.pull_request.base.sha }}
      - run: ./scripts/peek impact --base "$BASE_SHA" --brief >> "$GITHUB_STEP_SUMMARY"
        env:
          BASE_SHA: ${{ github.event.pull_request.base.sha }}
```

### GitLab CI

```yaml
peek:
  image: alpine:3.21
  rules:
    - if: '$CI_PIPELINE_SOURCE == "merge_request_event"'
  variables:
    GIT_DEPTH: "0"
  script:
    - apk add --no-cache curl git tar
    - ./scripts/peek check --base "$CI_MERGE_REQUEST_DIFF_BASE_SHA" --format gitlab --report-out gl-code-quality-report.json
  artifacts:
    when: always
    reports:
      codequality: gl-code-quality-report.json
```

`impact --brief` показывает затронутые модули, изменения OpenAPI, SQL, окружения и зависимостей, потребителей API, а также инструкции и ADR для ревью.

## Лицензия

[MIT](LICENSE)
