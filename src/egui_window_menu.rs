//! SimpleWindowManager owns this native tool window and event loop; `drawing` draws it.
//! NFM supplies only enumeration, search and the embedded picker control.
use crate::picker::{Outcome, PickerHost, PickerRequest, PickerView};
use crate::previews::Previews;
use nfm_egui::{Appearance, Placement, egui};
use std::sync::{Arc, Mutex, mpsc};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// Desktop presentation belongs to this host. NFM's compact defaults and
// caller-provided bounds remain available to terminal hosts such as Ghostty.
const PICKER_WIDTH: f32 = 1600.0;
const PICKER_MARGIN: f32 = 8.0;
pub(crate) const RESULT_ROWS: usize = 7;
pub(crate) const PREVIEW_ROWS: usize = 14;

pub(crate) fn desktop_appearance() -> Appearance {
    let mut appearance = Appearance::default();
    appearance.typography.normal = egui::FontId::monospace(15.0);
    appearance.typography.bold = egui::FontId::monospace(15.0);
    appearance.typography.row_height = 30.0;
    appearance.typography.cell_width = 9.0;
    appearance
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenBounds {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

type Completion = Arc<dyn Fn(u64, Outcome) + Send + Sync>;
enum Command {
    Show {
        session: u64,
        bounds: ScreenBounds,
        request: Box<dyn PickerRequest>,
    },
    Hide,
    Focus,
    Quit,
}

/// One persistent window and egui context. The swap chain and the textures last only while
/// a menu is open.
pub struct WindowMenuHost {
    sender: mpsc::Sender<Command>,
    context: Arc<Mutex<Option<egui::Context>>>,
    last_session: Arc<Mutex<Option<u64>>>,
}
impl WindowMenuHost {
    pub fn start(completed: impl Fn(u64, Outcome) + Send + Sync + 'static) -> Result<Self, String> {
        Self::start_with_rows(RESULT_ROWS, PREVIEW_ROWS, completed)
    }
    pub fn start_with_rows(
        result_rows: usize,
        preview_rows: usize,
        completed: impl Fn(u64, Outcome) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::start_with_preview_resolver(
            result_rows,
            preview_rows,
            crate::file_preview::resolver(Default::default()),
            completed,
        )
    }
    pub fn start_with_preview_resolver(
        result_rows: usize,
        preview_rows: usize,
        file_preview_resolver: crate::file_preview::FilePreviewResolver,
        completed: impl Fn(u64, Outcome) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let result_rows = result_rows.clamp(1, 100);
        let preview_rows = preview_rows.clamp(1, 256);
        let (sender, receiver) = mpsc::channel();
        let (ready, initialized) = mpsc::sync_channel(1);
        let context = Arc::new(Mutex::new(None));
        let thread_context = context.clone();
        let last_session = Arc::new(Mutex::new(None));
        let thread_session = last_session.clone();
        let completed: Completion = Arc::new(completed);
        let failed = completed.clone();
        std::thread::Builder::new()
            .name("swm-egui-window-menu".into())
            .spawn(move || {
                let startup_ready = ready.clone();
                let result = crate::egui_native::run(
                    move |hwnd, ctx| {
                        *thread_context.lock().unwrap() = Some(ctx.clone());
                        let appearance = desktop_appearance();
                        WindowMenuApp {
                            receiver,
                            completed,
                            hwnd,
                            pages: nfm_egui::PageStack::new(),
                            awaiting_handoff: false,
                            session: None,
                            previews: Previews::new(ctx, &appearance),
                            appearance,
                            file_preview_resolver,
                            result_rows,
                            preview_rows,
                            had_focus: false,
                            quitting: false,
                            opened_frame: None,
                            presentation: None,
                            window: None,
                            full_pane: false,
                            preview_visible: false,
                        }
                    },
                    move || {
                        let _ = startup_ready.send(Ok(()));
                    },
                );
                if let Err(error) = result {
                    let _ = ready.send(Err(error.clone()));
                    crate::error_log::report("egui window menu stopped", error.to_string());
                    if let Some(session) = *thread_session.lock().unwrap() {
                        failed(session, Outcome::Failed(error.to_string()));
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        initialized
            .recv()
            .map_err(|_| "picker startup thread stopped before initialization".to_string())??;
        Ok(Self {
            sender,
            context,
            last_session,
        })
    }
    fn send(&self, command: Command) -> Result<(), String> {
        self.sender
            .send(command)
            .map_err(|error| error.to_string())?;
        if let Some(ctx) = self.context.lock().unwrap().as_ref() {
            ctx.request_repaint();
        }
        Ok(())
    }
    pub fn show_request(
        &self,
        session: u64,
        bounds: ScreenBounds,
        request: Box<dyn PickerRequest>,
    ) -> Result<(), String> {
        *self.last_session.lock().unwrap() = Some(session);
        self.send(Command::Show {
            session,
            bounds,
            request,
        })
    }
    pub fn hide(&self) {
        *self.last_session.lock().unwrap() = None;
        let _ = self.send(Command::Hide);
    }
    pub fn focus(&self) {
        let _ = self.send(Command::Focus);
    }
}
impl Drop for WindowMenuHost {
    fn drop(&mut self) {
        let _ = self.send(Command::Quit);
    }
}

// Native pixels: the supplied monitor bounds already exclude the SWM bar.
fn picker_window_bounds(
    bounds: ScreenBounds,
    height_points: f32,
    scale: f32,
    full_pane: bool,
) -> ScreenBounds {
    if full_pane {
        return bounds;
    }
    let monitor_margin = (80.0 * scale).round() as i32;
    let width = ((PICKER_WIDTH * scale).round() as i32)
        .min(bounds.width.saturating_sub(monitor_margin))
        .max(1);
    let height = ((height_points * scale).ceil() as i32)
        .min(bounds.height.saturating_sub(monitor_margin))
        .max(1);
    ScreenBounds {
        left: bounds.left + (bounds.width - width) / 2,
        top: bounds.top + (bounds.height - height) / 2,
        width,
        height,
    }
}

/// A bar region a picker drops down from, in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BarAnchor {
    /// The region's left and right edges.
    pub left: i32,
    pub right: i32,
    /// The bar's bottom edge.
    pub top: i32,
    /// The bar's left and right edges, which the picker stays within.
    pub bounds: (i32, i32),
}

/// Which of the region's edges the picker lines up with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BarAlign {
    Left,
    Right,
}

/// A picker window dropping down from `anchor`: the picker `width_points`
/// wide and `height_points` tall, its top touching the bar and its `align`
/// edge lined up with the region's, but inside the bar. The window's
/// `margin` (points, transparent) reaches over the bar's edge so the picker
/// inside it meets both.
pub(crate) fn below_bar(
    anchor: BarAnchor,
    align: BarAlign,
    width_points: f32,
    height_points: f32,
    margin: f32,
    scale: f32,
) -> ScreenBounds {
    let margin_pixels = (margin * scale).round() as i32;
    let width = (((width_points + 2.0 * margin) * scale).round() as i32).max(1);
    let lowest = anchor.bounds.0 - margin_pixels;
    let left = match align {
        BarAlign::Left => anchor.left - margin_pixels,
        BarAlign::Right => anchor.right + margin_pixels - width,
    };
    ScreenBounds {
        left: left.clamp(
            lowest,
            (anchor.bounds.1 + margin_pixels - width).max(lowest),
        ),
        top: anchor.top - margin_pixels,
        width,
        height: (((height_points + 2.0 * margin) * scale).ceil() as i32).max(1),
    }
}

fn full_pane(menu: &dyn PickerView) -> bool {
    match menu.picker() {
        Some(picker) => {
            picker.effective_position(menu.position()) == nfm_egui::Position::FullPane
        }
        None => false,
    }
}

fn preview_visible(menu: &dyn PickerView) -> bool {
    match menu.picker() {
        Some(picker) => picker.preview_visible(),
        None => false,
    }
}

struct Page {
    menu: Box<dyn PickerView>,
    /// See `PickerHost`.
    draws_preview: bool,
}

pub(crate) struct WindowMenuApp {
    receiver: mpsc::Receiver<Command>,
    completed: Completion,
    hwnd: isize,
    /// The pickers showing, each a page on top of the one before; the top
    /// one is drawn and takes input.
    pages: nfm_egui::PageStack<Page>,
    awaiting_handoff: bool,
    session: Option<u64>,
    appearance: Appearance,
    previews: Previews,
    file_preview_resolver: crate::file_preview::FilePreviewResolver,
    result_rows: usize,
    preview_rows: usize,
    had_focus: bool,
    quitting: bool,
    opened_frame: Option<u64>,
    presentation: Option<ScreenBounds>,
    /// The window's bounds as last presented.
    window: Option<ScreenBounds>,
    full_pane: bool,
    preview_visible: bool,
}
impl WindowMenuApp {
    fn clear_content(&mut self) {
        self.pages.apply(nfm_egui::Outcome::Close);
        self.presentation = None;
        self.window = None;
        self.full_pane = false;
        self.preview_visible = false;
        self.session = None;
        self.had_focus = false;
        self.opened_frame = None;
        self.awaiting_handoff = false;
    }
    fn hide(&mut self, ctx: &egui::Context) {
        self.clear_content();
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        unsafe {
            ShowWindow(self.hwnd as _, SW_HIDE);
        }
    }
    fn finish(&mut self, ctx: &egui::Context, outcome: Outcome) {
        let session = self.session;
        self.hide(ctx);
        if let Some(session) = session {
            (self.completed)(session, outcome);
        }
    }
    /// What `page` is laid out with now, and its window is sized by.
    fn appearance(&self, page: &Page) -> Appearance {
        if page.draws_preview {
            let previewed = preview_visible(page.menu.as_ref());
            self.previews.lay_out(&self.appearance, previewed)
        } else {
            self.appearance.clone()
        }
    }
    /// Window height in points: the configured result rows, the view's header row
    /// and, while it is visible, the preview pane. A page with a height of its
    /// own gets that.
    fn height(&self, ctx: &egui::Context, menu: &dyn PickerView, appearance: &Appearance) -> f32 {
        if let Some(height) = menu.height(ctx, appearance) {
            return height + 2.0 * PICKER_MARGIN;
        }
        let row = appearance.typography.preview_row_height(ctx);
        let mut rows = self.result_rows + 1;
        if menu.has_header() {
            rows += 1;
        }
        let preview = if preview_visible(menu) || menu.sized_with_preview() {
            self.preview_rows as f32 * appearance.typography.page_row(ctx) + 15.0
        } else {
            0.0
        };
        rows as f32 * row + 56.0 + 2.0 * PICKER_MARGIN + preview
    }
    /// Where the active picker's window goes on the monitor `bounds`: where the
    /// view asks, else centered and sized by its rows, or filling the pane.
    fn window(
        &self,
        ctx: &egui::Context,
        menu: &dyn PickerView,
        appearance: &Appearance,
        bounds: ScreenBounds,
    ) -> ScreenBounds {
        let scale =
            unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(self.hwnd as _) } as f32 / 96.0;
        menu.window_bounds(ctx, appearance, PICKER_MARGIN, scale)
            .unwrap_or_else(|| {
                let height = self.height(ctx, menu, appearance);
                picker_window_bounds(bounds, height, scale, full_pane(menu))
            })
    }
    /// Size the window for the active picker; called again when its layout changes.
    fn present(&mut self, ctx: &egui::Context, bounds: ScreenBounds) {
        let Some(page) = self.pages.top() else {
            return;
        };
        let menu = page.menu.as_ref();
        let window = self.window(ctx, menu, &self.appearance(page), bounds);
        self.presentation = Some(bounds);
        self.window = Some(window);
        self.full_pane = full_pane(menu);
        self.preview_visible = preview_visible(menu);
        let visible = unsafe { IsWindowVisible(self.hwnd as _) != 0 };
        unsafe {
            SetWindowPos(
                self.hwnd as _,
                HWND_TOPMOST,
                window.left,
                window.top,
                window.width,
                window.height,
                SWP_NOACTIVATE,
            );
        }
        if !visible {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        ctx.request_repaint();
    }

    pub(crate) fn logic(&mut self, ctx: &egui::Context, close_requested: bool) {
        self.previews.let_go_of_lost();
        // Handle close/focus from the previous session before queued reopen requests.
        if close_requested && !self.quitting {
            self.finish(ctx, Outcome::Cancelled);
        }
        if self.session.is_some() {
            // Queued focus events can lag behind a Hide/Show pair. Use the actual
            // native foreground window so old events cannot cancel a new opening.
            let focused = unsafe { GetForegroundWindow() == self.hwnd as _ };
            if crate::screenshot::active() {
                // The screenshot overlay has the focus; the picker waits
                // behind it, and is left only after it has the focus again.
                self.had_focus = false;
            } else if self.had_focus && !focused {
                self.finish(ctx, Outcome::Cancelled);
            } else {
                self.had_focus |= focused;
            }
        }
        // Native wake messages process commands even while the window is hidden.
        while let Ok(command) = self.receiver.try_recv() {
            match command {
                Command::Show {
                    session,
                    bounds,
                    request,
                } => {
                    self.clear_content();
                    self.session = Some(session);
                    self.opened_frame = Some(ctx.cumulative_frame_nr());
                    match self.build(ctx, request) {
                        Ok(page) => {
                            self.pages.open(page);
                            self.present(ctx, bounds);
                        }
                        Err(error) => self.finish(ctx, Outcome::Failed(error)),
                    }
                }
                Command::Hide => self.hide(ctx),
                Command::Focus if self.session.is_some() => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                Command::Focus => {}
                Command::Quit => {
                    self.hide(ctx);
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
            }
        }
    }
    /// Build `request`'s picker as the page that goes on top of those showing.
    fn build(&self, ctx: &egui::Context, request: Box<dyn PickerRequest>) -> Result<Page, String> {
        let host = PickerHost {
            ctx,
            hwnd: self.hwnd,
            appearance: &self.appearance,
            result_rows: self.result_rows,
            preview_rows: self.preview_rows,
            file_preview_resolver: &self.file_preview_resolver,
            previews: &self.previews,
            draws_preview: Default::default(),
        };
        let menu = request.build(&host)?;
        let draws_preview = host.draws_preview.get();
        Ok(Page {
            menu,
            draws_preview,
        })
    }
    /// Size the window for the page now on top, which may have a header or
    /// a preview the last one did not.
    fn page_changed(&mut self, ctx: &egui::Context) {
        if let Some(bounds) = self.presentation {
            self.present(ctx, bounds);
        }
        ctx.request_repaint();
    }
    pub(crate) fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx();
        if self.awaiting_handoff
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.finish(ctx, Outcome::Cancelled);
            return;
        }
        // A callback can reopen the menu during the same egui frame that accepted
        // or cancelled it. Do not deliver that frame's Enter/Escape to the new picker.
        if self.opened_frame == Some(ctx.cumulative_frame_nr()) {
            ctx.input_mut(|input| input.events.clear());
        }
        let Some(page) = self.pages.top() else {
            return;
        };
        let appearance = self.appearance(page);
        let menu = &mut self.pages.top_mut().expect("just there").menu;
        let mut placement = Placement::new(ctx.content_rect());
        placement.margin = PICKER_MARGIN;
        // Ctrl+Shift+F switches away from the picker's own position.
        placement.position = menu.position();
        let outcome = menu.show(ctx, placement, &appearance, self.awaiting_handoff);
        // Ctrl+P and full-pane toggles change the window's size, as can a view
        // with its own bounds.
        let menu = self.pages.top().expect("shown above").menu.as_ref();
        if let Some(bounds) = self.presentation
            && (full_pane(menu) != self.full_pane
                || preview_visible(menu) != self.preview_visible
                || self.window != Some(self.window(ctx, menu, &appearance, bounds)))
        {
            self.present(ctx, bounds);
        }
        match outcome {
            // Keep the window for the next picker; see `awaiting_handoff`.
            Some(Outcome::Action(action)) if crate::ui::is_menu(action) => {
                self.awaiting_handoff = true;
                if let Some(session) = self.session {
                    (self.completed)(session, Outcome::Action(action));
                }
            }
            Some(Outcome::Push(request)) => match self.build(ctx, request) {
                Ok(page) => {
                    self.pages.apply(nfm_egui::Outcome::Push(page));
                    self.page_changed(ctx);
                }
                // The page asking stays, to try again.
                Err(error) => crate::error_log::report("picker page failed", error),
            },
            Some(Outcome::Back) => {
                self.pages.apply(nfm_egui::Outcome::Back);
                if self.pages.is_empty() {
                    self.finish(ctx, Outcome::Cancelled);
                } else {
                    self.page_changed(ctx);
                }
            }
            Some(outcome) => self.finish(ctx, outcome),
            None => {}
        }
    }
    pub(crate) fn quitting(&self) -> bool {
        self.quitting
    }
    pub(crate) fn awaiting_handoff(&self) -> bool {
        self.awaiting_handoff
    }
}

#[cfg(test)]
mod full_pane_geometry_tests {
    use super::*;
    fn dimensions(bounds: ScreenBounds) -> [i32; 4] {
        [bounds.left, bounds.top, bounds.width, bounds.height]
    }
    #[test]
    fn full_pane_uses_monitor_pixels_without_rescaling_or_covering_bar() {
        let monitor = ScreenBounds {
            left: -2560,
            top: 45,
            width: 2560,
            height: 1395,
        };
        for scale in [1.0, 1.5, 2.0] {
            assert_eq!(
                dimensions(picker_window_bounds(monitor, 500.0, scale, true)),
                [-2560, 45, 2560, 1395]
            );
        }
    }
    #[test]
    fn popup_restores_centered_dpi_scaled_size_and_stays_inside_monitor() {
        let monitor = ScreenBounds {
            left: -2560,
            top: 45,
            width: 2560,
            height: 1395,
        };
        assert_eq!(
            dimensions(picker_window_bounds(monitor, 500.0, 1.5, false)),
            [-2480, 367, 2400, 750]
        );
        let small = ScreenBounds {
            left: 0,
            top: 29,
            width: 800,
            height: 571,
        };
        assert_eq!(
            dimensions(picker_window_bounds(small, 500.0, 1.0, false)),
            [40, 69, 720, 491]
        );
    }
    #[test]
    fn a_drop_down_meets_its_region_and_the_bar_and_stays_inside_the_bar() {
        let anchor = BarAnchor {
            left: 1400,
            right: 1500,
            top: 30,
            bounds: (0, 1920),
        };
        // An 8-point margin is 12 pixels at 1.5: the window reaches that far
        // over the bar and past the region, so the picker inside it meets both.
        let window = below_bar(anchor, BarAlign::Right, 800.0, 300.0, 8.0, 1.5);
        assert_eq!(dimensions(window), [288, 18, 1224, 474]);
        assert_eq!(window.left + window.width - 12, anchor.right);
        assert_eq!(window.top + 12, anchor.top);
        // Left-aligned, from a region with room to its right, as the launcher is.
        let launcher = BarAnchor {
            left: 100,
            right: 144,
            ..anchor
        };
        let window = below_bar(launcher, BarAlign::Left, 400.0, 300.0, 8.0, 1.5);
        assert_eq!(window.left + 12, launcher.left);
        assert_eq!(window.width, 624);
        // Kept inside the bar, margin aside, at either end.
        let near_left = BarAnchor {
            left: 2,
            right: 200,
            ..anchor
        };
        assert_eq!(
            below_bar(near_left, BarAlign::Right, 800.0, 300.0, 8.0, 1.0).left,
            -8
        );
        assert_eq!(
            below_bar(near_left, BarAlign::Left, 800.0, 300.0, 8.0, 1.0).left,
            -6
        );
        let near_right = BarAnchor {
            left: 1800,
            right: 1900,
            ..anchor
        };
        let window = below_bar(near_right, BarAlign::Left, 800.0, 300.0, 8.0, 1.0);
        assert_eq!(window.left + window.width, 1920 + 8);
        let narrow = BarAnchor {
            left: 0,
            right: 300,
            top: 30,
            bounds: (0, 300),
        };
        assert_eq!(
            below_bar(narrow, BarAlign::Right, 800.0, 300.0, 8.0, 1.0).left,
            -8
        );
    }
}
