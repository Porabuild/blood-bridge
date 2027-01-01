//! Builds a Blood module from a Rust host's `build.rs`.
//!
//! ```no_run
//! // In build.rs, inside `main`:
//! blood_bridge_build::Module::new("my_module")
//!     .bindgen(
//!         blood_bridge_build::Bindgen::new("module/schema.json")
//!             .blood_out("module/protocol_gen.blood")
//!             .exports_out("module/exports_gen.blood")
//!             .rust_out("src/protocol_gen.rs"),
//!     )
//!     .build();
//! ```
//!
//! The host then loads the library from the path in `env!("BLOOD_MODULE_MY_MODULE")`:
//!
//! ```ignore
//! let transport = blood_bridge::DynamicTransport::load(env!("BLOOD_MODULE_MY_MODULE"))?;
//! ```
//!
//! That path is inside Cargo's build directory. To ship the host, copy the library next to
//! the executable and load it from there.
//!
//! Relative paths start at the crate's `Cargo.toml`. Environment variables:
//!
//! - `BLOOD`: the Blood compiler, instead of `blood` on `PATH`.
//! - `BLOOD_DB`: read by Blood itself. If it is set, it must be the store of the module's
//!   workspace.
//! - `BLOOD_BINDGEN`: a `blood-bindgen` program, instead of building the one that belongs to
//!   this crate's version.

use std::env;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A failed step, worded for the person running `cargo build`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn io_error(what: &str, path: &Path, e: &io::Error) -> Error {
    Error(format!("cannot {what} {}: {e}", path.display()))
}

/// Code generation to run before the module is built.
///
/// Outputs are written into your source tree, where Blood needs them, and only when their
/// content changes. Commit them.
#[derive(Debug, Clone)]
pub struct Bindgen {
    schema: PathBuf,
    outputs: Vec<(&'static str, PathBuf)>,
}

impl Bindgen {
    /// Generate from the JSON schema at `schema`.
    pub fn new(schema: impl Into<PathBuf>) -> Self {
        Self {
            schema: schema.into(),
            outputs: Vec::new(),
        }
    }

    /// Write the Blood codec here.
    #[must_use]
    pub fn blood_out(self, path: impl Into<PathBuf>) -> Self {
        self.output("--blood-out", path)
    }

    /// Write the `blood_bridge_*` exports here. The schema needs a `module` block.
    #[must_use]
    pub fn exports_out(self, path: impl Into<PathBuf>) -> Self {
        self.output("--exports-out", path)
    }

    /// Write the Rust bindings here.
    #[must_use]
    pub fn rust_out(self, path: impl Into<PathBuf>) -> Self {
        self.output("--rust-out", path)
    }

    fn output(mut self, flag: &'static str, path: impl Into<PathBuf>) -> Self {
        self.outputs.push((flag, path.into()));
        self
    }
}

/// A Blood package to build as a dynamic library.
#[derive(Debug, Clone)]
pub struct Module {
    package: String,
    workspace: PathBuf,
    bindgen: Option<Bindgen>,
}

impl Module {
    /// Build the Blood package called `package`.
    pub fn new(package: impl Into<String>) -> Self {
        Self {
            package: package.into(),
            workspace: PathBuf::from("."),
            bindgen: None,
        }
    }

    /// Folder with `workspace.blood` (default: next to `Cargo.toml`).
    #[must_use]
    pub fn workspace(mut self, dir: impl Into<PathBuf>) -> Self {
        self.workspace = dir.into();
        self
    }

    /// Generate code before building.
    #[must_use]
    pub fn bindgen(mut self, bindgen: Bindgen) -> Self {
        self.bindgen = Some(bindgen);
        self
    }

    /// Build the module, or stop the Cargo build with the reason. Returns the library's path,
    /// which is also in `BLOOD_MODULE_<PACKAGE>` for `env!`.
    pub fn build(self) -> PathBuf {
        match self.try_build() {
            Ok(path) => path,
            Err(e) => {
                for line in e.0.lines() {
                    println!("cargo::error={line}");
                }
                std::process::exit(1);
            }
        }
    }

    /// Like [`Module::build`], returning the error.
    pub fn try_build(self) -> Result<PathBuf, Error> {
        let cargo = CargoEnv::read()?;
        let workspace = cargo.manifest_dir.join(&self.workspace);
        for name in ["BLOOD", "BLOOD_BINDGEN"] {
            println!("cargo::rerun-if-env-changed={name}");
        }
        for path in watched_paths(&workspace, &cargo.out_dir)? {
            println!("cargo::rerun-if-changed={}", path.display());
        }

        if let Some(bindgen) = &self.bindgen {
            let schema = cargo.manifest_dir.join(&bindgen.schema);
            println!("cargo::rerun-if-changed={}", schema.display());
            let mut cmd = Command::new(generator(&cargo)?);
            cmd.arg("generate").arg("--schema").arg(schema);
            for (flag, path) in &bindgen.outputs {
                let path = cargo.manifest_dir.join(path);
                // Restores an output that was deleted by hand.
                println!("cargo::rerun-if-changed={}", path.display());
                cmd.arg(flag).arg(path);
            }
            run(&mut cmd)?;
        }

        if !workspace.join("package.lock").exists() {
            run(blood().args(["pkg", "lock"]).current_dir(&workspace))?;
        }
        run(blood().args(["pkg", "fetch"]).current_dir(&workspace))?;

        let lib = cargo
            .out_dir
            .join(library_name(&self.package, &cargo.target_os));
        let mut cmd = blood();
        cmd.arg("build")
            .arg(&self.package)
            .args(["--emit", "cdylib", "--rt-prefix", "blood_bridge"])
            .arg(if cargo.release { "--release" } else { "--dev" })
            .arg("-o")
            .arg(&lib)
            .current_dir(&workspace);
        if cargo.target != cargo.host {
            cmd.args(["--target", &cargo.target]);
        }
        run(&mut cmd)?;
        println!(
            "cargo::rustc-env={}={}",
            env_name(&self.package),
            lib.display()
        );
        Ok(lib)
    }
}

/// What Cargo tells build scripts.
struct CargoEnv {
    manifest_dir: PathBuf,
    out_dir: PathBuf,
    target: String,
    target_os: String,
    host: String,
    release: bool,
}

impl CargoEnv {
    fn read() -> Result<Self, Error> {
        let var = |name: &str| {
            env::var(name).map_err(|_| Error(format!("{name} is not set; call this from build.rs")))
        };
        Ok(Self {
            manifest_dir: var("CARGO_MANIFEST_DIR")?.into(),
            out_dir: var("OUT_DIR")?.into(),
            target: var("TARGET")?,
            target_os: var("CARGO_CFG_TARGET_OS")?,
            host: var("HOST")?,
            release: var("PROFILE")? == "release",
        })
    }
}

fn blood() -> Command {
    Command::new(env::var_os("BLOOD").unwrap_or_else(|| "blood".into()))
}

/// Run `cmd`, reporting its output if it fails.
fn run(cmd: &mut Command) -> Result<(), Error> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let output = cmd.output().map_err(|e| {
        let hint = if e.kind() == io::ErrorKind::NotFound {
            "\ninstall Blood 0.0.30, or set BLOOD to the compiler's path"
        } else {
            ""
        };
        Error(format!("cannot run `{program}`: {e}{hint}"))
    })?;
    if output.status.success() {
        return Ok(());
    }
    let mut message = format!("`{program}");
    for arg in cmd.get_args() {
        let _ = write!(message, " {}", arg.to_string_lossy());
    }
    let _ = write!(message, "` failed ({})", output.status);
    for stream in [&output.stderr, &output.stdout] {
        let text = String::from_utf8_lossy(stream);
        if !text.trim().is_empty() {
            let _ = write!(message, "\n{}", text.trim_end());
        }
    }
    Err(Error(message))
}

/// `BLOOD_MODULE_<PACKAGE>`, the variable that holds the built library's path.
fn env_name(package: &str) -> String {
    format!(
        "BLOOD_MODULE_{}",
        package.replace(['.', '-'], "_").to_ascii_uppercase()
    )
}

fn library_name(package: &str, target_os: &str) -> String {
    let stem = package.replace(['.', '-'], "_");
    match target_os {
        "windows" => format!("{stem}.dll"),
        "macos" | "ios" => format!("lib{stem}.dylib"),
        _ => format!("lib{stem}.so"),
    }
}

/// Every Blood source and manifest of `workspace`, plus the folders that hold them so that new
/// files are noticed. Folders that contain build output are left out: Cargo watches a folder
/// with everything below it, and would rebuild every time.
fn watched_paths(workspace: &Path, out_dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut found = vec![workspace.join("package.lock")];
    let mut folders = Vec::new();
    let mut output = vec![out_dir.to_path_buf()];
    let mut pending = vec![workspace.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| io_error("read", &dir, &e))?;
        let mut has_blood = false;
        for entry in entries {
            let entry = entry.map_err(|e| io_error("read", &dir, &e))?;
            let path = entry.path();
            // `file_type` does not follow links, so a link cannot make this loop.
            let kind = entry.file_type().map_err(|e| io_error("read", &path, &e))?;
            if kind.is_dir() {
                let skip = entry.file_name().to_string_lossy().starts_with('.')
                    || path.join("CACHEDIR.TAG").exists()
                    || entry.file_name() == "node_modules";
                if skip {
                    output.push(path);
                } else {
                    pending.push(path);
                }
            } else if path.extension() == Some(OsStr::new("blood")) {
                has_blood = true;
                found.push(path);
            }
        }
        if has_blood {
            folders.push(dir);
        }
    }
    folders.retain(|dir| !output.iter().any(|o| o.starts_with(dir)));
    found.extend(folders);
    found.sort();
    Ok(found)
}

/// The `blood-bindgen` to use: `BLOOD_BINDGEN`, or one built from the repository this crate was
/// checked out with, so that the generator and the runtime always match.
fn generator(cargo: &CargoEnv) -> Result<PathBuf, Error> {
    if let Some(path) = env::var_os("BLOOD_BINDGEN") {
        return Ok(path.into());
    }
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../blood");
    if !repository.join("bindgen").is_dir() {
        return Err(Error(format!(
            "the blood-bindgen sources are not at {}; set BLOOD_BINDGEN to a blood-bindgen program",
            repository.display()
        )));
    }
    // Its own workspace: the generator must build even while the module does not, and needs
    // none of the repository's downloaded packages.
    let root = cargo.out_dir.join("blood-bindgen");
    let mut changed = false;
    for package in ["bindgen", "bindgen_cli"] {
        let from = repository.join(package);
        println!("cargo::rerun-if-changed={}", from.display());
        let to = root.join(package);
        fs::create_dir_all(&to).map_err(|e| io_error("create", &to, &e))?;
        let entries = fs::read_dir(&from).map_err(|e| io_error("read", &from, &e))?;
        for entry in entries {
            let path = entry.map_err(|e| io_error("read", &from, &e))?.path();
            if path.extension() == Some(OsStr::new("blood")) {
                let text = fs::read(&path).map_err(|e| io_error("read", &path, &e))?;
                let name = path.file_name().unwrap_or_default();
                changed |= write_if_changed(&to.join(name), &text)?;
            }
        }
    }
    changed |= write_if_changed(
        &root.join("workspace.blood"),
        b"Workspace {\n    toolchain: \"0.0.30\"\n    members: [\"bindgen\", \"bindgen_cli\"]\n}\n",
    )?;
    let exe = root.join(format!("blood-bindgen{}", env::consts::EXE_SUFFIX));
    if changed || !exe.exists() {
        // A failed build must not leave an older generator behind.
        let _ = fs::remove_file(&exe);
        // `BLOOD_DB` names the store of the user's workspace, not of this one.
        run(blood()
            .args(["build", "bindgen_cli.main", "-o"])
            .arg(&exe)
            .env_remove("BLOOD_DB")
            .current_dir(&root))?;
    }
    Ok(exe)
}

/// Returns whether the file had to be written.
fn write_if_changed(path: &Path, content: &[u8]) -> Result<bool, Error> {
    if fs::read(path).is_ok_and(|old| old == content) {
        return Ok(false);
    }
    fs::write(path, content).map_err(|e| io_error("write", path, &e))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_package_and_target() {
        assert_eq!(env_name("counter_demo"), "BLOOD_MODULE_COUNTER_DEMO");
        assert_eq!(env_name("my.app-ui"), "BLOOD_MODULE_MY_APP_UI");
        assert_eq!(library_name("my.app", "windows"), "my_app.dll");
        assert_eq!(library_name("my.app", "macos"), "libmy_app.dylib");
        assert_eq!(library_name("my.app", "linux"), "libmy_app.so");
    }

    #[test]
    fn watches_sources_but_never_build_output() {
        let root = env::temp_dir().join(format!("blood-bridge-build-{}", std::process::id()));
        let file = |path: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        };
        file("workspace.blood");
        file("module/app.blood");
        file("module/notes.txt");
        file("mixed/app.blood");
        file("mixed/host/target/CACHEDIR.TAG");
        file("mixed/host/target/copy.blood");
        file(".blood/store.blood");
        let found = watched_paths(&root, &root.join("target/build/out")).unwrap();
        fs::remove_dir_all(&root).unwrap();
        let names: Vec<_> = found
            .iter()
            .map(|p| {
                p.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        assert_eq!(
            names,
            [
                "mixed/app.blood",
                "module",
                "module/app.blood",
                "package.lock",
                "workspace.blood",
            ]
        );
    }

    #[test]
    fn a_missing_program_says_how_to_fix_it() {
        let err = run(&mut Command::new("blood-that-does-not-exist")).unwrap_err();
        assert!(err.to_string().contains("set BLOOD"), "{err}");
    }

    #[test]
    fn failures_carry_the_command_and_its_output() {
        let err = run(Command::new(env!("CARGO")).arg("no-such-subcommand")).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("no-such-subcommand` failed"), "{text}");
    }
}
