//! Rendu vectoriel de la manette : portage direct des tracés SVG de
//! daidr/dualsense-tester, en trois couches comme `ModelPanel.vue` :
//! DSBack (surlignages actifs) → DSBody (contours, icônes) → DSCover (sticks,
//! points de contact, logo PS, valeurs).
//!
//! Les tracés sont analysés et triangulés une seule fois (espace viewBox
//! 1117 × 892) ; à chaque image ils sont simplement mis à l'échelle.

use eframe::egui::{self, epaint::PathShape, Align2, Color32, FontId, Mesh, Pos2, Rect, Sense, Shape, Stroke, Vec2};

use super::ds_paths as p;
use super::svg_path::{fill_path, parse_path, SubPath, Triangles};
use crate::hid::protocol::{normalize_stick, InputState, TOUCHPAD_RANGE_X, TOUCHPAD_RANGE_Y};
use crate::theme::PRIMARY;

struct Geom {
    subs: Vec<SubPath>,
    fill: Triangles,
}

impl Geom {
    fn new(d: &str) -> Self {
        let subs = parse_path(d);
        let fill = fill_path(&subs);
        Self { subs, fill }
    }
}

pub struct Schematic {
    r2: Geom,
    l2: Geom,
    dpad: [Geom; 4],
    dpad_icons: [Geom; 4],
    cross_icon: Geom,
    triangle_icon: Geom,
    border: [Geom; 3],
    mute: Geom,
    hats: [Geom; 2],
    touchpad: Geom,
    r1: Geom,
    l1: Geom,
    options: Geom,
    create: Geom,
    create_icon: Vec<Geom>,
    options_icon: Vec<Geom>,
    ps: Geom,
}

/// Transformation viewBox → écran.
#[derive(Clone, Copy)]
struct Xf {
    origin: Pos2,
    scale: f32,
}

impl Xf {
    #[inline]
    fn pt(&self, v: [f32; 2]) -> Pos2 {
        Pos2::new(self.origin.x + v[0] * self.scale, self.origin.y + v[1] * self.scale)
    }
    #[inline]
    fn len(&self, l: f32) -> f32 {
        l * self.scale
    }
}

// Couleurs du mode sombre de DSBody / DSCover (white/80, white/50, white/20, black/50).
fn stroke_normal() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 204)
}
fn stroke_icon() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 128)
}
fn ps_idle() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 51)
}
fn cap_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(0, 0, 0, 128)
}
fn text_color() -> Color32 {
    Color32::WHITE
}

impl Schematic {
    pub fn new() -> Self {
        Self {
            r2: Geom::new(p::R2),
            l2: Geom::new(p::L2),
            dpad: [Geom::new(p::DPAD_UP), Geom::new(p::DPAD_RIGHT), Geom::new(p::DPAD_DOWN), Geom::new(p::DPAD_LEFT)],
            dpad_icons: [
                Geom::new(p::DPAD_UP_ICON),
                Geom::new(p::DPAD_RIGHT_ICON),
                Geom::new(p::DPAD_DOWN_ICON),
                Geom::new(p::DPAD_LEFT_ICON),
            ],
            cross_icon: Geom::new(p::CROSS_ICON),
            triangle_icon: Geom::new(p::TRIANGLE_ICON),
            border: [Geom::new(p::BORDER1), Geom::new(p::BORDER2), Geom::new(p::BORDER3)],
            mute: Geom::new(p::MUTE),
            hats: [Geom::new(p::LEFT_HAT), Geom::new(p::RIGHT_HAT)],
            touchpad: Geom::new(p::TOUCHPAD),
            r1: Geom::new(p::R1),
            l1: Geom::new(p::L1),
            options: Geom::new(p::OPTIONS),
            create: Geom::new(p::CREATE),
            create_icon: p::CREATE_ICON.iter().map(|d| Geom::new(d)).collect(),
            options_icon: p::OPTIONS_ICON.iter().map(|d| Geom::new(d)).collect(),
            ps: Geom::new(p::PS),
        }
    }

    fn fill(painter: &egui::Painter, xf: Xf, g: &Geom, color: Color32) {
        if g.fill.indices.is_empty() || color.a() == 0 {
            return;
        }
        let mut mesh = Mesh::default();
        for v in &g.fill.vertices {
            mesh.colored_vertex(xf.pt(*v), color);
        }
        for t in g.fill.indices.chunks_exact(3) {
            mesh.add_triangle(t[0], t[1], t[2]);
        }
        painter.add(Shape::mesh(mesh));
    }

    fn stroke(painter: &egui::Painter, xf: Xf, g: &Geom, width: f32, color: Color32) {
        let stroke = Stroke::new(xf.len(width).max(1.0_f32), color);
        for s in &g.subs {
            let pts: Vec<Pos2> = s.points.iter().map(|v| xf.pt(*v)).collect();
            let shape = if s.closed { PathShape::closed_line(pts, stroke) } else { PathShape::line(pts, stroke) };
            painter.add(Shape::Path(shape));
        }
    }

    /// Surface active : remplissage + contour primaires (classe `.ds-active`).
    fn active(painter: &egui::Painter, xf: Xf, g: &Geom, alpha: f32) {
        let c = PRIMARY.linear_multiply(alpha.clamp(0.0_f32, 1.0_f32));
        Self::fill(painter, xf, g, c);
        Self::stroke(painter, xf, g, 2.0_f32, c);
    }

    fn dashed(painter: &egui::Painter, a: Pos2, b: Pos2, width: f32) {
        let stroke = Stroke::new(width, stroke_icon());
        painter.extend(Shape::dashed_line(&[a, b], stroke, 5.0_f32 * width / 2.0_f32, 5.0_f32 * width / 2.0_f32));
    }

    /// Dessine la manette dans la largeur disponible et renvoie le rectangle occupé.
    pub fn show(&self, ui: &mut egui::Ui, input: Option<&InputState>, show_values: bool) -> Rect {
        let width = ui.available_width().max(200.0_f32);
        let size = Vec2::new(width, width * p::VIEW_H / p::VIEW_W);
        let (rect, _resp) = ui.allocate_exact_size(size, Sense::hover());
        let painter = ui.painter_at(rect);
        let xf = Xf { origin: rect.min, scale: width / p::VIEW_W };
        let stroke_w = 2.0_f32;

        // ---------------- DSBack : éléments actifs
        if let Some(s) = input {
            let b = &s.buttons;
            Self::active(&painter, xf, &self.r2, s.trigger_r as f32 / 255.0_f32);
            Self::active(&painter, xf, &self.l2, s.trigger_l as f32 / 255.0_f32);
            let dirs = [b.dpad_up, b.dpad_right, b.dpad_down, b.dpad_left];
            for (on, g) in dirs.iter().zip(self.dpad.iter()) {
                if *on {
                    Self::active(&painter, xf, g, 1.0_f32);
                }
            }
            if b.touchpad {
                Self::active(&painter, xf, &self.touchpad, 1.0_f32);
            }
            let faces = [
                (b.cross, p::CROSS_CENTER),
                (b.square, p::SQUARE_CENTER),
                (b.circle, p::CIRCLE_CENTER),
                (b.triangle, p::TRIANGLE_CENTER),
            ];
            for (on, c) in faces {
                if on {
                    painter.circle_filled(xf.pt(c), xf.len(p::FACE_RADIUS), PRIMARY);
                }
            }
            if b.mic {
                Self::active(&painter, xf, &self.mute, 1.0_f32);
            }
            if b.r1 {
                Self::active(&painter, xf, &self.r1, 1.0_f32);
            }
            if b.l1 {
                Self::active(&painter, xf, &self.l1, 1.0_f32);
            }
            if b.options {
                Self::active(&painter, xf, &self.options, 1.0_f32);
            }
            if b.create {
                Self::active(&painter, xf, &self.create, 1.0_f32);
            }
            if show_values {
                let font = FontId::monospace(xf.len(25.0_f32));
                painter.text(xf.pt([990.0, 30.0]), Align2::CENTER_CENTER, s.trigger_r.to_string(), font.clone(), text_color());
                painter.text(xf.pt([130.0, 30.0]), Align2::CENTER_CENTER, s.trigger_l.to_string(), font, text_color());
            }
        }

        // ---------------- DSBody : contours et icônes
        let normal = stroke_normal();
        for g in [&self.r2, &self.l2] {
            Self::stroke(&painter, xf, g, stroke_w, normal);
        }
        for (g, icon) in self.dpad.iter().zip(self.dpad_icons.iter()) {
            Self::stroke(&painter, xf, g, stroke_w, normal);
            Self::fill(&painter, xf, icon, stroke_icon());
        }
        for c in [p::CROSS_CENTER, p::SQUARE_CENTER, p::CIRCLE_CENTER, p::TRIANGLE_CENTER] {
            painter.circle_stroke(xf.pt(c), xf.len(p::FACE_RADIUS), Stroke::new(xf.len(stroke_w).max(1.0_f32), normal));
        }
        Self::stroke(&painter, xf, &self.cross_icon, 4.0_f32, stroke_icon());
        Self::stroke(&painter, xf, &self.triangle_icon, 4.0_f32, stroke_icon());
        let [sx, sy, sw, sh] = p::SQUARE_ICON_RECT;
        painter.rect_stroke(
            Rect::from_min_max(xf.pt([sx, sy]), xf.pt([sx + sw, sy + sh])),
            0.0_f32,
            Stroke::new(xf.len(4.0_f32).max(1.0_f32), stroke_icon()),
        );
        let [cx, cy, cr] = p::CIRCLE_ICON;
        painter.circle_stroke(xf.pt([cx, cy]), xf.len(cr), Stroke::new(xf.len(4.0_f32).max(1.0_f32), stroke_icon()));
        for g in self.border.iter().chain([&self.mute, &self.touchpad, &self.r1, &self.l1, &self.options, &self.create]) {
            Self::stroke(&painter, xf, g, stroke_w, normal);
        }
        for g in self.hats.iter() {
            Self::stroke(&painter, xf, g, stroke_w, normal);
        }
        for g in self.create_icon.iter().chain(self.options_icon.iter()) {
            Self::stroke(&painter, xf, g, stroke_w, normal);
        }
        for c in [p::STICK_LEFT, p::STICK_RIGHT] {
            painter.circle_stroke(
                xf.pt(c),
                xf.len(p::STICK_BORDER_RADIUS),
                Stroke::new(xf.len(stroke_w).max(1.0_f32), normal),
            );
        }

        // ---------------- DSCover : pavé tactile, sticks, PS
        let dash_w = xf.len(2.0_f32).max(1.0_f32);
        if show_values {
            let tl = xf.pt([p::TOUCHPAD_LEFT, p::TOUCHPAD_TOP]);
            let br = xf.pt([p::TOUCHPAD_LEFT + p::TOUCHPAD_REAL_WIDTH, p::TOUCHPAD_TOP + p::TOUCHPAD_REAL_HEIGHT]);
            let tr = Pos2::new(br.x, tl.y);
            let bl = Pos2::new(tl.x, br.y);
            for (a, b) in [(tl, tr), (tr, br), (br, bl), (bl, tl)] {
                Self::dashed(&painter, a, b, dash_w);
            }
        }

        let (stick_l, stick_r, l3, r3, ps) = match input {
            Some(s) => (
                [normalize_stick(s.stick_lx), normalize_stick(s.stick_ly)],
                [normalize_stick(s.stick_rx), normalize_stick(s.stick_ry)],
                s.buttons.l3,
                s.buttons.r3,
                s.buttons.ps,
            ),
            None => ([0.0_f32; 2], [0.0_f32; 2], false, false, false),
        };

        if let Some(s) = input {
            let font = FontId::monospace(xf.len(25.0_f32));
            for t in &s.touch {
                if !(show_values || t.active()) {
                    continue;
                }
                let pos = [
                    t.x as f32 * p::TOUCHPAD_REAL_WIDTH / TOUCHPAD_RANGE_X + p::TOUCHPAD_LEFT,
                    t.y as f32 * p::TOUCHPAD_REAL_HEIGHT / TOUCHPAD_RANGE_Y + p::TOUCHPAD_TOP,
                ];
                let c = xf.pt(pos);
                painter.circle_filled(c, xf.len(19.0_f32), stroke_icon());
                painter.text(
                    c + Vec2::new(0.0_f32, xf.len(40.0_f32)),
                    Align2::CENTER_CENTER,
                    format!("0x{:02X}", t.id),
                    font.clone(),
                    text_color(),
                );
                painter.text(
                    c + Vec2::new(0.0_f32, -xf.len(25.0_f32)),
                    Align2::CENTER_BOTTOM,
                    format!("{},{}", t.x, t.y),
                    font.clone(),
                    text_color(),
                );
            }
        }

        for (center, v, pressed) in [(p::STICK_RIGHT, stick_r, r3), (p::STICK_LEFT, stick_l, l3)] {
            let cap = [center[0] + p::STICK_TRAVEL * v[0], center[1] + p::STICK_TRAVEL * v[1]];
            let fill = if pressed { PRIMARY.linear_multiply(0.5_f32) } else { cap_fill() };
            painter.circle(
                xf.pt(cap),
                xf.len(p::STICK_CAP_RADIUS),
                fill,
                Stroke::new(xf.len(stroke_w).max(1.0_f32), normal),
            );
            if show_values {
                painter.circle_filled(xf.pt(cap), xf.len(2.0_f32).max(1.5_f32), Color32::from_rgb(0xb9, 0x1c, 0x1c));
                let r = p::STICK_TRAVEL;
                Self::dashed(&painter, xf.pt([center[0] + r, center[1]]), xf.pt([center[0] - r, center[1]]), dash_w);
                Self::dashed(&painter, xf.pt([center[0], center[1] - r]), xf.pt([center[0], center[1] + r]), dash_w);
                let font = FontId::monospace(xf.len(25.0_f32));
                painter.text(xf.pt([center[0], 700.0]), Align2::CENTER_CENTER, format!("X {:+.6}", v[0]), font.clone(), text_color());
                painter.text(xf.pt([center[0], 730.0]), Align2::CENTER_CENTER, format!("Y {:+.6}", v[1]), font, text_color());
            }
        }

        Self::fill(&painter, xf, &self.ps, if ps { PRIMARY } else { ps_idle() });
        rect
    }
}
