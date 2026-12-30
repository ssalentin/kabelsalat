//! Reuse egui's own triangles for stationary controls. A slot follows draw
//! order, so deleted units and long automation sweeps never grow a value cache.
//! Labels, LEDs, meters, cables and interaction are still updated every frame.
use super::{PortKind, Xform};
use egui::epaint::{Primitive, TessellationOptions};
use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Detail {
    Panel { rect: Rect, radius: f32, fill: Color32, stroke: Stroke },
    Dial { center: Vec2, value: f32, accent: Color32 },
    Socket { rect: Rect, stroke: Stroke },
    Terminal { center: Vec2, kind: PortKind, rim: Stroke, tint: Color32 },
    Plug { body: Rect, radius: f32, fill: Color32, stroke: Stroke, band: Rect, color: Color32 },
}

#[derive(PartialEq)]
struct Surface {
    center: Pos2,
    origin: Vec2,
    scale: Vec2,
    clip: Rect,
    pixels: f32,
    // Small filled discs use UV coordinates in the font atlas.
    atlas: [usize; 2],
    options: TessellationOptions,
}

struct Slot {
    detail: Detail,
    mesh: Option<Arc<Mesh>>,
}

#[derive(Default)]
pub(super) struct RackMeshes {
    surface: Option<Surface>,
    slots: Vec<Slot>,
    next: usize,
}

impl RackMeshes {
    /// Keep a filled plate and its inside hairline in the same order as
    /// separate egui draws. A combined rect has different edge blending.
    pub fn panel(&mut self, painter: &Painter, rect: Rect, radius: f32, fill: Color32, stroke: Stroke) {
        self.paint(painter, Detail::Panel { rect, radius, fill, stroke }, || {
            if fill != Color32::TRANSPARENT {
                painter.rect_filled(rect, radius, fill);
            }
            if stroke != Stroke::NONE {
                painter.rect_stroke(rect, radius, stroke, egui::StrokeKind::Inside);
            }
        });
    }

    pub fn begin(&mut self, painter: &Painter, xf: Xform, stable: bool) {
        let surface = (stable && xf.zoom == 1.0 && painter.opacity() == 1.0).then(|| Surface {
            center: xf.center,
            origin: xf.lc,
            scale: Vec2::new(xf.sx, xf.sy),
            clip: painter.clip_rect(),
            pixels: painter.pixels_per_point(),
            atlas: painter.ctx().fonts(|f| f.font_image_size()),
            options: painter.ctx().tessellation_options(|o| *o),
        });
        if self.surface != surface {
            self.slots.clear();
            self.surface = surface;
        }
        self.next = 0;
    }

    pub fn paint(&mut self, painter: &Painter, detail: Detail, draw: impl FnOnce()) {
        let Some(surface) = &self.surface else { return draw() };
        if self.next >= 256 || painter.clip_rect() != surface.clip {
            return draw();
        }
        let i = self.next;
        self.next += 1;
        if i == self.slots.len() {
            self.slots.push(Slot { detail, mesh: None });
            return draw();
        }
        let slot = &mut self.slots[i];
        if slot.detail != detail {
            *slot = Slot { detail, mesh: None };
            return draw();
        }
        if let Some(mesh) = &slot.mesh {
            painter.add(Shape::Mesh(mesh.clone()));
            return;
        }
        // Only pay for a cache entry after two identical frames. Never
        // draw or tessellate while a context or font lock is held.
        let layer = painter.layer_id();
        let ctx = painter.ctx();
        let first = ctx.graphics(|g| g.get(layer).map_or(0, |l| l.next_idx().0));
        draw();
        let shapes =
            ctx.graphics(|g| g.get(layer).map(|l| l.all_entries().skip(first).cloned().collect()).unwrap_or_default());
        let mut pieces = ctx.tessellate(shapes, surface.pixels);
        if pieces.len() == 1 {
            if let Primitive::Mesh(mesh) = pieces.pop().unwrap().primitive {
                slot.mesh = Some(Arc::new(mesh));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{theme, DemoApp, Side, StageView};
    use super::*;
    use egui::{Pos2, RawInput, StrokeKind};

    #[test]
    fn both_rack_faces_keep_every_triangle_on_cache_hits() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut app = DemoApp::new_with_sink(None);
        app.stage_view = StageView::Rack;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600., 1000.));
        let input = || RawInput { screen_rect: Some(screen), ..Default::default() };
        for side in [Side::Front, Side::Back] {
            app.side = side;
            app.flip_to = side;
            for _ in 0..4 {
                let mut out = ctx.run_ui(input(), |ui| app.frame_ui(ui));
                out.textures_delta.clear();
            }
            // Hold the model still, including cable samples, between the
            // original draw, cache population, and the cached draw.
            let draw = |app: &mut DemoApp| {
                let mut out = ctx.run_ui(input(), |ui| {
                    let p = ui.painter();
                    app.rack_meshes.get_mut().begin(p, app.xf, true);
                    match side {
                        Side::Front => app.draw_front(p),
                        Side::Back => app.draw_back(p),
                    }
                });
                out.textures_delta.clear();
                ctx.tessellate(out.shapes, out.pixels_per_point)
                    .into_iter()
                    .map(|p| {
                        let Primitive::Mesh(m) = p.primitive else { panic!("unexpected callback") };
                        (p.clip_rect, m)
                    })
                    .collect::<Vec<_>>()
            };
            app.rack_meshes.get_mut().slots.clear();
            let reference = draw(&mut app);
            draw(&mut app);
            let cached = draw(&mut app);
            let slots = &app.rack_meshes.get_mut().slots;
            assert!(slots.iter().any(|s| matches!(s.detail, Detail::Panel { .. }) && s.mesh.is_some()));
            assert!(reference == cached, "cached face changed mesh vertices, indices or clips");
        }
    }

    #[test]
    fn stable_geometry_matches_every_vertex_and_reacts_to_edits_and_scale() {
        let ctx = egui::Context::default();
        let mut cache = RackMeshes::default();
        let mut draws = 0;
        let mut frame = |value, scale, zoom, enabled| {
            let mut out = ctx.run_ui(RawInput::default(), |ui| {
                let p = ui.painter();
                let xf = Xform {
                    center: Pos2::new(72., 64.),
                    lc: Vec2::ZERO,
                    sx: scale,
                    sy: scale,
                    zoom,
                    pivot: Pos2::ZERO,
                };
                let center = Vec2::splat(1.);
                let accent = Color32::LIGHT_BLUE;
                cache.begin(p, xf, enabled);
                cache.paint(p, Detail::Dial { center, value, accent }, || {
                    draws += 1;
                    super::super::paint_knob_dial(
                        p,
                        |l| xf.p(l),
                        center,
                        Vec2::splat(16. * scale),
                        value,
                        false,
                        false,
                        super::super::BORDER,
                        accent,
                        4.5,
                        2.2,
                    );
                });
                let rect = Rect::from_center_size(Pos2::new(38., 42.), Vec2::splat(24.));
                let stroke = Stroke::new(1.2, Color32::GRAY);
                cache.paint(p, Detail::Socket { rect, stroke }, || {
                    p.rect(rect, 2., Color32::BLACK, stroke, StrokeKind::Inside);
                });
            });
            out.textures_delta.clear();
            let meshes = ctx
                .tessellate(out.shapes, out.pixels_per_point)
                .into_iter()
                .map(|p| {
                    let Primitive::Mesh(m) = p.primitive else { panic!("unexpected callback") };
                    (p.clip_rect, m)
                })
                .collect::<Vec<_>>();
            (draws, meshes)
        };
        let (initial, reference) = frame(0.35, 1., 1., true);
        let (built, _) = frame(0.35, 1., 1., true);
        let (hit, cached) = frame(0.35, 1., 1., true);
        assert!(built > initial && built == hit);
        assert_eq!(cached, reference);
        let (changed, edited) = frame(0.8, 1., 1., true);
        assert!(changed > hit);
        assert_ne!(edited, reference);
        let (scaled, _) = frame(0.8, 1.4, 1., true);
        let (zoomed, _) = frame(0.8, 1.4, 1.5, true);
        let (animating, _) = frame(0.8, 1.4, 1., false);
        assert!(animating > zoomed && zoomed > scaled && scaled > changed);
    }
}
