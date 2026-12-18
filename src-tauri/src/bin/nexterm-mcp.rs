//! Local stdio MCP adapter. NexTerm, not this process, authorizes SSH operations.

use std::process::ExitCode;

#[cfg(unix)]
#[path = "../remote/endpoint.rs"]
#[allow(dead_code)] // The listener and bridge also use the shared endpoint helpers.
mod endpoint;
#[cfg(unix)]
#[path = "../mcp/mod.rs"]
mod mcp;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("nexterm-mcp: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(unix)]
fn run() -> Result<(), &'static str> {
    use std::ffi::OsStr;

    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == OsStr::new("--help")) && args.len() == 1 {
        println!("{}", mcp::USAGE);
        return Ok(());
    }
    let config = mcp::Config::parse(args)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Could not start the MCP runtime")?;
    let result = runtime.block_on(mcp::serve(config));
    // Tokio's OS pipe reads cannot be cancelled; don't wait for stdin when stdout fails.
    runtime.shutdown_background();
    result.map_err(|_| "MCP stdio transport failed")
}

#[cfg(not(unix))]
fn run() -> Result<(), &'static str> {
    Err("NexTerm agent access requires a Unix socket")
}
