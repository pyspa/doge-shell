use super::Shell;
use dsh_builtin::shell_capabilities::CommandBlockPairCapability;
use dsh_types::command_block::CommandBlock;

impl CommandBlockPairCapability for Shell {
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
}
