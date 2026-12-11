//! TurboCull desktop: the egui user interface, display and native platform adapters.
//!
//! Author: ratdon. Co-authors: Claude Opus, GPT Astra, GPT Sol, GPT Terra, Nvidia Nemotron.
//! Licence: Unlicense OR MIT OR Apache-2.0, at your option.

pub mod analysis_lane;
pub mod constants;
pub mod decode_memory;
pub mod graphics;
pub mod heif_decoder;
pub mod icon_art;
pub mod job_speed;
pub mod peaking;
pub mod platform;
pub mod preview_decode;
pub mod preview_worker;
#[doc(hidden)]
pub mod scan_grid_trace;
pub mod spawn;
pub mod summaries;
pub mod types;
pub mod zone_picker;
