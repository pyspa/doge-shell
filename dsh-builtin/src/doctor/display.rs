//! Inspect the exported display environment without connecting to a compositor.
use dsh_types::Context;
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;

#[derive(Serialize)]
pub(super) struct DisplayReport {
    status: &'static str,
    display: Option<String>,
    wayland_display: Option<String>,
    session_type: Option<String>,
    wayland_sockets: Vec<String>,
    suggestion: Option<String>,
}

impl DisplayReport {
    pub(super) fn inspect(mut env: HashMap<String, String>) -> Self {
        let display = env.remove("DISPLAY").filter(|s| !s.is_empty());
        let wayland_display = env.remove("WAYLAND_DISPLAY").filter(|s| !s.is_empty());
        let session_type = env.remove("XDG_SESSION_TYPE").filter(|s| !s.is_empty());
        let configured = display.is_some() || wayland_display.is_some();
        let wayland_sockets = if configured {
            Vec::new()
        } else {
            env.get("XDG_RUNTIME_DIR")
                .map(Path::new)
                .filter(|dir| dir.is_absolute())
                .map(socket_names)
                .unwrap_or_default()
        };
        let status = if configured {
            "configured"
        } else if wayland_sockets.is_empty() {
            "unconfigured"
        } else {
            "missing"
        };
        let suggestion = match wayland_sockets.as_slice() {
            [name] => Some(format!("export WAYLAND_DISPLAY={name}")),
            _ => None,
        };
        Self {
            status,
            display,
            wayland_display,
            session_type,
            wayland_sockets,
            suggestion,
        }
    }

    pub(super) fn print(&self, ctx: &Context) {
        let message = match self.status {
            "configured" => "ok display variable set (connection not tested)",
            "missing" => "warn no display set for GUI applications",
            _ => "info no display set and no local Wayland socket detected",
        };
        let _ = ctx.write_stdout(message);
        for (key, value) in [
            ("DISPLAY", &self.display),
            ("WAYLAND_DISPLAY", &self.wayland_display),
            ("XDG_SESSION_TYPE", &self.session_type),
        ] {
            let value = value.as_deref().unwrap_or("(unset)").escape_debug();
            let _ = ctx.write_stdout(&format!("  {key}={value}"));
        }
        if !self.wayland_sockets.is_empty() {
            let _ = ctx.write_stdout(&format!(
                "  Wayland sockets on this host (connection not tested): {}",
                self.wayland_sockets.join(", ")
            ));
        }
        if let Some(command) = &self.suggestion {
            let _ = ctx.write_stdout(&format!("  To use this host's desktop: {command}"));
        }
    }
}

// Only suggest conventional names that are safe to paste into the shell.
// Ignore lock files, symlinks and sockets with custom names.
fn socket_names(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let number = name.strip_prefix("wayland-")?;
            if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            entry.file_type().ok()?.is_socket().then_some(name)
        })
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn ignores_non_sockets_and_ambiguous_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let inspect = || {
            DisplayReport::inspect(HashMap::from([
                ("XDG_RUNTIME_DIR".into(), path.to_str().unwrap().into()),
                ("DISPLAY".into(), String::new()),
            ]))
        };
        fs::write(path.join("wayland-0"), "").unwrap();
        let _custom = UnixListener::bind(path.join("wayland-1;echo")).unwrap();
        std::os::unix::fs::symlink(path.join("wayland-1;echo"), path.join("wayland-2")).unwrap();
        assert_eq!(inspect().status, "unconfigured");
        let _first = UnixListener::bind(path.join("wayland-4")).unwrap();
        let _second = UnixListener::bind(path.join("wayland-3")).unwrap();
        let report = inspect();
        assert_eq!(report.wayland_sockets, ["wayland-3", "wayland-4"]);
        assert!(report.suggestion.is_none());
    }

    #[test]
    fn no_warning_without_evidence_of_a_desktop() {
        assert_eq!(
            DisplayReport::inspect(HashMap::new()).status,
            "unconfigured"
        );
        let env = HashMap::from([("WAYLAND_DISPLAY".into(), "custom".into())]);
        assert_eq!(DisplayReport::inspect(env).status, "configured");
    }
}
