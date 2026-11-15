use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Sense, pos2, vec2};
use photocraft_codecs::{ChannelLayout, Image};

use super::*;

const W: usize = 40;
const H: usize = 20;

/// A document on a canvas at one screen point per image pixel, driven one frame at a time.
struct Bench {
    ctx: egui::Context,
    tools: Tools,
    doc: Document,
    time: f64,
}

impl Bench {
    fn new() -> Self {
        let image = Image::from_u8(W as u32, H as u32, ChannelLayout::Rgb, vec![90; W * H * 3]).unwrap();
        let mut bench = Self { ctx: egui::Context::default(), tools: Tools::default(), doc: Document::open(image, 1 << 30).unwrap(), time: 0.0 };
        // egui hit-tests against the previous frame's widgets, so the canvas must be laid out once.
        bench.frame(Vec::new(), Modifiers::NONE);
        bench
    }

    fn rect() -> Rect {
        Rect::from_min_size(Pos2::ZERO, vec2(W as f32, H as f32))
    }

    fn frame(&mut self, events: Vec<Event>, modifiers: Modifiers) {
        self.time += 0.02;
        let events = [vec![Event::ModifiersChanged(modifiers)], events].concat();
        let input = RawInput { screen_rect: Some(Self::rect()), events, time: Some(self.time), ..Default::default() };
        let camera = Camera::new(Self::rect(), 1.0, [W as f32 / 2.0, H as f32 / 2.0], false, 0.0);
        let Self { tools, doc, .. } = self;
        run(&self.ctx, input, |ui| {
            let response = ui.allocate_rect(Self::rect(), Sense::click_and_drag());
            tools.pointer(&response, camera, doc);
        });
    }

    fn press(&mut self, at: Pos2, modifiers: Modifiers) {
        let button = Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers };
        self.frame(vec![Event::PointerMoved(at), button], modifiers);
    }

    fn move_to(&mut self, at: Pos2, modifiers: Modifiers) {
        self.frame(vec![Event::PointerMoved(at)], modifiers);
    }

    fn release(&mut self, at: Pos2, modifiers: Modifiers) {
        let button = Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers };
        self.frame(vec![button], modifiers);
        // The frame after the release ends the stroke or shape.
        self.frame(Vec::new(), modifiers);
    }

    fn drag(&mut self, points: &[Pos2], modifiers: Modifiers) {
        self.press(points[0], modifiers);
        for &p in &points[1..] {
            self.move_to(p, modifiers);
        }
        self.release(points[points.len() - 1], modifiers);
    }

    fn click(&mut self, at: Pos2) {
        // Far enough apart in time not to count as a double-click.
        self.time += 1.0;
        self.press(at, Modifiers::NONE);
        self.release(at, Modifiers::NONE);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers, offered: &[ToolKind]) {
        self.time += 0.02;
        let event = Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let events = vec![Event::ModifiersChanged(modifiers), event];
        let input = RawInput { screen_rect: Some(Self::rect()), events, time: Some(self.time), ..Default::default() };
        let Self { tools, doc, .. } = self;
        run(&self.ctx, input, |ui| {
            // The canvas stays laid out, as in the app, so the next press lands on it.
            ui.allocate_rect(Self::rect(), Sense::click_and_drag());
            tools.keys(ui.ctx(), offered, doc);
        });
    }

    fn mask(&self, x: usize, y: usize) -> u8 {
        self.doc.working_mask().get(x, y)
    }

    fn selected(&self) -> usize {
        self.doc.working_mask().data.iter().filter(|&&v| v == 255).count()
    }
}

/// One frame; its output (shapes, textures, the tint's paint callback) is not under test.
fn run(ctx: &egui::Context, input: RawInput, ui: impl FnMut(&mut egui::Ui)) {
    ctx.run_ui(input, ui).textures_delta.clear();
}

const ALL: [ToolKind; 5] = [ToolKind::Brush, ToolKind::Lasso, ToolKind::Polygon, ToolKind::Rectangle, ToolKind::SmartSelect];

#[test]
fn a_brush_stroke_lands_as_one_undo_step_on_release_and_alt_takes_away() {
    let mut b = Bench::new();
    b.tools.brush.size = 6.0;
    b.tools.brush.feather = 0.0;
    b.press(pos2(5.0, 10.0), Modifiers::NONE);
    b.move_to(pos2(30.0, 10.0), Modifiers::NONE);
    assert!(!b.doc.can_undo(), "the mask is untouched while the button is down");
    b.release(pos2(30.0, 10.0), Modifiers::NONE);
    assert_eq!((b.mask(5, 10), b.mask(18, 10), b.mask(30, 10)), (255, 255, 255), "the whole line is painted");
    assert_eq!((b.mask(18, 3), b.mask(36, 10)), (0, 0), "beyond the brush radius");
    assert!(b.doc.undo());
    assert_eq!(b.selected(), 0);
    assert!(!b.doc.can_undo(), "the stroke was a single step");
    assert!(b.doc.redo());

    b.drag(&[pos2(15.0, 10.0), pos2(20.0, 10.0)], Modifiers::ALT);
    assert_eq!((b.mask(17, 10), b.mask(8, 10), b.mask(26, 10)), (0, 255, 255), "Alt erases only under the stroke");
    assert!(b.doc.undo());
    assert_eq!(b.mask(17, 10), 255);
}

#[test]
fn feather_softens_the_dab_edge_and_a_click_paints_one_dab() {
    let mut b = Bench::new();
    b.tools.brush.size = 16.0;
    b.tools.brush.feather = 6.0;
    b.click(pos2(20.0, 10.0));
    assert_eq!(b.mask(20, 10), 255, "the centre is fully covered");
    let edge = b.mask(26, 10);
    assert!(edge > 0 && edge < 255, "a pixel in the feather is partly covered: {edge}");
    assert_eq!(b.mask(29, 10), 0);
}

#[test]
fn shapes_fill_the_pixels_whose_centres_they_enclose() {
    let mut b = Bench::new();
    b.tools.active = ToolKind::Rectangle;
    b.drag(&[pos2(2.0, 2.0), pos2(10.0, 6.0)], Modifiers::NONE);
    assert_eq!(b.selected(), 8 * 4);
    assert_eq!((b.mask(2, 2), b.mask(9, 5), b.mask(10, 5), b.mask(9, 6)), (255, 255, 0, 0));

    // Shift draws a square on the longer side of the drag.
    b.drag(&[pos2(20.0, 2.0), pos2(24.0, 10.0)], Modifiers::SHIFT);
    assert_eq!(b.selected(), 8 * 4 + 8 * 8);
    assert_eq!((b.mask(27, 9), b.mask(28, 9)), (255, 0));
    assert!(b.doc.undo() && b.doc.undo() && !b.doc.can_undo(), "one step per shape");

    b.tools.active = ToolKind::Lasso;
    b.drag(&[pos2(2.0, 2.0), pos2(12.0, 2.0), pos2(12.0, 12.0), pos2(2.0, 12.0)], Modifiers::NONE);
    assert_eq!(b.selected(), 10 * 10, "the lasso closes back to its start");
    b.doc.clear_mask();

    b.tools.active = ToolKind::Polygon;
    for p in [pos2(2.0, 2.0), pos2(14.0, 2.0), pos2(14.0, 14.0)] {
        b.click(p);
    }
    assert_eq!(b.selected(), 0, "an open polygon selects nothing yet");
    b.click(pos2(3.0, 2.5));
    assert_eq!((b.mask(12, 4), b.mask(4, 12)), (255, 0), "a click on the first point closes the triangle");
    assert!(!b.tools.polygon.is_open());
}

#[test]
fn keys_pick_offered_tools_size_the_brush_and_clear_or_invert_the_mask() {
    let mut b = Bench::new();
    b.key(Key::CloseBracket, Modifiers::NONE, &ALL);
    assert!((b.tools.brush.size - 71.5).abs() < 1e-3, "{}", b.tools.brush.size);
    b.key(Key::OpenBracket, Modifiers::NONE, &ALL);
    b.key(Key::OpenBracket, Modifiers::NONE, &ALL);
    assert!((b.tools.brush.size - 65.0 / 1.1).abs() < 1e-3, "{}", b.tools.brush.size);

    for (key, modifiers, kind) in [
        (Key::L, Modifiers::NONE, ToolKind::Lasso),
        (Key::L, Modifiers::SHIFT, ToolKind::Polygon),
        (Key::L, Modifiers::SHIFT, ToolKind::Lasso),
        (Key::M, Modifiers::NONE, ToolKind::Rectangle),
        (Key::W, Modifiers::NONE, ToolKind::SmartSelect),
        (Key::B, Modifiers::NONE, ToolKind::Brush),
    ] {
        b.key(key, modifiers, &ALL);
        assert_eq!(b.tools.active, kind, "{modifiers:?} {key:?}");
    }
    b.key(Key::M, Modifiers::NONE, &[]);
    assert_eq!(b.tools.active, ToolKind::Brush, "a job without selection tools keeps the tool");

    b.key(Key::I, Modifiers::COMMAND | Modifiers::SHIFT, &ALL);
    assert_eq!(b.selected(), W * H, "invert selects the whole empty image");
    b.key(Key::Escape, Modifiers::NONE, &ALL);
    assert_eq!(b.selected(), 0);
    assert!(b.doc.undo() && b.doc.undo() && !b.doc.can_undo(), "invert and clear are a step each");

    // While a polygon is open, Esc drops it and leaves the mask.
    b.key(Key::I, Modifiers::COMMAND | Modifiers::SHIFT, &ALL);
    b.tools.active = ToolKind::Polygon;
    b.click(pos2(5.0, 5.0));
    b.key(Key::Escape, Modifiers::NONE, &ALL);
    assert!(!b.tools.polygon.is_open());
    assert_eq!(b.selected(), W * H);
}
