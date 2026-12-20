//! Running llama.cpp's `llama-server` (ADR 0092): found rather than linked,
//! on loopback with a key drawn at each start, and stopped with everything
//! it started.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};

use crate::{Device, Fitted, Installed, KvCache, LlmError, Sampling, parse_devices, parse_fitted};

/// Lines of the server's output kept, to say why it failed.
const KEPT_LINES: usize = 20;
const HEALTH_EVERY: Duration = Duration::from_millis(250);

/// `$SILT_LLAMA_SERVER` if set, else the `PATH`'s.
pub fn find_server(chosen: Option<OsString>, path: Option<&OsStr>, is_file: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if let Some(chosen) = chosen.filter(|chosen| !chosen.is_empty()) {
        let chosen = PathBuf::from(chosen);
        return is_file(&chosen).then_some(chosen);
    }
    let name = format!("llama-server{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path?).map(|dir| dir.join(&name)).find(|candidate| is_file(candidate))
}

/// Windows' `STATUS_DLL_NOT_FOUND` (0xC0000135), what a program exits with
/// when a library it needs isn't installed.
const LIBRARY_NOT_FOUND: i32 = -1_073_741_515;

/// Why a llama.cpp program on `os` exited with `code`, when it's a library
/// missing on Windows: llama.cpp's Windows builds need Microsoft's Visual
/// C++ runtime, which most machines have but a fresh one may not.
fn missing_runtime_on(os: &str, arch: &str, code: Option<i32>) -> Option<String> {
    (os == "windows" && code == Some(LIBRARY_NOT_FOUND)).then(|| {
        let arch = if arch == "aarch64" { "arm64" } else { "x64" };
        format!(
            "llama.cpp needs Microsoft's Visual C++ Redistributable, which isn't installed here: install it from \
             https://aka.ms/vs/17/release/vc_redist.{arch}.exe or with `winget install Microsoft.VCRedist.2015+.{arch}`, then try again"
        )
    })
}

/// [`missing_runtime_on`] this machine.
pub(crate) fn missing_runtime(status: std::process::ExitStatus) -> Option<String> {
    missing_runtime_on(std::env::consts::OS, std::env::consts::ARCH, status.code())
}

/// The least context `--fit` may shrink a model's to: less is too little
/// for an agent's system prompt and tools.
const LEAST_FITTED_CONTEXT: u32 = 8192;

/// What a start passes `llama-server`.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub weights: PathBuf,
    /// A vision model's projector, so it sees images.
    pub projector: Option<PathBuf>,
    /// The context the person chose; else llama.cpp's `--fit` sizes it to
    /// the memory free when it loads (ADR 0166).
    pub context: Option<u32>,
    pub kv_cache: KvCache,
    pub sampling: Sampling,
    /// Tokens the model's MTP layer drafts ahead, if it does.
    pub draft: Option<u32>,
    pub flags: Vec<String>,
    pub port: u16,
    pub key: String,
    /// Where the key is written for the server to read, which other users
    /// can't, rather than on its command line, which they can.
    pub key_file: PathBuf,
}

impl Launch {
    /// `model`'s start, from `weights` and its vision `projector`, on `port` with `key`.
    pub fn of(
        weights: PathBuf,
        projector: Option<PathBuf>,
        model: &Installed,
        port: u16,
        key: String,
        key_file: PathBuf,
    ) -> Self {
        Self {
            weights,
            projector,
            context: model.chosen_context,
            kv_cache: model.kv_cache,
            sampling: model.sampling,
            draft: model.draft_tokens(),
            flags: model.flags.clone(),
            port,
            key,
            key_file,
        }
    }

    /// What decides how the model fits: `llama-fit-params` takes these too.
    /// No `-ngl`, which would turn `--fit` off, and no drafting, which
    /// `llama-fit-params` refuses.
    pub fn fitting_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["-m".into(), self.weights.clone().into()];
        if let Some(projector) = &self.projector {
            args.extend(["--mmproj".into(), projector.clone().into()]);
        }
        if let Some(context) = self.context {
            args.extend(["-c".into(), context.to_string().into()]);
        }
        args.extend(["--fit-ctx".into(), LEAST_FITTED_CONTEXT.to_string().into()]);
        args.extend(self.kv_cache.args().into_iter().map(OsString::from));
        args
    }

    pub fn args(&self) -> Vec<OsString> {
        let mut args = self.fitting_args();
        args.extend(["--jinja", "--host", "127.0.0.1"].map(OsString::from));
        args.extend(["--port".into(), self.port.to_string().into()]);
        args.extend(["--api-key-file".into(), self.key_file.clone().into()]);
        args.extend(self.sampling.args().into_iter().map(OsString::from));
        if let Some(tokens) = self.draft {
            args.extend(crate::draft_args(tokens).into_iter().map(OsString::from));
        }
        args.extend(self.flags.iter().map(OsString::from));
        args
    }
}

/// How `program`, llama.cpp's `llama-fit-params`, would place the model
/// `launch` starts: `None` when it says the model doesn't fit at all.
pub async fn fit_params(program: &Path, launch: &Launch) -> Result<Option<Fitted>, LlmError> {
    let mut command = Command::new(program);
    command.args(launch.fitting_args()).stdin(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(120), command.output())
        .await
        .map_err(|_| LlmError::Start("llama-fit-params didn't answer".to_owned()))?
        .map_err(|error| LlmError::Start(format!("could not run {}: {error}", program.display())))?;
    if let Some(missing) = missing_runtime(output.status) {
        return Err(LlmError::Start(missing));
    }
    let printed = String::from_utf8_lossy(&output.stdout);
    let logged = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        return parse_fitted(&printed)
            .map(Some)
            .ok_or_else(|| LlmError::Start(format!("llama-fit-params printed what Silt can't read: {printed}")));
    }
    if logged.contains("failed to fit") {
        return Ok(None);
    }
    let last = logged.lines().last().unwrap_or_default();
    Err(LlmError::Start(format!("llama-fit-params failed ({}): {last}", output.status)))
}

/// The most context tried for how much fits wholly on the GPU.
pub const MOST_TRIED_CONTEXT: u32 = 1 << 20;
/// The most tried for a model whose header doesn't say what it was
/// trained for.
const MOST_TRIED_UNKNOWN: u32 = 1 << 17;

/// The contexts to try for how much fits wholly on the GPU, smallest first:
/// powers of two from the least `--fit` may give up to what the model was
/// trained for, and that itself when it's between two or below them all.
pub fn gpu_context_candidates(trained: Option<u64>) -> Vec<u32> {
    let most = trained.map_or(MOST_TRIED_UNKNOWN, |trained| u32::try_from(trained).unwrap_or(u32::MAX).min(MOST_TRIED_CONTEXT));
    let mut candidates: Vec<u32> = std::iter::successors(Some(LEAST_FITTED_CONTEXT), |context| context.checked_mul(2))
        .take_while(|context| *context <= most)
        .collect();
    if most > 0 && candidates.last() != Some(&most) {
        candidates.push(most);
    }
    candidates
}

/// The most of `candidates`, smallest first, the model `launch` starts
/// with keeps wholly on the GPU, weights and KV cache alike, as `program`,
/// llama.cpp's `llama-fit-params`, places it: a binary search, as more
/// context never takes less memory. `None` when not even the least does.
/// It goes by the memory free now, so a model loaded meanwhile skews it.
pub async fn most_context_on_gpu(
    program: &Path,
    launch: &Launch,
    layers: Option<u64>,
    candidates: &[u32],
) -> Result<Option<u32>, LlmError> {
    let (mut fits, mut doesnt) = (None, candidates.len());
    let mut low = 0;
    while low < doesnt {
        let middle = low + (doesnt - low) / 2;
        let context = candidates[middle];
        let trying = Launch { context: Some(context), ..launch.clone() };
        let wholly = fit_params(program, &trying)
            .await?
            .is_some_and(|fitted| fitted.context >= context && fitted.placement(layers) == crate::Placement::Gpu);
        if wholly {
            fits = Some(context);
            low = middle + 1;
        } else {
            doesnt = middle;
        }
    }
    Ok(fits)
}

/// What `llama-server --version` says of its build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerVersion {
    /// Such as `1.2.0-dev`, which builds since v1.2.0 say.
    pub version: Option<String>,
    /// Its build number, as its `bNNNNN` release is tagged.
    pub build: Option<u32>,
    pub commit: Option<String>,
}

/// Reads `llama-server --version`'s `version: 1.2.0-dev (build 13368,
/// commit 7b923e60a)`, or older builds' `version: 6000 (e2c1beb4)`.
pub fn parse_version(output: &str) -> Option<ServerVersion> {
    let line = output.lines().find_map(|line| line.trim().strip_prefix("version:"))?.trim();
    let (head, details) = match line.split_once('(') {
        Some((head, rest)) => (head.trim(), rest.trim_end_matches(')').trim()),
        None => (line, ""),
    };
    let mut found = ServerVersion::default();
    match head.parse::<u32>() {
        Ok(build) => {
            found.build = Some(build);
            found.commit = Some(details.to_owned()).filter(|commit| !commit.is_empty());
        }
        Err(_) => {
            found.version = Some(head.to_owned()).filter(|version| !version.is_empty());
            for part in details.split(',').map(str::trim) {
                if let Some(build) = part.strip_prefix("build ") {
                    found.build = build.trim().parse().ok();
                } else if let Some(commit) = part.strip_prefix("commit ") {
                    found.commit = Some(commit.trim().to_owned());
                }
            }
        }
    }
    Some(found)
}

/// What `program` says of its build.
pub async fn server_version(program: &Path) -> Result<ServerVersion, LlmError> {
    let mut command = Command::new(program);
    command.arg("--version").stdin(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .map_err(|_| LlmError::Start("llama-server --version didn't answer".to_owned()))?
        .map_err(|error| LlmError::Start(format!("could not run {}: {error}", program.display())))?;
    if let Some(missing) = missing_runtime(output.status) {
        return Err(LlmError::Start(missing));
    }
    let text = format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    parse_version(&text).ok_or_else(|| LlmError::Start(format!("{} didn't say its version", program.display())))
}

/// A free port on loopback, for the server to take.
pub fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// Whether the endpoint is both the loaded server and this launch's server.
async fn server_is_ready(client: &reqwest::Client, url: &str, key: &str) -> bool {
    let health = client.get(format!("{url}/health")).timeout(Duration::from_secs(2)).send().await;
    if !health.is_ok_and(|response| response.status().is_success()) {
        return false;
    }
    client
        .get(format!("{url}/v1/models"))
        .bearer_auth(key)
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .is_ok_and(|response| response.status().is_success())
}

/// The devices `program` can use.
pub async fn list_devices(program: &Path) -> Result<Vec<Device>, LlmError> {
    let mut command = Command::new(program);
    command.arg("--list-devices").stdin(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .map_err(|_| LlmError::Start("llama-server --list-devices didn't answer".to_owned()))?
        .map_err(|error| LlmError::Start(format!("could not run {}: {error}", program.display())))?;
    if let Some(missing) = missing_runtime(output.status) {
        return Err(LlmError::Start(missing));
    }
    let text = format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    Ok(parse_devices(&text))
}

/// A running `llama-server`.
#[derive(Debug)]
pub struct Server {
    child: Child,
    pub port: u16,
    pub key: String,
    log: Arc<Mutex<VecDeque<String>>>,
}

impl Server {
    /// Starts `program` and waits until the model is loaded and this launch's
    /// key authenticates against its API.
    pub async fn start(program: &Path, launch: &Launch, within: Duration) -> Result<Self, LlmError> {
        silt_os::write_private(&launch.key_file, launch.key.as_bytes())
            .map_err(|error| LlmError::Start(format!("could not keep the server's key: {error}")))?;
        let mut command = Command::new(program);
        command.args(launch.args()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        silt_os::own_group(&mut command);
        let mut child =
            command.spawn().map_err(|error| LlmError::Start(format!("could not run {}: {error}", program.display())))?;
        let log = Arc::new(Mutex::new(VecDeque::new()));
        keep_lines(child.stdout.take(), log.clone());
        keep_lines(child.stderr.take(), log.clone());
        let mut server = Self { child, port: launch.port, key: launch.key.clone(), log };
        let client = reqwest::Client::builder().no_proxy().build().map_err(|error| LlmError::Start(error.to_string()))?;
        let started = Instant::now();
        loop {
            if let Ok(Some(status)) = server.child.try_wait() {
                if let Some(missing) = missing_runtime(status) {
                    return Err(LlmError::Start(missing));
                }
                return Err(LlmError::Start(format!("llama-server exited ({status}): {}", server.last_lines())));
            }
            if server_is_ready(&client, &server.url(), &server.key).await {
                return Ok(server);
            }
            if started.elapsed() > within {
                server.stop().await;
                return Err(LlmError::Start("llama-server didn't load the model in time".to_owned()));
            }
            tokio::time::sleep(HEALTH_EVERY).await;
        }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The context the server loaded the model with, as `/props` says.
    pub async fn context(&self) -> Option<u32> {
        let client = reqwest::Client::builder().no_proxy().build().ok()?;
        let props: serde_json::Value = client
            .get(format!("{}/props", self.url()))
            .bearer_auth(&self.key)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        props["default_generation_settings"]["n_ctx"].as_u64().and_then(|context| u32::try_from(context).ok())
    }

    /// How it stopped, once it has by itself.
    pub fn exited(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(None) => None,
            Ok(Some(status)) => Some(status.to_string()),
            Err(error) => Some(format!("it can't be waited for: {error}")),
        }
    }

    pub fn last_lines(&self) -> String {
        let lines = self.log.lock().expect("lock");
        lines.iter().cloned().collect::<Vec<_>>().join("\n")
    }

    pub async fn stop(mut self) {
        if let Some(pid) = self.child.id() {
            silt_os::kill_tree(pid);
        }
        let _ = self.child.kill().await;
    }
}

fn keep_lines(stream: Option<impl AsyncRead + Unpin + Send + 'static>, log: Arc<Mutex<VecDeque<String>>>) {
    let Some(stream) = stream else {
        return;
    };
    tokio::spawn(async move {
        let mut lines = BufReader::new(stream).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut log = log.lock().expect("lock");
            if log.len() == KEPT_LINES {
                log.pop_front();
            }
            log.push_back(line);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::routing::get;
    use tokio::task::JoinHandle;

    #[derive(Clone)]
    struct ReadinessState {
        health: StatusCode,
        models: StatusCode,
        key: String,
    }

    async fn readiness_health(State(state): State<ReadinessState>) -> StatusCode {
        state.health
    }

    async fn readiness_models(State(state): State<ReadinessState>, headers: HeaderMap) -> StatusCode {
        let bearer = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
        if bearer == Some(&format!("Bearer {}", state.key)) { state.models } else { StatusCode::UNAUTHORIZED }
    }

    async fn readiness_server(health: StatusCode, models: StatusCode, key: &str) -> (String, JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("bind readiness server");
        let address = listener.local_addr().expect("readiness address");
        let app = Router::new()
            .route("/health", get(readiness_health))
            .route("/v1/models", get(readiness_models))
            .with_state(ReadinessState { health, models, key: key.to_owned() });
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve readiness server");
        });
        (format!("http://{address}"), task)
    }

    #[test]
    fn a_library_missing_on_windows_names_the_visual_cpp_runtime() {
        let missing = missing_runtime_on("windows", "x86_64", Some(LIBRARY_NOT_FOUND)).expect("explained");
        assert!(missing.contains("vc_redist.x64.exe") && missing.contains("Microsoft.VCRedist.2015+.x64"), "{missing}");
        let on_arm = missing_runtime_on("windows", "aarch64", Some(LIBRARY_NOT_FOUND)).expect("explained");
        assert!(on_arm.contains("vc_redist.arm64.exe"), "{on_arm}");
        assert_eq!(missing_runtime_on("windows", "x86_64", Some(1)), None);
        assert_eq!(missing_runtime_on("linux", "x86_64", Some(LIBRARY_NOT_FOUND)), None);
    }

    #[test]
    fn the_chosen_server_wins_then_the_paths() {
        let path = std::env::join_paths(["/a", "/b"]).expect("joined");
        let name = format!("llama-server{}", std::env::consts::EXE_SUFFIX);
        let on_b = |candidate: &Path| candidate == Path::new("/b").join(&name);
        assert_eq!(find_server(None, Some(&path), on_b), Some(Path::new("/b").join(&name)));
        assert_eq!(find_server(Some("/c/llama".into()), Some(&path), on_b), None, "a chosen one that's missing isn't replaced");
        assert_eq!(find_server(Some("".into()), Some(&path), on_b), Some(Path::new("/b").join(&name)));
        assert_eq!(find_server(None, None, on_b), None);
    }

    #[test]
    fn the_contexts_tried_are_powers_of_two_up_to_the_trained_one() {
        assert_eq!(gpu_context_candidates(Some(65_536)), [8192, 16_384, 32_768, 65_536]);
        assert_eq!(gpu_context_candidates(Some(40_960)), [8192, 16_384, 32_768, 40_960], "and the trained one");
        assert_eq!(gpu_context_candidates(Some(4096)), [4096], "a model trained for little, for what it has");
        assert_eq!(gpu_context_candidates(Some(1 << 24)).last(), Some(&MOST_TRIED_CONTEXT));
        assert_eq!(gpu_context_candidates(None).last(), Some(&131_072));
    }

    #[test]
    fn the_version_is_read_from_new_builds_and_old() {
        let new = parse_version("version: 1.2.0-dev (build 13368, commit 7b923e60a)\nbuilt with GNU 13.3.0 for Linux x86_64\n");
        assert_eq!(
            new,
            Some(ServerVersion { version: Some("1.2.0-dev".into()), build: Some(13_368), commit: Some("7b923e60a".into()) })
        );
        let old = parse_version("ggml_cuda_init: found 1 CUDA devices\nversion: 6000 (e2c1beb4)\nbuilt with cc\n");
        assert_eq!(old, Some(ServerVersion { version: None, build: Some(6000), commit: Some("e2c1beb4".into()) }));
        assert_eq!(parse_version("usage: llama-server"), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_most_context_wholly_on_the_gpu_is_searched_for() {
        let dir = tempfile::tempdir().expect("temp");
        let program = dir.path().join("llama-fit-params");
        let asked = dir.path().join("asked");
        // Wholly on the GPU up to 65536, as llama-fit-params says; past it, experts go to the CPU.
        let script = format!(
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = -c ] && c=$2; shift; done\necho $c >> {}\n\
             if [ $c -le 65536 ]; then echo \"-c $c -ngl -1\"; else echo \"-c $c -ngl 42 -ot \\\"blk\\.40\\.ffn=CPU\\\"\"; fi\n",
            asked.display()
        );
        std::fs::write(&program, script).expect("write");
        silt_os::make_executable(&program).expect("executable");
        let launch = Launch {
            weights: "/m/model.gguf".into(),
            projector: None,
            context: None,
            kv_cache: KvCache::Q8_0,
            sampling: Sampling::default(),
            draft: Some(2),
            flags: Vec::new(),
            port: 0,
            key: String::new(),
            key_file: PathBuf::new(),
        };
        let candidates = gpu_context_candidates(Some(1 << 20));
        let most = most_context_on_gpu(&program, &launch, Some(41), &candidates).await.expect("searched");
        assert_eq!(most, Some(65_536));
        let tries = std::fs::read_to_string(&asked).expect("asked").lines().count();
        assert!(tries <= 4, "a binary search over {} contexts asked {tries} times", candidates.len());
        assert_eq!(most_context_on_gpu(&program, &launch, Some(41), &[131_072, 262_144]).await.expect("searched"), None);
    }

    #[test]
    fn a_launch_binds_loopback_with_its_key() {
        let mut launch = Launch {
            weights: "/m/model.gguf".into(),
            projector: None,
            context: None,
            kv_cache: KvCache::Q8_0,
            sampling: Sampling { temperature: Some(0.6), top_k: Some(20), ..Sampling::default() },
            draft: None,
            flags: vec!["--no-mmap".into()],
            port: 18431,
            key: "k".into(),
            key_file: "/run/key".into(),
        };
        let args = |launch: &Launch| launch.args().into_iter().map(|arg| arg.to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(
            args(&launch).join(" "),
            "-m /m/model.gguf --fit-ctx 8192 --cache-type-k q8_0 --cache-type-v q8_0 --jinja --host 127.0.0.1 --port 18431 \
             --api-key-file /run/key --temp 0.6 --top-k 20 --no-mmap",
            "--fit places it and sizes its context"
        );
        launch.context = Some(16_384);
        launch.kv_cache = KvCache::F16;
        assert!(
            args(&launch).join(" ").starts_with("-m /m/model.gguf -c 16384 --fit-ctx 8192 --jinja"),
            "a chosen context is kept"
        );
        let seeing = Launch { projector: Some("/m/mmproj-F16.gguf".into()), ..launch.clone() };
        let args: Vec<String> = seeing.args().into_iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert_eq!(args[..4], ["-m", "/m/model.gguf", "--mmproj", "/m/mmproj-F16.gguf"]);
        let drafting = Launch { draft: Some(2), ..launch };
        let joined =
            |args: Vec<OsString>| args.into_iter().map(|arg| arg.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ");
        assert!(joined(drafting.args()).ends_with("--top-k 20 --spec-type draft-mtp --spec-draft-n-max 2 --no-mmap"));
        assert!(!joined(drafting.fitting_args()).contains("--spec"), "llama-fit-params refuses drafting's flags");
    }

    #[tokio::test]
    async fn readiness_rejects_a_competing_public_health_server() {
        let client = reqwest::Client::builder().no_proxy().build().expect("client");
        let (url, task) = readiness_server(StatusCode::OK, StatusCode::NOT_FOUND, "launch-key").await;

        assert!(!server_is_ready(&client, &url, "launch-key").await);

        task.abort();
    }

    #[tokio::test]
    async fn readiness_requires_the_launch_key_on_the_model_endpoint() {
        let client = reqwest::Client::builder().no_proxy().build().expect("client");
        let (url, task) = readiness_server(StatusCode::OK, StatusCode::OK, "launch-key").await;

        assert!(!server_is_ready(&client, &url, "another-key").await);
        assert!(server_is_ready(&client, &url, "launch-key").await);

        task.abort();
    }

    #[tokio::test]
    async fn readiness_still_waits_for_model_health() {
        let client = reqwest::Client::builder().no_proxy().build().expect("client");
        let (url, task) = readiness_server(StatusCode::SERVICE_UNAVAILABLE, StatusCode::OK, "launch-key").await;

        assert!(!server_is_ready(&client, &url, "launch-key").await);

        task.abort();
    }
}
