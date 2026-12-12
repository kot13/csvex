use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const APP_NAME: &str = "CSV Explorer";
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
            let mut dmg = true;
            let mut duckdb_library = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--debug" => debug = true,
                    "--no-dmg" => dmg = false,
                    "--duckdb-library" => {
                        duckdb_library = Some(PathBuf::from(
                            args.next().expect("expected DuckDB library path"),
                        ));
                    }
                    other => panic!("unknown argument: {other}"),
                }
            }
            bundle(debug, dmg, duckdb_library.as_deref());
        }
        None | Some("help") => {
            println!("usage: xtask gen [--rows N] [--cols N] [--out PATH]");
            println!("       xtask bundle [--debug] [--no-dmg] [--duckdb-library PATH]");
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

    // `github.run_number` is passed through BUILD_NUMBER in CI so that
    // CFBundleVersion increases with every published build.
    let build_number = std::env::var("BUILD_NUMBER")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "1".to_string());

    let info = format!(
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
</dict>
</plist>
"#
    );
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

fn sign(path: &Path, identity: &str) {
    let mut codesign = Command::new("codesign");
    codesign.args(["--force", "--sign", identity]);
    if identity != "-" {
        codesign.args(["--options", "runtime", "--timestamp"]);
    }
    let status = codesign.arg(path).status().expect("run codesign");
    assert!(status.success(), "codesign failed for {}", path.display());
}

fn arch_label() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => other,
    }
}

fn dmg_name(debug: bool) -> String {
    let debug = if debug { "-debug" } else { "" };
    format!("CSV-Explorer-{VERSION}-{}{debug}.dmg", arch_label())
}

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
