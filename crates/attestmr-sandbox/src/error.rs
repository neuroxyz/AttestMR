#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error("no container runtime found: install docker or podman")]
    NoRuntime,
    #[error("container runtime {runtime} is not usable: {message}")]
    RuntimeUnavailable { runtime: String, message: String },
    #[error("invalid sandbox spec: {0}")]
    InvalidSpec(String),
    #[error(
        "network steps need [sandbox] egress_proxy_image (an image containing the attestmr binary)"
    )]
    NoProxyImage,
    #[error("failed to start {what}: {message}")]
    Spawn { what: String, message: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
