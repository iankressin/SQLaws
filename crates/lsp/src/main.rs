use std::io::{self, Write};
use std::process::ExitCode;

use lsp_server::Connection;

mod check;
mod diagnostics;
mod help;
mod position;
mod report;
mod results;
mod schema;
mod server;
mod session;
mod tokens;
mod worker;

#[cfg(test)]
mod tests;

#[expect(clippy::disallowed_methods, reason = "LSP entrypoint binds stderr writer")]
fn main() -> ExitCode {
    run(&mut io::stderr().lock())
}

fn run(err: &mut dyn Write) -> ExitCode {
    let (connection, threads) = Connection::stdio();
    let result = server::serve(&connection);
    drop(connection);
    if let Err(error) = result {
        let _ = writeln!(err, "sqlws-lsp: {error}");
        return ExitCode::FAILURE;
    }
    if threads.join().is_err() {
        let _ = writeln!(err, "sqlws-lsp: stdio transport failed");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
