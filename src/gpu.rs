//! The Direct3D 11 device that the egui window and the focus border share. The bars
//! are drawn with wgpu; see `drawing`.
//!
//! The device is used from more than one thread: the border is drawn on the window
//! manager's, the egui window on its own. Creating resources on a device is
//! free-threaded; drawing on its immediate context is not, so every use of the
//! context happens inside [`Gpu::lock`].
//!
//! Each window shows its frames through a DirectComposition swap chain, the same
//! path DWM composes the border with. A transparent window's swap chain carries
//! premultiplied alpha, which needs no redirection bitmap and no DWM frame tricks.
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

/// A failed Direct3D, DXGI or DirectComposition call.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GpuError {
    pub(crate) operation: &'static str,
    pub(crate) hresult: i32,
}
impl std::fmt::Display for GpuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: HRESULT {:#010x}", self.operation, self.hresult as u32)
    }
}
impl From<GpuError> for String {
    fn from(error: GpuError) -> Self {
        error.to_string()
    }
}

pub(crate) trait Context<T> {
    fn context(self, operation: &'static str) -> Result<T, GpuError>;
}
impl<T> Context<T> for windows::core::Result<T> {
    fn context(self, operation: &'static str) -> Result<T, GpuError> {
        self.map_err(|error| GpuError {
            operation,
            hresult: error.code().0,
        })
    }
}

/// The shared device and what is needed to give windows swap chains on it.
pub(crate) struct Gpu {
    pub(crate) device: ID3D11Device,
    pub(crate) context: ID3D11DeviceContext,
    pub(crate) dxgi: IDXGIDevice,
    factory: IDXGIFactory2,
    multithread: ID3D11Multithread,
}
// The device is free-threaded, and the immediate context is only used while
// `lock` holds Direct3D's own critical section.
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

static SHARED: Mutex<Option<Arc<Gpu>>> = Mutex::new(None);

/// The process's device, made on first use, and made again once the last one was
/// lost (a driver update or reset removes it).
pub(crate) fn shared() -> Result<Arc<Gpu>, GpuError> {
    let mut slot = SHARED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(gpu) = slot.as_ref().filter(|gpu| !gpu.lost()) {
        return Ok(gpu.clone());
    }
    let gpu = Arc::new(Gpu::new()?);
    *slot = Some(gpu.clone());
    Ok(gpu)
}

/// Holds Direct3D's lock on the shared immediate context until dropped.
pub(crate) struct GpuLock<'a>(&'a ID3D11Multithread);
impl Drop for GpuLock<'_> {
    fn drop(&mut self) {
        unsafe { self.0.Leave() };
    }
}

impl Gpu {
    fn new() -> Result<Self, GpuError> {
        let levels = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let create = |driver| {
            let mut device = None;
            let mut context = None;
            unsafe {
                D3D11CreateDevice(
                    None::<&IDXGIAdapter>,
                    driver,
                    HMODULE::default(),
                    // BGRA for Direct2D, which draws the border.
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
            }
            .map(|()| (device.unwrap(), context.unwrap()))
        };
        // WARP draws on the CPU where no hardware device can be made.
        let (device, context) = create(D3D_DRIVER_TYPE_HARDWARE)
            .or_else(|_| create(D3D_DRIVER_TYPE_WARP))
            .context("D3D11CreateDevice")?;
        let multithread: ID3D11Multithread = context.cast().context("ID3D11Multithread")?;
        unsafe {
            let _ = multithread.SetMultithreadProtected(true);
        }
        let dxgi: IDXGIDevice = device.cast().context("IDXGIDevice")?;
        let adapter = unsafe { dxgi.GetAdapter() }.context("IDXGIDevice::GetAdapter")?;
        let factory: IDXGIFactory2 =
            unsafe { adapter.GetParent() }.context("IDXGIAdapter::GetParent")?;
        Ok(Self {
            device,
            context,
            dxgi,
            factory,
            multithread,
        })
    }

    /// Takes the lock every use of the immediate context needs.
    pub(crate) fn lock(&self) -> GpuLock<'_> {
        unsafe { self.multithread.Enter() };
        GpuLock(&self.multithread)
    }

    /// Whether the device was removed, after which nothing made on it draws.
    pub(crate) fn lost(&self) -> bool {
        unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }
}

/// A window's frames: a flip-model swap chain shown by DirectComposition over
/// the window's whole client area.
pub(crate) struct WindowTarget {
    gpu: Arc<Gpu>,
    swap_chain: IDXGISwapChain1,
    _composition: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    view: Option<ID3D11RenderTargetView>,
    size: [u32; 2],
}
impl WindowTarget {
    /// Frames for `hwnd`, `size` pixels to start with. A `transparent` window
    /// shows what is behind it through its frames' alpha; any other ignores it.
    pub(crate) fn new(
        gpu: Arc<Gpu>,
        hwnd: isize,
        size: [u32; 2],
        transparent: bool,
    ) -> Result<Self, GpuError> {
        let size = size.map(|side| side.max(1));
        let description = DXGI_SWAP_CHAIN_DESC1 {
            Width: size[0],
            Height: size[1],
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: if transparent {
                DXGI_ALPHA_MODE_PREMULTIPLIED
            } else {
                DXGI_ALPHA_MODE_IGNORE
            },
            ..Default::default()
        };
        let swap_chain = {
            let _lock = gpu.lock();
            unsafe {
                gpu.factory
                    .CreateSwapChainForComposition(&gpu.device, &description, None)
            }
            .context("CreateSwapChainForComposition")?
        };
        let composition: IDCompositionDevice =
            unsafe { DCompositionCreateDevice(&gpu.dxgi) }.context("DCompositionCreateDevice")?;
        let target = unsafe { composition.CreateTargetForHwnd(HWND(hwnd as _), true) }
            .context("CreateTargetForHwnd")?;
        let visual = unsafe { composition.CreateVisual() }.context("CreateVisual")?;
        unsafe {
            visual
                .SetContent(&swap_chain)
                .context("IDCompositionVisual::SetContent")?;
            target
                .SetRoot(&visual)
                .context("IDCompositionTarget::SetRoot")?;
            composition.Commit().context("IDCompositionDevice::Commit")?;
        }
        Ok(Self {
            gpu,
            swap_chain,
            _composition: composition,
            _target: target,
            _visual: visual,
            view: None,
            size,
        })
    }

    pub(crate) fn gpu(&self) -> &Arc<Gpu> {
        &self.gpu
    }

    /// The view to draw a frame of `size` pixels into, its buffers resized first
    /// when the window changed size. Unbind the view from the context before the
    /// frame ends: a resize needs every reference to the old buffers released.
    pub(crate) fn view(&mut self, size: [u32; 2]) -> Result<ID3D11RenderTargetView, GpuError> {
        let size = size.map(|side| side.max(1));
        let gpu = self.gpu.clone();
        let _lock = gpu.lock();
        if size != self.size {
            self.view = None;
            unsafe {
                self.swap_chain.ResizeBuffers(
                    0,
                    size[0],
                    size[1],
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
            }
            .context("IDXGISwapChain::ResizeBuffers")?;
            self.size = size;
        }
        if let Some(view) = &self.view {
            return Ok(view.clone());
        }
        // In a flip-model chain, buffer 0 is always the one to draw next.
        let buffer: ID3D11Texture2D =
            unsafe { self.swap_chain.GetBuffer(0) }.context("IDXGISwapChain::GetBuffer")?;
        let mut view = None;
        unsafe {
            self.gpu
                .device
                .CreateRenderTargetView(&buffer, None, Some(&mut view))
        }
        .context("CreateRenderTargetView")?;
        let view = view.unwrap();
        self.view = Some(view.clone());
        Ok(view)
    }

    /// Shows the frame drawn since the last one, without waiting for vsync.
    pub(crate) fn present(&self) -> Result<(), GpuError> {
        let _lock = self.gpu.lock();
        unsafe { self.swap_chain.Present(0, DXGI_PRESENT(0)) }
            .ok()
            .context("IDXGISwapChain::Present")
    }
}
