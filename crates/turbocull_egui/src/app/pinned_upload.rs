//! Scoped uploads on the viewer device, independent of egui's deferred texture uploads.

use std::{
    fmt,
    future::Future,
    sync::Arc,
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use eframe::{
    egui::{self, mutex::Mutex},
    egui_wgpu::RenderState,
    wgpu,
};
use turbocull_egui::preview_decode::DecodedPreview;

#[derive(Clone)]
pub(crate) enum ViewerTexture {
    Managed(egui::TextureHandle),
    Native(Arc<NativeTexture>),
}

impl From<egui::TextureHandle> for ViewerTexture {
    fn from(texture: egui::TextureHandle) -> Self {
        Self::Managed(texture)
    }
}

impl ViewerTexture {
    pub(crate) fn id(&self) -> egui::TextureId {
        match self {
            Self::Managed(texture) => texture.id(),
            Self::Native(texture) => texture.id,
        }
    }

    pub(crate) fn size(&self) -> [usize; 2] {
        match self {
            Self::Managed(texture) => texture.size(),
            Self::Native(texture) => [
                texture.texture.width() as usize,
                texture.texture.height() as usize,
            ],
        }
    }

    pub(crate) fn native(&self) -> Option<&wgpu::Texture> {
        match self {
            Self::Native(texture) => Some(&texture.texture),
            Self::Managed(_) => None,
        }
    }
}

type Retired = Arc<Mutex<Vec<egui::TextureId>>>;

pub(crate) struct NativeTexture {
    id: egui::TextureId,
    texture: wgpu::Texture,
    retired: Retired,
}

impl Drop for NativeTexture {
    fn drop(&mut self) {
        // The current frame may already have queued a draw with this ID.
        self.retired.lock().push(self.id);
    }
}

#[derive(Default)]
pub(crate) struct PinnedUpload {
    render: Option<RenderState>,
    retired: Retired,
    frame: Option<u64>,
    pub(crate) trace_enabled: bool,
    trace_pass: Option<TracePass>,
    last_view_trace: Option<(usize, String)>,
    #[cfg(test)]
    pub(crate) fail_above: Option<usize>,
}

struct TracePass {
    start: Instant,
    frame: u64,
    pass: usize,
}

#[derive(Clone, Copy, Default)]
struct ScopeTiming {
    operation: Duration,
    scope: Duration,
}

pub(crate) enum UploadError {
    OutOfMemory(String),
    Other(String),
}

impl PinnedUpload {
    pub(crate) fn begin_trace_pass(&mut self, context: &egui::Context, input_at: Instant) {
        if self.trace_enabled {
            let timing = self.trace_pass.get_or_insert(TracePass {
                start: input_at,
                frame: 0,
                pass: 0,
            });
            timing.frame = context.cumulative_frame_nr();
            timing.pass = context.current_pass_index();
        }
    }

    pub(crate) fn trace_timing(&self, at: Instant, event: &str, details: fmt::Arguments<'_>) {
        if let Some(timing) = &self.trace_pass {
            let us = at.duration_since(timing.start).as_micros();
            eprintln!(
                "pinned-timing frame={} pass={} us={us} event={event} {details}",
                timing.frame, timing.pass,
            );
        }
    }

    pub(crate) fn trace_selection(&mut self, at: Instant, key: u64) {
        self.last_view_trace = None;
        self.trace_timing(at, "select", format_args!("key={key:016x}"));
    }

    fn trace(&self, context: &egui::Context, event: &str, details: fmt::Arguments<'_>) {
        let us = self
            .trace_pass
            .as_ref()
            .map_or(0, |timing| timing.start.elapsed().as_micros());
        let adapter = self.render.as_ref().map(|render| render.adapter.get_info());
        let (name, backend) = adapter.as_ref().map_or(("not available", None), |info| {
            (info.name.as_str(), Some(info.backend))
        });
        let limit = context.input(|input| input.max_texture_side);
        eprintln!(
            "pinned-viewer frame={} event={event} adapter={name:?} backend={backend:?} limit={limit} pass={} us={us} {details}",
            context.cumulative_frame_nr(),
            context.current_pass_index(),
        );
    }

    pub(crate) fn trace_view(
        &mut self,
        context: &egui::Context,
        key: Option<u64>,
        details: fmt::Arguments<'_>,
    ) {
        if !self.trace_enabled {
            return;
        }
        let key = key.map_or_else(|| "none".to_owned(), |key| format!("{key:016x}"));
        let stamp = (context.current_pass_index(), format!("key={key} {details}"));
        if self.last_view_trace.as_ref() != Some(&stamp) {
            self.trace(context, "viewer", format_args!("{}", stamp.1));
            self.last_view_trace = Some(stamp);
        }
    }

    pub(crate) fn begin_frame(&mut self, context: &egui::Context, render: Option<&RenderState>) {
        let Some(render) = render else { return };
        if self.render.is_none() {
            self.render = Some(render.clone());
        }
        let frame = context.cumulative_frame_nr();
        if self.frame.replace(frame) != Some(frame) {
            let mut retired = self.retired.lock();
            if !retired.is_empty() {
                let mut renderer = render.renderer.write();
                for id in retired.drain(..) {
                    renderer.free_texture(&id);
                }
            }
        }
    }

    pub(crate) fn upload(
        &self,
        context: &egui::Context,
        label: &str,
        image: egui::ColorImage,
    ) -> Result<ViewerTexture, UploadError> {
        let [width, height] = image.size;
        #[cfg(test)]
        if self
            .fail_above
            .is_some_and(|limit| width.max(height) > limit)
        {
            return Err(UploadError::OutOfMemory(
                "simulated GPU allocation failure".into(),
            ));
        }
        let Some(render) = &self.render else {
            #[cfg(test)]
            return Ok(context
                .load_texture(label, image, egui::TextureOptions::LINEAR)
                .into());
            #[cfg(not(test))]
            return Err(UploadError::Other(
                "No viewer GPU is available for the pinned preview.".into(),
            ));
        };
        let _ = context;
        let size = wgpu::Extent3d {
            width: width as u32,
            height: height as u32,
            depth_or_array_layers: 1,
        };
        let [mut allocation, mut write, mut view_create, mut registration] =
            [self.trace_enabled.then(ScopeTiming::default); 4];
        let texture = scoped(&render.device, allocation.as_mut(), || {
            render.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        })?;
        scoped(&render.device, write.as_mut(), || {
            render.queue.write_texture(
                texture.as_image_copy(),
                image.as_raw(),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 4),
                    rows_per_image: None,
                },
                size,
            );
        })?;
        let view = scoped(&render.device, view_create.as_mut(), || {
            texture.create_view(&Default::default())
        })?;
        let (id, result) = scoped_result(&render.device, registration.as_mut(), || {
            render.renderer.write().register_native_texture(
                &render.device,
                &view,
                wgpu::FilterMode::Linear,
            )
        });
        if let Err(error) = result {
            render.renderer.write().free_texture(&id);
            return Err(error);
        }
        if let [
            Some(allocation),
            Some(write),
            Some(view_create),
            Some(registration),
        ] = [allocation, write, view_create, registration]
        {
            let scope = allocation.scope + write.scope + view_create.scope + registration.scope;
            self.trace(
                context,
                "upload",
                format_args!(
                    "kind={label} texture={id:?} size={width}x{height} alloc_us={} write_us={} view_us={} register_us={} scopes_us={}",
                    allocation.operation.as_micros(),
                    write.operation.as_micros(),
                    view_create.operation.as_micros(),
                    registration.operation.as_micros(),
                    scope.as_micros(),
                ),
            );
        }
        Ok(ViewerTexture::Native(Arc::new(NativeTexture {
            id,
            texture,
            retired: self.retired.clone(),
        })))
    }
}

pub(super) fn pinned_color_image(
    image: &DecodedPreview,
    max_texture_side: usize,
) -> Result<egui::ColorImage, String> {
    let count = validate_pinned_pixels(image)?;
    if image.width.max(image.height) > max_texture_side {
        return Err("Full preview exceeds this display's texture limit.".into());
    }
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(count)
        .map_err(|_| "Cannot allocate full-preview texture pixels.")?;
    pixels.extend(image.pixels.as_chunks::<4>().0.iter().map(|pixel| {
        egui::Color32::from_rgba_unmultiplied(pixel[0], pixel[1], pixel[2], pixel[3])
    }));
    Ok(egui::ColorImage::new([image.width, image.height], pixels))
}

pub(super) fn validate_pinned_pixels(image: &DecodedPreview) -> Result<usize, String> {
    let count = image
        .width
        .checked_mul(image.height)
        .ok_or("Invalid full-preview dimensions.")?;
    if count.checked_mul(4) != Some(image.pixels.len()) || count == 0 {
        return Err("Invalid full-preview pixels.".into());
    }
    Ok(count)
}

fn scoped<T>(
    device: &wgpu::Device,
    timing: Option<&mut ScopeTiming>,
    operation: impl FnOnce() -> T,
) -> Result<T, UploadError> {
    let (value, status) = scoped_result(device, timing, operation);
    status.map(|()| value)
}

fn scoped_result<T>(
    device: &wgpu::Device,
    timing: Option<&mut ScopeTiming>,
    operation: impl FnOnce() -> T,
) -> (T, Result<(), UploadError>) {
    let scope_start = timing.is_some().then(Instant::now);
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let operation_start = scope_start.map(|_| Instant::now());
    let value = operation();
    let operation_end = scope_start.map(|_| Instant::now());
    // On wgpu's native backend, popping a scope returns an already-ready future.
    fn read(future: impl Future<Output = Option<wgpu::Error>>) -> Poll<Option<wgpu::Error>> {
        std::pin::pin!(future).poll(&mut Context::from_waker(Waker::noop()))
    }
    let validation = read(validation.pop());
    let internal = read(internal.pop());
    let oom = read(oom.pop());
    if let (Some(timing), Some(scope_start), Some(operation_start), Some(operation_end)) =
        (timing, scope_start, operation_start, operation_end)
    {
        timing.operation = operation_end.duration_since(operation_start);
        timing.scope = operation_start.duration_since(scope_start) + operation_end.elapsed();
    }
    let status = match (oom, internal, validation) {
        (Poll::Ready(Some(error)), _, _) => Err(UploadError::OutOfMemory(error.to_string())),
        (_, Poll::Ready(Some(error)), _) | (_, _, Poll::Ready(Some(error))) => {
            Err(UploadError::Other(error.to_string()))
        }
        (Poll::Ready(None), Poll::Ready(None), Poll::Ready(None)) => Ok(()),
        _ => Err(UploadError::Other(
            "Pinned GPU upload did not return an error status.".into(),
        )),
    };
    (value, status)
}
