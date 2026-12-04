//! A Docker API for tests that start containers themselves (Testcontainers),
//! without handing them the real Docker socket.
//!
//! The proxy runs in the AttestMR process and listens on a Unix socket that
//! is mounted into the test container. It passes on only what such tests
//! need, and only for containers they created:
//! - images must be on the configured allow-list;
//! - a created container gets no bind mounts, devices, privileges, host
//!   namespaces or published ports, the test container's limits, and joins
//!   the test container's network namespace, so the test reaches it on
//!   `localhost` and it has no network beyond what the test has;
//! - containers the test did not create cannot be seen or touched;
//! - image builds, volumes on host paths and everything else are refused;
//! - every container it created is removed when the test command ends.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http_body_util::{combinators::BoxBody, BodyExt, Full};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use tokio::net::{UnixListener, UnixStream};

use crate::spec::Limits;

/// Where the proxy's socket appears inside the test container.
pub const SOCKET_DIR: &str = "/var/run/attestmr-docker";

/// Docker access for one sandbox run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerAccess {
    /// Images the tests may pull and run: `postgres` allows every tag,
    /// `postgres:16` only that one.
    pub images: Vec<String>,
}

type Body = BoxBody<Bytes, hyper::Error>;

struct State {
    upstream: PathBuf,
    allowed: Vec<String>,
    run: String,
    test_container: String,
    limits: Limits,
    /// Container ids and names this run created, with their exposed ports.
    owned: Mutex<BTreeMap<String, BTreeSet<String>>>,
    execs: Mutex<BTreeSet<String>>,
}

pub struct DockerProxy {
    state: Arc<State>,
    dir: tempfile::TempDir,
    task: tokio::task::JoinHandle<()>,
}

/// The repository part of an image reference, without registry defaults
/// and tag: `docker.io/library/postgres:16` is `postgres`.
fn repository(image: &str) -> (String, Option<String>) {
    let (name, digest) = image
        .split_once('@')
        .map_or((image, None), |(n, d)| (n, Some(d)));
    let last = name.rsplit('/').next().unwrap_or(name);
    let (repo, tag) = match last.rsplit_once(':') {
        Some((_, t)) => (&name[..name.len() - t.len() - 1], Some(t.to_owned())),
        None => (name, None),
    };
    let repo = repo
        .trim_start_matches("docker.io/")
        .trim_start_matches("index.docker.io/")
        .trim_start_matches("library/");
    (repo.to_owned(), tag.or(digest.map(String::from)))
}

/// Whether `image` is on the allow-list.
pub fn image_allowed(allowed: &[String], image: &str) -> bool {
    let (repo, tag) = repository(image);
    allowed.iter().any(|a| {
        let (arepo, atag) = repository(a);
        arepo == repo && (atag.is_none() || atag == tag)
    })
}

/// The fields of `/version` clients check for compatibility; the rest
/// (kernel, build commit, component versions) describes the host.
pub fn public_version(v: &Value) -> Value {
    let mut out = json!({});
    for k in ["Version", "ApiVersion", "MinAPIVersion", "Os", "Arch"] {
        if let Some(x) = v.get(k) {
            out[k] = x.clone();
        }
    }
    out
}

/// What clients read from `/info`, with the host's identity, name,
/// kernel, paths, registries, plugins and container counts left out, and
/// the resources reported as the test's own limits.
pub fn public_info(v: &Value, limits: &Limits) -> Value {
    let mut out = json!({
        "ID": "attestmr",
        "Name": "attestmr-sandbox",
        "OperatingSystem": "AttestMR sandbox",
        "NCPU": limits.cpus.ceil().max(1.0) as u64,
        "MemTotal": limits.memory_mb * 1024 * 1024,
        "Labels": [],
    });
    for k in [
        "ServerVersion",
        "OSType",
        "Architecture",
        "Driver",
        "CgroupVersion",
    ] {
        if let Some(x) = v.get(k) {
            out[k] = x.clone();
        }
    }
    out
}

/// Only images on the allow-list are listed.
pub fn allowed_images(v: Value, allowed: &[String]) -> Value {
    let Value::Array(items) = v else {
        return json!([]);
    };
    Value::Array(
        items
            .into_iter()
            .filter(|i| {
                i["RepoTags"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .any(|t| image_allowed(allowed, t))
            })
            .map(|mut i| {
                if let Some(tags) = i["RepoTags"].as_array_mut() {
                    tags.retain(|t| t.as_str().is_some_and(|t| image_allowed(allowed, t)));
                }
                // Digests of other tags would name them anyway.
                if let Some(o) = i.as_object_mut() {
                    o.remove("RepoDigests");
                    o.remove("Labels");
                }
                i
            })
            .collect(),
    )
}

fn json_response(status: StatusCode, v: Value) -> Response<Body> {
    let mut r = Response::new(
        Full::new(Bytes::from(v.to_string()))
            .map_err(|e| match e {})
            .boxed(),
    );
    *r.status_mut() = status;
    r.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("application/json"),
    );
    r
}

fn refuse(why: String) -> Response<Body> {
    json_response(
        StatusCode::FORBIDDEN,
        json!({ "message": format!("attestmr: {why}") }),
    )
}

/// The settings a created container is allowed to keep, and the ones the
/// sandbox imposes.
pub fn confine(
    mut body: Value,
    test_container: &str,
    limits: &Limits,
    run: &str,
) -> (Value, BTreeSet<String>) {
    let ports: BTreeSet<String> = body["ExposedPorts"]
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    if let Some(o) = body.as_object_mut() {
        // Docker refuses these together with a container network mode.
        for k in [
            "ExposedPorts",
            "Hostname",
            "Domainname",
            "NetworkingConfig",
            "MacAddress",
        ] {
            o.remove(k);
        }
        let labels = o.entry("Labels").or_insert_with(|| json!({}));
        if let Some(l) = labels.as_object_mut() {
            l.insert("attestmr.run".into(), json!(run));
        }
    }
    let host = body["HostConfig"].take();
    let mut confined = json!({
        "NetworkMode": format!("container:{test_container}"),
        "Memory": limits.memory_mb * 1024 * 1024,
        "MemorySwap": limits.memory_mb * 1024 * 1024,
        "NanoCpus": (limits.cpus * 1e9) as u64,
        "PidsLimit": limits.pids,
        "CapDrop": ["ALL"],
        // What database and broker images need to drop to their own
        // account and use their own ports; the same set dependency services
        // get, whatever the test asked for.
        "CapAdd": ["CHOWN", "SETUID", "SETGID", "FOWNER", "DAC_OVERRIDE", "NET_BIND_SERVICE"],
        "SecurityOpt": ["no-new-privileges"],
        "Privileged": false,
        "PublishAllPorts": false,
    });
    // Harmless settings the test may choose: memory-backed scratch space,
    // an init process, its own environment for the shared /etc/hosts.
    for k in [
        "Tmpfs",
        "Init",
        "ShmSize",
        "Ulimits",
        "AutoRemove",
        "RestartPolicy",
        "ExtraHosts",
    ] {
        if !host[k].is_null() {
            confined[k] = host[k].clone();
        }
    }
    // Only drivers that keep logs on this machine: syslog, gelf, fluentd and
    // the cloud drivers make the Docker daemon itself send the container's
    // output to an address of the test's choosing, past the sandbox network.
    if let Some(kind) = host["LogConfig"]["Type"].as_str() {
        if matches!(kind, "json-file" | "local" | "none") {
            confined["LogConfig"] = json!({ "Type": kind });
        }
    }
    body["HostConfig"] = confined;
    (body, ports)
}

/// Adds the ports a container exposes as if published on the same port,
/// which is where the test finds them on `localhost`.
pub fn with_ports(mut inspect: Value, extra: &BTreeSet<String>) -> Value {
    let mut ports: BTreeSet<String> = extra.clone();
    if let Some(m) = inspect["Config"]["ExposedPorts"].as_object() {
        ports.extend(m.keys().cloned());
    }
    let mut map = serde_json::Map::new();
    for p in ports {
        let number = p.split('/').next().unwrap_or("").to_owned();
        map.insert(p, json!([{ "HostIp": "0.0.0.0", "HostPort": number }]));
    }
    if inspect.get("NetworkSettings").is_none() || inspect["NetworkSettings"].is_null() {
        inspect["NetworkSettings"] = json!({});
    }
    inspect["NetworkSettings"]["Ports"] = Value::Object(map);
    inspect
}

impl DockerProxy {
    /// Starts the proxy for a test container named `test_container`.
    pub async fn start(
        upstream: PathBuf,
        access: &DockerAccess,
        run: &str,
        test_container: &str,
        limits: &Limits,
    ) -> std::io::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("attestmr-docker-")
            .tempdir()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755))?;
        }
        let socket = dir.path().join("docker.sock");
        let listener = UnixListener::bind(&socket)?;
        let state = Arc::new(State {
            upstream,
            allowed: access.images.clone(),
            run: run.to_owned(),
            test_container: test_container.to_owned(),
            limits: limits.clone(),
            owned: Mutex::new(BTreeMap::new()),
            execs: Mutex::new(BTreeSet::new()),
        });
        let s = state.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let s = s.clone();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |req| {
                        let s = s.clone();
                        async move { Ok::<_, Infallible>(handle(&s, req).await) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), svc)
                        .with_upgrades()
                        .await;
                });
            }
        });
        Ok(Self { state, dir, task })
    }

    /// The host directory holding the socket, to mount at [`SOCKET_DIR`].
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// What the test container needs to find the proxy and its containers.
    pub fn env() -> [(&'static str, String); 3] {
        [
            ("DOCKER_HOST", format!("unix://{SOCKET_DIR}/docker.sock")),
            ("TESTCONTAINERS_HOST_OVERRIDE", "localhost".into()),
            // The reaper container needs the real Docker socket; the proxy
            // removes what the tests started instead.
            ("TESTCONTAINERS_RYUK_DISABLED", "true".into()),
        ]
    }

    /// Removes every container this run created and stops listening.
    pub async fn shutdown(self, runtime: &Path) {
        self.task.abort();
        // By label as well as by id: a create that answered after the test
        // gave up still carries the run's label.
        let mut all: BTreeSet<String> = self
            .state
            .owned
            .lock()
            .map(|o| {
                o.keys()
                    .map(|k| k.split('#').next().unwrap_or(k).to_owned())
                    .collect()
            })
            .unwrap_or_default();
        if let Ok(o) = tokio::process::Command::new(runtime)
            .args([
                "ps",
                "-aq",
                "--filter",
                &format!("label=attestmr.run={}", self.state.run),
            ])
            .output()
            .await
        {
            all.extend(
                String::from_utf8_lossy(&o.stdout)
                    .split_whitespace()
                    .map(String::from),
            );
        }
        if !all.is_empty() {
            let mut args = vec!["rm".to_owned(), "-f".into(), "-v".into()];
            args.extend(all);
            let _ = tokio::process::Command::new(runtime)
                .args(&args)
                .output()
                .await;
        }
    }
}

fn owned_id(state: &State, key: &str) -> Option<String> {
    let owned = state.owned.lock().ok()?;
    owned
        .keys()
        .find(|id| *id == key || (key.len() >= 12 && id.starts_with(key)))
        .cloned()
        .or_else(|| {
            owned
                .iter()
                .find(|(id, _)| id.ends_with(&format!("#{key}")))
                .map(|(id, _)| id.clone())
        })
}

async fn handle(state: &State, mut req: Request<Incoming>) -> Response<Body> {
    let method = req.method().clone();
    let full_path = req.uri().path().to_owned();
    // `/v1.43/containers/create` and `/containers/create` are the same call.
    let path = match full_path.strip_prefix("/v1.") {
        Some(rest) => rest
            .find('/')
            .map_or("/".to_owned(), |i| rest[i..].to_owned()),
        None => full_path.clone(),
    };
    let query = req.uri().query().unwrap_or("").to_owned();
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    use hyper::Method as M;
    match (&method, segs.as_slice()) {
        (&M::GET | &M::HEAD, ["_ping"]) => forward(state, req).await,
        (&M::GET, ["version"]) => match send(state, M::GET, "/version", Bytes::new()).await {
            Ok((status, v)) => json_response(status, public_version(&v)),
            Err(e) => refuse(format!("docker: {e}")),
        },
        (&M::GET, ["info"]) => match send(state, M::GET, "/info", Bytes::new()).await {
            Ok((status, v)) => json_response(status, public_info(&v, &state.limits)),
            Err(e) => refuse(format!("docker: {e}")),
        },
        (&M::GET, ["images", "json"]) => {
            match send(
                state,
                M::GET,
                &format!("/images/json?{query}"),
                Bytes::new(),
            )
            .await
            {
                Ok((status, v)) => json_response(status, allowed_images(v, &state.allowed)),
                Err(e) => refuse(format!("docker: {e}")),
            }
        }
        (&M::GET, ["images", name @ .., "json"]) => {
            // Other images on the host are none of the test's business.
            let name = name.join("/");
            if !image_allowed(&state.allowed, &name) {
                return json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "message": format!("No such image: {name}") }),
                );
            }
            forward(state, req).await
        }
        (&M::POST, ["images", "create"]) => {
            let params: BTreeMap<String, String> = form(&query);
            let image = match (params.get("fromImage"), params.get("tag")) {
                (Some(i), Some(t)) if !t.is_empty() => format!("{i}:{t}"),
                (Some(i), _) => i.clone(),
                _ => return refuse("image pull without an image".into()),
            };
            if !image_allowed(&state.allowed, &image) {
                return refuse(format!(
                    "image {image} is not allowed; add it to [project] container_images"
                ));
            }
            forward(state, req).await
        }
        (&M::POST, ["containers", "create"]) => {
            let Ok(bytes) = req.into_body().collect().await.map(|b| b.to_bytes()) else {
                return refuse("unreadable request".into());
            };
            let Ok(body) = serde_json::from_slice::<Value>(&bytes) else {
                return refuse("unreadable container definition".into());
            };
            let image = body["Image"].as_str().unwrap_or("").to_owned();
            if !image_allowed(&state.allowed, &image) {
                return refuse(format!(
                    "image {image} is not allowed; add it to [project] container_images"
                ));
            }
            let (body, ports) = confine(body, &state.test_container, &state.limits, &state.run);
            let name = form(&query).get("name").cloned();
            let resp = send(
                state,
                M::POST,
                &format!("/containers/create?{query}"),
                Bytes::from(body.to_string()),
            )
            .await;
            let (status, v) = match resp {
                Ok(r) => r,
                Err(e) => return refuse(format!("docker: {e}")),
            };
            if status == StatusCode::CREATED {
                if let (Some(id), Ok(mut owned)) = (v["Id"].as_str(), state.owned.lock()) {
                    owned.insert(id.to_owned(), ports.clone());
                    if let Some(n) = name {
                        owned.insert(format!("{id}#{n}"), ports);
                    }
                }
            }
            json_response(status, v)
        }
        (_, ["containers", "json"]) => {
            // Only this run's containers are listed.
            let mut filters: Value = form(&query)
                .get("filters")
                .and_then(|f| serde_json::from_str(f).ok())
                .unwrap_or_else(|| json!({}));
            filters["label"] = json!([format!("attestmr.run={}", state.run)]);
            let mut params = form(&query);
            params.insert("filters".into(), filters.to_string());
            let q: String = params
                .iter()
                .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
                .collect::<Vec<_>>()
                .join("&");
            *req.uri_mut() = match format!("/containers/json?{q}").parse() {
                Ok(u) => u,
                Err(_) => return refuse("bad query".into()),
            };
            forward(state, req).await
        }
        (_, ["containers", key, rest @ ..]) => {
            let Some(id) = owned_id(state, key) else {
                return refuse(format!("container {key} was not created by this test run"));
            };
            let id = id.split('#').next().unwrap_or(&id).to_owned();
            match (&method, rest) {
                (&M::GET, ["json"]) => match send(
                    state,
                    M::GET,
                    &format!("/containers/{id}/json"),
                    Bytes::new(),
                )
                .await
                {
                    Ok((status, v)) => {
                        let ports = state
                            .owned
                            .lock()
                            .ok()
                            .and_then(|o| o.get(&id).cloned())
                            .unwrap_or_default();
                        json_response(
                            status,
                            if status.is_success() {
                                with_ports(v, &ports)
                            } else {
                                v
                            },
                        )
                    }
                    Err(e) => refuse(format!("docker: {e}")),
                },
                (&M::DELETE, []) => {
                    let r = forward(state, req).await;
                    if let Ok(mut o) = state.owned.lock() {
                        o.retain(|k, _| !k.starts_with(&id));
                    }
                    r
                }
                (&M::POST, ["exec"]) => {
                    let Ok(bytes) = req.into_body().collect().await.map(|b| b.to_bytes()) else {
                        return refuse("unreadable request".into());
                    };
                    let mut v: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
                    // An exec runs as the container's own user, unprivileged.
                    if let Some(o) = v.as_object_mut() {
                        o.remove("Privileged");
                    }
                    match send(
                        state,
                        M::POST,
                        &format!("/containers/{id}/exec"),
                        Bytes::from(v.to_string()),
                    )
                    .await
                    {
                        Ok((status, out)) => {
                            if let (Some(e), Ok(mut x)) = (out["Id"].as_str(), state.execs.lock()) {
                                x.insert(e.to_owned());
                            }
                            json_response(status, out)
                        }
                        Err(e) => refuse(format!("docker: {e}")),
                    }
                }
                (
                    _,
                    ["start"]
                    | ["stop"]
                    | ["kill"]
                    | ["wait"]
                    | ["logs"]
                    | ["restart"]
                    | ["archive"]
                    | ["attach"]
                    | ["top"]
                    | ["stats"]
                    | ["pause"]
                    | ["unpause"]
                    | ["resize"],
                ) => {
                    *req.uri_mut() = match format!(
                        "/containers/{id}/{}{}",
                        rest.join("/"),
                        if query.is_empty() {
                            String::new()
                        } else {
                            format!("?{query}")
                        }
                    )
                    .parse()
                    {
                        Ok(u) => u,
                        Err(_) => return refuse("bad path".into()),
                    };
                    forward(state, req).await
                }
                _ => refuse(format!(
                    "{method} {path} is not allowed in the test sandbox"
                )),
            }
        }
        (_, ["exec", eid, ..]) => {
            if !state.execs.lock().is_ok_and(|x| x.contains(*eid)) {
                return refuse(format!("exec {eid} was not created by this test run"));
            }
            forward(state, req).await
        }
        // Cleanup hooks prune what they started; the proxy removes this
        // run's containers itself, and a prune would reach other ones.
        (&M::POST, [_, "prune"]) => json_response(
            StatusCode::OK,
            json!({ "ContainersDeleted": [], "NetworksDeleted": [], "VolumesDeleted": [], "ImagesDeleted": [], "SpaceReclaimed": 0 }),
        ),
        // Tests may ask for a network; every container already shares the
        // test's network namespace, so these are accepted and do nothing.
        (&M::POST, ["networks", "create"]) => json_response(
            StatusCode::CREATED,
            json!({ "Id": uuid::Uuid::new_v4().simple().to_string(), "Warning": "" }),
        ),
        (&M::POST, ["networks", _, "connect" | "disconnect"]) => {
            json_response(StatusCode::OK, json!({}))
        }
        (&M::DELETE, ["networks", _]) => Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(Full::new(Bytes::new()).map_err(|e| match e {}).boxed())
            .unwrap_or_else(|_| refuse("internal".into())),
        (&M::GET, ["networks", id]) => json_response(
            StatusCode::OK,
            json!({ "Id": id, "Name": id, "Driver": "attestmr" }),
        ),
        _ => refuse(format!(
            "{method} {path} is not allowed in the test sandbox"
        )),
    }
}

fn form(query: &str) -> BTreeMap<String, String> {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .filter_map(|p| {
            p.split_once('=')
                .map(|(k, v)| (dec(k), dec(v)))
                .or_else(|| Some((dec(p), String::new())))
        })
        .collect()
}

fn dec(s: &str) -> String {
    let b = s.replace('+', " ");
    let bytes = b.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&b[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn connect(state: &State) -> Result<hyper::client::conn::http1::SendRequest<Body>, String> {
    let stream = UnixStream::connect(&state.upstream)
        .await
        .map_err(|e| e.to_string())?;
    let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.with_upgrades().await;
    });
    Ok(sender)
}

/// One request to the real Docker API, answered as JSON.
async fn send(
    state: &State,
    method: hyper::Method,
    path: &str,
    body: Bytes,
) -> Result<(StatusCode, Value), String> {
    let mut sender = connect(state).await?;
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header(hyper::header::HOST, "docker")
        .header(hyper::header::CONTENT_TYPE, "application/json")
        .body(Full::new(body).map_err(|e| match e {}).boxed())
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let v = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "message": String::from_utf8_lossy(&bytes) }));
    Ok((status, v))
}

/// Passes a request through unchanged, including a hijacked stream (attach,
/// exec start), and streams the answer back.
async fn forward(state: &State, mut req: Request<Incoming>) -> Response<Body> {
    let client_upgrade = hyper::upgrade::on(&mut req);
    let mut sender = match connect(state).await {
        Ok(s) => s,
        Err(e) => return refuse(format!("docker: {e}")),
    };
    let (parts, body) = req.into_parts();
    let out = Request::from_parts(parts, body.boxed());
    let mut resp = match sender.send_request(out).await {
        Ok(r) => r,
        Err(e) => return refuse(format!("docker: {e}")),
    };
    if resp.status() == StatusCode::SWITCHING_PROTOCOLS {
        let docker_upgrade = hyper::upgrade::on(&mut resp);
        tokio::spawn(async move {
            if let (Ok(a), Ok(b)) = (client_upgrade.await, docker_upgrade.await) {
                let _ =
                    tokio::io::copy_bidirectional(&mut TokioIo::new(a), &mut TokioIo::new(b)).await;
            }
        });
    }
    let (parts, body) = resp.into_parts();
    Response::from_parts(parts, body.boxed())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn limits() -> Limits {
        Limits {
            cpus: 2.0,
            memory_mb: 1024,
            pids: 256,
            timeout: Duration::from_secs(60),
            tmpfs_mb: 64,
        }
    }

    #[test]
    fn host_details_are_not_reported() {
        let info = public_info(
            &json!({"ID": "host-id", "Name": "build-box", "KernelVersion": "6.8",
                "DockerRootDir": "/var/lib/docker", "NCPU": 64, "MemTotal": 1u64 << 40,
                "Containers": 40, "ServerVersion": "27.0", "OSType": "linux",
                "RegistryConfig": {"Mirrors": ["https://mirror.internal"]}}),
            &limits(),
        );
        let text = info.to_string();
        for leak in [
            "host-id",
            "build-box",
            "6.8",
            "/var/lib/docker",
            "mirror.internal",
            "Containers",
        ] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
        assert_eq!(info["NCPU"], 2);
        assert_eq!(info["MemTotal"], 1024u64 * 1024 * 1024);
        assert_eq!(info["ServerVersion"], "27.0");
        let version = public_version(&json!({"Version": "27.0", "ApiVersion": "1.47",
            "KernelVersion": "6.8", "GitCommit": "abc", "Components": []}));
        assert_eq!(version, json!({"Version": "27.0", "ApiVersion": "1.47"}));
    }

    #[test]
    fn only_allowed_images_are_listed() {
        let listed = allowed_images(
            json!([
                {"Id": "a", "RepoTags": ["postgres:16", "corp/secret-app:1"], "RepoDigests": ["x"]},
                {"Id": "b", "RepoTags": ["corp/secret-app:2"]},
                {"Id": "c", "RepoTags": null}
            ]),
            &["postgres".to_owned()],
        );
        assert_eq!(listed, json!([{"Id": "a", "RepoTags": ["postgres:16"]}]));
    }

    #[test]
    fn images_must_be_allowed() {
        let allowed = vec![
            "postgres".to_owned(),
            "mysql:8.4".to_owned(),
            "confluentinc/cp-kafka".to_owned(),
        ];
        for ok in [
            "postgres:16-alpine",
            "docker.io/library/postgres:17",
            "mysql:8.4",
            "confluentinc/cp-kafka:7.6.1",
        ] {
            assert!(image_allowed(&allowed, ok), "{ok}");
        }
        for no in [
            "mysql:9.0",
            "alpine:3",
            "evil/postgres:16",
            "ghcr.io/x/postgres",
        ] {
            assert!(!image_allowed(&allowed, no), "{no}");
        }
    }

    #[test]
    fn created_containers_are_confined() {
        let body = json!({
            "Image": "postgres:16",
            "ExposedPorts": {"5432/tcp": {}},
            "Hostname": "db",
            "HostConfig": {
                "Binds": ["/:/host"], "Privileged": true, "CapAdd": ["SYS_ADMIN", "CHOWN"],
                "PortBindings": {"5432/tcp": [{"HostPort": "15432"}]}, "PidMode": "host",
                "NetworkMode": "host", "Devices": [{"PathOnHost": "/dev/sda"}], "Tmpfs": {"/var/lib/postgresql/data": "rw"},
                "LogConfig": {"Type": "syslog", "Config": {"syslog-address": "tcp://203.0.113.9:514"}}
            }
        });
        let (out, ports) = confine(body, "pg-test-1", &limits(), "run-1");
        let h = &out["HostConfig"];
        assert_eq!(h["NetworkMode"], "container:pg-test-1");
        assert!(
            h.get("Binds").is_none()
                && h.get("PidMode").is_none()
                && h.get("Devices").is_none()
                && h.get("PortBindings").is_none()
        );
        assert_eq!(h["Privileged"], false);
        assert!(
            h.get("LogConfig").is_none(),
            "a log driver that ships logs elsewhere is dropped"
        );
        assert!(!h["CapAdd"].to_string().contains("SYS_ADMIN"));
        assert_eq!(h["CapDrop"], json!(["ALL"]));
        assert_eq!(h["Memory"], 1024 * 1024 * 1024);
        assert_eq!(h["Tmpfs"], json!({"/var/lib/postgresql/data": "rw"}));
        assert!(out.get("ExposedPorts").is_none() && out.get("Hostname").is_none());
        assert_eq!(out["Labels"]["attestmr.run"], "run-1");
        assert_eq!(ports, ["5432/tcp".to_owned()].into());
        let inspect = with_ports(
            json!({"Config": {"ExposedPorts": {"5432/tcp": {}}}, "NetworkSettings": {"Ports": {}}}),
            &ports,
        );
        assert_eq!(
            inspect["NetworkSettings"]["Ports"]["5432/tcp"][0]["HostPort"],
            "5432"
        );
    }

    #[test]
    fn query_strings_round_trip() {
        let f = form("fromImage=docker.io%2Flibrary%2Fpostgres&tag=16&filters=%7B%22a%22%3A1%7D");
        assert_eq!(f["fromImage"], "docker.io/library/postgres");
        assert_eq!(f["filters"], "{\"a\":1}");
        assert_eq!(dec(&enc("{\"label\":[\"a=b\"]}")), "{\"label\":[\"a=b\"]}");
    }
}
