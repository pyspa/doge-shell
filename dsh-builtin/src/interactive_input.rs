use dsh_types::Context;
use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal};

/// Crossterm reads and renders on the process terminal, so it cannot follow
/// a builtin's redirected descriptors or consume input from a script.
pub(crate) fn can_read_terminal_events(ctx: &Context) -> bool {
    ctx.interactive
        && ctx.foreground
        && ctx.infile == nix::libc::STDIN_FILENO
        && ctx.outfile == nix::libc::STDOUT_FILENO
        && ctx.captured_out.is_none()
        && io::stdin().is_terminal()
        && io::stdout().is_terminal()
}

pub(crate) fn read_line(ctx: &Context, input: &mut String) -> io::Result<usize> {
    if let Some(tty) = terminal_input(ctx) {
        let mut reader = BufReader::new(tty);
        return reader.read_line(input);
    }

    io::stdin().read_line(input)
}

pub(crate) fn terminal_input(ctx: &Context) -> Option<File> {
    ctx.interactive
        .then(|| File::open("/dev/tty").ok())
        .flatten()
}

/// Keep the question and answer on the controlling terminal even when the
/// command's output is redirected. Fail closed without a terminal.
pub(crate) fn confirm_on_terminal(question: &str) -> io::Result<bool> {
    use std::io::Write;
    let mut tty = File::options().read(true).write(true).open("/dev/tty")?;
    write!(tty, "{question} [y/N] ")?;
    tty.flush()?;
    let mut answer = String::new();
    BufReader::new(tty).read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}
