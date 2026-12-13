//! Mini-parseur de chemins SVG (`d`) et triangulation par oreilles, pour porter
//! tels quels les tracés de `DSBody.vue` / `DSBack.vue` / `DSCover.vue`.
//! Sans dépendance externe : les coordonnées restent dans l'espace du viewBox
//! (1117 × 892) et sont mises à l'échelle au moment du rendu.

pub type Pt = [f32; 2];

#[derive(Clone, Debug, Default)]
pub struct SubPath {
    pub points: Vec<Pt>,
    pub closed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Triangles {
    pub vertices: Vec<Pt>,
    pub indices: Vec<u32>,
}

impl Triangles {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn area(&self) -> f32 {
        self.indices
            .chunks_exact(3)
            .map(|t| {
                let (a, b, c) = (self.vertices[t[0] as usize], self.vertices[t[1] as usize], self.vertices[t[2] as usize]);
                ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() * 0.5_f32
            })
            .sum()
    }
}

/// Nombre de segments par courbe de Bézier cubique.
const CUBIC_STEPS: usize = 14;

struct Lexer<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Lexer<'a> {
    fn skip_sep(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b',' | b'\n' | b'\t' | b'\r') {
            self.i += 1;
        }
    }

    fn peek_cmd(&mut self) -> Option<u8> {
        self.skip_sep();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() && c != b'e' && c != b'E' {
            Some(c)
        } else {
            None
        }
    }

    fn number(&mut self) -> Option<f32> {
        self.skip_sep();
        let start = self.i;
        let s = self.s;
        if self.i < s.len() && matches!(s[self.i], b'-' | b'+') {
            self.i += 1;
        }
        let mut seen_dot = false;
        let mut seen_digit = false;
        while self.i < s.len() {
            match s[self.i] {
                b'0'..=b'9' => {
                    seen_digit = true;
                    self.i += 1;
                }
                b'.' if !seen_dot => {
                    seen_dot = true;
                    self.i += 1;
                }
                b'e' | b'E' if seen_digit => {
                    self.i += 1;
                    if self.i < s.len() && matches!(s[self.i], b'-' | b'+') {
                        self.i += 1;
                    }
                }
                _ => break,
            }
        }
        if !seen_digit {
            self.i = start;
            return None;
        }
        std::str::from_utf8(&s[start..self.i]).ok()?.parse::<f32>().ok()
    }
}

fn cubic(p0: Pt, p1: Pt, p2: Pt, p3: Pt, out: &mut Vec<Pt>) {
    for k in 1..=CUBIC_STEPS {
        let t = k as f32 / CUBIC_STEPS as f32;
        let u = 1.0_f32 - t;
        let (a, b, c, d) = (u * u * u, 3.0_f32 * u * u * t, 3.0_f32 * u * t * t, t * t * t);
        out.push([
            a * p0[0] + b * p1[0] + c * p2[0] + d * p3[0],
            a * p0[1] + b * p1[1] + c * p2[1] + d * p3[1],
        ]);
    }
}

/// Analyse un attribut `d` (commandes M L H V C S Q T Z, absolues et relatives).
pub fn parse_path(d: &str) -> Vec<SubPath> {
    let mut lx = Lexer { s: d.as_bytes(), i: 0 };
    let mut subs: Vec<SubPath> = Vec::new();
    let mut cur = SubPath::default();
    let mut pos: Pt = [0.0_f32, 0.0_f32];
    let mut start: Pt = pos;
    let mut last_ctrl: Option<Pt> = None;
    let mut cmd: u8 = b'M';

    let flush = |cur: &mut SubPath, subs: &mut Vec<SubPath>| {
        if cur.points.len() >= 2 {
            subs.push(std::mem::take(cur));
        } else {
            cur.points.clear();
            cur.closed = false;
        }
    };

    loop {
        if let Some(c) = lx.peek_cmd() {
            cmd = c;
            lx.i += 1;
        } else if lx.i >= lx.s.len() {
            break;
        }
        let rel = cmd.is_ascii_lowercase();
        let base = if rel { pos } else { [0.0_f32, 0.0_f32] };
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let (Some(x), Some(y)) = (lx.number(), lx.number()) else { break };
                flush(&mut cur, &mut subs);
                pos = [base[0] + x, base[1] + y];
                start = pos;
                cur.points.push(pos);
                last_ctrl = None;
                // Les paires suivantes sont des lignes implicites.
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' => {
                let (Some(x), Some(y)) = (lx.number(), lx.number()) else { break };
                pos = [base[0] + x, base[1] + y];
                cur.points.push(pos);
                last_ctrl = None;
            }
            b'H' => {
                let Some(x) = lx.number() else { break };
                pos = [if rel { pos[0] + x } else { x }, pos[1]];
                cur.points.push(pos);
                last_ctrl = None;
            }
            b'V' => {
                let Some(y) = lx.number() else { break };
                pos = [pos[0], if rel { pos[1] + y } else { y }];
                cur.points.push(pos);
                last_ctrl = None;
            }
            b'C' => {
                let v: Vec<f32> = (0..6).filter_map(|_| lx.number()).collect();
                if v.len() < 6 {
                    break;
                }
                let c1 = [base[0] + v[0], base[1] + v[1]];
                let c2 = [base[0] + v[2], base[1] + v[3]];
                let p = [base[0] + v[4], base[1] + v[5]];
                cubic(pos, c1, c2, p, &mut cur.points);
                last_ctrl = Some(c2);
                pos = p;
            }
            b'S' => {
                let v: Vec<f32> = (0..4).filter_map(|_| lx.number()).collect();
                if v.len() < 4 {
                    break;
                }
                let c1 = match last_ctrl {
                    Some(c) => [2.0_f32 * pos[0] - c[0], 2.0_f32 * pos[1] - c[1]],
                    None => pos,
                };
                let c2 = [base[0] + v[0], base[1] + v[1]];
                let p = [base[0] + v[2], base[1] + v[3]];
                cubic(pos, c1, c2, p, &mut cur.points);
                last_ctrl = Some(c2);
                pos = p;
            }
            b'Q' => {
                let v: Vec<f32> = (0..4).filter_map(|_| lx.number()).collect();
                if v.len() < 4 {
                    break;
                }
                let q = [base[0] + v[0], base[1] + v[1]];
                let p = [base[0] + v[2], base[1] + v[3]];
                let c1 = [pos[0] + 2.0_f32 / 3.0_f32 * (q[0] - pos[0]), pos[1] + 2.0_f32 / 3.0_f32 * (q[1] - pos[1])];
                let c2 = [p[0] + 2.0_f32 / 3.0_f32 * (q[0] - p[0]), p[1] + 2.0_f32 / 3.0_f32 * (q[1] - p[1])];
                cubic(pos, c1, c2, p, &mut cur.points);
                last_ctrl = None;
                pos = p;
            }
            b'Z' => {
                cur.closed = true;
                pos = start;
                flush(&mut cur, &mut subs);
                last_ctrl = None;
                // Une commande de tracé après Z repart de `start`.
                cur.points.push(pos);
                if lx.peek_cmd().is_none() {
                    break; // fin du tracé (aucun nombre n'est attendu après Z)
                }
            }
            _ => break,
        }
    }
    flush(&mut cur, &mut subs);
    for s in &mut subs {
        dedupe(&mut s.points);
        if s.closed && s.points.len() > 2 && dist2(s.points[0], *s.points.last().unwrap_or(&s.points[0])) < 1e-4_f32 {
            s.points.pop();
        }
    }
    subs.retain(|s| s.points.len() >= 2);
    subs
}

fn dist2(a: Pt, b: Pt) -> f32 {
    let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
    dx * dx + dy * dy
}

fn dedupe(points: &mut Vec<Pt>) {
    points.dedup_by(|a, b| dist2(*a, *b) < 1e-6_f32);
}

fn signed_area(p: &[Pt]) -> f32 {
    let n = p.len();
    (0..n)
        .map(|i| {
            let (a, b) = (p[i], p[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum::<f32>()
        * 0.5_f32
}

fn cross(o: Pt, a: Pt, b: Pt) -> f32 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

fn point_in_tri(p: Pt, a: Pt, b: Pt, c: Pt) -> bool {
    let d1 = cross(a, b, p);
    let d2 = cross(b, c, p);
    let d3 = cross(c, a, p);
    let neg = d1 < 0.0_f32 || d2 < 0.0_f32 || d3 < 0.0_f32;
    let pos = d1 > 0.0_f32 || d2 > 0.0_f32 || d3 > 0.0_f32;
    !(neg && pos)
}

/// Triangulation par oreilles d'un polygone simple (orientation quelconque).
pub fn triangulate(poly: &[Pt]) -> Triangles {
    let mut pts: Vec<Pt> = poly.to_vec();
    dedupe(&mut pts);
    if pts.len() > 2 && dist2(pts[0], pts[pts.len() - 1]) < 1e-6_f32 {
        pts.pop();
    }
    let n = pts.len();
    let mut out = Triangles { vertices: pts.clone(), indices: Vec::new() };
    if n < 3 {
        return out;
    }
    let mut idx: Vec<usize> = (0..n).collect();
    if signed_area(&pts) < 0.0_f32 {
        idx.reverse();
    }
    let mut guard = 0usize;
    while idx.len() > 3 && guard < n * n {
        guard += 1;
        let m = idx.len();
        let mut clipped = false;
        for i in 0..m {
            let (ia, ib, ic) = (idx[(i + m - 1) % m], idx[i], idx[(i + 1) % m]);
            let (a, b, c) = (pts[ia], pts[ib], pts[ic]);
            let cr = cross(a, b, c);
            if cr.abs() < 1e-7_f32 {
                // Sommet colinéaire : retiré sans triangle.
                idx.remove(i);
                clipped = true;
                break;
            }
            if cr < 0.0_f32 {
                continue; // sommet réflexe
            }
            let contains = idx.iter().any(|&j| {
                j != ia && j != ib && j != ic && {
                    let p = pts[j];
                    dist2(p, a) > 1e-8_f32 && dist2(p, b) > 1e-8_f32 && dist2(p, c) > 1e-8_f32 && point_in_tri(p, a, b, c)
                }
            });
            if contains {
                continue;
            }
            out.indices.extend_from_slice(&[ia as u32, ib as u32, ic as u32]);
            idx.remove(i);
            clipped = true;
            break;
        }
        if !clipped {
            // Polygone dégénéré : éventail de secours.
            for k in 1..idx.len() - 1 {
                out.indices.extend_from_slice(&[idx[0] as u32, idx[k] as u32, idx[k + 1] as u32]);
            }
            idx.clear();
        }
    }
    if idx.len() == 3 {
        out.indices.extend_from_slice(&[idx[0] as u32, idx[1] as u32, idx[2] as u32]);
    }
    out
}

/// Remplissage de tous les sous-chemins fermés d'un tracé (fill-rule nonzero,
/// sous-chemins disjoints dans les tracés de la manette).
pub fn fill_path(subs: &[SubPath]) -> Triangles {
    let mut all = Triangles::default();
    for s in subs {
        if s.points.len() < 3 {
            continue;
        }
        let t = triangulate(&s.points);
        let off = all.vertices.len() as u32;
        all.vertices.extend_from_slice(&t.vertices);
        all.indices.extend(t.indices.iter().map(|i| i + off));
    }
    all
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn polygon_area(subs: &[SubPath]) -> f32 {
    subs.iter().filter(|s| s.points.len() >= 3).map(|s| signed_area(&s.points).abs()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOUCHPAD: &str = "M559.079,143.015c0,0 158.534,-0.805 226.555,15.497c12.437,2.981 21.237,14.507 19.467,24.644c-8.942,51.221 -20.354,109.033 -30.53,160.023c-8.029,40.224 -40.893,53.816 -68.431,53.692c-27.538,-0.124 -147.061,-0.559 -147.061,-0.559c0,0 -119.522,0.435 -147.06,0.559c-27.538,0.124 -60.403,-13.468 -68.431,-53.692c-10.177,-50.99 -21.589,-108.802 -30.531,-160.023c-1.77,-10.137 7.031,-21.663 19.467,-24.644c68.021,-16.302 226.555,-15.497 226.555,-15.497Z";
    const DPAD_RIGHT: &str = "M263.75,322.259c11.215,0 20.306,9.091 20.306,20.306l-0,28.888c-0,11.214 -9.091,20.305 -20.306,20.305l-24.349,0c-6.278,0 -12.32,-2.391 -16.899,-6.687c-7.081,-6.644 -17.749,-16.654 -23.907,-22.433c-1.274,-1.195 -2.008,-2.855 -2.035,-4.601c-0.027,-1.746 0.656,-3.428 1.892,-4.661c6.106,-6.094 16.81,-16.778 23.946,-23.901c4.63,-4.621 10.905,-7.216 17.446,-7.216c6.724,0 15.758,0 23.906,0Z";
    const CROSS_ICON: &str = "M917.682,411.683l32.795,32.795m-0,-32.795l-32.795,32.795";

    #[test]
    fn touchpad_fill_area_matches_polygon() {
        let subs = parse_path(TOUCHPAD);
        assert_eq!(subs.len(), 1);
        assert!(subs[0].closed);
        let t = fill_path(&subs);
        let a = polygon_area(&subs);
        assert!((t.area() - a).abs() / a < 1e-3, "{} vs {}", t.area(), a);
        // Le pavé tactile couvre grossièrement 465 × 255 unités.
        assert!(a > 80_000.0 && a < 130_000.0, "{a}");
    }

    #[test]
    fn concave_dpad() {
        let subs = parse_path(DPAD_RIGHT);
        let t = fill_path(&subs);
        let a = polygon_area(&subs);
        assert!((t.area() - a).abs() / a < 1e-3, "{} vs {}", t.area(), a);
    }

    #[test]
    fn open_subpaths() {
        let subs = parse_path(CROSS_ICON);
        assert_eq!(subs.len(), 2);
        assert!(!subs[0].closed);
        assert!((subs[1].points[0][0] - 950.477).abs() < 1e-3);
        assert!((subs[1].points[0][1] - 411.683).abs() < 1e-3);
    }
}
