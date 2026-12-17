use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
use std::process::Command;

#[cfg(any(target_os = "macos", test))]
const APP_NAME: &str = "CSV Explorer";
const PACKAGE_NAME: &str = "CSV-Explorer";
#[cfg(any(target_os = "macos", test))]
const BUNDLE_ID: &str = "dev.csvx.csv-explorer";
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("gen") => {
            let mut rows = 1_000_000usize;
            let mut cols = 20usize;
            let mut out = "tests/fixtures/generated.csv".to_string();
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--rows" => rows = args.next().and_then(|v| v.parse().ok()).unwrap_or(rows),
                    "--cols" => cols = args.next().and_then(|v| v.parse().ok()).unwrap_or(cols),
                    "--out" => out = args.next().unwrap_or(out),
                    other => panic!("unknown argument: {other}"),
                }
            }
            generate(rows, cols, &out);
        }
        Some("bundle") => {
            let mut debug = false;
            let mut archive = true;
            let mut duckdb_library = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--debug" => debug = true,
                    "--no-dmg" | "--no-archive" => archive = false,
                    "--duckdb-library" => {
                        duckdb_library = Some(PathBuf::from(
                            args.next().expect("expected DuckDB library path"),
                        ));
                    }
                    other => panic!("unknown argument: {other}"),
                }
            }
            bundle(debug, archive, duckdb_library.as_deref());
        }
        None | Some("help") => {
            println!("usage: xtask gen [--rows N] [--cols N] [--out PATH]");
            println!(
                "       xtask bundle [--debug] [--no-dmg|--no-archive] [--duckdb-library PATH]"
            );
        }
        Some(other) => panic!("unknown command: {other}"),
    }
}

fn generate(rows: usize, cols: usize, out: &str) {
    let file = std::fs::File::create(out).expect("create output");
    let mut writer = BufWriter::with_capacity(1 << 20, file);

    write!(writer, "id").unwrap();
    for col in 0..cols.saturating_sub(1) {
        write!(writer, ",metric_{col}").unwrap();
    }
    writeln!(writer).unwrap();

    for row in 0..rows {
        write!(writer, "{row}").unwrap();
        for col in 0..cols.saturating_sub(1) {
            let value = (row as u64 * 31 + col as u64 * 17) % 10_000;
            if col % 5 == 0 {
                write!(writer, ",{value}").unwrap();
            } else {
                write!(writer, ",group_{}", value % 97).unwrap();
            }
        }
        writeln!(writer).unwrap();
    }
    writer.flush().unwrap();
    println!("wrote {rows} rows x {cols} columns to {out}");
}

#[cfg(target_os = "windows")]
fn bundle(debug: bool, create_archive: bool, duckdb_library: Option<&Path>) {
    let profile = if debug { "debug" } else { "release" };
    let binary = PathBuf::from(format!("target/{profile}/csv-explorer.exe"));
    if !binary.exists() {
        panic!(
            "{} does not exist; run `cargo build {}` first",
            binary.display(),
            if debug {
                "-p csvx-app"
            } else {
                "--release -p csvx-app"
            }
        );
    }

    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    let debug_suffix = if debug { "-debug" } else { "" };
    let folder = PathBuf::from(format!(
        "dist/{PACKAGE_NAME}-{VERSION}-{arch}{debug_suffix}"
    ));
    if folder.exists() {
        std::fs::remove_dir_all(&folder).expect("remove old package directory");
    }
    std::fs::create_dir_all(&folder).expect("create package directory");
    std::fs::copy(&binary, folder.join("csv-explorer.exe")).expect("copy binary");
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    copy_dir_all(&repository.join("skills"), &folder.join("skills")).expect("copy MCP skills");
    let assets = repository.join("assets");
    std::fs::copy(
        assets.join("llama.cpp-LICENSE.txt"),
        folder.join("llama.cpp-LICENSE.txt"),
    )
    .expect("copy llama.cpp license");
    if let Some(source) = duckdb_library {
        let library = if source.is_dir() {
            source.join("duckdb.dll")
        } else {
            source.to_path_buf()
        };
        std::fs::copy(&library, folder.join("duckdb.dll")).expect("copy DuckDB library");
        std::fs::copy(
            assets.join("DuckDB-LICENSE.txt"),
            folder.join("DuckDB-LICENSE.txt"),
        )
        .expect("copy DuckDB license");
    }

    println!("built {} ({VERSION}, {arch})", folder.display());
    if !create_archive {
        return;
    }
    let archive = PathBuf::from(format!(
        "dist/{PACKAGE_NAME}-{VERSION}-{arch}{debug_suffix}.zip"
    ));
    let _ = std::fs::remove_file(&archive);
    zip_directory(&folder, &archive).expect("create Windows package archive");
    println!("built {}", archive.display());
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn bundle(_debug: bool, _archive: bool, _duckdb_library: Option<&Path>) {
    panic!("`xtask bundle` is supported on macOS and Windows only");
}

/// Writes `source` as a ZIP archive whose entries are relative to `source`.
#[cfg(any(target_os = "windows", test))]
fn zip_directory(source: &Path, archive: &Path) -> std::io::Result<()> {
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    let file = std::fs::File::create(archive)?;
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o755);
    let root_name = source
        .file_name()
        .expect("package directory has a name")
        .to_string_lossy()
        .replace('\\', "/");
    writer
        .add_directory(format!("{root_name}/"), options)
        .map_err(std::io::Error::other)?;
    add_directory(&mut writer, source, source, &root_name, options)?;
    writer.finish().map_err(std::io::Error::other)?;
    Ok(())
}

#[cfg(any(target_os = "windows", test))]
fn add_directory(
    writer: &mut zip::ZipWriter<std::fs::File>,
    root: &Path,
    directory: &Path,
    prefix: &str,
    options: zip::write::SimpleFileOptions,
) -> std::io::Result<()> {
    let mut entries = std::fs::read_dir(directory)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .expect("entry is inside the package root");
        let relative = relative.to_string_lossy().replace('\\', "/");
        let name = format!("{prefix}/{relative}");
        if entry.file_type()?.is_dir() {
            writer
                .add_directory(format!("{name}/"), options)
                .map_err(std::io::Error::other)?;
            add_directory(writer, root, &path, prefix, options)?;
        } else {
            writer
                .start_file(name, options)
                .map_err(std::io::Error::other)?;
            let mut file = std::fs::File::open(&path)?;
            std::io::copy(&mut file, writer)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn bundle(debug: bool, create_dmg: bool, duckdb_library: Option<&Path>) {
    use std::os::unix::fs::PermissionsExt;

    let profile = if debug { "debug" } else { "release" };
    let binary = std::path::PathBuf::from(format!("target/{profile}/csv-explorer"));
    if !binary.exists() {
        panic!(
            "{} does not exist; run `cargo build {}` first",
            binary.display(),
            if debug {
                "-p csvx-app"
            } else {
                "--release -p csvx-app"
            }
        );
    }

    let app = std::path::PathBuf::from(format!("dist/{APP_NAME}.app"));
    let contents = app.join("Contents");
    let macos = contents.join("MacOS");
    let resources = contents.join("Resources");
    if app.exists() {
        std::fs::remove_dir_all(&app).expect("remove old app bundle");
    }
    std::fs::create_dir_all(&macos).expect("create MacOS dir");
    std::fs::create_dir_all(&resources).expect("create Resources dir");
    std::fs::copy(&binary, macos.join("csv-explorer")).expect("copy binary");
    std::fs::set_permissions(
        macos.join("csv-explorer"),
        std::fs::Permissions::from_mode(0o755),
    )
    .expect("make binary executable");
    bundle_icon(&resources.join("CSVExplorer.icns"));
    let skills = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../skills");
    copy_dir_all(&skills, &resources.join("skills")).expect("copy MCP skills");
    let llama_license =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/llama.cpp-LICENSE.txt");
    std::fs::copy(llama_license, resources.join("llama.cpp-LICENSE.txt"))
        .expect("copy llama.cpp license");

    // `github.run_number` is passed through BUILD_NUMBER in CI so that
    // CFBundleVersion increases with every published build.
    let build_number = std::env::var("BUILD_NUMBER")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "1".to_string());

    let info = macos_info_plist(&build_number);
    std::fs::write(contents.join("Info.plist"), info).expect("write Info.plist");

    // Ad-hoc signing keeps the bundle launchable on the build machine;
    // with CODESIGN_IDENTITY set (CI certificates) the app is signed with a
    // Developer ID and hardened runtime, which is required for notarization.
    let identity = std::env::var("CODESIGN_IDENTITY")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "-".to_string());
    if let Some(source) = duckdb_library {
        let frameworks = contents.join("Frameworks");
        std::fs::create_dir_all(&frameworks).expect("create Frameworks dir");
        let library = frameworks.join("libduckdb.dylib");
        let status = Command::new("lipo")
            .arg(source)
            .args(["-thin", arch_label(), "-output"])
            .arg(&library)
            .status()
            .expect("run lipo for DuckDB");
        assert!(
            status.success(),
            "extract the DuckDB slice from {}",
            source.display()
        );
        let license = Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/DuckDB-LICENSE.txt");
        std::fs::copy(license, resources.join("DuckDB-LICENSE.txt")).expect("copy DuckDB license");
        sign(&library, &identity);
    }
    sign(&app, &identity);
    let status = Command::new("codesign")
        .args(["--verify", "--deep", "--strict", "--verbose=2"])
        .arg(&app)
        .status()
        .expect("verify codesign");
    if !status.success() {
        panic!("codesign verification failed");
    }

    std::fs::create_dir_all("dist").expect("create dist");
    println!("built {} ({VERSION}, {})", app.display(), arch_label());

    if !create_dmg {
        return;
    }

    let dmg = std::path::PathBuf::from(format!("dist/{}", dmg_name(debug)));
    let _ = std::fs::remove_file(&dmg);

    // The DMG contains the app plus an Applications shortcut: users can drag
    // the app into Applications without mounting anything else first.
    let staging = tempfile::tempdir().expect("create DMG staging directory");
    let staged_app = staging.path().join(format!("{APP_NAME}.app"));
    let status = Command::new("ditto")
        .arg(&app)
        .arg(&staged_app)
        .status()
        .expect("run ditto");
    if !status.success() {
        panic!("could not stage the app bundle for the DMG");
    }
    std::os::unix::fs::symlink("/Applications", staging.path().join("Applications"))
        .expect("link /Applications in the DMG");

    // Leave room for filesystem metadata. hdiutil's automatic estimate can
    // fill the image before the staged library has been copied.
    let usage = Command::new("du")
        .args(["-A", "-sk"])
        .arg(staging.path())
        .output()
        .expect("measure DMG staging directory");
    assert!(
        usage.status.success(),
        "du failed for {}",
        staging.path().display()
    );
    let payload_kib: u64 = String::from_utf8_lossy(&usage.stdout)
        .split_whitespace()
        .next()
        .expect("staging size in KiB")
        .parse()
        .expect("numeric staging size in KiB");
    let volume_size = format!("{}m", payload_kib.div_ceil(1024) + 64);
    let volume = format!("{APP_NAME} {VERSION}");
    let status = Command::new("hdiutil")
        .args([
            "create",
            "-size",
            &volume_size,
            "-volname",
            &volume,
            "-srcfolder",
        ])
        .arg(staging.path())
        .args(["-ov", "-format", "UDZO"])
        .arg(&dmg)
        .status()
        .expect("run hdiutil");
    if !status.success() {
        panic!(
            "hdiutil could not create {}; run with --no-dmg in sandboxed shells",
            dmg.display()
        );
    }
    let status = Command::new("hdiutil")
        .arg("verify")
        .arg(&dmg)
        .status()
        .expect("run hdiutil verify");
    if !status.success() {
        panic!("DMG verification failed: {}", dmg.display());
    }

    println!("built {}", dmg.display());
    if identity != "-" {
        println!("signed with {identity}");
    } else {
        println!("signed ad-hoc (set CODESIGN_IDENTITY for distribution)");
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_info_plist(build_number: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>{APP_NAME}</string>
  <key>CFBundleDisplayName</key><string>{APP_NAME}</string>
  <key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
  <key>CFBundleExecutable</key><string>csv-explorer</string>
  <key>CFBundleIconFile</key><string>CSVExplorer.icns</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{VERSION}</string>
  <key>CFBundleVersion</key><string>{build_number}</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.productivity</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key><string>CSV Document</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>public.comma-separated-values-text</string>
      </array>
      <key>CFBundleTypeExtensions</key>
      <array>
        <string>csv</string>
      </array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>TSV Document</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>public.tab-separated-values-text</string>
      </array>
      <key>CFBundleTypeExtensions</key>
      <array>
        <string>tsv</string>
      </array>
    </dict>
  </array>
  <key>UTImportedTypeDeclarations</key>
  <array>
    <dict>
      <key>UTTypeIdentifier</key><string>public.comma-separated-values-text</string>
      <key>UTTypeDescription</key><string>Comma-Separated Values</string>
      <key>UTTypeConformsTo</key>
      <array>
        <string>public.plain-text</string>
      </array>
      <key>UTTypeTagSpecification</key>
      <dict>
        <key>public.filename-extension</key>
        <array>
          <string>csv</string>
        </array>
        <key>public.mime-type</key>
        <array>
          <string>text/csv</string>
        </array>
      </dict>
    </dict>
    <dict>
      <key>UTTypeIdentifier</key><string>public.tab-separated-values-text</string>
      <key>UTTypeDescription</key><string>Tab-Separated Values</string>
      <key>UTTypeConformsTo</key>
      <array>
        <string>public.plain-text</string>
      </array>
      <key>UTTypeTagSpecification</key>
      <dict>
        <key>public.filename-extension</key>
        <array>
          <string>tsv</string>
        </array>
        <key>public.mime-type</key>
        <array>
          <string>text/tab-separated-values</string>
        </array>
      </dict>
    </dict>
  </array>
</dict>
</plist>
"#
    )
}

#[cfg(target_os = "macos")]
fn sign(path: &Path, identity: &str) {
    let mut codesign = Command::new("codesign");
    codesign.args(["--force", "--sign", identity]);
    if identity != "-" {
        codesign.args(["--options", "runtime", "--timestamp"]);
    }
    let status = codesign.arg(path).status().expect("run codesign");
    assert!(status.success(), "codesign failed for {}", path.display());
}

#[cfg(target_os = "macos")]
fn arch_label() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => other,
    }
}

#[cfg(target_os = "macos")]
fn dmg_name(debug: bool) -> String {
    let debug = if debug { "-debug" } else { "" };
    format!("{PACKAGE_NAME}-{VERSION}-{}{debug}.dmg", arch_label())
}

#[cfg(target_os = "macos")]
fn bundle_icon(destination: &std::path::Path) {
    let source =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/csv-explorer.png");
    let scratch = tempfile::tempdir().expect("create icon build directory");
    let iconset = scratch.path().join("CSVExplorer.iconset");
    std::fs::create_dir(&iconset).expect("create iconset directory");
    for size in [16, 32, 128, 256, 512] {
        for scale in [1, 2] {
            let pixels = (size * scale).to_string();
            let suffix = if scale == 2 { "@2x" } else { "" };
            let target = iconset.join(format!("icon_{size}x{size}{suffix}.png"));
            let output = Command::new("sips")
                .args(["-z", &pixels, &pixels])
                .arg(&source)
                .arg("--out")
                .arg(target)
                .output()
                .expect("run sips");
            assert!(
                output.status.success(),
                "resize app icon: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
    let status = Command::new("iconutil")
        .args(["--convert", "icns"])
        .arg(&iconset)
        .arg("--output")
        .arg(destination)
        .status()
        .expect("run iconutil");
    assert!(status.success(), "create macOS app icon");
}

fn copy_dir_all(source: &std::path::Path, destination: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;

    #[test]
    fn zip_directory_keeps_relative_paths_and_contents() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let package = scratch.path().join("package");
        std::fs::create_dir_all(package.join("skills/demo")).expect("package directories");
        std::fs::write(package.join("csv-explorer.exe"), b"binary").expect("binary");
        std::fs::write(package.join("skills/demo/SKILL.md"), b"# Skill").expect("skill");

        let archive = scratch.path().join("package.zip");
        zip_directory(&package, &archive).expect("zip");

        let mut reader = zip::ZipArchive::new(std::fs::File::open(&archive).expect("open archive"))
            .expect("read archive");
        let mut names = (0..reader.len())
            .map(|index| {
                reader
                    .by_index(index)
                    .expect("entry")
                    .name()
                    .expect("entry name")
                    .to_string()
            })
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(
            names,
            [
                "package/",
                "package/csv-explorer.exe",
                "package/skills/",
                "package/skills/demo/",
                "package/skills/demo/SKILL.md"
            ]
        );
        let mut contents = String::new();
        reader
            .by_name("package/skills/demo/SKILL.md")
            .expect("skill entry")
            .read_to_string(&mut contents)
            .expect("skill text");
        assert_eq!(contents, "# Skill");
    }

    #[test]
    fn macos_info_plist_declares_csv_and_tsv_open_with_support() {
        let info = macos_info_plist("17");
        for expected in [
            "<key>CFBundleDocumentTypes</key>",
            "<string>public.comma-separated-values-text</string>",
            "<string>public.tab-separated-values-text</string>",
            "<string>csv</string>",
            "<string>tsv</string>",
            "<key>LSHandlerRank</key><string>Alternate</string>",
            "<key>CFBundleVersion</key><string>17</string>",
        ] {
            assert!(info.contains(expected), "missing {expected} in Info.plist");
        }
    }
}
