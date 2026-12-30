//! SecondBrain: private project context, decisions and tasks for coding agents,
//! kept outside the repositories and shared by the CLI (`sb`) and an MCP server (`sb mcp`).

pub mod actor;
pub mod block;
pub mod check;
mod checkpoint;
pub mod cli;
pub mod date;
pub mod doctor;
mod executable;
mod findings;
pub mod git;
pub mod guide;
pub mod index;
pub mod kb;
pub mod mcp;
pub mod mcp_install;
pub mod ops;
mod orchestrate;
pub mod portable;
mod prepare;
pub mod profiles;
mod round;
pub mod run;
pub mod skills;
pub mod source_id;
pub mod start;
pub mod store;
pub mod style;
pub mod sync;
pub mod task;
#[cfg(test)]
#[path = "../tests/temp/mod.rs"]
pub(crate) mod temp;
