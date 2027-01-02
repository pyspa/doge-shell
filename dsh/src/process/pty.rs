use anyhow::{Context, Result};
use nix::fcntl::OFlag;
use nix::pty::{PtyMaster, Winsize, grantpt, posix_openpt, unlockpt};
use nix::unistd::setsid;
use std::os::unix::io::{AsRawFd, FromRawFd, IntoRawFd, RawFd};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PtyMode {
    OutputOnly,
    FullProxy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PtyChildConfig {
    pub slave: RawFd,
    pub mode: PtyMode,
}

#[derive(Debug)]
pub struct Pty {
    pub master: std::fs::File,
    pub slave: std::fs::File,
    pub name: PathBuf,
}

// ptsname uses shared storage, so concurrent allocations can open the
// same slave. Resolve each name into a caller-owned buffer instead.
#[cfg(not(target_os = "macos"))]
fn slave_path(master: &PtyMaster) -> Result<PathBuf> {
    Ok(nix::pty::ptsname_r(master)
        .context("ptsname_r failed")?
        .into())
}

#[cfg(target_os = "macos")]
fn slave_path(master: &PtyMaster) -> Result<PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;

    let mut name = [0u8; 128];
    // SAFETY: TIOCPTYGNAME writes a 128-byte name into the supplied buffer.
    // The borrowed master stays open throughout the synchronous ioctl.
    let result = unsafe {
        libc::ioctl(
            master.as_raw_fd(),
            libc::TIOCPTYGNAME as libc::c_ulong,
            name.as_mut_ptr(),
        )
    };
    if result < 0 {
        return Err(std::io::Error::last_os_error()).context("TIOCPTYGNAME failed");
    }
    let path = CStr::from_bytes_until_nul(&name).context("unterminated PTY name")?;
    Ok(OsStr::from_bytes(path.to_bytes()).into())
}

impl Pty {
    pub fn new() -> Result<Self> {
        // Open the master side
        let master_fd =
            posix_openpt(OFlag::O_RDWR | OFlag::O_NOCTTY).context("posix_openpt failed")?;

        // Grant access to the slave
        grantpt(&master_fd).context("grantpt failed")?;

        // Unlock the slave
        unlockpt(&master_fd).context("unlockpt failed")?;

        let name = slave_path(&master_fd)?;

        use std::fs::OpenOptions;
        let slave = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&name)
            .context("failed to open slave pty")?;

        let master = unsafe { std::fs::File::from_raw_fd(master_fd.into_raw_fd()) };

        Ok(Self {
            master,
            slave,
            name,
        })
    }

    /// Clone only the master side.
    ///
    /// The PTY output monitor and the input proxy both use the master only;
    /// cloning the slave as well would waste an fd and couple output/input
    /// setup failures together.
    pub(crate) fn try_clone_master(&self) -> Result<std::fs::File> {
        self.master.try_clone().context("failed to clone master")
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        let ws = Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };

        unsafe {
            // TIOCSWINSZ is ioctl for setting window size
            // nix::ioctl! macro is needed or use the function if available.
            // nix has `tcsetwinsize` ? No, `ioctl_write_ptr_bad!` maybe?
            // Actually nix::pty doesn't expose it directly in older versions?
            // Check nix 0.26 docs. It might be in termios?
            // To be safe and simple, let's look for a helper or implement needed ioctl.

            // libc::TIOCSWINSZ
            let res = libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &ws);
            if res != 0 {
                return Err(anyhow::anyhow!("ioctl TIOCSWINSZ failed"));
            }
        }
        Ok(())
    }
}

/// Start a new session and set the controlling terminal to the given slave PTY
/// This should be called in the child process
pub fn make_controlling_terminal(slave_fd: RawFd) -> Result<()> {
    setsid().context("setsid failed")?;

    // Set controlling terminal
    unsafe {
        if libc::ioctl(slave_fd, libc::TIOCSCTTY as libc::c_ulong, 0) != 0 {
            return Err(anyhow::anyhow!("ioctl TIOCSCTTY failed"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Pty;
    use std::collections::HashSet;
    use std::sync::RwLock;

    #[test]
    fn concurrent_allocations_keep_distinct_live_slaves() {
        const PAIRS: usize = 8;
        let start = RwLock::new(());
        for _ in 0..4 {
            let pairs = std::thread::scope(|scope| {
                let gate = start.write().unwrap();
                let workers = (0..PAIRS)
                    .map(|_| {
                        scope.spawn(|| {
                            let _guard = start.read().unwrap();
                            Pty::new().expect("allocate PTY")
                        })
                    })
                    .collect::<Vec<_>>();
                drop(gate);
                workers
                    .into_iter()
                    .map(|worker| worker.join().unwrap())
                    .collect::<Vec<_>>()
            });
            let mut names = HashSet::new();
            for pty in &pairs {
                assert_eq!(nix::unistd::ttyname(&pty.slave).unwrap(), pty.name);
                assert!(names.insert(&pty.name), "shared slave: {:?}", pty.name);
            }
        }
    }
}
