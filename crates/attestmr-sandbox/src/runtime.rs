//! Container runtime detection and `run` argument construction.

use std::path::{Path, PathBuf};

use attestmr_core::config::ContainerRuntime;
use tokio::process::Command;

use crate::error::SandboxError;
use crate::spec::{Mount, SandboxSpec, WORKDIR};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeKind {
    Docker,
    Podman,
}

impl RuntimeKind {
    pub fn binary(self) -> &'static str {
        match self {
            RuntimeKind::Docker => "docker",
            RuntimeKind::Podman => "podman",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeInfo {
    pub kind: RuntimeKind,
    pub binary: PathBuf,
    /// Rootless podman needs `--userns=keep-id` so files written to /work keep the host owner.
    pub rootless_podman: bool,
}

/// Finds a working runtime: the configured one, or docker then podman for `auto`.
pub async fn detect(preference: ContainerRuntime) -> Result<RuntimeInfo, SandboxError> {
    let candidates: &[RuntimeKind] = match preference {
        ContainerRuntime::Auto => &[RuntimeKind::Docker, RuntimeKind::Podman],
        ContainerRuntime::Docker => &[RuntimeKind::Docker],
        ContainerRuntime::Podman => &[RuntimeKind::Podman],
    };
    let mut last_error = None;
    for kind in candidates {
        // `info` talks to the daemon, so it fails when docker is installed but not running.
        let probe = Command::new(kind.binary())
            .args(["info", "--format", "{{json .}}"])
            .stdin(std::process::Stdio::null())
            .output()
            .await;
        match probe {
            Ok(out) if out.status.success() => {
                let rootless_podman = *kind == RuntimeKind::Podman
                    && String::from_utf8_lossy(&out.stdout).contains("\"rootless\":true");
                return Ok(RuntimeInfo {
                    kind: *kind,
                    binary: PathBuf::from(kind.binary()),
                    rootless_podman,
                });
            }
            Ok(out) => {
                last_error = Some(SandboxError::RuntimeUnavailable {
                    runtime: kind.binary().into(),
                    message: String::from_utf8_lossy(&out.stderr)
                        .trim()
                        .chars()
                        .take(500)
                        .collect(),
                })
            }
            Err(_) => {}
        }
    }
    Err(last_error.unwrap_or(SandboxError::NoRuntime))
}

/// The container user: the owner of the worktree, so the agent can write to it,
/// but never root. A root-owned worktree gets `nobody`.
pub fn container_user(workdir: &Path) -> Result<String, SandboxError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(workdir)?;
        if meta.uid() == 0 {
            return Ok("65534:65534".to_owned());
        }
        Ok(format!("{}:{}", meta.uid(), meta.gid()))
    }
    #[cfg(not(unix))]
    {
        let _ = workdir;
        Ok("65534:65534".to_owned())
    }
}

fn bind(m: &Mount) -> String {
    let mut s = format!(
        "type=bind,source={},target={}",
        m.host.display(),
        m.container
    );
    if m.read_only {
        s.push_str(",readonly");
    }
    s
}

/// Arguments for `<runtime> run`. Pure so it can be snapshot-tested.
pub fn run_args(
    rt: &RuntimeInfo,
    spec: &SandboxSpec,
    name: &str,
    user: &str,
    env_file: &Path,
    network: &str,
) -> Vec<String> {
    let l = &spec.limits;
    let mut args: Vec<String> = vec![
        "run".into(),
        "--rm".into(),
        "--name".into(),
        name.into(),
        // An init process forwards signals and reaps zombies, so a timeout kill is clean.
        "--init".into(),
        "--network".into(),
        network.into(),
        "--cpus".into(),
        format!("{}", l.cpus),
        "--memory".into(),
        format!("{}m", l.memory_mb),
        // Same as --memory: no swap, so the memory limit is real.
        "--memory-swap".into(),
        format!("{}m", l.memory_mb),
        "--pids-limit".into(),
        l.pids.to_string(),
        "--read-only".into(),
        "--tmpfs".into(),
        format!("/tmp:rw,nosuid,nodev,size={}m", l.tmpfs_mb),
        "--user".into(),
        user.into(),
        "--cap-drop".into(),
        "ALL".into(),
        "--security-opt".into(),
        "no-new-privileges".into(),
        // Values travel in a 0600 file, not argv, so secrets don't show up in `ps`.
        "--env-file".into(),
        env_file.display().to_string(),
        // --mount fails on a missing source instead of creating it as root, unlike -v.
        "--mount".into(),
        bind(&Mount {
            host: spec.workdir.clone(),
            container: WORKDIR.into(),
            read_only: false,
        }),
        "--workdir".into(),
        WORKDIR.into(),
        // The command given is the whole command: images whose entrypoint is a
        // tool (gitleaks, osv-scanner) would otherwise receive it as arguments.
        "--entrypoint".into(),
        String::new(),
    ];
    if rt.rootless_podman {
        args.push("--userns=keep-id".into());
    }
    for m in &spec.mounts {
        args.push("--mount".into());
        args.push(bind(m));
    }
    args.push(spec.image.clone());
    args.extend(spec.command.iter().cloned());
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{Limits, Network};
    use std::collections::BTreeMap;
    use std::time::Duration;

    #[test]
    fn docker_args_snapshot() {
        let rt = RuntimeInfo {
            kind: RuntimeKind::Docker,
            binary: "docker".into(),
            rootless_podman: false,
        };
        let spec = SandboxSpec {
            image: "python:3.13-slim".into(),
            command: vec!["pytest".into(), "-q".into()],
            workdir: "/home/u/wt".into(),
            env: BTreeMap::new(),
            network: Network::Off,
            limits: Limits {
                cpus: 1.5,
                memory_mb: 2048,
                pids: 256,
                timeout: Duration::from_secs(60),
                tmpfs_mb: 512,
            },
            output_limit: 1000,
            mounts: vec![Mount {
                host: "/data/fixtures".into(),
                container: "/fixtures".into(),
                read_only: true,
            }],
        };
        let args = run_args(
            &rt,
            &spec,
            "pg-sbx-1",
            "1000:1000",
            Path::new("/tmp/env"),
            "none",
        );
        assert_eq!(
            args.join(" "),
            "run --rm --name pg-sbx-1 --init --network none --cpus 1.5 --memory 2048m --memory-swap 2048m \
             --pids-limit 256 --read-only --tmpfs /tmp:rw,nosuid,nodev,size=512m --user 1000:1000 \
             --cap-drop ALL --security-opt no-new-privileges --env-file /tmp/env \
             --mount type=bind,source=/home/u/wt,target=/work --workdir /work --entrypoint  \
             --mount type=bind,source=/data/fixtures,target=/fixtures,readonly python:3.13-slim pytest -q"
        );
    }

    #[test]
    fn rootless_podman_keeps_host_uid() {
        let rt = RuntimeInfo {
            kind: RuntimeKind::Podman,
            binary: "podman".into(),
            rootless_podman: true,
        };
        let spec = SandboxSpec {
            image: "alpine".into(),
            command: vec!["true".into()],
            workdir: "/w".into(),
            env: BTreeMap::new(),
            network: Network::Off,
            limits: Limits {
                cpus: 1.0,
                memory_mb: 64,
                pids: 10,
                timeout: Duration::from_secs(1),
                tmpfs_mb: 8,
            },
            output_limit: 10,
            mounts: vec![],
        };
        let args = run_args(&rt, &spec, "n", "1000:1000", Path::new("/e"), "none");
        assert!(args.contains(&"--userns=keep-id".to_owned()));
    }
}
