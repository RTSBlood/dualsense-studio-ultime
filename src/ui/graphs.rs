//! Visualiseurs : aperçu de stick avec zone morte (JoystickPreviewGraph.vue),
//! graphe trois axes (ThreeAxisGraph.vue), cube d'orientation (Cube3D.vue),
//! barres de gâchettes et vu-mètres.

use std::collections::VecDeque;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Vec2};

use crate::theme::{CARD_BORDER, FIELD, MUTED, ORANGE, PRIMARY, RED, TEXT};

/// Couleur de la sortie « finale » (après zone morte).
pub const ACTIVE: Color32 = Color32::from_rgb(0x4e, 0xc9, 0xb0);

/// Applique une zone morte radiale et remet l'amplitude à l'échelle.
pub fn apply_deadzone(x: f32, y: f32, deadzone: f32) -> (f32, f32) {
    let m = (x * x + y * y).sqrt();
    if m <= deadzone || m <= f32::EPSILON {
        return (0.0_f32, 0.0_f32);
    }
    let scaled = ((m - deadzone) / (1.0_f32 - deadzone).max(1e-3_f32)).min(1.0_f32);
    (x / m * scaled, y / m * scaled)
}

pub fn joystick_graph(ui: &mut egui::Ui, side: f32, x: f32, y: f32, deadzone: f32, fx: f32, fy: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    let painter = ui.painter_at(rect);
    let pad = 4.0_f32;
    let c = rect.center();
    let r = (side - 2.0_f32 * pad) / 2.0_f32;
    painter.circle_stroke(c, r, Stroke::new(1.5_f32, PRIMARY.linear_multiply(0.4_f32)));
    if deadzone > 0.0_f32 {
        painter.circle(
            c,
            r * deadzone,
            PRIMARY.linear_multiply(0.2_f32),
            Stroke::new(1.0_f32, PRIMARY.linear_multiply(0.3_f32)),
        );
    }
    let draw = |px: f32, py: f32, color: Color32| {
        let end = Pos2::new(c.x + px * r, c.y + py * r);
        painter.line_segment([c, end], Stroke::new(3.0_f32, color));
        painter.circle_filled(c, 4.0_f32, color);
        painter.circle_filled(end, 4.0_f32, color);
    };
    draw(x, y, PRIMARY);
    draw(fx, fy, ACTIVE);
}

/// Historique de 700 échantillons, échelle ±0x7FFF × facteur (comme le testeur).
pub struct ThreeAxisGraph {
    values: VecDeque<[f32; 3]>,
    pub factor: f32,
}

const MAX_COUNT: usize = 700;
const AXIS_COLORS: [Color32; 3] = [PRIMARY, RED, ORANGE];

impl ThreeAxisGraph {
    pub fn new() -> Self {
        Self { values: VecDeque::with_capacity(MAX_COUNT + 1), factor: 1.0_f32 }
    }

    pub fn push(&mut self, v: [f32; 3]) {
        self.values.push_back(v);
        if self.values.len() > MAX_COUNT {
            self.values.pop_front();
        }
    }

    pub fn reset(&mut self) {
        self.values.clear();
    }

    pub fn show(&mut self, ui: &mut egui::Ui, height: f32, id: &str) {
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 36.0_f32).max(80.0_f32);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
            let painter = ui.painter_at(rect);
            painter.rect(rect, 10.0_f32, FIELD, Stroke::new(1.0_f32, CARD_BORDER));
            painter.line_segment(
                [Pos2::new(rect.left(), rect.center().y), Pos2::new(rect.right(), rect.center().y)],
                Stroke::new(1.0_f32, CARD_BORDER),
            );
            let max_value = 32767.0_f32 * self.factor.max(0.01_f32);
            let y_step = rect.height() / (2.0_f32 * max_value + 1.0_f32);
            let x_step = rect.width() / MAX_COUNT as f32;
            let rest = MAX_COUNT - self.values.len();
            for axis in 0..3 {
                let pts: Vec<Pos2> = self
                    .values
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let x = rect.left() + (rest + i) as f32 * x_step;
                        let y = (rect.center().y - v[axis] * y_step).clamp(rect.top(), rect.bottom());
                        Pos2::new(x, y)
                    })
                    .collect();
                if pts.len() >= 2 {
                    painter.add(Shape::line(pts, Stroke::new(1.0_f32, AXIS_COLORS[axis].linear_multiply(0.9_f32))));
                }
            }
            ui.push_id(id, |ui| {
                ui.add_sized(
                    Vec2::new(28.0_f32, height),
                    egui::Slider::new(&mut self.factor, 0.01_f32..=1.0_f32)
                        .vertical()
                        .show_value(false)
                        .logarithmic(true),
                )
                .on_hover_text(format!("Échelle verticale : ×{:.3}", self.factor));
            });
        });
    }
}

/// Barre horizontale avec libellé et valeur (−32768..32767 centrée).
pub fn axis_value_bar(ui: &mut egui::Ui, label: &str, value: i16, color: Color32) {
    ui.horizontal(|ui| {
        ui.add_sized(Vec2::new(52.0_f32, 18.0_f32), egui::Label::new(egui::RichText::new(label).color(color).strong()));
        let w = (ui.available_width() - 70.0_f32).max(60.0_f32);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 10.0_f32), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 5.0_f32, FIELD);
        let mid = rect.center().x;
        let frac = value as f32 / 32768.0_f32;
        let end = mid + frac * rect.width() / 2.0_f32;
        let bar = Rect::from_x_y_ranges(mid.min(end)..=mid.max(end), rect.y_range());
        painter.rect_filled(bar, 3.0_f32, color);
        painter.line_segment([Pos2::new(mid, rect.top()), Pos2::new(mid, rect.bottom())], Stroke::new(1.0_f32, MUTED));
        ui.label(egui::RichText::new(format!("{value:>6}")).monospace());
    });
}

/// Barre de gâchette analogique 0..255.
pub fn trigger_bar(ui: &mut egui::Ui, label: &str, value: u8) {
    ui.horizontal(|ui| {
        ui.add_sized(Vec2::new(28.0_f32, 18.0_f32), egui::Label::new(egui::RichText::new(label).color(PRIMARY).strong()));
        let w = (ui.available_width() - 48.0_f32).max(60.0_f32);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 14.0_f32), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 7.0_f32, FIELD);
        let mut fill = rect;
        fill.set_width(rect.width() * value as f32 / 255.0_f32);
        painter.rect_filled(fill, 7.0_f32, PRIMARY);
        ui.label(egui::RichText::new(format!("{value:>3}")).monospace());
    });
}

/// Vu-mètre 0..1 avec couleur.
pub fn level_meter(ui: &mut egui::Ui, label: &str, value: f32, color: Color32) {
    ui.horizontal(|ui| {
        ui.add_sized(Vec2::new(150.0_f32, 18.0_f32), egui::Label::new(egui::RichText::new(label).color(TEXT)));
        let w = (ui.available_width() - 56.0_f32).max(60.0_f32);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 16.0_f32), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 8.0_f32, FIELD);
        let mut fill = rect;
        fill.set_width(rect.width() * value.clamp(0.0_f32, 1.0_f32));
        painter.rect_filled(fill, 8.0_f32, color);
        ui.label(egui::RichText::new(format!("{:>3} %", (value * 100.0_f32).round() as i32)).monospace());
    });
}

/// Cube d'orientation (couleurs de Cube3D.vue), inclinaison estimée par la gravité.
pub fn orientation_cube(ui: &mut egui::Ui, side: f32, pitch: f32, roll: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect(rect, 10.0_f32, FIELD, Stroke::new(1.0_f32, CARD_BORDER));
    let c = rect.center();
    let s = side * 0.26_f32;

    let rot = |v: [f32; 3]| -> [f32; 3] {
        // Vue légèrement plongeante + inclinaison (pitch autour de X, roll autour de Z).
        let (sp, cp) = pitch.sin_cos();
        let (sr, cr) = roll.sin_cos();
        let (x, y, z) = (v[0], v[1], v[2]);
        let (y1, z1) = (y * cp - z * sp, y * sp + z * cp);
        let (x2, y2) = (x * cr - y1 * sr, x * sr + y1 * cr);
        let tilt = 0.45_f32;
        let (st, ct) = tilt.sin_cos();
        let (y3, z3) = (y2 * ct - z1 * st, y2 * st + z1 * ct);
        let yaw = 0.6_f32;
        let (sy, cy) = yaw.sin_cos();
        [x2 * cy + z3 * sy, y3, -x2 * sy + z3 * cy]
    };
    let verts: Vec<[f32; 3]> = [
        [-1.0_f32, -1.0_f32, -1.0_f32],
        [1.0, -1.0, -1.0],
        [1.0, 1.0, -1.0],
        [-1.0, 1.0, -1.0],
        [-1.0, -1.0, 1.0],
        [1.0, -1.0, 1.0],
        [1.0, 1.0, 1.0],
        [-1.0, 1.0, 1.0],
    ]
    .iter()
    .map(|v| rot(*v))
    .collect();
    let faces: [([usize; 4], Color32); 6] = [
        ([4, 5, 6, 7], Color32::from_rgba_unmultiplied(103, 148, 193, 173)), // avant
        ([0, 4, 7, 3], Color32::from_rgba_unmultiplied(68, 113, 158, 173)),  // gauche
        ([0, 1, 5, 4], Color32::from_rgba_unmultiplied(108, 153, 198, 173)), // haut
        ([3, 7, 6, 2], Color32::from_rgba_unmultiplied(28, 73, 118, 173)),   // bas
        ([1, 2, 6, 5], Color32::from_rgba_unmultiplied(68, 113, 158, 173)),  // droite
        ([0, 3, 2, 1], Color32::from_rgba_unmultiplied(48, 93, 138, 173)),   // arrière
    ];
    let mut order: Vec<(f32, usize)> =
        faces.iter().enumerate().map(|(i, (f, _))| (f.iter().map(|k| verts[*k][2]).sum::<f32>(), i)).collect();
    order.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    for (_, i) in order {
        let (f, color) = faces[i];
        let pts: Vec<Pos2> = f.iter().map(|k| Pos2::new(c.x + verts[*k][0] * s, c.y + verts[*k][1] * s)).collect();
        painter.add(Shape::convex_polygon(pts, color, Stroke::new(1.0_f32, Color32::from_white_alpha(40))));
    }
    painter.text(
        rect.left_bottom() + Vec2::new(8.0_f32, -6.0_f32),
        Align2::LEFT_BOTTOM,
        format!("tangage {:+.0}°  roulis {:+.0}°", pitch.to_degrees(), roll.to_degrees()),
        FontId::monospace(11.0_f32),
        MUTED,
    );
}
