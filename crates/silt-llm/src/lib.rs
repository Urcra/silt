//! Local models (ADR 0092): finding them on Hugging Face, whether one fits
//! this machine, fetching them on consent, fetching llama.cpp, which model
//! `llama-server` should hold, and running it.

mod budget;
mod download;
mod gguf;
mod hub;
mod installed;
mod names;
mod runtime;
mod schedule;
mod server;
mod settings;

use std::path::PathBuf;

pub use budget::{Budget, Device, Fit, context_to_fit, fit, need, parse_devices};
pub use download::{Check, Wanted, fetch, part_path};
pub use gguf::{GgufError, META_VERSION, Meta, parse as parse_gguf};
pub use hub::{
    Found, Hub, MOST_FOUND, Model, PinnedFile, Quantization, is_projector, label_of, parse_model, parse_search, select,
};
pub use installed::{DEFAULT_CONTEXT, Installed, Models, Plan, Progress, Source};
pub use names::{ModelId, Remote, Repo, SplitPart, checked_file, local_model, local_model_in_args, split_part};
pub use runtime::{
    Asset, Backend, Build, CudaVersion, Fetched, Gpu, Machine, RELEASES, Release, Runtimes, choose_build, find_gpu,
    parse_nvidia_smi, parse_release, parse_releases, parse_tag_file,
};
pub use schedule::{Schedule, Step, Ticket};
pub use server::{
    Launch, MOST_TRIED_CONTEXT, Server, ServerVersion, find_server, fit_params, free_port, gpu_context_candidates, list_devices,
    most_context_on_gpu, parse_version, server_version,
};
pub use settings::{
    DEFAULT_DRAFT, Draft, Fitted, KvCache, MOST_DRAFT, PRESENCE_PENALTIES, Placement, Sampling, draft_args, find_fit_params,
    parse_fitted,
};

#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    #[error("{0:?} isn't a model name: use lowercase letters, digits, `.`, `-` and `_`")]
    BadId(String),
    #[error("{0:?} isn't a Hugging Face repository and GGUF file, such as `owner/repo:model.gguf`")]
    BadSource(String),
    #[error(transparent)]
    Gguf(#[from] GgufError),
    #[error("{} isn't a GGUF model", .0.display())]
    NotAModel(PathBuf),
    #[error("Hugging Face has no {0}")]
    NotOnHub(String),
    #[error("Hugging Face keeps no SHA-256 for {0}, so it can't be checked")]
    NotPinned(String),
    #[error("{0}")]
    Fetch(String),
    #[error("{0} didn't match its pinned size and SHA-256, so it was thrown away")]
    Corrupt(String),
    #[error("there's no local model {0} here")]
    NotHere(ModelId),
    #[error("a model named {0} is already here, from somewhere else")]
    Taken(ModelId),
    #[error("{0}")]
    Start(String),
    #[error(transparent)]
    Disk(std::io::Error),
}
