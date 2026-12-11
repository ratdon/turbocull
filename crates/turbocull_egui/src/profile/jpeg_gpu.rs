use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::wgpu::{self, util::DeviceExt};
use turbocull_core::preview::EmbeddedPreview;
use turbojpeg::{Colorspace, Decompressor, Subsamp, YuvImage, yuv_pixels_len};

pub struct Reconstruct<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
}

pub struct Output {
    pub texture: wgpu::Texture,
    pub gpu_buffer_bytes: u64,
    pub upload_and_compute: Duration,
}

pub struct Planes {
    input: Vec<u8>,
    width: u32,
    height: u32,
    orientation: u8,
}

impl Planes {
    pub fn len(&self) -> usize {
        self.input.len()
    }
}

#[derive(Debug, PartialEq)]
pub enum Refusal {
    Color,
    Orientation,
    Limits,
    Jpeg(String),
    Gpu(String),
}

impl<'a> Reconstruct<'a> {
    pub fn new(device: &'a wgpu::Device, queue: &'a wgpu::Queue) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("JPEG reconstruction prototype"),
            source: wgpu::ShaderSource::Wgsl(include_str!("reconstruct.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &shader,
            entry_point: Some("reconstruct"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self {
            device,
            queue,
            pipeline,
        }
    }

    pub fn decode(&self, preview: &EmbeddedPreview, budget: u64) -> Result<Output, Refusal> {
        self.prepare(preview, budget)
            .and_then(|planes| self.upload(planes))
    }

    pub fn prepare(&self, preview: &EmbeddedPreview, budget: u64) -> Result<Planes, Refusal> {
        if preview.pixels.is_some() || !preview.source_srgb || preview.icc_profile.is_some() {
            return Err(Refusal::Color);
        }
        if !(1..=8).contains(&preview.orientation) || preview.orientation_ignored {
            return Err(Refusal::Orientation);
        }
        let jpeg_error = |err: turbojpeg::Error| Refusal::Jpeg(err.to_string());
        let mut decoder = Decompressor::new().map_err(jpeg_error)?;
        decoder.set_scan_limit(100).map_err(jpeg_error)?;
        let header = decoder.read_header(&preview.jpeg).map_err(jpeg_error)?;
        let (width, height) = (usize::from(preview.width), usize::from(preview.height));
        if width == 0 || height == 0 || (header.width, header.height) != (width, height) {
            return Err(Refusal::Jpeg(
                "preview dimensions do not match JPEG header".into(),
            ));
        }
        if !matches!(
            (header.colorspace, header.subsamp),
            (Colorspace::Gray, Subsamp::Gray)
                | (
                    Colorspace::YCbCr,
                    Subsamp::None | Subsamp::Sub2x1 | Subsamp::Sub2x2
                )
        ) {
            return Err(Refusal::Color);
        }
        let yuv_bytes = yuv_pixels_len(width, 1, height, header.subsamp).map_err(jpeg_error)?;
        let input_bytes = 32 + yuv_bytes.next_multiple_of(4);
        let output_bytes = u64::from(preview.width) * u64::from(preview.height) * 4;
        let limits = self.device.limits();
        let binding_limit = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        let input_size = input_bytes as u64;
        if input_size > binding_limit
            || 2 * input_size + output_bytes + preview.jpeg.len() as u64 > budget
            || width > limits.max_texture_dimension_2d as usize
            || height > limits.max_texture_dimension_2d as usize
            || width.div_ceil(16) > limits.max_compute_workgroups_per_dimension as usize
            || height.div_ceil(8) > limits.max_compute_workgroups_per_dimension as usize
        {
            return Err(Refusal::Limits);
        }
        let mut input = Vec::new();
        input
            .try_reserve_exact(input_bytes)
            .map_err(|_| Refusal::Limits)?;
        input.resize(input_bytes, 0);
        let mut planes = YuvImage {
            pixels: &mut input[32..32 + yuv_bytes],
            width,
            height,
            align: 1,
            subsamp: header.subsamp,
        };
        decoder
            .decompress_to_yuv(&preview.jpeg, planes.as_deref_mut())
            .map_err(jpeg_error)?;
        let params = [
            width,
            height,
            planes.y_width(),
            32 + planes.y_width() * planes.y_height(),
            if header.subsamp == Subsamp::Gray {
                0
            } else {
                planes.uv_width()
            },
            planes.uv_height(),
            header.subsamp.width() | (header.subsamp.height() << 8),
            usize::from(preview.orientation),
        ];
        for (slot, value) in input[..32].as_chunks_mut::<4>().0.iter_mut().zip(params) {
            *slot = (value as u32).to_le_bytes();
        }
        Ok(Planes {
            input,
            width: width as u32,
            height: height as u32,
            orientation: preview.orientation,
        })
    }

    pub fn upload(&self, planes: Planes) -> Result<Output, Refusal> {
        self.upload_cached(&planes)
    }

    pub fn upload_cached(&self, planes: &Planes) -> Result<Output, Refusal> {
        let started = Instant::now();
        let Planes {
            input,
            width,
            height,
            orientation,
        } = planes;
        let (width, height, orientation) = (*width, *height, *orientation);
        let gpu_buffer_bytes = input.len() as u64 + u64::from(width) * u64::from(height) * 4;
        use wgpu::BufferUsages as Usage;
        let packed = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: input,
                usage: Usage::STORAGE,
            });
        let (output_width, output_height) = if orientation >= 5 {
            (height, width)
        } else {
            (width, height)
        };
        let output = texture(
            self.device,
            output_width,
            output_height,
            wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
        );
        let view = output.create_view(&Default::default());
        let bindings = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: packed.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bindings, &[]);
            pass.dispatch_workgroups(width.div_ceil(16), height.div_ceil(8), 1);
        }
        let submission = self.queue.submit([encoder.finish()]);
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(Duration::from_secs(30)),
            })
            .map_err(|err| Refusal::Gpu(err.to_string()))?;
        Ok(Output {
            texture: output,
            gpu_buffer_bytes,
            upload_and_compute: started.elapsed(),
        })
    }

    pub fn readback(&self, texture: &wgpu::Texture) -> Result<Vec<u8>, Refusal> {
        self.readback_region(texture, [0, 0], [texture.width(), texture.height()])
    }

    pub fn readback_region(
        &self,
        texture: &wgpu::Texture,
        origin: [u32; 2],
        size: [u32; 2],
    ) -> Result<Vec<u8>, Refusal> {
        if size.contains(&0)
            || origin[0]
                .checked_add(size[0])
                .is_none_or(|right| right > texture.width())
            || origin[1]
                .checked_add(size[1])
                .is_none_or(|bottom| bottom > texture.height())
        {
            return Err(Refusal::Limits);
        }
        let row_bytes = size[0] * 4;
        let padded = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer_size = u64::from(padded) * u64::from(size[1]);
        if buffer_size > self.device.limits().max_buffer_size {
            return Err(Refusal::Limits);
        }
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: buffer_size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut source = texture.as_image_copy();
        source.origin = wgpu::Origin3d {
            x: origin[0],
            y: origin[1],
            z: 0,
        };
        encoder.copy_texture_to_buffer(
            source,
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
        );
        let submission = self.queue.submit([encoder.finish()]);
        let (send, receive) = mpsc::channel();
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = send.send(result);
        });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(Duration::from_secs(30)),
            })
            .map_err(|err| Refusal::Gpu(err.to_string()))?;
        receive
            .recv_timeout(Duration::from_secs(1))
            .map_err(|err| Refusal::Gpu(err.to_string()))?
            .map_err(|err| Refusal::Gpu(err.to_string()))?;
        let mapped = slice
            .get_mapped_range()
            .map_err(|err| Refusal::Gpu(err.to_string()))?;
        let mut rgba = Vec::new();
        rgba.try_reserve_exact(row_bytes as usize * size[1] as usize)
            .map_err(|_| Refusal::Limits)?;
        for row in mapped.chunks_exact(padded as usize) {
            rgba.extend_from_slice(&row[..row_bytes as usize]);
        }
        Ok(rgba)
    }
}

pub fn texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: usage | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}
