pub mod basedeps;
pub mod config;
pub mod coverage;
pub mod digest;
pub mod environment;
pub mod framework;
pub mod git;
pub mod goanalysis;
pub mod goscript;
pub mod inline;
pub mod integrity;
pub mod javaanalysis;
pub mod javasummary;
pub mod jsanalysis;
pub mod jsscript;
pub mod model;
pub mod mutation;
pub mod mutation_runner;
pub mod phpanalysis;
pub mod phpscript;
pub mod policy;
pub mod provenance;
pub mod pyanalysis;
pub mod pyscript;
pub mod report;
pub mod rubyanalysis;
pub mod rubyscript;
pub mod run;
pub mod runner;
pub mod rustanalysis;
pub mod selection;
pub mod signing;
pub mod testshape;
pub mod verify;

pub use config::Config;
pub use git::{GitRepo, WorktreeGuard};
pub use model::*;
pub use runner::CommandSpec;
pub use verify::{inspect_repository, verify_repository, VerifyOptions};

/// Convenience alias so downstream crates and tests do not need to depend on
/// `anyhow` directly just to name the error type of a fallible core operation.
pub type Result<T> = anyhow::Result<T>;
