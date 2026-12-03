//! Integration tests against a real container runtime. Skipped (with a message)
//! when neither docker nor podman is usable, or the test image can't be pulled.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::collections::BTreeMap;
use std::time::Duration;

use attestmr_core::config::ContainerRuntime;
use attestmr_sandbox::runtime::detect;
use attestmr_sandbox::{ContainerSandbox, Limits, Mount, Network, Sandbox, SandboxSpec};

const IMAGE: &str = "alpine:3.21";

async fn sandbox() -> Option<ContainerSandbox> {
    let rt = match detect(ContainerRuntime::Auto).await {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("skipping: {e}");
            return None;
        }
    };
    let present = std::process::Command::new(&rt.binary)
        .args(["image", "inspect", IMAGE])
        .output()
        .unwrap();
    if !present.status.success() {
        let pulled = std::process::Command::new(&rt.binary)
            .args(["pull", "-q", IMAGE])
            .output()
            .unwrap();
        if !pulled.status.success() {
            eprintln!("skipping: cannot pull {IMAGE}");
            return None;
        }
    }
    Some(ContainerSandbox::new(rt))
}

fn spec(dir: &tempfile::TempDir, script: &str) -> SandboxSpec {
    SandboxSpec {
        image: IMAGE.into(),
        command: vec!["sh".into(), "-c".into(), script.into()],
        workdir: dir.path().to_path_buf(),
        env: BTreeMap::new(),
        network: Network::Off,
        limits: Limits {
            cpus: 1.0,
            memory_mb: 64,
            pids: 64,
            timeout: Duration::from_secs(30),
            tmpfs_mb: 16,
        },
        output_limit: 64 * 1024,
        mounts: Vec::new(),
        docker: None,
    }
}

#[tokio::test]
async fn network_is_off_by_default() {
    let Some(sb) = sandbox().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let out = sb
        .run(&spec(
            &dir,
            "ls /sys/class/net; wget -q -T 3 -O- http://1.1.1.1 && echo REACHED || echo BLOCKED",
        ))
        .await
        .unwrap();
    assert!(out.success(), "{out:?}");
    let ifaces: Vec<&str> = out
        .stdout
        .lines()
        .take_while(|l| !l.contains("REACHED") && !l.contains("BLOCKED"))
        .collect();
    assert_eq!(ifaces, vec!["lo"], "only loopback expected: {out:?}");
    assert!(out.stdout.contains("BLOCKED"), "{out:?}");
}

#[tokio::test]
async fn limits_are_applied_by_cgroups() {
    let Some(sb) = sandbox().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(
        &dir,
        "cat /sys/fs/cgroup/memory.max /sys/fs/cgroup/pids.max /sys/fs/cgroup/cpu.max",
    );
    s.limits.cpus = 1.5;
    let out = sb.run(&s).await.unwrap();
    assert!(out.success(), "{out:?}");
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert_eq!(lines[0], (64u64 * 1024 * 1024).to_string());
    assert_eq!(lines[1], "64");
    assert_eq!(lines[2], "150000 100000");
}

#[tokio::test]
async fn memory_limit_kills_the_process() {
    let Some(sb) = sandbox().await else { return };
    let dir = tempfile::tempdir().unwrap();
    // The subshell holds 256 MiB in a variable, four times the 64 MiB limit.
    let script = "(x=$(head -c 256m /dev/zero | tr '\\0' a); echo survived ${#x}); grep oom_kill /sys/fs/cgroup/memory.events";
    let out = sb.run(&spec(&dir, script)).await.unwrap();
    assert!(!out.stdout.contains("survived"), "{out:?}");
    let kills: u64 = out
        .stdout
        .lines()
        .find_map(|l| l.strip_prefix("oom_kill "))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0);
    // Depending on the kernel's OOM policy either the subshell or the whole
    // container is killed; SIGKILL (137) without a timeout means the OOM killer.
    assert!(
        kills >= 1 || (out.exit_code == Some(137) && !out.timed_out),
        "{out:?}"
    );
}

#[tokio::test]
async fn timeout_kills_the_container() {
    let Some(sb) = sandbox().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(&dir, "echo started; sleep 60");
    s.limits.timeout = Duration::from_secs(2);
    let out = sb.run(&s).await.unwrap();
    assert!(out.timed_out);
    assert_eq!(out.exit_code, None);
    assert!(out.duration < Duration::from_secs(20), "{:?}", out.duration);
    assert!(out.stdout.contains("started"));
}

#[tokio::test]
async fn root_fs_is_read_only_and_user_is_not_root() {
    let Some(sb) = sandbox().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let out = sb
        .run(&spec(
            &dir,
            "id -u; touch /etc/x 2>/dev/null && echo ETC_WRITABLE; touch /tmp/t && echo TMP_OK; echo hi > /work/out.txt && echo WORK_OK",
        ))
        .await
        .unwrap();
    assert!(out.success(), "{out:?}");
    let uid: u32 = out.stdout.lines().next().unwrap().parse().unwrap();
    assert_ne!(uid, 0);
    assert!(!out.stdout.contains("ETC_WRITABLE"), "{out:?}");
    assert!(
        out.stdout.contains("TMP_OK") && out.stdout.contains("WORK_OK"),
        "{out:?}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "hi\n"
    );
}

#[tokio::test]
async fn only_the_workdir_and_declared_mounts_are_visible() {
    let Some(sb) = sandbox().await else { return };
    let work = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::fs::write(data.path().join("secret.txt"), "hidden").unwrap();
    // Without a mount the data directory doesn't exist in the container.
    let out = sb
        .run(&spec(
            &work,
            &format!(
                "cat {}/secret.txt 2>&1 || echo NOT_VISIBLE",
                data.path().display()
            ),
        ))
        .await
        .unwrap();
    assert!(out.stdout.contains("NOT_VISIBLE"), "{out:?}");
    // A read-only mount is readable but not writable.
    let mut s = spec(
        &work,
        "cat /data/secret.txt; echo x > /data/new 2>/dev/null || echo READ_ONLY",
    );
    s.mounts.push(Mount {
        host: data.path().to_path_buf(),
        container: "/data".into(),
        read_only: true,
    });
    let out = sb.run(&s).await.unwrap();
    assert!(
        out.stdout.contains("hidden") && out.stdout.contains("READ_ONLY"),
        "{out:?}"
    );
}

#[tokio::test]
async fn env_is_passed_without_appearing_in_argv_and_output_is_truncated() {
    let Some(sb) = sandbox().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(
        &dir,
        "echo \"$TOKEN\" | wc -c; cat /proc/1/cmdline | tr '\\0' ' '; yes x | head -c 100000",
    );
    s.env.insert("TOKEN".into(), "abcdefgh".into());
    s.output_limit = 1000;
    let out = sb.run(&s).await.unwrap();
    assert!(out.success(), "{out:?}");
    assert!(out.stdout.trim_start().starts_with('9'), "{out:?}");
    assert!(!out.stdout.contains("abcdefgh"));
    assert!(out.stdout_truncated);
    assert!(out.stdout.len() < 1200);
}

#[tokio::test]
async fn invalid_specs_are_rejected_before_running() {
    let Some(sb) = sandbox().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(&dir, "true");
    s.env.insert("BAD-NAME".into(), "x".into());
    assert!(sb.run(&s).await.is_err());
    let mut s = spec(&dir, "true");
    s.image = "--privileged".into();
    assert!(sb.run(&s).await.is_err());
}

#[tokio::test]
async fn a_service_is_reachable_by_its_alias_and_nothing_else_is() {
    let Some(sb) = sandbox().await else { return };
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "hello from the app").unwrap();
    let mut s = spec(
        &dir,
        // Wait for the service, fetch from it, then try the internet.
        "for i in $(seq 50); do wget -q -O - http://app:8080/index.html && break; sleep 0.2; done; echo; \
         if wget -q -T 3 -O /dev/null http://example.com; then echo INTERNET; else echo NO-INTERNET; fi",
    );
    // Alpine's BusyBox has no httpd applet; Python's server is in this image.
    s.network = Network::Service(attestmr_sandbox::ServiceSpec {
        image: "python:3.13-slim".into(),
        command: ["python", "-m", "http.server", "8080", "-d", "/work"]
            .map(String::from)
            .to_vec(),
        env: BTreeMap::new(),
        alias: "app".into(),
        user: None,
        kind: Default::default(),
        ready: None,
    });
    // Other runs on this machine may have service containers of their own:
    // only ones this test's image started, and not there before, count.
    let rt = sb.runtime().binary.clone();
    let services = || -> std::collections::BTreeSet<String> {
        let o = std::process::Command::new(&rt)
            .args([
                "ps",
                "-a",
                "--filter",
                "ancestor=python:3.13-slim",
                "--format",
                "{{.Names}}",
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter(|n| n.starts_with("pg-svc-"))
            .map(str::to_owned)
            .collect()
    };
    let before = services();
    let out = sb.run(&s).await.unwrap();
    assert!(out.stdout.contains("hello from the app"), "{out:?}");
    assert!(out.stdout.contains("NO-INTERNET"), "{out:?}");
    assert!(out.stderr.contains("--- app output ---"));
    // Nothing is left behind.
    let left: Vec<String> = services().difference(&before).cloned().collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn stock_database_and_cache_images_start_next_to_the_tests() {
    use attestmr_sandbox::{ServiceKind, ServiceSpec};
    let Some(sb) = sandbox().await else { return };
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("secret.txt"), "repository content").unwrap();
    // Python's standard library is enough to speak to both over TCP.
    let mut s = spec(
        &dir,
        "python - <<'PY'\nimport socket\nfor host, port, msg in [('db', 5432, None), ('cache', 6379, b'PING\\r\\n')]:\n    c = socket.create_connection((host, port), 5)\n    if msg:\n        c.sendall(msg); print(host, c.recv(16).decode().strip())\n    else:\n        print(host, 'open')\nPY",
    );
    s.image = "python:3.13-slim".into();
    s.network = Network::Services(vec![
        ServiceSpec {
            image: "postgres:16-alpine".into(),
            command: vec![],
            env: BTreeMap::from([("POSTGRES_PASSWORD".into(), "test".into())]),
            alias: "db".into(),
            user: None,
            kind: ServiceKind::Dependency,
            ready: Some("pg_isready -U postgres -h 127.0.0.1".into()),
        },
        ServiceSpec {
            image: "redis:7-alpine".into(),
            command: vec![],
            env: BTreeMap::new(),
            alias: "cache".into(),
            user: None,
            kind: ServiceKind::Dependency,
            ready: Some("redis-cli ping".into()),
        },
    ]);
    let out = sb.run(&s).await.unwrap();
    assert!(out.stdout.contains("db open"), "{out:?}");
    assert!(out.stdout.contains("cache +PONG"), "{out:?}");
}

/// With shared localhost, the tests and every service reach each other on
/// `localhost` and by name, as on a developer machine, and still have no
/// route out.
#[tokio::test]
async fn shared_localhost_reaches_services_on_localhost_and_by_name() {
    use attestmr_sandbox::{ServiceKind, ServiceSpec};
    let Some(sb) = sandbox().await else { return };
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(
        &dir,
        "python - <<'PY'\nimport socket, urllib.request\nc = socket.create_connection(('localhost', 6379), 5); c.sendall(b'PING\\r\\n'); print('localhost', c.recv(16).decode().strip())\nc = socket.create_connection(('cache', 6379), 5); c.sendall(b'PING\\r\\n'); print('cache', c.recv(16).decode().strip())\nprint('app', urllib.request.urlopen('http://localhost:8099/', timeout=5).read().decode().strip())\ntry:\n    socket.create_connection(('1.1.1.1', 443), 3); print('OUT')\nexcept OSError:\n    print('NO-ROUTE')\nPY",
    );
    s.image = "python:3.13-slim".into();
    s.limits.memory_mb = 256;
    s.limits.timeout = Duration::from_secs(120);
    s.network = Network::SharedLocalhost(vec![
        ServiceSpec {
            image: "redis:7-alpine".into(),
            command: vec![],
            env: BTreeMap::new(),
            alias: "cache".into(),
            user: None,
            kind: ServiceKind::Dependency,
            ready: Some("redis-cli ping".into()),
        },
        // An app service that itself reaches the cache on localhost.
        ServiceSpec {
            image: "python:3.13-slim".into(),
            command: vec!["python".into(), "-c".into(), "import socket, http.server\nc = socket.create_connection(('localhost', 6379), 5); c.sendall(b'PING\\r\\n'); seen = c.recv(16).decode().strip()\nclass H(http.server.BaseHTTPRequestHandler):\n    def do_GET(self):\n        self.send_response(200); self.end_headers(); self.wfile.write(('cache said ' + seen).encode())\nhttp.server.HTTPServer(('0.0.0.0', 8099), H).serve_forever()".into()],
            env: BTreeMap::new(),
            alias: "api".into(),
            user: None,
            kind: ServiceKind::App,
            ready: Some("python -c \"import socket; socket.create_connection(('127.0.0.1', 8099), 1)\"".into()),
        },
    ]);
    let out = sb.run(&s).await.unwrap();
    assert!(out.stdout.contains("localhost +PONG"), "{out:?}");
    assert!(out.stdout.contains("cache +PONG"), "{out:?}");
    assert!(out.stdout.contains("app cache said +PONG"), "{out:?}");
    assert!(out.stdout.contains("NO-ROUTE"), "{out:?}");
}

/// Tests that start containers themselves get a filtered Docker API: an
/// allowed image starts and is reached on localhost; other images, host
/// mounts and containers the test did not create are refused; everything
/// it started is gone afterwards.
#[tokio::test]
async fn tests_can_start_allowed_containers_and_nothing_else() {
    let Some(sb) = sandbox().await else { return };
    let cli = "docker:27-cli";
    let have = std::process::Command::new("docker")
        .args(["image", "inspect", cli])
        .output()
        .is_ok_and(|o| o.status.success());
    if !have {
        eprintln!("skipping: {cli} not present");
        return;
    }
    let outsider = std::process::Command::new("docker")
        .args(["run", "-d", "--rm", "alpine:3.21", "sleep", "120"])
        .output()
        .unwrap();
    let outsider = String::from_utf8_lossy(&outsider.stdout).trim().to_owned();
    let dir = tempfile::tempdir().unwrap();
    let mut s = spec(
        &dir,
        &format!(
            r#"docker run -d --name web -v /:/host --privileged -p 8080:80 nginx:alpine >/dev/null || echo START-FAILED
for i in $(seq 1 30); do wget -qO- http://localhost:80/ 2>/dev/null | grep -q nginx && break; sleep 1; done
wget -qO- http://localhost:80/ | grep -q nginx && echo REACHED || docker logs web 2>&1 | tail -5
docker inspect web --format '{{{{.HostConfig.Privileged}}}} {{{{len .HostConfig.Binds}}}}'
docker inspect web --format '{{{{json .NetworkSettings.Ports}}}}'
docker run --rm alpine:3.21 true 2>&1 | grep -q 'not allowed' && echo IMAGE-REFUSED
docker stop {outsider} 2>&1 | grep -q 'not created by this test run' && echo OUTSIDER-HIDDEN
docker ps -q | wc -l
"#
        ),
    );
    s.image = cli.into();
    s.limits.memory_mb = 512;
    s.limits.pids = 256;
    s.limits.timeout = Duration::from_secs(180);
    s.docker = Some(attestmr_sandbox::docker_proxy::DockerAccess {
        images: vec!["nginx".into()],
    });
    let out = sb.run(&s).await.unwrap();
    let _ = std::process::Command::new("docker")
        .args(["rm", "-f", &outsider])
        .output();
    let text = format!("{}\n{}", out.stdout, out.stderr);
    assert!(text.contains("REACHED"), "{text}");
    assert!(text.contains("false 0"), "no privileges or binds: {text}");
    assert!(
        text.contains("\"80/tcp\""),
        "exposed ports reported: {text}"
    );
    assert!(text.contains("IMAGE-REFUSED"), "{text}");
    assert!(text.contains("OUTSIDER-HIDDEN"), "{text}");
    assert!(!text.contains("START-FAILED"), "{text}");
    let left = std::process::Command::new("docker")
        .args(["ps", "-aq", "--filter", "name=^web$"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&left.stdout).trim().is_empty(),
        "containers removed after the run"
    );
}
