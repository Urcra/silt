//! Measures Silt against its performance budgets (ADR 0034).
//!
//! `silt-bench check` measures the enforced budgets and fails on any over
//! its limit, and reports the pending ones; the gate runs it. `silt-bench report` measures every budget.
//! A cloud session's machine has its own limits (ADR 0037).
//! Build both binaries with `cargo build --profile perf -p silt-cli -p
//! silt-bench`, since debug timings say nothing about what people see.

mod budgets;
mod cgroup;
mod daemon;
mod fixtures;
mod generate;
mod measure;
mod profile;
mod shape;

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

use clap::{Parser, Subcommand};
use exn::{Exn, ResultExt};

use budgets::{BUDGETS, Budget, Env, Machine, Measured, Status, Verdict};
use fixtures::{Fixtures, TreeSize};
use generate::Scale;
use measure::{Options, Scenario};

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct BenchError(pub String);

pub fn fail(message: impl Into<String>) -> Exn<BenchError> {
    Exn::new(BenchError(message.into()))
}

#[derive(Parser)]
#[command(about = "Measures Silt against its performance budgets (ADR 0034)")]
struct Cli {
    #[command(subcommand)]
    mode: Mode,
    /// The `silt` binary to measure; by default the one beside this one
    #[arg(long, global = true)]
    silt: Option<PathBuf>,
    /// Where fixtures are cached; by default `target/silt-bench`
    #[arg(long, global = true)]
    fixtures: Option<PathBuf>,
    /// Measure only these budgets
    #[arg(long, global = true)]
    only: Vec<String>,
    /// Leave each scenario's data dir and checkouts in /tmp, to look into
    #[arg(long, global = true)]
    keep: bool,
    /// Pass a budget over its limit by at most this many percent, with a warning
    #[arg(long, global = true, default_value_t = 0)]
    tolerance: u32,
    /// How big the large working trees are; `large` is for runs by hand,
    /// and needs as much free disk as its folder's 64 GiB while capture
    /// copies what it reads
    #[arg(long, global = true, value_enum, default_value_t = TreeSize::Gate)]
    trees: TreeSize,
    /// How much of the profile the real-shaped store holds (ADR 0175):
    /// `ci` for the gate, `full` for the profile as it is
    #[arg(long, global = true, value_enum, default_value_t = Scale::Ci)]
    scale: Scale,
    /// The profile the real-shaped store is generated from; by default
    /// `profiles/heavy-desktop.json`
    #[arg(long, global = true)]
    profile: Option<PathBuf>,
    /// Hold each measured real-shaped daemon to this much memory (e.g.
    /// `3G`), page cache included, in a cgroup of its own, as a smaller
    /// machine would (ADR 0182); Linux only
    #[arg(long, global = true, value_parser = cgroup::parse_size)]
    daemon_memory: Option<u64>,
}

/// The profile of the store real-shaped budgets were first set on.
const HEAVY_DESKTOP: &str = include_str!("../profiles/heavy-desktop.json");

fn read_profile(path: Option<&Path>) -> Result<shape::Profile, Exn<BenchError>> {
    let text = match path {
        Some(path) => std::fs::read_to_string(path).or_raise(|| BenchError(format!("cannot read {}", path.display())))?,
        None => HEAVY_DESKTOP.to_owned(),
    };
    serde_json::from_str(&text).or_raise(|| BenchError("the profile doesn't read as one".into()))
}

#[derive(Subcommand, Clone, PartialEq, Eq)]
enum Mode {
    /// Measure the enforced budgets, failing on any over its limit, and
    /// report the pending ones
    Check,
    /// Measure every budget and print them all
    Report,
    /// Write the shape of the store in a data dir, read read-only: counts
    /// and sizes, and nothing it says (ADR 0175)
    Profile {
        /// The data dir, as `$SILT_HOME`
        data: PathBuf,
        /// Where to write it; by default printed
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Copy the real-shaped store's data dir to a new folder, generating it
    /// first if it isn't cached, and print what it holds as JSON, for the
    /// browser's scenario (`web/e2e/real.spec.ts`)
    RealStore {
        /// The data dir to make, as `$SILT_HOME`; it mustn't exist
        to: PathBuf,
    },
    /// Build the real-shaped store in a dir; the scenario runs this in a
    /// process of its own
    #[command(hide = true)]
    Generate { dir: PathBuf },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Mode::Profile { data, out } = &cli.mode {
        return match write_profile(data, out.as_deref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("silt-bench: {error:?}");
                ExitCode::FAILURE
            }
        };
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a runtime");
    if let Mode::Generate { dir } = &cli.mode {
        let generated = read_profile(cli.profile.as_deref())
            .and_then(|profile| runtime.block_on(generate::generate(&profile, cli.scale, dir)));
        return match generated {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("silt-bench: {error:?}");
                ExitCode::FAILURE
            }
        };
    }
    match runtime.block_on(run(&cli)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("silt-bench: {error:?}");
            ExitCode::FAILURE
        }
    }
}

fn write_profile(data: &Path, out: Option<&Path>) -> Result<(), Exn<BenchError>> {
    let profile = profile::profile(data)?;
    let mut json = serde_json::to_string_pretty(&profile).or_raise(|| BenchError("cannot write the profile".into()))?;
    json.push('\n');
    match out {
        Some(out) => std::fs::write(out, json).or_raise(|| BenchError(format!("cannot write {}", out.display()))),
        None => std::io::stdout().write_all(json.as_bytes()).or_raise(|| BenchError("cannot print the profile".into())),
    }
}

/// Whether every budget measured is within its limit, or only reported.
async fn run(cli: &Cli) -> Result<bool, Exn<BenchError>> {
    let here = std::env::current_exe().or_raise(|| BenchError("cannot find this executable".into()))?;
    let bin = here.parent().expect("in a directory");
    let silt = cli.silt.clone().unwrap_or_else(|| bin.join("silt"));
    // Absolute, as the daemon is started from `/`.
    let Ok(silt) = silt_os::canonicalize(&silt) else {
        return Err(fail(format!(
            "no silt binary at {}; build it with `cargo build --profile perf -p silt-cli`",
            silt.display()
        )));
    };
    let fixture_dir = cli.fixtures.clone().unwrap_or_else(|| bin.parent().unwrap_or(bin).join("silt-bench"));
    if let Mode::RealStore { to } = &cli.mode {
        if to.exists() {
            return Err(fail(format!("{} exists already", to.display())));
        }
        let profile = read_profile(cli.profile.as_deref())?;
        let held = measure::store(&silt, &fixture_dir, &profile, cli.scale, to).await?;
        println!("{held}");
        return Ok(true);
    }
    let fixtures = Fixtures::in_dir(&fixture_dir);
    let (chosen, remote, actions) = (
        std::env::var("SILT_BENCH_MACHINE").ok(),
        std::env::var("CLAUDE_CODE_REMOTE").ok(),
        std::env::var("GITHUB_ACTIONS").ok(),
    );
    let limits = Machine::choose(Env { chosen: chosen.as_deref(), remote: remote.as_deref(), actions: actions.as_deref() })
        .map_err(fail)?;
    for name in &cli.only {
        if budgets::budget(name).is_none() {
            return Err(fail(format!("no budget is named {name}")));
        }
    }
    let selected: Vec<&Budget> = BUDGETS
        .iter()
        .filter(|budget| cli.only.is_empty() || cli.only.iter().any(|name| name == budget.name))
        .filter(|budget| cli.mode == Mode::Report || matches!(budget.status, Status::Enforced | Status::Pending(_)))
        .collect();
    let scenarios: Vec<Scenario> = Scenario::ALL
        .into_iter()
        .filter(|scenario| selected.iter().any(|budget| scenario.budgets().contains(&budget.name)))
        .collect();
    if cli.mode == Mode::Check && scenarios.is_empty() {
        println!("silt-bench: no budget is enforced yet");
        return Ok(true);
    }

    let wanted: Vec<&str> = selected.iter().map(|budget| budget.name).collect();
    let profile = read_profile(cli.profile.as_deref())?;
    let options =
        Options { keep: cli.keep, trees: cli.trees, profile: &profile, scale: cli.scale, daemon_memory: cli.daemon_memory };
    let mut measured: HashMap<&str, Measured> = HashMap::new();
    for scenario in &scenarios {
        let start = Instant::now();
        measured.extend(scenario.run(&silt, &fixtures, &wanted, &options).await?);
        eprintln!("silt-bench: {scenario:?} measured in {:.1?}", start.elapsed());
    }
    if cli.mode == Mode::Check {
        // ADR 0034: one more run before an enforced budget fails, for the
        // noise of a busy machine. Other work on the machine only ever adds
        // to a measurement, so the better of the two stands.
        for scenario in &scenarios {
            if scenario.budgets().iter().any(|name| over(&selected, limits, &measured, name)) {
                eprintln!("silt-bench: over budget; measuring {scenario:?} again");
                for (name, again) in scenario.run(&silt, &fixtures, &wanted, &options).await? {
                    let better = measured.get(name).map_or(again, |first| budgets::better(*first, again));
                    measured.insert(name, better);
                }
            }
        }
    }

    let machine = machine(&fixture_dir);
    println!("silt-bench on {machine}, with {limits}");
    let shown: Vec<&Budget> =
        BUDGETS.iter().filter(|budget| selected.contains(budget) || measured.contains_key(budget.name)).collect();
    for budget in &shown {
        println!("{}", budgets::line(budget, limits, measured.get(budget.name).copied()));
    }
    if limits != Machine::Dev {
        off_target(&shown, &measured, actions.as_deref() == Some("true"));
    }
    if let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY") {
        let summary = budgets::summary(&shown, limits, &measured, &machine);
        if let Err(error) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .and_then(|mut file| file.write_all(summary.as_bytes()))
        {
            eprintln!("silt-bench: the job summary wasn't written: {error}");
        }
    }
    if cli.mode == Mode::Report {
        return Ok(true);
    }
    let mut within = true;
    for budget in selected.iter().filter(|budget| budget.status == Status::Enforced) {
        if !over(&selected, limits, &measured, budget.name) {
            continue;
        }
        match measured.get(budget.name) {
            Some(measured) if budgets::verdict(budget.limit(limits).raised(cli.tolerance), *measured) == Verdict::Within => {
                eprintln!("{}", budgets::tolerated(budget, limits, *measured, cli.tolerance, &machine));
            }
            Some(measured) => {
                within = false;
                eprintln!("{}", budgets::failure(budget, limits, *measured, &machine));
            }
            None => {
                within = false;
                eprintln!("over budget: {} was never measured", budget.name);
            }
        }
    }
    Ok(within)
}

/// The dev limits stay the targets on a machine held to its own (ADR 0037),
/// so a budget over one is noted, on a runner as a warning on the job.
fn off_target(shown: &[&Budget], measured: &HashMap<&str, Measured>, actions: bool) {
    for budget in shown {
        let Some(line) = measured.get(budget.name).and_then(|measured| budgets::off_target(budget, *measured)) else {
            continue;
        };
        if actions {
            println!("::warning title=off target::{line}");
        } else {
            eprintln!("{line}");
        }
    }
}

fn over(selected: &[&Budget], limits: Machine, measured: &HashMap<&str, Measured>, name: &str) -> bool {
    let Some(budget) = selected.iter().find(|budget| budget.name == name && budget.status == Status::Enforced) else {
        return false;
    };
    measured.get(name).is_none_or(|measured| budgets::verdict(budget.limit(limits), *measured) != Verdict::Within)
}

/// The machine's cores and the filesystem the fixtures are on, which
/// budgets depend on.
fn machine(dir: &Path) -> String {
    let cores = std::thread::available_parallelism().map_or(0, std::num::NonZero::get);
    let filesystem = Command::new("stat")
        .args(["-f", "-c", "%T"])
        .arg(dir)
        .output()
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "an unknown filesystem".to_owned());
    format!("{cores} cores, {filesystem}")
}
