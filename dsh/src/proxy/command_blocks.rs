use super::Shell;
use dsh_builtin::shell_capabilities::CommandBlockPairCapability;
use dsh_types::command_block::CommandBlock;

impl CommandBlockPairCapability for Shell {
    fn previous_command_block_pair(
        &self,
        index: usize,
    ) -> Result<(usize, [CommandBlock; 2]), String> {
        let env = self.environment.read();
        let history = &env.session_output_state.command_blocks;
        dsh_builtin::shell_capabilities::previous_block_pair(index, history.len(), |i| {
            history.get(i)
        })
    }

    fn command_block_pair(&self, a: usize, b: usize) -> Result<[CommandBlock; 2], (usize, usize)> {
        // Resolve both indices before cloning. Release the lock before computing the diff.
        let env = self.environment.read();
        let history = &env.session_output_state.command_blocks;
        let get = |index| history.get(index).ok_or((index, history.len()));
        Ok([get(a)?, get(b)?].map(Clone::clone))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment::Environment;

    #[test]
    fn pair_uses_display_indices_and_survives_history_changes() {
        let shell = Shell::new(Environment::new_synthetic());
        {
            let mut env = shell.environment.write();
            for name in ["old", "middle", "new"] {
                env.session_output_state
                    .command_blocks
                    .push(CommandBlock::new(name.into(), None, 0, 1, &[], None));
            }
        }
        assert_eq!(shell.command_block_pair(0, 1).unwrap_err(), (0, 3));
        assert_eq!(shell.command_block_pair(1, 4).unwrap_err(), (4, 3));
        let same = shell.command_block_pair(2, 2).unwrap();
        assert_eq!(same.map(|block| block.id), [2, 2]);
        let pair = shell.command_block_pair(3, 1).unwrap();
        shell
            .environment
            .write()
            .session_output_state
            .command_blocks
            .clear();
        assert_eq!(pair.map(|block| block.command), ["old", "new"]);
    }

    #[test]
    fn previous_matches_full_command_and_respects_eviction() {
        let shell = Shell::new(Environment::new_synthetic());
        let cmd = format!("echo {} 'x'", "a".repeat(600));
        let push = |command: String| {
            shell
                .environment
                .write()
                .session_output_state
                .command_blocks
                .push(CommandBlock::new(
                    command,
                    Some("/a".into()),
                    0,
                    1,
                    &[],
                    None,
                ));
        };
        shell
            .environment
            .write()
            .session_output_state
            .command_blocks = dsh_types::command_block::CommandBlockHistory::with_capacity(6, 1024);
        push(cmd.clone());
        push(format!("{cmd} "));
        push(format!(" {cmd}"));
        push(cmd.replace("'x'", "x"));
        push(format!("{cmd}y"));
        push(cmd);
        let (older, pair) = shell.previous_command_block_pair(1).unwrap();
        assert_eq!(older, 6);
        push("other".into());
        assert!(
            shell
                .previous_command_block_pair(2)
                .unwrap_err()
                .contains("no previous")
        );
        assert_eq!(pair.map(|b| b.id), [1, 6]);
    }
}
