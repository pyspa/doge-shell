//! Resolve only Git's repository selectors. Prefix assignments are shell
//! assignments, while env receives ordinary argv words, in wrapper order.
use super::*;
use crate::completion::context::OptionWord;
use crate::completion::scoped_path::visit_assignments;

#[derive(Default)]
enum Selector {
    #[default]
    Unset,
    Unknown,
    Value(String),
}

impl Selector {
    fn exported(environment: &Environment, key: &str) -> Self {
        let state = environment.shell_var_state(key);
        state
            .value
            .filter(|_| state.exported)
            .map_or(Self::Unset, Self::Value)
    }

    fn fill(self, option: &mut Option<GitPath>) -> Option<()> {
        if option.is_none() {
            match self {
                Self::Unset => {}
                Self::Unknown => return None,
                Self::Value(path) => {
                    *option = Some(GitPath {
                        path,
                        expand_home: false,
                    })
                }
            }
        }
        Some(())
    }
}

#[derive(Default)]
pub(super) struct GitEnvironment {
    git_dir: Selector,
    work_tree: Selector,
}

impl GitEnvironment {
    pub(super) fn from_command(outer: &ParsedCommandLine, environment: &Environment) -> Self {
        let mut selectors = Self {
            git_dir: Selector::exported(environment, "GIT_DIR"),
            work_tree: Selector::exported(environment, "GIT_WORK_TREE"),
        };
        if let Some(source) = &outer.source {
            visit_assignments(source, environment, |name, value| {
                if let Some(slot) = selectors.slot(name) {
                    *slot = value.map_or(Selector::Unknown, |v| Selector::Value(v.to_owned()));
                }
            });
        }
        selectors
    }

    fn slot(&mut self, name: &str) -> Option<&mut Selector> {
        match name {
            "GIT_DIR" => Some(&mut self.git_dir),
            "GIT_WORK_TREE" => Some(&mut self.work_tree),
            _ => None,
        }
    }

    pub(super) fn apply_env(
        &mut self,
        prefix: &EnvPrefix<'_>,
        options: &[&CommandOption],
        steps: &mut GitDirectorySteps,
    ) -> Option<()> {
        let mut words = prefix
            .parsed
            .source
            .as_ref()?
            .argv()
            .take_while(|(index, _)| *index < prefix.end)
            .map(|(_, raw)| raw);
        let mut flags = true;
        let mut chdir = None;
        while let Some(raw) = words.next() {
            let word = decode_literal_word(raw);
            if flags && word == "--" {
                flags = false;
                continue;
            }
            if flags && word.starts_with('-') {
                let mut flag = "";
                let option = OptionWord::visit(&word, options, |_, name| {
                    if matches!(name, "-i" | "--ignore-environment") {
                        *self = Self::default();
                    }
                    flag = name;
                })?;
                let value = if option.takes_separate_value() {
                    let raw = words.next()?;
                    GitPath::literal(raw, decode_literal_word(raw), true)?
                } else if let Some(value) = option.attached_value() {
                    GitPath::literal(raw, value.to_owned(), false)?
                } else {
                    continue;
                };
                match flag {
                    "-u" | "--unset" => {
                        if let Some(slot) = self.slot(&value.path) {
                            *slot = Selector::Unset;
                        }
                    }
                    "-C" | "--chdir" => chdir = Some(value),
                    // Splitting a string can replace the command itself.
                    "-S" | "--split-string" => return None,
                    _ => {}
                }
                continue;
            }
            flags = false;
            let (name, value) = word.split_once('=')?;
            if let Some(slot) = self.slot(name) {
                *slot = if is_literal_path_word(raw, None) {
                    Selector::Value(value.to_owned())
                } else {
                    Selector::Unknown
                };
            }
        }
        // A single env changes directory once, after parsing its flags.
        // Nested env invocations and subsequent Git -C steps still compose.
        if let Some(path) = chdir {
            if path.path.is_empty() {
                return None;
            }
            steps.changes.push(path);
        }
        Some(())
    }

    pub(super) fn fill_missing(self, steps: &mut GitDirectorySteps) -> Option<()> {
        self.git_dir.fill(&mut steps.git_dir)?;
        self.work_tree.fill(&mut steps.work_tree)
    }
}
