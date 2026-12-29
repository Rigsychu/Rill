//! Own a media helper and all of the processes it launches.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{from_mut, from_ref, null, null_mut};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio::process::{Child, Command};
use windows_sys::Win32::{
    Foundation::{HANDLE, NTSTATUS, RtlNtStatusToDosError},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        },
        Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED},
    },
};

// Tokio exposes the process handle but not the primary thread handle that
// ResumeThread requires. Only resume a newly created, still-suspended helper.
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtResumeProcess(process: HANDLE) -> NTSTATUS;
}

/// Keep this guard alive through `child.wait().await`. Dropping it cancels
/// the whole job, including descendants that outlive the direct child.
#[must_use = "dropping the guard stops the media helper"]
#[derive(Debug)]
pub struct JobChild {
    pub child: Child,
    // Drop the direct process handle before checking for remaining processes.
    job: ProcessTree,
}

#[derive(Debug)]
struct ProcessTree(OwnedHandle);

impl JobChild {
    pub fn spawn(cmd: &mut Command) -> Result<Self> {
        let job = create_job()?;
        // A running helper could start ffmpeg before we assign it to the job.
        let spawned = cmd
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn();
        // Do not leave the command suspended if the caller reuses it.
        cmd.creation_flags(CREATE_NO_WINDOW);
        let guard = Self {
            job: ProcessTree(job),
            child: spawned.context("Could not start the media helper")?,
        };
        let process = guard
            .child
            .raw_handle()
            .context("Missing process handle for the media helper")?;
        // SAFETY: The guard owns both handles throughout assignment and resume.
        if unsafe { AssignProcessToJobObject(guard.job.0.as_raw_handle(), process) } == 0 {
            return Err(io::Error::last_os_error())
                .context("Could not assign the media helper to its Windows job");
        }
        // SAFETY: This is the process we just created with CREATE_SUSPENDED.
        let status = unsafe { NtResumeProcess(process) };
        if status < 0 {
            // SAFETY: This function accepts an NTSTATUS by value.
            let code = unsafe { RtlNtStatusToDosError(status) };
            return Err(io::Error::from_raw_os_error(code as i32))
                .with_context(|| format!("Could not resume the media helper ({status:#010x})"));
        }
        Ok(guard)
    }
}

impl Drop for JobChild {
    fn drop(&mut self) {
        // Also covers failure before job assignment. Tokio treats start_kill
        // as a no-op after a successful wait.
        let _ = self.child.start_kill();
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        // Closing a kill-on-close handle alone can race cleanup of unpacked
        // DLLs. Request termination while we can still observe the whole job.
        let job = self.0.as_raw_handle();
        // SAFETY: This private job handle remains open throughout Drop.
        if unsafe { TerminateJobObject(job, 1) } == 0 {
            return; // KILL_ON_JOB_CLOSE still applies.
        }
        let start = Instant::now();
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        loop {
            // SAFETY: The output buffer matches the requested information class.
            let ok = unsafe {
                QueryInformationJobObject(
                    job,
                    JobObjectBasicAccountingInformation,
                    from_mut(&mut info).cast(),
                    size_of_val(&info) as u32,
                    null_mut(),
                )
            };
            // Never block a runtime worker indefinitely on a stalled driver.
            if ok == 0 || info.ActiveProcesses == 0 || start.elapsed() >= Duration::from_secs(1) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn create_job() -> Result<OwnedHandle> {
    // SAFETY: Null attributes and name create a private, non-inheritable handle.
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error()).context("Could not create a Windows media job");
    }
    // SAFETY: We have sole ownership of the new, non-null job handle.
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: The information class, buffer type and byte count agree, and
    // the handle and buffer remain valid for the duration of the call.
    let configured = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            from_ref(&limits).cast(),
            size_of_val(&limits) as u32,
        )
    };
    if configured == 0 {
        return Err(io::Error::last_os_error()).context("Could not enable media job cleanup");
    }
    Ok(job)
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command as StdCommand, Stdio};
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::time::timeout;

    use super::*;

    const ROLE: &str = "RILL_MEDIA_JOB_TEST_ROLE";
    const LIMIT: Duration = Duration::from_secs(10);

    fn fixture(role: &str) -> StdCommand {
        let mut cmd = StdCommand::new(std::env::current_exe().unwrap());
        cmd.args(["--ignored", "--nocapture", "rill_media_job_fixture"])
            .env(ROLE, role)
            .creation_flags(CREATE_NO_WINDOW);
        cmd
    }

    // Run just this fixture in a copy of the test binary. The nested copy
    // inherits the same pipes, so its lifetime is observable without PID races.
    #[test]
    #[ignore = "subprocess fixture for the media job tests"]
    fn rill_media_job_fixture() -> io::Result<()> {
        match std::env::var(ROLE).as_deref() {
            Ok("parent") => assert!(fixture("leaf").status()?.success()),
            Ok("leaf") => {
                println!("leaf ready");
                io::stdout().flush()?;
                let mut line = String::new();
                io::stdin().read_line(&mut line)?;
                assert_eq!(line.trim_end(), "finish");
            }
            _ => {}
        }
        Ok(())
    }

    async fn spawn_fixture(role: &str) -> Result<JobChild> {
        let mut cmd = Command::from(fixture(role));
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut guard = JobChild::spawn(&mut cmd)?;
        timeout(LIMIT, async {
            let mut lines = BufReader::new(guard.child.stdout.as_mut().unwrap()).lines();
            while let Some(line) = lines.next_line().await? {
                if line.ends_with("leaf ready") {
                    return Ok(());
                }
            }
            anyhow::bail!("Media test helper exited before becoming ready")
        })
        .await??;
        assert!(guard.child.try_wait()?.is_none());
        Ok(guard)
    }

    #[tokio::test]
    async fn normal_wait_preserves_pipes_and_success() -> Result<()> {
        let mut guard = spawn_fixture("leaf").await?;
        let mut input = guard.child.stdin.take().unwrap();
        input.write_all(b"finish\n").await?;
        drop(input);
        let status = timeout(LIMIT, guard.child.wait()).await??;
        assert!(status.success());
        assert_eq!(guard.child.try_wait()?, Some(status));
        Ok(())
    }

    #[tokio::test]
    async fn dropping_guard_stops_the_blocked_grandchild() -> Result<()> {
        let mut guard = spawn_fixture("parent").await?;
        let input = guard.child.stdin.take().unwrap();
        let mut output = guard.child.stdout.take().unwrap();
        drop(guard);
        // Keep stdin open. Only termination should release the blocked leaf.
        assert_eq!(timeout(LIMIT, output.read(&mut [0])).await??, 0);
        drop(input);
        Ok(())
    }
}
