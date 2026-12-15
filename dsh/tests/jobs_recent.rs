use std::{fs, process::Command};

#[test]
fn recent_keeps_launch_directories_across_wait_and_filters_failures() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    let out=Command::new(env!("CARGO_BIN_EXE_dogesh")).current_dir(&root).env_clear().env("HOME",&root).env("PATH","/bin:/usr/bin")
 .args(["-c","true & wait $!; cd sub; false & p=$!; cd ..; sleep 0.2; jobs --recent --json; wait $p; echo STATUS:$?; jobs --recent --json; jobs --recent --failed --json"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("STATUS:1"), "{out:?}");
    let snapshots = text
        .lines()
        .filter_map(|s| serde_json::from_str::<Vec<serde_json::Value>>(s).ok())
        .collect::<Vec<_>>();
    assert_eq!(snapshots.len(), 3, "{out:?}");
    assert_eq!(snapshots[0], snapshots[1]);
    assert_eq!(snapshots[0].len(), 2);
    assert_eq!(
        snapshots[0][0]["cwd"],
        root.join("sub").display().to_string()
    );
    assert_eq!(snapshots[0][1]["cwd"], root.display().to_string());
    assert_eq!(snapshots[0][1]["exit_code"], 0);
    assert_eq!(snapshots[0][0]["exit_code"], 1);
    assert_eq!(snapshots[2], snapshots[0][..1]);
}
