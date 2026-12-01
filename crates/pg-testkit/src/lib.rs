//! Fakes for LLM providers, forges and the sandbox, plus fixture repositories.
//! Unit tests use these instead of real services.

pub mod llm;
pub mod sandbox;

pub use llm::FakeLlm;
pub use sandbox::FakeSandbox;
