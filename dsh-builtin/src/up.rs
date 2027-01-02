//! Navigate through ancestors using the same shell transition as cd.
use crate::ShellProxy;
use anyhow::{Context as _, Result, ensure};
use dsh_types::{Context, ExitStatus};

pub(crate) const USAGE: &str = "Usage: up [levels | name | --root]
Move up one level by default, or to the nearest named ancestor.
--root selects the Git working tree root.";

pub(crate) fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    match run(ctx, &argv[1..], proxy) {
        Ok(()) => ExitStatus::ExitedWith(0),
        Err(e) => {
            let _ = ctx.write_stderr(&format!("up: {e:#}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

fn run(ctx: &Context, args: &[String], proxy: &mut dyn ShellProxy) -> Result<()> {
    ensure!(args.len() <= 1, USAGE);
    let arg = args.first().map_or("1", String::as_str);
    let target = match arg {
        "-h" | "--help" => return ctx.write_stdout(USAGE),
        "--root" => crate::ga::repository_root(&proxy.command_runtime_snapshot()?)?,
        _ => {
            ensure!(
                !arg.is_empty() && !arg.starts_with('-') && !arg.contains('/'),
                USAGE
            );
            let cwd = proxy.get_current_dir()?;
            let mut ancestors = cwd.ancestors().skip(1);
            if arg.bytes().all(|b| b.is_ascii_digit()) {
                let n = arg.parse::<usize>().context("invalid level count")?;
                ensure!(n > 0, USAGE);
                ancestors.nth(n - 1)
            } else {
                ancestors.find(|p| p.file_name().is_some_and(|s| s == arg))
            }
            .context("no such ancestor")?
            .to_path_buf()
        }
    };
    proxy.changepwd(target.to_str().context("directory is not UTF-8")?)
}
