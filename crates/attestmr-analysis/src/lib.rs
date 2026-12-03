//! Syntax-tree parsing, diff analysis, cheating detection and risk scoring.

pub mod api_diff;
pub mod backtest;
pub mod blindspots;
pub mod cheating;
pub mod codemap;
pub mod diff;
pub mod generated;
pub mod inject;
pub mod interface;
pub mod memory;
pub mod migrations;
pub mod orm;
pub mod privacy;
pub mod project;
pub mod risk;
pub mod rng;
pub mod rules;
pub mod safety_leads;
pub mod scope;
pub mod security_leads;
pub mod syntax;

pub use interface::{public_interface, InterfaceSummary, Symbol, SymbolKind};
pub use syntax::{language_for_path, SourceLanguage};
