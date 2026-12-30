//! Media helpers run in their own Unix process group. Cancellation must
//! release pipes inherited by ffmpeg or a JavaScript runtime as well.
use anyhow::{Context, Result};
use tokio::process::{Child, Command};

#[must_use = "dropping the guard stops the media helper"]
#[derive(Debug)]
pub struct JobChild {
    pub child: Child,
}

impl JobChild {
    pub fn spawn(cmd: &mut Command) -> Result<Self> {
        let child = cmd
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .context("Could not start the media helper")?;
        Ok(Self { child })
    }
}

impl Drop for JobChild {
    fn drop(&mut self) {
        // Tokio forgets the PID after wait. Never signal a reaped leader's
        // number, which the OS is free to assign to an unrelated process.
        if let Some(pid) = self.child.id().and_then(|n| libc::pid_t::try_from(n).ok())
            && pid > 1
        {
            // SAFETY: process_group(0) created this group with the child's
            // PID. A negative value addresses only that group.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
            let _ = self.child.start_kill();
        }
    }
}

#[cfg(test)]
#[path = "child_tests.rs"]
mod tests;
