//! The text of the pickers' previews, drawn as nterm draws a terminal's: by npicker's line
//! renderer, in the font that comes with Ghostty, on the device that `drawing` has. A
//! picture in a preview is egui's to draw, as the rest of a picker is.
//!
//! All of it is the pickers' thread's. The font is opened on a thread of its own when a
//! picker first shows a preview, and each preview has a thread that draws it: until the first
//! text is there, a picker shows its preview empty. The font stays open from then on, one for
//! all pickers: opening it for each has their text come 30 ms later.
use crate::drawing;
use nfm_egui::{Appearance, GridPage, PagePainter, egui, shared::SharedPicker};
use nfm_line_renderer::{Char, Face, Fit, Fonts, Glyph, Mark, Placed, Shaped, Sheet, Theme};
use nfm_lines::{CELL, Colors};
use nfm_page_renderer::{Context, Drawer, Host, Painter, Threads};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

/// How long a picker's first frame waits for the size of the font's cells, which its own
/// height goes by. Opening the font takes some 5 ms.
const WAIT: Duration = Duration::from_millis(20);

/// What all previews are drawn with.
pub(crate) struct Previews(Rc<Look>);
impl Previews {
    /// For pickers that `ctx` draws, and look as `appearance` says.
    pub(crate) fn new(ctx: &egui::Context, appearance: &Appearance) -> Self {
        let [foreground, background] = [appearance.palette.text, appearance.palette.background]
            .map(|color| [color.r(), color.g(), color.b()]);
        Self(Rc::new(Look {
            ctx: ctx.clone(),
            // egui's points are 96 to an inch, and a font's are 72.
            points: appearance.typography.normal.size * 72.0 / 96.0,
            theme: Arc::new(Theme {
                // Every page says its own colors.
                colors: Colors {
                    foreground,
                    background,
                    palette: [[0; 3]; 256],
                },
                cursor: None,
                cursor_text: None,
                selection_foreground: None,
                selection_background: None,
            }),
            threads: Threads::default(),
            cells: RefCell::default(),
            font: RefCell::default(),
            previews: RefCell::default(),
        }))
    }

    /// Has the preview of `picker` drawn so.
    pub(crate) fn draw(&self, picker: &mut SharedPicker) {
        let preview = Rc::new(Preview {
            look: self.0.clone(),
            painter: RefCell::default(),
        });
        let mut previews = self.0.previews.borrow_mut();
        previews.retain(|preview| preview.strong_count() > 0);
        previews.push(Rc::downgrade(&preview));
        picker.set_page_painter(Some(preview));
    }

    /// `appearance`, with previews laid out in the font's cells once those are known: for a
    /// picker given to `draw`, at the start of each frame, with whether it shows its preview.
    pub(crate) fn lay_out(&self, appearance: &Appearance, previewed: bool) -> Appearance {
        let mut appearance = appearance.clone();
        let scale = self.0.ctx.pixels_per_point();
        if previewed {
            self.0.have_font(scale);
        }
        if let Some([width, height]) = self.0.cell(scale) {
            appearance.typography.cell_width = width as f32 / scale;
            appearance.typography.page_row_height = Some(height as f32 / scale);
        }
        appearance
    }

    /// Lets go of all that is on the graphics device if that was lost. To be asked whenever
    /// the window wakes.
    pub(crate) fn let_go_of_lost(&self) {
        if drawing::pages_recalled() {
            self.let_go();
        }
    }

    fn let_go(&self) {
        for preview in self.0.previews.borrow().iter().filter_map(Weak::upgrade) {
            preview.painter.take();
        }
        self.0.font.take();
        // They draw with what is on the device.
        self.0.threads.finish();
        drawing::let_go_of_pages();
        self.0.ctx.request_repaint();
    }
}
impl Drop for Previews {
    fn drop(&mut self) {
        self.let_go();
    }
}

struct Look {
    ctx: egui::Context,
    /// How large the font is.
    points: f32,
    theme: Arc<Theme>,
    threads: Threads,
    /// The width and height of the font's cells in pixels, by the scale: known for good.
    cells: RefCell<Vec<(f32, [u32; 2])>>,
    font: RefCell<Font>,
    previews: RefCell<Vec<Weak<Preview>>>,
}

#[derive(Default)]
enum Font {
    #[default]
    Closed,
    /// For a scale.
    Opening(f32, Receiver<Result<Open, String>>),
    Open(f32, Open),
    /// Reported, and not tried again on the same device.
    Failed,
}
struct Open {
    context: Context,
    sheet: Arc<Sheet>,
    cell: [u32; 2],
}

impl Look {
    /// Opens the font for `scale`, once there is a device.
    fn open(&self, scale: f32) -> Font {
        let Some(context) = drawing::pages(&self.ctx) else {
            return Font::Closed;
        };
        let (sender, opened) = channel();
        let (points, ctx) = (self.points, self.ctx.clone());
        let started = self.threads.start("font", move || {
            let font = Ghostty::open(points, scale).map(|font| Open {
                cell: font.cell(),
                sheet: Arc::new(Sheet::new(Box::new(font), &context)),
                context,
            });
            let _ = sender.send(font);
            ctx.request_repaint();
        });
        match started {
            Ok(()) => Font::Opening(scale, opened),
            Err(error) => failed(&error),
        }
    }

    /// Has the font opened for `scale`, and takes it once it is.
    fn have_font(&self, scale: f32) {
        let font = &mut *self.font.borrow_mut();
        match font {
            Font::Failed => {}
            Font::Opening(of, _) | Font::Open(of, _) if *of == scale => {}
            _ => *font = self.open(scale),
        }
        let Font::Opening(_, opened) = font else {
            return;
        };
        let limit = match self.cell(scale) {
            Some(_) => Duration::ZERO,
            None => WAIT,
        };
        *font = match opened.recv_timeout(limit) {
            Ok(Ok(open)) => {
                if self.cell(scale).is_none() {
                    self.cells.borrow_mut().push((scale, open.cell));
                }
                Font::Open(scale, open)
            }
            Ok(Err(error)) => failed(&error),
            Err(RecvTimeoutError::Timeout) => return,
            Err(RecvTimeoutError::Disconnected) => failed("its thread ended"),
        };
    }
}
fn failed(error: &str) -> Font {
    crate::error_log::report("open the previews' font", error);
    Font::Failed
}

impl Host for Look {
    fn cell(&self, scale: f32) -> Option<[u32; 2]> {
        let cells = self.cells.borrow();
        cells
            .iter()
            .find(|(of, _)| *of == scale)
            .map(|(_, cell)| *cell)
    }

    fn bare_drawer(&self, context: &Context, scale: f32) -> Result<Drawer, String> {
        match &*self.font.borrow() {
            Font::Open(of, open) if *of == scale => {
                let theme = self.theme.clone();
                Ok(Drawer::new(context, open.sheet.clone(), theme, [0, 0]))
            }
            _ => Err("the font is not open".into()),
        }
    }

    fn settings(&self) -> u64 {
        0
    }

    fn threads(&self) -> &Threads {
        &self.threads
    }

    fn report(&self, error: &str) {
        crate::error_log::report("draw a preview, which npicker draws now", error);
    }
}

/// One picker's preview.
struct Preview {
    look: Rc<Look>,
    /// From its first text on.
    painter: RefCell<Option<Painter>>,
}
impl PagePainter for Preview {
    fn paint(
        &self,
        ctx: &egui::Context,
        rect: egui::Rect,
        page: Arc<GridPage>,
    ) -> Option<egui::Shape> {
        let context = match &*self.look.font.borrow() {
            Font::Open(_, open) => open.context.clone(),
            Font::Failed => return None,
            _ => return Some(egui::Shape::rect_filled(rect, 0.0, page.background)),
        };
        let mut painter = self.painter.borrow_mut();
        painter
            .get_or_insert_with(|| Painter::new(self.look.clone(), &context))
            .paint(ctx, rect, page)
    }
}

/// The font that comes with Ghostty, as those that rows are drawn in.
struct Ghostty {
    fonts: ghostty_fonts::Fonts,
    points: f32,
    scale: f32,
}
impl Ghostty {
    fn open(points: f32, scale: f32) -> Result<Self, String> {
        let fonts = ghostty_fonts::Fonts::open(&[], points, scale.into());
        Ok(Self {
            fonts: fonts.map_err(|error| error.to_string())?,
            points,
            scale,
        })
    }
}
impl Fonts for Ghostty {
    fn sized(&self, size: u16) -> Result<Box<dyn Fonts>, String> {
        let scale = self.scale * f32::from(size) / CELL as f32;
        Ok(Box::new(Self::open(self.points, scale)?))
    }

    fn cell(&self) -> [u32; 2] {
        self.fonts.cell()
    }

    fn shape(&self, text: &[Char], Face { bold, italic }: Face) -> Result<Vec<Shaped>, String> {
        let text: Vec<_> = text
            .iter()
            .map(|&Char { codepoint, cell }| ghostty_fonts::Char { codepoint, cell })
            .collect();
        let shaped = self
            .fonts
            .shape(&text, ghostty_fonts::Face { bold, italic })
            .map_err(|error| error.to_string())?;
        Ok(shaped
            .iter()
            .map(|shaped| Shaped {
                glyph: glyph(shaped.glyph),
                cell: shaped.cell,
                offset: shaped.offset,
            })
            .collect())
    }

    fn width(&self, character: char) -> u8 {
        ghostty_fonts::width(character)
    }

    fn find(&self, character: char) -> Option<Glyph> {
        self.fonts.find(character).map(glyph)
    }

    fn place(&self, Glyph { number, font }: Glyph, fit: Fit) -> Result<Placed, String> {
        let Fit {
            codepoint,
            cells,
            room,
        } = fit;
        placed(self.fonts.place(
            ghostty_fonts::Glyph { number, font },
            ghostty_fonts::Fit {
                codepoint,
                cells,
                room,
            },
        ))
    }

    fn mark(&self, mark: Mark, cells: u8) -> Result<Placed, String> {
        use ghostty_fonts::Mark as Theirs;
        let mark = match mark {
            Mark::Underline => Theirs::Underline,
            Mark::DoubleUnderline => Theirs::DoubleUnderline,
            Mark::CurlyUnderline => Theirs::CurlyUnderline,
            Mark::DottedUnderline => Theirs::DottedUnderline,
            Mark::DashedUnderline => Theirs::DashedUnderline,
            Mark::Strikethrough => Theirs::Strikethrough,
            Mark::Overline => Theirs::Overline,
            Mark::BlockCursor => Theirs::BlockCursor,
            Mark::HollowCursor => Theirs::HollowCursor,
            Mark::BarCursor => Theirs::BarCursor,
            Mark::UnderlineCursor => Theirs::UnderlineCursor,
        };
        placed(self.fonts.mark(mark, cells))
    }

    fn texture(&self, colored: bool, read: &mut dyn FnMut(u32, &[u8])) {
        // Copied out first: `read` uploads them, which panics where the device goes, and a
        // panic that goes through Ghostty ends the program.
        let mut texture = (0, Vec::new());
        self.fonts.texture(colored, &mut |side, pixels| {
            texture = (side, pixels.to_vec())
        });
        read(texture.0, &texture.1);
    }
}

fn glyph(ghostty_fonts::Glyph { number, font }: ghostty_fonts::Glyph) -> Glyph {
    Glyph { number, font }
}

fn placed(placed: Result<ghostty_fonts::Placed, ghostty_fonts::Error>) -> Result<Placed, String> {
    let ghostty_fonts::Placed {
        at,
        size,
        offset,
        colored,
    } = placed.map_err(|error| error.to_string())?;
    Ok(Placed {
        at,
        size,
        offset,
        colored,
    })
}
