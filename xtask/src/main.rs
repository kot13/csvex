use std::io::{BufWriter, Write};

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
            let debug = args.any(|arg| arg == "--debug");
            bundle(debug);
        }
        None | Some("help") => {
            println!("usage: xtask gen [--rows N] [--cols N] [--out PATH]");
            println!("       xtask bundle [--debug]");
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


fn bundle(debug: bool) {
    use std::process::Command;

    let profile = if debug { "debug" } else { "release" };
    let binary = std::path::PathBuf::from(format!("target/{profile}/csv-explorer"));
    if !binary.exists() {
        panic!(
            "{} does not exist; run `cargo build {}` first",
            binary.display(),
            if debug { "-p csvx-app" } else { "--release -p csvx-app" }
        );
    }

    let app = std::path::PathBuf::from("dist/CSV Explorer.app");
    let contents = app.join("Contents");
    let macos = contents.join("MacOS");
    let resources = contents.join("Resources");
    if app.exists() {
        std::fs::remove_dir_all(&app).expect("remove old app bundle");
    }
    std::fs::create_dir_all(&macos).expect("create MacOS dir");
    std::fs::create_dir_all(&resources).expect("create Resources dir");
    std::fs::copy(&binary, macos.join("csv-explorer")).expect("copy binary");

    let info = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>CSV Explorer</string>
  <key>CFBundleDisplayName</key><string>CSV Explorer</string>
  <key>CFBundleIdentifier</key><string>dev.csvx.csv-explorer</string>
  <key>CFBundleExecutable</key><string>csv-explorer</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
"#;
    std::fs::write(contents.join("Info.plist"), info).expect("write Info.plist");

    let identity = std::env::var("CODESIGN_IDENTITY").unwrap_or_else(|_| "-".to_string());
    let status = Command::new("codesign")
        .args(["--force", "--deep", "--sign", &identity])
        .arg(&app)
        .status()
        .expect("run codesign");
    if !status.success() {
        panic!("codesign failed");
    }

    std::fs::create_dir_all("dist").expect("create dist");
    let dmg = format!("dist/CSV-Explorer-0.1.0{}.dmg", if debug { "-debug" } else { "" });
    let _ = std::fs::remove_file(&dmg);
    let status = Command::new("hdiutil")
        .args(["create", "-volname", "CSV Explorer", "-srcfolder"])
        .arg(&app)
        .args(["-ov", "-format", "UDZO"])
        .arg(&dmg)
        .status()
        .expect("run hdiutil");
    if !status.success() {
        eprintln!(
            "warning: hdiutil failed (sandboxed shells cannot create disk images); the .app is still usable"
        );
        println!("built {}", app.display());
        println!("DMG was not created: {dmg}");
        return;
    }

    println!("built {}", app.display());
    println!("built {dmg}");
}
