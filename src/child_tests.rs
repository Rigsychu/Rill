use std::io::{self, Write};
#[cfg(windows)]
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
        .env(ROLE, role);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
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
