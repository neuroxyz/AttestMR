//! Docker/Podman-backed sandbox.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use attestmr_core::config::SandboxConfig;
use attestmr_core::Redactor;
use tokio::process::Command;

use crate::capture::capture;
use crate::error::SandboxError;
use crate::runtime::{self, RuntimeInfo};
use crate::spec::{Mount, Network, Output, SandboxSpec};
use crate::Sandbox;

const PROXY_PORT: u16 = 3128;

/// How to start the egress proxy container for registry-access steps.
#[derive(Debug, Clone)]
pub struct ProxySetup {
    pub image: String,
    /// Command that starts the proxy; `--listen` and `--allow` are appended.
    pub command: Vec<String>,
    pub mounts: Vec<Mount>,
}

impl ProxySetup {
    pub fn from_image(image: String) -> Self {
        Self {
            image,
            command: vec!["attestmr".into(), "sandbox-proxy".into()],
            mounts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ContainerSandbox {
    runtime: RuntimeInfo,
    proxy: Option<ProxySetup>,
    redactor: Option<Redactor>,
    /// Where install runs keep their package caches between runs.
    dependency_cache: Option<std::path::PathBuf>,
}

impl ContainerSandbox {
    pub async fn from_config(
        config: &SandboxConfig,
        redactor: Redactor,
    ) -> Result<Self, SandboxError> {
        let runtime = runtime::detect(config.runtime).await?;
        Ok(Self {
            runtime,
            proxy: config
                .egress_proxy_image
                .clone()
                .map(ProxySetup::from_image),
            redactor: Some(redactor),
            dependency_cache: None,
        })
    }

    pub fn new(runtime: RuntimeInfo) -> Self {
        Self {
            runtime,
            proxy: None,
            redactor: None,
            dependency_cache: None,
        }
    }

    pub fn with_dependency_cache(mut self, dir: std::path::PathBuf) -> Self {
        self.dependency_cache = Some(dir);
        self
    }

    pub fn with_proxy(mut self, proxy: ProxySetup) -> Self {
        self.proxy = Some(proxy);
        self
    }

    pub fn with_redactor(mut self, redactor: Redactor) -> Self {
        self.redactor = Some(redactor);
        self
    }

    pub fn runtime(&self) -> &RuntimeInfo {
        &self.runtime
    }

    fn cli(&self) -> Command {
        let mut c = Command::new(&self.runtime.binary);
        c.stdin(Stdio::null());
        c
    }

    async fn cli_ok(&self, args: &[&str]) -> Result<String, SandboxError> {
        let out = self.cli().args(args).output().await?;
        if !out.status.success() {
            return Err(SandboxError::Spawn {
                what: format!(
                    "{} {}",
                    self.runtime.binary.display(),
                    args.first().unwrap_or(&"")
                ),
                message: String::from_utf8_lossy(&out.stderr)
                    .trim()
                    .chars()
                    .take(500)
                    .collect(),
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Internal network plus proxy container; returns the proxy URL.
    async fn start_egress(
        &self,
        id: &str,
        hosts: &[String],
        cleanup: &mut Cleanup,
    ) -> Result<String, SandboxError> {
        let proxy = self.proxy.as_ref().ok_or(SandboxError::NoProxyImage)?;
        // The proxy would forward to these hosts; while air-gapped they must be internal.
        for h in hosts {
            attestmr_core::privacy::check_host(h).map_err(SandboxError::InvalidSpec)?;
        }
        let network = format!("pg-net-{id}");
        let proxy_name = format!("pg-proxy-{id}");
        self.cli_ok(&["network", "create", "--internal", &network])
            .await?;
        cleanup.networks.push(network.clone());

        let mut args: Vec<String> = [
            "run",
            "-d",
            "--rm",
            "--name",
            &proxy_name,
            "--network",
            "bridge",
            "--read-only",
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--user",
            "65534:65534",
            "--memory",
            "128m",
            "--pids-limit",
            "128",
        ]
        .map(String::from)
        .to_vec();
        for m in &proxy.mounts {
            args.push("--mount".into());
            let mut s = format!(
                "type=bind,source={},target={}",
                m.host.display(),
                m.container
            );
            if m.read_only {
                s.push_str(",readonly");
            }
            args.push(s);
        }
        // Set the entrypoint explicitly: images often have their own (the
        // attestmr image's is `attestmr`), which would otherwise prefix the command.
        let (program, rest) = proxy
            .command
            .split_first()
            .ok_or_else(|| SandboxError::InvalidSpec("empty egress proxy command".into()))?;
        args.extend(["--entrypoint".into(), program.clone()]);
        args.push(proxy.image.clone());
        args.extend(rest.iter().cloned());
        args.extend([
            "--listen".into(),
            format!("0.0.0.0:{PROXY_PORT}"),
            "--allow".into(),
            hosts.join(","),
        ]);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.cli_ok(&refs).await?;
        cleanup.containers.push(proxy_name.clone());
        self.cli_ok(&["network", "connect", &network, &proxy_name])
            .await?;

        // Wait for the listening line rather than racing the proxy's startup.
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let logs = self.cli().args(["logs", &proxy_name]).output().await?;
            if String::from_utf8_lossy(&logs.stdout).contains("listening") {
                break;
            }
            if Instant::now() > deadline {
                return Err(SandboxError::Spawn {
                    what: "egress proxy".into(),
                    message: String::from_utf8_lossy(&logs.stderr)
                        .chars()
                        .take(500)
                        .collect(),
                });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(format!("http://{proxy_name}:{PROXY_PORT}"))
    }
}

impl ContainerSandbox {
    /// Internal network plus the service container on it; returns the network.
    /// The container engine's own API socket, for the Docker proxy.
    async fn engine_socket(&self) -> std::path::PathBuf {
        if let Some(p) = std::env::var("DOCKER_HOST")
            .ok()
            .and_then(|h| h.strip_prefix("unix://").map(String::from))
        {
            return p.into();
        }
        let args: &[&str] = match self.runtime.kind {
            runtime::RuntimeKind::Docker => &[
                "context",
                "inspect",
                "--format",
                "{{.Endpoints.docker.Host}}",
            ],
            runtime::RuntimeKind::Podman => &["info", "--format", "{{.Host.RemoteSocket.Path}}"],
        };
        let found = self
            .cli()
            .args(args)
            .output()
            .await
            .ok()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .trim_start_matches("unix://")
                    .to_owned()
            })
            .filter(|p| !p.is_empty());
        found.map_or_else(|| "/var/run/docker.sock".into(), Into::into)
    }

    async fn start_services(
        &self,
        id: &str,
        spec: &SandboxSpec,
        services: &[&crate::spec::ServiceSpec],
        cleanup: &mut Cleanup,
    ) -> Result<String, SandboxError> {
        use crate::spec::ServiceKind;
        let network = format!("pg-net-{id}");
        // --internal: no route out; only these containers see each other.
        self.cli_ok(&["network", "create", "--internal", &network])
            .await?;
        cleanup.networks.push(network.clone());
        let shared = matches!(spec.network, Network::SharedLocalhost(_));
        // One idle container holds the network namespace and every alias;
        // the services and the main container join it, so `localhost` is
        // the same place for all of them.
        let joined = if shared {
            let anchor = format!("pg-pod-{id}");
            let mut args: Vec<String> = [
                "run",
                "-d",
                "--rm",
                "--init",
                "--name",
                &anchor,
                "--network",
                &network,
                "--read-only",
                "--cap-drop",
                "ALL",
                "--security-opt",
                "no-new-privileges",
                "--user",
                "65534:65534",
                "--memory",
                "32m",
                "--pids-limit",
                "8",
            ]
            .map(String::from)
            .to_vec();
            for svc in services {
                args.extend(["--network-alias".into(), svc.alias.clone()]);
            }
            args.extend([
                "--entrypoint".into(),
                String::new(),
                spec.image.clone(),
                "tail".into(),
                "-f".into(),
                "/dev/null".into(),
            ]);
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            cleanup.containers.push(anchor.clone());
            self.cli_ok(&refs).await?;
            format!("container:{anchor}")
        } else {
            network.clone()
        };
        // Dependencies first, and ready, before the application starts: a
        // service that checks its database at startup exits otherwise.
        for phase in [ServiceKind::Dependency, ServiceKind::App] {
            for (i, svc) in services.iter().enumerate() {
                if svc.kind != phase {
                    continue;
                }
                let name = service_name(id, i);
                let mut env = svc.env.clone();
                if svc.kind == ServiceKind::App {
                    env.entry("HOME".into()).or_insert_with(|| "/tmp".into());
                }
                let mut env_file = tempfile::Builder::new().prefix("pg-env-").tempfile()?;
                for (k, v) in &env {
                    writeln!(env_file, "{k}={v}")?;
                }
                env_file.flush()?;
                let mut args = match svc.kind {
                    ServiceKind::Dependency => {
                        runtime::dependency_args(spec, svc, &name, env_file.path(), &joined)
                    }
                    ServiceKind::App => {
                        let service = SandboxSpec {
                            image: svc.image.clone(),
                            command: svc.command.clone(),
                            env,
                            network: Network::Off,
                            ..spec.clone()
                        };
                        let user = match &svc.user {
                            Some(u) => u.clone(),
                            None => runtime::container_user(&spec.workdir)?,
                        };
                        let mut args = runtime::run_args(
                            &self.runtime,
                            &service,
                            &name,
                            &user,
                            env_file.path(),
                            &joined,
                        );
                        // Detached, and known on the network by its alias.
                        args.insert(1, "-d".into());
                        if let Some(i) = args.iter().position(|a| a == "--network") {
                            args.insert(i + 2, "--network-alias".into());
                            args.insert(i + 3, svc.alias.clone());
                        }
                        args
                    }
                };
                // The anchor carries the aliases; a joined container cannot.
                if shared {
                    if let Some(i) = args.iter().position(|a| a == "--network-alias") {
                        args.drain(i..i + 2);
                    }
                }
                let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                cleanup.containers.push(name);
                self.cli_ok(&refs).await?;
                // The runtime reads the env file at start; it can go now.
                drop(env_file);
            }
            // Each must accept connections before what depends on it starts, or
            // the first test fails for a reason that has nothing to do with it.
            for (i, svc) in services.iter().enumerate() {
                let Some(ready) = svc.ready.as_ref().filter(|_| svc.kind == phase) else {
                    continue;
                };
                let name = service_name(id, i);
                let deadline = Instant::now() + Duration::from_secs(180);
                loop {
                    let ok = self
                        .cli()
                        .args(["exec", &name, "sh", "-c", ready])
                        .output()
                        .await
                        .is_ok_and(|o| o.status.success());
                    if ok {
                        break;
                    }
                    if Instant::now() > deadline {
                        let logs = self
                            .cli()
                            .args(["logs", "--tail", "30", &name])
                            .output()
                            .await;
                        let tail = logs
                            .map(|l| {
                                format!(
                                    "{}{}",
                                    String::from_utf8_lossy(&l.stdout),
                                    String::from_utf8_lossy(&l.stderr)
                                )
                            })
                            .unwrap_or_default();
                        return Err(SandboxError::InvalidSpec(format!(
                            "service `{}` did not become ready within 180 s{}: {}",
                            svc.alias,
                            if shared {
                                " (with shared localhost, check that no two services use the same port)"
                            } else {
                                ""
                            },
                            tail.lines().rev().take(8).collect::<Vec<_>>().join(" | ")
                        )));
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
        }
        Ok(joined)
    }
}

fn service_name(id: &str, i: usize) -> String {
    if i == 0 {
        format!("pg-svc-{id}")
    } else {
        format!("pg-svc-{id}-{i}")
    }
}

/// Removes containers and networks even if the run future is dropped mid-way,
/// e.g. when the pipeline is cancelled or the process is shutting down.
struct Cleanup {
    binary: PathBuf,
    containers: Vec<String>,
    networks: Vec<String>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        // Newest first: the shared-localhost anchor goes after the
        // containers that joined it.
        for c in self.containers.iter().rev() {
            // -v: database images declare volumes; without it every service
            // container leaves its data volume behind.
            let _ = std::process::Command::new(&self.binary)
                .args(["rm", "-f", "-v", c])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        for n in &self.networks {
            let _ = std::process::Command::new(&self.binary)
                .args(["network", "rm", n])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[async_trait]
impl Sandbox for ContainerSandbox {
    async fn run(&self, spec: &SandboxSpec) -> Result<Output, SandboxError> {
        // Only install runs (registry access) read or fill the cache.
        let cache = match (&self.dependency_cache, &spec.network) {
            (Some(root), Network::Registries(_)) => {
                crate::dep_cache::key(&spec.workdir, &spec.image, &spec.command)
                    .map(|k| (root.clone(), k))
            }
            _ => None,
        };
        if let Some((root, k)) = &cache {
            if crate::dep_cache::restore(root, k, &spec.workdir) {
                tracing::info!(key = %k, "restored the dependency cache");
            }
        }
        let out = self.run_once(spec).await?;
        if let Some((root, k)) = &cache {
            if out.success() {
                crate::dep_cache::save(root, k, &spec.workdir);
            }
        }
        Ok(out)
    }
}

impl ContainerSandbox {
    async fn run_once(&self, spec: &SandboxSpec) -> Result<Output, SandboxError> {
        spec.validate()?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let name = format!("pg-sbx-{id}");
        let mut cleanup = Cleanup {
            binary: self.runtime.binary.clone(),
            containers: Vec::new(),
            networks: Vec::new(),
        };

        let mut env = spec.env.clone();
        env.entry("HOME".into()).or_insert_with(|| "/tmp".into());
        let network = match &spec.network {
            Network::Off => "none".to_owned(),
            Network::Registries(hosts) => {
                let url = self.start_egress(&id, hosts, &mut cleanup).await?;
                for var in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
                    env.insert(var.into(), url.clone());
                }
                // JVM tools (Maven, Gradle) ignore the proxy variables above.
                let host = format!("pg-proxy-{id}");
                let jvm = format!(
                    "-Dhttp.proxyHost={host} -Dhttp.proxyPort={PROXY_PORT} -Dhttps.proxyHost={host} -Dhttps.proxyPort={PROXY_PORT}"
                );
                let opts = match env.get("JAVA_TOOL_OPTIONS") {
                    Some(existing) => format!("{existing} {jvm}"),
                    None => jvm,
                };
                env.insert("JAVA_TOOL_OPTIONS".into(), opts);
                format!("pg-net-{id}")
            }
            Network::Service(_) | Network::Services(_) | Network::SharedLocalhost(_) => {
                self.start_services(&id, spec, &spec.network.services(), &mut cleanup)
                    .await?
            }
        };

        // Tests that start containers get a filtered Docker API on a socket
        // mounted into this container, never the runtime's own socket.
        let mut spec_with_docker = spec.clone();
        let proxy = match &spec.docker {
            Some(access) => {
                let upstream = self.engine_socket().await;
                let proxy = crate::docker_proxy::DockerProxy::start(
                    upstream,
                    access,
                    &id,
                    &name,
                    &spec.limits,
                )
                .await
                .map_err(SandboxError::from)?;
                for (k, v) in crate::docker_proxy::DockerProxy::env() {
                    env.insert(k.into(), v);
                }
                spec_with_docker.mounts.push(crate::spec::Mount {
                    host: proxy.dir().to_path_buf(),
                    container: crate::docker_proxy::SOCKET_DIR.into(),
                    read_only: false,
                });
                Some(proxy)
            }
            None => None,
        };

        let mut env_file = tempfile::Builder::new().prefix("pg-env-").tempfile()?;
        for (k, v) in &env {
            writeln!(env_file, "{k}={v}")?;
        }
        env_file.flush()?;

        let user = runtime::container_user(&spec.workdir)?;
        let args = runtime::run_args(
            &self.runtime,
            &spec_with_docker,
            &name,
            &user,
            env_file.path(),
            &network,
        );
        cleanup.containers.push(name.clone());

        let started = Instant::now();
        let mut child = self
            .cli()
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| SandboxError::Spawn {
                what: self.runtime.binary.display().to_string(),
                message: e.to_string(),
            })?;
        let stdout = child.stdout.take().ok_or_else(|| SandboxError::Spawn {
            what: "stdout".into(),
            message: "not captured".into(),
        })?;
        let stderr = child.stderr.take().ok_or_else(|| SandboxError::Spawn {
            what: "stderr".into(),
            message: "not captured".into(),
        })?;
        let out_task = tokio::spawn(capture(stdout, spec.output_limit));
        let err_task = tokio::spawn(capture(stderr, spec.output_limit));

        let (status, timed_out) =
            match tokio::time::timeout(spec.limits.timeout, child.wait()).await {
                Ok(status) => (Some(status?), false),
                Err(_) => {
                    // Killing the CLI would leave the container running; kill the container.
                    let _ = self.cli().args(["kill", &name]).output().await;
                    let status = tokio::time::timeout(Duration::from_secs(30), child.wait())
                        .await
                        .ok()
                        .transpose()?;
                    (status, true)
                }
            };
        let duration = started.elapsed();
        let join =
            |r: Result<std::io::Result<crate::capture::Captured>, tokio::task::JoinError>| {
                r.map_err(|e| SandboxError::Io(std::io::Error::other(e)))?
                    .map_err(SandboxError::Io)
            };
        let out = join(out_task.await)?;
        let err = join(err_task.await)?;
        let exit_code = if timed_out {
            None
        } else {
            status.and_then(|s| s.code())
        };

        // 125 is the runtime's own failure (bad image, bad flag), not the command's.
        if exit_code == Some(125) {
            return Err(SandboxError::Spawn {
                what: format!("container {}", spec.image),
                message: err.text.trim().chars().take(1000).collect(),
            });
        }

        let redact = |s: String| match &self.redactor {
            Some(r) => r.redact_str(&s),
            None => s,
        };
        // The service's own output explains most failures of a black-box run.
        let mut stderr = err.text;
        for (i, svc) in spec.network.services().iter().enumerate() {
            let logs = self
                .cli()
                .args(["logs", "--tail", "60", &service_name(&id, i)])
                .output()
                .await;
            if let Ok(l) = logs {
                stderr.push_str(&format!("\n--- {} output ---\n", svc.alias));
                stderr.push_str(&String::from_utf8_lossy(&l.stdout));
                stderr.push_str(&String::from_utf8_lossy(&l.stderr));
            }
        }
        if let Some(p) = proxy {
            p.shutdown(&self.runtime.binary).await;
        }
        Ok(Output {
            exit_code,
            stdout: redact(out.text),
            stderr: redact(stderr),
            stdout_truncated: out.truncated,
            stderr_truncated: err.truncated,
            duration,
            timed_out,
        })
    }
}
