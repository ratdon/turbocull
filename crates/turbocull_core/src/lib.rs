//! TurboCull core: headless photo matching, decisions, database, jobs and transfer policy.
//!
//! Author: ratdon. Co-authors: Claude Opus, GPT Astra, GPT Sol, GPT Terra, Nvidia Nemotron.
//! Licence: Unlicense OR MIT OR Apache-2.0, at your option.

#![forbid(unsafe_code)]

pub mod analysis;
pub mod db;
pub mod decode_memory;
pub mod discovery;
pub mod export;
pub mod filesystem;
pub mod inspection;
pub mod jobs;
pub mod last_view;
pub mod layout;
pub mod naming;
pub mod preview;
pub mod preview_sources;
pub mod preview_window;
pub mod problems;
#[cfg(feature = "profiling")]
pub mod profiling;
pub mod recent_paths;
pub mod recent_templates;
pub mod review;
pub mod rotation;
pub mod settings;
pub mod skimming;
pub mod stacking;
pub mod thumbnails;
pub mod transfer;
pub mod xmp;
