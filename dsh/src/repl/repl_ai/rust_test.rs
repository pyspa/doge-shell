use super::{AiEvent, Repl};
use crate::shell::Shell;

#[tokio::test]
async fn rust_fix_reaches_the_input_suggestion_without_ai() {
    let mut shell = Shell::new(crate::environment::Environment::new_isolated());
    let command = "cargo test -p example --lib";
    let mut failed =
        dsh_types::command_block::CommandBlock::new(command.into(), None, 101, 0, &[], None);
    failed.stdout="running 1 test\ntest m::case ... FAILED\nfailures:\nfailures:\n    m::case\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s".into();
    failed.stderr =
        "Running unittests src/lib.rs\nerror: test failed, to rerun pass `-p example --lib`".into();
    shell
        .environment
        .write()
        .session_output_state
        .command_blocks
        .push(failed);
    let mut repl = Repl::new(&mut shell);
    repl.state.last_command_string = command.into();
    repl.state.last_status = 101;
    repl.trigger_auto_fix();
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), repl.event_loop.recv_ai())
        .await
        .unwrap();
    let Some(AiEvent::AutoFix(fix)) = event else {
        panic!("missing suggestion")
    };
    assert_eq!(
        fix.replacement,
        "cargo test -p example --lib 'm::case' -- --exact"
    );
}
