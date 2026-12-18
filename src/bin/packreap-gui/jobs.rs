use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui;
use packreap::compressor::formatter::{OutputFormat, PackResult};
use packreap::compressor::{self, PackOptions};

/// Snapshot of the Pack tab inputs that a background worker needs.
pub struct PackRequest {
    pub root: PathBuf,
    pub budget: usize,
    pub format: OutputFormat,
    pub skeleton: bool,
    pub redact: bool,
    pub max_file_bytes: u64,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

pub struct PackOutcome {
    pub root: PathBuf,
    pub budget: usize,
    pub redact: bool,
    pub result: PackResult,
    pub rendered: String,
    pub rendered_format: OutputFormat,
    pub elapsed: Duration,
}

/// A Pack run executing on a worker thread. Polling never blocks the UI.
pub struct PackJob {
    receiver: Receiver<Result<PackOutcome, String>>,
}

impl PackJob {
    pub fn spawn(ctx: &egui::Context, request: PackRequest) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("packreap-pack".to_owned())
            .spawn(move || {
                let started = Instant::now();
                let outcome = (|| -> Result<PackOutcome, String> {
                    let opts = PackOptions {
                        budget: request.budget,
                        force_skeleton: request.skeleton,
                        no_redact: !request.redact,
                        max_file_bytes: request.max_file_bytes,
                        include: request.include,
                        exclude: request.exclude,
                        skip_paths: Vec::new(),
                    };
                    let result = compressor::pack_with_options(&request.root, &opts)
                        .map_err(|e| format!("{e:#}"))?;
                    let rendered = compressor::render(&result, request.format);
                    Ok(PackOutcome {
                        root: request.root,
                        budget: request.budget,
                        redact: request.redact,
                        result,
                        rendered,
                        rendered_format: request.format,
                        elapsed: started.elapsed(),
                    })
                })();
                let _ = sender.send(outcome);
                ctx.request_repaint();
            })
            .map_err(|e| format!("could not start the pack worker: {e}"))?;
        Ok(Self { receiver })
    }

    /// Returns the finished outcome once the worker has sent it.
    pub fn poll(&self) -> Option<Result<PackOutcome, String>> {
        match self.receiver.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err("the pack worker stopped unexpectedly".to_string()))
            }
        }
    }

    pub fn poll_interval() -> Duration {
        Duration::from_millis(40)
    }
}
