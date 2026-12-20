//! The setup: Rust (rustup, in the builder's folder unless one is installed), the C compiler and
//! linker of the platform, and for a layer built from source a JDK and bash. Everything the
//! builder installs itself goes into its own folder in the user's profile, without admin rights.

use crate::net;
use crate::proc::{self, StepError, StepResult, Stream};
use crate::progress::{Failure, Reporter};
use crate::theme::St;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const RUST: &str = "Rust";
pub const CC: &str = "C compiler and linker";
pub const JAVA: &str = "Java";
pub const BASH: &str = "Bash";
pub const GIT: &str = "Git";

/// The tools found or installed, and how to start programs with them.
#[derive(Clone, Debug, Default)]
pub struct Env {
    /// The folder holding cargo and rustup.
    pub cargo_bin: PathBuf,
    /// RUSTUP_HOME and CARGO_HOME of a Rust the builder installed.
    pub rust_homes: Option<(PathBuf, PathBuf)>,
    pub java_home: Option<PathBuf>,
    pub bash: Option<PathBuf>,
}

impl Env {
    pub fn cmd(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = proc::command(program);
        let mut paths = vec![self.cargo_bin.clone()];
        if let Some(java) = &self.java_home {
            paths.push(java.join("bin"));
            cmd.env("JAVA_HOME", java);
            cmd.env("SOULSHALE_JAVA_HOME", java);
        }
        if let Some(bash) = &self.bash
            && let Some(dir) = bash.parent()
        {
            paths.push(dir.to_path_buf());
            // Git for Windows: its tools (curl, sha256sum, ...) are in usr/bin next to bin/.
            if let Some(root) = dir.parent() {
                paths.push(root.join("usr").join("bin"));
            }
        }
        if let Some(path) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&path));
        }
        if let Ok(joined) = std::env::join_paths(paths) {
            cmd.env("PATH", joined);
        }
        if let Some((rustup, cargo)) = &self.rust_homes {
            cmd.env("RUSTUP_HOME", rustup).env("CARGO_HOME", cargo);
        }
        cmd
    }

    pub fn tool(&self, name: &str) -> PathBuf {
        self.cargo_bin.join(exe(name))
    }
}

pub fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

/// The Rust target triple of this machine.
pub fn host_triple() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", _) => "x86_64-apple-darwin",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("windows", _) => "x86_64-pc-windows-msvc",
        _ => "x86_64-unknown-linux-gnu",
    }
}

// --- Rust ------------------------------------------------------------------------------------

/// rustup: the builder's own, one on the PATH or in ~/.cargo/bin, else installed.
pub fn rust(rep: &Reporter, base: &Path) -> StepResult<Env> {
    rep.tool(RUST, "checking", St::Run);
    let own_rustup = base.join("rust").join("rustup");
    let own_cargo = base.join("rust").join("cargo");
    let own_bin = own_cargo.join("bin");
    if own_bin.join(exe("rustup")).is_file() {
        return Ok(Env {
            cargo_bin: own_bin,
            rust_homes: Some((own_rustup, own_cargo)),
            ..Env::default()
        });
    }
    let home_bin = dirs::home_dir().map(|h| h.join(".cargo").join("bin"));
    let found = proc::which("rustup")
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .or_else(|| home_bin.filter(|b| b.join(exe("rustup")).is_file()));
    if let Some(bin) = found {
        rep.log(&format!("using rustup in {}", bin.display()));
        return Ok(Env {
            cargo_bin: bin,
            ..Env::default()
        });
    }
    let triple = host_triple();
    let url = format!(
        "https://static.rust-lang.org/rustup/dist/{triple}/{}",
        exe("rustup-init")
    );
    let sums = net::get_text(&format!("{url}.sha256"))?;
    let sha = sums
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_owned();
    let init = base.join("downloads").join(exe("rustup-init"));
    net::download(rep, &url, &init, Some(&sha), |p| {
        rep.tool(RUST, &format!("downloading rustup · {p}"), St::Run)
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&init, std::fs::Permissions::from_mode(0o755));
    }
    rep.tool(RUST, "installing rustup", St::Run);
    let mut cmd = proc::command(&init);
    cmd.args([
        "-y",
        "--no-modify-path",
        "--profile",
        "minimal",
        "--default-toolchain",
        "none",
    ])
    .env("RUSTUP_HOME", &own_rustup)
    .env("CARGO_HOME", &own_cargo);
    proc::run(rep, cmd, "rustup-init", |_, _| true).map_err(|e| {
        proc::tool_failure(
            e,
            "Rust could not be installed",
            &["Try again; check your internet connection"],
        )
    })?;
    Ok(Env {
        cargo_bin: own_bin,
        rust_homes: Some((own_rustup, own_cargo)),
        ..Env::default()
    })
}

/// The toolchain a source folder pins (rust-toolchain.toml), installed if missing.
pub fn toolchain(rep: &Reporter, env: &Env, src: &Path) -> StepResult<()> {
    let channel = std::fs::read_to_string(src.join("rust-toolchain.toml"))
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.trim().strip_prefix("channel").map(str::to_owned))
        })
        .map(|v| {
            v.trim_matches(|c: char| c == '=' || c == '"' || c.is_whitespace())
                .to_owned()
        })
        .unwrap_or_default();
    let name = if channel.is_empty() {
        "toolchain".to_owned()
    } else {
        format!("Rust {channel}")
    };
    rep.tool(RUST, &format!("{name} · checking"), St::Run);
    let mut cmd = env.cmd(env.tool("rustup"));
    cmd.args(["toolchain", "install", "--profile", "minimal"])
        .current_dir(src);
    let mut installing = false;
    proc::run(rep, cmd, "rustup", |_, line| {
        let l = line.trim();
        if l.starts_with("info: downloading")
            || l.starts_with("info: installing")
            || l.contains("MiB /")
        {
            installing = true;
            let what = l.trim_start_matches("info: ");
            rep.tool(RUST, &format!("{name} · {what}"), St::Run);
        }
        false
    })
    .map_err(|e| {
        proc::tool_failure(
            e,
            "The Rust toolchain could not be installed",
            &["Check your internet connection", "Then click Build again"],
        )
    })?;
    let detail = if installing {
        format!("{name} installed")
    } else {
        format!("{name} ready")
    };
    rep.tool(RUST, &detail, St::Done);
    Ok(())
}

// --- C compiler and linker -------------------------------------------------------------------

pub fn c_toolchain(rep: &Reporter, base: &Path) -> StepResult<()> {
    rep.tool(CC, "checking", St::Run);
    if cfg!(target_os = "linux") {
        let missing: Vec<&str> = ["cc", "make"]
            .into_iter()
            .filter(|t| proc::which(t).is_none())
            .collect();
        if !missing.is_empty() {
            rep.tool(CC, "missing", St::Fail);
            return Err(Failure::new(
                "A C compiler is missing",
                format!(
                    "Building needs {} (installing them needs administrator rights).",
                    missing.join(" and ")
                ),
                &[
                    "Debian/Ubuntu: sudo apt install build-essential",
                    "Fedora: sudo dnf install gcc make · Arch: sudo pacman -S base-devel",
                    "Then click Build again",
                ],
            )
            .into());
        }
        let version = proc::output_line(Path::new("cc"), &["--version"]).unwrap_or_default();
        rep.tool(CC, &first_words(&version, 3), St::Done);
    } else if cfg!(target_os = "macos") {
        if proc::output_line(Path::new("xcode-select"), &["-p"]).is_none() {
            let _ = proc::command("xcode-select").arg("--install").spawn();
            rep.tool(CC, "missing", St::Fail);
            return Err(Failure::new(
                "Apple's command line tools are missing",
                "Building needs the Xcode Command Line Tools. Their installer was just opened.",
                &[
                    "Confirm the installation in the window that opened (takes a few minutes)",
                    "Then click Build again",
                ],
            )
            .into());
        }
        rep.tool(CC, "Xcode Command Line Tools", St::Done);
    } else {
        windows_build_tools(rep, base)?;
    }
    Ok(())
}

fn first_words(s: &str, n: usize) -> String {
    s.split_whitespace().take(n).collect::<Vec<_>>().join(" ")
}

fn vswhere_finds_vc() -> bool {
    let Some(pf) = std::env::var_os("ProgramFiles(x86)") else {
        return false;
    };
    let vswhere = PathBuf::from(pf)
        .join("Microsoft Visual Studio")
        .join("Installer")
        .join("vswhere.exe");
    proc::output_line(
        &vswhere,
        &[
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ],
    )
    .is_some_and(|p| !p.is_empty())
}

/// Windows: the C++ build tools of Visual Studio (the linker Rust uses), installed with one
/// confirmation of the administrator prompt if missing.
fn windows_build_tools(rep: &Reporter, base: &Path) -> StepResult<()> {
    if vswhere_finds_vc() {
        rep.tool(CC, "Visual Studio C++ build tools", St::Done);
        return Ok(());
    }
    let url = "https://aka.ms/vs/17/release/vs_BuildTools.exe";
    let setup = base.join("downloads").join("vs_BuildTools.exe");
    net::download(rep, url, &setup, None, |p| {
        rep.tool(CC, &format!("downloading build tools · {p}"), St::Run)
    })?;
    rep.tool(
        CC,
        "installing C++ build tools · confirm the admin prompt",
        St::Run,
    );
    let mut cmd = proc::command(&setup);
    cmd.args([
        "--passive",
        "--wait",
        "--norestart",
        "--add",
        "Microsoft.VisualStudio.Workload.VCTools",
        "--includeRecommended",
    ]);
    let ran = proc::run(rep, cmd, "the Visual Studio installer", |_, _| true);
    if let Err(proc::RunError::Cancelled) = ran {
        return Err(StepError::Cancelled);
    }
    if !vswhere_finds_vc() {
        rep.tool(CC, "missing", St::Fail);
        return Err(Failure::new(
            "The C++ build tools are missing",
            "Rust needs the linker of the Visual Studio C++ build tools; installing them did not finish.",
            &[
                "Click Build again and confirm the administrator prompt",
                "Or install \"Desktop development with C++\" with the Visual Studio Build Tools yourself",
            ],
        )
        .into());
    }
    rep.tool(CC, "Visual Studio C++ build tools installed", St::Done);
    Ok(())
}

// --- Java ------------------------------------------------------------------------------------

fn javac_release(home: &Path) -> Option<u32> {
    let line = proc::output_line(&home.join("bin").join(exe("javac")), &["-version"])?;
    line.split_whitespace()
        .nth(1)?
        .split(['.', '-', '+'])
        .next()?
        .parse()
        .ok()
}

/// A JDK of `release` or newer: JAVA_HOME, the builder's own, else Eclipse Temurin installed.
pub fn java(rep: &Reporter, base: &Path, release: u32) -> StepResult<PathBuf> {
    rep.tool(JAVA, "checking", St::Run);
    if let Some(home) = std::env::var_os("JAVA_HOME").map(PathBuf::from)
        && javac_release(&home).is_some_and(|r| r >= release)
    {
        rep.tool(JAVA, &format!("JDK in {}", home.display()), St::Done);
        return Ok(home);
    }
    let dir = base.join("jdk").join(release.to_string());
    let home_of = |dir: &Path| {
        let top = crate::fsx::single_child(dir);
        let mac = top.join("Contents").join("Home");
        if mac.is_dir() { mac } else { top }
    };
    if javac_release(&home_of(&dir)).is_some_and(|r| r >= release) {
        rep.tool(JAVA, &format!("Java {release} (Temurin)"), St::Done);
        return Ok(home_of(&dir));
    }
    let os = match std::env::consts::OS {
        "macos" => "mac",
        "windows" => "windows",
        _ => "linux",
    };
    let arch = if std::env::consts::ARCH == "aarch64" {
        "aarch64"
    } else {
        "x64"
    };
    let api = format!(
        "https://api.adoptium.net/v3/assets/latest/{release}/hotspot?architecture={arch}&image_type=jdk&os={os}&vendor=eclipse"
    );
    let list: serde_json::Value = serde_json::from_str(&net::get_text(&api)?).unwrap_or_default();
    let pkg = &list[0]["binary"]["package"];
    let (Some(link), Some(sum), Some(name)) = (
        pkg["link"].as_str(),
        pkg["checksum"].as_str(),
        pkg["name"].as_str(),
    ) else {
        return Err(Failure::new(
            format!("No Java {release} download found"),
            "Adoptium lists no JDK for this machine.",
            &[
                "Install a JDK yourself and set JAVA_HOME",
                "Or build without the Bukkit layer",
            ],
        )
        .into());
    };
    let archive = base.join("downloads").join(name);
    let label = format!("Java {release} (Temurin)");
    net::download(rep, link, &archive, Some(sum), |p| {
        rep.tool(JAVA, &format!("{label} · downloading {p}"), St::Run)
    })?;
    rep.tool(JAVA, &format!("{label} · unpacking"), St::Run);
    crate::fsx::unpack(&archive, &dir)?;
    let _ = std::fs::remove_file(&archive);
    let home = home_of(&dir);
    if javac_release(&home).is_none() {
        return Err(Failure::new(
            "Java could not be installed",
            format!("No javac in {}", home.display()),
            &["Click Build again"],
        )
        .into());
    }
    rep.tool(JAVA, &format!("{label} installed"), St::Done);
    Ok(home)
}

// --- bash ------------------------------------------------------------------------------------

/// Git for Windows' portable edition (bash, curl, sha256sum), pinned by version and checksum.
const PORTABLE_GIT_URL: &str = "https://github.com/git-for-windows/git/releases/download/v2.56.1.windows.2/PortableGit-2.56.1.2-64-bit.7z.exe";
const PORTABLE_GIT_SHA256: &str =
    "61c3b2828a05e801c8b0f70abfd6df3d8af8c25dfd117d96aadb28f6f326f391";

/// bash for the layer's build script: the system's (Git for Windows' on Windows), else on
/// Windows the portable Git installed into the builder's folder.
pub fn bash(rep: &Reporter, base: &Path) -> StepResult<PathBuf> {
    rep.tool(BASH, "checking", St::Run);
    if !cfg!(windows) {
        let Some(bash) = proc::which("bash") else {
            return Err(Failure::new(
                "bash is missing",
                "The layer's build script needs bash.",
                &[
                    "Install bash with your package manager",
                    "Or build without the Bukkit layer",
                ],
            )
            .into());
        };
        for tool in ["curl", "sha256sum", "sha1sum"] {
            if proc::which(tool).is_none() {
                return Err(Failure::new(
                    format!("{tool} is missing"),
                    format!("The layer's build script needs {tool}."),
                    &["macOS: brew install coreutils curl · Linux: install it with your package manager", "Or build without the Bukkit layer"],
                )
                .into());
            }
        }
        rep.tool(BASH, "found", St::Done);
        return Ok(bash);
    }
    let candidates = [
        std::env::var_os("ProgramFiles")
            .map(|p| PathBuf::from(p).join("Git").join("bin").join("bash.exe")),
        proc::which("git")
            .and_then(|g| g.parent()?.parent().map(|r| r.join("bin").join("bash.exe"))),
        Some(base.join("git").join("bin").join("bash.exe")),
    ];
    if let Some(found) = candidates.into_iter().flatten().find(|p| p.is_file()) {
        rep.tool(BASH, "Git Bash", St::Done);
        return Ok(found);
    }
    let dir = portable_git(rep, base, BASH)?;
    let bash = dir.join("bin").join("bash.exe");
    if !bash.is_file() {
        return Err(Failure::new(
            "bash could not be installed",
            format!("{} is missing", bash.display()),
            &["Click Build again"],
        )
        .into());
    }
    Ok(bash)
}

/// Git for fetching a fork: this machine's, else on Windows the portable Git installed into
/// the builder's folder.
pub fn git(rep: &Reporter, base: &Path) -> StepResult<PathBuf> {
    rep.tool(GIT, "checking", St::Run);
    if let Some(found) = crate::repo::git_path(base) {
        rep.tool(GIT, "found", St::Done);
        return Ok(found);
    }
    if !cfg!(windows) {
        return Err(Failure::new(
            "Git is missing",
            "Repositories other than the official ones are fetched with Git.",
            &[
                "Linux: install git with your package manager · macOS: xcode-select --install",
                "Or reset the repository to the official one in Settings",
            ],
        )
        .into());
    }
    let git = portable_git(rep, base, GIT)?.join("cmd").join("git.exe");
    if !git.is_file() {
        return Err(Failure::new(
            "Git could not be installed",
            format!("{} is missing", git.display()),
            &["Click Build again"],
        )
        .into());
    }
    Ok(git)
}

/// The portable Git for Windows (bash and git) in the builder's folder, installed if missing;
/// returns its folder.
fn portable_git(rep: &Reporter, base: &Path, tool: &str) -> StepResult<PathBuf> {
    let dir = base.join("git");
    if dir.join("cmd").join("git.exe").is_file() {
        rep.tool(tool, "Portable Git", St::Done);
        return Ok(dir);
    }
    let setup = base.join("downloads").join("PortableGit.7z.exe");
    net::download(
        rep,
        PORTABLE_GIT_URL,
        &setup,
        Some(PORTABLE_GIT_SHA256),
        |p| rep.tool(tool, &format!("Portable Git · downloading {p}"), St::Run),
    )?;
    rep.tool(tool, "Portable Git · unpacking", St::Run);
    let mut cmd = proc::command(&setup);
    cmd.arg(format!("-o{}", dir.display())).arg("-y");
    proc::run(rep, cmd, "the Portable Git installer", |kind, _| {
        kind == Stream::Out
    })
    .map_err(|e| proc::tool_failure(e, "Git could not be installed", &["Click Build again"]))?;
    let _ = std::fs::remove_file(&setup);
    rep.tool(tool, "Portable Git installed", St::Done);
    Ok(dir)
}
