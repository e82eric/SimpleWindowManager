//! Win32-only egui host. No global hooks, raw-input registration, synthetic keys,
//! or attachment to another thread's input queue.
use crate::drawing::{Canvas, Frame, Kind};
use crate::egui_window_menu::WindowMenuApp;
use nfm_egui::egui;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Threading::INFINITE;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{DataExchange::*, LibraryLoader::*, Memory::*},
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
        Input::{Ime::*, KeyboardAndMouse::*},
        WindowsAndMessaging::*,
    },
};

const WAKE: u32 = WM_APP + 109;
const CLASS: &str = "SWM.NativeEguiPicker";
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn win_error(operation: &str) -> String {
    format!("{operation}: Win32 error {}", unsafe { GetLastError() })
}

#[derive(Default)]
struct Input {
    events: Vec<egui::Event>,
    close_requested: bool,
    deadline: Option<Instant>,
    surrogate: Option<u16>,
    composing: bool,
    modifiers: egui::Modifiers,
    pointer: egui::Pos2,
}
impl Input {
    fn set_modifiers(&mut self, modifiers: egui::Modifiers) {
        self.modifiers = modifiers;
        self.events.push(egui::Event::ModifiersChanged(modifiers));
    }
    fn wake(&mut self, delay: Duration) {
        let Some(deadline) = Instant::now().checked_add(delay) else {
            return;
        };
        self.deadline = Some(self.deadline.map_or(deadline, |old| old.min(deadline)));
    }
    fn text(&mut self, unit: u16) {
        if (0xd800..=0xdbff).contains(&unit) {
            self.surrogate = Some(unit);
            return;
        }
        let scalar = if (0xdc00..=0xdfff).contains(&unit) {
            self.surrogate
                .take()
                .map(|high| 0x10000 + ((high as u32 - 0xd800) << 10) + unit as u32 - 0xdc00)
        } else {
            self.surrogate = None;
            Some(unit as u32)
        };
        if let Some(ch) = scalar
            .and_then(char::from_u32)
            .filter(|ch| !ch.is_control())
        {
            self.events.push(egui::Event::Text(ch.to_string()));
        }
    }
}

fn modifiers() -> egui::Modifiers {
    let down = |key: u16| unsafe { GetKeyState(key as i32) as u16 & 0x8000 != 0 };
    let ctrl = down(VK_CONTROL);
    egui::Modifiers {
        alt: down(VK_MENU),
        ctrl,
        shift: down(VK_SHIFT),
        mac_cmd: false,
        command: ctrl,
    }
}
fn key(vk: u32, shift: bool) -> Option<egui::Key> {
    use egui::Key::*;
    Some(match vk {
        0x08 => Backspace,
        0x09 => Tab,
        0x0d => Enter,
        0x1b => Escape,
        0x20 => Space,
        0x21 => PageUp,
        0x22 => PageDown,
        0x23 => End,
        0x24 => Home,
        0x25 => ArrowLeft,
        0x26 => ArrowUp,
        0x27 => ArrowRight,
        0x28 => ArrowDown,
        0x2d => Insert,
        0x2e => Delete,
        0x30 => Num0,
        0x31 => Num1,
        0x32 => Num2,
        0x33 => Num3,
        0x34 => Num4,
        0x35 => Num5,
        0x36 => Num6,
        0x37 => Num7,
        0x38 => Num8,
        0x39 => Num9,
        0x41 => A,
        0x42 => B,
        0x43 => C,
        0x44 => D,
        0x45 => E,
        0x46 => F,
        0x47 => G,
        0x48 => H,
        0x49 => I,
        0x4a => J,
        0x4b => K,
        0x4c => L,
        0x4d => M,
        0x4e => N,
        0x4f => O,
        0x50 => P,
        0x51 => Q,
        0x52 => R,
        0x53 => S,
        0x54 => T,
        0x55 => U,
        0x56 => V,
        0x57 => W,
        0x58 => X,
        0x59 => Y,
        0x5a => Z,
        0x70 => F1,
        0x71 => F2,
        0x72 => F3,
        0x73 => F4,
        0x74 => F5,
        0x75 => F6,
        0x76 => F7,
        0x77 => F8,
        0x78 => F9,
        0x79 => F10,
        0x7a => F11,
        0x7b => F12,
        0xba => Semicolon,
        0xbb => Equals,
        0xbc => Comma,
        0xbd => Minus,
        0xbe => Period,
        0xbf if shift => Questionmark,
        0xbf => Slash,
        0xc0 => Backtick,
        0xdb => OpenBracket,
        0xdc => Backslash,
        0xdd => CloseBracket,
        0xde => Quote,
        _ => return None,
    })
}

unsafe fn clipboard_read(hwnd: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return None;
        }
        let data = GetClipboardData(13);
        let mut result = None;
        if !data.is_null() {
            let ptr = GlobalLock(data) as *const u16;
            if !ptr.is_null() {
                let max = GlobalSize(data) / 2;
                let units = std::slice::from_raw_parts(ptr, max);
                let end = units.iter().position(|&x| x == 0).unwrap_or(max);
                result = Some(String::from_utf16_lossy(&units[..end]));
                GlobalUnlock(data);
            }
        }
        CloseClipboard();
        result
    }
}
unsafe fn clipboard_write(hwnd: HWND, text: &str) {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return;
        }
        let units = wide(text);
        let data = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
        if !data.is_null() {
            let ptr = GlobalLock(data) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
                GlobalUnlock(data);
                if EmptyClipboard() == 0 || SetClipboardData(13, data).is_null() {
                    GlobalFree(data);
                }
            } else {
                GlobalFree(data);
            }
        }
        CloseClipboard();
    }
}
unsafe fn composition(hwnd: HWND, kind: u32) -> String {
    unsafe {
        let context = ImmGetContext(hwnd);
        if context.is_null() {
            return String::new();
        }
        let count = ImmGetCompositionStringW(context, kind, std::ptr::null_mut(), 0);
        let mut units = vec![0u16; count.max(0) as usize / 2];
        if !units.is_empty() {
            ImmGetCompositionStringW(context, kind, units.as_mut_ptr().cast(), count as u32);
        }
        ImmReleaseContext(hwnd, context);
        String::from_utf16_lossy(&units)
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize {
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Input;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        // Never call reentrant native APIs while retaining this mutable reference.
        match msg {
            WAKE => {
                (&mut *ptr).wake(Duration::from_millis(wparam as u64));
                return 0;
            }
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                EndPaint(hwnd, &ps);
                (&mut *ptr).wake(Duration::ZERO);
                return 0;
            }
            WM_CLOSE => {
                (&mut *ptr).close_requested = true;
                (&mut *ptr).wake(Duration::ZERO);
                return 0;
            }
            WM_SIZE | WM_DPICHANGED => {
                (&mut *ptr).wake(Duration::ZERO);
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                let input = &mut *ptr;
                let mods = if msg == WM_SETFOCUS {
                    modifiers()
                } else {
                    egui::Modifiers::NONE
                };
                input.surrogate = None;
                input
                    .events
                    .push(egui::Event::WindowFocused(msg == WM_SETFOCUS));
                input.set_modifiers(mods);
                input.wake(Duration::ZERO);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
                let mods = modifiers();
                let pressed = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
                let repeat = pressed && lparam as u32 & (1 << 30) != 0;
                let paste = pressed
                    && ((mods.ctrl && wparam == b'V' as usize)
                        || (mods.shift && wparam == VK_INSERT as usize));
                let pasted = if paste { clipboard_read(hwnd) } else { None };
                let input = &mut *ptr;
                input.set_modifiers(mods);
                if pressed && mods.alt && wparam == VK_F4 as usize {
                    input.close_requested = true;
                    input.wake(Duration::ZERO);
                    return 0;
                }
                if let Some(text) = pasted {
                    input.events.push(egui::Event::Paste(text));
                } else if pressed && mods.ctrl && !mods.shift && wparam == b'X' as usize {
                    input.events.push(egui::Event::Cut);
                } else if let Some(logical_key) = key(wparam as u32, mods.shift) {
                    input.events.push(egui::Event::Key {
                        key: logical_key,
                        physical_key: key(wparam as u32, false),
                        pressed,
                        repeat,
                        modifiers: mods,
                    });
                }
                input.wake(Duration::ZERO);
                // Suppress the popup's native Alt menu behavior; global SWM hook remains independent.
                return 0;
            }
            WM_CHAR | WM_SYSCHAR => {
                let input = &mut *ptr;
                if !input.composing {
                    input.text(wparam as u16);
                }
                input.wake(Duration::ZERO);
                return 0;
            }
            WM_IME_STARTCOMPOSITION => {
                (&mut *ptr).composing = true;
                return 0;
            }
            WM_IME_COMPOSITION => {
                if lparam as u32 & GCS_RESULTSTR != 0 {
                    let text = composition(hwnd, GCS_RESULTSTR);
                    (&mut *ptr)
                        .events
                        .push(egui::Event::Ime(egui::ImeEvent::Commit(text)));
                } else if lparam as u32 & GCS_COMPSTR != 0 {
                    let text = composition(hwnd, GCS_COMPSTR);
                    (&mut *ptr)
                        .events
                        .push(egui::Event::Ime(egui::ImeEvent::Preedit {
                            text,
                            active_range_chars: None,
                        }));
                }
                (&mut *ptr).wake(Duration::ZERO);
                return 0;
            }
            WM_IME_ENDCOMPOSITION => {
                (&mut *ptr).composing = false;
                (&mut *ptr)
                    .events
                    .push(egui::Event::Ime(egui::ImeEvent::Preedit {
                        text: String::new(),
                        active_range_chars: None,
                    }));
                (&mut *ptr).wake(Duration::ZERO);
                return 0;
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
            | WM_MBUTTONDOWN | WM_MBUTTONUP => {
                let scale = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd) as f32 / 96.0;
                let pos = egui::pos2(
                    lparam as u16 as i16 as f32 / scale,
                    (lparam >> 16) as u16 as i16 as f32 / scale,
                );
                let mods = modifiers();
                if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
                    SetCapture(hwnd);
                }
                if matches!(msg, WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP) {
                    ReleaseCapture();
                }
                let input = &mut *ptr;
                input.pointer = pos;
                input.events.push(egui::Event::PointerMoved(pos));
                if msg != WM_MOUSEMOVE {
                    let button = match msg {
                        WM_LBUTTONDOWN | WM_LBUTTONUP => egui::PointerButton::Primary,
                        WM_RBUTTONDOWN | WM_RBUTTONUP => egui::PointerButton::Secondary,
                        _ => egui::PointerButton::Middle,
                    };
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button,
                        pressed: matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN),
                        modifiers: mods,
                    });
                }
                input.wake(Duration::ZERO);
                return 0;
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let delta = (wparam >> 16) as u16 as i16 as f32 / 120.0 * 3.0;
                let input = &mut *ptr;
                input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    phase: egui::TouchPhase::Move,
                    delta: if msg == WM_MOUSEWHEEL {
                        egui::vec2(0.0, delta)
                    } else {
                        egui::vec2(delta, 0.0)
                    },
                    modifiers: modifiers(),
                });
                input.wake(Duration::ZERO);
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

struct NativeWindow {
    hwnd: HWND,
    input: Box<Input>,
}
impl NativeWindow {
    fn new() -> Result<Self, String> {
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class = wide(CLASS);
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                lpszClassName: class.as_ptr(),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(win_error("RegisterClassW"));
            }
            let mut window = Self {
                hwnd: std::ptr::null_mut(),
                input: Box::default(),
            };
            window.hwnd = CreateWindowExW(
                // DirectComposition supplies every pixel, with the alpha that
                // lets what is behind the window show around its panels.
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
                class.as_ptr(),
                wide("SimpleWindowManager window switcher").as_ptr(),
                WS_POPUP | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                0,
                0,
                1600,
                312,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                (&mut *window.input as *mut Input).cast(),
            );
            if window.hwnd.is_null() {
                return Err(win_error("CreateWindowExW"));
            }
            Ok(window)
        }
    }
}
impl Drop for NativeWindow {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

/// How long a window that is about to show waits for its first frame, which then comes
/// late. After a lost device the drawing thread waits for the border's window, whose thread
/// can wait for another program, or for this very window to say its title.
const LONGEST_WAIT: Duration = Duration::from_millis(500);

/// Leaves the window's frames to the drawing thread, and has nothing there while the window
/// is hidden.
struct Painter {
    canvas: Canvas,
    /// Whether the thread has the textures of the frames so far.
    started: bool,
    /// Every texture but the font atlas, which egui keeps itself, to send them again.
    textures: HashMap<egui::TextureId, Vec<egui::epaint::ImageDelta>>,
}
impl Painter {
    fn new(hwnd: HWND) -> Self {
        Self {
            canvas: Canvas::new(hwnd as isize, Kind::Picker { wake: WAKE }),
            started: false,
            textures: HashMap::new(),
        }
    }

    /// Notes the textures that a frame changes.
    fn keep(&mut self, delta: &egui::TexturesDelta) {
        for (id, images) in &delta.set {
            if *id == egui::TextureId::default() {
                continue;
            }
            let kept = self.textures.entry(*id).or_default();
            for image in images {
                if image.is_whole() {
                    kept.clear();
                }
                kept.push(image.clone());
            }
        }
    }

    /// All textures as they are now.
    fn all(&self, ctx: &egui::Context) -> egui::TexturesDelta {
        let mut all = egui::TexturesDelta::default();
        all.push(
            egui::TextureId::default(),
            egui::epaint::ImageDelta::full(
                ctx.fonts(|fonts| fonts.image()),
                egui::TextureOptions::LINEAR,
            ),
        );
        for (id, images) in &self.textures {
            for image in images {
                all.push(*id, image.clone());
            }
        }
        all
    }

    /// Leaves `output` to be drawn at `size` pixels and shown when `present`. With `wait`,
    /// goes on once that is done or can't be, or after `LONGEST_WAIT`.
    fn draw(
        &mut self,
        ctx: &egui::Context,
        size: [u32; 2],
        output: &mut egui::FullOutput,
        present: bool,
        wait: bool,
    ) {
        if self.canvas.take_stale() {
            self.started = false;
        }
        let first = !self.started;
        let mut textures = std::mem::take(&mut output.textures_delta);
        self.keep(&textures);
        if first {
            textures.set = std::mem::take(&mut self.all(ctx).set);
        }
        // Only now, since the frame can still draw with them.
        self.textures.retain(|id, _| !textures.free.contains(id));
        let (done, drawn) = std::sync::mpsc::sync_channel(0);
        self.canvas.draw(Frame {
            size,
            background: [0.0; 4],
            pixels_per_point: output.pixels_per_point,
            primitives: ctx.tessellate(std::mem::take(&mut output.shapes), output.pixels_per_point),
            textures,
            first,
            present,
            _done: wait.then_some(done),
        });
        self.started = true;
        if wait {
            // Nothing is ever sent: it ends when the frame is dropped.
            let _ = drawn.recv_timeout(LONGEST_WAIT);
        }
    }

    /// Takes the texture changes of a frame that nobody sees, and lets go of what the
    /// window has on the device.
    fn hide(&mut self, output: &mut egui::FullOutput) {
        if std::mem::take(&mut self.started) {
            self.canvas.clear();
        }
        self.keep(&output.textures_delta);
        self.textures
            .retain(|id, _| !output.textures_delta.free.contains(id));
        output.textures_delta.clear();
    }
}

pub(crate) fn run(
    create: impl FnOnce(isize, &egui::Context) -> WindowMenuApp,
    ready: impl FnOnce(),
) -> Result<(), String> {
    // DPI policy belongs to the popup thread, never the WM's other windows.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let mut window = NativeWindow::new()?;
    let mut painter = Painter::new(window.hwnd);
    let ctx = egui::Context::default();
    let hwnd_id = window.hwnd as usize;
    ctx.set_request_repaint_callback(move |info| unsafe {
        if info.delay != Duration::MAX {
            PostMessageW(
                hwnd_id as HWND,
                WAKE,
                info.delay.as_millis().min(u32::MAX as u128 - 1) as usize,
                0,
            );
        }
    });
    let mut app = create(window.hwnd as isize, &ctx);
    ready();
    let start = Instant::now();
    window.input.wake(Duration::ZERO);
    loop {
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if message.message == WM_QUIT {
                    app.logic(&ctx, true);
                    return Ok(());
                }
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        let due = window
            .input
            .deadline
            .is_some_and(|deadline| deadline <= Instant::now());
        if due {
            window.input.deadline = None;
            let close = std::mem::take(&mut window.input.close_requested);
            app.logic(&ctx, close);
            if app.quitting() {
                break;
            }
            let mut rect = RECT::default();
            unsafe {
                GetClientRect(window.hwnd, &mut rect);
            }
            let size = [rect.right.max(1) as u32, rect.bottom.max(1) as u32];
            let scale = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(window.hwnd) }
                as f32
                / 96.0;
            let focused = unsafe { GetForegroundWindow() == window.hwnd };
            let mut input = egui::RawInput {
                time: Some(start.elapsed().as_secs_f64()),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(size[0] as f32 / scale, size[1] as f32 / scale),
                )),
                events: std::mem::take(&mut window.input.events),
                focused,
                ..Default::default()
            };
            let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            viewport.native_pixels_per_point = Some(scale);
            viewport.focused = Some(focused);
            let mut output = ctx.run_ui(input, |ui| app.ui(ui));
            let visible = unsafe { IsWindowVisible(window.hwnd) != 0 };
            let shown = output
                .viewport_output
                .values()
                .flat_map(|viewport| &viewport.commands)
                .fold(visible, |shown, command| match command {
                    egui::ViewportCommand::Visible(visible) => *visible,
                    _ => shown,
                });
            if shown {
                // Keep the last complete frame visible while the main thread
                // resolves a menu command. The accepting frame has closed rows.
                // A window that is about to show has its frame first.
                painter.draw(&ctx, size, &mut output, !app.awaiting_handoff(), !visible);
            } else {
                painter.hide(&mut output);
            }
            for command in &output.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    unsafe {
                        clipboard_write(window.hwnd, text);
                    }
                }
            }
            for viewport in output.viewport_output.values() {
                for command in &viewport.commands {
                    unsafe {
                        match command {
                            egui::ViewportCommand::Visible(true) => {
                                ShowWindow(window.hwnd, SW_SHOW);
                            }
                            egui::ViewportCommand::Visible(false) => {
                                ShowWindow(window.hwnd, SW_HIDE);
                            }
                            egui::ViewportCommand::Focus => {
                                SetForegroundWindow(window.hwnd);
                                SetFocus(window.hwnd);
                            }
                            _ => {}
                        }
                    }
                }
            }
            if let Some(ime) = &output.platform_output.ime {
                unsafe {
                    let context = ImmGetContext(window.hwnd);
                    if !context.is_null() {
                        let form = COMPOSITIONFORM {
                            dwStyle: CFS_POINT,
                            ptCurrentPos: POINT {
                                x: (ime.cursor_rect.left() * scale) as i32,
                                y: (ime.cursor_rect.bottom() * scale) as i32,
                            },
                            ..Default::default()
                        };
                        ImmSetCompositionWindow(context, &form);
                        ImmReleaseContext(window.hwnd, context);
                    }
                }
            }
        }
        let timeout = window.input.deadline.map_or(INFINITE, |deadline| {
            deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .saturating_add(1)
                .min(u32::MAX as u128 - 1) as u32
        });
        unsafe {
            if MsgWaitForMultipleObjectsEx(
                0,
                std::ptr::null(),
                timeout,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            ) == WAIT_FAILED
            {
                return Err(win_error("MsgWaitForMultipleObjectsEx"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picker_gets_its_pictures_back_after_a_lost_device_and_leaves_none_when_hidden() {
        let _device = crate::drawing::tests::device();
        let mut window = NativeWindow::new().unwrap();
        let mut painter = Painter::new(window.hwnd);
        let ctx = egui::Context::default();
        let picture = ctx.load_texture(
            "picture",
            egui::ColorImage::filled([8, 8], egui::Color32::from_rgb(200, 40, 60)),
            egui::TextureOptions::LINEAR,
        );
        let size = [320, 200];
        let run = || {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(320.0, 200.0),
                )),
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                ui.label("some text");
                ui.image((picture.id(), egui::vec2(40.0, 40.0)));
            })
        };
        let red = |pixels: &[u8]| {
            pixels
                .chunks_exact(4)
                .filter(|pixel| *pixel == [200, 40, 60, 255])
                .count()
        };
        painter.draw(&ctx, size, &mut run(), true, true);
        let before = painter.canvas.pixels().unwrap();
        assert!(red(&before) > 1200, "the picture is drawn");
        assert_eq!(before[before.len() - 1], 0, "what is behind the window shows");
        assert!(painter.canvas.has_texture(picture.id()));

        // The frame that finds the device gone is not drawn, and the window is told.
        window.input.deadline = None;
        crate::drawing::tests::lose_device();
        painter.draw(&ctx, size, &mut run(), true, true);
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, window.hwnd, WAKE, WAKE, PM_REMOVE) != 0 {
                DispatchMessageW(&message);
            }
        }
        assert!(window.input.deadline.is_some());
        painter.draw(&ctx, size, &mut run(), true, true);
        assert!(painter.canvas.pixels().unwrap() == before);

        // A hidden one has nothing on the device, and is whole when it shows again.
        painter.hide(&mut run());
        assert_eq!(painter.canvas.device(), None);
        assert!(!painter.canvas.has_texture(picture.id()));
        painter.draw(&ctx, size, &mut run(), true, true);
        assert!(painter.canvas.pixels().unwrap() == before);
    }
    #[test]
    fn a_picker_opens_while_the_borders_window_does_not_let_go_of_a_lost_device() {
        let _device = crate::drawing::tests::device();
        let window = NativeWindow::new().unwrap();
        let mut painter = Painter::new(window.hwnd);
        let ctx = egui::Context::default();
        let run = || {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.label("some text");
            })
        };
        // This window stands for the border's too, and answers no messages.
        let _pictures = crate::drawing::draw_pictures(window.hwnd as isize, WM_APP + 99, vec![]);
        painter.draw(&ctx, [320, 200], &mut run(), true, true);
        let before = painter.canvas.pixels().unwrap();
        painter.hide(&mut run());
        crate::drawing::tests::lose_device();

        let start = Instant::now();
        painter.draw(&ctx, [320, 200], &mut run(), true, true);
        let waited = start.elapsed();
        assert!(waited >= LONGEST_WAIT, "the drawing thread waits too");
        assert!(waited < 4 * LONGEST_WAIT);
        crate::drawing::let_go();
        assert!(painter.canvas.pixels().unwrap() == before);
    }
    #[test]
    fn a_previews_text_is_drawn_again_after_a_lost_device() {
        let _device = crate::drawing::tests::device();
        let window = NativeWindow::new().unwrap();
        let mut painter = Painter::new(window.hwnd);
        let ctx = egui::Context::default();
        ctx.global_style_mut(|style| style.visuals.text_cursor.blink = false);
        let appearance = crate::egui_window_menu::desktop_appearance();
        let previews = crate::previews::Previews::new(&ctx, &appearance);
        let row = crate::egui_data_menu::DataRow {
            cells: vec!["a row".into()],
            preview: Some("some text".into()),
        };
        let columns = vec!["column".into()];
        let mut picker =
            crate::egui_data_menu::picker(&ctx, "title".into(), columns, vec![row], 3, 5).unwrap();
        previews.draw(&mut picker);
        let mut frame = |painter: &mut Painter| {
            previews.let_go_of_lost();
            let appearance = previews.lay_out(&appearance, true);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 400.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let placement = nfm_egui::Placement::new(ui.ctx().content_rect());
                picker.show(ui.ctx(), placement, &appearance, false);
            });
            let is_text =
                |shape: &egui::epaint::ClippedShape| matches!(shape.shape, egui::Shape::Callback(_));
            let has_text = output.shapes.iter().any(is_text);
            painter.draw(&ctx, [640, 400], &mut output, true, false);
            has_text
        };
        let mut until_text = |painter: &mut Painter| {
            let start = Instant::now();
            while !frame(painter) {
                assert!(start.elapsed() < Duration::from_secs(20), "no text came");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        until_text(&mut painter);
        until_text(&mut painter);
        let before = painter.canvas.pixels().unwrap();
        let device = painter.canvas.device();

        crate::drawing::tests::lose_device();
        // The drawing thread finds out with the next frame, and then waits for this one. The
        // frame after that is left there with the old text.
        let start = Instant::now();
        until_text(&mut painter);
        until_text(&mut painter);
        while !crate::drawing::pages_recalled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        until_text(&mut painter);
        until_text(&mut painter);
        assert!(painter.canvas.pixels().unwrap() == before);
        assert_ne!(painter.canvas.device(), device);
        // If something had still held the old device, it had tried again after 5 seconds.
        assert!(start.elapsed() < Duration::from_secs(4));
    }
    #[test]
    fn shift_release_and_focus_handoff_do_not_leak_modifiers() {
        let ctx = egui::Context::default();
        let mut input = Input::default();
        input.set_modifiers(egui::Modifiers::ALT | egui::Modifiers::SHIFT);
        ctx.run_ui(
            egui::RawInput {
                events: std::mem::take(&mut input.events),
                ..Default::default()
            },
            |_| {},
        )
        .drop_without_applying_deltas();
        assert!(ctx.input(|state| state.modifiers.shift));
        // Releasing the opening chord updates state even with no egui key event.
        input.set_modifiers(egui::Modifiers::NONE);
        ctx.run_ui(
            egui::RawInput {
                events: std::mem::take(&mut input.events),
                ..Default::default()
            },
            |_| {},
        )
        .drop_without_applying_deltas();
        assert_eq!(ctx.input(|state| state.modifiers), egui::Modifiers::NONE);
        input.set_modifiers(egui::Modifiers::SHIFT);
        input.events.push(egui::Event::WindowFocused(false));
        input.set_modifiers(egui::Modifiers::NONE);
        input.events.push(egui::Event::WindowFocused(true));
        input.set_modifiers(egui::Modifiers::ALT);
        ctx.run_ui(
            egui::RawInput {
                events: std::mem::take(&mut input.events),
                ..Default::default()
            },
            |_| {},
        )
        .drop_without_applying_deltas();
        assert_eq!(ctx.input(|state| state.modifiers), egui::Modifiers::ALT);
    }
    #[test]
    fn utf16_text_and_control_characters() {
        let mut input = Input::default();
        for unit in "a😀\r\u{16}".encode_utf16() {
            input.text(unit);
        }
        assert_eq!(input.events.len(), 2);
        assert!(matches!(&input.events[1], egui::Event::Text(text) if text == "😀"));
    }
    #[test]
    fn shifted_help_key_and_physical_slash() {
        assert_eq!(key(VK_OEM_2 as u32, true), Some(egui::Key::Questionmark));
        assert_eq!(key(VK_OEM_2 as u32, false), Some(egui::Key::Slash));
    }
    #[test]
    fn immediate_wakeup_precedes_delayed_repaint() {
        let mut input = Input::default();
        input.wake(Duration::from_secs(10));
        input.wake(Duration::ZERO);
        assert!(input.deadline.unwrap() <= Instant::now());
        let immediate = input.deadline;
        input.wake(Duration::from_secs(20));
        assert_eq!(input.deadline, immediate);
    }
}
