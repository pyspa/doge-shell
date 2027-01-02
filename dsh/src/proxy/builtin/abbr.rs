use crate::shell::Shell;
use anyhow::{Result, bail};
use dsh_types::Context;

pub fn execute(shell: &mut Shell, _ctx: &Context, argv: Vec<String>) -> Result<()> {
    if argv.len() < 4 {
        bail!("abbr-command requires command, name, and expansion");
    }
    let command = argv[1].clone();
    let name = argv[2].clone();
    let expansion = argv[3..].join(" ");
    shell
        .environment
        .write()
        .variable_state
        .command_abbreviations
        .entry(command)
        .or_default()
        .insert(name, expansion);
    Ok(())
}

pub fn list(shell: &Shell, ctx: &Context) -> Result<()> {
    let mut entries = Vec::new();
    {
        let env = shell.environment.read();
        let vars = &env.variable_state;
        for (name, expansion) in &vars.abbreviations {
            entries.push((None, name.clone(), expansion.clone()));
        }
        for (command, definitions) in &vars.command_abbreviations {
            for (name, expansion) in definitions {
                entries.push((Some(command.clone()), name.clone(), expansion.clone()));
            }
        }
    }
    if entries.is_empty() {
        ctx.write_stdout("No abbreviations defined")?;
        return Ok(());
    }
    entries.sort();
    let scoped = entries.last().is_some_and(|entry| entry.0.is_some());
    let mut table = tabled::builder::Builder::default();
    if scoped {
        table.push_record(["name", "expansion", "command"]);
    } else {
        table.push_record(["name", "expansion"]);
    }
    for (command, name, expansion) in entries {
        let mut row = vec![name, expansion];
        if scoped {
            row.push(match command {
                Some(command) if command.is_empty() => "\"\"".into(),
                command => command.unwrap_or_default(),
            });
        }
        table.push_record(row);
    }
    ctx.write_stdout(&table.build().to_string())?;
    Ok(())
}

pub fn erase(shell: &mut Shell, ctx: &Context, args: &[String]) -> Result<()> {
    let [command, name] = args else {
        bail!("expected command and abbreviation name");
    };
    {
        let mut env = shell.environment.write();
        let scoped = &mut env.variable_state.command_abbreviations;
        let Some(entries) = scoped.get_mut(command) else {
            bail!("no abbreviation named '{name}' for '{command}'");
        };
        if entries.remove(name).is_none() {
            bail!("no abbreviation named '{name}' for '{command}'");
        }
        if entries.is_empty() {
            scoped.remove(command);
        }
    }
    ctx.write_stdout(&format!("Removed abbreviation for {command}: {name}"))?;
    Ok(())
}
