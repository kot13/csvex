<p align="center">
  <img src="assets/csv-explorer.png" width="112" alt="CSV Explorer icon">
</p>

# CSV Explorer

A fast, native CSV/TSV explorer for macOS built with **Rust + GPUI Kit + DuckDB**.
DuckDB does the heavy lifting — parsing, typing, filtering, sorting, aggregation, SQL
and export — while the UI only renders the rows on screen. Files of 1–2 GB and 10–20
million rows are a normal working scenario, not a special mode.

[Download](https://github.com/kot13/csvex/releases/latest) ·
[CI](https://github.com/kot13/csvex/actions/workflows/ci.yml) ·
[Releases](https://github.com/kot13/csvex/actions/workflows/release.yml) ·
[Plan](PLAN.md)

**Version 0.1.1** — the 0.1.0 MVP plus SQL autocomplete and typed SQL results.

**What's new in 0.1.1**

- SQL console with `tree-sitter-sql` highlighting and schema-aware autocomplete for
  tables, columns, keywords and DuckDB functions.
- SQL result tables preserve scalar column types (`TIMESTAMP`, `DATE`, `DECIMAL`,
  integer widths, `BOOLEAN`, `VARCHAR`) instead of displaying everything as `VARCHAR`.
- Deterministic engine shutdown, removing a teardown race on exit.

## Install (macOS 12+)

1. Open the [latest release](https://github.com/kot13/csvex/releases/latest) and download
   the DMG for your Mac:
   - **Apple Silicon** (M1–M4): `CSV-Explorer-0.1.1-arm64.dmg`
   - **Intel**: `CSV-Explorer-0.1.1-x86_64.dmg`
2. Open the DMG and drag **CSV Explorer** into **Applications**.
3. Launch it from Applications.

The current release is **ad-hoc signed and not notarized**. On first launch macOS may
show *“Apple could not verify CSV Explorer”*. Allow it once via
**System Settings → Privacy & Security → Open Anyway**, or remove the quarantine flag:

```sh
xattr -dr com.apple.quarantine "/Applications/CSV Explorer.app"
```

Signed and notarized builds are produced automatically when the signing secrets are
configured in the repository (see [Releases and signing](#releases-and-signing)).

## Features

- Native macOS app (GPUI Kit) with English/Russian UI, System/Light/Dark themes and
  comfortable/compact density; changes apply immediately and persist.
- Native file picker (`⌘O`), CSV/TSV schema detection via `sniff_csv` + `DESCRIBE`,
  and a preview of the first 100 rows before importing.
- Full-file type detection up to 50 MiB, with sampling for larger files. See the
  [import spec](docs/specs/import.md) for details.
- Import progress from DuckDB (`percentage` / rows processed) and cancellation through
  DuckDB's interrupt handle.
- Table library on launch: saved tables can be reopened or deleted without touching the
  source CSV.
- Multiple table tabs and multiple import previews, each with its own filter and sort
  state; tabs, filters and sort order are restored from `workspace.json` on the next launch.
- Virtualized table with a 500-row page cache — pages load while scrolling, so the grid
  addresses 10M+ rows without holding them in memory.
- Cell and range selection, a details panel for the full value, and copy (`⌘C`).
- Multi-condition filters (all conditions must match), cross-column search, column
  picker, sorting, row counts and `SUM` aggregates.
- Export the current filtered and sorted view to CSV.
- SQL console: syntax-highlighted editor with schema-aware autocomplete for tables,
  columns, keywords and DuckDB functions, run/cancel, a result grid with sorting and
  filtering, and export of the full result (not just the displayed 20,000 rows).
- Engine on a dedicated thread; the UI never blocks on DuckDB.
- Integration tests covering inspect/import/page/filter/sort/stats/SQL/export,
  saved tables and cancellation.

Not yet: cell editing, charts/dashboards, JOIN builder, drag & drop, Parquet/
Excel/JSON, Windows/Linux builds, auto-update, Mac App Store.

## Measured locally

Apple M1, debug build (release builds are faster):

| Fixture | Inspect | Import | DB size |
|---|---|---|---|
| 306 MB / 2M rows | 1.5 s | 2.3 s (~142 MB/s) | 49 MB |
| 997 MB / 6.5M rows | 1.5 s | 6.5 s (~160 MB/s) | 155 MB |
| 2.0 GB / 13M rows | 1.6 s | 13.3 s (~157 MB/s) | 312 MB |

Import progress events arrive throughout (e.g. 0% → 13% → 26% → … → 100%). The 1 GB
scenario stays well inside the 30 s budget and the 2 GB scenario inside the 60 s budget.

## Run

Requirements: macOS 12+, Rust 1.88+ (edition 2024), Xcode command line tools.
The first build compiles DuckDB from source and takes several minutes.

```sh
cargo run -p csvx-app
```

Data is stored in:

```text
~/Library/Application Support/dev.csvx.CSV Explorer/
  workspace.duckdb
  settings.json
  workspace.json      # open tabs, filters, sort, active tab
```

For sandboxed/CI runs, point the data directory elsewhere:

```sh
CSVX_DATA_DIR=$PWD/tmp/data cargo run -p csvx-app
```

For a headless smoke test of the whole import path, skip the file dialog:

```sh
CSVX_DATA_DIR=$PWD/tmp/data \
CSVX_OPEN_FILE=$PWD/tmp/generated.csv \
CSVX_AUTO_IMPORT=1 \
cargo run -p csvx-app
```

Generate a fixture with:

```sh
cargo run -p xtask -- gen --rows 2000000 --cols 20 --out tmp/generated2m.csv
```

Measure the engine without the UI:

```sh
cargo run --release -p csvx-engine --example import_bench -- tmp/generated2m.csv
```

## Test

```sh
cargo test --workspace
```

## Packaging

Build a local `.app` (ad-hoc signed) from the debug or release binary:

```sh
cargo build -p csvx-app
cargo run -p xtask -- bundle --debug
open "dist/CSV Explorer.app"
```

For a release app and DMG:

```sh
cargo build --release -p csvx-app
cargo run -p xtask -- bundle
open "dist/CSV-Explorer-0.1.1-arm64.dmg"
```

`xtask bundle` reads the version from `[workspace.package]` in `Cargo.toml` and writes
`CFBundleShortVersionString`, `CFBundleVersion` (from `BUILD_NUMBER`, default `1`) and
the architecture-specific DMG name. The DMG contains the app and an **Applications**
shortcut. `--no-dmg` skips disk-image creation (useful in sandboxed shells).

For a Developer ID build, sign with the hardened runtime and notarize the DMG:

```sh
CODESIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)" \
  cargo run -p xtask -- bundle

xcrun notarytool submit dist/CSV-Explorer-0.1.1-arm64.dmg \
  --apple-id "you@example.com" --team-id TEAMID --password "$APP_PASSWORD" --wait
xcrun stapler staple dist/CSV-Explorer-0.1.1-arm64.dmg
```

## CI/CD

Two GitHub Actions workflows live in `.github/workflows`:

- **CI** (`ci.yml`) runs on every push to `main` and on pull requests: `cargo fmt
  --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test
  --workspace`, then a debug bundle smoke test. Cargo/target caches are keyed per
  architecture because DuckDB takes a while to compile.
- **Release** (`release.yml`) runs on tags matching `v*`. It verifies that the tag equals
  `v` + the workspace version, builds and tests both architectures
  (`macos-15` → arm64, `macos-15-intel` → x86_64), creates and verifies the DMGs,
  optionally signs/notarizes them, and publishes a GitHub Release with both DMGs and
  `SHA256SUMS`. Re-running the workflow updates the existing release.

Cut a release by bumping the version, committing, and pushing a matching tag:

```sh
# edit [workspace.package] version in Cargo.toml, update the changelog/README
git tag v0.1.1
git push origin main --tags
```

The tag must match the workspace version — the workflow fails fast otherwise.
If a tag event does not start the workflow, run it manually: **Actions → Release →
Run workflow** and enter the existing tag (for example `v0.1.1`); the same pipeline
checks out that tag, builds and publishes it.

### Releases and signing

Signing and notarization are optional. Without secrets the workflow produces an ad-hoc
signed DMG and warns in the run summary. To enable Developer ID signing and Apple
notarization, configure these repository secrets:

| Secret | Purpose |
|---|---|
| `APPLE_SIGNING_IDENTITY` | e.g. `Developer ID Application: Name (TEAMID)` |
| `APPLE_CERTIFICATE_P12` | base64-encoded `.p12` with the Developer ID certificate and key |
| `APPLE_CERTIFICATE_PASSWORD` | password for the `.p12` |
| `APPLE_ID` | Apple ID used for notarization |
| `APPLE_TEAM_ID` | Apple Developer Team ID |
| `APPLE_APP_PASSWORD` | app-specific password for notarization |

With the certificate configured, `xtask` signs with `--options runtime --timestamp`, and
the workflow submits the DMG to `notarytool`, staples the ticket and validates it before
publishing. Builds without secrets remain installable using the Gatekeeper steps above.

## Architecture

- `crates/engine` — DuckDB actor on a dedicated thread: inspect/import, paged grid
  queries, filters/sort/stats, SQL snapshots, CSV export, cancellation.
- `crates/ui` — GPUI Kit workspace: tabs, import preview, library, virtual table, SQL
  console, settings, i18n and session persistence.
- `crates/app` — the `csv-explorer` binary.
- `xtask` — fixture generation and `.app`/DMG packaging.

The UI sends commands to the engine and receives results over async channels; only
visible pages plus metadata are kept in memory.

## Why vendored GPUI crates?

GPUI 0.3.16 uses `str::trim_prefix` and `std::mem::DropGuard`, which are still unstable
on stable Rust. `vendor/gpui-pre-macros` replaces the string call with `strip_prefix`;
`vendor/gpui-pre` replaces `DropGuard` with a small stable guard. `Cargo.toml` patches
both crates to the vendored copies. Remove the patches once upstream no longer needs the
unstable APIs.
