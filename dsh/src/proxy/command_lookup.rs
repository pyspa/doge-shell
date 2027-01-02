//! Resolve names at invocation time against the same shell state as the executor.
use crate::environment::is_executable_file;
use crate::shell::Shell;
use dsh_builtin::shell_capabilities::{CommandLookup, CommandMatch};
use std::path::Path;

impl CommandLookup for Shell {
    fn command_matches(&self, name: &str, all: bool) -> Vec<CommandMatch> {
        let mut hits = Vec::new();
        let env = self.environment.read();
        if let Some(alias) = env.variable_state.alias.get(name) {
            hits.push(CommandMatch::Alias(alias.clone()));
        }
        if (all || hits.is_empty()) && dsh_builtin::get_handler(name).is_some() {
            hits.push(CommandMatch::Builtin);
        }
        if (all || hits.is_empty()) && self.lisp_engine.borrow().is_export(name) {
            hits.push(CommandMatch::Lisp);
        }
        if !all && !hits.is_empty() {
            return hits;
        }
        // Honor the live command cache for the first result, then enumerate
        // remaining executable matches in logical PATH order for type -a.
        if let Some(first) = env
            .lookup(name)
            .filter(|file| is_executable_file(Path::new(file)))
        {
            hits.push(CommandMatch::External(first.clone()));
            if all && !name.contains('/') {
                let mut seen = std::collections::HashSet::from([first]);
                for dir in &env.variable_state.paths {
                    let path = Path::new(dir).join(name);
                    if is_executable_file(&path)
                        && let Some(value) = path.to_str()
                        && seen.insert(value.to_owned())
                    {
                        hits.push(CommandMatch::External(value.to_owned()));
                    }
                }
            }
        }
        hits
    }
}
