//! Review proofs in the project's own language and test framework: a test
//! file at a path the reviewer chooses, compiled and run with the project's
//! build in its own image, next to its services. A proof that does not
//! compile is a broken proof, not a defect; one that compiles and fails is
//! the defect shown.
//!
//! Each revision is installed and built once, in a checkout kept for the
//! whole review; a proof only adds its file, runs, and removes it again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use attestmr_core::config::{Language, ProjectConfig, SandboxConfig};
use attestmr_sandbox::{Limits, Network, Sandbox, SandboxSpec, ServiceSpec};
use regex::Regex;

use serde::{Deserialize, Serialize};

/// Why a proof run ended the way it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    /// Failed by assertion (or a repro showed its expected signal): the defect.
    Reproduced,
    /// Passed (or a repro did not show its signal): no defect shown.
    NotReproduced,
    ImportError(String),
    SyntaxError(String),
    MissingFixture(String),
    Timeout,
    Other(String),
}

impl RunOutcome {
    pub fn invalid(&self) -> Option<String> {
        match self {
            RunOutcome::ImportError(m) => Some(format!("import error: {m}")),
            RunOutcome::SyntaxError(m) => Some(format!("syntax error: {m}")),
            RunOutcome::MissingFixture(m) => Some(format!("missing fixture: {m}")),
            RunOutcome::Timeout => Some("timed out".into()),
            RunOutcome::Other(m) => Some(format!("failed for another reason: {m}")),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revision {
    Head,
    Base,
}

pub fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_tree(&entry.path(), &to.join(&name))?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), to.join(&name))?;
        }
    }
    Ok(())
}

/// How to compile and run one test file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commands {
    pub compile: String,
    pub run: String,
}

static GO_TEST: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^func (Test\w+)\(").ok());
static CLASS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*(?:public\s+|internal\s+|final\s+|sealed\s+|open\s+)*class\s+(\w+)").ok()
});

fn q(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The nearest file named by `pred` in `path`'s directory or above, within `root`.
fn nearest(root: &Path, path: &str, pred: impl Fn(&str) -> bool) -> Option<String> {
    let mut dir = Path::new(path).parent();
    while let Some(d) = dir {
        if let Ok(rd) = std::fs::read_dir(root.join(d)) {
            let mut names: Vec<String> = rd
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| pred(n))
                .collect();
            names.sort();
            if let Some(n) = names.first() {
                return Some(if d.as_os_str().is_empty() {
                    n.clone()
                } else {
                    format!("{}/{n}", d.display())
                });
            }
        }
        dir = d.parent();
    }
    None
}

/// The project's Maven wrapper when it has one, so the pinned Maven runs.
fn maven(root: &Path) -> &'static str {
    if root.join("mvnw").is_file() {
        "./mvnw"
    } else {
        "mvn"
    }
}

/// Compile and run commands for the test file `path` with content `code`,
/// in a checkout at `root`. `None` when the language has no single-file
/// test runner (C and C++: use a repro script instead).
pub fn commands(language: Language, root: &Path, path: &str, code: &str) -> Option<Commands> {
    let stem = Path::new(path).file_stem()?.to_string_lossy().into_owned();
    let dir = Path::new(path)
        .parent()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    let class = CLASS
        .as_ref()
        .and_then(|r| r.captures(code))
        .map(|c| c[1].to_owned())
        .unwrap_or_else(|| stem.clone());
    let gradle = root.join("build.gradle").is_file() || root.join("build.gradle.kts").is_file();
    Some(match language {
        Language::Java | Language::Kotlin if gradle => Commands {
            compile: "gradle --offline -q testClasses".into(),
            run: format!("gradle --offline test --tests {}", q(&format!("*{class}"))),
        },
        Language::Java | Language::Kotlin => Commands {
            compile: format!("{} -q -B -o test-compile", maven(root)),
            run: format!(
                "{} -B -o surefire:test -Dtest={} -Dsurefire.failIfNoSpecifiedTests=false",
                maven(root),
                q(&class)
            ),
        },
        Language::Go => {
            let names: Vec<String> = GO_TEST
                .as_ref()?
                .captures_iter(code)
                .map(|c| c[1].to_owned())
                .collect();
            if names.is_empty() {
                return None;
            }
            let pkg = format!(
                "./{}",
                if dir.is_empty() {
                    ".".to_owned()
                } else {
                    dir.clone()
                }
            );
            Commands {
                compile: format!("go test -count=1 -run '^$' {}", q(&pkg)),
                run: format!(
                    "go test -count=1 -run {} {}",
                    q(&format!("^({})$", names.join("|"))),
                    q(&pkg)
                ),
            }
        }
        Language::Rust => {
            // An integration test of the crate whose Cargo.toml is nearest.
            let manifest = nearest(root, path, |n| n == "Cargo.toml")?;
            let crate_dir = Path::new(&manifest)
                .parent()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rel = Path::new(path)
                .strip_prefix(&crate_dir)
                .ok()?
                .to_string_lossy()
                .into_owned();
            let tests_dir = rel.strip_prefix("tests/")?;
            let name = Path::new(tests_dir)
                .file_stem()?
                .to_string_lossy()
                .into_owned();
            let m = q(&manifest);
            Commands {
                compile: format!(
                    "cargo test --offline -q --manifest-path {m} --no-run --test {}",
                    q(&name)
                ),
                run: format!(
                    "cargo test --offline -q --manifest-path {m} --test {}",
                    q(&name)
                ),
            }
        }
        Language::Csharp => {
            let proj = nearest(root, path, |n| n.ends_with(".csproj"))?;
            Commands {
                compile: format!("dotnet build -v q {}", q(&proj)),
                run: format!(
                    "dotnet test --no-build -v q {} --filter {}",
                    q(&proj),
                    q(&format!("FullyQualifiedName~{class}"))
                ),
            }
        }
        Language::Php => Commands {
            compile: format!("php -l {}", q(path)),
            run: format!("vendor/bin/phpunit {}", q(path)),
        },
        Language::Ruby => Commands {
            compile: format!("ruby -c {}", q(path)),
            run: if path.ends_with("_spec.rb") {
                format!(
                    "if [ -f Gemfile ]; then bundle exec rspec {p}; else rspec {p}; fi",
                    p = q(path)
                )
            } else {
                format!("ruby -Ilib -Itest {}", q(path))
            },
        },
        Language::Dart => Commands {
            // dart analyze exits 3 on errors; warnings and hints do not stop a test.
            compile: format!("dart analyze {} ; [ $? -lt 3 ]", q(path)),
            run: format!("dart test {}", q(path)),
        },
        Language::Swift => Commands {
            compile: "swift build --build-tests -q".into(),
            run: format!("swift test --skip-build --filter {}", q(&class)),
        },
        _ => return None,
    })
}

/// A test path a reviewer may write to: relative, inside the checkout, not
/// into version control or the sandbox's caches.
pub fn safe_path(p: &str) -> bool {
    let path = Path::new(p);
    !p.is_empty()
        && path.is_relative()
        && path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
        && !p.starts_with(".git")
        && !p.starts_with(".pg-")
}

/// Prepared checkouts of head and base, installed and built once.
pub struct NativeProofs {
    pub language: Language,
    pub image: String,
    pub env: BTreeMap<String, String>,
    pub services: Vec<ServiceSpec>,
    pub shared_localhost: bool,
    /// Images the proof tests may start themselves (Testcontainers).
    pub container_images: Vec<String>,
    pub install: Vec<String>,
    pub build: Vec<String>,
    /// The component's folder in a monorepo; empty for the whole repository.
    pub subdir: String,
    prepared: tokio::sync::Mutex<BTreeMap<bool, Result<PathBuf, String>>>,
    dirs: tempfile::TempDir,
}

impl NativeProofs {
    /// The runner for a repository whose main language is not Python or
    /// TypeScript, whose proofs keep running as pytest or vitest tests.
    pub fn for_project(
        project: &ProjectConfig,
        config: &SandboxConfig,
    ) -> std::io::Result<Option<Self>> {
        match project.languages.first().copied() {
            Some(l)
                if !matches!(
                    l,
                    Language::Python | Language::Typescript | Language::Javascript
                ) =>
            {
                Self::new(project, config, l, "").map(Some)
            }
            _ => Ok(None),
        }
    }

    pub fn new(
        project: &ProjectConfig,
        config: &SandboxConfig,
        language: Language,
        subdir: &str,
    ) -> std::io::Result<Self> {
        let gradle_like = matches!(language, Language::Java | Language::Kotlin);
        let image_lang = if gradle_like
            && project
                .build_commands
                .iter()
                .chain(&project.test_commands)
                .any(|c| c.contains("gradle"))
        {
            Language::Kotlin
        } else {
            language
        };
        let mut env = attestmr_core::languages::sandbox_env(&project.languages);
        env.extend(project.env.clone());
        Ok(Self {
            language,
            image: config.images.get(&image_lang).cloned().unwrap_or_default(),
            env,
            services: attestmr_sandbox::services::resolve(project, None).unwrap_or_default(),
            shared_localhost: project.shared_localhost,
            container_images: project.container_images.clone(),
            install: project.install_commands.clone(),
            build: project.build_commands.clone(),
            subdir: subdir.trim_matches('/').trim_start_matches("./").to_owned(),
            prepared: tokio::sync::Mutex::new(BTreeMap::new()),
            dirs: tempfile::tempdir()?,
        })
    }

    fn spec(
        &self,
        dir: &Path,
        cmd: String,
        network: Network,
        config: &SandboxConfig,
    ) -> SandboxSpec {
        SandboxSpec {
            image: self.image.clone(),
            command: vec!["sh".into(), "-c".into(), cmd],
            workdir: dir.to_path_buf(),
            env: self.env.clone(),
            // Never while installing, when the network is open.
            docker: (!self.container_images.is_empty()
                && !matches!(network, Network::Registries(_)))
            .then(|| attestmr_sandbox::docker_proxy::DockerAccess {
                images: self.container_images.clone(),
            }),
            network,
            limits: Limits::from_config(config),
            output_limit: 64 * 1024,
            mounts: vec![],
        }
    }

    /// The prepared checkout of `revision`, copying, installing and building
    /// it on first use.
    async fn checkout(
        &self,
        source: &Path,
        revision: Revision,
        sandbox: &dyn Sandbox,
        config: &SandboxConfig,
    ) -> Result<PathBuf, String> {
        let head = revision == Revision::Head;
        let mut prepared = self.prepared.lock().await;
        if let Some(r) = prepared.get(&head) {
            return r.clone();
        }
        let dir = self.dirs.path().join(if head { "head" } else { "base" });
        let result = async {
            copy_tree(source, &dir).map_err(|e| e.to_string())?;
            if !self.install.is_empty() {
                let out = sandbox
                    .run(&self.spec(
                        &dir,
                        format!("set -e\n{}", self.install.join("\n")),
                        Network::Registries(config.registries.clone()),
                        config,
                    ))
                    .await
                    .map_err(|e| e.to_string())?;
                if !out.success() {
                    return Err(format!(
                        "installing dependencies failed: {}",
                        tail(&format!("{}\n{}", out.stdout, out.stderr))
                    ));
                }
            }
            if !self.build.is_empty() {
                let out = sandbox
                    .run(&self.spec(
                        &dir,
                        format!("set -e\n{}", self.build.join("\n")),
                        Network::Off,
                        config,
                    ))
                    .await
                    .map_err(|e| e.to_string())?;
                if !out.success() {
                    return Err(format!(
                        "the build failed: {}",
                        tail(&format!("{}\n{}", out.stdout, out.stderr))
                    ));
                }
            }
            if matches!(self.language, Language::Java | Language::Kotlin)
                && dir.join(&self.subdir).join("pom.xml").is_file()
            {
                self.warm_surefire(&dir, sandbox, config).await?;
            }
            Ok(dir.clone())
        }
        .await;
        prepared.insert(head, result.clone());
        result
    }

    /// `cmd` run from the component's folder.
    fn in_dir(&self, cmd: String) -> String {
        if self.subdir.is_empty() {
            cmd
        } else {
            format!("cd {} && {cmd}", q(&self.subdir))
        }
    }

    fn in_folder(&self, c: Commands) -> Commands {
        Commands {
            compile: self.in_dir(c.compile),
            run: self.in_dir(c.run),
        }
    }

    /// Surefire downloads the provider for the project's test framework only
    /// when it runs a test, and proofs run offline. One throwaway test of the
    /// matching framework, run here with registry access, fetches it.
    async fn warm_surefire(
        &self,
        dir: &Path,
        sandbox: &dyn Sandbox,
        config: &SandboxConfig,
    ) -> Result<(), String> {
        let component = dir.join(&self.subdir);
        let pom = std::fs::read_to_string(component.join("pom.xml")).unwrap_or_default();
        let body = if pom.contains("junit-jupiter") || pom.contains("spring-boot-starter-test") {
            "@org.junit.jupiter.api.Test public void warm() {}"
        } else if pom.contains("<artifactId>junit</artifactId>") {
            "@org.junit.Test public void warm() {}"
        } else if pom.contains("testng") {
            "@org.testng.annotations.Test public void warm() {}"
        } else {
            return Ok(());
        };
        let file = component.join("src/test/java/AttestmrWarmupTest.java");
        if let Some(parent) = file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(
            &file,
            format!("public class AttestmrWarmupTest {{ {body} }}\n"),
        )
        .map_err(|e| e.to_string())?;
        let out = sandbox
            .run(&self.spec(
                dir,
                self.in_dir(format!(
                    "{} {mvn} -q -B -s /work/.pg-cache/m2-settings.xml test-compile && {mvn} -q -B -s /work/.pg-cache/m2-settings.xml surefire:test -Dtest=AttestmrWarmupTest -Dsurefire.failIfNoSpecifiedTests=false",
                    attestmr_core::languages::MAVEN_PROXY_SETTINGS,
                    mvn = maven(&component)
                )),
                Network::Registries(config.registries.clone()),
                config,
            ))
            .await;
        let _ = std::fs::remove_file(&file);
        let _ =
            std::fs::remove_file(component.join("target/test-classes/AttestmrWarmupTest.class"));
        match out {
            Ok(o) if o.success() => Ok(()),
            Ok(o) => Err(format!(
                "preparing the test runner failed: {}",
                tail(&format!("{}\n{}", o.stdout, o.stderr))
            )),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Runs the test file `code` at `path` against `revision`.
    pub async fn run_test(
        &self,
        source: &Path,
        revision: Revision,
        path: &str,
        code: &str,
        sandbox: &dyn Sandbox,
        config: &SandboxConfig,
    ) -> RunOutcome {
        if !safe_path(path) {
            return RunOutcome::Other(format!(
                "the proof path {path:?} is not inside the repository"
            ));
        }
        let dir = match self.checkout(source, revision, sandbox, config).await {
            Ok(d) => d,
            Err(e) => return RunOutcome::Other(e),
        };
        // Paths are repository-relative; the component's tools work from its folder.
        let (root, rel) = if self.subdir.is_empty() {
            (dir.clone(), path.to_owned())
        } else {
            match path.strip_prefix(&format!("{}/", self.subdir)) {
                Some(r) => (dir.join(&self.subdir), r.to_owned()),
                None => {
                    return RunOutcome::Other(format!(
                        "{path} is outside the component folder {}",
                        self.subdir
                    ))
                }
            }
        };
        let Some(cmds) = commands(self.language, &root, &rel, code).map(|c| self.in_folder(c))
        else {
            return RunOutcome::Other(format!(
                "no single-test runner for {:?} at {path}: write a ReproScript proof instead",
                self.language
            ));
        };
        // Proofs of one review run one at a time on the shared checkout.
        let _turn = self.prepared.lock().await;
        let file = dir.join(path);
        if file.exists() {
            return RunOutcome::Other(format!("{path} already exists; a proof must be a new file"));
        }
        if let Some(parent) = file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(&file, code).is_err() {
            return RunOutcome::Other("cannot write the proof".into());
        }
        let compiled = sandbox
            .run(&self.spec(&dir, cmds.compile.clone(), Network::Off, config))
            .await;
        let outcome = match compiled {
            Err(e) => RunOutcome::Other(e.to_string()),
            Ok(out) if out.timed_out => RunOutcome::Timeout,
            Ok(out) if !out.success() => {
                RunOutcome::SyntaxError(tail(&format!("{}\n{}", out.stdout, out.stderr)))
            }
            Ok(_) => {
                let network = Network::with_services(self.services.clone(), self.shared_localhost);
                match sandbox
                    .run(&self.spec(&dir, cmds.run.clone(), network, config))
                    .await
                {
                    Err(e) => RunOutcome::Other(e.to_string()),
                    Ok(out) if out.timed_out => RunOutcome::Timeout,
                    Ok(out) => classify(self.language, &out),
                }
            }
        };
        let _ = std::fs::remove_file(&file);
        outcome
    }

    /// Runs a repro script against `revision`, in the prepared checkout.
    pub async fn run_script(
        &self,
        source: &Path,
        revision: Revision,
        command: &str,
        files: &[(String, String)],
        sandbox: &dyn Sandbox,
        config: &SandboxConfig,
    ) -> Result<attestmr_sandbox::Output, RunOutcome> {
        let dir = self
            .checkout(source, revision, sandbox, config)
            .await
            .map_err(RunOutcome::Other)?;
        let _turn = self.prepared.lock().await;
        let mut written = Vec::new();
        for (path, content) in files {
            let p = dir.join(path);
            if !safe_path(path) || p.exists() {
                for w in &written {
                    let _ = std::fs::remove_file(w);
                }
                return Err(RunOutcome::Other(format!(
                    "repro file {path:?} must be a new file inside the repository"
                )));
            }
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&p, content);
            written.push(p);
        }
        let network = Network::with_services(self.services.clone(), self.shared_localhost);
        let out = sandbox
            .run(&self.spec(&dir, command.to_owned(), network, config))
            .await;
        for w in &written {
            let _ = std::fs::remove_file(w);
        }
        out.map_err(|e| RunOutcome::Other(e.to_string()))
    }
}

/// Patterns of a test framework's report saying a test ran and failed.
static FAILED: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"Tests run: \d+, Failures: [1-9]",
        r"Tests run: \d+, Failures: \d+, Errors: [1-9]",
        r"\d+ tests? completed, \d+ failed",
        r"(?m)^--- FAIL: ",
        r"test result: FAILED",
        r"Failed!\s+-\s+Failed:\s+[1-9]",
        r"(?m)^\s*Failed:\s+[1-9]",
        r"(?m)^(FAILURES|ERRORS)!",
        r"\d+ examples?, [1-9]\d* failures?",
        r"\d+ runs, \d+ assertions, [1-9]\d* failures",
        r"\d+ runs, \d+ assertions, \d+ failures, [1-9]\d* errors",
        r"Some tests failed",
        r"with [1-9]\d* failures?",
    ]
    .iter()
    .filter_map(|p| Regex::new(p).ok())
    .collect()
});

/// Errors that say a test used a name the code does not have: in
/// languages checked at run time these arrive as failing tests, which they
/// are not.
static MISSING: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        // Ruby
        r"undefined (?:local variable or )?method [`'](\w+[?!]?)'",
        r"uninitialized constant (?:\w+::)*(\w+)",
        // PHP
        r"Call to undefined (?:method|function) (?:[\w\\]+::)?(\w+)\(\)",
        r#"Class "?(?:[\w\\]*\\)?(\w+)"? not found"#,
        // Dart
        r"The (?:method|getter|function) '(\w+)' isn't defined",
        r"Undefined name '(\w+)'",
        // Kotlin
        r"[Uu]nresolved reference:? '?(\w+)'?",
        // C#
        r"does not contain a definition for '(\w+)'",
        r"The name '(\w+)' does not exist in the current context",
        // Swift
        r"cannot find '(\w+)' in scope",
        r"has no member '(\w+)'",
        // Rust
        r"cannot find (?:function|value) `(\w+)`",
        r"no function or associated item named `(\w+)`",
        // Java, Go
        r"symbol:\s+(?:method|variable|class) (\w+)",
        r"undefined: (\w+)",
    ]
    .iter()
    .filter_map(|p| Regex::new(p).ok())
    .collect()
});

/// The names a failed run says do not exist.
pub fn missing_names(text: &str) -> Vec<String> {
    let mut out: Vec<String> = MISSING
        .iter()
        .flat_map(|r| r.captures_iter(text).map(|c| c[1].to_owned()))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Prefix of the message of a run that failed on missing names.
pub const MISSING_PREFIX: &str = "missing names: ";

/// The outcome of a proof run, from the test framework's report rather than
/// the exit code alone: a build or runner failure must not pass for a
/// failing test, or every broken setup would "prove" a defect.
pub fn classify(_language: Language, out: &attestmr_sandbox::Output) -> RunOutcome {
    let text = format!("{}\n{}", out.stdout, out.stderr);
    let missing = missing_names(&text);
    if out.success() {
        RunOutcome::NotReproduced
    } else if !missing.is_empty() {
        // Failing because a name does not exist is a broken test, not a
        // defect shown; validation decides whether the name is the feature.
        RunOutcome::SyntaxError(format!("{MISSING_PREFIX}{}", missing.join(", ")))
    } else if FAILED.iter().any(|r| r.is_match(&text)) {
        RunOutcome::Reproduced
    } else {
        RunOutcome::Other(format!("the test did not run: {}", tail(&text)))
    }
}

fn tail(s: &str) -> String {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(12)..].join("\n")
}

/// One proof runner per component of a monorepo (or one for the whole
/// repository), chosen by the proof file's path. Components in Python or
/// TypeScript have none: their proofs run as pytest or vitest tests.
pub struct NativeSet {
    entries: Vec<NativeProofs>,
}

impl NativeSet {
    pub fn for_project(
        project: &ProjectConfig,
        config: &SandboxConfig,
    ) -> std::io::Result<Option<Self>> {
        let native = |langs: &[Language]| {
            langs.first().copied().filter(|l| {
                !matches!(
                    l,
                    Language::Python | Language::Typescript | Language::Javascript
                )
            })
        };
        let mut entries = Vec::new();
        for c in &project.components {
            let view = project.component_view(c);
            if let Some(l) = native(&view.languages) {
                entries.push(NativeProofs::new(&view, config, l, &c.path)?);
            }
        }
        if let Some(l) = native(&project.languages) {
            entries.push(NativeProofs::new(project, config, l, "")?);
        }
        Ok((!entries.is_empty()).then_some(Self { entries }))
    }

    /// The runner whose folder holds `path` (the deepest wins).
    pub fn pick(&self, path: &str) -> Option<&NativeProofs> {
        self.entries
            .iter()
            .filter(|n| n.subdir.is_empty() || path.starts_with(&format!("{}/", n.subdir)))
            .max_by_key(|n| n.subdir.len())
    }

    /// The runner for repro scripts: the whole repository's, else the first.
    pub fn default_runner(&self) -> Option<&NativeProofs> {
        self.entries
            .iter()
            .find(|n| n.subdir.is_empty())
            .or_else(|| self.entries.first())
    }

    /// Proof guidance for every language present, with the component folders.
    pub fn guidance(&self) -> Option<String> {
        let mut lines: Vec<String> = Vec::new();
        for n in &self.entries {
            if let Some(g) = guidance(n.language) {
                if n.subdir.is_empty() {
                    lines.push(g.to_owned());
                } else {
                    lines.push(format!(
                        "In {}/: {g} Paths are relative to the repository root.",
                        n.subdir
                    ));
                }
            }
        }
        lines.dedup();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

/// What the reviewers are told about writing proofs in this repository.
pub fn guidance(language: Language) -> Option<&'static str> {
    Some(match language {
        Language::Java => "This repository is Java. A FailingTest is a JUnit test class: give `path` under src/test/java/ in the package of the code (e.g. src/test/java/com/acme/orders/OrderTotalProofTest.java) and the complete file.",
        Language::Kotlin => "This repository is Kotlin. A FailingTest is a JUnit or kotlin.test class: give `path` under src/test/kotlin/ in the package of the code and the complete file.",
        Language::Go => "This repository is Go. A FailingTest is a _test.go file in the package's own directory (e.g. orders/total_proof_test.go) with one or more func TestXxx(t *testing.T); give `path` and the complete file.",
        Language::Rust => "This repository is Rust. A FailingTest is an integration test: give `path` as tests/<name>.rs next to the crate's Cargo.toml, using only the crate's public API.",
        Language::Csharp => "This repository is C#. A FailingTest is a test class in the repository's existing test framework (xUnit, NUnit or MSTest), with `path` inside the test project's directory.",
        Language::Php => "This repository is PHP. A FailingTest is a PHPUnit test class: give `path` under tests/ and the complete file.",
        Language::Ruby => "This repository is Ruby. A FailingTest is an RSpec file (`path` ending in _spec.rb under spec/) or a Minitest file under test/.",
        Language::Dart => "This repository is Dart. A FailingTest is a package:test file: give `path` under test/ ending in _test.dart.",
        Language::Swift => "This repository is Swift. A FailingTest is an XCTest class: give `path` inside an existing Tests/<Target>Tests/ directory.",
        Language::Cpp => "This repository is C or C++. Use a ReproScript proof: files plus a command that builds and runs them and shows the defect.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_on_a_missing_name_is_not_a_failing_test() {
        for (text, name) in [
            ("NoMethodError:\n  undefined method `rebate' for Calc:Class", "rebate"),
            ("Error: Call to undefined method Calc\\Calc::rebate()", "rebate"),
            ("test/calc_test.dart:5:10: Error: The method 'rebate' isn't defined for the type 'Calc'.", "rebate"),
            ("e: CalcTest.kt: (6, 20): Unresolved reference: rebate", "rebate"),
            ("error CS0117: 'Calc' does not contain a definition for 'Rebate'", "Rebate"),
            ("error: cannot find 'rebate' in scope", "rebate"),
            ("error[E0425]: cannot find function `rebate` in crate `calc`", "rebate"),
        ] {
            assert_eq!(missing_names(text), [name], "{text}");
        }
        let out = attestmr_sandbox::Output {
            exit_code: Some(1),
            stdout: "1 example, 1 failure\nNoMethodError: undefined method `rebate' for Calc:Class"
                .into(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            duration: std::time::Duration::ZERO,
            timed_out: false,
        };
        assert_eq!(
            classify(Language::Ruby, &out),
            RunOutcome::SyntaxError(format!("{MISSING_PREFIX}rebate"))
        );
        let failing = attestmr_sandbox::Output {
            stdout: "1 example, 1 failure\nexpected: 180\n     got: 190".into(),
            ..out
        };
        assert_eq!(classify(Language::Ruby, &failing), RunOutcome::Reproduced);
    }

    #[test]
    fn commands_per_language() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::write(r.join("pom.xml"), "<project/>").unwrap();
        let java = commands(
            Language::Java,
            r,
            "src/test/java/com/acme/TotalProofTest.java",
            "package com.acme;\nclass TotalProofTest {}",
        )
        .unwrap();
        assert!(java.run.contains("-Dtest='TotalProofTest'"), "{java:?}");
        let go = commands(
            Language::Go,
            r,
            "orders/total_proof_test.go",
            "package orders\nfunc TestSum(t *testing.T) {}\nfunc TestEmpty(t *testing.T) {}\n",
        )
        .unwrap();
        assert_eq!(
            go.run,
            "go test -count=1 -run '^(TestSum|TestEmpty)$' './orders'"
        );
        assert!(
            commands(Language::Go, r, "x_test.go", "package x").is_none(),
            "no test function"
        );
        std::fs::create_dir_all(r.join("core/tests")).unwrap();
        std::fs::write(r.join("core/Cargo.toml"), "[package]").unwrap();
        let rust = commands(Language::Rust, r, "core/tests/proof.rs", "").unwrap();
        assert!(
            rust.run.contains("--manifest-path 'core/Cargo.toml'")
                && rust.run.contains("--test 'proof'"),
            "{rust:?}"
        );
        assert!(
            commands(Language::Rust, r, "core/src/proof.rs", "").is_none(),
            "not an integration test"
        );
        std::fs::create_dir_all(r.join("Shop.Tests")).unwrap();
        std::fs::write(r.join("Shop.Tests/Shop.Tests.csproj"), "").unwrap();
        let cs = commands(
            Language::Csharp,
            r,
            "Shop.Tests/TotalProof.cs",
            "public class TotalProof {}",
        )
        .unwrap();
        assert!(
            cs.run.contains("'Shop.Tests/Shop.Tests.csproj'")
                && cs.run.contains("FullyQualifiedName~TotalProof"),
            "{cs:?}"
        );
        assert!(commands(Language::Cpp, r, "t.cpp", "").is_none());
        std::fs::write(r.join("build.gradle.kts"), "").unwrap();
        let kt = commands(
            Language::Kotlin,
            r,
            "src/test/kotlin/TotalProofTest.kt",
            "class TotalProofTest",
        )
        .unwrap();
        assert!(kt.run.starts_with("gradle --offline"), "{kt:?}");
    }

    #[test]
    fn proof_paths_stay_inside_the_checkout() {
        assert!(safe_path("src/test/java/A.java"));
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../x",
            ".git/hooks/pre-commit",
            ".pg-cache/x",
        ] {
            assert!(!safe_path(bad), "{bad}");
        }
    }

    fn output(code: i32, text: &str) -> attestmr_sandbox::Output {
        attestmr_sandbox::Output {
            exit_code: Some(code),
            stdout: text.into(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            duration: std::time::Duration::ZERO,
            timed_out: false,
        }
    }

    #[test]
    fn only_a_reported_test_failure_reproduces() {
        let ran_and_failed = [
            "[ERROR] Tests run: 1, Failures: 1, Errors: 0, Skipped: 0",
            "--- FAIL: TestTotalAdds (0.00s)",
            "test result: FAILED. 0 passed; 1 failed",
            "Failed!  - Failed:     1, Passed:     0",
            "FAILURES!\nTests: 1, Assertions: 1, Failures: 1.",
            "1 example, 1 failure",
            "00:01 +0 -1: Some tests failed.",
            "Executed 1 test, with 1 failure (0 unexpected)",
            "3 tests completed, 1 failed",
        ];
        for t in ran_and_failed {
            assert_eq!(
                classify(Language::Java, &output(1, t)),
                RunOutcome::Reproduced,
                "{t}"
            );
        }
        let broken = output(1, "[ERROR] Failed to execute goal ...surefire: The following artifacts could not be resolved");
        assert!(
            matches!(classify(Language::Java, &broken), RunOutcome::Other(ref m) if m.contains("did not run"))
        );
        assert_eq!(
            classify(Language::Go, &output(0, "ok")),
            RunOutcome::NotReproduced
        );
    }

    #[test]
    fn a_monorepo_gets_one_runner_per_compiled_component() {
        use attestmr_core::config::ComponentConfig;
        let comp = |name: &str, path: &str, l: Language| ComponentConfig {
            name: name.into(),
            path: path.into(),
            languages: vec![l],
            install_commands: vec![],
            build_commands: vec![],
            test_commands: vec![],
            lint_commands: vec![],
            serve_command: None,
            serve_port: None,
            cli_command: None,
            coverage_command: None,
            coverage_report: None,
            coverage_format: None,
            env: BTreeMap::new(),
            companion: None,
        };
        let project = ProjectConfig {
            languages: vec![Language::Python],
            components: vec![
                comp("orders", "services/orders", Language::Go),
                comp("billing", "services/billing/", Language::Java),
                comp("web", "web", Language::Typescript),
            ],
            ..ProjectConfig::default()
        };
        let set = NativeSet::for_project(&project, &SandboxConfig::default())
            .unwrap()
            .unwrap();
        assert_eq!(
            set.pick("services/orders/x_test.go").map(|n| n.language),
            Some(Language::Go)
        );
        assert_eq!(
            set.pick("services/billing/src/test/java/A.java")
                .map(|n| n.subdir.as_str()),
            Some("services/billing")
        );
        assert!(
            set.pick("web/src/a.test.ts").is_none(),
            "TypeScript proofs run as vitest"
        );
        assert!(
            set.pick("tools/check.py").is_none(),
            "the Python root runs as pytest"
        );
        let g = set.guidance().unwrap();
        assert!(
            g.contains("In services/orders/: This repository is Go")
                && g.contains("In services/billing/"),
            "{g}"
        );
    }
}
