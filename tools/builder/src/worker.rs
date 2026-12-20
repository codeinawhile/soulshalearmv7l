//! One build run on its own thread: source, setup, server, layer, install. It reports through
//! [`Reporter`]; the server folder is only touched in the last step, after everything built.

use crate::estimate::{self, Meter, Record};
use crate::fit::{self, Fit};
use crate::layer::{self, LayerSource, Plan};
use crate::proc::{self, StepError, StepResult, Stream};
use crate::progress::{Failure, Outcome, Reporter, StepId, Summary};
use crate::repo::{self, Repo};
use crate::source;
use crate::theme::St;
use crate::tools::{self, Env};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Profile {
    /// As the published builds (`--release`: fat LTO).
    #[default]
    Release,
    /// `release-fast`: nearly as fast, a fraction of the build time.
    Fast,
    /// The debug build.
    Debug,
}

impl Profile {
    pub const ALL: [Profile; 3] = [Profile::Release, Profile::Fast, Profile::Debug];

    pub fn label(self) -> &'static str {
        match self {
            Profile::Release => "Release",
            Profile::Fast => "Fast",
            Profile::Debug => "Debug",
        }
    }

    fn args(self) -> &'static [&'static str] {
        match self {
            Profile::Release => &["--release"],
            Profile::Fast => &["--profile", "release-fast"],
            Profile::Debug => &[],
        }
    }

    fn dir(self) -> &'static str {
        match self {
            Profile::Release => "release",
            Profile::Fast => "release-fast",
            Profile::Debug => "debug",
        }
    }
}

/// What to build and where to put it.
#[derive(Clone, Debug)]
pub struct Job {
    pub server: Repo,
    pub layer_repo: Repo,
    pub branch: String,
    /// A commit or tag; empty for the branch's newest commit.
    pub commit: String,
    pub target: PathBuf,
    pub profile: Profile,
    pub layer: Option<LayerSource>,
    /// "Matching": the layer commit is the newest of its branch whose plugin ABI the server has.
    pub layer_fit: bool,
    pub keep_backup: bool,
    /// Earlier successful builds of this profile (for the time estimate).
    pub history: Vec<Record>,
}

/// The builder's folder in the user's profile.
pub fn base_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("soulshale-builder")
}

pub fn run(job: Job, rep: Reporter) {
    let t0 = Instant::now();
    let outcome = match steps(&job, &rep, &base_dir()) {
        Ok(mut summary) => {
            summary.seconds = t0.elapsed().as_secs();
            rep.frac(1.0);
            Outcome::Done(summary)
        }
        Err(StepError::Cancelled) => {
            rep.log("cancelled");
            Outcome::Cancelled
        }
        Err(StepError::Fail(f)) => {
            rep.log(&format!("failed: {} ({})", f.title, f.detail));
            Outcome::Failed(f)
        }
    };
    rep.finish(outcome);
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

fn steps(job: &Job, rep: &Reporter, base: &Path) -> StepResult<Summary> {
    std::fs::create_dir_all(&job.target)
        .map_err(|e| crate::fsx::io_failure("create", &job.target, &e))?;
    if job.layer.is_none() {
        rep.step(StepId::Layer, St::Skip);
    }
    let with_layer = job.layer.is_some();
    let server_end = if with_layer { 0.86 } else { 0.96 };

    // Source
    rep.step(StepId::Source, St::Run);
    let rev = if job.commit.trim().is_empty() {
        job.branch.as_str()
    } else {
        job.commit.trim()
    };
    let (src, sha) = source::fetch(rep, base, &job.server, rev, &["target"], "the source")?;
    repo::check_project(&src, &job.server, true)?;
    rep.step_detail(StepId::Source, short(&sha));
    let pin = std::fs::read_to_string(src.join(layer::PIN_FILE))
        .ok()
        .and_then(|t| layer::parse_pin(&t));
    if job
        .layer
        .is_some_and(|l| layer::pin_may_mismatch(l, &job.branch, &job.commit))
    {
        rep.log("warning: the pinned layer is chosen for a version that is no release; it may be older than the server");
    }
    let plan = match job.layer {
        Some(source) => Some(layer::plan(
            source,
            &job.branch,
            pin.as_ref(),
            job.layer_repo.official,
        )?),
        None => None,
    };
    // Both commits are fixed here, before anything is built: what lands later is not mixed in.
    let (layer_src, layer_name) = match &plan {
        Some(Plan::Source { git_ref }) => {
            let (dir, name) = fetch_layer(rep, base, job, &sha, git_ref)?;
            (Some(dir), name)
        }
        Some(Plan::Release { version, .. }) => (None, format!("{version} (release)")),
        None => (None, String::new()),
    };
    rep.step(StepId::Source, St::Done);
    rep.frac(0.04);

    // Setup
    rep.step(StepId::Setup, St::Run);
    rep.status("Checking the tools");
    // The whole list first, so the setup shows what is still to come.
    let mut planned = vec![tools::RUST, tools::CC];
    if layer_src.is_some() {
        planned.extend([tools::JAVA, tools::BASH]);
    }
    for name in planned {
        rep.tool(name, "waiting", St::Wait);
    }
    let mut env = tools::rust(rep, base)?;
    tools::toolchain(rep, &env, &src)?;
    if let Some(dir) = &layer_src {
        tools::toolchain(rep, &env, dir)?;
    }
    tools::c_toolchain(rep, base)?;
    if let Some(dir) = &layer_src {
        env.java_home = Some(tools::java(rep, base, layer::java_release(dir))?);
        env.bash = Some(tools::bash(rep, base)?);
    }
    rep.step(StepId::Setup, St::Done);
    rep.frac(0.08);

    // Server
    rep.step(StepId::Server, St::Run);
    rep.step_detail(StepId::Server, job.profile.label());
    let (binary, record) = compile(rep, &env, &src, job, &sha, (0.08, server_end))?;
    rep.step(StepId::Server, St::Done);
    rep.frac(server_end);

    // Layer
    let package = match &plan {
        None => None,
        Some(plan) => {
            rep.step(StepId::Layer, St::Run);
            let dir = match (plan, &layer_src) {
                (
                    Plan::Release {
                        version,
                        file,
                        sha256,
                    },
                    _,
                ) => layer::fetch_release(rep, base, version, file, sha256, |p| {
                    rep.status(&format!("Downloading Open Bukkit Layer {version} · {p}"))
                })?,
                (Plan::Source { git_ref }, Some(dir)) => {
                    rep.status(&format!("Building the Open Bukkit Layer ({git_ref})"));
                    layer::build_source(rep, &env, dir, |l| rep.status(l))?
                }
                (Plan::Source { .. }, None) => return Err(StepError::Cancelled),
            };
            rep.step(StepId::Layer, St::Done);
            Some(dir)
        }
    };
    rep.frac(0.97);

    // Install
    rep.step(StepId::Install, St::Run);
    rep.status("Putting the files into the server folder");
    let mut summary = Summary {
        record: Some(record),
        ..Summary::default()
    };
    summary.version = proc::output_line(&binary, &["--version"]).unwrap_or_default();
    crate::running::make_way(rep, &job.target)?;
    let (name, backup) = place_server(&binary, &job.target, job.keep_backup)?;
    summary
        .placed
        .push((name, job.target.display().to_string()));
    summary.backup = backup;
    summary.binary = job.target.join(tools::exe("soulshale"));
    summary.built = format!("{rev}@{}", short(&sha));
    if let Some(dir) = package {
        layer::install(&dir, &job.target)?;
        let repo = if job.layer_repo.official {
            "Open Bukkit Layer".to_owned()
        } else {
            job.layer_repo.label()
        };
        summary.placed.push((
            format!("{repo} {layer_name}"),
            "plugins/openbukkit/".to_owned(),
        ));
        summary.built = format!("{} + layer {layer_name}", summary.built);
    }
    rep.step(StepId::Install, St::Done);
    Ok(summary)
}

/// Fetches the layer branch `git_ref`; with "Matching" its newest commit whose plugin ABI the
/// server commit `server_sha` has. Returns the folder and "branch@commit".
fn fetch_layer(
    rep: &Reporter,
    base: &Path,
    job: &Job,
    server_sha: &str,
    git_ref: &str,
) -> StepResult<(PathBuf, String)> {
    let mut rev = git_ref.to_owned();
    if job.layer_fit {
        rep.status("Finding the layer commit that fits the server");
        let head = repo::list_refs(&job.layer_repo, base)
            .ok()
            .and_then(|refs| {
                let name = format!("refs/heads/{git_ref}");
                refs.into_iter().find(|(n, _)| *n == name).map(|(_, s)| s)
            });
        let fit = match (&job.server.slug, &job.layer_repo.slug, head) {
            (Some(server), Some(layer), Some(head)) => fit::pick(server, server_sha, layer, &head),
            _ => Fit::Unknown("not a GitHub repository".to_owned()),
        };
        match fit {
            Fit::Commit { sha, older } => {
                if older {
                    rep.log(&format!(
                        "layer: newer commits of {git_ref} need a newer server; {} fits",
                        short(&sha)
                    ));
                }
                rev = sha;
            }
            Fit::Unknown(why) => rep.log(&format!(
                "layer: not checked against the server's plugin ABI ({why}); the newest {git_ref}"
            )),
            Fit::None => {
                return Err(Failure::new(
                    "No layer commit fits this server version",
                    format!(
                        "The recent commits of the layer's {git_ref} need a newer plugin ABI than {} has.",
                        short(server_sha)
                    ),
                    &[
                        "Choose a newer server version",
                        "Or choose \"Latest main\" under More options (it may not load)",
                        "Or build without the Bukkit layer",
                    ],
                )
                .into());
            }
        }
    }
    let (dir, sha) = source::fetch(
        rep,
        base,
        &job.layer_repo,
        &rev,
        &["build", "target"],
        "the layer source",
    )?;
    repo::check_project(&dir, &job.layer_repo, false)?;
    rep.log(&format!("layer: {git_ref}@{sha}"));
    Ok((dir, format!("{git_ref}@{}", short(&sha))))
}

/// The cargo command of the server build, with `extra` arguments.
fn cargo_build(
    env: &Env,
    src: &Path,
    job: &Job,
    sha: &str,
    extra: &[&str],
) -> std::process::Command {
    let mut cmd = env.cmd(env.tool("cargo"));
    cmd.args(["build", "--locked", "-p", "soulshale"])
        .args(extra)
        .args(job.profile.args())
        .env("CARGO_TERM_COLOR", "never")
        .env("CARGO_TERM_PROGRESS_WHEN", "never")
        // The commit for the version line (the source folder is no git checkout).
        .env("SOULSHALE_COMMIT", sha)
        .current_dir(src);
    if cfg!(target_os = "linux") {
        // As the published glibc build: the same allocator.
        cmd.args(["--features", "release-allocator"]);
    }
    cmd
}

/// Compile units the build will report and how many of them are the workspace's own, from
/// cargo's unit graph (stable cargo allows it with RUSTC_BOOTSTRAP); `None` if it fails.
fn unit_count(
    rep: &Reporter,
    env: &Env,
    src: &Path,
    job: &Job,
    sha: &str,
) -> Option<(usize, usize)> {
    let mut cmd = cargo_build(
        env,
        src,
        job,
        sha,
        &["--unit-graph", "-Z", "unstable-options"],
    );
    cmd.env("RUSTC_BOOTSTRAP", "1");
    let mut out = String::new();
    proc::run(rep, cmd, "cargo", |kind, line| {
        if kind == Stream::Out {
            out.push_str(line);
        }
        false
    })
    .ok()?;
    let graph: serde_json::Value = serde_json::from_str(&out).ok()?;
    let units: Vec<&serde_json::Value> = graph["units"]
        .as_array()?
        .iter()
        // Running a build script reports no artifact.
        .filter(|u| u["mode"] != "run-custom-build")
        .collect();
    let own = units
        .iter()
        .filter(|u| {
            u["pkg_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("path+"))
        })
        .count();
    Some((units.len(), own)).filter(|(n, _)| *n > 0)
}

/// How much of the whole compile the final link of the server takes, by profile.
fn link_share(profile: Profile) -> f32 {
    match profile {
        // Fat LTO: most of the optimisation happens there.
        Profile::Release => 0.6,
        Profile::Fast => 0.15,
        Profile::Debug => 0.03,
    }
}

/// What the header shows instead of a time when no earlier build of this kind is known.
const FIRST_BUILD: &str = "First build · several minutes";

/// Builds the server; returns the binary and the record of the compile for later estimates.
fn compile(
    rep: &Reporter,
    env: &Env,
    src: &Path,
    job: &Job,
    sha: &str,
    (from, to): (f32, f32),
) -> StepResult<(PathBuf, Record)> {
    rep.status("Preparing the build");
    let counted = unit_count(rep, env, src, job, sha);
    if rep.cancelled() {
        return Err(StepError::Cancelled);
    }
    let (total, own) = counted.unwrap_or_else(|| {
        let hint = job.history.last().map_or(0, |r| r.units);
        let lock = std::fs::read_to_string(src.join("Cargo.lock")).unwrap_or_default();
        (hint.max(lock.matches("[[package]]").count()), 0)
    });
    let approx = if counted.is_some() { "" } else { "~" };
    let warm_guess = src
        .join("target")
        .join(job.profile.dir())
        .join(".fingerprint")
        .is_dir();
    let timelines = [
        estimate::median(&job.history, false),
        estimate::median(&job.history, true),
    ];
    let mut meter = Meter::new(total, own, link_share(job.profile));
    let show_eta = |meter: &Meter| {
        let warm = meter.warm(warm_guess);
        match &timelines[usize::from(warm)] {
            Some(t) => {
                let left = estimate::left(t, meter.frac());
                rep.eta(Instant::now() + std::time::Duration::from_secs_f32(left));
            }
            // A warm build only redoes what changed: no note, it is short anyway.
            None => rep.eta_note(if warm { "" } else { FIRST_BUILD }),
        }
    };
    show_eta(&meter);
    let cmd = cargo_build(
        env,
        src,
        job,
        sha,
        &["--message-format", "json-render-diagnostics"],
    );
    let started = Instant::now();
    let mut current = String::new();
    let mut errors: Vec<String> = Vec::new();
    let mut tail: Vec<String> = Vec::new();
    let ran = proc::run(rep, cmd, "cargo", |kind, line| {
        if kind == Stream::Out {
            if line.contains("\"reason\":\"compiler-artifact\"") {
                let msg: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
                let own = msg["package_id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("path+"));
                let binary = own && msg["executable"].is_string();
                let fresh = msg["fresh"] == true;
                let secs = started.elapsed().as_secs_f32();
                let frac = meter.unit(own, binary, fresh, secs);
                rep.frac(from + (to - from) * frac.min(0.98));
                rep.status(&format!("{current} ({} / {approx}{total})", meter.seen()));
                show_eta(&meter);
            }
            return false;
        }
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("Compiling ") {
            current = format!(
                "Compiling {}",
                rest.split_whitespace().next().unwrap_or(rest)
            );
            rep.status(&format!("{current} ({} / {approx}{total})", meter.seen()));
        }
        if (l.starts_with("error") || l.starts_with("-->")) && errors.len() < 6 {
            errors.push(l.to_owned());
        }
        tail.push(l.to_owned());
        if tail.len() > 40 {
            tail.remove(0);
        }
        true
    });
    match ran {
        Ok(()) => {}
        Err(proc::RunError::Cancelled) => return Err(StepError::Cancelled),
        Err(proc::RunError::Start(e)) => {
            return Err(
                Failure::new("cargo could not be started", e, &["Click Build again"]).into(),
            );
        }
        Err(proc::RunError::Failed(_)) => return Err(compile_failure(&errors, &tail).into()),
    }
    let binary = src
        .join("target")
        .join(job.profile.dir())
        .join(tools::exe("soulshale"));
    if !binary.is_file() {
        return Err(Failure::new(
            "The build made no server",
            format!("{} is missing", binary.display()),
            &["Details shows the build's messages"],
        )
        .into());
    }
    Ok((binary, meter.finish(started.elapsed().as_secs_f32())))
}

fn compile_failure(errors: &[String], tail: &[String]) -> Failure {
    let all = tail.join("\n");
    if all.contains("No space left") || all.contains("os error 28") || all.contains("os error 112")
    {
        return Failure::new(
            "The disk is full",
            "The build ran out of disk space.",
            &[
                "Free some disk space (a build needs about 10 GB)",
                "Then click Build again",
            ],
        );
    }
    if all.contains("linker") && (all.contains("not found") || all.contains("link.exe")) {
        return Failure::new(
            "The linker failed",
            errors.first().cloned().unwrap_or_default(),
            &[
                "Install the C compiler and linker of your system (Details shows which)",
                "Then click Build again",
            ],
        );
    }
    if all.contains("failed to download")
        || all.contains("spurious network error")
        || all.contains("failed to get")
    {
        return Failure::new(
            "A download failed during the build",
            errors.first().cloned().unwrap_or_default(),
            &[
                "Check your internet connection or proxy",
                "Then click Build again",
            ],
        );
    }
    if errors
        .iter()
        .any(|e| e.starts_with("error[") || e.starts_with("error: could not compile"))
    {
        let detail = errors
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join("  ");
        return Failure::new(
            "This version does not compile",
            detail,
            &[
                "It is the code of this version, not your machine: pick another branch or commit",
                "Your server folder was not changed",
            ],
        );
    }
    Failure::new(
        "The build failed",
        errors
            .first()
            .cloned()
            .unwrap_or_else(|| "cargo ended with an error.".to_owned()),
        &[
            "Details shows the build's messages",
            "Click Build again; if it fails again, copy the log and report it",
        ],
    )
}

/// Puts the binary into the server folder (via a temporary name, so a half-written file is
/// never there); the one before is kept as `soulshale.bak` when asked.
fn place_server(
    binary: &Path,
    target: &Path,
    keep_backup: bool,
) -> Result<(String, Option<String>), Failure> {
    let name = tools::exe("soulshale");
    let dest = target.join(&name);
    let tmp = target.join(format!("{name}.new"));
    std::fs::copy(binary, &tmp).map_err(|e| crate::fsx::io_failure("write", &tmp, &e))?;
    let mut backup = None;
    if dest.exists() {
        let old = if keep_backup {
            target.join(if cfg!(windows) {
                "soulshale.bak.exe"
            } else {
                "soulshale.bak"
            })
        } else {
            target.join(format!("{name}.old"))
        };
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&dest, &old).map_err(|e| {
            let mut f = crate::fsx::io_failure("replace", &dest, &e);
            f.hints
                .insert(0, "Stop the server if it is running".to_owned());
            f
        })?;
        if keep_backup {
            backup = old.file_name().map(|n| n.to_string_lossy().into_owned());
        } else {
            let _ = std::fs::remove_file(&old);
        }
    }
    std::fs::rename(&tmp, &dest).map_err(|e| crate::fsx::io_failure("write", &dest, &e))?;
    Ok((name, backup))
}
