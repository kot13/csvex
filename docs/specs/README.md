# Спецификации CSV Explorer

| Если задача затрагивает | Читать | Точки входа в код |
|---|---|---|
| Открытие CSV/TSV, определение схемы, предпросмотр, импорт, прогресс или отмену | [Импорт CSV/TSV](import.md) | [UI импорта](../../crates/ui/src/app/import.rs), [движок](../../crates/engine/src/actor.rs), [построение SQL](../../crates/engine/src/sql.rs) |
| Пагинацию, фильтры, сортировку, итоги, выделение или экспорт представления | [Датасет и грид](table-view.md) | [UI датасета](../../crates/ui/src/virtual_table.rs), [построение SQL](../../crates/engine/src/sql.rs) |
| Выполнение и отмену SQL, черновики, типы результата или экспорт результата | [SQL-консоль](sql-console.md) | [SQL-консоль](../../crates/ui/src/app.rs), [движок](../../crates/engine/src/actor.rs), [CSV из снимка](../../crates/ui/src/delimited.rs) |
| Подсветку редактора, каталог схемы, предложения, кавычки или вставку подсказки | [SQL-автокомплит](sql-completion.md) | [Планировщик подсказок](../../crates/ui/src/sql_completion.rs), [SQL-консоль](../../crates/ui/src/app.rs), [каталог движка](../../crates/engine/src/actor.rs) |
| Библиотеку, восстановление вкладок, хранение состояния, язык, тему или плотность | [Рабочая область](workspace.md) | [Библиотека](../../crates/ui/src/app/library.rs), [сессия](../../crates/ui/src/session.rs), [настройки](../../crates/ui/src/settings.rs) |
| Переименование таблиц в датасеты, MCP-сервер, IPC, инструменты, настройки подключения или skills | [MCP-сервер и датасеты](mcp.md) — v0.2 | [Рабочая область](../../crates/ui/src/app.rs), [настройки](../../crates/ui/src/settings.rs), [движок](../../crates/engine/src/lib.rs) |

Спеки описывают текущее поведение, ограничения и способы проверки.
[mcp.md](mcp.md) покрывает v0.2: датасеты, `csvx-ipc`, Query Service,
IPC-сервер, MCP на `rmcp`, настройки и SEP-2640 skills. При изменении поведения
обновляйте соответствующую спеку и тесты. Правила разработки находятся в
[AGENTS.md](../../AGENTS.md), будущие направления — в [roadmap](../roadmap.md).
