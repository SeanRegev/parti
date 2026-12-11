//! Core of the Architect app: finds the user's own Claude Code, reads its
//! stream-json output, and (in later tasks) runs the sessions, hooks and setup.

pub mod claude;
pub mod hooks;
pub mod keeper;
pub mod mcp_config;
pub mod projects;
pub mod setup;
