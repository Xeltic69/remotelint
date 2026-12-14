//! remotelint: static exploit linter for Roblox RemoteEvent / RemoteFunction
//! server handlers written in Luau.
//!
//! ```
//! use remotelint::{Config, lint_source};
//!
//! let src = r#"
//! Remotes.Damage.OnServerEvent:Connect(function(player, target, amount)
//!     target.Humanoid:TakeDamage(amount)
//! end)
//! "#;
//! let report = lint_source(src, "Combat.server.luau", &Config::default()).unwrap();
//! assert!(report.findings.iter().any(|f| f.rule_id == "RL004"));
//! ```

pub mod analyze;
pub mod modules;
pub mod config;
pub mod output;
pub mod place;
pub mod rojo;
pub mod rules;
pub mod scan;
pub mod subprocess;
pub mod suppress;

pub use analyze::{FileReport, Finding, ParseFailure, lint_source, lint_source_in};
pub use config::Config;
pub use rules::{Level, RULES, Rule};
pub use scan::{
    Report, ScanProgress, lint_paths, lint_paths_with_decoder, lint_roots_with_decoder,
    lint_roots_with_progress,
};
