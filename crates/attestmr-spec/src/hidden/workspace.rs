//! Materialises hidden tests on disk and runs them in the sandbox: against
//! contract stubs (validation) or against a checkout of the coder's branch.

use std::collections::BTreeMap;
use std::path::Path;

use attestmr_core::config::{Language, SandboxConfig};
use attestmr_sandbox::{Limits, Network, Output, Sandbox, SandboxSpec};
use serde::{Deserialize, Serialize};

use super::model::{HiddenTest, TestLanguage};
use crate::contract::{ContractItem, InterfaceContract};

/// Directory, relative to the work root, holding hidden tests during a run.
pub const HIDDEN_DIR: &str = ".attestmr_hidden";
const STUB_DIR: &str = ".attestmr_stub";
const JUNIT: &str = ".pg-junit.xml";
/// Exit code of the stub CLI (EX_SOFTWARE), recognisable in failure messages.
pub const STUB_CLI_EXIT: i32 = 70;

const PY_CONFTEST: &str = r#"# AttestMR test harness. Tests use these fixtures instead of the network or subprocess directly.
import json
import os
import shlex
import subprocess
import urllib.error
import urllib.request

import pytest


class _Api:
    def __init__(self, base):
        self.base = base.rstrip("/")

    def request(self, method, path, json_body=None, headers=None):
        data = None if json_body is None else json.dumps(json_body).encode()
        h = {"Content-Type": "application/json"}
        h.update(headers or {})
        req = urllib.request.Request(self.base + path, data=data, method=method, headers=h)
        try:
            with urllib.request.urlopen(req, timeout=10) as r:
                body = r.read()
                return r.status, (json.loads(body) if body else None)
        except urllib.error.HTTPError as e:
            body = e.read()
            try:
                parsed = json.loads(body) if body else None
            except ValueError:
                parsed = body.decode(errors="replace")
            return e.code, parsed

    def get(self, path, **kw):
        return self.request("GET", path, **kw)

    def post(self, path, json_body=None, **kw):
        return self.request("POST", path, json_body=json_body, **kw)

    def put(self, path, json_body=None, **kw):
        return self.request("PUT", path, json_body=json_body, **kw)

    def patch(self, path, json_body=None, **kw):
        return self.request("PATCH", path, json_body=json_body, **kw)

    def delete(self, path, **kw):
        return self.request("DELETE", path, **kw)


@pytest.fixture
def api():
    """HTTP client for the service: api.get(path) -> (status, json)."""
    return _Api(os.environ.get("ATTESTMR_BASE_URL", "http://127.0.0.1:8000"))


@pytest.fixture
def run_cli():
    """run_cli(*args, input=None) -> (exit_code, stdout, stderr)."""

    def run(*args, input=None):
        bridge = os.environ.get("ATTESTMR_CLI_BRIDGE")
        if bridge:
            # The CLI runs in the application's own container; see the bridge.
            import urllib.request
            data = input.encode() if isinstance(input, str) else (input or b"")
            body = "\n".join([str(len(args))] + [str(a).encode().hex() for a in args] + [data.hex()])
            with urllib.request.urlopen(urllib.request.Request(bridge, data=body.encode(), method="POST"), timeout=90) as r:
                code, out, err = (r.read().decode().split("\n") + ["", "", ""])[:3]
            return int(code), bytes.fromhex(out).decode(errors="replace"), bytes.fromhex(err).decode(errors="replace")
        cmd = shlex.split(os.environ.get("ATTESTMR_CLI", "false")) + [str(a) for a in args]
        p = subprocess.run(cmd, input=input, capture_output=True, text=True, timeout=60)
        return p.returncode, p.stdout, p.stderr

    return run
"#;

const TS_HARNESS: &str = r#"// AttestMR test harness. Tests use these helpers instead of the network or child_process directly.
import { spawnSync } from "node:child_process";

export async function api(method: string, path: string, body?: unknown, headers?: Record<string, string>): Promise<{ status: number; body: unknown }> {
  const base = process.env.ATTESTMR_BASE_URL ?? "http://127.0.0.1:8000";
  const r = await fetch(base + path, {
    method,
    headers: { "content-type": "application/json", ...(headers ?? {}) },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await r.text();
  let parsed: unknown = undefined;
  try {
    parsed = text ? JSON.parse(text) : undefined;
  } catch {
    parsed = text;
  }
  return { status: r.status, body: parsed };
}

export function runCli(args: string[], input?: string): { code: number; stdout: string; stderr: string } {
  const [cmd, ...pre] = (process.env.ATTESTMR_CLI ?? "false").split(" ").filter(Boolean);
  const r = spawnSync(cmd, [...pre, ...args], { input, encoding: "utf8", timeout: 60000 });
  return { code: r.status ?? -1, stdout: r.stdout ?? "", stderr: r.stderr ?? "" };
}
"#;

const TS_CONFIG: &str = r#"export default { test: { include: [".attestmr_hidden/**/*.test.ts"], globals: true, testTimeout: 20000 } };
"#;

const PY_STUB_SERVER: &str = r#"import http.server, json, sys
class H(http.server.BaseHTTPRequestHandler):
    def _r(self):
        body = json.dumps({"error": "not implemented: contract stub"}).encode()
        self.send_response(501); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
    do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = do_HEAD = do_OPTIONS = _r
    def log_message(self, *a): pass
http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), H).serve_forever()
"#;

const PY_STUB_CLI: &str =
    "import sys\nprint('not implemented: contract stub', file=sys.stderr)\nsys.exit(70)\n";

const TS_STUB_SERVER: &str = r#"require("node:http").createServer((q, s) => { s.writeHead(501, {"content-type": "application/json"}); s.end(JSON.stringify({error: "not implemented: contract stub"})); }).listen(Number(process.argv[2]), "127.0.0.1");
"#;

const TS_STUB_CLI: &str = "console.error('not implemented: contract stub'); process.exit(70);\n";

/// What the run needs beyond the tests themselves.
#[derive(Debug, Clone, Default)]
pub struct RunPlan {
    /// Project install commands (registry network). Stubs need none.
    pub install_commands: Vec<String>,
    /// Shell command that starts the service, when the contract has endpoints.
    pub serve_command: Option<String>,
    pub serve_port: u16,
    /// Value of ATTESTMR_CLI.
    pub cli_command: Option<String>,
    /// The application under test in its own container (black-box tests of
    /// a service written in another language); it listens on `serve_port`.
    pub service: Option<attestmr_sandbox::ServiceSpec>,
    /// The service also runs the CLI bridge.
    pub cli_bridge: bool,
    /// Databases, caches and brokers on the same private network.
    pub dependencies: Vec<attestmr_sandbox::ServiceSpec>,
    /// `[project] env`, exported before the service and the tests start.
    pub env: std::collections::BTreeMap<String, String>,
    /// Every container in one network namespace (`[project] shared_localhost`).
    pub shared_localhost: bool,
}

pub fn has_http(contract: &InterfaceContract) -> bool {
    contract
        .items
        .iter()
        .any(|i| matches!(i, ContractItem::HttpEndpoint { .. }))
}

pub fn has_cli(contract: &InterfaceContract) -> bool {
    contract
        .items
        .iter()
        .any(|i| matches!(i, ContractItem::CliCommand { .. }))
}

fn write(root: &Path, rel: &str, content: &str) -> std::io::Result<()> {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(p, content)
}

/// Writes the harness and the given tests under `root/.attestmr_hidden`.
pub fn write_tests(
    root: &Path,
    language: TestLanguage,
    tests: &[&HiddenTest],
) -> std::io::Result<()> {
    write_suite_to(root, HIDDEN_DIR, language, tests)
}

/// Writes the harness and tests under `root/dir`, e.g. to publish the hidden
/// suite as a permanent acceptance suite.
pub fn write_suite_to(
    root: &Path,
    dir: &str,
    language: TestLanguage,
    tests: &[&HiddenTest],
) -> std::io::Result<()> {
    match language {
        TestLanguage::Python | TestLanguage::Native => {
            write(root, &format!("{dir}/conftest.py"), PY_CONFTEST)?
        }
        TestLanguage::TypeScript => {
            write(root, &format!("{dir}/harness.ts"), TS_HARNESS)?;
            write(
                root,
                &format!("{dir}/vitest.config.mjs"),
                &TS_CONFIG.replace(HIDDEN_DIR, dir),
            )?;
        }
    }
    for t in tests {
        write(
            root,
            &format!("{dir}/{}", language.file_name(&t.key)),
            &t.code,
        )?;
    }
    Ok(())
}

/// Free functions, and methods by class, of one module.
type ModuleStubs = (Vec<String>, BTreeMap<String, Vec<String>>);

/// Writes stubs for the contract: functions raise "not implemented", the CLI
/// exits 70, the service answers 501. Stub parameters are variadic so a stub
/// never fails to import whatever the drafted signature says.
pub fn write_stubs(
    root: &Path,
    language: TestLanguage,
    contract: &InterfaceContract,
) -> std::io::Result<RunPlan> {
    let mut modules: BTreeMap<String, ModuleStubs> = BTreeMap::new();
    for item in &contract.items {
        if let ContractItem::Function { module, name, .. } = item {
            let entry = modules.entry(module.clone()).or_default();
            match name.split_once('.').or_else(|| name.split_once("::")) {
                Some((class, method)) => entry
                    .1
                    .entry(class.to_owned())
                    .or_default()
                    .push(method.to_owned()),
                None => entry.0.push(name.clone()),
            }
        }
    }
    for (module, (functions, classes)) in &modules {
        match language {
            TestLanguage::Python | TestLanguage::Native => {
                let parts: Vec<&str> = module.split('.').filter(|p| !p.is_empty()).collect();
                for i in 1..parts.len() {
                    let init = format!("{}/__init__.py", parts[..i].join("/"));
                    if !root.join(&init).exists() {
                        write(root, &init, "")?;
                    }
                }
                let mut src = String::from(
                    "# Contract stub generated by AttestMR for test validation.\n\
                     class _NotImplemented:\n    def __init__(self, *args, **kwargs):\n        raise NotImplementedError(\"contract stub\")\n\n\
                     def __getattr__(name):\n    if name.startswith(\"__\"):\n        raise AttributeError(name)\n    return type(name, (_NotImplemented,), {})\n\n",
                );
                for f in functions {
                    src.push_str(&format!("def {f}(*args, **kwargs):\n    raise NotImplementedError(\"contract stub\")\n\n"));
                }
                for (class, methods) in classes {
                    src.push_str(&format!(
                        "class {class}:\n    def __init__(self, *args, **kwargs):\n        pass\n"
                    ));
                    for m in methods.iter().filter(|m| m.as_str() != "__init__") {
                        src.push_str(&format!("    def {m}(self, *args, **kwargs):\n        raise NotImplementedError(\"contract stub\")\n"));
                    }
                    src.push('\n');
                }
                write(root, &format!("{}.py", parts.join("/")), &src)?;
            }
            TestLanguage::TypeScript => {
                let path = module
                    .trim_start_matches("./")
                    .trim_end_matches(".ts")
                    .trim_end_matches(".js");
                let mut src =
                    String::from("// Contract stub generated by AttestMR for test validation.\n");
                for f in functions {
                    src.push_str(&format!(
                        "export function {f}(..._args: unknown[]): never {{\n  throw new Error(\"not implemented: contract stub\");\n}}\n"
                    ));
                }
                for (class, methods) in classes {
                    src.push_str(&format!(
                        "export class {class} {{\n  constructor(..._args: unknown[]) {{}}\n"
                    ));
                    for m in methods.iter().filter(|m| m.as_str() != "constructor") {
                        src.push_str(&format!("  {m}(..._args: unknown[]): never {{\n    throw new Error(\"not implemented: contract stub\");\n  }}\n"));
                    }
                    src.push_str("}\n");
                }
                write(root, &format!("{path}.ts"), &src)?;
            }
        }
    }
    let port = 18080;
    let (server, cli, runtime) = match language {
        TestLanguage::Python | TestLanguage::Native => (PY_STUB_SERVER, PY_STUB_CLI, "python"),
        TestLanguage::TypeScript => (TS_STUB_SERVER, TS_STUB_CLI, "node"),
    };
    let ext = if language == TestLanguage::Python {
        "py"
    } else {
        "cjs"
    };
    write(root, &format!("{STUB_DIR}/server.{ext}"), server)?;
    write(root, &format!("{STUB_DIR}/cli.{ext}"), cli)?;
    Ok(RunPlan {
        install_commands: Vec::new(),
        serve_command: has_http(contract)
            .then(|| format!("{runtime} /work/{STUB_DIR}/server.{ext} {port}")),
        serve_port: port,
        cli_command: has_cli(contract).then(|| format!("{runtime} /work/{STUB_DIR}/cli.{ext}")),
        service: None,
        cli_bridge: false,
        ..RunPlan::default()
    })
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn image(config: &SandboxConfig, language: TestLanguage) -> String {
    let lang = match language {
        TestLanguage::Python | TestLanguage::Native => Language::Python,
        TestLanguage::TypeScript => Language::Typescript,
    };
    config
        .images
        .get(&lang)
        .cloned()
        .unwrap_or_else(|| match language {
            TestLanguage::Python | TestLanguage::Native => "python:3.13-slim".into(),
            TestLanguage::TypeScript => "node:22-slim".into(),
        })
}

fn spec(
    config: &SandboxConfig,
    language: TestLanguage,
    root: &Path,
    script: String,
    network: Network,
) -> SandboxSpec {
    SandboxSpec {
        image: image(config, language),
        command: vec!["sh".into(), "-c".into(), script],
        workdir: root.to_path_buf(),
        env: BTreeMap::new(),
        network,
        limits: Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: Vec::new(),
        docker: None,
    }
}

/// Installs the test framework and project dependencies (registry network
/// only), then runs the hidden tests with the network off.
pub async fn run_tests(
    sandbox: &dyn Sandbox,
    config: &SandboxConfig,
    language: TestLanguage,
    root: &Path,
    plan: &RunPlan,
) -> Result<(Output, Option<String>), attestmr_sandbox::SandboxError> {
    // Network is opened only when something must be installed: images that
    // already ship the framework and projects without install steps run offline.
    let probe = match language {
        TestLanguage::Python | TestLanguage::Native => "python -c 'import pytest' 2>/dev/null",
        TestLanguage::TypeScript => "test -x ./node_modules/.bin/vitest",
    };
    let has_framework = sandbox
        .run(&spec(
            config,
            language,
            root,
            probe.to_owned(),
            Network::Off,
        ))
        .await?
        .success();
    let mut install = plan.install_commands.clone();
    if !has_framework {
        install.push(match language {
            TestLanguage::Python | TestLanguage::Native => "pip install --quiet --disable-pip-version-check --target /work/.pg-deps 'pytest>=8,<9'".into(),
            TestLanguage::TypeScript => "npm install --no-save --no-audit --no-fund --loglevel=error 'vitest@^3'".into(),
        });
    }
    if !install.is_empty() {
        // The test framework is AttestMR's own tool, so its registry is
        // reachable even when the project's language uses another one (a
        // Java project's configuration lists only Maven's). Air-gapped
        // setups keep their own mirror.
        let mut hosts = config.registries.clone();
        if !has_framework {
            let own = match language {
                TestLanguage::Python | TestLanguage::Native => {
                    attestmr_core::config::Language::Python
                }
                TestLanguage::TypeScript => attestmr_core::config::Language::Typescript,
            };
            for h in attestmr_core::languages::profile(own).registries {
                if !hosts.iter().any(|x| x == h) && attestmr_core::privacy::check_host(h).is_ok() {
                    hosts.push((*h).to_owned());
                }
            }
        }
        let install_out = sandbox
            .run(&spec(
                config,
                language,
                root,
                format!("set -e\n{}", install.join("\n")),
                Network::Registries(hosts),
            ))
            .await?;
        if !install_out.success() {
            return Ok((install_out, None));
        }
    }

    let mut script = String::from("export PYTHONPATH=/work/.pg-deps:/work:/work/src\n");
    for (k, v) in &plan.env {
        if k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            script.push_str(&format!("export {k}={}\n", quote(v)));
        }
    }
    if let Some(cli) = &plan.cli_command {
        script.push_str(&format!("export ATTESTMR_CLI={}\n", quote(cli)));
    }
    if let (Some(svc), true) = (&plan.service, plan.cli_bridge) {
        let port = crate::hidden::bridge::PORT;
        script.push_str(&format!(
            "export ATTESTMR_CLI_BRIDGE=http://{}:{port}/\n",
            svc.alias
        ));
        script.push_str(&format!(
            "python -c \"import socket,time\nfor _ in range(1800):\n    try:\n        socket.create_connection(('{a}',{port}),0.2).close(); break\n    except OSError: time.sleep(0.1)\"\n",
            a = svc.alias
        ));
    }
    // With a service container, serve_command only says that it serves HTTP.
    if let Some(svc) = plan
        .service
        .as_ref()
        .filter(|_| plan.serve_command.is_some())
    {
        script.push_str(&format!(
            "export ATTESTMR_BASE_URL=http://{}:{}\n",
            svc.alias, plan.serve_port
        ));
        // A JVM or .NET service can take a minute to start; wait up to 180 s.
        script.push_str(&format!(
            "python -c \"import socket,time\nfor _ in range(1800):\n    try:\n        socket.create_connection(('{a}',{p}),0.2).close(); break\n    except OSError: time.sleep(0.1)\"\n",
            a = svc.alias,
            p = plan.serve_port
        ));
    } else if let Some(serve) = &plan.serve_command {
        script.push_str(&format!(
            "export ATTESTMR_BASE_URL=http://127.0.0.1:{}\n",
            plan.serve_port
        ));
        script.push_str(&format!("( {serve} ) >/tmp/pg-serve.log 2>&1 &\n"));
        // Wait up to 30 s for the port, using whichever runtime the image has.
        let wait = match language {
            TestLanguage::Python | TestLanguage::Native => format!(
                "python -c \"import socket,time\nfor _ in range(300):\n    try:\n        socket.create_connection(('127.0.0.1',{p}),0.2).close(); break\n    except OSError: time.sleep(0.1)\"",
                p = plan.serve_port
            ),
            TestLanguage::TypeScript => format!(
                "node -e \"const n=require('net');let i=0;(function t(){{const s=n.connect({p},'127.0.0.1',()=>{{s.end();}});s.on('error',()=>{{if(++i<300)setTimeout(t,100)}})}})()\"",
                p = plan.serve_port
            ),
        };
        script.push_str(&wait);
        script.push('\n');
    }
    script.push_str(match language {
        TestLanguage::Python | TestLanguage::Native => "python -m pytest .attestmr_hidden -p no:cacheprovider -q --junitxml=/work/.pg-junit.xml\n",
        TestLanguage::TypeScript => "./node_modules/.bin/vitest run --config .attestmr_hidden/vitest.config.mjs --reporter=junit --outputFile=/work/.pg-junit.xml\n",
    });
    let containers: Vec<attestmr_sandbox::ServiceSpec> = plan
        .service
        .iter()
        .cloned()
        .chain(plan.dependencies.iter().cloned())
        .collect();
    let network = Network::with_services(containers, plan.shared_localhost);
    let out = sandbox
        .run(&spec(config, language, root, script, network))
        .await?;
    let junit = std::fs::read_to_string(root.join(JUNIT)).ok();
    Ok((out, junit))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    Passed,
    /// Ran and failed; `message` is the failure text.
    Failed {
        message: String,
    },
    /// Could not be collected or errored outside the test body.
    Error {
        message: String,
    },
    Skipped,
}

/// Per-test outcomes from a JUnit report. Tests missing from the report were
/// not collected (syntax or import error).
pub fn outcomes(
    junit: Option<&str>,
    tests: &[&HiddenTest],
    language: TestLanguage,
) -> BTreeMap<String, Outcome> {
    let mut out = BTreeMap::new();
    let doc = junit.and_then(|j| roxmltree::Document::parse(j).ok());
    for t in tests {
        let tag = format!("[{} c{}]", t.requirement, t.criterion);
        let file = language.file_name(&t.key);
        let case = doc.as_ref().and_then(|d| {
            d.descendants()
                .filter(|n| n.has_tag_name("testcase"))
                .find(|n| {
                    let name = n.attribute("name").unwrap_or("");
                    let class = n.attribute("classname").unwrap_or("");
                    let file_attr = n.attribute("file").unwrap_or("");
                    name.contains(&t.key)
                        || class.contains(&t.key)
                        || file_attr.contains(&file)
                        || (language == TestLanguage::TypeScript
                            && name.contains(&tag)
                            && class.contains(&t.key))
                })
        });
        let outcome = match case {
            None => Outcome::Error {
                message: "the test was not collected (syntax or import error)".into(),
            },
            Some(c) => {
                let text = |n: roxmltree::Node| {
                    let m = n.attribute("message").unwrap_or("");
                    let body = n.text().unwrap_or("");
                    let s = format!("{m}\n{body}");
                    s.chars().take(4000).collect::<String>()
                };
                if let Some(f) = c.children().find(|n| n.has_tag_name("failure")) {
                    Outcome::Failed { message: text(f) }
                } else if let Some(e) = c.children().find(|n| n.has_tag_name("error")) {
                    Outcome::Error { message: text(e) }
                } else if c.children().any(|n| n.has_tag_name("skipped")) {
                    Outcome::Skipped
                } else {
                    Outcome::Passed
                }
            }
        };
        out.insert(t.key.clone(), outcome);
    }
    // A collection error in a file shows up as a file-level error entry.
    if let Some(d) = &doc {
        for case in d.descendants().filter(|n| n.has_tag_name("testcase")) {
            let name = case.attribute("name").unwrap_or("");
            let class = case.attribute("classname").unwrap_or("");
            if let Some(e) = case.children().find(|n| n.has_tag_name("error")) {
                for t in tests {
                    let module_level = name.ends_with(&t.key) && class.is_empty()
                        || name.contains(&format!("{}.py", t.key));
                    if module_level {
                        out.insert(
                            t.key.clone(),
                            Outcome::Error {
                                message: format!(
                                    "{}\n{}",
                                    e.attribute("message").unwrap_or(""),
                                    e.text().unwrap_or("")
                                )
                                .chars()
                                .take(4000)
                                .collect(),
                            },
                        );
                    }
                }
            }
        }
    }
    out
}

/// Whether a failure on the stubs shows the test reached the contract (as
/// opposed to failing because of its own bug).
pub fn reached_stub(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("notimplementederror")
        || m.contains("not implemented")
        || m.contains("contract stub")
        || m.contains("501")
        || m.contains(&format!(" {STUB_CLI_EXIT} "))
        || m.contains(&format!("{STUB_CLI_EXIT} =="))
        || m.contains(&format!("== {STUB_CLI_EXIT}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(key: &str) -> HiddenTest {
        HiddenTest {
            key: key.into(),
            requirement: "REQ-001".into(),
            criterion: 1,
            code: String::new(),
            path: None,
        }
    }

    #[test]
    fn pytest_junit_outcomes() {
        let junit = r#"<testsuites><testsuite>
            <testcase classname="test_req001_c1_a" name="test_req001_c1_a"><failure message="NotImplementedError: contract stub">trace</failure></testcase>
            <testcase classname="test_req001_c1_b" name="test_req001_c1_b"/>
            <testcase classname="" name=".attestmr_hidden.test_req001_c1_c"><error message="collection failure">SyntaxError</error></testcase>
        </testsuite></testsuites>"#;
        let (a, b, c, d) = (
            t("test_req001_c1_a"),
            t("test_req001_c1_b"),
            t("test_req001_c1_c"),
            t("test_req001_c1_d"),
        );
        let o = outcomes(Some(junit), &[&a, &b, &c, &d], TestLanguage::Python);
        assert!(
            matches!(&o["test_req001_c1_a"], Outcome::Failed { message } if reached_stub(message))
        );
        assert_eq!(o["test_req001_c1_b"], Outcome::Passed);
        assert!(matches!(o["test_req001_c1_c"], Outcome::Error { .. }));
        assert!(matches!(o["test_req001_c1_d"], Outcome::Error { .. }));
    }

    #[test]
    fn python_stubs_cover_functions_methods_and_unknown_types() {
        let dir = tempfile::tempdir().unwrap();
        let contract: InterfaceContract = serde_json::from_value(serde_json::json!({"items": [
            {"kind": "function", "module": "leave.service", "name": "submit", "signature": "def submit(x: Foo) -> Bar", "params": [], "returns": "Bar", "description": "", "requirements": []},
            {"kind": "function", "module": "leave.service", "name": "Ledger.balance", "signature": "def balance(self) -> int", "params": [], "returns": "int", "description": "", "requirements": []},
            {"kind": "cli_command", "command": "leave export", "exit_codes": [], "description": "", "requirements": []}
        ]}))
        .unwrap();
        let plan = write_stubs(dir.path(), TestLanguage::Python, &contract).unwrap();
        let src = std::fs::read_to_string(dir.path().join("leave/service.py")).unwrap();
        assert!(src.contains("def submit(*args, **kwargs):"));
        assert!(
            src.contains("class Ledger:") && src.contains("def balance(self, *args, **kwargs):")
        );
        assert!(src.contains("def __getattr__(name):"));
        assert!(dir.path().join("leave/__init__.py").exists());
        assert!(plan.cli_command.unwrap().contains(".attestmr_stub/cli.py"));
        assert!(plan.serve_command.is_none());
    }
}
