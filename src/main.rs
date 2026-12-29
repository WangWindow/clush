use std::process::ExitCode;

use clap::Parser;

use clush::cli::Cli;

fn main() -> ExitCode {
    // Behave like a normal Unix filter when stdout is a closed pipe (`| head`).
    // SAFETY: restoring the default SIGPIPE disposition is a standard startup step.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let cli = Cli::parse();
    match clush::cli::run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
