//! The egui context each Win32 bar keeps in its `bar::BarState`. All access is on the
//! window thread, which lays a frame out and leaves it to `drawing`'s thread to draw.
use super::bar::{BarAction, BarSnapshot, paint_bar};
use crate::drawing::{Canvas, Frame, Kind};
use nfm_egui::egui;
use std::sync::Arc;
use windows_sys::Win32::{Foundation::HWND, Graphics::Gdi::*};

/// The bar's background, under everything it draws.
const BACKGROUND: [f32; 4] = [0x3c as f32 / 255.0, 0x38 as f32 / 255.0, 0x36 as f32 / 255.0, 1.0];

/// What a bar frame asks of its window.
pub(crate) struct BarFrame {
    /// What its clicks asked for, to run once painting is over.
    pub(crate) actions: Vec<BarAction>,
    /// The cursor to show over the bar.
    pub(crate) cursor: egui::CursorIcon,
    /// Whether egui wants another frame at once.
    pub(crate) repaint: bool,
}

/// An egui context for a bar. Its targets take exactly their own pixels: egui's
/// default reach past a widget's edge, meant for touch, would let a click between
/// the launcher and the workspaces land on one of them.
pub(crate) fn bar_context() -> egui::Context {
    let ctx = egui::Context::default();
    ctx.all_styles_mut(|style| style.interaction.interact_radius = 0.0);
    ctx
}

/// egui input for a bar frame of `size` at `time`, with mouse `events`. Bar pixels
/// are egui points, one to one, so the layout constants and window message
/// positions hold at every monitor DPI. The bar never takes focus.
pub(crate) fn bar_input(size: [u32; 2], time: f64, events: Vec<egui::Event>) -> egui::RawInput {
    let mut input = egui::RawInput {
        time: Some(time),
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(size[0] as f32, size[1] as f32),
        )),
        focused: false,
        events,
        ..Default::default()
    };
    let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
    viewport.native_pixels_per_point = Some(1.0);
    viewport.focused = Some(false);
    input
}

/// One bar's egui context, and where its frames are drawn.
pub(crate) struct BarRenderer {
    canvas: Canvas,
    ctx: egui::Context,
    /// Whether `ctx` has not sent a frame yet.
    first: bool,
    font_name: Option<String>,
    start: std::time::Instant,
}
impl BarRenderer {
    pub(crate) fn new(hwnd: HWND) -> Self {
        Self {
            canvas: Canvas::new(hwnd as isize, Kind::Bar),
            ctx: bar_context(),
            first: true,
            font_name: None,
            start: std::time::Instant::now(),
        }
    }

    /// Runs a frame of `snapshot` with the mouse `events` since the last one;
    /// `None` when there was nothing to paint.
    pub(crate) fn paint(
        &mut self,
        size: [u32; 2],
        snapshot: &BarSnapshot,
        events: Vec<egui::Event>,
        present: bool,
    ) -> Option<BarFrame> {
        let mut actions = Vec::new();
        let frame = self.render_frame(size, &snapshot.font_name, events, present, |ui| {
            actions = paint_bar(ui, size, snapshot)
        });
        frame.map(|(repaint, cursor)| BarFrame {
            actions,
            cursor,
            repaint,
        })
    }

    /// Runs a frame of `run` and leaves it to be drawn; whether egui wants another at
    /// once and the cursor it asked for, or `None` when there was nothing to paint.
    fn render_frame(
        &mut self,
        size: [u32; 2],
        font_name: &str,
        events: Vec<egui::Event>,
        present: bool,
        run: impl FnMut(&mut egui::Ui),
    ) -> Option<(bool, egui::CursorIcon)> {
        if size.contains(&0) {
            return None;
        }
        let stale = self.canvas.take_stale();
        if stale {
            // A new surface starts without the font atlas, which a new context sends
            // again in full.
            self.ctx = bar_context();
            self.first = true;
            self.font_name = None;
        }
        if self.font_name.as_deref() != Some(font_name) {
            self.ctx.set_fonts(bar_fonts(font_name));
            self.font_name = Some(font_name.to_owned());
        }
        let input = bar_input(size, self.start.elapsed().as_secs_f64(), events);
        let mut output = self.ctx.run_ui(input, run);
        // A new context always wants another. Where drawing fails, each frame would have a
        // new one, and the bar would never stop: it waits for its next frame instead.
        let again = !stale
            && output
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .is_some_and(|viewport| viewport.repaint_delay.is_zero());
        let cursor = output.platform_output.cursor_icon;
        self.canvas.draw(Frame {
            size,
            background: BACKGROUND,
            pixels_per_point: output.pixels_per_point,
            primitives: self
                .ctx
                .tessellate(std::mem::take(&mut output.shapes), output.pixels_per_point),
            textures: std::mem::take(&mut output.textures_delta),
            first: std::mem::take(&mut self.first),
            present,
            _done: None,
        });
        Some((again, cursor))
    }
}

/// The font file `key` names, loaded by `load` the first time it is asked for and
/// kept for the life of the process. Every bar's egui context, and the pickers',
/// share these bytes, and egui takes static font data without copying it, so each
/// font is in memory once. A font whose bytes match one already kept is that one.
fn shared_font(key: String, load: impl FnOnce() -> Option<Vec<u8>>) -> Option<&'static [u8]> {
    static FONTS: std::sync::Mutex<Vec<(String, &'static [u8])>> =
        std::sync::Mutex::new(Vec::new());
    let mut fonts = FONTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, bytes)) = fonts.iter().find(|(known, _)| *known == key) {
        return Some(bytes);
    }
    let loaded = load()?;
    let bytes = match fonts.iter().find(|(_, bytes)| **bytes == loaded[..]) {
        Some((_, bytes)) => *bytes,
        None => Box::leak(loaded.into_boxed_slice()),
    };
    fonts.push((key, bytes));
    Some(bytes)
}

pub(crate) fn bar_fonts(family: &str) -> egui::FontDefinitions {
    let mut definitions = egui::FontDefinitions::default();
    let mut faces: Vec<(String, &'static [u8])> = Vec::new();
    if let Some(bytes) = windows_font(family) {
        faces.push(("configured".to_owned(), bytes));
    }
    let mut folders = Vec::new();
    if let Some(root) = std::env::var_os("LOCALAPPDATA") {
        folders.push(std::path::PathBuf::from(root).join("Microsoft/Windows/Fonts"));
    }
    if let Some(root) = std::env::var_os("WINDIR") {
        folders.push(std::path::PathBuf::from(root).join("Fonts"));
    }
    for folder in folders {
        for name in [
            "JetBrainsMonoNLNerdFontPropo-Regular.ttf",
            "JetBrainsMonoNerdFontPropo-Regular.ttf",
            "JetBrainsMonoNLNerdFontMono-Regular.ttf",
        ] {
            let path = folder.join(name);
            let read = || std::fs::read(&path).ok();
            if let Some(bytes) = shared_font(path.display().to_string(), read) {
                // The configured family is often this same file, installed.
                if !faces.iter().any(|(_, known)| std::ptr::eq(*known, bytes)) {
                    faces.push((name.to_owned(), bytes));
                }
                break;
            }
        }
    }
    let names: Vec<_> = faces.iter().map(|(name, _)| name.clone()).collect();
    for (name, bytes) in faces {
        definitions
            .font_data
            .insert(name, Arc::new(egui::FontData::from_static(bytes)));
    }
    let fallback = definitions
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    definitions.families.insert(
        egui::FontFamily::Name("bar".into()),
        names.into_iter().chain(fallback).collect(),
    );
    definitions
}

/// Ask GDI for the configured installed face, without adding another font
/// library. It is read once for the process.
fn windows_font(family: &str) -> Option<&'static [u8]> {
    shared_font(format!("gdi:{family}"), || read_windows_font(family))
}

fn read_windows_font(family: &str) -> Option<Vec<u8>> {
    if family.is_empty() {
        return None;
    }
    let family: Vec<u16> = family.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let font = CreateFontW(
            -16,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            DEFAULT_QUALITY as u32,
            DEFAULT_PITCH as u32,
            family.as_ptr(),
        );
        if font.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, font);
        let count = GetFontData(dc, 0, 0, std::ptr::null_mut(), 0);
        let bytes = if count != GDI_ERROR as u32 && count > 0 && count <= 32 * 1024 * 1024 {
            let mut bytes = vec![0; count as usize];
            (GetFontData(dc, 0, 0, bytes.as_mut_ptr().cast(), count) == count).then_some(bytes)
        } else {
            None
        };
        if !old.is_null() {
            SelectObject(dc, old);
        }
        DeleteObject(font);
        DeleteDC(dc);
        bytes
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use windows_sys::Win32::{System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*};

    pub(crate) struct TestWindow(pub(crate) HWND);
    impl TestWindow {
        pub(crate) fn new() -> Self {
            unsafe {
                let class: Vec<u16> = "SWM.EguiBarTest\0".encode_utf16().collect();
                let instance = GetModuleHandleW(std::ptr::null());
                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(DefWindowProcW),
                    hInstance: instance,
                    lpszClassName: class.as_ptr(),
                    ..Default::default()
                };
                if RegisterClassW(&wc) == 0 {
                    assert_eq!(
                        windows_sys::Win32::Foundation::GetLastError(),
                        windows_sys::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS
                    );
                }
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class.as_ptr(),
                    class.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    1600,
                    40,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    instance,
                    std::ptr::null(),
                );
                assert!(!hwnd.is_null());
                Self(hwnd)
            }
        }
    }
    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }

    pub(crate) fn snapshot() -> BarSnapshot {
        BarSnapshot {
            monitor_index: 0,
            selected_monitor: true,
            tags: vec![
                (0, "1".into(), true, true, false),
                (1, "\u{f120}".into(), false, true, true),
                (2, "3".into(), false, false, false),
            ],
            workspace_info: "3 windows | Tile".into(),
            focused_window: "PowerShell — SimpleWindowManager".into(),
            segments: {
                use crate::bar::{RenderedSegment, Tone};
                let segment =
                    |header: Option<(&str, bool)>, value: &str, is_icon, tone| RenderedSegment {
                        separator: Some((" | ".into(), false)),
                        header: header.map(|(text, is_icon)| (text.into(), is_icon)),
                        value: value.into(),
                        value_is_icon: is_icon,
                        tone,
                    };
                vec![
                    segment(None, "12:34", false, Tone::Normal),
                    segment(None, "2026-10-15", false, Tone::Normal),
                    segment(Some(("CPU:", false)), " 82%", false, Tone::Warning),
                    segment(Some(("RAM:", false)), "100%", false, Tone::Critical),
                    segment(Some(("\u{f028} ", true)), "  0%", false, Tone::Off),
                    segment(None, crate::status::INTERNET_OFFLINE, true, Tone::Critical),
                ]
            },
            focus_style: Default::default(),
            mailboxes: Vec::new(),
            background_color: 0,
            focus_background_color: 0,
            text_color: 0,
            info_color: 0,
            disabled_color: 0,
            focus_text_color: 0,
            extra_focus_background_color: 0,
            font_name: "JetBrainsMonoNL NFP Regular".into(),
            normal_font_size: 12,
            icon_font_size: 13,
        }
    }

    /// Runs a frame of `snapshot` that is not shown, with `events`.
    fn frame(
        renderer: &mut BarRenderer,
        size: [u32; 2],
        snapshot: &BarSnapshot,
        events: Vec<egui::Event>,
    ) -> BarFrame {
        renderer
            .paint(size, snapshot, events, false)
            .expect("the bar painted")
    }

    /// The last frame drawn, `size` pixels, as RGBA rows from the top.
    fn pixels(renderer: &BarRenderer, size: [u32; 2]) -> Vec<u8> {
        let pixels = renderer.canvas.pixels().expect("the frame was drawn");
        assert_eq!(pixels.len(), (size[0] * size[1] * 4) as usize);
        pixels
    }

    #[test]
    fn mailboxes_paint_left_of_the_status_and_take_clicks() {
        use crate::mailbox::{Animation, Icon, MailboxSender, MailboxState, StateStyle};
        fn producer(_: MailboxSender) {}
        fn square(painter: &egui::Painter, area: egui::Rect, color: egui::Color32) {
            painter.rect_filled(area, 0, color);
        }
        let mut configuration = crate::Configuration::default();
        configuration
            .bar_mailbox("Agents", producer)
            .header("Agents:")
            .state(
                "running",
                StateStyle::icon(Icon::drawn(square, egui::Color32::RED).animation(
                    Animation::Scale {
                        min: 0.5,
                        max: 1.0,
                        period: 1.0,
                    },
                )),
            )
            .state(
                "waiting",
                StateStyle::icon(Icon::glyph("●", egui::Color32::RED)),
            )
            .state(
                "done",
                StateStyle::icon(Icon::glyph("✓", egui::Color32::GREEN)),
            );
        let mailbox = configuration.bar_mailboxes.remove(0);
        let window = TestWindow::new();
        let mut renderer = BarRenderer::new(window.0);
        let mut snapshot = snapshot();
        let size = [1600, 29];
        let counts = |running, waiting, done| {
            std::sync::Arc::new(MailboxState {
                counts: vec![
                    ("running".into(), running),
                    ("waiting".into(), waiting),
                    ("done".into(), done),
                ],
                entries: Vec::new(),
            })
        };
        snapshot.mailboxes = vec![(mailbox.clone(), counts(2, 1, 3))];
        // Presses from the right find the mailbox where the frame put it.
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let found = (0..size[0]).rev().step_by(8).find_map(|x| {
            let pos = egui::pos2(x as f32, 10.0);
            frame(&mut renderer, size, &snapshot, vec![egui::Event::PointerMoved(pos)]);
            let actions = frame(&mut renderer, size, &snapshot, vec![button(pos, true)]).actions;
            frame(&mut renderer, size, &snapshot, vec![button(pos, false)]);
            match actions[..] {
                [BarAction::ToggleMailbox { index: 0, span }] => Some(span),
                _ => None,
            }
        });
        let Some((left, right)) = found else {
            panic!("no press opened the mailbox");
        };
        frame(&mut renderer, size, &snapshot, vec![egui::Event::PointerGone]);
        frame(&mut renderer, size, &snapshot, Vec::new());
        assert!(
            right < 1500.0,
            "the mailbox overlaps the status segments: {left}..{right}"
        );
        let plain = pixels(&renderer, size);
        // Pointing at it lights it, with a hand cursor; pressing it opens it.
        let at = egui::pos2((left + right) / 2.0, 10.0);
        let hovered = frame(
            &mut renderer,
            size,
            &snapshot,
            vec![egui::Event::PointerMoved(at)],
        );
        assert!(hovered.actions.is_empty());
        assert_eq!(hovered.cursor, egui::CursorIcon::PointingHand);
        assert_ne!(
            pixels(&renderer, size),
            plain,
            "a hovered mailbox looks the same"
        );
        assert_eq!(
            frame(&mut renderer, size, &snapshot, vec![button(at, true)]).actions,
            [BarAction::ToggleMailbox {
                index: 0,
                span: (left, right),
            }]
        );
        // Input can ask for one more frame, but a quiet bar settles rather than
        // repainting without end.
        frame(&mut renderer, size, &snapshot, Vec::new());
        assert!(!frame(&mut renderer, size, &snapshot, Vec::new()).repaint);
        // A font missing a glyph would draw a box rather than the state symbol.
        let font = egui::FontId::new(12.0, egui::FontFamily::Name("bar".into()));
        for glyph in ['●', '✓'] {
            assert!(
                renderer
                    .ctx
                    .fonts_mut(|fonts| fonts.has_glyph(&font, glyph)),
                "bar fonts lack {glyph:?}"
            );
        }
        // An empty mailbox has no region, so nothing is there to press.
        snapshot.mailboxes = vec![(mailbox, counts(0, 0, 0))];
        frame(&mut renderer, size, &snapshot, vec![button(at, false)]);
        let actions = frame(&mut renderer, size, &snapshot, vec![button(at, true)]).actions;
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, BarAction::ToggleMailbox { .. })),
            "an empty mailbox took a press: {actions:?}"
        );
    }

    #[test]
    fn bars_share_one_copy_of_each_font() {
        let bytes = |definitions: &egui::FontDefinitions| {
            let mut found: Vec<(String, *const u8)> = definitions
                .font_data
                .iter()
                .map(|(name, data)| {
                    assert!(
                        matches!(data.font, std::borrow::Cow::Borrowed(_)),
                        "{name} is a copy egui would copy again"
                    );
                    (name.clone(), data.font.as_ptr())
                })
                .collect();
            found.sort();
            found
        };
        let first = bar_fonts("Consolas");
        assert!(first.font_data.contains_key("configured"));
        assert_eq!(bytes(&first), bytes(&bar_fonts("Consolas")));
        let configured = first.font_data["configured"].font.as_ptr();
        assert!(
            windows_font("Consolas").is_some_and(|face| std::ptr::eq(face.as_ptr(), configured)),
            "GDI was asked for the face again"
        );
    }

    #[test]
    fn native_bars_share_one_device_and_release_their_resources() {
        let _device = crate::drawing::tests::device();
        let first_window = TestWindow::new();
        let second_window = TestWindow::new();
        let mut first = BarRenderer::new(first_window.0);
        let mut second = BarRenderer::new(second_window.0);
        let foreground = unsafe { GetForegroundWindow() };
        let mut snapshot = snapshot();
        let size = [1600, 29];
        second
            .paint(size, &snapshot, Vec::new(), false)
            .unwrap();
        first
            .paint(size, &snapshot, Vec::new(), false)
            .unwrap();
        assert_eq!(first.canvas.device(), second.canvas.device(), "each bar made its own device");
        let rendered = pixels(&second, size);
        assert!(
            rendered
                .chunks_exact(4)
                .filter(|p| p[0] > 150 && p[1] > 150)
                .count()
                > 100,
            "text and icons must render"
        );
        assert!(
            rendered
                .chunks_exact(4)
                .filter(|p| p[..3] == [0x83, 0xa5, 0x98])
                .count()
                > 200,
            "workspace region must render"
        );
        assert!(
            rendered
                .chunks_exact(4)
                .enumerate()
                .filter(|(index, p)| {
                    let x = *index % size[0] as usize;
                    x > 600 && x < 1000 && p[1] > 110 && p[1] > p[0] + 10 && p[2] > p[0] + 5
                })
                .count()
                > 10,
            "focus outline must render"
        );
        if let Some(path) = std::env::var_os("SWM_BAR_PREVIEW_BMP") {
            let write = |path: &std::path::Path, rendered: &[u8]| {
                // A negative BMP height takes rows from the top, as read back.
                let mut bmp = Vec::new();
                bmp.extend_from_slice(b"BM");
                bmp.extend_from_slice(&(54u32 + rendered.len() as u32).to_le_bytes());
                bmp.extend_from_slice(&[0; 4]);
                bmp.extend_from_slice(&54u32.to_le_bytes());
                bmp.extend_from_slice(&40u32.to_le_bytes());
                bmp.extend_from_slice(&(size[0] as i32).to_le_bytes());
                bmp.extend_from_slice(&(-(size[1] as i32)).to_le_bytes());
                bmp.extend_from_slice(&1u16.to_le_bytes());
                bmp.extend_from_slice(&32u16.to_le_bytes());
                bmp.extend_from_slice(&[0; 24]);
                for pixel in rendered.chunks_exact(4) {
                    bmp.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
                }
                std::fs::write(path, bmp).unwrap();
            };
            let path = std::path::PathBuf::from(path);
            write(&path, &rendered);
            // The same bar on a monitor that isn't focused, beside it.
            let mut unfocused = snapshot.clone();
            unfocused.selected_monitor = false;
            second
                .paint(size, &unfocused, Vec::new(), false)
                .unwrap();
            write(
                &path.with_extension("unfocused.bmp"),
                &pixels(&second, size),
            );
        }
        snapshot.selected_monitor = false;
        snapshot.focused_window = "Long title ".repeat(200);
        snapshot.font_name = "Consolas".into();
        second
            .paint([800, 29], &snapshot, Vec::new(), true)
            .unwrap();
        assert_eq!(unsafe { GetForegroundWindow() }, foreground);
        // A bar that resizes draws at its new size.
        assert_eq!(pixels(&second, [800, 29]).len(), 800 * 29 * 4);
        drop(second);
        // Dropping one bar leaves the other drawing on the device they shared.
        first
            .paint([1600, 40], &snapshot, Vec::new(), false)
            .unwrap();
        let device = first.canvas.device().unwrap();
        drop(first);
        // A fresh window exercises shutdown followed by recreation.
        let third_window = TestWindow::new();
        let mut third = BarRenderer::new(third_window.0);
        third
            .paint([1600, 40], &snapshot, Vec::new(), true)
            .unwrap();
        assert_eq!(third.canvas.device(), Some(device));
        // The border's pictures are on that device too.
        let border = crate::border::create_border_window(0x2fbdfa, 0x7cc08e).unwrap();
        pump_until(crate::border::has_pictures);
        assert_eq!(third.canvas.device(), Some(device));
        // The device goes, as in a driver update: the frame that finds out is not drawn,
        // and the bar is whole again with the one after it. The border lets go of its
        // pictures first, and then gets them anew.
        let before = pixels(&third, [1600, 40]);
        crate::drawing::tests::lose_device();
        third
            .paint([1600, 40], &snapshot, Vec::new(), true)
            .unwrap();
        pump_until(|| !crate::border::has_pictures());
        third.canvas.device();
        third
            .paint([1600, 40], &snapshot, Vec::new(), true)
            .unwrap();
        assert_ne!(third.canvas.device(), Some(device));
        assert_eq!(pixels(&third, [1600, 40]), before);
        pump_until(crate::border::has_pictures);
        crate::border::clean();
        unsafe { DestroyWindow(border.hwnd as _) };
    }

    /// Handles this thread's messages until `done`.
    fn pump_until(done: impl Fn() -> bool) {
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !done() {
            assert!(std::time::Instant::now() < limit);
            unsafe {
                let mut message = MSG::default();
                while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}
