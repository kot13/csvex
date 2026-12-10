# AGENTS.md

Instructions for coding agents working on **CSV Explorer** (Rust + GPUI Kit + DuckDB,
macOS). Read this before changing code.

## Start here

- **`PLAN.md`** is the authoritative product and architecture plan, including scope
  decisions and the SQL-autocomplete implementation notes (§14). Read the section your
  task touches before editing.
- **`README.md`** covers install, measured performance, packaging, CI and release
  workflows.
- **`crates/engine/tests/engine.rs`** is the executable contract for import, paging,
  filtering, SQL, export, saved tables and cancellation.

This file is about how to work in this repo. It deliberately does not repeat the
architecture or feature list from `PLAN.md`/`README.md`.

## Commands

| Task | Command |
|---|---|
| Format | `cargo fmt --all` |
| Format check | `cargo fmt --all -- --check` |
| Lint (CI gate) | `cargo clippy --workspace --all-targets -- -D warnings` |
| All tests | `cargo test --workspace` |
| Engine tests only | `cargo test -p csvx-engine --test engine` |
| Run the app | `cargo run -p csvx-app` |
| Isolated data dir | `CSVX_DATA_DIR=$PWD/tmp/data cargo run -p csvx-app` |
| Headless import smoke | `CSVX_DATA_DIR=$PWD/tmp/data CSVX_OPEN_FILE=$PWD/tmp/generated.csv CSVX_AUTO_IMPORT=1 cargo run -p csvx-app` |
| Generate fixture | `cargo run -p xtask -- gen --rows 2000000 --cols 20 --out tmp/generated2m.csv` |
| Engine benchmark | `cargo run --release -p csvx-engine --example import_bench -- tmp/generated2m.csv` |
| Debug bundle | `cargo build -p csvx-app && cargo run -p xtask -- bundle --debug --no-dmg` |

The first build compiles DuckDB from source and is slow. Reuse the existing `target/`
when possible; CI uses `macos-15` and macOS 12.0 deployment target.

## Invariants

1. **The UI thread never blocks on DuckDB.** All database work goes through
   `EngineHandle`; the engine owns one `Connection` on a dedicated thread and serialises
   requests
   (`crates/engine/src/lib.rs`, `crates/engine/src/actor.rs`). Do not open a second
   connection from the UI and do not call `duckdb` directly in `crates/ui`.
2. **SQL is built safely.** Quote schema identifiers with
   `csvx_engine::sql::quote_ident`, escape literals with `quote_literal`, and bind values
   as parameters. Never interpolate user input into SQL. Table names created by the app
   are validated; user-visible names may contain spaces and must stay quoted.
3. **Every user-visible string is localised.** Use `t!("key")` and add both `en` and `ru`
   entries to `crates/ui/locales/ui.yml`. SQL keywords, DuckDB types and DuckDB error
   text are exceptions.
4. **User data survives upgrades.** `settings.json`, `workspace.json` and
   `workspace.duckdb` belong to the user. Add `#[serde(default)]` for new fields; change
   a version only together with a migration. Never silently drop persisted state.
5. **GPUI Kit is pinned and patched.** Use `gpui_kit::*` and `gpui_kit::component`; do not
   add direct `gpui`/`gpui-component` dependencies. If a component feature is needed,
   enable the matching feature on `gpui-kit` in the workspace `Cargo.toml`. `vendor/`
   exists to keep GPUI 0.3.16 building on stable Rust; do not remove or rewrite it
   casually.
6. **State lives on the UI thread.** GPUI `Entity` values are UI-thread state. Engine
   results come back over async channels and are applied in `update_in`/`this.update`.
   Never hold a lock across an `.await` on the UI thread.
7. **Local-only application.** No network calls, telemetry, auto-update or cloud sync.
8. **Keep changes focused.** Match the existing style, do not reformat unrelated files,
   and add a test for behaviour you change. Comments explain non-obvious *why*, not *what*.

## Where to change what

| Change | Files |
|---|---|
| SQL console, editor, layout | `crates/ui/src/app.rs`, `crates/ui/src/sql_completion.rs`, `crates/ui/locales/ui.yml` |
| SQL completion / schema catalog | `crates/ui/src/sql_completion.rs`, `crates/engine/src/actor.rs`, `crates/engine/src/lib.rs`, `crates/engine/src/schema.rs` |
| Table grid, filters, sort, selection | `crates/ui/src/virtual_table.rs` |
| Import preview and import flow | `crates/ui/src/app/import.rs`, `crates/engine/src/actor.rs` |
| Table library | `crates/ui/src/app/library.rs` |
| Session restore and tab state | `crates/ui/src/session.rs` |
| Settings, theme, density, locale | `crates/ui/src/settings.rs`, `crates/ui/src/i18n.rs` |
| macOS menu, dialogs, window | `crates/ui/src/desktop.rs`, `crates/ui/src/desktop/macos.rs` |
| CSV/TSV parsing and SQL builders | `crates/engine/src/sql.rs`, `crates/engine/src/schema.rs` |
| Packaging, `.app`, DMG | `xtask/src/main.rs` |
| CI and release | `.github/workflows/ci.yml`, `.github/workflows/release.yml` |
| Fixtures and integration tests | `tests/fixtures/`, `crates/engine/tests/engine.rs` |

Before adding a crate, check whether `gpui-kit`, `gpui-kit::component` or an existing
dependency already exposes the API. Adding `gpui`/`gpui-component` directly can pull in a
second copy or a mismatched feature set; use the `gpui-kit` re-exports instead.

## GPUI and SQL editor notes

These are easy to get wrong and directly affect the SQL-autocomplete work in `PLAN.md` §14:

- The SQL console uses `EditorState`, the code-editor kind that owns
  `lsp()`/`lsp_mut()`. It is created as
  `EditorState::new(window, cx).language("sql")` and rendered with the `Editor` element.
  `TextareaState` has no completion fields; do not switch back to it for the SQL editor.
- SQL syntax highlighting is enabled by the `tree-sitter-sql` feature on `gpui-kit` in
  the workspace `Cargo.toml`; keep it enabled.
- The completion menu displays exactly what `CompletionProvider` returns and does not
  filter by the typed query. Filter, rank and cap items in the provider.
- `insert_completion` prefers `CompletionItem.text_edit`; if you set `insert_text`, it
  inserts at the caret without replacing the typed prefix. The SQL planner returns
  explicit `text_edit` ranges; keep that contract when changing insertion.
- `ShowCompletions` has no default key binding. The workspace binds `⌃Space` with the
  `"mode == editor"` context predicate; automatic opening is driven by
  `CompletionProvider::is_completion_trigger`.
- The editor's completion overlays are rendered by the `Input` element after
  `gpui_kit::init(cx)`; do not build a second popup layer.
- SQL completion reads an in-memory `Catalog` fetched by `EngineHandle::catalog()`. Do
  not call the engine from `CompletionProvider::completions`; refresh the catalog from
  the workspace instead.
- SQL result snapshots preserve scalar column types (`TIMESTAMP`, `DATE`, `DECIMAL`,
  integer widths, `BOOLEAN`, `VARCHAR`) through `snapshot_type` and `store_result`.
  Do not collapse them to `VARCHAR`; the grid header and sorting depend on the type.
- If a field or command is missing, inspect the vendored/registry source first:
  `.cargo/registry/src/*/gpui-base-0.13.0/src/input` and
  `.cargo/registry/src/*/gpui-component-0.13.0/src/input`.

## Definition of done

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] New or changed behaviour has a unit or engine integration test; pure logic is
      tested without a GPUI window.
- [ ] User-visible text exists in both `en` and `ru`.
- [ ] Engine calls are asynchronous from the UI and do not block it.
- [ ] `PLAN.md`/`README.md` updated when scope, commands or behaviour change.
- [ ] The final report names the files changed, the commands run, and any unverified
      area (especially UI behaviour that needs a manual check).

Do not commit `target/`, `dist/`, `tmp/`, `.cargo/`, `*.duckdb` or `*.duckdb.wal`; they
are ignored on purpose. Do not edit `Cargo.lock` by hand; let Cargo update it.
