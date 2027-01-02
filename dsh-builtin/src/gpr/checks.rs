//! Query GitHub CLI in JSON mode, including while watching. Its native
//! --watch is incompatible with --json, which we need for failure filtering.
use super::{ShellProxy, USAGE};
use crate::runtime_spawn::runtime_command;
use anyhow::{Context as _, Result, ensure};
use chrono::{DateTime, Utc};
use dsh_types::{Context, ExitStatus};
use serde::Deserialize;
use std::{fmt::Write, time::Duration};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Check {
    name: String,
    workflow: Option<String>,
    bucket: Bucket,
    link: Option<String>,
    started_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Bucket {
    Pass,
    Fail,
    Cancel,
    Pending,
    Skipping,
}

struct Report {
    text: String,
    pending: usize,
    failures: usize,
}

impl Report {
    fn code(&self) -> i32 {
        if self.failures > 0 {
            1
        } else if self.pending > 0 {
            8
        } else {
            0
        }
    }
}

fn clean(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn report(checks: &[Check], failed_only: bool) -> Result<Report> {
    ensure!(
        !checks.is_empty(),
        "no checks reported for this pull request"
    );
    let (mut passed, mut failures, mut pending, mut skipped) = (0, 0, 0, 0);
    let mut text = String::new();
    for check in checks {
        let (label, failed) = match check.bucket {
            Bucket::Pass => {
                passed += 1;
                ("pass", false)
            }
            Bucket::Skipping => {
                skipped += 1;
                ("skip", false)
            }
            Bucket::Pending => {
                pending += 1;
                ("pending", false)
            }
            Bucket::Fail => {
                failures += 1;
                ("fail", true)
            }
            Bucket::Cancel => {
                failures += 1;
                ("cancel", true)
            }
        };
        if failed_only && !failed {
            continue;
        }
        write!(text, "{label:<8} ")?;
        if let Some(workflow) = check.workflow.as_deref().filter(|w| !w.is_empty()) {
            write!(text, "{} / ", clean(workflow))?;
        }
        text.push_str(&clean(&check.name));
        if let (Some(start), Some(end)) = (check.started_at, check.completed_at)
            && start.timestamp() > 0
            && end >= start
        {
            write!(text, "  {}s", (end - start).num_seconds())?;
        }
        if failed && let Some(link) = &check.link {
            write!(text, "  {}", clean(link))?;
        }
        text.push('\n');
    }
    write!(
        text,
        "{passed} passed, {failures} failed or cancelled, {pending} pending, {skipped} skipped"
    )?;
    Ok(Report {
        text,
        pending,
        failures,
    })
}

#[derive(Debug, thiserror::Error)]
#[error("interrupted")]
struct Interrupted;

fn gh(proxy: &mut dyn ShellProxy, args: &[&str]) -> Result<Vec<u8>> {
    use std::os::unix::process::ExitStatusExt;
    let out = runtime_command(proxy, "gh")?
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .output();
    // Consume the shell interrupt even when the child also received SIGINT.
    if proxy.is_canceled() {
        return Err(Interrupted.into());
    }
    let out = out.context("cannot run gh")?;
    if out.status.signal() == Some(nix::libc::SIGINT) || out.status.code() == Some(130) {
        return Err(Interrupted.into());
    }
    ensure!(
        out.status.success(),
        "gh pr {} failed ({}): {}",
        args[1],
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(out.stdout)
}

pub(super) fn command(
    ctx: &Context,
    proxy: &mut dyn ShellProxy,
    opts: &getopts::Matches,
) -> ExitStatus {
    match run(ctx, proxy, opts) {
        Ok(code) => ExitStatus::ExitedWith(code),
        Err(e) if e.is::<Interrupted>() => ExitStatus::ExitedWith(130),
        Err(e) => {
            let _ = ctx.write_stderr(&format!("gpr: {e:#}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

fn run(ctx: &Context, proxy: &mut dyn ShellProxy, opts: &getopts::Matches) -> Result<i32> {
    ensure!(
        !["web", "create", "title", "body", "base", "draft"]
            .iter()
            .any(|n| opts.opt_present(n)),
        USAGE
    );
    let watch = opts.opt_present("watch");
    // Pin the PR before polling, even if another shell changes the checkout.
    let number = match opts.free.as_slice() {
        [] if watch => Some(
            String::from_utf8(gh(
                proxy,
                &["pr", "view", "--json", "number", "--jq", ".number"],
            )?)?
            .trim()
            .to_owned(),
        ),
        [] => None,
        [n] => Some(n.clone()),
        _ => anyhow::bail!(USAGE),
    };
    let mut args = vec!["pr", "checks"];
    if let Some(n) = &number {
        ensure!(
            n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u64>().is_ok_and(|n| n > 0),
            USAGE
        );
        args.push(n);
    }
    args.extend(["--json", "name,workflow,bucket,link,startedAt,completedAt"]);
    let mut last = String::new();
    loop {
        let data = gh(proxy, &args)?;
        let checks: Vec<Check> =
            serde_json::from_slice(&data).context("invalid gh pr checks response")?;
        let result = report(&checks, opts.opt_present("failed"))?;
        if last != result.text {
            if let Some(n) = &number {
                ctx.write_stdout(&format!("PR #{n}"))?;
            }
            ctx.write_stdout(&result.text)?;
        }
        if !watch || result.pending == 0 {
            return Ok(result.code());
        }
        last = result.text;
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(100));
            if proxy.is_canceled() {
                return Ok(130);
            }
        }
    }
}
