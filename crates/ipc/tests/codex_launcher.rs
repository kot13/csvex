#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use csvx_ipc::install_codex_launcher;

fn write_build(executable: &Path, version: &str) {
    fs::create_dir_all(executable.parent().expect("build directory"))
        .expect("create build directory");
    fs::write(
        executable,
        format!("#!/bin/sh\nprintf '%s\\n' '{version}' \"$1\" \"$CSVX_DATA_DIR\"\n"),
    )
    .expect("write fixture executable");
    fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).expect("make executable");
}

#[test]
fn registered_launcher_runs_the_replacement_build_with_the_same_workspace() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let workspace = fixture.path().join("Team's data");
    let first = fixture.path().join("build A/CSV Explorer.app/csv-explorer");
    let replacement = fixture.path().join("Team's build B/csv-explorer");
    let registered_path = workspace.join("mcp/csv-explorer-mcp");
    let run_registered = || {
        Command::new(&registered_path)
            .current_dir(fixture.path())
            .env("CSVX_DATA_DIR", "/a/different/workspace")
            .output()
            .expect("execute registered launcher")
    };
    write_build(&first, "build A");
    install_codex_launcher(&first, &workspace).expect("install launcher");
    let result = run_registered();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        format!("build A\nmcp\n{}\n", workspace.display())
    );

    fs::remove_file(first).expect("remove original build");
    let result = run_registered();
    assert_eq!(result.status.code(), Some(127));
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8_lossy(&result.stderr).contains("executable is missing"));

    write_build(&replacement, "build B");
    install_codex_launcher(&replacement, &workspace).expect("refresh launcher");
    let result = run_registered();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        format!("build B\nmcp\n{}\n", workspace.display())
    );
}
