//! Open a selected repository in a separate Emacs frame, keeping the shell in place.

use crate::{ShellProxy, repository_picker, runtime_spawn::runtime_command};
use anyhow::{Context as _, Result, ensure};
use dsh_types::{Context, ExitStatus};

pub(crate) const USAGE: &str = "Usage: ed [--] [query]
       ed --list
       ed -h | --help
Select a directory from rrc list. Enter opens a new Emacs frame, Esc cancels.
Use --list to print the paths without opening the picker.";

pub(crate) fn description() -> &'static str {
    "Open a local repository in a new Emacs frame"
}

pub(crate) fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    match run(ctx, &argv[1..], proxy) {
        Ok(()) => ExitStatus::ExitedWith(0),
        Err(err) => {
            let _ = ctx.write_stderr(&format!("ed: {err:#}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

fn run(ctx: &Context, args: &[String], proxy: &mut dyn ShellProxy) -> Result<()> {
    let Some(path) = repository_picker::pick(ctx, proxy, args, "ed> ", USAGE)? else {
        return Ok(());
    };
    ensure!(
        std::path::Path::new(&path).is_dir(),
        "repository unavailable: {path}"
    );
    open_frame(proxy, std::path::Path::new(&path), None)
}

pub fn open_frame(
    proxy: &mut dyn ShellProxy,
    path: &std::path::Path,
    line: Option<u32>,
) -> Result<()> {
    let mut client = runtime_command(proxy, "emacsclient")?;
    client.args(["--create-frame", "--no-wait"]);
    configure_display(proxy, &mut client)?;
    client.arg("--");
    if let Some(line) = line {
        client.arg(format!("+{line}"));
    }
    let status = client
        .arg(path)
        .status()
        .context("failed to launch emacsclient")?;
    ensure!(status.success(), "emacsclient failed ({status})");
    Ok(())
}

// Native macOS frames do not require X11 or a systemd user session.
#[cfg(target_os = "macos")]
fn configure_display(_: &mut dyn ShellProxy, _: &mut std::process::Command) -> Result<()> {
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn configure_display(proxy: &mut dyn ShellProxy, client: &mut std::process::Command) -> Result<()> {
    use std::os::unix::fs::FileTypeExt;
    // Only consult the exported values in the runtime snapshot.
    let exported = |name: &str| {
        client
            .get_envs()
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value?.to_str())
            .unwrap_or_default()
    };
    let mut display = exported("DISPLAY").to_owned();
    let wayland = !exported("WAYLAND_DISPLAY").is_empty();
    // A persistent Herdr server can predate desktop login. Refresh only local
    // displays, and limit the refreshed environment to this client.
    if exported("HERDR_ENV") == "1"
        && (display.is_empty() || local_display_number(&display).is_some())
    {
        let session = runtime_command(proxy, "systemctl")?
            .args(["--user", "show-environment"])
            .output()?;
        ensure!(
            session.status.success(),
            "cannot read the user display environment"
        );
        let env = std::str::from_utf8(&session.stdout)?;
        let value = |key: &str| env.lines().find_map(|line| line.strip_prefix(key));
        display = value("DISPLAY=").unwrap_or_default().to_owned();
        let number = local_display_number(&display).context("no active local display")?;
        let auth = value("XAUTHORITY=")
            .map(std::path::Path::new)
            .filter(|path| {
                path.is_absolute() && path.is_file() && std::fs::File::open(path).is_ok()
            })
            .context("no readable local XAUTHORITY")?;
        ensure!(
            std::fs::metadata(format!("/tmp/.X11-unix/X{number}"))
                .is_ok_and(|m| m.file_type().is_socket()),
            "local XWayland socket not found"
        );
        client.env("XAUTHORITY", auth).env("DISPLAY", &display);
    }
    if !display.is_empty() {
        client.arg(format!("--display={display}"));
    } else {
        ensure!(wayland, "no GUI display");
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn local_display_number(display: &str) -> Option<&str> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mut parts = display.strip_prefix(':')?.split('.');
    let number = parts.next()?;
    (digits(number) && parts.next().is_none_or(digits) && parts.next().is_none()).then_some(number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestShellProxy;

    #[test]
    fn native_frames_do_not_depend_on_x11_but_linux_needs_a_display() {
        let mut proxy = TestShellProxy::default();
        proxy.vars.insert("DISPLAY".into(), ":42".into());
        proxy
            .vars
            .insert("WAYLAND_DISPLAY".into(), "wayland-0".into());
        let mut client = std::process::Command::new("emacsclient");
        let result = configure_display(&mut proxy, &mut client);
        if cfg!(target_os = "macos") {
            result.unwrap();
        } else {
            assert!(result.unwrap_err().to_string().contains("no GUI display"));
        }
    }

    #[test]
    fn herdr_refresh_is_limited_to_local_displays() {
        let mut proxy = TestShellProxy::default();
        for display in [":0", ":12.0", "", "localhost:10.0"] {
            let mut client = std::process::Command::new("emacsclient");
            client.env("HERDR_ENV", "1").env("DISPLAY", display);
            let result = configure_display(&mut proxy, &mut client);
            if cfg!(target_os = "macos") || display == "localhost:10.0" {
                result.unwrap();
            } else {
                // A local display must be refreshed even if it looks valid.
                assert!(result.unwrap_err().to_string().contains("systemctl"));
            }
        }
    }
}
