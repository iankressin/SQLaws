#![cfg(test)]

use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use lsp_server::{Message, Notification, Request};
use serde_json::json;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn broken_stdout_exits_with_stdin_open() {
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_sqlws-lsp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    drop(server.0.stdout.take());
    let mut stdin = server.0.stdin.take().unwrap();
    let initialize = Request::new(1.into(), "initialize".into(), json!({"capabilities": {}}));
    Message::Request(initialize).write(&mut stdin).unwrap();
    Message::Notification(Notification::new("initialized".into(), json!({})))
        .write(&mut stdin)
        .unwrap();
    Message::Request(Request::new(2.into(), "shutdown".into(), ())).write(&mut stdin).unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = server.0.try_wait().unwrap() {
            assert_eq!(status.code(), Some(1));
            return;
        }
        assert!(Instant::now() < deadline, "server hung after stdout closed with stdin open");
        thread::sleep(Duration::from_millis(10));
    }
}
