//! Container execution with resource limits.
//!
//! Every agent, test, scanner and proof runs through [`Sandbox::run`]: network
//! off unless the spec asks for registry access, read-only root filesystem,
//! non-root user, no capabilities, and CPU, memory, process and time limits.

mod capture;
pub mod container;
pub mod egress;
pub mod error;
pub mod runtime;
pub mod spec;

use async_trait::async_trait;

pub use container::{ContainerSandbox, ProxySetup};
pub use error::SandboxError;
pub use spec::{Limits, Mount, Network, Output, SandboxSpec, WORKDIR};

#[async_trait]
pub trait Sandbox: Send + Sync {
    async fn run(&self, spec: &SandboxSpec) -> Result<Output, SandboxError>;
}
