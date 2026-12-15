// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms under GPL section 7: see ADDITIONAL-TERMS.md
// Copyright (c) 2026 Rayek

//! The .cube LUTs gamescope applies as a "look". Every expression keeps 1.x's Python order of
//! operations (and `sum()`'s compensated summation) so that the files are byte for byte the ones 1.x wrote.

use std::sync::Mutex;

pub type M3 = [[f64; 3]; 3];
pub type V3 = [f64; 3];

const M1: f64 = 2610.0 / 16384.0;
const M2: f64 = 2523.0 / 4096.0 * 128.0;
const C1: f64 = 3424.0 / 4096.0;
const C2: f64 = 2413.0 / 4096.0 * 32.0;
const C3: f64 = 2392.0 / 4096.0 * 32.0;
const LINEAR_EPSILON: f64 = 1e-10;
const SDR_REFERENCE_NITS: f64 = 203.0;
const GAMMA: f64 = 2.2;

pub const D65: (f64, f64) = (0.3127, 0.3290);
const G22_PRIMARIES: [(f64, f64); 3] = [(0.6825, 0.3165), (0.241, 0.719), (0.138, 0.050)];
const BT2020_PRIMARIES: [(f64, f64); 3] = [(0.708, 0.292), (0.170, 0.797), (0.131, 0.046)];
const BRADFORD: M3 = [
    [0.8951, 0.2664, -0.1614],
    [-0.7502, 1.7135, 0.0367],
    [0.0389, -0.0685, 1.0296],
];
const RGB_TO_LMS: M3 = [
    [1688.0 / 4096.0, 2146.0 / 4096.0, 262.0 / 4096.0],
    [683.0 / 4096.0, 2951.0 / 4096.0, 462.0 / 4096.0],
    [99.0 / 4096.0, 309.0 / 4096.0, 3688.0 / 4096.0],
];
const LMS_TO_ICTCP: M3 = [
    [0.5, 0.5, 0.0],
    [6610.0 / 4096.0, -13613.0 / 4096.0, 7003.0 / 4096.0],
    [17933.0 / 4096.0, -17390.0 / 4096.0, -543.0 / 4096.0],
];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Encoding {
    Pq,
    G22,
}

impl Encoding {
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Pq => "pq",
            Encoding::G22 => "g22",
        }
    }
    fn decode(self, e: f64) -> f64 {
        match self {
            Encoding::Pq => pq_to_linear(e),
            Encoding::G22 => g22_to_linear(e),
        }
    }
    fn encode(self, y: f64) -> f64 {
        match self {
            Encoding::Pq => linear_to_pq(y),
            Encoding::G22 => linear_to_g22(y),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum LutError {
    /// BuildCancelled
    Cancelled,
    /// ValueError, with its text
    Invalid(String),
}

/// Python's `max(a, b)`: the first unless the second is greater.
fn py_max(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}
/// Python's `min(a, b)`: the first unless the second is smaller.
fn py_min(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

/// Python's `sum()` of floats (3.12+: Neumaier's compensated summation), started from the int 0.
fn py_sum(items: &[f64]) -> f64 {
    let Some((&first, rest)) = items.split_first() else {
        return 0.0;
    };
    let mut total = 0.0 + first; // int 0 + float, as Python does
    let mut c = 0.0;
    for &x in rest {
        let t = total + x;
        if total.abs() >= x.abs() {
            c += (total - t) + x;
        } else {
            c += (x - t) + total;
        }
        total = t;
    }
    if c != 0.0 && c.is_finite() {
        total += c;
    }
    total
}

pub fn pq_to_linear(e: f64) -> f64 {
    if e <= 0.0 {
        return 0.0;
    }
    let ep = e.powf(1.0 / M2);
    let num = py_max(ep - C1, 0.0);
    let den = C2 - C3 * ep;
    if den <= 0.0 {
        return 1.0;
    }
    (num / den).powf(1.0 / M1)
}

pub fn linear_to_pq(y: f64) -> f64 {
    if y <= LINEAR_EPSILON {
        return 0.0;
    }
    let ym = y.powf(M1);
    ((C1 + C2 * ym) / (1.0 + C3 * ym)).powf(M2)
}

pub fn g22_to_linear(e: f64) -> f64 {
    if e <= 0.0 {
        return 0.0;
    }
    e.powf(GAMMA) * (SDR_REFERENCE_NITS / 10000.0)
}

pub fn linear_to_g22(y: f64) -> f64 {
    if y <= 0.0 {
        return 0.0;
    }
    (y * (10000.0 / SDR_REFERENCE_NITS)).powf(1.0 / GAMMA)
}

fn invert3(m: &M3) -> Result<M3, LutError> {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if det == 0.0 {
        return Err(LutError::Invalid("singular matrix".into()));
    }
    Ok([
        [
            (e * i - f * h) / det,
            (c * h - b * i) / det,
            (b * f - c * e) / det,
        ],
        [
            (f * g - d * i) / det,
            (a * i - c * g) / det,
            (c * d - a * f) / det,
        ],
        [
            (d * h - e * g) / det,
            (b * g - a * h) / det,
            (a * e - b * d) / det,
        ],
    ])
}

fn mul3(m: &M3, v: V3) -> V3 {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn matmul(a: &M3, b: &M3) -> M3 {
    let mut out = [[0.0; 3]; 3];
    for (row, out_row) in a.iter().zip(out.iter_mut()) {
        for (j, cell) in out_row.iter_mut().enumerate() {
            *cell = py_sum(&[row[0] * b[0][j], row[1] * b[1][j], row[2] * b[2][j]]);
        }
    }
    out
}

fn white_xyz(white: (f64, f64)) -> Result<V3, LutError> {
    let (x, y) = white;
    if !(x.is_finite() && y.is_finite() && x > 0.0 && y > 0.0 && x + y <= 1.0) {
        return Err(LutError::Invalid("invalid source white point".into()));
    }
    Ok([x / y, 1.0, (1.0 - x - y) / y])
}

fn rgb_to_xyz(primaries: &[(f64, f64); 3], white: (f64, f64)) -> Result<M3, LutError> {
    let p = [
        white_xyz(primaries[0])?,
        white_xyz(primaries[1])?,
        white_xyz(primaries[2])?,
    ];
    let unscaled: M3 = [
        [p[0][0], p[1][0], p[2][0]],
        [p[0][1], p[1][1], p[2][1]],
        [p[0][2], p[1][2], p[2][2]],
    ];
    let scale = mul3(&invert3(&unscaled)?, white_xyz(white)?);
    let mut out = unscaled;
    for row in out.iter_mut() {
        for j in 0..3 {
            row[j] *= scale[j];
        }
    }
    Ok(out)
}

/// (to BT.2020, from BT.2020) for the G22 look with this native white.
pub fn g22_matrices(source_white: (f64, f64)) -> Result<(M3, M3), LutError> {
    let source_lms = mul3(&BRADFORD, white_xyz(source_white)?);
    let dest_lms = mul3(&BRADFORD, white_xyz(D65)?);
    let mut scaled = BRADFORD;
    for (i, row) in scaled.iter_mut().enumerate() {
        for cell in row.iter_mut() {
            *cell = *cell * dest_lms[i] / source_lms[i];
        }
    }
    let adaptation = matmul(&invert3(&BRADFORD)?, &scaled);
    let to_2020 = matmul(
        &invert3(&rgb_to_xyz(&BT2020_PRIMARIES, D65)?)?,
        &matmul(&adaptation, &rgb_to_xyz(&G22_PRIMARIES, source_white)?),
    );
    Ok((to_2020, invert3(&to_2020)?))
}

fn linear_to_ictcp(linear: V3, to_2020: Option<&M3>) -> V3 {
    let linear = match to_2020 {
        Some(m) => mul3(m, linear),
        None => linear,
    };
    let lms = mul3(&RGB_TO_LMS, linear);
    let lms_pq = [
        linear_to_pq(lms[0]),
        linear_to_pq(lms[1]),
        linear_to_pq(lms[2]),
    ];
    mul3(&LMS_TO_ICTCP, lms_pq)
}

struct Transform {
    encoding: Encoding,
    ceiling: f64,
    from_2020: Option<M3>,
    lms_to_rgb: M3,
    ictcp_to_lms: M3,
}

fn output_transform(encoding: Encoding, source_white: (f64, f64)) -> Result<Transform, LutError> {
    Ok(Transform {
        encoding,
        ceiling: encoding.decode(1.0),
        from_2020: match encoding {
            Encoding::G22 => Some(g22_matrices(source_white)?.1),
            Encoding::Pq => None,
        },
        lms_to_rgb: invert3(&RGB_TO_LMS)?,
        ictcp_to_lms: invert3(&LMS_TO_ICTCP)?,
    })
}

fn from_ictcp(value: V3, saturation: f64, t: &Transform) -> V3 {
    let [i, ct, cp] = value;
    let lms_pq = mul3(&t.ictcp_to_lms, [i, ct * saturation, cp * saturation]);
    let lms = [
        pq_to_linear(lms_pq[0]),
        pq_to_linear(lms_pq[1]),
        pq_to_linear(lms_pq[2]),
    ];
    let mut linear = mul3(&t.lms_to_rgb, lms);
    if let Some(m) = &t.from_2020 {
        linear = mul3(m, linear);
    }
    linear.map(|c| t.encoding.encode(py_min(c, t.ceiling)))
}

type GridKey = (usize, Encoding, u64, u64);
// Only production-size grids are kept: PQ and the current G22 white point.
static GRIDS: Mutex<Vec<(GridKey, std::sync::Arc<Vec<V3>>)>> = Mutex::new(Vec::new());

fn prepared_grid(
    size: usize,
    encoding: Encoding,
    white: (f64, f64),
    cancelled: &dyn Fn() -> bool,
) -> Result<std::sync::Arc<Vec<V3>>, LutError> {
    let key = (size, encoding, white.0.to_bits(), white.1.to_bits());
    {
        let mut grids = GRIDS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = grids.iter().position(|(k, _)| *k == key) {
            let entry = grids.remove(pos);
            let grid = entry.1.clone();
            grids.push(entry);
            return Ok(grid);
        }
    }
    let step = 1.0 / (size - 1) as f64;
    let decoded: Vec<f64> = (0..size)
        .map(|c| encoding.decode(c as f64 * step))
        .collect();
    let to_2020 = match encoding {
        Encoding::G22 => Some(g22_matrices(white)?.0),
        Encoding::Pq => None,
    };
    let mut nodes = Vec::with_capacity(size * size * size);
    for b in 0..size {
        if cancelled() {
            return Err(LutError::Cancelled);
        }
        for g in 0..size {
            for r in 0..size {
                nodes.push(linear_to_ictcp(
                    [decoded[r], decoded[g], decoded[b]],
                    to_2020.as_ref(),
                ));
            }
        }
    }
    let nodes = std::sync::Arc::new(nodes);
    if size == 33 {
        let mut grids = GRIDS.lock().unwrap_or_else(|e| e.into_inner());
        grids.push((key, nodes.clone()));
        while grids.len() > 2 {
            grids.remove(0);
        }
    }
    Ok(nodes)
}

/// vibrance_lut.validate: what generate() would refuse.
pub fn validate(
    saturation: f64,
    size: usize,
    encoding: Encoding,
    white: (f64, f64),
) -> Result<(), LutError> {
    if !(2..=128).contains(&size) {
        return Err(LutError::Invalid(
            "gamescope accepts LUT_3D_SIZE between 2 and 128".into(),
        ));
    }
    if !saturation.is_finite() || saturation < 0.0 {
        return Err(LutError::Invalid(
            "saturation must be a finite nonnegative number".into(),
        ));
    }
    // saturate((0, 0, 0), ...) builds the G22 matrices, which check the white point
    if encoding == Encoding::G22 && saturation != 1.0 {
        g22_matrices(white)?;
    }
    if encoding == Encoding::G22 {
        white_xyz(white)?;
    }
    Ok(())
}

/// A complete .cube file as text. R changes fastest, as gamescope expects.
pub fn generate(
    saturation: f64,
    size: usize,
    encoding: Encoding,
    white: (f64, f64),
    cancelled: &dyn Fn() -> bool,
) -> Result<String, LutError> {
    use std::fmt::Write as _;
    validate(saturation, size, encoding, white)?;
    let grid = if saturation == 1.0 {
        None
    } else {
        Some(prepared_grid(size, encoding, white, cancelled)?)
    };
    let transform = output_transform(encoding, white)?;
    let step = 1.0 / (size - 1) as f64;
    let mut out = String::with_capacity(size * size * size * 27 + 160);
    let _ = write!(
        out,
        "# Generated by DeckyVibranceHDR\n# saturation {saturation:.3} in ICtCp, {} domain\nLUT_3D_SIZE {size}\n\
         DOMAIN_MIN 0.0 0.0 0.0\nDOMAIN_MAX 1.0 1.0 1.0\n\n",
        encoding.name()
    );
    for b in 0..size {
        if cancelled() {
            return Err(LutError::Cancelled);
        }
        for g in 0..size {
            for r in 0..size {
                let v = match &grid {
                    None => [r as f64 * step, g as f64 * step, b as f64 * step],
                    Some(grid) => {
                        from_ictcp(grid[b * size * size + g * size + r], saturation, &transform)
                    }
                };
                let _ = writeln!(out, "{:.6} {:.6} {:.6}", v[0], v[1], v[2]);
            }
        }
    }
    Ok(out)
}
