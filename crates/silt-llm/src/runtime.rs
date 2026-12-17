//! llama.cpp's own build of `llama-server`, for a machine without one
//! (ADR 0092): its latest build from GitHub, fetched only when the person
//! asks, checked against the SHA-256 GitHub publishes for it, and unpacked
//! whole, as it ships its libraries beside the program. On Linux with an
//! NVIDIA GPU that's the CUDA build, with CUDA's own libraries put beside it.

use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::download::{self, Wanted};
use crate::{Device, LlmError};

/// Where llama.cpp publishes its latest release.
pub const RELEASES: &str = "https://api.github.com/repos/ggml-org/llama.cpp/releases/latest";
const PROGRAM: &str = "llama-server";
/// How deep in an archive the program may be.
const MOST_DEPTH: usize = 4;
/// Since v1.2.0, llama.cpp's latest release is a version with no builds of
/// its own, which names in this file the build it was cut from.
const TAG_FILE: &str = "nightly-tag.txt";
const MOST_TAG_FILE_BYTES: u64 = 64;
/// Releases read for one with a build, when neither the latest nor the
/// build it names has one.
const RECENT_RELEASES: usize = 20;
/// What a fetched build keeps of where it came from.
const RECORD: &str = "runtime.json";
/// Where the CUDA libraries are unpacked before they're put beside the
/// program.
const LIBRARIES_DIR: &str = ".libraries";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub tag: String,
    pub assets: Vec<Asset>,
}

impl Release {
    fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

/// What a build of llama.cpp runs models on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    Cuda,
    Vulkan,
    Metal,
    Rocm,
    Sycl,
    Cpu,
    Other,
}

impl Backend {
    /// The backend of the devices `llama-server --list-devices` names, such
    /// as `CUDA0`, `Vulkan0` or `MTL0`; with none, the CPU.
    pub fn of_devices(devices: &[Device]) -> Self {
        let Some(device) = devices.first() else {
            return Self::Cpu;
        };
        let kind = device.name.trim_end_matches(|c: char| c.is_ascii_digit()).to_ascii_lowercase();
        match kind.as_str() {
            "cuda" => Self::Cuda,
            "vulkan" => Self::Vulkan,
            "mtl" | "metal" => Self::Metal,
            "rocm" | "hip" => Self::Rocm,
            "sycl" => Self::Sycl,
            "cpu" => Self::Cpu,
            _ => Self::Other,
        }
    }
}

/// A CUDA version, such as 13.5.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CudaVersion {
    pub major: u32,
    pub minor: u32,
}

impl CudaVersion {
    pub fn parse(text: &str) -> Option<Self> {
        let (major, minor) = text.split_once('.')?;
        Some(Self { major: major.parse().ok()?, minor: minor.parse().ok()? })
    }
}

impl std::fmt::Display for CudaVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// The most CUDA an NVIDIA driver runs, from `nvidia-smi`'s header:
/// `CUDA Version: 12.4`, or `CUDA UMD Version: 13.5` in newer drivers.
pub fn parse_nvidia_smi(output: &str) -> Option<CudaVersion> {
    ["CUDA UMD Version:", "CUDA Version:"].iter().find_map(|label| {
        let (_, after) = output.split_once(label)?;
        CudaVersion::parse(after.split_whitespace().next()?)
    })
}

/// What's known of this machine's GPU when choosing a build.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Gpu {
    /// None, or one that isn't NVIDIA's.
    #[default]
    Other,
    /// An NVIDIA GPU, with the most CUDA its driver runs where that's known.
    Nvidia { cuda: Option<CudaVersion> },
}

/// Asks `nvidia-smi` whether there's an NVIDIA GPU here, and what CUDA its
/// driver runs.
pub async fn find_gpu() -> Gpu {
    let mut command = tokio::process::Command::new("nvidia-smi");
    command.stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(15), command.output()).await {
        Ok(Ok(output)) if output.status.success() => {
            Gpu::Nvidia { cuda: parse_nvidia_smi(&String::from_utf8_lossy(&output.stdout)) }
        }
        _ => Gpu::Other,
    }
}

/// The machine a build is chosen for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Machine<'a> {
    pub os: &'a str,
    pub arch: &'a str,
    pub gpu: Gpu,
}

impl Machine<'static> {
    pub fn here(gpu: Gpu) -> Self {
        Self { os: std::env::consts::OS, arch: std::env::consts::ARCH, gpu }
    }
}

/// A build of a release for a machine: its archive, and the CUDA libraries
/// a CUDA build needs beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Build<'a> {
    pub archive: &'a Asset,
    pub libraries: Option<&'a Asset>,
    pub backend: Backend,
}

impl Build<'_> {
    pub fn size(&self) -> u64 {
        self.archive.size + self.libraries.map_or(0, |libraries| libraries.size)
    }
}

/// The build for `machine`: Metal on a Mac; on Linux and Windows CUDA with
/// an NVIDIA GPU, else Vulkan, which serves AMD and Intel too, else the
/// CPU's. `None` where llama.cpp has none Silt takes, such as an Intel Mac.
pub fn choose_build<'a>(release: &'a Release, machine: &Machine) -> Option<Build<'a>> {
    let arch = match machine.arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return None,
    };
    let named = |kind: &str, backend| {
        [".tar.gz", ".zip"]
            .iter()
            .find_map(|extension| release.asset(&format!("llama-{}-bin-{kind}{extension}", release.tag)))
            .map(|archive| Build { archive, libraries: None, backend })
    };
    match machine.os {
        "macos" => named(&format!("macos-{arch}"), Backend::Metal),
        "linux" | "windows" => {
            let (os, cpu, extension) = if machine.os == "linux" { ("ubuntu", "", ".tar.gz") } else { ("win", "cpu-", ".zip") };
            let cuda = match machine.gpu {
                Gpu::Nvidia { cuda } => cuda_build(release, os, arch, extension, cuda),
                Gpu::Other => None,
            };
            cuda.or_else(|| named(&format!("{os}-vulkan-{arch}"), Backend::Vulkan))
                .or_else(|| named(&format!("{os}-{cpu}{arch}"), Backend::Cpu))
        }
        _ => None,
    }
}

/// The CUDA build for a driver that runs up to `driver`: the newest CUDA it
/// runs, or with the driver's unknown, the oldest, which most run. Only one
/// whose CUDA libraries are published beside it: on Linux named for the
/// build, on Windows only for the CUDA version.
fn cuda_build<'a>(release: &'a Release, os: &str, arch: &str, extension: &str, driver: Option<CudaVersion>) -> Option<Build<'a>> {
    let prefix = format!("llama-{}-bin-{os}-cuda-", release.tag);
    let suffix = format!("-{arch}{extension}");
    let builds = release.assets.iter().filter_map(|archive| {
        let version = CudaVersion::parse(archive.name.strip_prefix(&prefix)?.strip_suffix(&suffix)?)?;
        let libraries = release
            .asset(&format!("cudart-{}", archive.name))
            .or_else(|| release.asset(&format!("cudart-llama-bin-{os}-cuda-{version}{suffix}")))?;
        Some((version, Build { archive, libraries: Some(libraries), backend: Backend::Cuda }))
    });
    match driver {
        Some(driver) => builds.filter(|(version, _)| *version <= driver).max_by_key(|(version, _)| *version),
        None => builds.min_by_key(|(version, _)| *version),
    }
    .map(|(_, build)| build)
}

fn plain_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && tag.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

/// Reads GitHub's answer for a release; an asset without a SHA-256 is left
/// out, as nothing could check it.
pub fn parse_release(answer: &Value) -> Result<Release, LlmError> {
    let tag = answer["tag_name"]
        .as_str()
        .filter(|tag| plain_tag(tag))
        .ok_or_else(|| LlmError::Fetch("GitHub's release has no tag".into()))?;
    let assets = answer["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|asset| {
            let sha256 = asset["digest"].as_str()?.strip_prefix("sha256:")?;
            (sha256.len() == 64 && sha256.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| Asset {
                name: asset["name"].as_str().unwrap_or_default().to_owned(),
                url: asset["browser_download_url"].as_str().unwrap_or_default().to_owned(),
                size: asset["size"].as_u64().unwrap_or(0),
                sha256: sha256.to_ascii_lowercase(),
            })
        })
        // Only over HTTPS, but for a stand-in on loopback, which tests serve.
        .filter(|asset| (asset.url.starts_with("https://") || asset.url.starts_with("http://127.0.0.1:")) && asset.size > 0)
        .collect();
    Ok(Release { tag: tag.to_owned(), assets })
}

/// Reads GitHub's list of releases, newest first, skipping any it can't.
pub fn parse_releases(answer: &Value) -> Vec<Release> {
    answer.as_array().into_iter().flatten().filter_map(|release| parse_release(release).ok()).collect()
}

/// The build a release without builds names in its `nightly-tag.txt`.
pub fn parse_tag_file(text: &str) -> Option<String> {
    let tag = text.trim();
    plain_tag(tag).then(|| tag.to_owned())
}

/// GitHub's API for the release tagged `tag`, beside `latest`'s.
fn tagged_url(latest: &str, tag: &str) -> String {
    format!("{}/tags/{tag}", latest.strip_suffix("/latest").unwrap_or(latest))
}

/// GitHub's API for the recent releases, beside `latest`'s.
fn recent_url(latest: &str) -> String {
    format!("{}?per_page={RECENT_RELEASES}", latest.strip_suffix("/latest").unwrap_or(latest))
}

/// What a fetched build keeps of where it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fetched {
    /// The release it was found from, such as `v1.2.0`.
    pub release: String,
    /// The build's own tag, such as `b13368`.
    pub build: String,
    pub backend: Backend,
}

/// A relative path of plain names, so it stays where it's unpacked.
fn stays_inside(path: &Path) -> bool {
    path.components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir)) && path.components().next().is_some()
}

fn unpack_tar(archive: &Path, into: &Path) -> Result<(), LlmError> {
    let reader = flate2::read::GzDecoder::new(File::open(archive).map_err(LlmError::Disk)?);
    let mut tar = tar::Archive::new(reader);
    for entry in tar.entries().map_err(LlmError::Disk)? {
        let mut entry = entry.map_err(LlmError::Disk)?;
        let path = entry.path().map_err(LlmError::Disk)?.into_owned();
        let link_ok = entry.link_name().map_err(LlmError::Disk)?.is_none_or(|target| stays_inside(&target));
        if !stays_inside(&path) || !link_ok || entry.header().entry_type().is_hard_link() {
            return Err(LlmError::Corrupt(format!("{} names {} outside itself", archive.display(), path.display())));
        }
        entry.unpack_in(into).map_err(LlmError::Disk)?;
    }
    Ok(())
}

fn unpack_zip(archive: &Path, into: &Path) -> Result<(), LlmError> {
    let mut zip = zip::ZipArchive::new(File::open(archive).map_err(LlmError::Disk)?)
        .map_err(|error| LlmError::Corrupt(error.to_string()))?;
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).map_err(|error| LlmError::Corrupt(error.to_string()))?;
        let Some(path) = file.enclosed_name() else {
            return Err(LlmError::Corrupt(format!("{} names a file outside itself", archive.display())));
        };
        let to = into.join(path);
        if file.is_dir() {
            fs::create_dir_all(&to).map_err(LlmError::Disk)?;
            continue;
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(LlmError::Disk)?;
        }
        let mut out = File::create(&to).map_err(LlmError::Disk)?;
        io::copy(&mut file, &mut out).map_err(LlmError::Disk)?;
        if file.unix_mode().is_some_and(|mode| mode & 0o111 != 0) {
            silt_os::make_executable(&to).map_err(LlmError::Disk)?;
        }
    }
    Ok(())
}

fn unpack(archive: &Path, into: &Path) -> Result<(), LlmError> {
    if archive.to_string_lossy().ends_with(".zip") { unpack_zip(archive, into) } else { unpack_tar(archive, into) }
}

/// Moves every file under `from`, however deep, into `to`, where the
/// program finds the libraries: llama.cpp's builds look for them beside
/// themselves (`$ORIGIN`). A name already there is kept.
fn move_files_into(from: &Path, to: &Path, depth: usize) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if depth > 0 {
                move_files_into(&entry.path(), to, depth - 1)?;
            }
        } else if fs::symlink_metadata(to.join(entry.file_name())).is_err() {
            fs::rename(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// `llama-server` under `dir`, a few folders down at most.
fn find_program(dir: &Path, depth: usize) -> Option<PathBuf> {
    let name = format!("{PROGRAM}{}", std::env::consts::EXE_SUFFIX);
    let entries = fs::read_dir(dir).ok()?;
    let mut folders = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = entry.file_type().ok()?;
        if kind.is_file() && entry.file_name() == name.as_str() {
            return Some(path);
        }
        if kind.is_dir() {
            folders.push(path);
        }
    }
    folders.sort();
    (depth > 0).then(|| folders.iter().find_map(|folder| find_program(folder, depth - 1))).flatten()
}

/// Unpacks a build into `partial`: its archive, then its CUDA libraries
/// beside the program, and the record of where it came from.
fn unpack_build(archive: &Path, libraries: Option<&Path>, partial: &Path, fetched: &Fetched) -> Result<(), LlmError> {
    let _ = fs::remove_dir_all(partial);
    fs::create_dir_all(partial).map_err(LlmError::Disk)?;
    unpack(archive, partial)?;
    let program =
        find_program(partial, MOST_DEPTH).ok_or_else(|| LlmError::Corrupt(format!("{} has no {PROGRAM}", archive.display())))?;
    if let Some(libraries) = libraries {
        let unpacked = partial.join(LIBRARIES_DIR);
        fs::create_dir_all(&unpacked).map_err(LlmError::Disk)?;
        unpack(libraries, &unpacked)?;
        let beside = program.parent().unwrap_or(partial);
        move_files_into(&unpacked, beside, MOST_DEPTH).map_err(LlmError::Disk)?;
        fs::remove_dir_all(&unpacked).map_err(LlmError::Disk)?;
    }
    let record = serde_json::to_vec_pretty(fetched).expect("a record serializes");
    fs::write(partial.join(RECORD), record).map_err(LlmError::Disk)
}

/// The builds of llama.cpp Silt fetched, one at a time, under
/// `runtimes/llama.cpp/<tag>/`.
#[derive(Debug, Clone)]
pub struct Runtimes {
    dir: PathBuf,
}

impl Runtimes {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The `llama-server` of the build fetched, if one was.
    pub fn server(&self) -> Option<PathBuf> {
        let mut builds: Vec<PathBuf> = fs::read_dir(&self.dir)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() && path.extension().is_none_or(|extension| extension != "partial"))
            .collect();
        builds.sort();
        builds.iter().rev().find_map(|build| find_program(build, MOST_DEPTH))
    }

    /// Whether `server` is a build Silt fetched, rather than the person's own.
    pub fn holds(&self, server: &Path) -> bool {
        server.starts_with(&self.dir)
    }

    /// Where the build `server` belongs to came from, if Silt fetched it.
    pub fn fetched(&self, server: &Path) -> Option<Fetched> {
        let build = server.strip_prefix(&self.dir).ok()?.components().next()?;
        let bytes = fs::read(self.dir.join(build).join(RECORD)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    async fn ask(client: &reqwest::Client, url: &str) -> Result<Value, LlmError> {
        let response = client
            .get(url)
            .header(reqwest::header::USER_AGENT, "silt")
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .send()
            .await
            .map_err(|error| LlmError::Fetch(error.to_string()))?;
        if !response.status().is_success() {
            return Err(LlmError::Fetch(format!("GitHub answered {} for llama.cpp's releases", response.status())));
        }
        response.json().await.map_err(|error| LlmError::Fetch(error.to_string()))
    }

    /// The build a release's `nightly-tag.txt` names, checked as any asset.
    async fn named_build(&self, client: &reqwest::Client, release: &Release) -> Option<String> {
        let asset = release.asset(TAG_FILE).filter(|asset| asset.size <= MOST_TAG_FILE_BYTES)?;
        let to = self.dir.join(format!("{}-{TAG_FILE}", release.tag));
        let wanted = Wanted { url: asset.url.clone(), sha256: asset.sha256.clone(), size: asset.size };
        let fetched = download::fetch(client, &wanted, &to, &mut |_| ()).await;
        let text = tokio::fs::read_to_string(&to).await;
        let _ = tokio::fs::remove_file(&to).await;
        fetched.ok()?;
        parse_tag_file(&text.ok()?)
    }

    /// The release with a build for `machine`: the latest, else the build
    /// its `nightly-tag.txt` names, else the newest of the recent ones.
    async fn find(
        &self,
        client: &reqwest::Client,
        releases: &str,
        latest: &Release,
        machine: &Machine<'_>,
    ) -> Result<Release, LlmError> {
        if choose_build(latest, machine).is_some() {
            return Ok(latest.clone());
        }
        if let Some(tag) = self.named_build(client, latest).await
            && let Ok(answer) = Self::ask(client, &tagged_url(releases, &tag)).await
            && let Ok(named) = parse_release(&answer)
            && choose_build(&named, machine).is_some()
        {
            return Ok(named);
        }
        let recent = parse_releases(&Self::ask(client, &recent_url(releases)).await?);
        recent.into_iter().find(|release| choose_build(release, machine).is_some()).ok_or_else(|| {
            let install = if machine.os == "macos" { "install it with `brew install llama.cpp`" } else { "install llama-server" };
            LlmError::Fetch(format!(
                "llama.cpp's release {} has no build Silt takes for this machine; {install} and put it on the PATH",
                latest.tag
            ))
        })
    }

    /// Fetches the latest build for this machine, with `gpu`, from
    /// `releases` (GitHub's API for the latest release), replacing any
    /// fetched before, and reports how much of it is there as it comes.
    /// Answers with its `llama-server`.
    pub async fn pull(
        &self,
        client: &reqwest::Client,
        releases: &str,
        gpu: Gpu,
        on_done: &mut (impl FnMut(u64, u64) + Send),
    ) -> Result<PathBuf, LlmError> {
        let machine = Machine::here(gpu);
        tokio::fs::create_dir_all(&self.dir).await.map_err(LlmError::Disk)?;
        let latest = parse_release(&Self::ask(client, releases).await?)?;
        let release = self.find(client, releases, &latest, &machine).await?;
        let build = choose_build(&release, &machine).expect("found for having a build");
        let total = build.size();
        let mut fetched_paths = Vec::new();
        let mut before = 0;
        for asset in std::iter::once(build.archive).chain(build.libraries) {
            let to = self.dir.join(&asset.name);
            let wanted = Wanted { url: asset.url.clone(), sha256: asset.sha256.clone(), size: asset.size };
            download::fetch(client, &wanted, &to, &mut |done| on_done(before + done, total)).await?;
            before += asset.size;
            fetched_paths.push(to);
        }
        let fetched = Fetched { release: latest.tag.clone(), build: release.tag.clone(), backend: build.backend };
        let partial = self.dir.join(format!("{}.partial", release.tag));
        let target = self.dir.join(&release.tag);
        let (paths, partial_dir) = (fetched_paths.clone(), partial.clone());
        let unpacked = tokio::task::spawn_blocking(move || {
            unpack_build(&paths[0], paths.get(1).map(PathBuf::as_path), &partial_dir, &fetched)
        })
        .await
        .map_err(|error| LlmError::Fetch(error.to_string()))?;
        for path in &fetched_paths {
            let _ = tokio::fs::remove_file(path).await;
        }
        if let Err(error) = unpacked {
            let _ = tokio::fs::remove_dir_all(&partial).await;
            return Err(error);
        }
        let _ = tokio::fs::remove_dir_all(&target).await;
        tokio::fs::rename(&partial, &target).await.map_err(LlmError::Disk)?;
        let mut older = tokio::fs::read_dir(&self.dir).await.map_err(LlmError::Disk)?;
        while let Ok(Some(entry)) = older.next_entry().await {
            if entry.path() != target && entry.file_type().await.is_ok_and(|kind| kind.is_dir()) {
                let _ = tokio::fs::remove_dir_all(entry.path()).await;
            }
        }
        let program = find_program(&target, MOST_DEPTH)
            .ok_or_else(|| LlmError::Corrupt(format!("{} has no {PROGRAM}", build.archive.name)))?;
        if cfg!(windows)
            && let Some(missing) = missing_library(&program).await
        {
            return Err(LlmError::Start(missing));
        }
        Ok(program)
    }
}

/// What a fetched build lacks to run, when it's a library Windows doesn't
/// have; the build stays, to run once that's installed.
async fn missing_library(program: &Path) -> Option<String> {
    let mut command = tokio::process::Command::new(program);
    command.arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let status = tokio::time::timeout(Duration::from_secs(30), command.status()).await.ok()?.ok()?;
    crate::server::missing_runtime(status)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SHA: &str = "2fdd20997c4d88ee25f70f500c61f8b999378d92ab055f9d450fc70d617158d3";

    fn asset(tag: &str, name: &str) -> Value {
        json!({"name": name, "browser_download_url": format!("https://github.com/ggml-org/llama.cpp/releases/download/{tag}/{name}"),
            "size": 100, "digest": format!("sha256:{SHA}")})
    }

    fn release() -> Release {
        parse_release(&json!({
            "tag_name": "b9700",
            "assets": [
                asset("b9700", "llama-b9700-bin-macos-arm64.tar.gz"),
                asset("b9700", "llama-b9700-bin-ubuntu-x64.tar.gz"),
                asset("b9700", "llama-b9700-bin-ubuntu-vulkan-x64.tar.gz"),
                asset("b9700", "llama-b9700-bin-win-cuda-12.4-x64.zip"),
                {"name": "llama-b9700-bin-ubuntu-arm64.tar.gz", "browser_download_url": "https://x/y", "size": 1},
            ],
        }))
        .expect("parses")
    }

    /// As llama.cpp's `b13368` lists its Linux and Windows builds, trimmed.
    fn cuda_release() -> Release {
        let names = [
            "cudart-llama-b13368-bin-ubuntu-cuda-12.8-x64.tar.gz",
            "cudart-llama-b13368-bin-ubuntu-cuda-13.5-arm64.tar.gz",
            "cudart-llama-b13368-bin-ubuntu-cuda-13.5-x64.tar.gz",
            "cudart-llama-bin-win-cuda-12.4-x64.zip",
            "cudart-llama-bin-win-cuda-13.5-x64.zip",
            "llama-b13368-bin-ubuntu-cuda-12.8-x64.tar.gz",
            "llama-b13368-bin-ubuntu-cuda-13.5-arm64.tar.gz",
            "llama-b13368-bin-ubuntu-cuda-13.5-x64.tar.gz",
            "llama-b13368-bin-ubuntu-rocm-10.0-x64.tar.gz",
            "llama-b13368-bin-ubuntu-vulkan-x64.tar.gz",
            "llama-b13368-bin-ubuntu-vulkan-arm64.tar.gz",
            "llama-b13368-bin-ubuntu-x64.tar.gz",
            "llama-b13368-bin-win-cpu-arm64.zip",
            "llama-b13368-bin-win-cpu-x64.zip",
            "llama-b13368-bin-win-cuda-12.4-x64.zip",
            "llama-b13368-bin-win-cuda-13.5-arm64.zip",
            "llama-b13368-bin-win-cuda-13.5-x64.zip",
            "llama-b13368-bin-win-rocm-10.0-x64.zip",
            "llama-b13368-bin-win-vulkan-x64.zip",
        ];
        let assets: Vec<Value> = names.iter().map(|name| asset("b13368", name)).collect();
        parse_release(&json!({"tag_name": "b13368", "prerelease": true, "assets": assets})).expect("parses")
    }

    fn chosen<'a>(release: &'a Release, os: &'a str, arch: &'a str, gpu: Gpu) -> Option<(&'a str, Option<&'a str>, Backend)> {
        let build = choose_build(release, &Machine { os, arch, gpu })?;
        Some((build.archive.name.as_str(), build.libraries.map(|libraries| libraries.name.as_str()), build.backend))
    }

    #[test]
    fn each_machine_gets_its_build() {
        let release = release();
        let name = |os, arch| chosen(&release, os, arch, Gpu::Other).map(|(name, _, _)| name);
        assert_eq!(name("macos", "aarch64"), Some("llama-b9700-bin-macos-arm64.tar.gz"));
        assert_eq!(name("linux", "x86_64"), Some("llama-b9700-bin-ubuntu-vulkan-x64.tar.gz"), "Vulkan, for AMD and Intel too");
        assert_eq!(name("linux", "aarch64"), None, "an asset without a SHA-256 is never taken");
        assert_eq!(name("windows", "x86_64"), None, "a CUDA build only, and without its libraries");
        let nvidia = Gpu::Nvidia { cuda: CudaVersion::parse("13.5") };
        assert_eq!(
            chosen(&release, "linux", "x86_64", nvidia).map(|(name, _, backend)| (name, backend)),
            Some(("llama-b9700-bin-ubuntu-vulkan-x64.tar.gz", Backend::Vulkan)),
            "Vulkan for NVIDIA too, where there's no CUDA build"
        );
    }

    #[test]
    fn nvidia_on_linux_gets_the_newest_cuda_its_driver_runs_with_its_libraries() {
        let release = cuda_release();
        let on = |driver: Option<&str>, arch| {
            chosen(&release, "linux", arch, Gpu::Nvidia { cuda: driver.and_then(CudaVersion::parse) })
        };
        assert_eq!(
            on(Some("13.5"), "x86_64"),
            Some((
                "llama-b13368-bin-ubuntu-cuda-13.5-x64.tar.gz",
                Some("cudart-llama-b13368-bin-ubuntu-cuda-13.5-x64.tar.gz"),
                Backend::Cuda
            ))
        );
        assert_eq!(on(Some("13.0"), "x86_64").map(|(name, _, _)| name), Some("llama-b13368-bin-ubuntu-cuda-12.8-x64.tar.gz"));
        assert_eq!(
            on(None, "x86_64").map(|(name, _, _)| name),
            Some("llama-b13368-bin-ubuntu-cuda-12.8-x64.tar.gz"),
            "the oldest, which most drivers run, when the driver's isn't known"
        );
        assert_eq!(
            on(Some("12.4"), "x86_64").map(|(name, _, backend)| (name, backend)),
            Some(("llama-b13368-bin-ubuntu-vulkan-x64.tar.gz", Backend::Vulkan)),
            "a driver too old for every CUDA build gets Vulkan"
        );
        assert_eq!(on(Some("13.5"), "aarch64").map(|(name, _, _)| name), Some("llama-b13368-bin-ubuntu-cuda-13.5-arm64.tar.gz"));
        assert_eq!(
            chosen(&release, "linux", "x86_64", Gpu::Other).map(|(name, _, _)| name),
            Some("llama-b13368-bin-ubuntu-vulkan-x64.tar.gz")
        );

        let mut without_libraries = cuda_release();
        without_libraries.assets.retain(|asset| !asset.name.starts_with("cudart-"));
        assert_eq!(
            chosen(&without_libraries, "linux", "x86_64", Gpu::Nvidia { cuda: CudaVersion::parse("13.5") })
                .map(|(_, _, backend)| backend),
            Some(Backend::Vulkan),
            "a CUDA build is taken only with its libraries"
        );
    }

    #[test]
    fn windows_gets_cuda_with_its_libraries_else_vulkan_else_the_cpus() {
        let release = cuda_release();
        let on = |driver: Option<&str>, arch| {
            let gpu = driver.map_or(Gpu::Other, |driver| Gpu::Nvidia { cuda: CudaVersion::parse(driver) });
            chosen(&release, "windows", arch, gpu)
        };
        assert_eq!(
            on(Some("13.5"), "x86_64"),
            Some(("llama-b13368-bin-win-cuda-13.5-x64.zip", Some("cudart-llama-bin-win-cuda-13.5-x64.zip"), Backend::Cuda)),
            "Windows' CUDA libraries are named for the CUDA version alone"
        );
        assert_eq!(
            on(Some("12.8"), "x86_64").map(|(name, libraries, _)| (name, libraries)),
            Some(("llama-b13368-bin-win-cuda-12.4-x64.zip", Some("cudart-llama-bin-win-cuda-12.4-x64.zip")))
        );
        assert_eq!(
            on(Some("12.0"), "x86_64"),
            Some(("llama-b13368-bin-win-vulkan-x64.zip", None, Backend::Vulkan)),
            "a driver older than every CUDA build"
        );
        assert_eq!(on(None, "x86_64"), Some(("llama-b13368-bin-win-vulkan-x64.zip", None, Backend::Vulkan)));
        assert_eq!(
            on(Some("13.5"), "aarch64"),
            Some(("llama-b13368-bin-win-cpu-arm64.zip", None, Backend::Cpu)),
            "no CUDA libraries for arm64 here, nor Vulkan"
        );
    }

    #[test]
    fn the_drivers_cuda_is_read_from_nvidia_smi() {
        let newer = "| NVIDIA-SMI 620.70.03              KMD Version: 621.14        CUDA UMD Version: 13.5     |\n";
        assert_eq!(parse_nvidia_smi(newer), Some(CudaVersion { major: 13, minor: 5 }));
        let older = "| NVIDIA-SMI 550.54.14    Driver Version: 550.54.14    CUDA Version: 12.4     |\n";
        assert_eq!(parse_nvidia_smi(older), Some(CudaVersion { major: 12, minor: 4 }));
        assert_eq!(parse_nvidia_smi("No devices were found"), None);
        assert!(CudaVersion::parse("12.8") < CudaVersion::parse("13.0"));
        assert!(CudaVersion::parse("12.10") > CudaVersion::parse("12.9"));
    }

    #[test]
    fn the_backend_is_read_from_the_devices() {
        let device = |name: &str| Device { name: name.into(), description: String::new(), total: 1, free: 1 };
        assert_eq!(Backend::of_devices(&[device("CUDA0"), device("CUDA1")]), Backend::Cuda);
        assert_eq!(Backend::of_devices(&[device("Vulkan0")]), Backend::Vulkan);
        assert_eq!(Backend::of_devices(&[device("MTL0")]), Backend::Metal);
        assert_eq!(Backend::of_devices(&[device("ROCm0")]), Backend::Rocm);
        assert_eq!(Backend::of_devices(&[device("FAKE0")]), Backend::Other);
        assert_eq!(Backend::of_devices(&[]), Backend::Cpu);
    }

    #[test]
    fn a_release_without_builds_names_its_build() {
        assert_eq!(parse_tag_file("b13368\n"), Some("b13368".to_owned()));
        assert_eq!(parse_tag_file("../b1"), None);
        assert_eq!(parse_tag_file(""), None);
        assert_eq!(tagged_url(RELEASES, "b13368"), "https://api.github.com/repos/ggml-org/llama.cpp/releases/tags/b13368");
        assert_eq!(recent_url(RELEASES), "https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=20");
        let listed = parse_releases(&json!([{"tag_name": "v1.2.0", "assets": []}, {"tag_name": "../x"}, {"tag_name": "b13368"}]));
        assert_eq!(listed.iter().map(|release| release.tag.as_str()).collect::<Vec<_>>(), ["v1.2.0", "b13368"]);
    }

    #[test]
    fn a_release_needs_a_plain_tag() {
        assert!(parse_release(&json!({"tag_name": "../x", "assets": []})).is_err());
        assert!(parse_release(&json!({"assets": []})).is_err());
    }

    #[test]
    fn an_archive_naming_a_path_outside_itself_is_refused() {
        assert!(stays_inside(Path::new("build/bin/llama-server")));
        assert!(!stays_inside(Path::new("../evil")));
        assert!(!stays_inside(Path::new("/etc/passwd")));
        assert!(!stays_inside(Path::new("")));
    }

    fn tar_gz(files: &[(&str, u32, &[u8])]) -> Vec<u8> {
        let mut archive = Vec::new();
        {
            let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(&mut archive, flate2::Compression::fast()));
            for (path, mode, bytes) in files {
                let mut header = tar::Header::new_gnu();
                header.set_size(bytes.len() as u64);
                header.set_mode(*mode);
                header.set_cksum();
                tar.append_data(&mut header, path, *bytes).expect("append");
            }
            tar.into_inner().expect("finish").finish().expect("gzip");
        }
        archive
    }

    fn server_path(top: &str) -> String {
        format!("{top}/{PROGRAM}{}", std::env::consts::EXE_SUFFIX)
    }

    #[test]
    fn a_build_unpacks_and_its_server_is_found() {
        let dir = tempfile::tempdir().expect("temp");
        let archive = dir.path().join("build.tar.gz");
        let server = server_path("build/bin");
        fs::write(&archive, tar_gz(&[(server.as_str(), 0o755, b"elf\n"), ("build/bin/libllama.so", 0o644, b"elf\n")]))
            .expect("write");
        let into = dir.path().join("out");
        fs::create_dir_all(&into).expect("mkdir");
        unpack_tar(&archive, &into).expect("unpacks");
        let server = into.join("build").join("bin").join(format!("{PROGRAM}{}", std::env::consts::EXE_SUFFIX));
        assert_eq!(find_program(&into, MOST_DEPTH), Some(server));
        assert!(into.join("build/bin/libllama.so").is_file(), "its libraries come along");
    }

    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for (path, bytes) in files {
            zip.start_file(*path, zip::write::SimpleFileOptions::default()).expect("start");
            io::Write::write_all(&mut zip, bytes).expect("write");
        }
        zip.finish().expect("finish").into_inner()
    }

    /// llama.cpp's Windows builds are flat zips; the others a tarball with a
    /// folder.
    fn fetched_server(llama: &Path) -> PathBuf {
        let build = llama.join("b13368");
        let name = format!("{PROGRAM}{}", std::env::consts::EXE_SUFFIX);
        if cfg!(windows) { build.join(name) } else { build.join("llama-b13368").join(name) }
    }

    const CUDA_LIBRARY: &str = if cfg!(windows) { "cudart64_13.dll" } else { "libcudart.so.13" };

    fn sha256(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// GitHub's API as llama.cpp's releases stand since v1.2.0: the latest a
    /// version naming its build in `nightly-tag.txt`, the builds on their own
    /// releases. `listed_only` leaves the file out, so only the list has it.
    async fn github(listed_only: bool) -> String {
        use axum::Router;
        use axum::routing::get;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("address"));
        let arch = if std::env::consts::ARCH == "aarch64" { "arm64" } else { "x64" };
        let (build, libraries, names) = if cfg!(windows) {
            let program = server_path(".");
            (
                zip(&[(program.trim_start_matches("./"), b"exe\n"), ("ggml-cuda.dll", b"dll\n")]),
                zip(&[(CUDA_LIBRARY, b"cuda\n")]),
                [
                    format!("llama-b13368-bin-win-vulkan-{arch}.zip"),
                    format!("llama-b13368-bin-win-cuda-13.5-{arch}.zip"),
                    format!("cudart-llama-bin-win-cuda-13.5-{arch}.zip"),
                ]
                .to_vec(),
            )
        } else {
            let program = server_path("llama-b13368");
            (
                tar_gz(&[(program.as_str(), 0o755, b"elf\n"), ("llama-b13368/libggml-cuda.so", 0o755, b"elf\n")]),
                tar_gz(&[(&format!("cudart-llama-b13368-bin-ubuntu-cuda-13.5-{arch}/{CUDA_LIBRARY}"), 0o644, b"cuda\n")]),
                [
                    format!("llama-b13368-bin-macos-{arch}.tar.gz"),
                    format!("llama-b13368-bin-ubuntu-vulkan-{arch}.tar.gz"),
                    format!("llama-b13368-bin-ubuntu-cuda-13.5-{arch}.tar.gz"),
                    format!("cudart-llama-b13368-bin-ubuntu-cuda-13.5-{arch}.tar.gz"),
                ]
                .to_vec(),
            )
        };
        let tag_file = b"b13368\n".to_vec();
        let served = |name: &str| {
            let bytes = if name.starts_with("cudart-") { &libraries } else { &build };
            json!({"name": name, "browser_download_url": format!("{url}/download/{name}"), "size": bytes.len(),
                "digest": format!("sha256:{}", sha256(bytes))})
        };
        let assets: Vec<Value> = names.iter().map(|name| served(name)).collect();
        let tag_asset = json!({"name": "nightly-tag.txt", "browser_download_url": format!("{url}/download/nightly-tag.txt"),
            "size": tag_file.len(), "digest": format!("sha256:{}", sha256(&tag_file))});
        let tagged = json!({"tag_name": "b13368", "prerelease": true, "assets": assets});
        let latest = if listed_only {
            json!({"tag_name": "v1.2.0", "assets": []})
        } else {
            json!({"tag_name": "v1.2.0", "assets": [tag_asset]})
        };
        let listed = json!([latest.clone(), {"tag_name": "b13369", "assets": []}, tagged.clone()]);
        let app = Router::new()
            .route("/releases/latest", get(move || async move { axum::Json(latest) }))
            .route("/releases/tags/b13368", get(move || async move { axum::Json(tagged) }))
            .route("/releases", get(move || async move { axum::Json(listed) }))
            .route("/download/nightly-tag.txt", get(move || async move { tag_file }))
            .route(
                "/download/{name}",
                get(move |axum::extract::Path(name): axum::extract::Path<String>| async move {
                    if name.starts_with("cudart-") { libraries } else { build }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, app).await });
        url
    }

    #[tokio::test]
    async fn the_build_the_latest_release_names_is_fetched_with_cuda_beside_it() {
        let url = github(false).await;
        let dir = tempfile::tempdir().expect("temp");
        let runtimes = Runtimes::new(dir.path().join("llama.cpp"));
        let client = reqwest::Client::new();
        let gpu = Gpu::Nvidia { cuda: CudaVersion::parse("13.5") };
        let mut last = (0, 0);
        let server = runtimes
            .pull(&client, &format!("{url}/releases/latest"), gpu, &mut |done, total| last = (done, total))
            .await
            .expect("fetched");
        assert_eq!(last.0, last.1, "every byte came");
        assert_eq!(server, fetched_server(&dir.path().join("llama.cpp")));
        assert!(runtimes.holds(&server));
        let fetched = runtimes.fetched(&server).expect("its record");
        assert_eq!((fetched.release.as_str(), fetched.build.as_str()), ("v1.2.0", "b13368"));
        if std::env::consts::OS != "macos" {
            assert_eq!(fetched.backend, Backend::Cuda);
            assert!(server.with_file_name(CUDA_LIBRARY).is_file(), "CUDA's libraries beside the program");
            assert!(!dir.path().join("llama.cpp/b13368").join(LIBRARIES_DIR).exists());
        }
        let leftovers: Vec<_> =
            fs::read_dir(dir.path().join("llama.cpp")).expect("listed").flatten().map(|entry| entry.file_name()).collect();
        assert_eq!(leftovers, ["b13368"], "no archive or tag file is left");
    }

    #[tokio::test]
    async fn without_a_named_build_the_newest_release_with_one_is_taken() {
        let url = github(true).await;
        let dir = tempfile::tempdir().expect("temp");
        let runtimes = Runtimes::new(dir.path().join("llama.cpp"));
        let server = runtimes
            .pull(&reqwest::Client::new(), &format!("{url}/releases/latest"), Gpu::Other, &mut |_, _| ())
            .await
            .expect("fetched");
        let fetched = runtimes.fetched(&server).expect("its record");
        assert_eq!(fetched.build, "b13368");
        assert_ne!(fetched.backend, Backend::Cuda, "no NVIDIA GPU, no CUDA");
        assert!(!server.with_file_name(CUDA_LIBRARY).exists());
    }
}
