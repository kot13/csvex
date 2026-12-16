# MCP-сервер и датасеты

> **Статус:** текущее поведение v0.5.0. MCP-контракт v0.4.2 не изменился;
> в v0.5 тот же QueryService и диспетчер запросов использует локальная LLM
> (см. [локальную LLM](local-ai.md)). База v0.2: переименование Tables в
> Datasets, `csvx-ipc`, Query Service с переводом грида,
> материализация/экспорт результатов в движке, IPC-сервер, MCP-сервер на
> `rmcp` и SEP-2640 skills. В v0.3 добавлены `profile_column`, `run_analysis`,
> `list_saved_views` и `get_saved_view` — всего тринадцать инструментов v0.3, —
> быстрый поиск и определение анализа в контексте активной вкладки, а также
> навигация по навыкам в `instructions`. Аналитика описана в
> [спеке аналитики](analytics.md), остальное поведение — в спеках
> [импорта](import.md), [грида](table-view.md), [SQL-консоли](sql-console.md)
> и [рабочей области](workspace.md).
>
> **v0.4:** поиск по вкладкам библиотеки; дашборды с SQL-виджетами;
> инструменты `list_dashboards`, `get_dashboard`, `get_dashboard_data`,
> `validate_dashboard`, `get_active_dashboard`, `open_dashboard`,
> `duplicate_dashboard`, `create_dashboard`, `update_dashboard` и
> `delete_dashboard` — всего 23 инструмента; методы `dashboards/*`; коды
> `dashboard_not_found` и `dashboard_write_not_allowed`. Контракт — в
> [спеке дашбордов](dashboards.md#mcp).
>
> **v0.4.1:** `list_datasets` возвращает описание сохранённого датасета,
> `describe_dataset` — описания датасета и колонок, `profile_column` — описание
> колонки; после переименования датасета в библиотеке `title` в ответах MCP
> меняется, техническое имя в `dataset_id` остаётся прежним. Число инструментов
> по-прежнему 23, запись описаний через MCP не входит.
>
> **v0.4.2:** графики дашборда получили `chart` с типом, лимитом категорий
> (1–100, по умолчанию 12) и дополнительными рядами. `get_dashboard_data`
> возвращает `line` и `stacked` для линейного графика и столбцов с
> накоплением. Ошибки подключения MCP содержат `error.reason`, а несовпадение
> версий IPC — `protocol_mismatch`. Регистрация Codex использует launcher из
> рабочей области. Число инструментов по-прежнему 23.
>
> **v0.5:** Ask AI в GUI получает те же 23 инструмента из
> `csvx_mcp::tool_catalog()` и вызывает `LocalToolHost` → общий
> `handle_request` → `QueryService`. MCP-процесс и его зависимости не
> изменились; локальная модель работает и при выключенном MCP.
>
> **v0.5.0:** Windows 10/11 x64 использует named pipe вместо Unix-сокета;
> `csvx-ipc` получил общий транспорт `transport` и асинхронное подключение
> для `csvx-mcp`. Команды Codex и Claude Code для Windows регистрируют
> `csv-explorer.exe` напрямую с `--env CSVX_DATA_DIR=...` и
> PowerShell-цитированием; launcher Codex остаётся только на macOS. Навыки,
> кроме `Contents/Resources/skills`, ищутся в `skills/` рядом с исполняемым
> файлом Windows. MCP-контракт и число инструментов (23) не изменились.

## Задача

В v0.2 CSV Explorer переименовывает пользовательские «таблицы» в «датасеты» и
получает локальный MCP-сервер. Агент Codex, Claude Code или DSH подключается к
**уже запущенному** приложению по stdio и работает с теми же данными, что и
грид, не открывая `workspace.duckdb` самостоятельно.

Обязательные свойства:

- Датасет — это сохранённый импорт CSV/TSV или результат SQL-запроса. Оба вида
  имеют стабильный идентификатор и доступны через один Query Service.
- MCP-процесс `csv-explorer mcp` общается только с GUI-процессом через локальный
  IPC. У него нет доступа к DuckDB и нет второго движка запросов.
- Большой результат остаётся в приложении. Агент получает метаданные, небольшую
  выборку и `result_id`; полный CSV пишется на диск по `export_csv`.
- MCP выключен по умолчанию. В настройках есть включение, состояние, команды
  подключения для Codex, Claude Code и DSH с кнопкой копирования.
- Навыки (skills) публикуются по SEP-2640. Инструменты работают и без skills;
  skills только помогают агенту правильно их комбинировать.

Вне v0.2: MCP поверх HTTP, удалённый доступ, импорт файлов через MCP,
редактирование ячеек, графики и дашборды, Windows/Linux IPC, встроенная LLM.

## Термины и идентификаторы

| Термин | Значение |
|---|---|
| Датасет (dataset) | Сохранённый импорт или результат SQL, доступный по `dataset_id`. |
| Сохранённый датасет | Постоянная таблица схемы `main` в `workspace.duckdb`, видимая в библиотеке. |
| Результат (result) | Временная таблица `result_…` в том же соединении DuckDB; живёт до перезапуска приложения. |
| Query Service | Единственный API данных для грида, SQL-консоли и MCP; владеет `EngineHandle` и хранилищем результатов. |
| MCP-процесс | Дочерний процесс `csv-explorer mcp`, говорящий по MCP stdio; не открывает DuckDB. |
| GUI-процесс | Запущенное приложение; владеет соединением DuckDB и IPC-сервером. |
| Skill | Каталог с `SKILL.md`, опубликованный по SEP-2640. |

Идентификаторы:

- Сохранённый датасет: имя таблицы DuckDB (`ds_…` для импорта или имя,
  созданное пользовательским SQL). Идентификатор непрозрачен для агента:
  его нельзя конструировать или угадывать.
- Результат: `result_` и 32 шестнадцатеричных символа, например
  `result_4f1c…`. Идентификатор действует только в текущем сеансе приложения.
- `dataset_id` в инструментах принимает оба вида. `result_id` — только результат.
- Идентификаторы не переживают перезапуск приложения. Агент после рестарта
  обязан снова вызвать `list_datasets`.

## Переименование Tables → Datasets

Меняется пользовательский язык, а не формат хранения. В библиотеке, меню,
вкладке библиотеки и подтверждениях удаления «Tables/Таблицы» становятся
«Datasets/Датасеты».

| Ключ | English | Русский |
|---|---|---|
| `library.title` | Library | Библиотека |
| `library.datasets` | Datasets | Датасеты |
| `library.refresh` | Refresh library | Обновить библиотеку |
| `library.delete` | Delete dataset | Удалить датасет |
| `library.delete_named` | Delete dataset «%{title}» | Удалить датасет «%{title}» |
| `library.confirm_delete` | Permanently delete dataset «%{title}»? | Удалить датасет «%{title}» без возможности восстановления? |
| `library.delete_detail` | Dataset %{name} will be removed from the workspace and its tabs will close. The source CSV is stored separately. | Датасет %{name} будет удалён из рабочего пространства, а его вкладки закроются. Исходный CSV хранится отдельно. |
| `library.loading` | Loading datasets… | Загружаем датасеты… |
| `library.empty` | No saved datasets | Пока нет сохранённых датасетов |
| `sql.open_table` | Write SQL for this dataset | Написать SQL по этому датасету |
| `table.copy_unavailable` | Could not copy the full selection. Reload the dataset and try again. | Не удалось скопировать всё выделение. Обновите датасет и повторите. |
| `sql.changed` | The query has changed. The dataset and export still use the last result. | Запрос изменён. Датасет и экспорт используют последний результат. |

Правила:

- «Датасет» используется для объекта в библиотеке, вкладке и MCP. «Таблица»
  остаётся для SQL/DuckDB (`CREATE TABLE`, `duckdb_tables()`, имя таблицы) и для
  самого визуального грида, если речь о его строках и колонках.
- Внутренние имена `SavedTable`, `saved_tables`, `SessionTab`, `Screen::Table`
  и `ds_…` в v0.2 не переименовываются: это уменьшает риск для восстановления
  сессий и формата `workspace.json`. Новый слой сервиса использует `DatasetId`
  и `DatasetKind`.
- `workspace.duckdb`, `workspace.json` и `settings.json` сохраняются без
  миграции данных. Переименование затрагивает только отображаемый текст.
- После реализации обновить прозу [workspace.md](workspace.md),
  [import.md](import.md), [table-view.md](table-view.md) и
  [sql-console.md](sql-console.md), а также `README.md`.

## Архитектура

```text
┌────────────────────┐   MCP stdio    ┌─────────────────────┐
│ Codex / Claude Code│ ─────────────> │ csv-explorer mcp    │
│ / DSH              │ <───────────── │ IPC-клиент, skills  │
└────────────────────┘                │ без DuckDB          │
                                      └──────────┬──────────┘
                                                 │ local IPC, NDJSON
                                      ┌──────────▼──────────┐
                                      │ GUI: IPC-сервер     │
                                      │ Query Service       │
                                      │ Result store        │
                                      └──────────┬──────────┘
                                                 │ EngineHandle
                                      ┌──────────▼──────────┐
                                      │ Один поток движка   │
                                      │ Одно соединение     │
                                      │ DuckDB              │
                                      └──────────┬──────────┘
                                                 │
                                      workspace.duckdb (только GUI)
```

Инварианты:

- В процессе приложения одно соединение DuckDB и один поток движка. Все запросы
  грида, SQL-консоли, импорта и MCP сериализуются через `EngineHandle`.
- `QueryService` — единственная точка доступа к данным для грида, MCP и
  локальной LLM.
  `GridDelegate` больше не держит `EngineHandle` напрямую, а получает
  `Arc<QueryService>`. MCP-сервер и Ask AI вызывают те же методы
  через общий диспетчер запросов.
- `csvx-mcp` не зависит от `csvx-engine` и `duckdb`. Это проверяется в CI
  через `cargo tree -p csvx-mcp`.
- MCP-ветка не инициализирует DuckDB и не получает путь к `workspace.duckdb` в
  IPC; `csvx-mcp` не зависит от движка. Единственный путь к данным — локальный
  IPC (сокет на macOS, named pipe на Windows) GUI-процесса.
- MCP-ветка сеть не использует: только локальный IPC (Unix domain socket в
  каталоге приложения на macOS или named pipe на Windows). Локальная LLM в GUI
  обращается в сеть только для явно запрошенной загрузки модели (см.
  [локальную LLM](local-ai.md)).

### Крейты

| Крейт | Ответственность |
|---|---|
| `crates/ipc` (`csvx-ipc`) | Типы IPC, NDJSON-кодек, локальный транспорт (Unix-сокет и Windows named pipe), разрешение каталога данных, построение команд подключения. Без движка и GPUI. |
| `crates/service` (`csvx-service`) | `QueryService`, хранилище результатов, IPC-сервер, контроллер MCP, работа с экспортом. |
| `crates/mcp` (`csvx-mcp`) | MCP stdio-сервер на `rmcp`, IPC-клиент, каталог skills. Без движка и DuckDB. |
| `crates/assistant` (`csvx-assistant`) | Локальные модели, llama.cpp, агентский цикл и вызовы `LocalToolHost`. |
| `crates/ui` | Рабочая область, грид через `QueryService`, настройки, индикатор активности. |
| `crates/app` | Разбор аргументов и выбор GUI или `mcp`. |

`csvx-ipc` также предоставляет `data_dir()`; `Settings::data_dir()` делегирует
ему, чтобы GUI и MCP-процесс вычисляли один и тот же каталог.

## Query Service

`QueryService` — долгоживущий объект (`Arc<QueryService>`), создаётся один раз
в `Workspace::new` и передаётся гриду, SQL-консоли, IPC-серверу и контроллеру
MCP.

Ответственности:

- Хранит `EngineHandle` и сериализует операции через него.
- Ведёт каталог сохранённых датасетов и хранилище результатов.
- Выполняет SQL в одном из режимов: материализация, захват строк, выполнение
  без результата.
- Возвращает описания, страницы, метаданные, пути экспорта.
- Публикует события UI: начало/конец MCP-запроса, открытие вкладки.
- Инвалидирует кэш каталога после импорта, удаления, DDL и изменения схемы.

Схема API (Rust-подобная, не финальные сигнатуры). Для грида сервис также
даёт тонкие обёртки `page`, `count`, `page_query`, `count_query`, `stats` и
`export_table_csv`, чтобы `GridDelegate` не обращался к `EngineHandle` напрямую:

```rust
pub struct QueryService { /* engine, results, catalog, tab_host */ }

impl QueryService {
    pub async fn list_datasets(&self, page: PageRequest) -> Result<DatasetPage>;
    pub async fn describe_dataset(&self, id: &DatasetId, stats: bool)
        -> Result<DatasetDescription>;
    pub async fn preview_rows(&self, id: &DatasetId, offset: u64, limit: u32)
        -> Result<RowPage>;
    pub async fn execute_sql(&self, sql: &str, options: SqlOptions)
        -> Result<SqlOutcome>;
    pub async fn get_result(&self, id: &ResultId, offset: u64, limit: u32)
        -> Result<ResultPage>;
    pub async fn open_result_tab(&self, id: &ResultId) -> Result<TabInfo>;
    pub async fn export_csv(&self, id: &DatasetId, file_name: Option<&str>)
        -> Result<ExportInfo>;
    pub async fn release_result(&self, id: &ResultId) -> Result<()>;
    pub fn mark_open(&self, id: &DatasetId);
    pub fn mark_closed(&self, id: &DatasetId);
    pub fn invalidate_catalog(&self);
}
```

`SqlOptions { max_rows: u64, allow_write: bool }`. Значения по умолчанию:
`max_rows = 10_000_000`, `allow_write` берётся из настроек GUI. MCP-клиент и
IPC-запрос не могут передать `allow_write` сами: иначе локальный клиент обошёл
бы настройку.

### Каталог датасетов

- Сохранённые датасеты берутся из `EngineHandle::saved_tables()`.
- Число колонок — из `EngineHandle::catalog()`; каталог кэшируется и
  инвалидируется после импорта, удаления, успешного DDL и изменения схемы.
- Результаты берутся из хранилища результатов, включая результаты, созданные
  SQL-консолью GUI.
- `row_count` сохранённого датасета в `list_datasets` равен `null`: считать
  `COUNT(*)` для каждого элемента списка дорого. Точное число даёт
  `describe_dataset` и `preview_rows`.
- `open_tabs` показывает, сколько вкладок сейчас открыто на датасет.
  В список входят все сохранённые датасеты, а не только открытые: так агент
  находит CSV, который пользователь импортировал, но ещё не открыл.
- Пагинация: `limit` по умолчанию 50, максимум 200; `cursor` — непрозрачная
  строка (смещение), которую агент только передаёт обратно.
- Сортировка: сохранённые по заголовку, затем результаты по времени создания
  (новые первыми).
- Заголовок сохранённого датасета — отображаемое имя из библиотеки. Он
  меняется после переименования датасета пользователем; техническое имя в
  `dataset_id` остаётся прежним.

Модель ответа:

```json
{
  "datasets": [
    {
      "dataset_id": "ds_sales_1730000000000",
      "kind": "saved",
      "title": "sales.csv",
      "column_count": 12,
      "row_count": null,
      "truncated": false,
      "open_tabs": 1,
      "source": null,
      "created_at": null
    },
    {
      "dataset_id": "result_4f1c2a9d8b7e6f5a4c3d2e1f0a9b8c7d",
      "kind": "result",
      "title": "SELECT region, sum(amount) …",
      "column_count": 2,
      "row_count": 1000000,
      "truncated": false,
      "open_tabs": 0,
      "source": "mcp",
      "created_at": "2026-12-10T18:35:11.123Z"
    }
  ],
  "total": 2,
  "next_cursor": null
}
```

`source` результата равен `console`, `mcp`, `analysis` или `assistant`
для результата, созданного локальным ассистентом.

### describe_dataset

- Для сохранённого датасета: `DESCRIBE`/`saved_table_info` для колонок и типов,
  `SUMMARIZE SELECT * FROM "dataset"` для статистики.
- Для результата: колонки и типы из метаданных, `SUMMARIZE` по временной таблице.
- `row_count` — точное число строк (для результата — сохранённое число).
- `description` — описание датасета, `columns[].description` — описание
  колонки из раздела «Сведения». Оба поля задаёт пользователь в интерфейсе;
  они хранятся как комментарии DuckDB в `workspace.duckdb`. У результата и
  у колонок без описания значение пустое. Через MCP описания только читаются.
- `list_datasets` возвращает `description` для сохранённых датасетов;
  `profile_column` возвращает `description` выбранной колонки.
- Статистика по колонке: `null_percentage` (0–100), `approx_unique`, `min`,
  `max`, `avg`, `std`, `q25`, `q50`, `q75`. Для нечисловых колонок
  `avg`/`std`/квантили равны `null`.
- Ограничения: не более 500 колонок в ответе, статистика не более чем для 64
  колонок. Лишние колонки помечаются `columns_truncated`, отсутствующая
  статистика — `stats_omitted`.
- `min`/`max` обрезаются до 500 символов. Ошибка `SUMMARIZE` не отменяет
  описание: возвращаются колонки, типы и `row_count`, а в `stats_error`
  записывается текст ошибки.
- `include_stats=false` позволяет получить только схему и число строк.
- `SUMMARIZE` читает весь датасет и может быть дорогим; это нормально для
  явного запроса агента, но UI-индикатор должен показывать активность.

### preview_rows

- Читает страницу через `page_query` с пустым `GridQuery`, `offset` и `limit`.
- `limit` по умолчанию 20, максимум 200.
- Возвращает не более 200 колонок; лишние помечаются `columns_truncated`.
- Значения — строки или `null`; строки длиннее 2 000 символов обрезаются, флаг
  `cells_truncated` показывает, что это произошло.
- Для сохранённого датасета возвращается точный `row_count` (один `COUNT(*)`),
  для результата — сохранённое число.
- `next_offset` равен `offset + rows.len()`, если строки ещё есть, иначе `null`.

### execute_sql

Одна SQL-инструкция, максимум 100 000 символов. Пустой текст отклоняется.

1. Проверка режима. По умолчанию разрешены только читающие инструкции,
   начинающиеся с `SELECT`, `WITH`, `FROM`, `VALUES`, `DESCRIBE`, `SUMMARIZE`
   или `SHOW` (с пропуском ведущих пробелов и комментариев). `EXPLAIN` не
   входит в список: `EXPLAIN ANALYZE` может выполнить запись. Если в настройках
   включено «Разрешить MCP и „Спроси AI“ изменять данные», разрешена любая одиночная
   инструкция. Это защита от случайного DDL/DML, а не граница безопасности:
   включённый MCP уже доверяет клиенту чтение всех датасетов.
2. Если инструкция возвращает колонки и начинается с `SELECT`/`WITH`:
   - создаётся временная таблица `result_<uuid>` через
     `CREATE TEMP TABLE … AS SELECT * FROM (<sql>) LIMIT max_rows + 1`;
     внешний `LIMIT` не даёт материализовать больше лимита;
   - если строк `max_rows + 1`, таблица удаляется и возвращается
     `result_too_large`;
   - `COUNT(*)` даёт точное число строк;
   - `DESCRIBE` даёт колонки и типы DuckDB;
   - первые 20 строк читаются как выборка;
   - результат регистрируется в хранилище с `result_id`.
3. Если инструкция возвращает колонки, но не является `SELECT`/`WITH`
   (`DESCRIBE`, `SHOW`, `SUMMARIZE`, `FROM` и т.п.): используется обычный
   захват до 10 000 строк; при превышении ставится `truncated: true`.
   Такой результат тоже получает `result_id`, но не является полной
   материализацией.
4. Изменяющие инструкции (`CREATE`, `INSERT`, `DROP`, `SET` и т.п.) при
   включённом режиме записи выполняются и возвращают
   `{ "ok": true, "message": "OK" }` без `result_id`: даже если DuckDB
   показывает колонки у `CREATE TABLE AS`, результат строк не создаётся.
   Query Service инвалидирует каталог.

Ограничения и поведение:

- Ошибка материализации возвращается агенту как `query_failed`; исходная
  инструкция не выполняется повторно «на всякий случай». Это важно для
  `WITH … INSERT`: в режиме только чтения она не должна обойти проверку.
- `max_rows` по умолчанию 10 000 000. Если результат больше, временная таблица
  удаляется, возвращается `result_too_large` с подсказкой агрегировать или
  добавить `LIMIT`.
- Результат не открывается во вкладке автоматически. Для показа есть
  `open_result_tab`.
- `elapsed_ms` — время выполнения; `queued_ms` — ожидание в очереди движка,
  если удалось его измерить.
- Движок сообщает момент фактического старта запроса через одноразовый канал.
  Это нужно, чтобы UI показывал «MCP выполняет SQL» и не отменял чужой запрос,
  стоящий в очереди.
- Долгий запрос сериализуется с гридом и SQL-консолью. Пользователь видит
  индикатор и может отменить текущий запрос; MCP-вызов вернёт `cancelled`.
- `execute_sql` не делает `SELECT *` за агента и не передаёт строки сверх
  выборки. Полные строки остаются в DuckDB.

Ответ:

```json
{
  "ok": true,
  "result_id": "result_4f1c2a9d8b7e6f5a4c3d2e1f0a9b8c7d",
  "sql": "SELECT region, sum(amount) AS total FROM ds_sales GROUP BY region",
  "columns": [
    { "name": "region", "type": "VARCHAR" },
    { "name": "total", "type": "DECIMAL(18,2)" }
  ],
  "row_count": 4,
  "truncated": false,
  "elapsed_ms": 842,
  "queued_ms": 0,
  "sample": {
    "rows": [["East", "1200.00"], ["West", "980.00"]],
    "limit": 20,
    "columns_truncated": false
  }
}
```

`sample.rows` содержит не более 20 строк и не более 100 колонок; если колонок
больше, `sample.columns_truncated: true`. Значения — строки или `null`, как в
`preview_rows`.

### Хранилище результатов

Результаты — временные таблицы DuckDB в том же соединении. Владелец —
`QueryService`; вкладка и SQL-консоль держат `Arc<ResultTable>`.

| Параметр | Значение |
|---|---|
| Максимум результатов | 8 |
| Максимум строк на результат | 10 000 000 |
| Максимум суммарно сохранённых строк | 20 000 000 |
| Политика | LRU; результат, открытый во вкладке, закреплён и не вытесняется |

- При добавлении нового результата сначала вытесняются самые старые
  незакреплённые. Если все 8 закреплены или суммарный лимит строк превышен,
  возвращается `result_store_full` с подсказкой закрыть вкладку или вызвать
  `release_result`.
- `release_result` удаляет незакреплённый результат и его временную таблицу.
  Закреплённый результат возвращает `result_in_use`.
- Результаты SQL-консоли GUI тоже регистрируются. Консоль по-прежнему
  захватывает до 20 000 строк; такой результат имеет `truncated: true`, а его
  `row_count` — число сохранённых строк, а не полное число строк запроса.
- При перезапуске приложения временные таблицы и `result_id` исчезают.
  `workspace.json` их не хранит.

### export_csv

- Экспортирует датасет или результат в CSV через `COPY` в GUI-процессе.
  MCP-процесс не пишет файл и не получает строки.
- Каталог экспорта: `Downloads/CSV Explorer`, если `Downloads` доступен, иначе
  `<data_dir>/exports`. `CSVX_EXPORT_DIR` переопределяет каталог.
- `file_name` необязателен. Если он передан, очищается: запрещены `/`, `\`,
  `..`, управляющие символы; расширение `.csv` добавляется при необходимости;
  имя ограничено 120 символами. Без имени используется заголовок датасета и
  метка времени.
- Файл никогда не перезаписывается: при совпадении добавляется `-2`, `-3`, …
- Возвращаются абсолютный путь, число строк и размер файла.
- Для результата SQL-консоли с `truncated: true` экспортируются только
  сохранённые строки; ответ содержит `truncated: true` и подсказку выполнить
  запрос заново через `execute_sql` для полного результата.
- CSV: UTF-8, разделитель `,`, заголовки включены, `NULL` — пустое поле.
  Формат совпадает с существующим экспортом грида и SQL-консоли.

### Открытие вкладки

- `open_result_tab` открывает результат в новой вкладке датасета и фокусирует
  её. Если вкладка уже открыта, она активируется, дубликат не создаётся.
- Вкладка получает обычные фильтры, сортировку, копирование и экспорт
  представления. Она закрепляет результат в хранилище.
- Закрытие вкладки снимает закрепление, но не удаляет результат: он остаётся
  доступен до вытеснения или `release_result`.
- Если окно приложения недоступно, возвращается `tab_unavailable` с подсказкой
  открыть CSV Explorer.

## IPC

### Транспорт и безопасность

- Unix domain socket: `<data_dir>/run/mcp.sock`. Каталог `run` создаётся с
  правами `0700`, сокет — `0600`.
- Если путь длиннее 100 байт (ограничение `sun_path` в macOS), используется
  `/tmp/csvx-<uid>-<hash>/mcp.sock`, где `hash` — стабильный
  некриптографический хеш абсолютного `data_dir`. Каталог также `0700`.
  `/tmp` выбран вместо `TMPDIR`, чтобы GUI и MCP-процесс с разными `TMPDIR`
  вычислили один путь.
- Windows: named pipe `\\.\pipe\csvx-ipc-<hash>`, где `hash` — тот же
  стабильный хеш логического пути `<data_dir>\run\mcp.sock`. Логический путь
  не открывается как файл: транспорт `csvx-ipc` создаёт экземпляры pipe для
  сервера и подключает клиента MCP к тому же имени. Каталог `run` по-прежнему
  создаётся для `instance.lock`. Pipe создаётся с дескриптором безопасности по
  умолчанию, который ограничивает доступ текущим пользователем; отдельной
  проверки UID на Windows нет. Если все экземпляры pipe заняты, клиент
  повторяет подключение, пока не истечёт общий таймаут 5 секунд.
- `CSVX_DATA_DIR` учитывается и GUI, и MCP-процессом. Для нестандартного
  каталога команда подключения должна передавать его явно (см. настройки).
- Каталог сокета проверяется на владельца (`st_uid == geteuid()`) и на
  отсутствие symlink. Чужой каталог или подозрительный файл не используются:
  MCP не запускается, в статусе показывается ошибка. MCP-клиент проверяет те же
  условия перед подключением.
- При подключении сервер проверяет UID через `getpeereid` (macOS) и отклоняет
  чужой UID. Сокет в каталоге `0700` — вторая линия защиты. На Windows доступ
  к named pipe ограничивает дескриптор безопасности, созданный GUI-процессом.
- Никакого TCP, HTTP, DNS и внешних соединений. Приложение остаётся локальным.
- Один экземпляр приложения владеет сокетом. Если сокет занят живым сервером,
  второй экземпляр не запускает MCP и показывает состояние
  «another instance». Если сокет остался от упавшего процесса, он удаляется
  после неудачного подключения. Актуальная сборка GUI дополнительно не
  запускается для уже занятого каталога данных (см.
  [рабочую область](workspace.md#хранение-и-восстановление)); состояние
  «another instance» остаётся для занятого сокета без такой блокировки,
  например от старой сборки.

### Формат

NDJSON: один JSON-RPC 2.0 объект на строку, UTF-8. Максимальный размер запроса
и ответа — 16 МиБ. Превышение — `response_too_large`/`invalid_request`, без
обрыва соединения. Переводы строк внутри SQL экранируются JSON, поэтому
разделитель строк безопасен.

Рукопожатие:

```json
{"jsonrpc":"2.0","id":0,"method":"ipc/hello","params":{"protocol":1,"client":"csv-explorer-mcp","pid":1234}}
```

```json
{"jsonrpc":"2.0","id":0,"result":{"protocol":1,"app_version":"0.5.0","capabilities":["datasets","sql","results","export","open_tab","analytics","saved_views","dashboards"],"limits":{"preview_rows":200,"cell_chars":2000,"max_sql_chars":100000,"max_result_rows":10000000}}}
```

Несовпадение `protocol` — `protocol_mismatch` с текстом, какая версия
приложения запущена. MCP-процесс не пытается угадать формат.

### Методы

| Метод | Параметры | Результат |
|---|---|---|
| `ipc/hello` | `protocol`, `client`, `pid` | версия, возможности, лимиты |
| `ipc/ping` | — | `{ "ok": true }` |
| `datasets/list` | `limit`, `cursor` | `DatasetPage` |
| `datasets/active` | — | `{ "active": ActiveDatasetContext или null }` |
| `datasets/describe` | `dataset_id`, `include_stats` | `DatasetDescription` |
| `datasets/preview` | `dataset_id`, `offset`, `limit` | `RowPage` |
| `datasets/profile_column` | `dataset_id`, `column` | Детали профиля колонки |
| `analysis/run` | `dataset_id`, `query` | `SqlOutcome` с `limit` и `limit_reached` |
| `views/list` | `offset`, `limit` | Страница сохранённых представлений и запросов |
| `views/get` | `view_id` | Определение сохранённого представления или SQL |
| `dashboards/list` | `offset`, `limit` | `DashboardPage` (v0.4) |
| `dashboards/get` | `dashboard_id` | `DashboardDetails` (v0.4) |
| `dashboards/data` | `dashboard_id` | `DashboardData` (v0.4) |
| `dashboards/validate` | Параметры создания или изменения | `valid`, `preview` |
| `dashboards/open` | `dashboard_id` | `DashboardDetails` |
| `dashboards/active` | — | `active` с описанием или `null` |
| `dashboards/duplicate` | `dashboard_id`, `title` | `DashboardDetails` |
| `dashboards/create` | `title`, `dataset_id`, `columns`, `filters`, `widgets` | `DashboardDetails` (v0.4) |
| `dashboards/update` | `dashboard_id` и необязательные поля | `DashboardDetails` (v0.4) |
| `dashboards/delete` | `dashboard_id` | `{ "deleted": true }` (v0.4) |
| `sql/execute` | `sql`, `max_rows` | `SqlOutcome` |
| `results/get` | `result_id`, `offset`, `limit` | `ResultPage` |
| `results/open_tab` | `result_id` | `TabInfo` |
| `results/export` | `dataset_id`, `file_name` | `ExportInfo` |
| `results/release` | `result_id` | `{ "released": true }` |

Методы `dashboards/*` помечены v0.4. `ipc/hello` включает `dashboards` в
`capabilities`, а ошибка отсутствующего дашборда —
`-32016 dashboard_not_found`. Контракт — в
[спеке дашбордов](dashboards.md#mcp).

Ошибки — JSON-RPC `error` с кодом и структурированными данными:

```json
{"jsonrpc":"2.0","id":7,"error":{"code":-32002,"message":"dataset_not_found","data":{"dataset_id":"ds_missing","hint":"Call list_datasets to get current dataset ids."}}}
```

| Код | Значение |
|---:|---|
| `-32700` | Ошибка разбора JSON |
| `-32600` | Некорректный запрос |
| `-32601` | Неизвестный метод |
| `-32602` | Некорректные параметры |
| `-32603` | Внутренняя ошибка |
| `-32000` | `app_unavailable` — GUI не запущен или сокет MCP недоступен |
| `-32001` | `mcp_disabled` — MCP выключен во время остановки сервера (резерв) |
| `-32002` | `dataset_not_found` |
| `-32003` | `result_not_found` |
| `-32004` | `result_too_large` |
| `-32005` | `export_denied` |
| `-32006` | `query_cancelled` |
| `-32007` | `query_failed` — ошибка DuckDB |
| `-32008` | `tab_unavailable` |
| `-32009` | `protocol_mismatch` |
| `-32010` | `result_store_full` |
| `-32011` | `sql_not_allowed` — режим только чтения |
| `-32012` | `response_too_large` |
| `-32013` | `result_in_use` |
| `-32014` | `export_failed` — ошибка записи CSV |
| `-32015` | `view_not_found` — представление отсутствует в библиотеке |
| `-32016` | `dashboard_not_found` — дашборд отсутствует (v0.4) |
| `-32017` | `dashboard_write_not_allowed` — запись дашбордов выключена (v0.4) |

### Жизненный цикл

- GUI запускает IPC-сервер при старте, если `mcp_enabled`. Выключение в
  настройках удаляет сокет, закрывает приём и закрывает активные соединения
  после завершения текущего вызова.
- MCP-процесс подключается лениво, при первом вызове инструмента. На
  подключение к сокету и на обмен `ipc/hello` отводится по 5 секунд.
  Инструменты доступны в списке даже при недоступном сокете.
- После перезапуска GUI MCP-процесс переподключается к новому сокету.
- `ipc/ping` используется для проверки состояния в настройках.
- Сервер не логирует текст SQL и значения ячеек. Логируются метод,
  `dataset_id`, длительность, число строк и код ошибки.

## MCP-сервер

### Запуск

```sh
csv-explorer mcp
```

- Аргумент `mcp` разбирается в `crates/app` до инициализации GPUI. GUI не
  создаётся, окно не открывается.
- stdout занят протоколом MCP; все логи идут в stderr. Помощь `--help` также
  не пишется в stdout во время работы сервера.
- Сервер работает, пока открыт stdin. При EOF завершается, не оставляя
  процессов. GUI при этом не затрагивается.
- При сбое подключения MCP возвращает `error.code: "app_unavailable"` и
  уточняет причину в `error.reason`: `socket_missing`,
  `permission_denied`, `connection_refused`, `connect_timeout`,
  `handshake_timeout` или `connect_failed`. Сообщение указывает путь к
  сокету и исходную ошибку ОС, когда она есть. Отсутствие сокета само по себе
  не показывает, выключен MCP или закрыт GUI. Ответ IPC `-32009`
  передаётся как `protocol_mismatch` с указанием версий.

### Протокол и SDK

- `rmcp 3.13`, фичи `transport-io` и `skills-fs`. SDK реализует MCP
  `2026-07-28` и договаривается о более старых версиях.
- Имя сервера `csv-explorer`, версия `0.5.0`; `ipc/hello` возвращает версию
  запущенного приложения.
- Возможности: `tools`, `resources`, расширение
  `io.modelcontextprotocol/skills` с `directoryRead: true`.
- Когда каталог навыков доступен, начало `instructions` направляет Codex к
  `explore-dataset` для профиля колонки и к `duckdb-sql` для анализа текущего
  среза или запуска сохранённого отчёта. Codex читает нужный `SKILL.md` через
  `read_mcp_resource`, который вызывает `resources/read`. Подсказка помещается
  в первые 512 символов. Далее идут общие правила работы с датасетами,
  результатами и экспортом, а также URI всех пяти навыков.
- Описания инструментов, ошибки и skills — на английском: это язык моделей и
  хостов. Локализованный интерфейс приложения остаётся en/ru.

### Инструменты

В `get_dashboard` у виджета есть либо `analytics` с закреплённым запросом,
либо `view_id` связанного представления, либо `column`/`label`/`value`
SQL-результата. В `get_dashboard_data` поле `view_id` есть только у связанных
карточек. Поля `applied_filters` и `ignored_filters` показывают, какие общие
фильтры каждый виджет применил и пропустил. Для SQL фильтры применяются
к совпадающим колонкам результата. Подробности и правила точечных правок
описаны в [спеке дашбордов](dashboards.md#mcp).
У графиков в `get_dashboard` есть объект `chart` с `kind`, `limit` и
`extra_series`; его можно передать в `create_dashboard`, `update_dashboard` и
через `update_widgets`. `get_dashboard_data` возвращает основной ряд в
`points`, а для линейного графика и 100%-ных столбцов с накоплением —
дополнительные ряды в `line` и `stacked`.
Если в виджете с `analytics` не указан `measure`, сервис выбирает первый
числовой агрегат по схеме датасета и заполняет производные alias агрегатов,
как это делает интерфейс. Без числового агрегата изменение отклоняется.

Тринадцать инструментов в v0.2–v0.3. К девяти инструментам v0.2 добавлены
профиль колонки, структурированный анализ и чтение сохранённых представлений.
В v0.4 добавлены инструменты дашбордов `list_dashboards`, `get_dashboard`,
`get_dashboard_data`, `create_dashboard`, `update_dashboard`, `delete_dashboard`,
`open_dashboard`, `get_active_dashboard`, `duplicate_dashboard` и
`validate_dashboard`. Всего 23 инструмента.

| Инструмент | Назначение | `readOnlyHint` | `destructiveHint` | `idempotentHint` |
|---|---|---|---|---|
| `list_datasets` | Список сохранённых датасетов и результатов, с описанием сохранённых датасетов | да | нет | да |
| `get_active_dataset` | Контекст открытой вкладки: id, схема, фильтры, поиск, анализ, срез | да | нет | да |
| `describe_dataset` | Колонки, типы, описания датасета и колонок, число строк, статистика | да | нет | да |
| `preview_rows` | Небольшая страница строк | да | нет | да |
| `profile_column` | Точные счётчики, частоты и гистограмма одной колонки | да | нет | да |
| `run_analysis` | Группировка и агрегаты с временным результатом | нет | нет | нет |
| `list_saved_views` | Страница сохранённых представлений и SQL-запросов | да | нет | да |
| `get_saved_view` | Определение представления или текст SQL по id | да | нет | да |
| `list_dashboards` | Страница сохранённых дашбордов (v0.4) | да | нет | да |
| `get_dashboard` | Конфигурация дашборда по id (v0.4) | да | нет | да |
| `get_dashboard_data` | Вычисленные значения и данные графиков виджетов (v0.4) | да | нет | да |
| `get_active_dashboard` | Активный дашборд | да | нет | да |
| `open_dashboard` | Показать дашборд в приложении | нет | нет | да |
| `validate_dashboard` | Проверка и предпросмотр | да | нет | да |
| `duplicate_dashboard` | Копирование дашборда | нет | нет | нет |
| `create_dashboard` | Создание дашборда по датасету и SQL-виджетам (v0.4) | нет | нет | нет |
| `update_dashboard` | Изменение конфигурации дашборда (v0.4) | нет | да | нет |
| `delete_dashboard` | Удаление конфигурации дашборда (v0.4) | нет | да | да |
| `execute_sql` | Аналитический SQL, материализация результата | нет | да | нет |
| `get_result` | Метаданные и страница результата | да | нет | да |
| `open_result_tab` | Показать результат во вкладке GUI | нет | нет | да |
| `export_csv` | Экспорт датасета/результата в CSV | нет | нет | нет |
| `release_result` | Освободить результат | нет | да | да |

`openWorldHint: false` у всех: данные и файлы локальные.

Параметры:

| Инструмент | Параметры | Значения по умолчанию |
|---|---|---|
| `list_datasets` | `limit` 1–200, `cursor` | 50 |
| `get_active_dataset` | — | — |
| `describe_dataset` | `dataset_id`, `include_stats` | `true` |
| `preview_rows` | `dataset_id`, `offset` ≥ 0, `limit` 1–200 | 0, 20 |
| `profile_column` | `dataset_id`, `column` | — |
| `run_analysis` | `dataset_id`, `query` | `query.limit` 1000, максимум 100 000 |
| `list_saved_views` | `offset` ≥ 0, `limit` 1–200 | 0, 50 |
| `get_saved_view` | `view_id` | — |
| `list_dashboards` | `offset` ≥ 0, `limit` 1–200 | 0, 50 |
| `get_dashboard` | `dashboard_id` | — |
| `get_dashboard_data` | `dashboard_id` | — |
| `create_dashboard` | `title`, `dataset_id`, `columns`, `filters`, `widgets` | — |
| `update_dashboard` | `dashboard_id` и изменяемые поля, включая `add_widgets`, `update_widgets`, `remove_widget_ids` либо полную замену `widgets` | — |
| `get_active_dashboard` | — | — |
| `open_dashboard` | `dashboard_id` | — |
| `validate_dashboard` | как для создания или изменения | — |
| `duplicate_dashboard` | `dashboard_id`, `title` | — |
| `delete_dashboard` | `dashboard_id` | — |
| `execute_sql` | `sql`, `max_rows` 1–10 000 000 | 10 000 000 |
| `get_result` | `result_id`, `offset` ≥ 0, `limit` 1–200 | 0, 20 |
| `open_result_tab` | `result_id` | — |
| `export_csv` | `dataset_id`, `file_name` | — |
| `release_result` | `result_id` | — |

Схема `execute_sql`:

```json
{
  "type": "object",
  "properties": {
    "sql": {
      "type": "string",
      "minLength": 1,
      "maxLength": 100000,
      "description": "One DuckDB SQL statement. Read-only statements by default; write statements require the setting."
    },
    "max_rows": {
      "type": "integer",
      "minimum": 1,
      "maximum": 10000000,
      "default": 10000000,
      "description": "Reject the result if materialization exceeds this many rows."
    }
  },
  "required": ["sql"],
  "additionalProperties": false
}
```

Ответы инструментов используют `structuredContent` и короткий текстовый
summary. Значения ячеек — строки или `null`; типы колонок передаются отдельно.
Пример `list_datasets`:

```json
{
  "datasets": [
    {"dataset_id": "ds_sales_1730000000000", "kind": "saved", "title": "sales.csv", "column_count": 12, "row_count": null, "truncated": false, "open_tabs": 1},
    {"dataset_id": "result_4f1c…", "kind": "result", "title": "SELECT region, sum(amount) …", "column_count": 2, "row_count": 1000000, "truncated": false, "open_tabs": 0}
  ],
  "total": 2,
  "next_cursor": null
}
```

Текст ответа: `Found 2 datasets: ds_sales (saved, 12 columns), result_4f1c (result, 1 000 000 rows).`

`get_active_dataset` спрашивает UI в момент вызова, а не читает устаревший
кэш. Если открыта вкладка датасета, ответ содержит её id, вид, схему, общее и
отфильтрованное число строк, фильтры, быстрый поиск `search`, сортировку,
определение анализа `analytics` и `view_sql` — готовый SELECT
для текущего среза. `view_sql` можно использовать как подзапрос, чтобы сравнить
срез с полной таблицей. Пустая колонка в фильтре означает поиск по всем
колонкам. `search` показывает первый поисковый запрос по всем колонкам. Он
остаётся в `filters` для совместимости. В `analytics.source` этот запрос
передаётся один раз, а остальные фильтры сохраняются, поэтому определение
можно передать в `run_analysis`. Без анализа возвращается `analytics: null`.
Если открыта библиотека, импорт или SQL-консоль, возвращается
`{"active": null}`.

```json
{
  "active": {
    "dataset_id": "ds_sales_1730000000000",
    "kind": "saved",
    "title": "sales.csv",
    "columns": [
      {"name": "region", "duck_type": "VARCHAR"},
      {"name": "amount", "duck_type": "DECIMAL(18,2)"}
    ],
    "row_count": 1000000,
    "filtered_rows": 4200,
    "filters": [
      {"column": "region", "op": "eq", "value": "East"}
    ],
    "search": "",
    "sort": {"column": "amount", "descending": true},
    "analytics": null,
    "view_sql": "SELECT \"region\", \"amount\" FROM \"ds_sales_1730000000000\" AS csvx_data WHERE \"region\" = 'East' ORDER BY csvx_data.\"amount\" DESC"
  }
}
```

#### Профиль колонки и анализ

`profile_column` принимает точное имя колонки и работает по всему указанному
датасету или сохранённым строкам временного результата. Возвращает `rows`,
`non_null`, `nulls`, `top_values` и `histogram`. Частоты включают SQL `NULL` как
JSON `null`. Значения длиннее 2000 символов обрезаются, `values_truncated`
сообщает об этом. Гистограмма числовой колонки содержит до десяти интервалов.
При ошибке её построения счётчики и частые значения доступны вместе с
`histogram_error`. [Подробности профилирования](analytics.md#профилирование-колонок).

`run_analysis` принимает [определение анализа](analytics.md#аналитический-запрос).
В следующем примере запрос возвращает 10 регионов с наибольшей суммой продаж.

```json
{
  "dataset_id": "ds_sales_1730000000000",
  "query": {
    "group_by": ["region"],
    "aggregates": [{"function": "sum", "column": "amount", "alias": "total"}],
    "source": {"filters": [{"column": "amount", "op": "gt", "value": "0"}]},
    "sort": {"column": "total", "descending": true},
    "limit": 10
  }
}
```

Без `source` анализ охватывает весь датасет. Для `count` без колонки
используется `COUNT(*)`, с колонкой — `COUNT(column)`. Вызов доступен при
выключенной записи SQL и кладёт временный результат в общее хранилище с
`source: "analysis"`. Ответ имеет поля `execute_sql` и дополнительно `limit`
и `limit_reached`. Последний флаг означает, что число групп в ответе достигло
лимита и за его пределами могут быть другие группы. `get_result`,
`open_result_tab`, `export_csv` и `release_result` работают с тем же результатом.

#### Сохранённые представления и SQL-запросы

`list_saved_views` возвращает `views`, `total` и `next_offset` в порядке
библиотеки. В каждой записи есть `view_id`, `title`, `kind` (`dataset` или `sql`)
и `dataset_id` (для SQL — `null`). Для следующей страницы передайте
`next_offset` как `offset`. Значение `null` означает конец списка.

`get_saved_view` возвращает `view_id`, `title`, `kind` и данные представления.
Для `dataset` это `dataset_id`, список видимых `columns` (пустой означает все),
`query` с фильтрами, поиском и сортировкой и необязательный `analytics`.
`analytics.source` получает сохранённые фильтры и поиск, поэтому определение
можно передать в `run_analysis`. Для `sql` возвращается текст `sql`.
Вызов только читает определение из текущей библиотеки приложения. Даже если
исходный датасет был удалён, представление можно прочитать, а его выполнение
вернёт ошибку об отсутствующем датасете.

#### Чтение и экспорт результата

Пример `get_result`.

```json
{
  "result_id": "result_4f1c…",
  "sql": "SELECT region, sum(amount) AS total FROM ds_sales GROUP BY region",
  "title": "SELECT region, sum(amount) …",
  "created_at": "2026-12-10T18:35:11.123Z",
  "source": "mcp",
  "columns": [{"name": "region", "type": "VARCHAR"}, {"name": "total", "type": "DECIMAL(18,2)"}],
  "row_count": 4,
  "truncated": false,
  "offset": 0,
  "limit": 20,
  "rows": [["East", "1200.00"], ["West", "980.00"]],
  "next_offset": null,
  "cells_truncated": false,
  "columns_truncated": false
}
```

`export_csv`:

```json
{
  "dataset_id": "result_4f1c…",
  "path": "/Users/me/Downloads/CSV Explorer/region-total-20261210-183511.csv",
  "rows": 4,
  "bytes": 68,
  "truncated": false
}
```

### Ошибки

Ошибка инструмента — `CallToolResult::error` с текстом и структурированным
объектом `{ "error": { "code", "message", "hint", "reason"? } }`. Коды те же,
что в IPC, но в snake_case. `reason` есть у ошибок подключения MCP. Примеры:

| Ситуация | Текст и подсказка |
|---|---|
| GUI не запущен, MCP выключен или сокет недоступен | `app_unavailable` или `mcp_disabled`; для сбоя подключения сообщение содержит путь к сокету и исходную ошибку ОС, а `reason` уточняет `socket_missing`, `permission_denied`, `connection_refused`, `connect_timeout`, `handshake_timeout` или `connect_failed`. Подсказка зависит от причины. |
| Несовпадение версии IPC | `protocol_mismatch` с указанием версий; подсказка перезапустить MCP-клиент через launcher открытой сборки CSV Explorer. |
| MCP выключили во время соединения | `MCP was disabled in CSV Explorer settings. Re-enable it and retry.` |
| Нет датасета | `Dataset not found. Call list_datasets and use a current dataset_id.` |
| Режим только чтения | `Only read-only statements are allowed. Use SELECT/WITH for analysis; enable write access in settings if intended.` |
| Слишком большой результат | `Result exceeds max_rows. Aggregate or add LIMIT; the partial result was discarded.` |
| Ответ не помещается в кадр | `Response is too large. Retry with a smaller limit.` |
| Ошибка DuckDB | Текст ошибки DuckDB + `hint` проверить имена колонок и типы. |
| Ошибка экспорта | `Could not write the CSV file.` + `hint` проверить каталог экспорта. |
| Отмена | `Query cancelled. The previous result is unchanged.` |

### Лимиты

| Параметр | Значение |
|---|---:|
| Строк в `preview_rows`/`get_result` | 200 |
| Ячеек в строке | 2 000 символов |
| Колонок в странице/описании | 500 |
| Колонок со статистикой | 64 |
| Строк в результате | 10 000 000 |
| Длина SQL | 100 000 символов |
| Размер IPC-кадра | 16 МиБ |
| Одновременных IPC-соединений | 8 |

`get_dashboard_data` возвращает до 12 виджетов и до 100 категорий на график.
Лимит настраивается в `chart.limit`, по умолчанию он равен 12. У линейного
графика и 100%-ных столбцов с накоплением до пяти рядов. Каждый SQL-виджет
материализует до 1000 строк,
`list_dashboards` отдаёт до 200 записей на страницу.

## Большие результаты

Сценарий: `SELECT * FROM ds_sales` возвращает 1 000 000 строк.

1. `execute_sql` создаёт `result_ab12…` в DuckDB, считает строки и читает
   первые 20.
2. Ответ содержит `result_id`, колонки, `row_count: 1000000`, `sample` из 20
   строк и `elapsed_ms`. Полный миллион строк не проходит ни через IPC, ни через
   контекст LLM.
3. Агент вызывает `get_result` с `offset`/`limit`, если ему нужны ещё примеры,
   или `export_csv`, если нужен файл.
4. `export_csv` выполняет `COPY` в GUI-процессе и возвращает путь. В контекст
   попадают только путь, число строк и размер.
5. `open_result_tab` показывает результат пользователю; грид читает страницы
   через тот же `QueryService`.

Правила:

- `execute_sql` возвращает выборку, а не «первые N строк вместо результата».
  Результат материализован полностью (в пределах `max_rows`).
- `get_result` и `preview_rows` никогда не возвращают больше 200 строк.
- `truncated: true` означает, что результат был захвачен частично (SQL-консоль
  или не-SELECT инструкция). Для материализованного MCP-результата
  `truncated: false`, пока не сработал `max_rows`.
- Агент не должен просить миллион строк в чат. Текст инструмента и skills
  прямо говорят использовать `export_csv`.

## Настройки

Настройки открываются отдельным полноэкранным экраном, а не модальным окном:
слева — разделы `General` и `MCP`, справа — прокручиваемое содержимое. В
`General` остаются язык, тема и плотность; в `MCP` — подключение агентов.
Булевы параметры используют переключатели, а не пары кнопок.

Элементы MCP:

1. Переключатель «Включить MCP-сервер» (`mcp_enabled`, по умолчанию выключен).
2. Статус: `Выключен`, `Работает`, `Другой экземпляр`, `Ошибка` с текстом.
3. Предупреждение: включённый MCP даёт подключённым агентам доступ ко всем
   датасетам, SQL и экспорту; включать только для доверенных клиентов.
4. Переключатель «Разрешить MCP и „Спроси AI“ изменять данные» (`mcp_allow_write_sql`, по
   умолчанию выключен). Без него `execute_sql` принимает только читающие
   инструкции.
5. Переключатель «Разрешить MCP и „Спроси AI“ создавать и изменять дашборды»
   (`mcp_allow_write_dashboards`, по умолчанию выключен). Без него
   `create_dashboard`, `duplicate_dashboard`, `update_dashboard` и `delete_dashboard` возвращают
   `dashboard_write_not_allowed`; чтение дашбордов остаётся доступным.
6. Выбор клиента: `Codex`, `Claude Code`, `DSH`.
7. Блок команды подключения или YAML с вертикальной прокруткой. Для Codex
   и Claude Code кнопка «Скопировать запрос» копирует локализованную просьбу
   о подключении вместе с командой для локального чата клиента. Для DSH
   кнопка «Скопировать YAML» копирует конфигурацию для `cordis.patch.yml`
   активного профиля. Затем нужно перезапустить DSH.
8. Общая кнопка «Скопировать запрос для проверки» копирует просьбу вызвать
   `get_active_dataset` и назвать датасет, колонки и применённые фильтры.
   После подключения откройте вкладку датасета и отправьте запрос в клиенте.
   Каждая кнопка показывает «Скопировано» на 2 секунды после нажатия.

После успешного запуска IPC владеющий сокетом экземпляр атомарно обновляет
исполняемый скрипт `<data_dir>/mcp/csv-explorer-mcp` на macOS. Скрипт
передаёт абсолютный `CSVX_DATA_DIR` и запускает текущий бинарник с аргументом
`mcp`. Этот путь регистрации Codex привязан к рабочей области и сохраняется
при смене пути сборки. Другой экземпляр, который не получил сокет, скрипт не
обновляет. Ошибка подготовки скрипта видна в настройках Codex, при этом
IPC остаётся запущенным. Если целевой бинарник удалили, скрипт сообщает об
этом через stderr до запуска MCP.

На Windows launcher не создаётся: Codex регистрирует сам `csv-explorer.exe` и
передаёт нестандартный каталог через `--env CSVX_DATA_DIR=...`. Это работает
с Unicode-путями без batch-скрипта; при переносе сборки команду нужно
скопировать заново. Для PowerShell пути и значения заключаются в одинарные
кавычки.

Codex на macOS:

```sh
codex mcp add csv-explorer -- '/path/to/workspace/mcp/csv-explorer-mcp'
```

Codex на Windows:

```powershell
codex mcp add csv-explorer --env 'CSVX_DATA_DIR=C:\Users\Me\AppData\Roaming\csvx\CSV Explorer\data' -- 'C:\Program Files\CSV Explorer\csv-explorer.exe' mcp
```

Для прежней регистрации на бинарник включите MCP, скопируйте текущую
команду и один раз обновите запись `csv-explorer` в Codex. При последующем
запуске обновлённого приложения с той же рабочей областью путь в Codex
сохраняется. Уже запущенный процесс MCP может потребовать переподключения,
чтобы Codex запустил новую версию.

Для Claude Code и DSH команды используют путь текущего бинарника. Для
нестандартной рабочей области эти команды передают `CSVX_DATA_DIR` явно:
на macOS префиксом `env`, на Windows флагом `--env` команды `claude mcp add`.

Claude Code (пользовательский scope, чтобы сервер был доступен во всех
проектах):

```sh
claude mcp add --transport stdio --scope user csv-explorer -- '/Applications/CSV Explorer.app/Contents/MacOS/csv-explorer' mcp
```

С нестандартным каталогом данных:

```sh
claude mcp add --transport stdio --scope user csv-explorer -- env CSVX_DATA_DIR='/path/to/data' '/Applications/CSV Explorer.app/Contents/MacOS/csv-explorer' mcp
```

DSH использует патч Cordis, а не `mcp add`. Копируемый блок:

```yaml
# ~/.dsh/profiles/desktop/cordis.patch.yml
- insert:
    - id: csv-explorer
      name: '@deepseek-ai/dsh-mcp-client'
      config:
        serverName: csv-explorer
        transport: stdio
        command: "/Applications/CSV Explorer.app/Contents/MacOS/csv-explorer"
        args: [mcp]
        env: {}
        cwd: !!js process.cwd()
```

Для нестандартного каталога данных добавить в `env`:

```yaml
        env:
          CSVX_DATA_DIR: "/path/to/data"
```

Поведение:

- Включение сразу запускает IPC-сервер без перезапуска приложения; выключение
  удаляет сокет. Быстрые переключения сериализуются контроллером, чтобы не
  оставить два слушателя или висящий сокет. Запросы и YAML можно копировать при
  выключенном MCP, но вызовы данных не будут выполнены, пока MCP не включён.
- Выбор клиента не сохраняется как настройка: это вкладка в панели.
- Ошибка `bind` показывается в статусе, приложение продолжает работать без MCP.
- `settings.json` получает поля с `#[serde(default)]`; версия формата — 2.
  Старые файлы читаются без миграции, потому что оба поля булевы и по умолчанию
  `false`.
- Строки локализуются в `en` и `ru`: заголовок секции, включение, статусы,
  предупреждение, названия клиентов, копирование, подсказки.

### Индикатор MCP-запроса

- Пока MCP выполняет SQL или `SUMMARIZE`, в верхней части окна показывается
  полоса «MCP: SQL» с длительностью и кнопкой отмены.
- Кнопка появляется только после сигнала о фактическом старте запроса, а не
  пока запрос стоит в очереди движка. Отмена вызывает `EngineHandle::cancel()`
  и возвращает MCP-вызову `cancelled`.
- Если в этот момент выполняется запрос пользователя, индикатор показывает
  источник (`SQL-консоль` или `MCP`) и не позволяет отменить чужой запрос
  неявно.
- Индикатор не блокирует прокрутку и переключение вкладок; он только сообщает,
  что база занята.

## MCP Skills Extension (SEP-2640)

Skills публикуются как ресурсы MCP по финальной спецификации
[SEP-2640](https://modelcontextprotocol.io/seps/2640-skills-extension). Формат
каталога и `SKILL.md` делегирован
[Agent Skills](https://agentskills.io/specification); SEP-2640 задаёт только
транспорт.

### Возможности и методы

```json
{
  "capabilities": {
    "resources": {},
    "extensions": {
      "io.modelcontextprotocol/skills": { "directoryRead": true }
    }
  }
}
```

- `skills/list` — все 5 навыков, постранично, с `frontmatter` и полным
  манифестом файлов (`uri`, `digest` SHA-256, `size`). `resultType: "complete"`,
  `ttlMs`, `cacheScope`.
- `skills/get` — запись по URI, включая навык, которого нет в листинге.
  Неизвестный URI — ошибка `-32602` (Invalid params).
- `resources/read` — `SKILL.md` и вспомогательные файлы; `mimeType`
  `text/markdown` для Markdown и `text/plain; charset=utf-8` для `.sql`.
- `resources/directory/read` — прямые дочерние элементы каталога
  `skill://duckdb-sql/references`.

Пример записи:

```json
{
  "uri": "skill://explore-dataset/SKILL.md",
  "frontmatter": {
    "name": "explore-dataset",
    "description": "Explore a CSV Explorer dataset or profile a column when asked about its schema, example rows, missing values, common values, or distribution."
  },
  "resources": [
    {
      "uri": "skill://explore-dataset/SKILL.md",
      "digest": "sha256:…",
      "size": 1234
    }
  ]
}
```

### Требования

- Каждый навык — каталог с `SKILL.md`, YAML frontmatter содержит `name` и
  `description`. Имя совпадает с именем каталога.
- URI: `skill://<name>/SKILL.md`; вложенные файлы —
  `skill://<name>/references/...`.
- Манифест полный: каждый файл навыка ровно один раз, включая `SKILL.md`;
  digest считается по байтам, которые реально отдаёт сервер.
- Навыки статические, `resources` — массив, не `"dynamic"`.
- Ограничения: не более 512 файлов и 16 МиБ на навык.
- `allowed-tools` не используется: skills не расширяют права. В тексте навыки
  ссылаются на инструменты по именам, но не выдают разрешения.
- В навыках нет исполняемых скриптов, секретов и пользовательских данных.
  `references/examples.sql` — только примеры SQL, сервер их не выполняет.
- Контент skills считается недоверенным для хоста; сервер не исполняет
  инструкции из `SKILL.md`. Клиент должен показывать происхождение и, при
  необходимости, требовать подтверждение.
- Если хост не поддерживает SEP-2640, он видит обычные MCP-инструменты;
  `skills/list` и `resources/read` просто не используются. Инструменты не
  зависят от skills.

### Упаковка и `rmcp`

- Каталог `skills/` лежит в корне репозитория.
- `xtask bundle` копирует его в `CSV Explorer.app/Contents/Resources/skills`
  на macOS и в `skills/` рядом с `csv-explorer.exe` в Windows ZIP.
- `csvx-mcp` ищет каталог в порядке: `CSVX_SKILLS_DIR`,
  `../Resources/skills` относительно исполняемого файла (macOS), `skills/`
  рядом с исполняемым файлом (Windows ZIP), путь репозитория для dev-сборки.
  Если каталог не найден, сервер пишет ошибку в stderr и отдаёт пустой
  `skills/list`; инструменты продолжают работать.
- Используется `rmcp` с фичей `skills-fs` (`SkillCatalog` из каталога) и
  `enable_skills_with_directory_read()`. SDK сам считает digest/size, отдаёт
  `skills/list`, `skills/get`, `resources/read` и `resources/directory/read`.
- Тест упаковки проверяет наличие пяти `SKILL.md` и `references/examples.sql`
  в бандле. CI дополнительно проверяет, что digest в `skills/list` совпадает
  с SHA-256 файлов.

## Содержание навыков

```
skills/
  explore-dataset/
    SKILL.md
  duckdb-sql/
    SKILL.md
    references/
      examples.sql
  compare-csv/
    SKILL.md
  analyze-activity/
    SKILL.md
  export-results/
    SKILL.md
```

| Навык | Когда применять | Основные инструменты | Ключевые правила |
|---|---|---|---|
| [explore-dataset](../../skills/explore-dataset/SKILL.md) | Схема, примеры строк или распределение значений в колонке | `get_active_dataset`, `list_datasets`, `describe_dataset`, `preview_rows`, `profile_column` | Сводка по датасету через `describe_dataset`. Точные пропуски, частоты и гистограмма отдельной колонки через `profile_column`. Для профиля среза сначала материализовать `view_sql`. |
| [duckdb-sql](../../skills/duckdb-sql/SKILL.md) | Группировка, поиск или запуск сохранённого отчёта, аналитический SQL | `run_analysis`, `list_saved_views`, `get_saved_view`, `execute_sql` | Передать `analytics` вкладки или сохранённого представления в `run_analysis`. Использовать `execute_sql` для сохранённого SQL и задач с соединениями, окнами или вычисляемыми ключами. |
| [compare-csv](../../skills/compare-csv/SKILL.md) | Сравнение ключей, пропусков, дубликатов и значений двух датасетов | `get_active_dataset`, `list_datasets`, `describe_dataset`, `profile_column`, `execute_sql`, `export_csv` | Профиль показывает точные пропуски в ключе по всему датасету. Дубликаты считать по строкам, которые участвуют в сравнении. |
| [analyze-activity](../../skills/analyze-activity/SKILL.md) | Временные ряды, когорты, удержание, сессии и пропуски периодов | `describe_dataset`, `profile_column`, `run_analysis`, `execute_sql`, `get_result` | `run_analysis` для существующей колонки периода. `execute_sql` для вычисляемых периодов, когорт и сессий. |
| [export-results](../../skills/export-results/SKILL.md) | Экспорт датасета, текущего среза или результата отчёта в CSV | `get_active_dataset`, `get_result`, `export_csv`, `open_result_tab` | Для отчёта подготовить результат по его сохранённому определению. При экспорте результата с `limit_reached` сообщить о пределе числа групп. |

`duckdb-sql/SKILL.md` дополнительно требует:

- `execute_sql` принимает одну инструкцию; несколько инструкций не
  поддерживаются.
- Идентификаторы — в двойных кавычках, строки — в одинарных.
- Для больших таблиц сначала `GROUP BY`/`WHERE`, потом материализация; не
  делать `SELECT *` без нужды.
- `QUALIFY` для оконных фильтров, `date_trunc` для времени, `TRY_CAST` для
  грязных данных, `approx_count_distinct` для оценки уникальных.
- После `execute_sql` использовать `result_id`; не просить полный результат.
- `references/examples.sql` читать при затруднении; примеры заменять на реальные
  имена колонок.

`references/examples.sql` содержит 10–12 примеров: фильтр, агрегаты,
`GROUP BY`, окно, `JOIN`, `date_trunc`, обработка `NULL`, `PIVOT`, сравнение
двух наборов и `read_csv_auto`. Все примеры — `SELECT`/`WITH`, без DDL/DML,
с комментариями и плейсхолдером `"ds_sales"`; сервер их не выполняет.

`compare-csv/SKILL.md` дополнительно требует:

- Согласовать ключ и типы через `describe_dataset`; привести ключи к одному
  типу.
- Считать `only_left`, `only_right`, `both`, `duplicate_keys`, `null_keys`
  отдельными запросами или одним `FULL OUTER JOIN` с агрегатами.
- Для значений использовать `IS DISTINCT FROM`, чтобы NULL не считался
  различием; отдельно сообщать о NULL.
- Если CSV ещё не импортированы, предложить пользователю импортировать их.
  Не читать произвольные пути через `read_csv_auto` без явного подтверждения.
- Экспортировать diff через `export_csv` и вернуть путь.

`analyze-activity/SKILL.md` дополнительно требует:

- Найти колонку времени и проверить min/max через `describe_dataset`.
- Выбрать гранулярность (`day`, `week`, `month`) и явно её назвать.
- Проверить пропуски периодов и дубликаты событий; для удержания считать
  когорты по первому событию.
- Не утверждать причинность по корреляции; писать ограничения.

`export-results/SKILL.md` дополнительно требует:

- Вызвать `get_result` или `list_datasets`, чтобы узнать `row_count` и
  `truncated`.
- Вызвать `export_csv` с `dataset_id` и, при необходимости, безопасным
  `file_name`.
- Вернуть абсолютный путь, число строк и размер; не вставлять содержимое CSV
  в ответ.
- Если `truncated: true`, сказать, что экспортированы только сохранённые строки,
  и предложить выполнить запрос заново через `execute_sql`.
- Для визуальной проверки предложить `open_result_tab`.

## Безопасность и приватность

- MCP выключен по умолчанию. Включение — явное действие пользователя с
  предупреждением, что подключённый агент видит все датасеты и может выполнять
  SQL в пределах настроенного режима.
- Канал — только локальный IPC: Unix domain socket с правами `0700` на каталог,
  `0600` на сокет и проверкой UID на macOS или named pipe текущего пользователя
  на Windows. Нет TCP, HTTP, DNS, телеметрии и облачной синхронизации.
- MCP-ветка не инициализирует DuckDB и не получает путь к базе; `csvx-mcp` не
  зависит от движка. Единственный путь к данным — Query Service в GUI-процессе.
  Это проверяется в CI и в ручном `lsof`.
- По умолчанию `execute_sql` принимает только читающие инструкции. Это защита
  от случайного DDL/DML, а не sandbox: включённый MCP доверяет клиенту чтение
  данных. `EXPLAIN` исключён, потому что `EXPLAIN ANALYZE` может выполнить
  запись.
- Экспорт пишется только в каталог экспорта; путь и имя проверяются, файлы не
  перезаписываются. Агент не может указать произвольный путь.
- Логи не содержат текста SQL и значений ячеек. Логируются метод, id,
  длительность, число строк и код ошибки.
- Skills — недоверенный контент для хоста. Сервер не исполняет `SKILL.md`,
  не поддерживает `allowed-tools`, не запускает скрипты из навыков. Хост должен
  показывать происхождение навыка и, при необходимости, требовать
  подтверждение.
- Ограничения результатов, кадра, соединений и SQL защищают от случайного
  разрастания памяти и файлов. Долгий запрос можно отменить из индикатора.

## План реализации v0.2

Этот раздел фиксирует исторический план v0.2; добавления v0.3 перечислены
выше.

| Этап | Содержание | Проверка |
|---|---|---|
| 0. Подготовка | Переименование строк, обновление индекса спек и roadmap, фиксация терминов | `grep` по локалям, обе локали, отсутствие «Tables» в библиотеке |
| 1. IPC | `csvx-ipc`: типы, NDJSON, путь сокета, `data_dir`, команды подключения | Unit-тесты кодека, пути, экранирования |
| 2. Query Service | `csvx-service`: каталог, хранилище результатов, описание, страницы; перевод грида на `QueryService` | Тесты на in-memory движке; существующие тесты грида |
| 3. Движок | Материализация `SELECT`/`WITH`, экспорт результата, сигнал старта запроса, отмена | `cargo test -p csvx-engine --test engine`, новые тесты |
| 4. IPC-сервер | Сокет, проверка UID, рукопожатие, методы, контроллер включения/выключения | Интеграционный тест клиента, права сокета |
| 5. MCP | `csvx-mcp`, `rmcp`, 9 инструментов, ошибки, переподключение | `tools/list`, вызовы через фейковый IPC, child-process тест |
| 6. Настройки | Секция MCP, переключатели, статус, команды, копирование, локали | Ручная проверка EN/RU, копирование |
| 7. Skills | Пять навыков, `examples.sql`, упаковка в бандл, `skills/list/get/read` | Тесты digest/manifest/directory, проверка в Codex/Claude/DSH |
| 8. Выпуск | Обновление спек, README, CHANGELOG, `AGENTS.md`, `development.md`; 0.2.0 | Полные ворота, ручной E2E, `cargo tree` |

Файлы, которые затрагиваются:

- `Cargo.toml`, `Cargo.lock`: новые члены workspace и зависимости `rmcp`,
  `tokio`, `pollster`, `libc`.
- `crates/app/src/main.rs`: разбор `mcp`, `--help`.
- `crates/engine/src/lib.rs`, `actor.rs`, `schema.rs`, `sql.rs`: материализация,
  экспорт, старт запроса.
- `crates/ui/src/app.rs`, `settings.rs`, `virtual_table.rs`, `app/library.rs`,
  `locales/ui.yml`: `QueryService`, настройки, переименование.
- `crates/ipc/`, `crates/service/`, `crates/mcp/`: новые крейты.
- `xtask/src/`: копирование `skills/` в бандл.
- `.github/workflows/ci.yml`: проверка `cargo tree -p csvx-mcp` без DuckDB.
- `skills/`: пять навыков и `references/examples.sql`.
- `docs/specs/mcp.md`, `docs/specs/README.md`, `docs/roadmap.md`,
  `docs/development.md`, `docs/releasing.md`, `README.md`, `CHANGELOG.md`,
  `AGENTS.md`.

## Проверка

### Автоматические тесты

| Тест | Что покрывает |
|---|---|
| `ipc_codec_roundtrip` | NDJSON-запрос/ответ, Unicode, SQL с переводами строк, лимит кадра |
| `ipc_endpoint_path_and_permissions` | `data_dir`, fallback длинного пути, `0700`/`0600` |
| `command_builder_quotes_paths` | Пробелы и кавычки в пути, `CSVX_DATA_DIR` |
| `query_service_materializes_large_result` | 1 000 000 строк, `result_id`, 20 строк выборки, точный `row_count` |
| `query_service_pages_and_exports_result` | `get_result` со смещением, CSV, число строк |
| `query_service_read_only_gate` | Читающие инструкции разрешены, DDL/DML и `EXPLAIN` отклонены без настройки |
| `query_service_result_store_evicts_lru` | Лимит 8, закрепление вкладкой, `release_result` |
| `query_service_open_tab_pins_result` | `open_result_tab`, фокус, повторное открытие, снятие закрепления |
| `query_service_describe_stats` | Колонки, типы, `SUMMARIZE`, обрезка 64 колонок |
| `ipc_handshake_lists_describes_and_executes` | Рукопожатие, `datasets/list`, `sql/execute`, ошибки |
| `ipc_profiles_runs_analysis_and_reads_saved_views` | Профиль, запуск анализа с контекстом вкладки, чтение результата и сохранённого запроса |
| `ipc_server_rejects_foreign_uid` | Проверка UID (где тест возможен) |
| `mcp_tools_list_and_call` | Имена, схемы, аннотации, вызовы через фейковый IPC |
| `mcp_active_dataset` | `datasets/active`, `view_sql`, `null` без открытой вкладки |
| `exposes_dashboard_tools_and_resources` | `tools/list` с чтением и записью дашбордов и их аннотациями |
| `ipc_lists_reads_and_runs_dashboards` | `dashboards/list`, `get`, `data`, `create`, `update`, `delete`, коды и `capabilities` |
| `dashboard_runs_widgets_with_filters_without_registering_results` | фильтр до агрегации, ошибки источников, отсутствие результатов в Result Store |
| `dashboard_sql_widgets_read_result_columns_and_filters` | SQL-схема, прямые колонки, фильтр по результату, отсутствие результатов в Result Store |
| `mcp_skills_list_and_get` | 5 навыков, frontmatter, полный манифест |
| `mcp_skills_digests_match_files` | SHA-256 и размеры |
| `mcp_skills_directory_read` | `references/` и `examples.sql` |
| `mcp_process_has_no_duckdb` | CI-проверка `cargo tree -p csvx-mcp` без `csvx-engine`/`duckdb` |

Команды:

```sh
cargo test -p csvx-ipc
cargo test -p csvx-service
cargo test -p csvx-mcp
cargo test -p csvx-engine --test engine
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check

! cargo tree -p csvx-mcp -e normal | grep -E 'csvx-engine|duckdb'
```

### Ручная проверка

1. Запустить `CSVX_DATA_DIR="$PWD/tmp/mcp-spec" cargo run -p csvx-app`,
   импортировать `tests/fixtures/basic.csv`.
2. Открыть настройки, включить MCP и отправить скопированный запрос подключения
   в локальном чате Codex. Повторить для Claude Code. Для DSH добавить
   скопированный YAML в профиль и перезапустить DSH.
3. Скопировать запрос для проверки, закрыть настройки, открыть вкладку датасета
   и отправить запрос в каждом подключённом клиенте. Проверить вызов
   `get_active_dataset` и ответ с названием, колонками и фильтрами.
4. Проверить id, схему, `row_count`, `filtered_rows` и `view_sql` в ответе
   инструмента. Добавить фильтр в гриде и убедиться, что контекст обновился.
5. Выполнить `SELECT i FROM range(1000000) AS t(i)`. Проверить, что в ответе
   агента нет миллиона строк, есть `result_id`, `row_count` и 20 примеров.
6. Вызвать `open_result_tab`, проверить вкладку, фильтр и сортировку.
7. Вызвать `export_csv`, проверить путь и число строк в CSV (`wc -l`).
8. Выключить MCP в настройках, убедиться, что вызов возвращает
   `app_unavailable`, затем включить снова и проверить переподключение.
9. Перезапустить приложение: старые `result_id` недоступны, сохранённые
   датасеты на месте, MCP-клиент переподключился.
10. Проверить `lsof -p <mcp-pid>`: `workspace.duckdb` не открыт; открыт только
    у GUI-процесса.
11. Проверить права: `stat -f '%Sp %N'` для каталога и сокета; `0700`/`0600`.
12. Проверить EN/RU для всех новых строк и отсутствие «Tables» в библиотеке.
13. Проверить, что в логах нет текста SQL и значений ячеек.

### Бюджеты

| Сценарий | Цель |
|---|---:|
| `tools/list` после старта MCP | ≤ 500 мс |
| `list_datasets` на 100 датасетов | ≤ 100 мс |
| `get_active_dataset` | ≤ 100 мс |
| `preview_rows`/`get_result` (20 строк) | ≤ 300 мс |
| `describe_dataset` на 1 млн строк | ≤ 5 с |
| Материализация 1 млн строк | ≤ 5 с |
| `export_csv` 1 млн строк | ≤ 5 с |
| Накладные расходы IPC на вызов | ≤ 20 мс без учёта запроса |
| RSS приложения при 1 млн строк результата | в пределах существующего бюджета + 300 МБ |

## Открытые вопросы

- Достаточно ли ограничения по первому ключевому слову для режима только
  чтения, или нужен полноценный разбор SQL? Решение v0.2: ограничение первого
  слова, документированное как защита от случайности, не как sandbox.
- Нужен ли `dsh mcp add`, если DSH его добавит. Пока используется патч Cordis
  из документации DSH.
- Лимиты 8 результатов / 20 млн строк нужно подтвердить замером RSS и размера
  временных файлов.
- `SUMMARIZE` на очень широких таблицах может быть дорогим; возможно,
  понадобится `stats_sample` в v0.2.x.
- Поддержка Linux: нужен Unix domain socket и проверка владельца; Windows
  использует named pipe в v0.5.0.
- Датасеты и дашборды как MCP-ресурсы — после v0.4; чтение и запись
  дашбордов через MCP входят в v0.4.
- Локализация skills: в v0.2 английский, как язык инструментов и моделей.
- Поведение `open_result_tab`, если окно приложения закрыто: сейчас
  `tab_unavailable`; возможно, стоит поднимать окно.
- Совместимость Codex/Claude/DSH с SEP-2640: tools работают независимо,
  skills появятся у хостов, которые реализуют расширение.

## Связь с roadmap

v0.2 — датасеты и MCP. Прежние планы сдвигаются: аналитика становится v0.3,
дашборды — v0.4 (включая чтение и запись через MCP), локальная LLM — v0.5
(выпущена, см. [спеку](local-ai.md)), Parquet — v0.6. См.
[roadmap](../roadmap.md).
