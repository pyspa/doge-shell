//! Open the chosen file and keep a bounded per-shell history of successful opens.

use crate::{
    proxy::process_environment::snapshot_current, shell::Shell, utils::editor::launch_editor_at,
};
use anyhow::Result;
use dsh_builtin::ef::{self, Editor};
use dsh_types::Context;

pub fn execute(shell: &mut Shell, ctx: &Context, argv: Vec<String>) -> Result<()> {
    let (runtime, visual, editor) = {
        let env = shell.environment.read();
        (
            snapshot_current(&env)?,
            env.get_var("VISUAL"),
            env.get_var("EDITOR"),
        )
    };
    let Some(ef::Target {
        editor: mode,
        path,
        line,
    }) = ef::select_file(ctx, &argv[1..], &runtime, &shell.recent_files)?
    else {
        return Ok(());
    };
    let position = line.map(|n| (n, 1));
    match mode {
        Editor::Emacs => ef::open_frame(shell, &path, line)?,
        Editor::Terminal => launch_editor_at(&runtime, None, editor.as_deref(), &path, position)?,
        Editor::Default => launch_editor_at(
            &runtime,
            visual.as_deref(),
            editor.as_deref(),
            &path,
            position,
        )?,
    }
    shell.remember_file(path);
    Ok(())
}

impl Shell {
    pub(crate) fn remember_file(&mut self, path: std::path::PathBuf) {
        self.recent_files.retain(|p| p != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(100);
    }
}
