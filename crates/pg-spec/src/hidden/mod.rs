//! Hidden acceptance tests: an exam the coder never sees.

pub mod author;
pub mod conventions;
pub mod lint;
pub mod model;
pub mod seal;
pub mod step;
pub mod workspace;

pub use author::{author_suite, AuthorContext, HiddenError};
pub use model::{HiddenSuite, HiddenTest, TestLanguage};
pub use seal::{keygen, seal, unseal, Manifest};
pub use step::{check_model_independence, HiddenServices, HiddenTestsStep};
