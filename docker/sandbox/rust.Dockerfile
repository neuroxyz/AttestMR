# Sandbox image for Rust repositories.
FROM rust:1-slim
RUN rustup component add clippy rustfmt llvm-tools-preview \
 && cargo install --locked cargo-llvm-cov cargo-mutants cargo-audit \
 && rm -rf /usr/local/cargo/registry
RUN useradd --uid 10001 --create-home sandbox
USER 10001
