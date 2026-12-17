use std::collections::BTreeMap;
use std::env;
use std::ffi::OsStr;
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, TryRecvError};

use crate::check::{CheckError, CheckJob};
use crate::report::{FileReport, decode};
use crate::schema::read_limited;

const REPORT_LIMIT: usize = 64 * 1024 * 1024;

#[derive(serde::Serialize)]
struct EditorInputs<'a> {
    schema: &'a str,
    query: &'a str,
    references: BTreeMap<&'a str, &'a str>,
}

fn editor_inputs(job: &CheckJob) -> Result<Option<Vec<u8>>, CheckError> {
    if job.references.is_empty() {
        return Ok(None);
    }
    let inputs = EditorInputs {
        schema: std::str::from_utf8(&job.schema).map_err(|_| CheckError::Unreadable)?,
        query: &job.query,
        references: job.references.texts()?,
    };
    serde_json::to_vec(&inputs).map(Some).map_err(|_| CheckError::Io)
}

pub(crate) fn run(job: &CheckJob, cancel: &Receiver<()>) -> Result<FileReport, CheckError> {
    let mut command = command(job, env::var_os("PATH").as_deref())?;
    if cancel.try_recv() != Err(TryRecvError::Empty) {
        return Err(CheckError::Cancelled);
    }
    let inputs = editor_inputs(job)?;
    let mut child = command.spawn().map_err(|_| CheckError::Launch)?;
    let output = collect(&mut child, cancel, inputs).inspect_err(|_| {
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
    command.args(["check", "--schema"]).arg(&job.schema_path);
    command.args(["--format", "json"]).arg(&job.query_path);
    if job.references.is_empty() {
        command.stdin(Stdio::null());
    } else {
        command.arg("--confirm-editor-inputs").stdin(Stdio::piped());
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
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

fn collect(
    child: &mut Child,
    cancel: &Receiver<()>,
    inputs: Option<Vec<u8>>,
) -> Result<Output, CheckError> {
    let writer = if let Some(bytes) = inputs {
        let mut stdin = child.stdin.take().ok_or(CheckError::Io)?;
        let write = thread::Builder::new()
            .spawn(move || stdin.write_all(&bytes))
            .map_err(|_| CheckError::Io)?;
        Some(write)
    } else {
        None
    };
    let stdout = child.stdout.take().ok_or(CheckError::Io)?;
    let mut stderr = child.stderr.take().ok_or(CheckError::Io)?;
    let report = thread::Builder::new()
        .spawn(move || read_limited(stdout, REPORT_LIMIT))
        .map_err(|_| CheckError::Io)?;
    let drain = thread::Builder::new()
        .spawn(move || io::copy(&mut stderr, &mut io::sink()))
        .map_err(|_| CheckError::Io)?;
    while !report.is_finished() {
        wait_for_output(cancel)?;
    }
    let stdout = match report.join().map_err(|_| CheckError::Io)? {
        Ok(bytes) => bytes,
        Err(ErrorKind::FileTooLarge) => return Err(CheckError::Oversized),
        Err(_) => return Err(CheckError::Io),
    };
    loop {
        if let Some(status) = child.try_wait().map_err(|_| CheckError::Io)?
            && drain.is_finished()
            && writer.as_ref().is_none_or(thread::JoinHandle::is_finished)
        {
            if let Some(write) = writer {
                write.join().ok().and_then(Result::ok).ok_or(CheckError::Io)?;
            }
            drain.join().ok().and_then(Result::ok).ok_or(CheckError::Io)?;
            return Ok(Output { status, stdout, stderr: Vec::new() });
        }
        wait_for_output(cancel)?;
    }
}

fn wait_for_output(cancel: &Receiver<()>) -> Result<(), CheckError> {
    if cancel.recv_timeout(Duration::from_millis(10)) != Err(RecvTimeoutError::Timeout) {
        return Err(CheckError::Cancelled);
    }
    Ok(())
}
