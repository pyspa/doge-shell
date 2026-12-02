use anyhow::{Context, Result};
use dsh_types::process_runtime::CommandRuntimeSnapshot;
use std::io::Write;
use tempfile::Builder;

/// Resolve the editor command line from logical shell state.
///
/// Precedence is unchanged: logical `VISUAL`, then logical `EDITOR`, then
/// the first available fallback (`emacsclient -nw`, `vim`, `nano`).
/// Fallback existence is checked against the runtime snapshot's logical
/// `PATH`, never the process-global one. Blank values count as unset.
pub fn editor_command_for(
    snapshot: &CommandRuntimeSnapshot,
    visual: Option<&str>,
    editor: Option<&str>,
) -> String {
    let configured = visual
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| editor.map(str::trim).filter(|value| !value.is_empty()));
    if let Some(configured) = configured {
        return configured.to_string();
    }
    if snapshot.resolve_bare_program("emacsclient").is_some() {
        "emacsclient -nw".to_string()
    } else if snapshot.resolve_bare_program("vim").is_some() {
        "vim".to_string()
    } else {
        "nano".to_string()
    }
}

/// Launch the configured editor for the given path.
///
/// `visual`/`editor` are the logical `VISUAL`/`EDITOR` shell variables
/// (exported or not — they configure the shell, not the child). The
/// executable itself is resolved through the snapshot, and the child
/// inherits exactly the snapshot's exported environment.
pub fn launch_editor(
    snapshot: &CommandRuntimeSnapshot,
    visual: Option<&str>,
    editor: Option<&str>,
    path: &std::path::Path,
) -> Result<()> {
    let editor_cmd = editor_command_for(snapshot, visual, editor);
    anyhow::ensure!(!editor_cmd.contains('\0'), "NUL in editor command");
    // An editor setting is an argv list. Protect literal '#' from shell_words'
    // comment handling with a byte that cannot occur in a process argument.
    let protected = editor_cmd.replace('#', "\0");
    let parts = shell_words::split(&protected)
        .context("Invalid quoting in editor command")?
        .into_iter()
        .map(|part| part.replace('\0', "#"))
        .collect::<Vec<_>>();
    let (program, args) = parts.split_first().context("No editor found")?;
    let status = snapshot
        .std_command(program)
        .context("No editor found")?
        .args(args)
        .arg(path)
        .status()
        .context("Failed to launch editor")?;

    if !status.success() {
        return Err(anyhow::anyhow!("Editor exited with non-zero status"));
    }
    Ok(())
}

/// Open content in an external editor and return the modified content.
///
/// # Arguments
///
/// * `content` - The initial content to populate the file with.
/// * `extension` - The file extension to use for the temporary file (e.g., "sh", "txt").
///
/// # Returns
///
/// * `Result<String>` - The modified content after the editor is closed.
pub fn open_editor(
    snapshot: &CommandRuntimeSnapshot,
    visual: Option<&str>,
    editor: Option<&str>,
    content: &str,
    extension: &str,
) -> Result<String> {
    let text = edit_file(snapshot, visual, editor, content, extension)?;
    Ok(text.trim_end_matches('\n').to_owned())
}

/// Read back the exact contents, including any newlines in a command buffer.
pub(crate) fn edit_file(
    snapshot: &CommandRuntimeSnapshot,
    visual: Option<&str>,
    editor: Option<&str>,
    content: &str,
    extension: &str,
) -> Result<String> {
    let mut file = Builder::new()
        .prefix("doge_edit_")
        .suffix(&format!(".{extension}"))
        .tempfile()?;
    file.write_all(content.as_bytes())?;
    launch_editor(snapshot, visual, editor, file.path())?;
    Ok(std::fs::read_to_string(file.path())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn empty_snapshot() -> CommandRuntimeSnapshot {
        CommandRuntimeSnapshot::new(Vec::new(), HashMap::new(), std::path::PathBuf::from("/"))
    }

    #[test]
    fn logical_visual_wins_without_touching_process_env() {
        let snapshot = empty_snapshot();
        assert_eq!(
            editor_command_for(&snapshot, Some("my-visual"), Some("my-editor")),
            "my-visual"
        );
        assert_eq!(
            editor_command_for(&snapshot, None, Some("my-editor")),
            "my-editor"
        );
    }

    #[test]
    fn blank_values_fall_through() {
        let snapshot = empty_snapshot();
        // No logical editor and nothing on the empty logical PATH: nano.
        assert_eq!(editor_command_for(&snapshot, Some("  "), Some("")), "nano");
    }

    #[test]
    fn editor_receives_quoted_and_empty_arguments_without_interpretation() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let editor = dir.path().join("test editor");
        std::fs::write(
            &editor,
            "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$1\" \"$2\" \"$3\" \"$4\" \"$5\" > \"$6\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
        let command = format!(
            "{} $HOME #draft --wait",
            shell_words::join([editor.to_str().unwrap(), "two words", ""])
        );
        let text = edit_file(&empty_snapshot(), Some(&command), None, "", "sh").unwrap();
        assert_eq!(text, "6\ntwo words\n\n$HOME\n#draft\n--wait\n");
        let bad = edit_file(&empty_snapshot(), Some("'unclosed"), None, "", "sh").unwrap_err();
        assert!(bad.to_string().contains("quoting"));
    }

    #[test]
    fn fallback_prefers_emacsclient_then_vim() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("vim"), "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = root.path().join("vim");
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).unwrap();
        }
        let snapshot = CommandRuntimeSnapshot::new(
            vec![root.path().to_path_buf()],
            HashMap::new(),
            std::path::PathBuf::from("/"),
        );
        assert_eq!(editor_command_for(&snapshot, None, None), "vim");
    }
}
