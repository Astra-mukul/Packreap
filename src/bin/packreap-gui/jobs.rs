use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use packreap::check::{self, CheckOptions, CheckReport};
use packreap::cleaner::{self, CleanOptions, CleanResult};
use packreap::compressor::formatter::{OutputFormat, PackResult};
use packreap::compressor::{self, PackOptions};
use packreap_graph_core::{
    format_impact, ContextResult, FileRecord, ImpactResult, IndexStats, SkeletonResult, Symbol,
    SymbolKind,
};
use packreap_graph_daemon::{DaemonClient, DaemonError, DaemonStatus, Request};
use packreap_graph_mcp::{format_index_stats, format_symbol_list, Backend, BridgeBackend};
use serde_json::Value;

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

// ---------------------------------------------------------------------------
// Clean worker
// ---------------------------------------------------------------------------

/// Snapshot of the Clean tab inputs that a background worker needs.
pub struct CleanRequest {
    pub root: PathBuf,
    pub options: CleanOptions,
}

pub struct CleanOutcome {
    pub root: PathBuf,
    pub dry_run: bool,
    pub permanent: bool,
    pub result: CleanResult,
    pub elapsed: Duration,
}

/// A Clean run executing on a worker thread. Polling never blocks the UI.
pub struct CleanJob {
    receiver: Receiver<Result<CleanOutcome, String>>,
}

impl CleanJob {
    pub fn spawn(ctx: &egui::Context, request: CleanRequest) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("packreap-clean".to_owned())
            .spawn(move || {
                let started = Instant::now();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let result = cleaner::execute_clean(&request.root, &request.options);
                    CleanOutcome {
                        root: request.root,
                        dry_run: request.options.dry_run,
                        permanent: request.options.permanent,
                        result,
                        elapsed: started.elapsed(),
                    }
                }))
                .map_err(|_| "the clean worker panicked unexpectedly".to_string());
                let _ = sender.send(outcome);
                ctx.request_repaint();
            })
            .map_err(|e| format!("could not start the clean worker: {e}"))?;
        Ok(Self { receiver })
    }

    pub fn poll(&self) -> Option<Result<CleanOutcome, String>> {
        poll_receiver(&self.receiver, "clean")
    }

    pub fn poll_interval() -> Duration {
        Duration::from_millis(40)
    }
}

// ---------------------------------------------------------------------------
// Check worker
// ---------------------------------------------------------------------------

/// Snapshot of the Check tab inputs that a background worker needs.
pub struct CheckRequest {
    pub root: PathBuf,
    pub options: CheckOptions,
}

pub struct CheckOutcome {
    pub root: PathBuf,
    pub report: CheckReport,
    pub elapsed: Duration,
}

/// A Check run executing on a worker thread. Polling never blocks the UI.
pub struct CheckJob {
    receiver: Receiver<Result<CheckOutcome, String>>,
}

impl CheckJob {
    pub fn spawn(ctx: &egui::Context, request: CheckRequest) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("packreap-check".to_owned())
            .spawn(move || {
                let started = Instant::now();
                let outcome = (|| -> Result<CheckOutcome, String> {
                    let report = check::run_check(&request.root, &request.options)
                        .map_err(|e| format!("{e:#}"))?;
                    Ok(CheckOutcome {
                        root: request.root,
                        report,
                        elapsed: started.elapsed(),
                    })
                })();
                let _ = sender.send(outcome);
                ctx.request_repaint();
            })
            .map_err(|e| format!("could not start the check worker: {e}"))?;
        Ok(Self { receiver })
    }

    pub fn poll(&self) -> Option<Result<CheckOutcome, String>> {
        poll_receiver(&self.receiver, "check")
    }

    pub fn poll_interval() -> Duration {
        Duration::from_millis(40)
    }
}

// ---------------------------------------------------------------------------
// Graph worker
// ---------------------------------------------------------------------------

/// One query or action available from the Graph tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphOperation {
    Status,
    IndexAll,
    Files,
    Search {
        query: String,
        kind: Option<SymbolKind>,
        limit: usize,
    },
    Context {
        symbol: String,
        file_hint: Option<String>,
        depth: usize,
    },
    Skeleton {
        path: String,
    },
    Impact {
        symbol: String,
        file_hint: Option<String>,
        depth: usize,
    },
    Shutdown,
}

impl GraphOperation {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Status => "Graph status",
            Self::IndexAll => "Index result",
            Self::Files => "Indexed files",
            Self::Search { .. } => "Symbol search",
            Self::Context { .. } => "Assembled context",
            Self::Skeleton { .. } => "File skeleton",
            Self::Impact { .. } => "Impact radius",
            Self::Shutdown => "Daemon shutdown",
        }
    }
}

pub struct GraphRequest {
    pub root: PathBuf,
    pub operation: GraphOperation,
}

pub struct GraphOutcome {
    pub root: PathBuf,
    pub operation: GraphOperation,
    pub text: String,
    pub json: Option<Value>,
    pub daemon_running: Option<bool>,
    pub elapsed: Duration,
}

/// A Graph action executing on a worker thread with a shared bridge backend.
pub struct GraphJob {
    receiver: Receiver<Result<GraphOutcome, String>>,
}

impl GraphJob {
    pub fn spawn(
        ctx: &egui::Context,
        backend: Arc<BridgeBackend>,
        request: GraphRequest,
    ) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("packreap-graph".to_owned())
            .spawn(move || {
                let started = Instant::now();
                let outcome = (|| -> Result<GraphOutcome, String> {
                    let runtime = packreap::graph::build_runtime().map_err(|e| format!("{e:#}"))?;
                    runtime.block_on(run_graph_request(backend, request, started))
                })();
                let _ = sender.send(outcome);
                ctx.request_repaint();
            })
            .map_err(|e| format!("could not start the graph worker: {e}"))?;
        Ok(Self { receiver })
    }

    pub fn poll(&self) -> Option<Result<GraphOutcome, String>> {
        poll_receiver(&self.receiver, "graph")
    }

    pub fn poll_interval() -> Duration {
        Duration::from_millis(40)
    }
}

async fn run_graph_request(
    backend: Arc<BridgeBackend>,
    request: GraphRequest,
    started: Instant,
) -> Result<GraphOutcome, String> {
    let root = request.root;
    let operation = request.operation;
    let client = DaemonClient::for_root(&root);
    let probe = DaemonClient::for_root(&root).with_timeout(Duration::from_millis(400));
    let daemon_running = match probe.call(&Request::Ping).await {
        Ok(_) => true,
        Err(DaemonError::Unavailable { .. }) => false,
        Err(_) => true,
    };

    if operation == GraphOperation::Shutdown {
        let text = match client
            .with_timeout(Duration::from_secs(5))
            .call(&Request::Shutdown)
            .await
        {
            Ok(_) => "Packreap Graph daemon shutdown requested.".to_string(),
            Err(DaemonError::Unavailable { .. }) => {
                format!(
                    "Packreap Graph daemon is not running for {}.",
                    root.display()
                )
            }
            Err(error) => return Err(error.to_string()),
        };
        return Ok(GraphOutcome {
            root,
            operation,
            text,
            json: None,
            daemon_running: Some(daemon_running),
            elapsed: started.elapsed(),
        });
    }

    let (protocol_request, json) = match &operation {
        GraphOperation::Status => (Request::Status, None),
        GraphOperation::IndexAll => (Request::IndexAll, None),
        GraphOperation::Files => (Request::ListFiles, None),
        GraphOperation::Search { query, kind, limit } => (
            Request::SearchSymbols {
                query: query.clone(),
                kind: *kind,
                limit: Some(*limit),
            },
            None,
        ),
        GraphOperation::Context {
            symbol,
            file_hint,
            depth,
        } => (
            Request::AssembleContext {
                symbol: symbol.clone(),
                file_hint: file_hint.clone(),
                depth: Some(*depth),
            },
            None,
        ),
        GraphOperation::Skeleton { path } => (Request::FileSkeleton { path: path.clone() }, None),
        GraphOperation::Impact {
            symbol,
            file_hint,
            depth,
        } => (
            Request::ImpactRadius {
                symbol: symbol.clone(),
                file_hint: file_hint.clone(),
                depth: Some(*depth),
            },
            None,
        ),
        GraphOperation::Shutdown => unreachable!("shutdown handled above"),
    };

    let value = backend
        .as_ref()
        .execute(protocol_request)
        .await
        .map_err(|error| error.message())?;

    let text = match &operation {
        GraphOperation::Status => {
            let status: DaemonStatus = serde_json::from_value(value.clone())
                .map_err(|e| format!("invalid status payload: {e}"))?;
            status.summary()
        }
        GraphOperation::IndexAll => {
            let stats: IndexStats = serde_json::from_value(value.clone())
                .map_err(|e| format!("invalid index payload: {e}"))?;
            format_index_stats(&stats)
        }
        GraphOperation::Files => {
            let files: Vec<FileRecord> = serde_json::from_value(value.clone())
                .map_err(|e| format!("invalid files payload: {e}"))?;
            if files.is_empty() {
                "No indexed files.".to_string()
            } else {
                files
                    .iter()
                    .map(|file| {
                        format!(
                            "{}  {}  {} lines  {} tokens",
                            file.path,
                            file.language.as_str(),
                            file.line_count,
                            file.token_count
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        GraphOperation::Search { query, .. } => {
            let symbols: Vec<Symbol> = serde_json::from_value(value.clone())
                .map_err(|e| format!("invalid symbols payload: {e}"))?;
            format_symbol_list(query, &symbols)
        }
        GraphOperation::Context { .. } => {
            let result: ContextResult = serde_json::from_value(value.clone())
                .map_err(|e| format!("invalid context payload: {e}"))?;
            result.content
        }
        GraphOperation::Skeleton { .. } => {
            let result: SkeletonResult = serde_json::from_value(value.clone())
                .map_err(|e| format!("invalid skeleton payload: {e}"))?;
            result.content
        }
        GraphOperation::Impact { .. } => {
            let result: ImpactResult = serde_json::from_value(value.clone())
                .map_err(|e| format!("invalid impact payload: {e}"))?;
            format_impact(&result)
        }
        GraphOperation::Shutdown => unreachable!("shutdown handled above"),
    };

    Ok(GraphOutcome {
        root,
        operation,
        text,
        json: json.or(Some(value)),
        daemon_running: Some(daemon_running),
        elapsed: started.elapsed(),
    })
}

fn poll_receiver<T>(
    receiver: &Receiver<Result<T, String>>,
    label: &str,
) -> Option<Result<T, String>> {
    match receiver.try_recv() {
        Ok(outcome) => Some(outcome),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => {
            Some(Err(format!("the {label} worker stopped unexpectedly")))
        }
    }
}
