//! Logical word-expansion state borrows the existing runtime owner.
use crate::environment::Environment;
use crate::shell::Shell;
use parking_lot::RwLock;
use std::sync::Arc;

/// Expansion reads/writes logical state; only runtime() may access the
/// existing session, process groups and resource registry. Hosts never own
/// or replace a Shell, including on errors and future cancellation.
pub trait ExpansionHost {
    fn expansion_environment(&self) -> &Arc<RwLock<Environment>>;
    fn runtime(&mut self) -> &mut Shell;
    fn set_expansion_var(&mut self, name: String, value: String) {
        self.expansion_environment()
            .write()
            .set_shell_var(name, value);
    }
}
impl ExpansionHost for Shell {
    fn expansion_environment(&self) -> &Arc<RwLock<Environment>> {
        &self.environment
    }
    fn runtime(&mut self) -> &mut Shell {
        self
    }
}

pub(crate) struct StageExpansionHost<'a> {
    pub environment: Arc<RwLock<Environment>>,
    runtime: &'a mut Shell,
    previous: std::collections::HashMap<String, Option<String>>,
}
impl<'a> StageExpansionHost<'a> {
    pub fn new(runtime: &'a mut Shell, environment: Arc<RwLock<Environment>>) -> Self {
        Self {
            environment,
            runtime,
            previous: Default::default(),
        }
    }

    /// Stage earlier assignments for later RHS expansions only. They must
    /// never activate the session's PATH or invalidate its command cache.
    pub fn stage_assignment(&mut self, name: &str, value: &str) {
        let mut env = self.environment.write();
        let previous = env
            .variable_state
            .variables
            .insert(name.into(), value.into());
        self.previous.entry(name.into()).or_insert(previous);
    }

    pub fn restore_assignments(&mut self) {
        if self.previous.is_empty() {
            return;
        }
        let mut env = self.environment.write();
        for (name, previous) in self.previous.drain() {
            match previous {
                Some(value) => env.variable_state.variables.insert(name, value),
                None => env.variable_state.variables.remove(&name),
            };
        }
    }
}

impl Drop for StageExpansionHost<'_> {
    fn drop(&mut self) {
        // Expansion errors and cancelled futures also withdraw temporary values.
        self.restore_assignments();
    }
}

impl ExpansionHost for StageExpansionHost<'_> {
    fn expansion_environment(&self) -> &Arc<RwLock<Environment>> {
        &self.environment
    }
    fn runtime(&mut self) -> &mut Shell {
        self.runtime
    }

    fn set_expansion_var(&mut self, name: String, value: String) {
        let mut env = self.environment.write();
        if self.previous.contains_key(&name) {
            // Arithmetic and parameter assignments to a staged name share
            // its lifetime. The executor applies any persistent value later.
            env.variable_state.variables.insert(name, value);
        } else {
            env.set_shell_var(name, value);
        }
    }
}
