//! Read-only access to the shell's command namespace.

pub enum CommandMatch {
    Alias(String),
    Builtin,
    Lisp,
    External(String),
}

pub trait CommandLookup {
    fn command_matches(&self, name: &str, all: bool) -> Vec<CommandMatch>;
}
