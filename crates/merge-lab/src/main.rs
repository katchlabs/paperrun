//! CLI and HTTP host for Merge Lab. Files are written only by the local CLI.
mod author;
mod engine;
mod example;
mod http_api;
mod protocol;
mod trace;
mod worker;

use clap::{Parser, Subcommand, ValueEnum};
use protocol::{Action, DOCX_LIMIT, Format, JSON_LIMIT, Request};
use std::{
    error::Error,
    fs,
    io::{Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};
use worker::Pool;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

#[derive(Parser)]
#[command(
    name = "merge-lab",
    version,
    about = "Merge JSON into Word templates and render PDFs locally."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the stateless HTTP API. Defaults to loopback.
    Serve {
        #[arg(long, env = "MERGE_BIND", default_value = "127.0.0.1:7878")]
        bind: SocketAddr,
        /// Maximum simultaneous jobs. Busy workers return HTTP 503.
        #[arg(
            long,
            env = "MERGE_WORKERS",
            default_value_t = 2,
            value_parser = clap::value_parser!(u16).range(1..=32)
        )]
        workers: u16,
        /// Maximum number of seconds a worker may spend on one job.
        #[arg(
            long,
            env = "MERGE_TIMEOUT",
            default_value_t = 20,
            value_parser = clap::value_parser!(u64).range(1..=300)
        )]
        timeout: u64,
        /// Serve the local playground assets. Normally set by cargo play.
        #[arg(long, env = "MERGE_WEB_ROOT")]
        web_root: Option<PathBuf>,
        /// For the loopback-published Docker demo. Still checks local Host and Origin.
        #[arg(long)]
        allow_unauthenticated: bool,
    },
    /// Write a DOCX example and its data to a new directory.
    Example {
        #[arg(default_value = "sample")]
        directory: PathBuf,
    },
    /// Print the template digest, data example and selectable paragraphs.
    Inspect { template: PathBuf },
    /// Bind named fields to selected ranges in a Word file.
    Prepare {
        template: PathBuf,
        mapping: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Render a DOCX template with a JSON object.
    Render {
        template: PathBuf,
        data: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, value_enum, default_value_t = Output::Bundle)]
        format: Output,
    },
    #[command(hide = true)]
    Worker,
}

#[derive(Clone, Copy, ValueEnum)]
enum Output {
    Bundle,
    Pdf,
    Docx,
    Manifest,
}
impl From<Output> for Format {
    fn from(v: Output) -> Self {
        match v {
            Output::Bundle => Self::Bundle,
            Output::Pdf => Self::Pdf,
            Output::Docx => Self::Docx,
            Output::Manifest => Self::Manifest,
        }
    }
}

fn read(path: &Path, max: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    fs::File::open(path)?
        .take((max + 1) as u64)
        .read_to_end(&mut buf)?;
    if buf.len() > max {
        return Err("Input is too large.".into());
    }
    Ok(buf)
}

fn write(path: &Path, bytes: &[u8]) -> Result {
    let mut file = fs::File::create_new(path)?;
    if let Err(e) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(e.into());
    }
    Ok(())
}

fn main() -> Result {
    let cli = Cli::parse();
    if matches!(cli.command, Command::Worker) {
        return Ok(worker::run()?);
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(run(cli.command))
}

async fn run(command: Command) -> Result {
    let pool = Pool::new(1, Duration::from_secs(30));
    match command {
        Command::Serve {
            bind,
            workers,
            timeout,
            web_root,
            allow_unauthenticated,
        } => {
            let token = std::env::var("MERGE_TOKEN").ok();
            if token
                .as_ref()
                .is_some_and(|s| s.len() < 32 || s.bytes().any(|b| !b.is_ascii_graphic()))
            {
                return Err("MERGE_TOKEN must have at least 32 visible ASCII characters.".into());
            }
            if !bind.ip().is_loopback() && token.is_none() && !allow_unauthenticated {
                return Err("Set MERGE_TOKEN before binding to a network interface.".into());
            }
            if token.is_some() && web_root.is_some() {
                return Err(
                    "Start the API without the local playground when using MERGE_TOKEN.".into(),
                );
            }
            let pool = Pool::new(workers.into(), Duration::from_secs(timeout));
            http_api::serve(bind, pool, token, web_root).await?;
        }
        Command::Example { directory } => {
            fs::create_dir(&directory)?;
            for (name, contents) in [
                ("template.docx", example::document(true)?),
                ("data.json", example::DATA.as_bytes().to_vec()),
                ("untagged.docx", example::document(false)?),
                ("terms.json", example::TERMS.as_bytes().to_vec()),
            ] {
                write(&directory.join(name), &contents)?;
            }
            println!("Wrote examples to {}", directory.display());
        }
        Command::Render {
            template,
            data,
            format,
            output,
        } => {
            let bytes = read(&template, DOCX_LIMIT)?;
            let input = protocol::json(&read(&data, JSON_LIMIT)?)?;
            let result = pool
                .process(
                    &bytes,
                    Request {
                        action: Action::Render(format.into()),
                        data: input,
                        mapping: None,
                    },
                )
                .await?;
            write(&output, &result)?;
        }
        Command::Prepare {
            template,
            mapping,
            output,
        } => {
            let bytes = read(&template, DOCX_LIMIT)?;
            let mapping = protocol::json(&read(&mapping, JSON_LIMIT)?)?;
            let result = pool
                .process(
                    &bytes,
                    Request {
                        action: Action::Prepare,
                        data: serde_json::Value::Null,
                        mapping: Some(mapping),
                    },
                )
                .await?;
            write(&output, &result)?;
        }
        Command::Inspect { template } => {
            let bytes = read(&template, DOCX_LIMIT)?;
            let output = pool
                .process(
                    &bytes,
                    Request {
                        action: Action::Inspect,
                        data: serde_json::Value::Null,
                        mapping: None,
                    },
                )
                .await?;
            let value: serde_json::Value = serde_json::from_slice(&output)?;
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        Command::Worker => return Err("worker entry must precede runtime initialization".into()),
    }
    Ok(())
}
