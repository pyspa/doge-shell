use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn task_preserves_arguments_and_child_status() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"test":"unused"}}"#,
    )
    .unwrap();
    let runner = dir.path().join("npm");
    fs::write(&runner, "#!/bin/sh\nprintf '<%s>' \"$@\" > args\nexit 42\n").unwrap();
    fs::set_permissions(&runner, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dogesh"))
        .env_clear()
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("PATH", format!("{}:/bin:/usr/bin", dir.path().display()))
        .args(["-c", "task npm:test -- -- '' 'two words'"])
        .output()
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("args")).unwrap(),
        "<run><test><--><><two words>"
    );
    assert_eq!(output.status.code(), Some(42), "{output:?}");
}
