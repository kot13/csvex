# AGENTS.md

## Before changing code

- Open the [spec index](docs/specs/README.md) for import, the dataset grid, SQL
  execution or completion, the library, session restore, or settings.
- Use the [development guide](docs/development.md) for builds, checks, and
  benchmarks, the [release guide](docs/releasing.md) for distribution, and
  the [roadmap](docs/roadmap.md) for planned features and open decisions.
- Read the relevant [engine integration tests](crates/engine/tests/engine.rs)
  before changing import, paging, filters, SQL, export, saved tables or cancellation.

## Invariants

- Use `EngineHandle` for all database work. The dedicated engine thread owns
  one DuckDB connection and serializes requests. Apply async results to GPUI
  entities on the UI thread via `update_in` or `this.update` and release locks
  before awaiting.
- Grid and dataset reads go through `QueryService`, which wraps the same
  `EngineHandle` and owns the result store. Do not add a second DuckDB
  connection or engine for MCP. Keep `csvx-mcp` free of `csvx-engine`/`duckdb`
  so the MCP process cannot open `workspace.duckdb`.
- For app-generated SQL, validate app-created identifiers and quote identifiers
  with `csvx_engine::sql::quote_ident`, including names with spaces. Bind input
  values as parameters and use `quote_literal` where a SQL literal is required.
- Localize user-facing UI text with `t!("key")` and add both `en` and `ru`
  entries to [ui.yml](crates/ui/locales/ui.yml). SQL keywords, DuckDB types and
  DuckDB error text are exceptions.
- Preserve `settings.json`, `workspace.json` and `workspace.duckdb` on upgrade.
  Use `#[serde(default)]` for new persisted fields and migrate version changes.
- Use `gpui_kit::*` and `gpui_kit::component` as the entry points to GPUI.
  Declare GPUI dependencies and features through `gpui-kit` in
  [Cargo.toml](Cargo.toml), which also documents the patches used for stable Rust.
- Keep the app local-only. The only network access is an explicit
  user-requested local model download from Settings; no telemetry, auto-update,
  cloud sync or background network calls.
- Keep changes focused. Let Cargo update `Cargo.lock` and keep build output,
  local workspaces and DuckDB files out of commits.

## Verification

Run the workspace gates for code changes. Reuse an existing `target/` when
possible because the first build compiles DuckDB from source.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Add a unit or engine integration test for changed behavior. Test pure logic
without a GPUI window. Verify both locales for changed UI strings. Update the
relevant spec when behavior changes and the relevant guide when setup,
usage, or release steps change. Report changed files, commands run, and any
unverified behavior, including UI checks that still need a manual pass.
