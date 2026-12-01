//! A scripted sandbox. Rules match on the joined command line; the first rule
//! whose pattern is contained in it decides the output. Rules can also act on
//! the spec (e.g. edit files in the workdir) to imitate an agent or a tool.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use attestmr_sandbox::{Output, Sandbox, SandboxError, SandboxSpec};

type Rule = Arc<dyn Fn(&SandboxSpec) -> Output + Send + Sync>;

#[derive(Default)]
pub struct FakeSandbox {
    rules: Mutex<Vec<(String, Rule)>>,
    calls: Mutex<Vec<SandboxSpec>>,
}

impl FakeSandbox {
    pub fn new() -> Self {
        Self::default()
    }

    /// Commands containing `pattern` produce `output`.
    pub fn on(&self, pattern: &str, output: Output) -> &Self {
        self.on_fn(pattern, move |_| output.clone())
    }

    /// Commands containing `pattern` run `f`, which may touch `spec.workdir`.
    pub fn on_fn(
        &self,
        pattern: &str,
        f: impl Fn(&SandboxSpec) -> Output + Send + Sync + 'static,
    ) -> &Self {
        self.rules
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((pattern.to_owned(), Arc::new(f)));
        self
    }

    pub fn calls(&self) -> Vec<SandboxSpec> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn ok(stdout: &str) -> Output {
        Output {
            exit_code: Some(0),
            stdout: stdout.to_owned(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            duration: Duration::from_millis(1),
            timed_out: false,
        }
    }

    pub fn fail(code: i32, stderr: &str) -> Output {
        Output {
            exit_code: Some(code),
            stderr: stderr.to_owned(),
            ..Self::ok("")
        }
    }

    pub fn timeout() -> Output {
        Output {
            exit_code: None,
            timed_out: true,
            ..Self::ok("")
        }
    }
}

#[async_trait]
impl Sandbox for FakeSandbox {
    async fn run(&self, spec: &SandboxSpec) -> Result<Output, SandboxError> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(spec.clone());
        let line = spec.command.join(" ");
        let rule = self
            .rules
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(p, _)| line.contains(p.as_str()))
            .map(|(_, r)| r.clone());
        match rule {
            Some(r) => Ok(r(spec)),
            None => Err(SandboxError::InvalidSpec(format!(
                "FakeSandbox has no rule for {line:?}"
            ))),
        }
    }
}
