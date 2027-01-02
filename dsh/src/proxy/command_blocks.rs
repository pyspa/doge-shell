use super::Shell;
use dsh_builtin::block_diff::{Pair, Selection};
use dsh_builtin::shell_capabilities::CommandBlockPairCapability;

impl CommandBlockPairCapability for Shell {
    fn verification_book(&self) -> dsh_builtin::task::verification::Session {
        self.environment
            .read()
            .session_output_state
            .verification
            .clone()
    }

    fn command_block_activity(&self) -> Vec<dsh_builtin::shell_capabilities::CommandActivity> {
        self.environment
            .read()
            .session_output_state
            .command_blocks
            .iter()
            .filter_map(dsh_builtin::shell_capabilities::CommandActivity::from_block)
            .collect()
    }

    fn command_block_pair(&self, selection: Selection) -> Result<Pair, String> {
        let env = self.environment.read();
        let history = &env.session_output_state.command_blocks;
        selection.resolve(history.len(), |i| history.get(i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment::Environment;
    use dsh_builtin::block_diff::Selector::{Id, Position};
    use dsh_types::command_block::CommandBlock;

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
        let get = |i, j| shell.command_block_pair(Selection::Pair(i, j));
        assert!(
            get(Position(0), Position(1))
                .unwrap_err()
                .contains("0 out of range")
        );
        assert!(
            get(Position(1), Position(4))
                .unwrap_err()
                .contains("4 out of range")
        );
        assert!(get(Id(4), Position(1)).unwrap_err().contains("@4"));
        let same = get(Position(2), Id(2)).unwrap();
        assert_eq!(same.map(|(_, block)| block.id), [2, 2]);
        let pair = get(Id(1), Position(1)).unwrap();
        shell
            .environment
            .write()
            .session_output_state
            .command_blocks
            .clear();
        assert_eq!(pair.map(|(_, block)| block.command), ["old", "new"]);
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
        let pair = shell
            .command_block_pair(Selection::Previous(Position(1)))
            .unwrap();
        assert_eq!(pair[0].0, 6);
        push("other".into());
        assert!(
            shell
                .command_block_pair(Selection::Previous(Position(2)))
                .unwrap_err()
                .contains("no previous")
        );
        assert_eq!(pair.map(|(_, b)| b.id), [1, 6]);
    }
}
