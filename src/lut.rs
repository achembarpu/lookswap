use std::io::{Cursor, Read};

use anyhow::{Result, ensure};
use flate2::read::ZlibDecoder;

#[derive(Clone)]
pub struct Lut {
    pub size: usize,
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub samples: Vec<[f32; 3]>,
}

impl Lut {
    pub fn cube(text: &str) -> Result<Self> {
        use lut_rs::{Body, Interp, ParseOptions, parse};
        let parsed = parse(text.as_bytes(), &ParseOptions::default())?.cube;
        Ok(match &parsed.body {
            Body::D3(lut) => Self {
                size: lut.size().into(),
                min: lut.domain().lo(),
                max: lut.domain().hi(),
                samples: lut.table().to_vec(),
            },
            Body::D1(lut) => {
                let min = lut.domain().lo();
                let max = lut.domain().hi();
                Self::grid((lut.size() as usize).min(65), min, max, |rgb| {
                    lut.eval(std::array::from_fn(|c| mix(min[c], max[c], rgb[c])))
                })
            }
            Body::Shaped { shaper, lut } => {
                let min = shaper.domain().lo();
                let max = shaper.domain().hi();
                Self::grid(usize::from(lut.size()).clamp(33, 65), min, max, |rgb| {
                    parsed.eval(
                        std::array::from_fn(|c| mix(min[c], max[c], rgb[c])),
                        Interp::Trilinear,
                    )
                })
            }
        })
    }

    pub(crate) fn grid(
        size: usize,
        min: [f32; 3],
        max: [f32; 3],
        mut f: impl FnMut([f32; 3]) -> [f32; 3],
    ) -> Self {
        let mut samples = Vec::with_capacity(size.pow(3));
        let scale = (size - 1) as f32;
        for b in 0..size {
            for g in 0..size {
                for r in 0..size {
                    samples.push(f([r as f32 / scale, g as f32 / scale, b as f32 / scale]));
                }
            }
        }
        Self {
            size,
            min,
            max,
            samples,
        }
    }

    pub fn adobe(text: &str, amount: f32, size: usize) -> Result<Self> {
        ensure!(
            amount.is_finite() && (0. ..=2.).contains(&amount),
            "unsupported RGBTableAmount {amount}"
        );
        let bytes = decode85(text)?;
        let mut bytes = Cursor::new(bytes);
        let length = u32::from_le_bytes(read(&mut bytes)?) as usize;
        ensure!(
            (16..=2_000_000).contains(&length),
            "invalid Adobe RGB table length"
        );
        let mut raw = Vec::with_capacity(length);
        ZlibDecoder::new(bytes)
            .take(length as u64 + 1)
            .read_to_end(&mut raw)?;
        ensure!(raw.len() == length, "Adobe RGB table length mismatch");
        let mut raw = Cursor::new(raw);
        let mut word = || read(&mut raw).map(u32::from_le_bytes);
        ensure!(
            word()? == 1 && word()? == 1 && word()? == 3,
            "expected an Adobe RGB version 1 3D table"
        );
        let n = word()? as usize;
        ensure!(
            (2..=64).contains(&n),
            "unsupported Adobe RGB table grid size {n}"
        );

        let mut samples = Vec::with_capacity(n.pow(3));
        for r in 0..n {
            for g in 0..n {
                for b in 0..n {
                    let mut rgb = [0.; 3];
                    for (channel, i) in [r, g, b].into_iter().enumerate() {
                        let identity = ((i * 65535 + (n >> 1)) / (n - 1)) as u16;
                        let delta = u16::from_le_bytes(read(&mut raw)?);
                        rgb[channel] = delta.wrapping_add(identity) as f32 / 65535.;
                    }
                    samples.push(rgb);
                }
            }
        }
        let mut word = || read(&mut raw).map(u32::from_le_bytes);
        let primaries = word()? as usize;
        let gamma = word()?;
        let gamut = word()?;
        ensure!(
            primaries < MATRICES.len() && gamma <= 4 && gamut <= 1,
            "unsupported Adobe RGB color encoding"
        );
        let minimum = f64::from_le_bytes(read(&mut raw)?);
        let maximum = f64::from_le_bytes(read(&mut raw)?);
        ensure!(
            minimum.is_finite() && maximum.is_finite() && minimum <= maximum,
            "invalid RGB table amount range"
        );
        let amount = (amount as f64).clamp(minimum, maximum) as f32;
        let (to_source, to_srgb) = MATRICES[primaries];
        Ok(Self::grid(size, [0.; 3], [1.; 3], |rgb| {
            let linear = rgb.map(srgb_decode);
            let source = transform(to_source, linear);
            let encoded = source.map(|x| encode(x.clamp(0., 1.), gamma));
            let scaled = encoded.map(|x| x * (n - 1) as f32);
            let low = scaled.map(|x| x.floor() as usize);
            let high = low.map(|x| (x + 1).min(n - 1));
            let f = scaled.map(f32::fract);
            let sample = |r: usize, g: usize, b: usize| samples[(r * n + g) * n + b];
            let interpolate =
                |c: usize, r, g| mix(sample(r, g, low[2])[c], sample(r, g, high[2])[c], f[2]);
            let mapped = std::array::from_fn(|c| {
                let first = mix(
                    interpolate(c, low[0], low[1]),
                    interpolate(c, low[0], high[1]),
                    f[1],
                );
                let second = mix(
                    interpolate(c, high[0], low[1]),
                    interpolate(c, high[0], high[1]),
                    f[1],
                );
                let graded = mix(encoded[c], mix(first, second, f[0]), amount).clamp(0., 1.);
                let residual = if gamut == 1 {
                    source[c] - source[c].clamp(0., 1.)
                } else {
                    0.
                };
                decode(graded, gamma) + residual
            });
            transform(to_srgb, mapped).map(|x| encode(x.clamp(0., 1.), 1))
        }))
    }
}

fn read<const N: usize>(reader: &mut impl Read) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

const ALPHABET: &[u8] =
    b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.-:+=^!/*?`'|()[]{}@%$#";

fn decode85(text: &str) -> Result<Vec<u8>> {
    // Adobe DNG SDK dng_big_table uses little-endian digits and an XML-safe alphabet.

    let mut digits = [u8::MAX; 256];
    for (i, &ch) in ALPHABET.iter().enumerate() {
        digits[ch as usize] = i as u8;
    }
    let mut out = Vec::with_capacity(text.len() / 5 * 4 + 4);
    let mut count = 0;
    let mut value = 0u64;
    for ch in text.bytes().filter(|ch| !ch.is_ascii_whitespace()) {
        let digit = digits[ch as usize];
        ensure!(digit != u8::MAX, "invalid character in Adobe Base85");
        value += u64::from(digit) * 85u64.pow(count);
        count += 1;
        if count == 5 {
            out.extend(u32::try_from(value)?.to_le_bytes());
            count = 0;
            value = 0;
        }
    }
    ensure!(count != 1, "incomplete Adobe Base85 group");
    if count > 1 {
        out.extend(&u32::try_from(value)?.to_le_bytes()[..(count - 1) as usize]);
    }
    Ok(out)
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub(crate) fn srgb_decode(x: f32) -> f32 {
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn decode(x: f32, gamma: u32) -> f32 {
    match gamma {
        1 => srgb_decode(x),
        2 => x.powf(1.8),
        3 => x.powf(2.2),
        4 if x < 4.5 * 0.018_053_97 => x / 4.5,
        4 => ((x + 0.09929683) / 1.0992968).powf(1. / 0.45),
        _ => x,
    }
}

fn encode(x: f32, gamma: u32) -> f32 {
    match gamma {
        1 if x <= 0.0031308 => x * 12.92,
        1 => 1.055 * x.powf(1. / 2.4) - 0.055,
        2 => x.powf(1. / 1.8),
        3 => x.powf(1. / 2.2),
        4 if x < 0.018_053_97 => x * 4.5,
        4 => 1.0992968 * x.powf(0.45) - 0.09929683,
        _ => x,
    }
}

type Matrix = [[f32; 3]; 3];
fn transform(m: Matrix, rgb: [f32; 3]) -> [f32; 3] {
    m.map(|row| row[0] * rgb[0] + row[1] * rgb[1] + row[2] * rgb[2])
}

// Linear sRGB ↔ table primaries, using D65 (Bradford-adapted from D50 for ProPhoto).
const ID: Matrix = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
const MATRICES: [(Matrix, Matrix); 5] = [
    (ID, ID),
    (
        [
            [0.7151256, 0.2848744, 0.],
            [0., 1., 0.],
            [0., 0.04116195, 0.95883805],
        ],
        [
            [1.3983557, -0.39835574, 0.],
            [0., 1., 0.],
            [0., -0.04292899, 1.042929],
        ],
    ),
    (
        [
            [0.52928954, 0.33011767, 0.14059277],
            [0.09835972, 0.8734767, 0.0281636],
            [0.01687612, 0.11765874, 0.86546516],
        ],
        [
            [2.0343025, -0.72750914, -0.30679333],
            [-0.22880092, 1.2317147, -0.00291377],
            [-0.00856268, -0.15326379, 1.1618265],
        ],
    ),
    (
        [
            [0.822462, 0.17753804, 0.],
            [0.0331942, 0.9668058, 0.],
            [0.01708263, 0.07239744, 0.9105199],
        ],
        [
            [1.2249402, -0.22494018, 0.],
            [-0.04205695, 1.0420569, 0.],
            [-0.01963755, -0.07863604, 1.0982736],
        ],
    ),
    (
        [
            [0.6274039, 0.32928303, 0.04331307],
            [0.06909729, 0.9195404, 0.01136232],
            [0.01639144, 0.08801331, 0.89559525],
        ],
        [
            [1.660491, -0.5876411, -0.07284986],
            [-0.12455048, 1.1329, -0.00834942],
            [-0.01815076, -0.1005789, 1.1187297],
        ],
    ),
];

impl Lut {
    pub fn unit(size: usize, f: impl FnMut([f32; 3]) -> [f32; 3]) -> Self {
        Self::grid(size, [0.; 3], [1.; 3], f)
    }

    pub fn sample(&self, rgb: [f32; 3]) -> [f32; 3] {
        let n = self.size;
        let x: [f32; 3] = std::array::from_fn(|c| {
            ((rgb[c] - self.min[c]) / (self.max[c] - self.min[c])).clamp(0., 1.) * (n - 1) as f32
        });
        let lo = x.map(|v| v as usize);
        let hi = lo.map(|i| (i + 1).min(n - 1));
        let f = x.map(f32::fract);
        let row = |g: usize, b: usize| {
            let at = |r: usize| self.samples[(b * n + g) * n + r];
            let a = at(lo[0]);
            let z = at(hi[0]);
            std::array::from_fn::<_, 3, _>(|c| mix(a[c], z[c], f[0]))
        };
        let a = row(lo[1], lo[2]);
        let b = row(hi[1], lo[2]);
        let c = row(lo[1], hi[2]);
        let d = row(hi[1], hi[2]);
        std::array::from_fn(|i| mix(mix(a[i], b[i], f[1]), mix(c[i], d[i], f[1]), f[2]))
    }

    pub fn normalized(&self, size: usize) -> Self {
        if self.size == size && self.min == [0.; 3] && self.max == [1.; 3] {
            self.clone()
        } else {
            Self::unit(size, |rgb| self.sample(rgb))
        }
    }

    pub fn adobe_encoded(&self, size: usize) -> Result<(String, String)> {
        use std::io::Write;
        let lut = self.normalized(size);
        let mut raw = Vec::with_capacity(44 + size.pow(3) * 6);
        for x in [1u32, 1, 3, size as u32] {
            raw.extend(x.to_le_bytes());
        }
        for r in 0..size {
            for g in 0..size {
                for b in 0..size {
                    for (c, i) in [r, g, b].into_iter().enumerate() {
                        let identity = ((i * 65535 + (size >> 1)) / (size - 1)) as u16;
                        let v = (lut.samples[(b * size + g) * size + r][c].clamp(0., 1.) * 65535.)
                            .round() as u16;
                        raw.extend(v.wrapping_sub(identity).to_le_bytes());
                    }
                }
            }
        }
        // sRGB primaries, sRGB transfer, gamut clip, amount range, flags.
        for x in [0u32, 1, 0] {
            raw.extend(x.to_le_bytes());
        }
        raw.extend(0f64.to_le_bytes());
        raw.extend(2f64.to_le_bytes());
        // Adobe's fingerprint uses the byte stream without the optional zero flags field.
        let fingerprint = format!("{:X}", md5::compute(&raw));
        let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        zlib.write_all(&raw)?;
        let mut bytes = (raw.len() as u32).to_le_bytes().to_vec();
        bytes.extend(zlib.finish()?);
        let mut encoded = String::new();
        for group in bytes.chunks(4) {
            let mut word = [0; 4];
            word[..group.len()].copy_from_slice(group);
            let mut value = u32::from_le_bytes(word);
            for _ in 0..group.len() + 1 {
                encoded.push(ALPHABET[(value % 85) as usize] as char);
                value /= 85;
            }
        }
        Ok((fingerprint, encoded))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_dimensional_channels_use_their_own_input() {
        let lut = Lut::cube("LUT_1D_SIZE 2\n0 0 1\n1 1 0\n").unwrap();
        assert_eq!(lut.samples[1], [1., 0., 1.]);
        assert_eq!(lut.samples[4], [0., 0., 0.]);
    }

    #[test]
    fn parses_adobe_little_endian_digits() {
        assert_eq!(decode85("10000 01").unwrap(), [1, 0, 0, 0, 85]);
        assert!(decode85("<").is_err());
    }
}
