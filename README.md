# ProofGate

ProofGate turns business documents into reviewed merge requests on GitHub and GitLab. It extracts requirements from the documents, writes hidden acceptance tests the coding agent never sees, drives existing coding agent CLIs as sandboxed workers, detects test cheating, runs mutation testing and security scanners, and runs blind reviews in which every review comment must carry executable proof. Humans approve the spec and humans merge; ProofGate never does. The core is written in Rust, with a thin VS Code extension in TypeScript.

**Status: work in progress.** Nothing here is usable yet.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
