# Releasing CSV Explorer

## Prepare and publish a release

1. Move the relevant entries from `[Unreleased]` in the
   [changelog](../CHANGELOG.md) into a version section such as
   `## [0.3.0] - YYYY-MM-DD`. Leave `[Unreleased]` at the top for future work.
2. Update `[workspace.package].version` in [Cargo.toml](../Cargo.toml), let
   Cargo update `Cargo.lock`, and run the [workspace checks](development.md#checks).
3. Commit the version and changelog together. Push that commit to `main` and
   create and push its matching tag. The commands below use version `0.3.0`.

   ```sh
   git push origin main
   git tag v0.3.0
   git push origin v0.3.0
   ```

The [release workflow](../.github/workflows/release.yml) validates the tag
against the workspace version, tests the engine and application targets in the
release profile, and builds DMGs on macOS for Apple Silicon and Intel plus a
Windows x64 ZIP. It downloads the official DuckDB v2.0.1 library, verifies its
SHA-256, and copies the architecture-specific library into each package: it is
signed inside the macOS bundle and shipped as `duckdb.dll` next to
`csv-explorer.exe` on Windows. The workflow mounts each DMG, extracts the ZIP,
and runs the packaged executable without build-time library paths. Historical
tags use the DuckDB build supported by their checkout. The workflow publishes
the available DMGs, the Windows ZIP, and `SHA256SUMS` to GitHub Releases.
Re-running it updates the existing release.

GitHub release notes combine installation instructions with the changelog
section for the tag. A missing file, missing section, or empty section stops
publication. The historical tags `v0.1.0` and `v0.1.1` predate the changelog.
When using the current workflow to rebuild one of those tags, the workflow
uses the historical section from the commit containing the workflow itself.

If pushing a tag does not trigger a run, select **Actions → Release → Run
workflow** and enter the existing tag. Use a workflow revision that contains
the release logic you intend to run.

## Build a DMG locally

```sh
cargo build --release -p csvx-app
cargo run -p xtask -- bundle
```

The Ask AI feature builds `llama.cpp` from source, so release builds need
CMake and the Xcode Command Line Tools. Model weights are downloaded by the
user at runtime and are not part of the release artifacts.

The bundle and disk image appear in `dist/`. The DMG name follows
`CSV-Explorer-<version>-<arch>.dmg`, where the architecture is `arm64` or
`x86_64`. The workspace version sets `CFBundleShortVersionString` and
`BUILD_NUMBER` sets `CFBundleVersion` (default `1`). The DMG includes an
Applications shortcut. `xtask` also copies `skills/` into
`Contents/Resources/skills`; keep that directory in the repository and verify
it after packaging. It also copies `assets/llama.cpp-LICENSE.txt` into
`Contents/Resources`; downloaded local models are not part of the bundle. Use
`--no-dmg` to build only the app bundle. `Info.plist` declares CSV and TSV as
alternate `Viewer` document types so Finder offers the standard **Open With**
entry without taking over the default handler.

## Build a Windows ZIP locally

```powershell
cargo build --release -p csvx-app
cargo run -p xtask -- bundle
```

The archive and its unpacked folder appear in `dist/`:
`CSV-Explorer-<version>-x64.zip` and `CSV-Explorer-<version>-x64/` (or
`-debug` for debug builds). The ZIP contains `csv-explorer.exe`, `duckdb.dll`
when `--duckdb-library` points at a prebuilt shared library, the MCP `skills/`
directory, and the DuckDB and llama.cpp license files. With the default
`bundled-duckdb` feature the DuckDB library is linked from source and no extra
DLL is needed. Use `--duckdb-library "$env:DUCKDB_LIB_DIR\duckdb.dll"` to
bundle the official DuckDB shared library instead.

Windows builds are currently unsigned. Release notes warn about the SmartScreen
prompt, and users choose **More info → Run anyway**. Code signing for Windows
is not configured in the workflow yet. The GUI registers its CSV/TSV **Open
with** entries under the current user's registry hive when it starts; there is
no installer step and no administrator requirement.

## Signing and notarization

The default bundle is ad-hoc signed. Use these repository secrets to enable
Developer ID signing and Apple notarization in CI.

| Secret | Purpose |
|---|---|
| `APPLE_SIGNING_IDENTITY` | Developer ID Application identity, including team ID |
| `APPLE_CERTIFICATE_P12` | Base64-encoded Developer ID certificate and private key in a `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | Password for the `.p12` |
| `APPLE_ID` | Apple ID for notarization |
| `APPLE_TEAM_ID` | Apple Developer Team ID |
| `APPLE_APP_PASSWORD` | App-specific password for notarization |

`xtask` signs Developer ID builds with the hardened runtime and a timestamp.
With notarization credentials configured, CI submits each DMG, staples the
ticket, and validates it. For a local Developer ID build, set the identity
and substitute the path printed by `xtask` for `dmg_path` below.

```sh
CODESIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)" \
  cargo run -p xtask -- bundle

dmg_path="dist/CSV-Explorer-<version>-<arch>.dmg"
xcrun notarytool submit "$dmg_path" \
  --apple-id "you@example.com" --team-id TEAMID --password "$APP_PASSWORD" --wait
xcrun stapler staple "$dmg_path"
xcrun stapler validate "$dmg_path"
```
