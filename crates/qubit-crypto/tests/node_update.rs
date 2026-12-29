// Exercise the real signing CLI from the release workflow on Linux CI.
#[cfg(target_os = "linux")]
#[test]
fn node_update() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let status = std::process::Command::new("python3")
        .args(["-B", "deploy/update/test_update.py"])
        .current_dir(root)
        .env("QUBIT_RELEASE", env!("CARGO_BIN_EXE_qubit-release"))
        .status()
        .expect("Python 3 is required for Linux update tests");
    assert!(status.success());
}
