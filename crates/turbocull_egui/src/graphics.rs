//! Graphics adapter choice at window start (design SET-53, SET-54).

use std::sync::Arc;

use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetup};
use eframe::wgpu::{self, Backend, DeviceType, PowerPreference};
use turbocull_core::settings::GraphicsAdapter;

/// The `WGPU_POWER_PREF` environment variable, when set, overrides the setting.
pub fn power_preference(
    adapter: GraphicsAdapter,
    environment: Option<PowerPreference>,
) -> PowerPreference {
    environment.unwrap_or(match adapter {
        GraphicsAdapter::PowerSaving => PowerPreference::LowPower,
        GraphicsAdapter::HighPerformance => PowerPreference::HighPerformance,
    })
}

/// Unknown or virtual devices may hide the physical GPU type.
pub fn no_dedicated_gpu(
    active: DeviceType,
    available: impl IntoIterator<Item = DeviceType>,
) -> bool {
    std::iter::once(active)
        .chain(available)
        .all(|device| matches!(device, DeviceType::IntegratedGpu | DeviceType::Cpu))
}

/// The `eframe` wgpu setup that asks the driver for the chosen adapter.
pub fn wgpu_options(adapter: GraphicsAdapter) -> WgpuConfiguration {
    let mut options = WgpuConfiguration::default();
    if let WgpuSetup::CreateNew(setup) = &mut options.wgpu_setup {
        let preference = power_preference(adapter, PowerPreference::from_env());
        setup.power_preference = preference;
        if cfg!(windows) {
            setup.native_adapter_selector = Some(Arc::new(move |adapters, surface| {
                select_adapter(adapters, surface, preference)
            }));
        }
    }
    options
}

pub fn startup_error(error: &eframe::Error) -> String {
    use eframe::egui_wgpu::WgpuError;
    let stage = match error {
        eframe::Error::Wgpu(WgpuError::RequestDeviceError(_)) => "initialize the graphics device",
        eframe::Error::Wgpu(
            WgpuError::RequestAdapterError(_) | WgpuError::CustomNativeAdapterSelectionError(_),
        ) => "select a graphics adapter",
        eframe::Error::Wgpu(_) => "set up the graphics surface",
        _ => "open a desktop window",
    };
    format!("TurboCull could not {stage}: {error}")
}

/// Lower sorts first: hardware before software, then DX12 before Vulkan
/// (SET-54), then the power preference within one backend.
fn adapter_rank(backend: Backend, device: DeviceType, preference: PowerPreference) -> (u8, u8, u8) {
    let software = u8::from(device == DeviceType::Cpu);
    let backend = match backend {
        Backend::Dx12 => 0,
        Backend::Vulkan => 1,
        _ => 2,
    };
    let device = match (device, preference) {
        (DeviceType::DiscreteGpu, PowerPreference::HighPerformance)
        | (DeviceType::IntegratedGpu, PowerPreference::LowPower) => 0,
        (DeviceType::DiscreteGpu | DeviceType::IntegratedGpu, PowerPreference::None) => 0,
        (DeviceType::DiscreteGpu | DeviceType::IntegratedGpu, _) => 1,
        (DeviceType::Other, _) => 2,
        (DeviceType::VirtualGpu, _) => 3,
        (DeviceType::Cpu, _) => 4,
    };
    (software, backend, device)
}

fn select_adapter(
    adapters: &[wgpu::Adapter],
    surface: Option<&wgpu::Surface<'_>>,
    preference: PowerPreference,
) -> Result<wgpu::Adapter, String> {
    adapters
        .iter()
        .filter(|adapter| surface.is_none_or(|surface| adapter.is_surface_supported(surface)))
        .min_by_key(|adapter| {
            let info = adapter.get_info();
            adapter_rank(info.backend, info.device_type, preference)
        })
        .cloned()
        .ok_or_else(|| {
            format!(
                "no graphics adapter can draw to this window ({} found)",
                adapters.len()
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_integrated_and_software_adapters_rule_out_a_dedicated_gpu() {
        use DeviceType::{Cpu, DiscreteGpu, IntegratedGpu, Other, VirtualGpu};
        assert!(no_dedicated_gpu(IntegratedGpu, [Cpu, IntegratedGpu]));
        assert!(!no_dedicated_gpu(DiscreteGpu, [IntegratedGpu]));
        for device in [DiscreteGpu, Other, VirtualGpu] {
            assert!(!no_dedicated_gpu(IntegratedGpu, [device]));
        }
    }

    #[test]
    fn the_setting_chooses_the_adapter_unless_the_environment_overrides_it() {
        use GraphicsAdapter::{HighPerformance, PowerSaving};
        assert_eq!(
            power_preference(PowerSaving, None),
            PowerPreference::LowPower
        );
        assert_eq!(
            power_preference(HighPerformance, None),
            PowerPreference::HighPerformance
        );
        assert_eq!(
            power_preference(PowerSaving, Some(PowerPreference::HighPerformance)),
            PowerPreference::HighPerformance
        );
        assert_eq!(
            power_preference(HighPerformance, Some(PowerPreference::None)),
            PowerPreference::None
        );
    }

    #[test]
    fn the_window_setup_carries_the_chosen_preference() {
        let options = wgpu_options(GraphicsAdapter::PowerSaving);
        let WgpuSetup::CreateNew(setup) = options.wgpu_setup else {
            panic!("egui-wgpu creates its own instance by default");
        };
        let expected = power_preference(GraphicsAdapter::PowerSaving, PowerPreference::from_env());
        assert_eq!(setup.power_preference, expected);
        assert_eq!(setup.native_adapter_selector.is_some(), cfg!(windows));
    }

    #[test]
    fn dx12_wins_over_vulkan_and_vulkan_over_software() {
        use DeviceType::{Cpu, DiscreteGpu, IntegratedGpu};
        let low = PowerPreference::LowPower;
        let dx12 = adapter_rank(Backend::Dx12, IntegratedGpu, low);
        let vulkan = adapter_rank(Backend::Vulkan, IntegratedGpu, low);
        let warp = adapter_rank(Backend::Dx12, Cpu, low);
        assert!(dx12 < vulkan);
        assert!(vulkan < warp);
        assert!(adapter_rank(Backend::Dx12, DiscreteGpu, low) < vulkan);
        assert!(vulkan < adapter_rank(Backend::Gl, IntegratedGpu, low));
    }

    #[test]
    fn the_power_preference_orders_adapters_within_one_backend() {
        use DeviceType::{DiscreteGpu, IntegratedGpu};
        let rank = |device, preference| adapter_rank(Backend::Dx12, device, preference);
        let high = PowerPreference::HighPerformance;
        let low = PowerPreference::LowPower;
        assert!(rank(DiscreteGpu, high) < rank(IntegratedGpu, high));
        assert!(rank(IntegratedGpu, low) < rank(DiscreteGpu, low));
        let none = PowerPreference::None;
        assert_eq!(rank(DiscreteGpu, none), rank(IntegratedGpu, none));
    }

    #[test]
    fn no_adapter_and_no_surface_format_report_the_failed_startup_stage() {
        use eframe::egui_wgpu::WgpuError;
        let reason = select_adapter(&[], None, PowerPreference::LowPower)
            .expect_err("no adapters should give a diagnostic");
        let message = startup_error(&WgpuError::CustomNativeAdapterSelectionError(reason).into());
        assert!(message.contains("could not select a graphics adapter"));
        assert!(message.contains("0 found"));
        let message = startup_error(&WgpuError::NoSurfaceFormatsAvailable.into());
        assert!(message.contains("could not set up the graphics surface"));
        assert!(message.contains("no valid format"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a native Metal adapter"]
    fn metal_initializes_and_reports_a_device_request_failure() {
        use std::{
            future::Future,
            pin::pin,
            task::{Context, Poll, Waker},
        };
        fn run<F: Future>(future: F) -> F::Output {
            let mut future = pin!(future);
            let mut context = Context::from_waker(Waker::noop());
            loop {
                if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
                    return value;
                }
                std::thread::yield_now();
            }
        }
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::METAL;
        let instance = wgpu::Instance::new(descriptor);
        let adapter = run(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("native Metal adapter");
        assert_eq!(adapter.get_info().backend, Backend::Metal);
        let device = wgpu::DeviceDescriptor::default();
        run(adapter.request_device(&device)).expect("native Metal device");
        // Ask a fresh adapter for a limit beyond the driver-reported maximum.
        let adapter = run(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("native Metal adapter");
        let invalid = wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits {
                max_texture_dimension_2d: adapter.limits().max_texture_dimension_2d + 1,
                ..device.required_limits
            },
            ..device
        };
        let error = run(adapter.request_device(&invalid))
            .expect_err("limit exceeds Metal adapter capabilities");
        let error = eframe::egui_wgpu::WgpuError::RequestDeviceError(error);
        assert!(startup_error(&error.into()).contains("could not initialize the graphics device"));
    }
}
