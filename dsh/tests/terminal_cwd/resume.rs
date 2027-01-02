use super::{Capture, count, start_capture};
use std::{fs, io::Write};

const PROMPT: &[u8] = b"\x1b]133;B\x1b\\";

#[track_caller]
fn submit(shell: &mut Capture, text: &str) {
    let start = shell.bytes.len();
    write!(shell.master, "{text}\r").unwrap();
    shell.pump(|b| count(&b[start..], PROMPT) > 0);
}

fn fixture(root: &tempfile::TempDir) -> Capture {
    let cwd = root.path().canonicalize().unwrap();
    fs::create_dir(cwd.join("work 日本")).unwrap();
    let mut shell = start_capture(root, &cwd);
    shell.pump(|b| count(b, PROMPT) == 1);
    submit(&mut shell, "cd 'work 日本'");
    submit(&mut shell, "echo earlier");
    submit(&mut shell, "echo needle >> result");
    submit(&mut shell, "cd ..");
    shell
}

fn pick(shell: &mut Capture, text: &str, key: u8) {
    let start = shell.bytes.len();
    shell.master.write_all(text.as_bytes()).unwrap();
    shell.pump(|b| count(&b[start..], b"resume>") > 0 && count(&b[start..], b"result") > 0);
    shell.master.write_all(&[key]).unwrap();
    let closed = if text.ends_with('\r') {
        PROMPT
    } else {
        b"\x1b[?1049l"
    };
    shell.pump(|b| count(&b[start..], closed) > 0);
    shell.wait_for_editor();
}

#[test]
fn resume_lists_one_per_directory_and_restores_without_submitting() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = fixture(&root);
    submit(&mut shell, "resume --list work > listing");
    let listing = fs::read_to_string(root.path().join("listing")).unwrap();
    assert_eq!(listing.lines().count(), 1);
    assert!(listing.contains("work 日本  [0]  echo needle >> result"));
    pick(&mut shell, "resume needle\r", 13);
    submit(&mut shell, "-edited");
    let dir = root.path().join("work 日本");
    assert_eq!(fs::read_to_string(dir.join("result")).unwrap(), "needle\n");
    assert_eq!(
        fs::read_to_string(dir.join("result-edited")).unwrap(),
        "needle\n"
    );
    submit(&mut shell, "cd -");
    pick(&mut shell, "resume --cd needle\r", 13);
    submit(&mut shell, "echo only > cd-only");
    assert_eq!(fs::read_to_string(dir.join("cd-only")).unwrap(), "only\n");
}

#[test]
fn resume_key_cancel_preserves_draft() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = fixture(&root);
    pick(&mut shell, "echo keep \x18r", 27);
    submit(&mut shell, "> kept");
    assert_eq!(
        fs::read_to_string(root.path().join("kept")).unwrap(),
        "keep\n"
    );
}

#[test]
fn resume_key_accept_replaces_draft() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = fixture(&root);
    pick(&mut shell, "echo replace \x18r", 13);
    submit(&mut shell, "-edited");
    assert_eq!(
        fs::read_to_string(root.path().join("work 日本/result-edited")).unwrap(),
        "needle\n"
    );
}

#[test]
fn resume_uses_saved_history_except_in_private_sessions() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = fixture(&root);
    shell.master.write_all(b"exit\r").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while shell.child.try_wait().unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline);
        shell.read_once();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(shell);
    let cwd = root.path().canonicalize().unwrap();
    let mut private = super::start_with_args(&root, &cwd, &["--private"]);
    private.pump(|b| count(b, PROMPT) == 1);
    submit(&mut private, "echo local-only");
    submit(&mut private, "resume --list > private-rows");
    let rows = fs::read_to_string(cwd.join("private-rows")).unwrap();
    assert!(rows.contains("echo local-only"));
    assert!(!rows.contains("needle"));
    drop(private);
    let mut next = start_capture(&root, &cwd);
    next.pump(|b| count(b, PROMPT) == 1);
    submit(&mut next, "resume --list > saved-rows");
    let rows = fs::read_to_string(cwd.join("saved-rows")).unwrap();
    assert!(rows.contains("echo needle >> result"));
    assert!(!rows.contains("local-only"));
}
