//! The thread that draws the bars and the focus border's pieces with wgpu. Everything of
//! wgpu happens on it: a bar's window thread leaves a finished egui frame here and goes
//! on, so it never waits for a surface's next picture, for a present or a resize, or for
//! a device or pipeline to be made. A bar that asks for a second frame before its first
//! is drawn gets only the second. The border's pieces are drawn once for each device, and
//! moving or stretching them takes nothing of wgpu.
//!
//! The process has one wgpu device, made with the first frame, and made again once it was
//! lost. While none can be made, it is tried for every few seconds. The pickers
//! draw on the Direct3D 11 device of `gpu`.
use egui_wgpu::{RendererOptions, ScreenDescriptor, wgpu};
use nfm_egui::egui;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::DirectComposition::IDCompositionVisual;
use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;
use windows::core::Interface;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
/// How long to leave a device alone that could not be made, or that wgpu panicked with.
const RETRY: Duration = Duration::from_secs(5);

/// A window that frames are drawn in.
struct Window {
    id: u64,
    hwnd: isize,
    /// A frame could not be drawn, and with it went the textures it relied on.
    stale: AtomicBool,
}

/// What egui made of a window, ready to draw.
pub(crate) struct Frame {
    pub(crate) size: [u32; 2],
    pub(crate) background: [f32; 4],
    pub(crate) pixels_per_point: f32,
    pub(crate) primitives: Vec<egui::ClippedPrimitive>,
    pub(crate) textures: egui::TexturesDelta,
    /// Whether it is the first of its egui context, and `textures` has all it draws with.
    pub(crate) first: bool,
    /// Whether to show it, or only draw it.
    pub(crate) present: bool,
}
impl Drop for Frame {
    fn drop(&mut self) {
        // egui takes a delta dropped with something in it for a mistake.
        self.textures.clear();
    }
}

/// A picture that is drawn once and then moved about by DirectComposition.
pub(crate) struct Picture {
    pub(crate) size: [u32; 2],
    /// Premultiplied BGRA rows from the top.
    pub(crate) pixels: Vec<u8>,
    /// Only what the surface is made on; the swap chain can be the content of any visual.
    pub(crate) visual: IDCompositionVisual,
}

/// Pictures to draw, and to draw again whenever there is a new device.
struct Pictures {
    hwnd: isize,
    message: u32,
    pictures: Vec<Picture>,
    drawn: Drawn,
}
// DirectComposition's and DXGI's objects can be used from any thread.
unsafe impl Send for Pictures {}

/// What the window of the pictures has to do.
pub(crate) enum Change {
    /// Show these: the swap chains of the pictures, in their order.
    Show(Vec<IDXGISwapChain3>),
    /// Their device was lost. Drop them, take them off every visual, and call `let_go`:
    /// no new device can be made on the graphics card while something holds the old one.
    LetGo,
}

/// Where the thread leaves the last change.
#[derive(Clone, Default)]
pub(crate) struct Drawn(Arc<Mutex<Option<Change>>>);
impl Drawn {
    fn slot(&self) -> MutexGuard<'_, Option<Change>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn take(&self) -> Option<Change> {
        self.slot().take()
    }
}

/// Has `pictures` drawn. `message` is posted to `hwnd` for each change that is left in
/// what this returns.
pub(crate) fn draw_pictures(hwnd: isize, message: u32, pictures: Vec<Picture>) -> Drawn {
    let drawn = Drawn::default();
    let shared = &thread().shared;
    shared.waiting().pictures = Some(Pictures {
        hwnd,
        message,
        pictures,
        drawn: drawn.clone(),
    });
    shared.wake.notify_one();
    drawn
}

/// Says that nothing holds the swap chains of the lost device any more.
pub(crate) fn let_go() {
    let shared = &thread().shared;
    shared.waiting().let_go = true;
    shared.wake.notify_one();
}

/// What waits for the thread.
#[derive(Default)]
struct Waiting {
    frames: HashMap<u64, (Arc<Window>, Frame)>,
    gone: Vec<u64>,
    pictures: Option<Pictures>,
    let_go: bool,
    stop: bool,
    #[cfg(test)]
    asked: Vec<tests::Question>,
}
impl Waiting {
    fn is_empty(&self) -> bool {
        #[cfg(test)]
        if !self.asked.is_empty() {
            return false;
        }
        self.frames.is_empty() && self.gone.is_empty() && self.pictures.is_none() && !self.stop
    }
}

#[derive(Default)]
struct Shared {
    /// Held only to put something in or to take everything out.
    waiting: Mutex<Waiting>,
    wake: Condvar,
}
impl Shared {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct Thread {
    shared: Arc<Shared>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}
static THREAD: OnceLock<Thread> = OnceLock::new();

fn thread() -> &'static Thread {
    THREAD.get_or_init(|| {
        let shared = Arc::new(Shared::default());
        let handle = std::thread::Builder::new()
            .name("swm-drawing".into())
            .spawn({
                let shared = shared.clone();
                move || run(&shared)
            })
            .map_err(|error| {
                crate::error_log::report("start the drawing thread", error.to_string())
            })
            .ok();
        Thread {
            shared,
            handle: Mutex::new(handle),
        }
    })
}

/// Ends the thread, as SWM quits.
pub(crate) fn shutdown() {
    let Some(thread) = THREAD.get() else {
        return;
    };
    thread.shared.waiting().stop = true;
    thread.shared.wake.notify_one();
    let handle = thread
        .handle
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    let Some(handle) = handle else {
        return;
    };
    // A driver that hangs must not keep SWM from quitting.
    let deadline = Instant::now() + Duration::from_millis(500);
    while !handle.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A window's place on the drawing thread, until it is dropped.
pub(crate) struct Canvas(Arc<Window>);
impl Canvas {
    pub(crate) fn new(hwnd: isize) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(Arc::new(Window {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            hwnd,
            stale: AtomicBool::new(false),
        }))
    }

    /// Whether what egui sent so far is lost, so that the next frame must be the first of
    /// a new context. Answers so once.
    pub(crate) fn take_stale(&self) -> bool {
        self.0.stale.swap(false, Ordering::AcqRel)
    }

    /// Leaves `frame` to be drawn, in place of one that still waits.
    pub(crate) fn draw(&self, mut frame: Frame) {
        let shared = &thread().shared;
        let mut waiting = shared.waiting();
        if let Some((_, mut missed)) = waiting.frames.remove(&self.0.id)
            && !frame.first
        {
            // What the missed frame brought is needed all the same.
            missed.textures.append(std::mem::take(&mut frame.textures));
            frame.textures = std::mem::take(&mut missed.textures);
            frame.first = missed.first;
        }
        waiting.frames.insert(self.0.id, (self.0.clone(), frame));
        drop(waiting);
        shared.wake.notify_one();
    }
}
impl Drop for Canvas {
    fn drop(&mut self) {
        let shared = &thread().shared;
        let mut waiting = shared.waiting();
        let missed = waiting.frames.remove(&self.0.id);
        waiting.gone.push(self.0.id);
        drop(waiting);
        drop(missed);
        shared.wake.notify_one();
    }
}

fn run(shared: &Shared) {
    // Loaded for good: wgpu frees it with its device, and the border can still hold swap
    // chains then, whose code is in it.
    unsafe {
        use windows_sys::Win32::System::LibraryLoader::{
            LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
        };
        LoadLibraryExW(
            windows_sys::w!("d3d12.dll"),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
    }
    let mut device = Device::default();
    let mut surfaces: HashMap<u64, Surface> = HashMap::new();
    let mut pictures: Option<Pictures> = None;
    let mut pictures_drawn = false;
    // Whether swap chains of the device may be on the pictures' visuals.
    let mut pictures_held = false;
    // What drawing a window, or the pictures, failed with last.
    let mut failed: HashMap<u64, String> = HashMap::new();
    let mut pictures_failed = None;
    loop {
        let waiting = {
            let mut waiting = shared.waiting();
            while waiting.is_empty() {
                waiting = shared
                    .wake
                    .wait(waiting)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
            std::mem::take(&mut *waiting)
        };
        // First, since a new window can have the handle of one that is gone.
        for id in waiting.gone {
            surfaces.remove(&id);
            failed.remove(&id);
        }
        if waiting.stop {
            return;
        }
        if waiting.pictures.is_some() {
            pictures = waiting.pictures;
            pictures_drawn = false;
        }
        for (id, (window, frame)) in waiting.frames {
            if device.gpu.as_ref().is_some_and(Gpu::lost) {
                crate::error_log::report("draw a bar", "the graphics device was lost");
                surfaces.clear();
                device.gpu = None;
            }
            if !frame.first && !surfaces.contains_key(&id) {
                // It relies on textures that went with the surface.
                window.stale.store(true, Ordering::Release);
                continue;
            }
            if device.gpu.is_none() {
                pictures_drawn = false;
                if !let_go_of(pictures.as_ref(), &mut pictures_held, shared) {
                    return;
                }
            }
            // wgpu and egui_wgpu panic where a device goes in the middle of a frame.
            let drawn = catch_unwind(AssertUnwindSafe(|| {
                draw(&mut device, &mut surfaces, &window, &frame)
            }))
            .unwrap_or_else(|_| {
                surfaces.clear();
                Err(device.give_up("drawing panicked".into()))
            });
            match drawn {
                Ok(()) => {
                    failed.remove(&id);
                }
                Err(error) => {
                    surfaces.remove(&id);
                    window.stale.store(true, Ordering::Release);
                    report_new("draw a bar", failed.get(&id), &error);
                    failed.insert(id, error);
                }
            }
        }
        if let Some(pictures) = &pictures
            && !(pictures_drawn && device.gpu.is_some())
        {
            if device.gpu.is_none() && !let_go_of(Some(pictures), &mut pictures_held, shared) {
                return;
            }
            let drawn = catch_unwind(AssertUnwindSafe(|| {
                let gpu = device.get()?;
                pictures_held = true;
                pictures.draw(gpu)
            }))
            .unwrap_or_else(|_| {
                surfaces.clear();
                Err(device.give_up("drawing panicked".into()))
            });
            match drawn {
                Ok(()) => {
                    pictures_drawn = true;
                    pictures_failed = None;
                }
                // Tried again when the thread next has something to do.
                Err(error) => {
                    report_new("draw the border", pictures_failed.as_ref(), &error);
                    pictures_failed = Some(error);
                }
            }
        }
        #[cfg(test)]
        for question in waiting.asked {
            question.answer(device.gpu.as_ref(), &surfaces);
        }
    }
}

/// Has the window of `pictures` let go of what it may hold of a device that is gone, before
/// a new one is made. Answers as `Pictures::recall`.
fn let_go_of(pictures: Option<&Pictures>, held: &mut bool, shared: &Shared) -> bool {
    match pictures {
        Some(pictures) if std::mem::take(held) => pictures.recall(shared),
        _ => true,
    }
}

/// Reports `error`, unless it is what failed the `last` time too.
fn report_new(context: &str, last: Option<&String>, error: &String) {
    if last != Some(error) {
        crate::error_log::report(context, error);
    }
}

/// The process's wgpu device, or why there is none and when to try for one again.
#[derive(Default)]
struct Device {
    gpu: Option<Gpu>,
    refused: Option<(Instant, String)>,
}
impl Device {
    /// The device, made if there is none.
    fn get(&mut self) -> Result<&Gpu, String> {
        if self.gpu.is_none() {
            if let Some((until, error)) = &self.refused
                && Instant::now() < *until
            {
                return Err(error.clone());
            }
            self.gpu = Some(Gpu::new().map_err(|error| self.give_up(error))?);
        }
        Ok(self.gpu.as_ref().unwrap())
    }

    /// Leaves the device for now, because of `error`.
    fn give_up(&mut self, error: String) -> String {
        self.gpu = None;
        self.refused = Some((Instant::now() + RETRY, error.clone()));
        error
    }
}

fn draw(
    device: &mut Device,
    surfaces: &mut HashMap<u64, Surface>,
    window: &Window,
    frame: &Frame,
) -> Result<(), String> {
    let gpu = device.get()?;
    if !surfaces.contains_key(&window.id) {
        surfaces.insert(window.id, Surface::new(gpu, window.hwnd)?);
    }
    surfaces.get_mut(&window.id).unwrap().draw(gpu, frame)
}

struct Gpu {
    /// Which it is of those made so far.
    #[cfg(test)]
    id: u64,
    instance: wgpu::Instance,
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// Set by wgpu, when it finds the device gone or gives it up.
    lost: Arc<AtomicBool>,
}
impl Gpu {
    fn new() -> Result<Self, String> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::DX12;
        // Frames go through DirectComposition, as those of `gpu` do: the bars' windows
        // have no redirection bitmap to present to.
        descriptor.backend_options.dx12.presentation_system =
            wgpu::Dx12SwapchainKind::DxgiFromVisual;
        // Part of Windows. The default first looks for a dxcompiler.dll, which is not.
        descriptor.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
        let instance = wgpu::Instance::new(descriptor);
        let request = |software| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: software,
                ..Default::default()
            }))
        };
        let adapter = request(false)
            .or_else(|_| request(true))
            .map_err(|error| format!("select a graphics adapter: {error}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("SWM"),
            required_limits: wgpu::Limits {
                max_texture_dimension_2d: adapter.limits().max_texture_dimension_2d,
                // The size of a heap that is always resident: the default million take
                // 32 MiB, and the bars use a handful.
                max_non_sampler_bindings: 65_536,
                ..Default::default()
            },
            // The default takes 64 MiB and 128 MiB at a time.
            memory_hints: wgpu::MemoryHints::Manual {
                suballocated_device_memory_block_size: 8 << 20..8 << 20,
            },
            ..Default::default()
        }))
        .map_err(|error| format!("create the graphics device: {error}"))?;
        device.on_uncaptured_error(Arc::new(|error| {
            crate::error_log::report("graphics device", error.to_string());
        }));
        let lost = Arc::new(AtomicBool::new(false));
        device.set_device_lost_callback({
            let lost = lost.clone();
            move |_, _| lost.store(true, Ordering::Release)
        });
        Ok(Self {
            #[cfg(test)]
            id: tests::next_device(),
            instance,
            device,
            queue,
            lost,
        })
    }

    /// Whether nothing made on the device draws any more, after a driver update or reset.
    fn lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
            || unsafe { self.device.as_hal::<wgpu::hal::api::Dx12>() }.is_none_or(|device| {
                unsafe { device.raw_device().GetDeviceRemovedReason() }.is_err()
            })
    }
}

impl Pictures {
    fn draw(&self, gpu: &Gpu) -> Result<(), String> {
        let drawn = self
            .pictures
            .iter()
            .map(|picture| picture.draw(gpu))
            .collect::<Result<_, _>>()?;
        self.leave(Change::Show(drawn));
        Ok(())
    }

    /// Leaves `change` to the window. Answers whether there still is one.
    fn leave(&self, change: Change) -> bool {
        *self.drawn.slot() = Some(change);
        unsafe { PostMessageW(self.hwnd as _, self.message, 0, 0) != 0 }
    }

    /// Has the window let go of the lost device's swap chains, and waits until it has.
    /// Answers whether to go on: not once SWM quits.
    fn recall(&self, shared: &Shared) -> bool {
        if !self.leave(Change::LetGo) {
            return true;
        }
        let mut waiting = shared.waiting();
        while !waiting.let_go && !waiting.stop {
            waiting = shared
                .wake
                .wait(waiting)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        waiting.let_go = false;
        !waiting.stop
    }
}
impl Picture {
    fn draw(&self, gpu: &Gpu) -> Result<IDXGISwapChain3, String> {
        let target = wgpu::SurfaceTargetUnsafe::CompositionVisual(self.visual.as_raw());
        let surface = unsafe { gpu.instance.create_surface_unsafe(target) }
            .map_err(|error| format!("create the surface: {error}"))?;
        configure(
            gpu,
            &surface,
            self.size,
            wgpu::TextureUsages::COPY_DST,
            wgpu::CompositeAlphaMode::PreMultiplied,
        )?;
        let target = next(&surface)?;
        gpu.queue.write_texture(
            target.texture.as_image_copy(),
            &self.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.size[0] * 4),
                rows_per_image: None,
            },
            target.texture.size(),
        );
        gpu.queue.submit([]);
        gpu.queue.present(target);
        // The swap chain outlives the surface it was made for.
        unsafe { surface.as_hal::<wgpu::hal::api::Dx12>() }
            .and_then(|surface| surface.swap_chain())
            .ok_or_else(|| "the surface has no swap chain".into())
    }
}

/// Sets `surface` up for pictures of `size` pixels.
fn configure(
    gpu: &Gpu,
    surface: &wgpu::Surface,
    size: [u32; 2],
    usage: wgpu::TextureUsages,
    alpha_mode: wgpu::CompositeAlphaMode,
) -> Result<(), String> {
    // Windows can refuse, as while the desktop is disconnected.
    let refused = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    surface.configure(
        &gpu.device,
        &wgpu::SurfaceConfiguration {
            usage,
            format: FORMAT,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size[0],
            height: size[1],
            // Shown without waiting for vsync.
            present_mode: wgpu::PresentMode::Mailbox,
            desired_maximum_frame_latency: 1,
            alpha_mode,
            view_formats: Vec::new(),
        },
    );
    match pollster::block_on(refused.pop()) {
        Some(error) => Err(format!("set up the surface: {error}")),
        None => Ok(()),
    }
}

/// The picture of `surface` to draw in next.
fn next(surface: &wgpu::Surface) -> Result<wgpu::SurfaceTexture, String> {
    match surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(target)
        | wgpu::CurrentSurfaceTexture::Suboptimal(target) => Ok(target),
        other => Err(format!("the surface has no picture to draw in: {other:?}")),
    }
}

/// A window's swap chain and the egui renderer that draws in it.
struct Surface {
    surface: wgpu::Surface<'static>,
    size: Option<[u32; 2]>,
    renderer: egui_wgpu::Renderer,
    /// What was drawn last, to read back.
    #[cfg(test)]
    last: Option<wgpu::Texture>,
}
impl Surface {
    fn new(gpu: &Gpu, hwnd: isize) -> Result<Self, String> {
        use wgpu::rwh::{
            RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
        };
        let hwnd = std::num::NonZeroIsize::new(hwnd).ok_or("the window is gone")?;
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::Windows(WindowsDisplayHandle::new())),
            raw_window_handle: RawWindowHandle::Win32(Win32WindowHandle::new(hwnd)),
        };
        let surface = unsafe { gpu.instance.create_surface_unsafe(target) }
            .map_err(|error| format!("create the surface: {error}"))?;
        // Colors are blended as they are, in gamma space, as `egui_d3d11` does.
        let options = RendererOptions {
            dithering: false,
            ..Default::default()
        };
        Ok(Self {
            surface,
            size: None,
            renderer: egui_wgpu::Renderer::new(&gpu.device, FORMAT, options),
            #[cfg(test)]
            last: None,
        })
    }

    fn draw(&mut self, gpu: &Gpu, frame: &Frame) -> Result<(), String> {
        let (device, queue) = (&gpu.device, &gpu.queue);
        if self.size != Some(frame.size) {
            let usage = if cfg!(test) {
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC
            } else {
                wgpu::TextureUsages::RENDER_ATTACHMENT
            };
            configure(
                gpu,
                &self.surface,
                frame.size,
                usage,
                wgpu::CompositeAlphaMode::Opaque,
            )?;
            self.size = Some(frame.size);
        }
        for (id, deltas) in &frame.textures.set {
            for delta in deltas {
                self.renderer.update_texture(device, queue, *id, delta);
            }
        }
        let target = next(&self.surface)?;
        let screen = ScreenDescriptor {
            size_in_pixels: frame.size,
            pixels_per_point: frame.pixels_per_point,
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        self.renderer
            .update_buffers(device, queue, &mut encoder, &frame.primitives, &screen);
        let [r, g, b, a] = frame.background.map(f64::from);
        let view = target.texture.create_view(&Default::default());
        let mut pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("bar"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                ..Default::default()
            })
            .forget_lifetime();
        self.renderer.render(&mut pass, &frame.primitives, &screen);
        drop(pass);
        #[cfg(test)]
        {
            self.last = Some(tests::copy(device, &mut encoder, &target.texture));
        }
        queue.submit([encoder.finish()]);
        if frame.present {
            queue.present(target);
        }
        for id in &frame.textures.free {
            self.renderer.free_texture(id);
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::mpsc::Sender;

    /// Asked of the thread, which answers once the frames left before it are drawn.
    pub(super) enum Question {
        /// The window's last frame, as RGBA rows from the top.
        Pixels(u64, Sender<Vec<u8>>),
        /// Which device the window's surface is on.
        Device(u64, Sender<u64>),
        /// Takes the device away, as a driver update does.
        Lose(Sender<()>),
    }
    impl Question {
        pub(super) fn answer(self, gpu: Option<&Gpu>, surfaces: &HashMap<u64, Surface>) {
            match self {
                Self::Pixels(id, answer) => {
                    if let (Some(gpu), Some(last)) = (
                        gpu,
                        surfaces.get(&id).and_then(|surface| surface.last.as_ref()),
                    ) {
                        let _ = answer.send(pixels(gpu, last));
                    }
                }
                Self::Device(id, answer) => {
                    if let (Some(gpu), true) = (gpu, surfaces.contains_key(&id)) {
                        let _ = answer.send(gpu.id);
                    }
                }
                Self::Lose(answer) => {
                    use windows::Win32::Graphics::Direct3D12::ID3D12Device5;
                    use windows::core::Interface;
                    unsafe {
                        let device = gpu
                            .unwrap()
                            .device
                            .as_hal::<wgpu::hal::api::Dx12>()
                            .unwrap();
                        device
                            .raw_device()
                            .cast::<ID3D12Device5>()
                            .unwrap()
                            .RemoveDevice();
                    }
                    let _ = answer.send(());
                }
            }
        }
    }
    pub(super) fn next_device() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    fn ask<T>(question: impl FnOnce(Sender<T>) -> Question) -> Option<T> {
        let (sender, receiver) = std::sync::mpsc::channel();
        let shared = &thread().shared;
        shared.waiting().asked.push(question(sender));
        shared.wake.notify_one();
        receiver.recv().ok()
    }
    impl Canvas {
        /// The last frame, `None` when there is none.
        pub(crate) fn pixels(&self) -> Option<Vec<u8>> {
            ask(|answer| Question::Pixels(self.0.id, answer))
        }
        pub(crate) fn device(&self) -> Option<u64> {
            ask(|answer| Question::Device(self.0.id, answer))
        }
    }
    pub(crate) fn lose_device() {
        ask(Question::Lose).unwrap();
    }

    /// Copies what is drawn in `target`, which is gone once it is shown.
    pub(super) fn copy(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::Texture,
    ) -> wgpu::Texture {
        let copy = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("last frame"),
            size: target.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        encoder.copy_texture_to_texture(
            target.as_image_copy(),
            copy.as_image_copy(),
            target.size(),
        );
        copy
    }

    fn pixels(gpu: &Gpu, texture: &wgpu::Texture) -> Vec<u8> {
        let size = texture.size();
        let row = (size.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pixels"),
            size: u64::from(row * size.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            size,
        );
        gpu.queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |result| result.unwrap());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        let mapped = buffer.slice(..).get_mapped_range().unwrap();
        mapped
            .chunks_exact(row as usize)
            .flat_map(|row| row[..size.width as usize * 4].chunks_exact(4))
            .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]])
            .collect()
    }
}
