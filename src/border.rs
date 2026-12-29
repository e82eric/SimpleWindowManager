#[derive(Debug)]
pub struct BorderWindow {
    pub hwnd: isize,
}

pub fn border_rect(target: crate::Rect) -> crate::Rect {
    crate::Rect {
        left: target.left - 9,
        top: target.top - 9,
        right: target.right + 9,
        bottom: target.bottom + 9,
    }
}

mod dcomp {
    use std::cell::RefCell;
    use std::time::Instant;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::DirectComposition::*;
    use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;

    thread_local! {
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    fn logged<T>(
        context: &'static str,
        result: windows::core::Result<T>,
    ) -> crate::platform_error::PlatformResult<T> {
        result
            .map_err(|error| crate::platform_error::PlatformError::hresult(context, error.code().0))
    }

    // Slice a 33px reference border into 16px corners and 1px edge strips.
    // The curve ends at 14px, so all stretching happens on straight sections.
    const SLICES: [(u32, u32, u32, u32); 8] = [
        (0, 0, 16, 16),
        (17, 0, 16, 16),
        (0, 17, 16, 16),
        (17, 17, 16, 16),
        (16, 0, 1, 16),
        (16, 17, 1, 16),
        (0, 16, 16, 1),
        (17, 16, 16, 1),
    ];

    // x, y, horizontal scale, vertical scale; tiny windows shrink corners
    // rather than overlapping them or producing negative edge lengths.
    fn placements(width: u32, height: u32) -> [(f32, f32, f32, f32); 8] {
        let w = width as f32;
        let h = height as f32;
        let cw = 16.0_f32.min(w / 2.0);
        let ch = 16.0_f32.min(h / 2.0);
        let sx = cw / 16.0;
        let sy = ch / 16.0;
        [
            (0.0, 0.0, sx, sy),
            (w - cw, 0.0, sx, sy),
            (0.0, h - ch, sx, sy),
            (w - cw, h - ch, sx, sy),
            (cw, 0.0, w - 2.0 * cw, sy),
            (cw, h - ch, w - 2.0 * cw, sy),
            (0.0, ch, sx, h - 2.0 * ch),
            (w - cw, ch, sx, h - 2.0 * ch),
        ]
    }

    struct Piece {
        visual: IDCompositionVisual,
        scale: IDCompositionScaleTransform,
        /// Its picture in each color, once `drawing` has drawn them.
        pictures: Option<[IDXGISwapChain3; 2]>,
    }

    struct State {
        /// Where `drawing` leaves the pictures.
        drawn: crate::drawing::Drawn,
        device: IDCompositionDesktopDevice,
        _target: IDCompositionTarget,
        _root: IDCompositionVisual,
        pieces: Vec<Piece>,
        /// The visuals that the pictures were made on, which hold them too.
        spares: Vec<IDCompositionVisual>,
        previous: Option<(u32, u32, bool)>,
    }

    /// The part `slice` of the reference border in `color`, a COLORREF, as premultiplied
    /// BGRA rows: a line 5 pixels wide around a rectangle from 7 to 26, its corners
    /// rounded by 7.
    fn picture(slice: (u32, u32, u32, u32), color: u32) -> Vec<u8> {
        const SAMPLES: u32 = 16;
        let (left, top, width, height) = slice;
        let on_line = |x: f32, y: f32| {
            let [x, y] = [x, y].map(|at| (at - 16.5).abs() - (9.5 - 7.0));
            let distance = x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) - 7.0;
            distance.abs() <= 2.5
        };
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in top..top + height {
            for x in left..left + width {
                let at =
                    |pixel: u32, sample: u32| pixel as f32 + (sample as f32 + 0.5) / SAMPLES as f32;
                let covered = (0..SAMPLES * SAMPLES)
                    .filter(|sample| on_line(at(x, sample % SAMPLES), at(y, sample / SAMPLES)))
                    .count() as u32;
                let part = |full: u32| {
                    ((full * covered + SAMPLES * SAMPLES / 2) / (SAMPLES * SAMPLES)) as u8
                };
                let [r, g, b, _] = color.to_le_bytes().map(u32::from);
                pixels.extend([part(b), part(g), part(r), part(255)]);
            }
        }
        pixels
    }

    impl State {
        unsafe fn new(
            hwnd: isize,
            normal: u32,
            lost: u32,
        ) -> crate::platform_error::PlatformResult<Self> {
            // Without a device of its own to draw with: `drawing` draws the pictures.
            let device: IDCompositionDesktopDevice =
                logged("DCompositionCreateDevice2(border)", unsafe {
                    DCompositionCreateDevice2(None::<&windows::core::IUnknown>)
                })?;
            let target = logged("CreateTargetForHwnd(border)", unsafe {
                device.CreateTargetForHwnd(HWND(hwnd as _), true)
            })?;
            let root = logged("CreateVisual(border root)", unsafe {
                device.CreateVisual()
            })?;
            let mut pieces = Vec::with_capacity(8);
            let mut pictures = Vec::with_capacity(16);
            let mut spares = Vec::with_capacity(16);
            for slice in SLICES {
                for color in [normal, lost] {
                    let spare: IDCompositionVisual =
                        logged("CreateVisual(border picture)", unsafe {
                            device.CreateVisual()
                        })?
                        .into();
                    pictures.push(crate::drawing::Picture {
                        size: [slice.2, slice.3],
                        pixels: picture(slice, color),
                        visual: spare.clone(),
                    });
                    spares.push(spare);
                }
                let visual = logged("CreateVisual(border piece)", unsafe {
                    device.CreateVisual()
                })?;
                let scale = logged("CreateScaleTransform(border piece)", unsafe {
                    device.CreateScaleTransform()
                })?;
                unsafe {
                    logged("SetTransform(border piece)", visual.SetTransform(&scale))?;
                    logged(
                        "AddVisual(border piece)",
                        root.AddVisual(&visual, true, None::<&IDCompositionVisual>),
                    )?;
                }
                pieces.push(Piece {
                    visual: visual.into(),
                    scale,
                    pictures: None,
                });
            }
            logged("SetRoot(border)", unsafe { target.SetRoot(&root) })?;
            // The first draw positions all pieces; `take_pictures` fills them.
            Ok(Self {
                drawn: crate::drawing::draw_pictures(hwnd, super::PICTURES_DRAWN, pictures),
                device,
                _target: target,
                _root: root.into(),
                pieces,
                spares,
                previous: None,
            })
        }

        /// Drops the pictures and takes them off every visual.
        fn let_go(&mut self) -> crate::platform_error::PlatformResult<()> {
            let nothing = None::<&windows::core::IUnknown>;
            for piece in &mut self.pieces {
                piece.pictures = None;
                logged("SetContent(border piece, none)", unsafe {
                    piece.visual.SetContent(nothing)
                })?;
            }
            for spare in &self.spares {
                logged("SetContent(border picture, none)", unsafe {
                    spare.SetContent(nothing)
                })?;
            }
            logged("Commit(border without pictures)", unsafe {
                self.device.Commit()
            })
        }

        unsafe fn draw(
            &mut self,
            width: u32,
            height: u32,
            lost_focus: bool,
        ) -> crate::platform_error::PlatformResult<()> {
            let current = (width, height, lost_focus);
            if width == 0 || height == 0 || self.previous == Some(current) {
                return Ok(());
            }
            let started = crate::error_log::debug_output_enabled().then(Instant::now);
            let resized = self
                .previous
                .is_none_or(|old| old.0 != width || old.1 != height);
            let recolored = self.previous.is_none_or(|old| old.2 != lost_focus);
            for (piece, (x, y, sx, sy)) in self.pieces.iter().zip(placements(width, height)) {
                unsafe {
                    if resized {
                        logged("SetOffsetX(border piece)", piece.visual.SetOffsetX2(x))?;
                        logged("SetOffsetY(border piece)", piece.visual.SetOffsetY2(y))?;
                        logged("SetScaleX(border piece)", piece.scale.SetScaleX2(sx))?;
                        logged("SetScaleY(border piece)", piece.scale.SetScaleY2(sy))?;
                    }
                    if recolored && let Some(pictures) = &piece.pictures {
                        logged(
                            "SetContent(border color)",
                            piece.visual.SetContent(&pictures[usize::from(lost_focus)]),
                        )?;
                    }
                }
            }
            let commit_started = crate::error_log::debug_output_enabled().then(Instant::now);
            let result = unsafe { self.device.Commit() };
            let commit_us = commit_started.map(|start| start.elapsed().as_micros() as u64);
            if let Some(started) = started {
                let elapsed_us = started.elapsed().as_micros() as u64;
                crate::debug_out!(
                    operation = "border_composition_update",
                    elapsed_us,
                    commit_us,
                    width,
                    height,
                    lost_focus,
                    resized,
                    recolored
                );
            }
            logged("Commit(border pieces)", result)?;
            self.previous = Some(current);
            Ok(())
        }
    }

    pub unsafe fn initialize(
        hwnd: isize,
        normal: u32,
        lost: u32,
    ) -> crate::platform_error::PlatformResult<()> {
        let state = unsafe { State::new(hwnd, normal, lost)? };
        STATE.with(|slot| *slot.borrow_mut() = Some(state));
        Ok(())
    }

    pub unsafe fn draw(width: u32, height: u32, lost_focus: bool) {
        STATE.with(|slot| {
            if let Some(state) = slot.borrow_mut().as_mut() {
                if let Err(error) = unsafe { state.draw(width, height, lost_focus) } {
                    error.report();
                }
            }
        });
    }

    /// Takes the pictures that `drawing` has drawn, for the next `draw` to show, or lets go
    /// of those it has.
    pub fn take_pictures() {
        use crate::drawing::Change;
        STATE.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(state) = slot.as_mut() else {
                return;
            };
            match state.drawn.take() {
                Some(Change::Show(drawn)) => {
                    for (piece, pictures) in state.pieces.iter_mut().zip(drawn.chunks_exact(2)) {
                        piece.pictures = Some([pictures[0].clone(), pictures[1].clone()]);
                    }
                    state.previous = None;
                }
                Some(Change::LetGo) => {
                    if let Err(error) = state.let_go() {
                        error.report();
                    }
                    crate::drawing::let_go();
                }
                None => {}
            }
        });
    }

    #[cfg(test)]
    pub fn has_pictures() -> bool {
        STATE.with(|slot| {
            let slot = slot.borrow();
            slot.as_ref()
                .is_some_and(|state| state.pieces.iter().all(|piece| piece.pictures.is_some()))
        })
    }

    /// Block until the composition engine has taken the last committed layout.
    pub unsafe fn wait_for_commit() {
        STATE.with(|slot| {
            if let Some(state) = slot.borrow().as_ref() {
                if let Err(error) = logged("WaitForCommitCompletion(border)", unsafe {
                    state.device.WaitForCommitCompletion()
                }) {
                    error.report();
                }
            }
        });
    }

    pub fn clean() {
        STATE.with(|slot| *slot.borrow_mut() = None);
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Column `x` of a picture as wide as `slice`.
        fn column(picture: &[u8], slice: (u32, u32, u32, u32), x: u32) -> Vec<&[u8]> {
            let row = slice.2 as usize * 4;
            let at = x as usize * 4;
            picture
                .chunks_exact(row)
                .map(|row| &row[at..at + 4])
                .collect()
        }

        #[test]
        fn strips_are_the_same_as_the_corners_they_are_stretched_between() {
            let picture = |piece: usize| picture(SLICES[piece], 0x2fbdfa);
            for (strip, left, right) in [(4, 0, 1), (5, 2, 3)] {
                let line = picture(strip);
                let line = column(&line, SLICES[strip], 0);
                assert_eq!(line, column(&picture(left), SLICES[left], 15));
                assert_eq!(line, column(&picture(right), SLICES[right], 0));
            }
            for (strip, top, bottom) in [(6, 0, 2), (7, 1, 3)] {
                let line = picture(strip);
                assert_eq!(line[..], picture(top)[15 * 64..]);
                assert_eq!(line[..], picture(bottom)[..64]);
            }
            // The line itself is all color, in BGRA, and half of it on either side.
            let line = picture(4);
            let alpha: Vec<u8> = line.chunks_exact(4).map(|pixel| pixel[3]).collect();
            assert_eq!(alpha[3..11], [0, 128, 255, 255, 255, 255, 128, 0]);
            assert_eq!(line[5 * 4..6 * 4], [0x2f, 0xbd, 0xfa, 0xff]);
        }

        #[test]
        fn pieces_tile_the_perimeter_without_scaling_normal_corners() {
            for (w, h) in [(1919, 706), (1919, 2110), (32, 32), (18, 21)] {
                let p = placements(w, h);
                let bounds: Vec<_> = p
                    .iter()
                    .zip(SLICES)
                    .map(|(&(x, y, sx, sy), (_, _, sw, sh))| {
                        assert!(sx >= 0.0 && sy >= 0.0);
                        (x, y, x + sx * sw as f32, y + sy * sh as f32)
                    })
                    .collect();
                assert_eq!(bounds[0].2, bounds[4].0);
                assert_eq!(bounds[4].2, bounds[1].0);
                assert_eq!(bounds[0].3, bounds[6].1);
                assert_eq!(bounds[6].3, bounds[2].1);
                assert_eq!(bounds[3].2, w as f32);
                assert_eq!(bounds[3].3, h as f32);
                if w >= 32 && h >= 32 {
                    assert_eq!((p[0].2, p[0].3), (1.0, 1.0));
                }
            }
        }
    }
}
/// Posted to the border's window once its pictures are drawn: at the start, and again
/// after the graphics device was lost.
const PICTURES_DRAWN: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP;

unsafe extern "system" fn border_message_loop(
    hwnd: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let span = matches!(message, WM_SIZE | WM_WINDOWPOSCHANGING | WM_PAINT).then(|| {
        tracing::info_span!(
            "window_message",
            component = "border",
            message_name = crate::platform::window_message_name(message),
            message,
            hwnd = hwnd as usize,
            wparam,
            lparam,
        )
    });
    let _entered = span.as_ref().map(tracing::Span::enter);
    match message {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_SIZE => {
            let width = lparam as u32 & 0xffff;
            let height = (lparam as u32 >> 16) & 0xffff;
            let lost = crate::platform::border_is_lost_focus();
            unsafe { dcomp::draw(width, height, lost) };
            0
        }
        WM_PAINT => {
            let mut paint: PAINTSTRUCT = unsafe { std::mem::zeroed() };
            let dc = unsafe { BeginPaint(hwnd, &mut paint) };
            if dc.is_null() {
                crate::platform_error::PlatformError::null_output("BeginPaint(border)").report();
                return 0;
            }
            let mut rect = windows_sys::Win32::Foundation::RECT::default();
            if unsafe { GetClientRect(hwnd, &mut rect) } == 0 {
                crate::platform_error::PlatformError::last_win32("GetClientRect(border paint)")
                    .report();
                unsafe { EndPaint(hwnd, &paint) };
                return 0;
            }
            let lost = crate::platform::border_is_lost_focus();
            unsafe {
                dcomp::draw(
                    (rect.right - rect.left) as u32,
                    (rect.bottom - rect.top) as u32,
                    lost,
                )
            };
            // EndPaint is documented to always return nonzero.
            unsafe { EndPaint(hwnd, &paint) };
            0
        }
        PICTURES_DRAWN => {
            dcomp::take_pictures();
            if unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) } == 0 {
                crate::error_log::last_win32("InvalidateRect(border pictures) failed");
            }
            0
        }
        WM_ERASEBKGND => 1,
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

pub fn create_border_window(
    normal: u32,
    lost: u32,
) -> crate::platform_error::PlatformResult<BorderWindow> {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let class_name: Vec<u16> = "nwm_dcomp_border_class\0".encode_utf16().collect();
    let title: Vec<u16> = "nwm_dcomp_border\0".encode_utf16().collect();
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    if instance.is_null() {
        return Err(crate::platform_error::PlatformError::last_win32(
            "GetModuleHandleW(border)",
        ));
    }
    let mut class: WNDCLASSEXW = unsafe { zeroed() };
    class.cbSize = size_of::<WNDCLASSEXW>() as u32;
    class.style = CS_HREDRAW | CS_VREDRAW;
    class.lpfnWndProc = Some(border_message_loop);
    class.hInstance = instance;
    class.hCursor = unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) };
    if class.hCursor.is_null() {
        crate::error_log::last_win32("LoadCursorW(border) failed");
    }
    class.lpszClassName = class_name.as_ptr();
    if unsafe { RegisterClassExW(&class) } == 0 {
        let error = crate::platform_error::PlatformError::last_win32("RegisterClassExW(border)");
        if !error.is_win32(ERROR_CLASS_ALREADY_EXISTS) {
            return Err(error);
        }
    }
    let hwnd = unsafe {
        CreateWindowExW(
            // DirectComposition supplies the transparent content. A layered
            // host with constant alpha adds an opaque redirected background.
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
            100,
            100,
            100,
            100,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null_mut(),
        )
    };
    if hwnd.is_null() {
        return Err(crate::platform_error::PlatformError::last_win32(
            "CreateWindowExW(border)",
        ));
    }
    unsafe {
        windows_sys::Win32::Foundation::SetLastError(0);
        SetWindowLongW(hwnd, GWL_STYLE, 0);
        let error = GetLastError();
        if error != 0 {
            let error =
                crate::platform_error::PlatformError::win32("SetWindowLongW(border style)", error);
            if DestroyWindow(hwnd) == 0 {
                crate::platform_error::PlatformError::last_win32(
                    "DestroyWindow(border style cleanup)",
                )
                .report();
            }
            return Err(error);
        }
    }
    if let Err(error) = unsafe { dcomp::initialize(hwnd as isize, normal, lost) } {
        if unsafe { DestroyWindow(hwnd) } == 0 {
            crate::error_log::last_win32("DestroyWindow(border initialization cleanup) failed");
        }
        return Err(error);
    }
    Ok(BorderWindow {
        hwnd: hwnd as isize,
    })
}

/// What `update_border` would have to do to put the border on `target`, if
/// anything. Changes nothing.
pub fn border_drift(
    window: &BorderWindow,
    target: Option<(isize, crate::Rect)>,
) -> Option<&'static str> {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let visible = IsWindowVisible(window.hwnd as _) != 0;
        let Some((target_hwnd, target)) = target else {
            return visible.then_some("hidden");
        };
        let target = border_rect(target);
        let mut current = windows_sys::Win32::Foundation::RECT::default();
        if GetWindowRect(window.hwnd as _, &mut current) == 0 {
            return None;
        }
        let topmost =
            |hwnd: isize| GetWindowLongW(hwnd as _, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
        if !visible {
            Some("shown")
        } else if current.right - current.left != target.right - target.left
            || current.bottom - current.top != target.bottom - target.top
        {
            Some("resized")
        } else if current.left != target.left || current.top != target.top {
            Some("moved")
        } else if topmost(window.hwnd) != topmost(target_hwnd)
            || GetWindow(target_hwnd as _, GW_HWNDNEXT) != window.hwnd as _
        {
            Some("restacked")
        } else {
            None
        }
    }
}

pub fn update_border(window: &BorderWindow, target: Option<(isize, crate::Rect)>) {
    use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let Some((target_hwnd, target)) = target else {
            if SetWindowPos(
                window.hwnd as _,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_HIDEWINDOW | SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
            ) == 0
            {
                crate::error_log::last_win32("SetWindowPos(hide border) failed");
            }
            return;
        };
        let target = border_rect(target);
        let width = target.right - target.left;
        let height = target.bottom - target.top;
        let mut current = windows_sys::Win32::Foundation::RECT::default();
        if GetWindowRect(window.hwnd as _, &mut current) == 0 {
            crate::platform_error::PlatformError::last_win32("GetWindowRect(border)").report();
            // Position and redraw decisions depend on the current bounds, so
            // using the default rectangle after failure would move incorrectly.
            return;
        }
        let visible = IsWindowVisible(window.hwnd as _) != 0;
        let resized =
            current.right - current.left != width || current.bottom - current.top != height;
        let flags = if !resized && visible {
            SWP_NOREDRAW
        } else {
            SWP_SHOWWINDOW
        };
        // The window's bounds and the layout of the pieces inside it reach the
        // compositor separately. A resized window shown with the pieces still
        // laid out for the old size draws an edge across its middle, so keep
        // it hidden until the new layout has been taken.
        if resized
            && visible
            && SetWindowPos(
                window.hwnd as _,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_HIDEWINDOW | SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
            ) == 0
        {
            crate::error_log::last_win32("SetWindowPos(hide border to resize) failed");
        }
        // Keep the transparent composition host behind the application: its
        // transparent pixels do not provide cross-process hit-test transparency.
        let target_topmost =
            GetWindowLongW(target_hwnd as _, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
        let border_topmost =
            GetWindowLongW(window.hwnd as _, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
        if border_topmost != target_topmost {
            if SetWindowPos(
                window.hwnd as _,
                if target_topmost {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                },
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            ) == 0
            {
                crate::error_log::last_win32("SetWindowPos(border topmost band) failed");
                return;
            }
        }
        let z_order_changed = GetWindow(target_hwnd as _, GW_HWNDNEXT) != window.hwnd as _;
        if target.left != current.left
            || target.top != current.top
            || flags == SWP_SHOWWINDOW
            || z_order_changed
        {
            // A resize is placed while hidden: its WM_SIZE commits the new
            // layout, and the window is shown once that has been taken.
            let place = if resized { 0 } else { flags };
            if SetWindowPos(
                window.hwnd as _,
                target_hwnd as _,
                target.left,
                target.top,
                width,
                height,
                place | SWP_NOACTIVATE | if z_order_changed { 0 } else { SWP_NOZORDER },
            ) == 0
            {
                crate::error_log::last_win32("SetWindowPos(place border) failed");
            }
            if resized {
                dcomp::wait_for_commit();
            }
            if place != flags
                && SetWindowPos(
                    window.hwnd as _,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_SHOWWINDOW | SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER,
                ) == 0
            {
                crate::error_log::last_win32("SetWindowPos(show border) failed");
            }
        }
        // Always request a paint so focus-state changes are observed. The
        // DirectComposition renderer skips the composition update when its size and
        // lost-focus state are unchanged.
        if InvalidateRect(window.hwnd as _, std::ptr::null(), 0) == 0 {
            crate::error_log::last_win32("InvalidateRect(border) failed");
        }
    }
}

pub fn clean() {
    dcomp::clean();
}

/// Whether the border of this thread has its pictures.
#[cfg(test)]
pub(crate) fn has_pictures() -> bool {
    dcomp::has_pictures()
}

#[cfg(test)]
mod tests {
    #[test]
    fn uses_the_c_border_padding() {
        assert_eq!(
            super::border_rect(crate::Rect::from_xywh(100, 200, 300, 400)),
            crate::Rect {
                left: 91,
                top: 191,
                right: 409,
                bottom: 609
            }
        );
    }
}
