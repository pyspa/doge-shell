//! Builtin descriptions, detailed topics, and keyword search for the help command.

use super::{ShellProxy, get_all_commands};
use dsh_types::{Context, ExitStatus};

/// Built-in help command description
pub fn description() -> &'static str {
    "Show help information for built-in commands"
}

#[derive(Debug, Clone, Copy)]
struct HelpTopic {
    name: &'static str,
    category: &'static str,
    summary: &'static str,
    usage: &'static str,
    examples: &'static [&'static str],
    related: &'static [&'static str],
}

const SYNTAX: &str = "syntax
  dogesh --check [FILE]  Check a script or stdin without running it.
  dogesh --check -c 'echo ok && pwd'
  dogesh --no-config -c 'command -v git'  Skip config.lisp and MCP startup.
  dogesh --private  Keep command and directory history in memory only.
  Explicit saves, AI requests and external tools can still record data.
  Use ; or a newline between commands, && and || for conditional execution.
  Use | for text, |: for structured data, < for input and > or >> for output.
  Select a column interactively with ps aux |: pick pid [--query TEXT] [--multi].
  Use $(...) for command substitution and standalone (...) for an isolated group.
  See help compatibility for differences from Bash.";

const COMPATIBILITY: &str = "compatibility
  NAME=(...) looks like an array. Use NAME=$(...) for command substitution.
  Run indexed array assignments such as items[0]=value with bash.
  Use test or [ ... ] for simple conditions. Run [[ ... ]] with bash.
  command -v NAME reports the first match. type -a NAME lists all matches.
  command NAME skips aliases, Lisp functions and automatic directory changes.
  Use set -o pipefail for pipeline status. set -e and set -u are unsupported.
  Use printf with a pipe or redirect a file instead of << or <<<.
  Leading ! starts chat, not negation. Use --allow-chat before -c to opt in.
  Use bash for Bash control statements and functions. See help syntax.";

const KEY_SHORTCUTS: &str = concat!(
    "Default keyboard shortcuts\n\n",
    "  Ctrl+R              Search history\n",
    "  Ctrl+_ / Alt+/      Undo / redo\n",
    "  Ctrl+x r            Resume work from history without executing the command\n",
    "  Ctrl+T              Insert a file path at an argument boundary\n",
    "  Ctrl+x p / g / d    Insert a PID, local Git branch or running container name\n",
    "  Ctrl+x f            Find and edit a file (ef)\n",
    "  Alt+o               Change to a file’s directory (cdf)\n",
    "  Alt+;               Insert a snippet\n",
    "  Alt+n / Alt+p       Next / previous snippet field\n",
    "  Ctrl+x Ctrl+e       Edit the complete command in an external editor\n\n",
    "Configured bindings:  lisp \"(print (list-bindings))\"\n",
    "Bindable actions:     lisp \"(print (list-bind-actions))\"\n",
);

const HELP_TOPICS: &[HelpTopic] = &[
    HelpTopic {
        name: "unset",
        category: "shell",
        summary: "Remove variables and their export attributes. Missing names are ignored.",
        usage: "unset [-v] [--] NAME...",
        examples: &["unset DEBUG", "unset -v FOO BAR"],
        related: &["set", "export", "var"],
    },
    HelpTopic {
        name: "unalias",
        category: "shell",
        summary: "Remove named aliases or use -a to remove all aliases.",
        usage: "unalias [--] NAME... | unalias -a",
        examples: &["unalias ll", "unalias -a"],
        related: &["alias", "abbr"],
    },
    HelpTopic {
        name: "abbr",
        category: "editing",
        summary: "Define abbreviations that expand as you type.",
        usage: crate::abbr::ABBR_USAGE,
        examples: &["abbr -a g git", "abbr --add --command git co checkout"],
        related: &["alias"],
    },
    HelpTopic {
        name: "cd",
        category: "navigation",
        summary: "Change directory. With no operand, use HOME. A bare - uses OLDPWD.",
        usage: crate::cd::CD_USAGE,
        examples: &["cd \"work tree\"", "cd -", "cd -- -work", "cd -2"],
        related: &["dirs", "pushd", "popd"],
    },
    HelpTopic {
        name: "up",
        category: "navigation",
        summary: "Move up by count, ancestor name, or to the Git worktree root.",
        usage: crate::up::USAGE,
        examples: &["up", "up 3", "up src", "up --root"],
        related: &["cd", "gcd"],
    },
    HelpTopic {
        name: "resume",
        category: "navigation",
        summary: "Return to a recent directory and recall its last command for editing.",
        usage: crate::resume::USAGE,
        examples: &["resume", "resume doge", "resume --list", "resume --cd"],
        related: &["history", "cd", "z"],
    },
    HelpTopic {
        name: "ef",
        category: "editing",
        summary: "Choose a file to open in an editor.",
        usage: crate::ef::USAGE,
        examples: &[
            "ef main.rs",
            "ef --grep TODO",
            "ef --changed",
            "ef --new notes.md",
        ],
        related: &["cdf", "ed"],
    },
    HelpTopic {
        name: "gpr",
        category: "git",
        summary: "Check out, create or inspect GitHub pull requests.",
        usage: crate::gpr::USAGE,
        examples: &[
            "gpr",
            "gpr -c",
            "gpr --checks",
            "gpr --watch 42",
            "gpr --failed",
        ],
        related: &["gpush", "gco"],
    },
    HelpTopic {
        name: "gpush",
        category: "git",
        summary: "Push HEAD to a selected remote branch.",
        usage: crate::git_sync::PUSH_USAGE,
        examples: &["gpush", "gpush feature"],
        related: &["gpull", "gcd"],
    },
    HelpTopic {
        name: "gpull",
        category: "git",
        summary: "Fast-forward from a selected remote branch.",
        usage: crate::git_sync::PULL_USAGE,
        examples: &["gpull", "gpull --ff-only main"],
        related: &["gpush", "gcd"],
    },
    HelpTopic {
        name: "gco",
        category: "git",
        summary: "Choose a Git branch to check out.",
        usage: crate::gco::USAGE,
        examples: &["gco", "gco feature"],
        related: &["glog", "gwt"],
    },
    HelpTopic {
        name: "glog",
        category: "git",
        summary: "Select a commit to view or check out.",
        usage: crate::glog::USAGE,
        examples: &["glog --show", "glog -n 20"],
        related: &["gco"],
    },
    HelpTopic {
        name: "ed",
        category: "editing",
        summary: "Open a local repository in a new Emacs frame with emacsclient.",
        usage: crate::ed::USAGE,
        examples: &["ed", "ed doge", "ed --list"],
        related: &["gcd", "eproject"],
    },
    HelpTopic {
        name: "cdf",
        category: "navigation",
        summary: "Choose a file listed by fd and change to its parent directory.",
        usage: crate::cdf::USAGE,
        examples: &["cdf", "cdf main.rs"],
        related: &["cd", "gcd"],
    },
    HelpTopic {
        name: "gtoday",
        category: "git",
        summary: "Count today's commits and changed lines by repository.",
        usage: crate::gtoday::USAGE,
        examples: &["gtoday", "gtoday --all", "gtoday --all --json"],
        related: &["gstatus", "gcd"],
    },
    HelpTopic {
        name: "gstatus",
        category: "git",
        summary: "Show local Git changes and upstream counts for paths from rrc list.",
        usage: crate::gstatus::USAGE,
        examples: &["gstatus", "gstatus --json"],
        related: &["gcd", "ga", "gwt"],
    },
    HelpTopic {
        name: "gcd",
        category: "navigation",
        summary: "Choose a local repository from rrc list and change directory.",
        usage: crate::gcd::USAGE,
        examples: &[
            "gcd",
            "gcd doge",
            "gcd --dirty",
            "gcd --ahead",
            "gcd --list",
        ],
        related: &["cd", "z", "gwt"],
    },
    HelpTopic {
        name: "pushd",
        category: "navigation",
        summary: "Push a directory or rotate the stack to a numbered entry.",
        usage: crate::dirstack::PUSHD_USAGE,
        examples: &["pushd \"work tree\"", "pushd +1"],
        related: &["dirs", "popd", "cd"],
    },
    HelpTopic {
        name: "popd",
        category: "navigation",
        summary: "Remove the current or a numbered entry from the directory stack.",
        usage: crate::dirstack::POPD_USAGE,
        examples: &["popd", "popd +1"],
        related: &["dirs", "pushd", "cd"],
    },
    HelpTopic {
        name: "dirs",
        category: "navigation",
        summary: "Show the directory stack. Use -v to display the indexes used by cd, pushd and popd.",
        usage: crate::dirstack::DIRS_USAGE,
        examples: &["dirs -v", "dirs -l"],
        related: &["cd", "pushd", "popd"],
    },
    HelpTopic {
        name: "doctor",
        category: "setup",
        summary: "Diagnose shell setup, display, AI, hooks, MCP, project, runtime, skills, safety, and validation state.",
        usage: "doctor [config|display|ai|hooks|mcp|project|runtime|performance|skills|safety|setup|fix|dev|validate]",
        examples: &[
            "doctor setup",
            "doctor display",
            "doctor safety",
            "doctor fix",
            "doctor validate",
        ],
        related: &["help", "pm", "comp-gen"],
    },
    HelpTopic {
        name: "help",
        category: "discovery",
        summary: "List commands, show command details, or search by keyword/category.",
        usage: "help [command|category] | help --search <keyword>",
        examples: &["help", "help doctor", "help --search ai", "help project"],
        related: &["doctor"],
    },
    HelpTopic {
        name: "pm",
        category: "project",
        summary: "Manage projects and apply safe project activation.",
        usage: "pm <init|status|add|list|remove|work|jump|activate> [args] | pm status --json | pm activate --provider auto|native|mise [--dry-run]",
        examples: &[
            "pm init",
            "pm status",
            "pm activate --dry-run",
            "pm add . doge-shell",
            "pj",
        ],
        related: &["project", "pj", "task", "doctor"],
    },
    HelpTopic {
        name: "project",
        category: "project",
        summary: "Alias-compatible project management command.",
        usage: "project <init|status|add|list|remove|work|jump|activate> [args]",
        examples: &["project status", "project jump"],
        related: &["pm", "pj", "task"],
    },
    HelpTopic {
        name: "pj",
        category: "project",
        summary: "Jump to a registered project. Alias for `pm jump`.",
        usage: "pj [project-name]",
        examples: &["pj", "pj doge-shell"],
        related: &["pm", "project"],
    },
    HelpTopic {
        name: "task",
        category: "project",
        summary: "Run project-specific tasks detected from package managers and task files.",
        usage: "task [--list|--json] [--source <source>] [<task>|<source>:<task>] [-- <args>]",
        examples: &["task", "task --list", "task cargo:test -- --release"],
        related: &["pm", "doctor"],
    },
    HelpTopic {
        name: "out",
        category: "history",
        summary: "Display captured command output history.",
        usage: "out [N] [--list] [--limit N] [--clear]",
        examples: &["out", "out 2", "out --list --limit 25", "out --clear"],
        related: &["tm", "history"],
    },
    HelpTopic {
        name: "tm",
        category: "history",
        summary: "Interactively search and retrieve past command outputs with preview.",
        usage: "tm",
        examples: &["tm"],
        related: &["out"],
    },
    HelpTopic {
        name: "blocks",
        category: "history",
        summary: "List, inspect, repair, rerun, and explain command blocks.",
        usage: "blocks [list|show|command|fix|rerun|explain|clear] [args] [--scope session|persistent] [--json]",
        examples: &[
            "blocks",
            "blocks list --failed",
            "blocks show 2 --stderr",
            "blocks fix 1 --json",
            "blocks explain 1",
        ],
        related: &["out", "tm", "history"],
    },
    HelpTopic {
        name: "history",
        category: "history",
        summary: "Search command history and its opt-in persistent event ledger.",
        usage: "history [query] [--scope global|session|cwd|project] [--status success|failure] [--slow ms] [--author human|dsh-ai|<agent>|all] [--json] | history record --json '<event>'",
        examples: &[
            "history cargo",
            "history --status failure",
            "history --scope project --slow 1000 -v",
        ],
        related: &["tm", "out"],
    },
    HelpTopic {
        name: "safe-run",
        category: "ai",
        summary: "Analyze a command with deterministic and AI safety checks before execution.",
        usage: "safe-run <command> [args...] | safe-run -- <command-string>",
        examples: &[
            "safe-run rm -rf tmp/",
            "safe-run -- 'curl https://example.com/install.sh | sh'",
        ],
        related: &["doctor", "chat_model"],
    },
    HelpTopic {
        name: "ai-watch",
        category: "ai",
        summary: "Explicitly watch a command with AI and save the summary to command blocks.",
        usage: "ai-watch [--goal <text>] -- <command>",
        examples: &[
            "ai-watch -- cargo test -p doge-shell",
            "ai-watch --goal \"server ready を検出\" -- npm run dev",
        ],
        related: &["blocks", "safe-run", "doctor"],
    },
    HelpTopic {
        name: "comp-gen",
        category: "ai",
        summary: "Generate or audit JSON completion definitions.",
        usage: "comp-gen [--stdout] [--check] <command> | comp-gen --audit [completion-dir] | comp-gen --list-dynamic-providers",
        examples: &[
            "comp-gen rg",
            "comp-gen --check rg",
            "comp-gen --stdout just",
            "comp-gen --audit completions",
            "comp-gen --list-dynamic-providers",
        ],
        related: &["doctor", "help"],
    },
    HelpTopic {
        name: "output-gen",
        category: "ai",
        summary: "Generate or check |: output-schemas (output-schemas/*.json).",
        usage: "output-gen [--stdout] [--force] <command...> | output-gen --check <command...> | output-gen --audit [output-schema-dir]",
        examples: &[
            "output-gen ps aux",
            "output-gen --check ps aux",
            "output-gen --stdout docker ps",
            "output-gen --audit output-schemas",
        ],
        related: &["comp-gen", "doctor", "help"],
    },
    HelpTopic {
        name: "chat_auth",
        category: "ai",
        summary: "Sign in with ChatGPT and manage subscription accounts without API-key fallback.",
        usage: "chat_auth login [--new] | status | models | logout | account <label>",
        examples: &[
            "chat_auth login",
            "chat_auth status",
            "chat_auth models",
            "chat_auth logout",
        ],
        related: &["chat_model", "chat_reset", "doctor"],
    },
    HelpTopic {
        name: "chat_model",
        category: "ai",
        summary: "Show or set the AI chat model (takes effect immediately, everywhere).",
        usage: "chat_model [model-name]",
        examples: &["chat_model", "chat_model gpt-5-mini", "chat_model \"\""],
        related: &["chat_prompt", "doctor"],
    },
    HelpTopic {
        name: "chat_reset",
        category: "ai",
        summary: "Forget the carried AI chat conversation.",
        usage: "chat_reset",
        examples: &["chat_reset"],
        related: &["chat_status", "chat_model", "chat_prompt"],
    },
    HelpTopic {
        name: "chat_status",
        category: "ai",
        summary: "Show the carried AI chat conversation.",
        usage: "chat_status",
        examples: &["chat_status"],
        related: &["chat_reset", "chat_model"],
    },
    HelpTopic {
        name: "chat_task",
        category: "ai",
        summary: "Run one background AI task and review the last 10 completed results in this shell.",
        usage: "chat_task start --profile <read-only|workspace-edit> [--env NAME] -- <prompt> | status | history | output [<full-task-id>] | cancel | approve <task-id> <request-id> | deny <task-id> <request-id> | restrict read-only",
        examples: &[
            "chat_task start --profile read-only -- explain this project",
            "chat_task status",
            "chat_task output",
            "chat_task history",
            "chat_task output chat-12345678-1234-1234-1234-123456789abc",
        ],
        related: &["chat_status", "chat_reset"],
    },
    HelpTopic {
        name: "chat_prompt",
        category: "ai",
        summary: "Set the AI assistant system prompt for the current shell session.",
        usage: "chat_prompt <prompt-text>",
        examples: &["chat_prompt You are concise."],
        related: &["chat_model"],
    },
    HelpTopic {
        name: "skill",
        category: "ai",
        summary: "List, show and remove the skills the AI chat runtime reads.",
        usage: "skill <list|show|path|remove> [name]",
        examples: &[
            "skill list",
            "skill show rust-bisect",
            "skill remove old-notes",
        ],
        related: &["doctor", "chat_model"],
    },
    HelpTopic {
        name: "mcp",
        category: "ai",
        summary: "Manage configured MCP servers and tools.",
        usage: "mcp <status|connect|disconnect|list|tools|group> [label]",
        examples: &[
            "mcp status",
            "mcp tools",
            "mcp connect local-dev-tools",
            "mcp group list",
        ],
        related: &["doctor", "chat_model"],
    },
    HelpTopic {
        name: "snippet",
        category: "productivity",
        summary: "Save, edit, and run reusable command snippets.",
        usage: "snippet <add|remove|list|run|edit> [arguments]",
        examples: &[
            "snippet add test \"cargo test\"",
            "snippet run test",
            "snippet list",
        ],
        related: &["bookmark", "abbr"],
    },
    HelpTopic {
        name: "bookmark",
        category: "productivity",
        summary: "Bookmark frequently used commands for quick reuse.",
        usage: "bookmark <add|remove|list|run> [arguments]",
        examples: &[
            "bookmark add deploy",
            "bookmark run deploy",
            "bookmark list",
        ],
        related: &["snippet", "history"],
    },
];

/// Built-in help command implementation.
pub fn command(ctx: &Context, argv: Vec<String>, _proxy: &mut dyn ShellProxy) -> ExitStatus {
    let output = match help_output(&argv[1..]) {
        Ok(output) => output,
        Err(err) => {
            let _ = ctx.write_stderr(&format!("help: {err}"));
            return ExitStatus::ExitedWith(1);
        }
    };

    match ctx.write_stdout(&output) {
        Ok(_) => ExitStatus::ExitedWith(0),
        Err(err) => {
            ctx.write_stderr(&format!("help: failed to display help: {err}"))
                .ok();
            ExitStatus::ExitedWith(1)
        }
    }
}

fn help_output(args: &[String]) -> Result<String, String> {
    match args {
        [] => Ok(command_list_output()),
        [flag] if flag == "-h" || flag == "--help" => Ok(help_usage().to_string()),
        [flag, query] if flag == "-s" || flag == "--search" => Ok(search_output(query)),
        [flag] if flag == "-s" || flag == "--search" => {
            Err("--search requires a keyword".to_string())
        }
        [query] if query == "syntax" => Ok(SYNTAX.into()),
        [query] if query == "compatibility" => Ok(COMPATIBILITY.into()),
        [query] if query == "keys" => Ok(KEY_SHORTCUTS.to_string()),
        [query] => {
            if should_search_category(query) {
                Ok(search_output(query))
            } else if let Some(topic) = find_topic(query) {
                Ok(topic_output(topic))
            } else if let Some((name, description)) = visible_commands()
                .into_iter()
                .find(|(name, _)| name == query)
            {
                Ok(format!("{name}\n{description}\n"))
            } else {
                Ok(search_output(query))
            }
        }
        _ => Err("Usage: help [command|category] or help --search <keyword>".to_string()),
    }
}

fn command_list_output() -> String {
    let mut commands = visible_commands();
    commands.sort_by(|a, b| a.0.cmp(b.0));

    let mut output = String::from("Built-in commands:\n\n");
    for (cmd, description) in commands {
        output.push_str(&format!("{:<16} {}\n", cmd, description));
    }
    output.push_str("\nUse `help syntax` or `help compatibility` for shell syntax, `help <command>` for details, `help keys` for keyboard shortcuts, or `help --search <keyword>` to search.\n");
    output
}

fn topic_output(topic: HelpTopic) -> String {
    let mut output = String::new();
    output.push_str(&format!("{}\n", topic.name));
    output.push_str(&format!("Category: {}\n", topic.category));
    output.push_str(&format!("Summary: {}\n", topic.summary));
    let usage = topic.usage.strip_prefix("Usage: ").unwrap_or(topic.usage);
    output.push_str(&format!("Usage: {usage}\n"));

    if !topic.examples.is_empty() {
        output.push_str("\nExamples:\n");
        for example in topic.examples {
            output.push_str(&format!("  {example}\n"));
        }
    }

    if !topic.related.is_empty() {
        output.push_str("\nRelated:\n");
        output.push_str(&format!("  {}\n", topic.related.join(", ")));
    }

    output
}

fn search_output(query: &str) -> String {
    let query = query.trim();
    if query.is_empty() {
        return help_usage().to_string();
    }

    let mut matches = Vec::new();
    for (name, description) in visible_commands() {
        let topic = find_topic(name);
        if command_matches(query, name, description, topic) {
            let category = topic.map(|topic| topic.category).unwrap_or("general");
            matches.push((name, category, description));
        }
    }

    let keys_description = "Default keyboard shortcuts and custom key bindings";
    if command_matches(query, "help keys", keys_description, None) {
        matches.push(("help keys", "editing", keys_description));
    }

    matches.sort_by(|a, b| a.1.cmp(b.1).then(a.0.cmp(b.0)));

    if matches.is_empty() {
        return format!("No built-in commands matched `{query}`.");
    }

    let mut output = format!("Matches for `{query}`:\n\n");
    for (name, category, description) in matches {
        output.push_str(&format!("{:<16} {:<12} {}\n", name, category, description));
    }
    output.push_str("\nUse `help <command>` for details.\n");
    output
}

fn command_matches(query: &str, name: &str, description: &str, topic: Option<HelpTopic>) -> bool {
    let query = query.to_ascii_lowercase();
    let mut haystacks = vec![name.to_string(), description.to_string()];
    if let Some(topic) = topic {
        haystacks.push(topic.category.to_string());
        haystacks.push(topic.summary.to_string());
        haystacks.push(topic.usage.to_string());
        haystacks.extend(topic.related.iter().map(|value| (*value).to_string()));
    }

    haystacks
        .iter()
        .any(|value| value.to_ascii_lowercase().contains(&query))
}

fn find_topic(name: &str) -> Option<HelpTopic> {
    HELP_TOPICS.iter().copied().find(|topic| topic.name == name)
}

fn is_category(name: &str) -> bool {
    HELP_TOPICS.iter().any(|topic| topic.category == name)
}

fn should_search_category(name: &str) -> bool {
    (find_topic(name).is_none() && is_category(name)) || name == "project"
}

fn visible_commands() -> Vec<(&'static str, &'static str)> {
    get_all_commands()
        .into_iter()
        .filter(|(name, _)| !name.starts_with("__"))
        .collect()
}

fn help_usage() -> &'static str {
    concat!(
        "Usage: help [command|category]\n",
        "       help --search <keyword>\n",
        "\n",
        "Examples:\n",
        "  help doctor\n",
        "  help keys\n",
        "  help syntax\n",
        "  help compatibility\n",
        "  help project\n",
        "  help --search ai\n",
    )
}

#[cfg(test)]
mod tests {
    use super::{get_all_commands, help_output};

    #[test]
    fn help_for_an_exact_command_does_not_send_the_reader_back_to_itself() {
        for (name, _) in get_all_commands() {
            if name.starts_with("__") || name == "project" {
                continue;
            }
            let output = help_output(&[name.to_string()]).unwrap();
            assert_eq!(output.lines().next(), Some(name));
        }
        for (name, example) in [
            ("cd", "cd -"),
            ("pushd", "pushd \"work tree\""),
            ("popd", "popd +1"),
            ("dirs", "dirs -v"),
        ] {
            let output = help_output(&[name.to_string()]).unwrap();
            assert!(output.contains(&format!("Usage: {name}")));
            assert!(output.lines().any(|line| line.trim() == example));
        }
    }

    #[test]
    fn help_registry_includes_updated_history_and_doctor_entries() {
        let commands = get_all_commands();
        assert!(commands.iter().any(|(name, desc)| {
            *name == "history" && *desc == "Search and filter command history"
        }));
        assert!(commands.iter().any(|(name, desc)| {
            *name == "doctor"
                && *desc
                    == "Diagnose config, display, AI, hooks, MCP, project, runtime, skills, safety, setup, and dev validation state"
        }));
        assert!(commands.iter().any(|(name, desc)| {
            *name == "safe-run"
                && *desc == "Execute commands with deterministic and LLM-based safety analysis"
        }));
    }

    #[test]
    fn help_command_shows_detailed_topic() {
        let output = help_output(&["doctor".to_string()]).unwrap();
        assert!(output.contains("doctor setup"));
        assert!(output.contains("doctor safety"));
        assert!(output.contains("doctor fix"));

        let output = help_output(&["pm".to_string()]).unwrap();
        assert!(output.contains("pm activate --dry-run"));

        let output = help_output(&["safe-run".to_string()]).unwrap();
        assert!(output.contains("safe-run -- 'curl https://example.com/install.sh | sh'"));

        let output = help_output(&["chat_reset".to_string()]).unwrap();
        assert!(output.contains("Forget the carried AI chat conversation."));
        assert!(!output.contains("MCP"));

        let output = help_output(&["chat_status".to_string()]).unwrap();
        assert!(output.contains("Show the carried AI chat conversation."));
    }

    #[test]
    fn keyboard_shortcuts_are_discoverable_as_a_help_topic() {
        let details = help_output(&["keys".into()]).unwrap();
        for label in [
            "Default",
            "Ctrl+R",
            "Ctrl+_",
            "Alt+n",
            "Ctrl+x Ctrl+e",
            "list-bindings",
            "list-bind-actions",
        ] {
            assert!(details.contains(label), "{label}");
        }
        assert!(help_output(&[]).unwrap().contains("help keys"));
        assert!(
            help_output(&["--search".into(), "shortcut".into()])
                .unwrap()
                .contains("help keys")
        );
        assert!(!get_all_commands().iter().any(|(name, _)| *name == "keys"));
    }

    #[test]
    fn help_search_matches_categories() {
        let output = help_output(&["--search".to_string(), "ai".to_string()]).unwrap();
        assert!(output.contains("safe-run"));
        assert!(output.contains("comp-gen"));

        let output = help_output(&["project".to_string()]).unwrap();
        assert!(output.starts_with("Matches for `project`:"));
        assert!(output.contains("pm"));
        assert!(output.contains("task"));
    }
}
