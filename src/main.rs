use std::process::ExitCode;

use cli::Cli;
use itertools::Itertools;
use jdx_err::{PanicHook, Renderer};

use crate::cli::version::VERSION;

pub mod build_time;
mod cli;
mod config;
mod db;
mod env;
mod github;
mod http;
mod jvm;

fn main() -> ExitCode {
    PanicHook::new()
        .app("roast", VERSION.to_string())
        .issues_url("https://github.com/jdx/mise-java/issues")
        .install();

    env_logger::builder()
        .format_target(false)
        .format_timestamp_millis()
        .init();

    let args = std::env::args().collect_vec();
    Renderer::new()
        .footer(format!("Version: {}", *VERSION))
        .handle_exit(Cli::run(&args))
}
