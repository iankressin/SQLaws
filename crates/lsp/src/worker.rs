use std::env;
use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, TryRecvError};

use crate::check::{CheckError, CheckJob};
use crate::report::{FileReport, decode};

pub(crate) fn run(job: &CheckJob, cancel: &Receiver<()>) -> Result<FileReport, CheckError> {
    let mut command = command(job, env::var_os("PATH").as_deref())?;
    if cancel.try_recv() != Err(TryRecvError::Empty) {
        return Err(CheckError::Cancelled);
    }
    let mut child = command.spawn().map_err(|_| CheckError::Launch)?;
    let output = collect(&mut child, cancel).inspect_err(|_| {
        let _ = child.kill();
        let _ = child.wait();
    })?;
    decode(&output, job)
}

pub(crate) fn command(job: &CheckJob, path: Option<&OsStr>) -> Result<Command, CheckError> {
    let program = match &job.sqlws_path {
        Some(path) if executable(path) => path.clone(),
        Some(_) => return Err(CheckError::Launch),
        None => env::split_paths(path.ok_or(CheckError::Launch)?)
            .map(|dir| dir.join(format!("sqlws{}", env::consts::EXE_SUFFIX)))
            .find(|candidate| executable(candidate))
            .ok_or(CheckError::Launch)?,
    };
    let mut command = Command::new(program);
    command
        .arg("check")
        .arg("--schema")
        .arg(&job.schema_path)
        .args(["--format", "json"])
        .arg(&job.query_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(command)
}

fn executable(path: &Path) -> bool {
    if !path.is_absolute() || !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().is_ok_and(|info| info.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    true
}

fn collect(child: &mut Child, cancel: &Receiver<()>) -> Result<Output, CheckError> {
    let mut stdout = child.stdout.take().ok_or(CheckError::Io)?;
    let mut stderr = child.stderr.take().ok_or(CheckError::Io)?;
    let report = thread::Builder::new()
        .spawn(move || {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes).map(|_| bytes)
        })
        .map_err(|_| CheckError::Io)?;
    let drain = thread::Builder::new()
        .spawn(move || io::copy(&mut stderr, &mut io::sink()))
        .map_err(|_| CheckError::Io)?;
    loop {
        if let Some(status) = child.try_wait().map_err(|_| CheckError::Io)?
            && report.is_finished()
            && drain.is_finished()
        {
            drain.join().ok().and_then(Result::ok).ok_or(CheckError::Io)?;
            let stdout = report.join().ok().and_then(Result::ok).ok_or(CheckError::Io)?;
            return Ok(Output { status, stdout, stderr: Vec::new() });
        }
        if cancel.recv_timeout(Duration::from_millis(10)) != Err(RecvTimeoutError::Timeout) {
            return Err(CheckError::Cancelled);
        }
    }
}
