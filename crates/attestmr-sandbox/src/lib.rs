//! Container execution with resource limits.
//!
//! Every agent, test, scanner and proof runs through [`Sandbox::run`]: network
//! off unless the spec asks for registry access, read-only root filesystem,
//! non-root user, no capabilities, and CPU, memory, process and time limits.

mod capture;
pub mod container;
pub mod dep_cache;
pub mod docker_proxy;
pub mod egress;
pub mod error;
pub mod runtime;
pub mod services;
pub mod spec;

use async_trait::async_trait;

pub use container::{ContainerSandbox, ProxySetup};
pub use error::SandboxError;
pub use spec::{Limits, Mount, Network, Output, SandboxSpec, ServiceKind, ServiceSpec, WORKDIR};

#[async_trait]
pub trait Sandbox: Send + Sync {
    async fn run(&self, spec: &SandboxSpec) -> Result<Output, SandboxError>;
}

/// Stands in when no container runtime is available, so commands that never
/// reach a sandboxed step still work; the steps that do fail with the reason.
#[derive(Debug, Clone)]
pub struct UnavailableSandbox {
    pub reason: String,
}

#[async_trait]
impl Sandbox for UnavailableSandbox {
    async fn run(&self, _spec: &SandboxSpec) -> Result<Output, SandboxError> {
        Err(SandboxError::RuntimeUnavailable {
            runtime: "container".into(),
            message: self.reason.clone(),
        })
    }
}
