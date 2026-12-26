use crate::ShellProxy;
use dsh_types::{Context, ExitStatus};

pub fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    // Case 1: `export` (no arguments) -> print all exported variables
    if argv.len() == 1 {
        let vars = proxy.list_exported_vars();
        let mut output = String::new();
        for (key, value) in vars {
            output.push_str(&format!("declare -x {}=\"{}\"\n", key, value));
        }
        // Remove the last newline before writing
        if let Some(s) = output.strip_suffix('\n')
            && ctx.write_stdout(s).is_err()
        {
            return ExitStatus::ExitedWith(1);
        }
        return ExitStatus::ExitedWith(0);
    }

    // Case 2: `export VAR=value` or `export VAR`
    let mut failed = false;
    for arg in &argv[1..] {
        let name = arg.split_once('=').map_or(arg.as_str(), |(name, _)| name);
        if !dsh_types::shell_variable::is_valid_shell_var_name(name) {
            let _ = ctx.write_stderr(&format!("export: invalid variable name: {name:?}"));
            failed = true;
            continue;
        }
        if let Some((var, value)) = arg.split_once('=') {
            // `export VAR=value`
            proxy.set_and_export_var(var.to_string(), value.to_string());
        } else {
            // `export VAR`
            proxy.export_var(arg);
        }
    }

    ExitStatus::ExitedWith(i32::from(failed))
}

pub fn description() -> &'static str {
    "Set export attribute for shell variables"
}

pub(crate) fn unset(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    let mut names = &argv[1..];
    if let [flag] = names
        && matches!(flag.as_str(), "-h" | "--help")
    {
        return ExitStatus::ExitedWith(i32::from(
            ctx.write_stdout("Usage: unset [-v] [--] NAME...").is_err(),
        ));
    }
    if names.first().is_some_and(|s| s == "-v") {
        names = &names[1..];
    }
    if names.first().is_some_and(|s| s == "--") {
        names = &names[1..];
    } else if let Some(flag) = names.first().filter(|s| s.starts_with('-')) {
        let _ = ctx.write_stderr(&format!("unset: unsupported option: {flag}"));
        return ExitStatus::ExitedWith(1);
    }
    if names.is_empty() {
        let _ = ctx.write_stderr("Usage: unset [-v] [--] NAME...");
        return ExitStatus::ExitedWith(1);
    }
    let mut failed = false;
    for name in names {
        if dsh_types::shell_variable::is_valid_shell_var_name(name) {
            proxy.unset_env_var(name);
        } else {
            let _ = ctx.write_stderr(&format!("unset: invalid variable name: {name:?}"));
            failed = true;
        }
    }
    ExitStatus::ExitedWith(i32::from(failed))
}
