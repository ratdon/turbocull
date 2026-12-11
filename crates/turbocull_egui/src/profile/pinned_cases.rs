use super::*;

#[test]
#[ignore = "requires an approved contiguous RAW burst and a native GPU; run with --release"]
fn profile_pinned_fullscreen_baseline() {
    profile(None, false, false, false);
}

#[test]
#[ignore = "requires an approved contiguous RAW burst and a native GPU; run with --release"]
fn profile_pinned_fullscreen_five_slots() {
    profile(Some(Mode::Gpu), false, false, false);
}

#[cfg(windows)]
#[test]
#[ignore = "opens a native window and requires an approved RAW burst and GPU"]
fn profile_pinned_native_baseline() {
    profile(None, true, false, false);
}

#[cfg(windows)]
#[test]
#[ignore = "opens a native window and requires an approved RAW burst and GPU"]
fn profile_pinned_native_five_slots() {
    profile(Some(Mode::Gpu), true, false, false);
}

#[test]
#[ignore = "requires integrated and discrete GPUs and TURBOCULL_PROFILE_FOLDER"]
fn profile_pinned_cross_adapter() {
    profile(Some(Mode::Gpu), false, true, true);
}

#[test]
#[ignore = "requires an approved RAW burst and integrated GPU"]
fn profile_pinned_compare_offscreen_direct() {
    profile(None, false, false, true);
}

#[test]
#[ignore = "requires an approved RAW burst and integrated GPU"]
fn profile_pinned_compare_offscreen_cpu_ram() {
    profile(Some(Mode::CpuRam), false, false, true);
}

#[test]
#[ignore = "requires an approved RAW burst and integrated GPU"]
fn profile_pinned_compare_offscreen_intel_planar_ram() {
    profile(Some(Mode::PlanarRam), false, false, true);
}

#[test]
#[ignore = "requires an approved RAW burst and integrated GPU"]
fn profile_pinned_compare_offscreen_intel_rgba_ram() {
    profile(Some(Mode::GpuRam), false, false, true);
}

#[test]
#[ignore = "requires an approved RAW burst and discrete GPU"]
fn profile_pinned_compare_offscreen_nvidia_gpu() {
    profile(Some(Mode::Gpu), false, false, false);
}

#[cfg(windows)]
#[test]
#[ignore = "opens a native window and requires an approved RAW burst and integrated GPU"]
fn profile_pinned_native_intel_direct() {
    profile(None, true, false, true);
}

#[cfg(windows)]
#[test]
#[ignore = "opens a native window and requires an approved RAW burst and integrated GPU"]
fn profile_pinned_native_cpu_ram() {
    profile(Some(Mode::CpuRam), true, false, true);
}

#[cfg(windows)]
#[test]
#[ignore = "opens a native window and requires an approved RAW burst and integrated GPU"]
fn profile_pinned_native_intel_planar_ram() {
    profile(Some(Mode::PlanarRam), true, false, true);
}

#[cfg(windows)]
#[test]
#[ignore = "opens a native window and requires an approved RAW burst and integrated GPU"]
fn profile_pinned_native_intel_rgba_ram() {
    profile(Some(Mode::GpuRam), true, false, true);
}
