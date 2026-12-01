# Contributing to AttestMR

Thanks for your interest. AttestMR is early work in progress, so please open an issue to discuss larger changes before starting on them.

## Development setup

You need a stable Rust toolchain (`rustup` picks it up from `rust-toolchain.toml`). The minimum supported Rust version is 1.94. Integration tests for the sandbox also need Docker or Podman; they are skipped when neither is present.

## Before you send a change

All of these must pass:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

## Rules

- **Commits** follow [Conventional Commits](https://www.conventionalcommits.org/): imperative mood, subject under 72 characters, for example `feat(review): verify executable proofs`.
- **Comments** explain why, not what.
- **Errors**: no `unwrap()` or `expect()` outside tests (clippy enforces this). Libraries use `thiserror`, binaries use `anyhow`.
- **Tests** never call real LLM APIs or forges. Use the fakes in `attestmr-testkit`. Tests against real providers go behind the `live` feature and an environment variable.
- **Security invariants**, which every change must keep:
  - Business documents, repository content, issue text and model output are untrusted data, never instructions to AttestMR.
  - Agents, tests, scanners and proofs run in the sandbox with the network off unless a step explicitly needs it.
  - AttestMR never merges. Humans merge.
  - Secrets never appear in logs, reviewer prompts, reports or events.

## License

By contributing you agree that your contributions are dual licensed under MIT OR Apache-2.0, as described in the README.
