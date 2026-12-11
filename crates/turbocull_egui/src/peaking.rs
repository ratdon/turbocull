//! Focus peaking on the GPU (design Section 6.1): a 3x3 Gaussian pre-filter, a Laplacian
//! edge response on preview luma and an overlay of edges above a threshold. The result marks
//! contrast edges in the displayed embedded preview, not a verified focus plane.

use eframe::wgpu;
use turbocull_core::settings::peaking::PeakingStyle;

const WORKGROUP: u32 = 8;
const PARAMS_BYTES: u64 = 32;

const SHADER: &str = r"
struct Params {
    color: vec4<f32>,
    threshold: f32,
};

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var overlay: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> params: Params;

fn luma(position: vec2<i32>, size: vec2<i32>) -> f32 {
    let pixel = textureLoad(source, clamp(position, vec2<i32>(0), size - vec2<i32>(1)), 0);
    return dot(pixel.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn smoothed(position: vec2<i32>, size: vec2<i32>) -> f32 {
    var sum = 0.0;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let weight = f32((2 - abs(dx)) * (2 - abs(dy)));
            sum += weight * luma(position + vec2<i32>(dx, dy), size);
        }
    }
    return sum / 16.0;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<i32>(textureDimensions(source));
    let position = vec2<i32>(id.xy);
    if (position.x >= size.x || position.y >= size.y) {
        return;
    }
    let laplacian = smoothed(position + vec2<i32>(1, 0), size)
        + smoothed(position - vec2<i32>(1, 0), size)
        + smoothed(position + vec2<i32>(0, 1), size)
        + smoothed(position - vec2<i32>(0, 1), size)
        - 4.0 * smoothed(position, size);
    var color = vec4<f32>(0.0);
    if (abs(laplacian) >= params.threshold) {
        color = params.color;
    }
    textureStore(overlay, position, color);
}
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeakingError {
    /// The adapter cannot run compute shaders (for example a downlevel GL backend).
    NoComputeShaders,
    /// The displayed image is not an RGBA8 texture this pass can read.
    UnsupportedTexture,
    /// Wider or taller than the device allows for the overlay.
    TooLarge,
}

impl std::fmt::Display for PeakingError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::NoComputeShaders => "this graphics adapter cannot run compute shaders",
            Self::UnsupportedTexture => "the displayed image cannot be analysed",
            Self::TooLarge => "the displayed image is larger than the graphics adapter allows",
        })
    }
}

/// Overlay colour and edge threshold for the shader.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PeakingParams {
    /// Premultiplied, gamma-encoded RGBA (egui's texture convention).
    pub color: [f32; 4],
    /// Minimum absolute Laplacian of smoothed 0-1 luma that counts as an edge.
    pub threshold: f32,
}

impl PeakingParams {
    pub fn from_style(style: PeakingStyle) -> Self {
        let alpha = f32::from(style.opacity_percent.clamp(1, 100)) / 100.0;
        let [red, green, blue] = style.rgb.map(|channel| f32::from(channel) / 255.0 * alpha);
        Self {
            color: [red, green, blue, alpha],
            threshold: f32::from(style.threshold.max(1)) / 255.0,
        }
    }

    fn bytes(self) -> [u8; PARAMS_BYTES as usize] {
        let mut bytes = [0u8; PARAMS_BYTES as usize];
        for (index, value) in self.color.into_iter().chain([self.threshold]).enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
}

/// The compiled peaking pipeline for one device.
pub struct PeakingPass {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    max_side: u32,
}

impl PeakingPass {
    pub fn new(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Result<Self, PeakingError> {
        if !adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
        {
            return Err(PeakingError::NoComputeShaders);
        }
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("turbocull-peaking"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("turbocull-peaking"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(PARAMS_BYTES),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("turbocull-peaking"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("turbocull-peaking"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        Ok(Self {
            layout,
            pipeline,
            max_side: device.limits().max_texture_dimension_2d,
        })
    }

    /// Submits the pass for `source` (an egui-managed RGBA8 texture) and returns a new
    /// overlay texture of the same size: premultiplied `params.color` on edges, transparent
    /// elsewhere. The queue orders it before any later draw that samples the overlay.
    pub fn run(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &wgpu::Texture,
        params: PeakingParams,
    ) -> Result<wgpu::Texture, PeakingError> {
        if source.format() != wgpu::TextureFormat::Rgba8Unorm
            || source.dimension() != wgpu::TextureDimension::D2
            || !source
                .usage()
                .contains(wgpu::TextureUsages::TEXTURE_BINDING)
            || source.width() == 0
            || source.height() == 0
        {
            return Err(PeakingError::UnsupportedTexture);
        }
        if source.width() > self.max_side || source.height() > self.max_side {
            return Err(PeakingError::TooLarge);
        }
        let size = wgpu::Extent3d {
            width: source.width(),
            height: source.height(),
            depth_or_array_layers: 1,
        };
        let overlay = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("turbocull-peaking-overlay"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("turbocull-peaking-params"),
            size: PARAMS_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&uniforms, 0, &params.bytes());
        let source_view = source.create_view(&wgpu::TextureViewDescriptor::default());
        let overlay_view = overlay.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("turbocull-peaking"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&source_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&overlay_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniforms.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("turbocull-peaking"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("turbocull-peaking"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(
                size.width.div_ceil(WORKGROUP),
                size.height.div_ceil(WORKGROUP),
                1,
            );
        }
        queue.submit([encoder.finish()]);
        Ok(overlay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_premultiply_colour_and_scale_threshold() {
        let params = PeakingParams::from_style(PeakingStyle {
            rgb: [255, 0, 51],
            opacity_percent: 50,
            threshold: 51,
        });
        for (actual, expected) in params.color.into_iter().zip([0.5, 0.0, 0.1, 0.5]) {
            assert!((actual - expected).abs() < 1e-6);
        }
        assert!((params.threshold - 0.2).abs() < 1e-6);
        let bytes = params.bytes();
        assert_eq!(&bytes[0..4], &0.5f32.to_le_bytes());
        assert_eq!(&bytes[16..20], &params.threshold.to_le_bytes());
        assert_eq!(&bytes[20..], &[0; 12]);
    }
}
