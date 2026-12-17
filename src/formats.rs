use std::io::Write;

use anyhow::{Context, Result, ensure};
use image::{ImageEncoder, codecs::png::PngEncoder};

use crate::{icc, lut::Lut};

pub fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn read_spi(text: &str) -> Result<Lut> {
    let mut lines = text
        .lines()
        .map(|s| s.split('#').next().unwrap().trim())
        .filter(|s| !s.is_empty());
    ensure!(
        lines.next().is_some_and(|s| s == "SPILUT 1.0"),
        "expected SPI3D version 1.0"
    );
    let parse = |s: &str| {
        s.split_whitespace()
            .map(str::parse::<usize>)
            .collect::<Result<Vec<_>, _>>()
    };
    ensure!(
        parse(lines.next().context("missing channel declaration")?)? == [3, 3],
        "expected RGB SPI3D"
    );
    let dimensions = parse(lines.next().context("missing grid size")?)?;
    let n = *dimensions.first().context("empty grid size")?;
    ensure!(
        (2..=128).contains(&n) && dimensions == [n, n, n],
        "expected a cubic SPI3D grid"
    );
    let mut samples = vec![None; n.pow(3)];
    for line in lines {
        let fields: Vec<_> = line.split_whitespace().collect();
        ensure!(fields.len() == 6, "malformed SPI3D row");
        let [r, g, b] = [
            fields[0].parse::<usize>()?,
            fields[1].parse()?,
            fields[2].parse()?,
        ];
        ensure!(r < n && g < n && b < n, "SPI3D coordinate out of range");
        let rgb = [
            fields[3].parse::<f32>()?,
            fields[4].parse()?,
            fields[5].parse()?,
        ];
        let index = (b * n + g) * n + r;
        ensure!(
            samples[index].is_none() && rgb.iter().all(|x| x.is_finite()),
            "duplicate or invalid SPI3D sample"
        );
        samples[index] = Some(rgb);
    }
    let samples = samples
        .into_iter()
        .collect::<Option<_>>()
        .context("incomplete SPI3D grid")?;
    Ok(Lut {
        size: n,
        min: [0.; 3],
        max: [1.; 3],
        samples,
    })
}

pub fn read_hald(mut input: impl std::io::BufRead + std::io::Seek) -> Result<Lut> {
    let image = image::ImageReader::with_format(&mut input, image::ImageFormat::Png);
    let (w, h) = image.into_dimensions()?;
    let level = (2..=11)
        .find(|i| u32::pow(*i, 3) == w && w == h)
        .context("expected a square Hald CLUT PNG (2–11)")?;
    input.rewind()?;
    let samples = image::ImageReader::with_format(input, image::ImageFormat::Png)
        .decode()?
        .into_rgb16()
        .pixels()
        .map(|rgb| rgb.0.map(|v| v as f32 / 65535.))
        .collect();
    Ok(Lut {
        size: (level * level) as usize,
        min: [0.; 3],
        max: [1.; 3],
        samples,
    })
}

pub fn write(
    mut out: impl Write,
    lut: &Lut,
    name: &str,
    format: crate::Format,
    size: usize,
) -> Result<()> {
    use crate::Format::*;
    match format {
        Icc => out.write_all(&icc::encode(lut, size, name)?)?,
        Hald => {
            let level = (size as f64).sqrt().round().clamp(2., 8.) as usize;
            let lut = lut.normalized(level * level);
            let pixels: Vec<u8> = lut
                .samples
                .into_iter()
                .flatten()
                .flat_map(|v| ((v.clamp(0., 1.) * 65535.).round() as u16).to_ne_bytes())
                .collect();
            let side = level.pow(3) as u32;
            PngEncoder::new(out).write_image(
                &pixels,
                side,
                side,
                image::ExtendedColorType::Rgb16,
            )?;
        }
        Xmp => {
            let (id, data) = lut.adobe_encoded(size.min(32))?;
            let uuid = uuid::Uuid::new_v4().simple().to_string().to_uppercase();
            let name = xml(name);
            out.write_all(
                format!(
                    r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<rdf:Description rdf:about="" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
 crs:PresetType="Look" crs:UUID="{uuid}" crs:SupportsAmount="True"
 crs:SupportsColor="True" crs:SupportsMonochrome="True" crs:SupportsNormalDynamicRange="True"
 crs:SupportsHighDynamicRange="True" crs:SupportsSceneReferred="True" crs:SupportsOutputReferred="True"
 crs:Version="10.3" crs:ProcessVersion="10.0" crs:HasSettings="True"
 crs:RGBTable="{id}" crs:RGBTableAmount="1" crs:Table_{id}="{data}">
<crs:Name><rdf:Alt><rdf:li xml:lang="x-default">{name}</rdf:li></rdf:Alt></crs:Name>
<crs:Group><rdf:Alt><rdf:li xml:lang="x-default">Converted Looks</rdf:li></rdf:Alt></crs:Group>
</rdf:Description></rdf:RDF></x:xmpmeta>
"#
                ).as_bytes(),
            )?;
        }
        ThreeDl => {
            let n = if size < 25 {
                17usize
            } else if size < 49 {
                33
            } else {
                65
            };
            let lut = lut.normalized(n);
            writeln!(out, "3DMESH\nMesh {} 12", (n - 1).ilog2())?;
            for i in 0..n {
                write!(
                    out,
                    "{}{}",
                    (i * 1023 + (n - 1) / 2) / (n - 1),
                    if i + 1 == n { "\n" } else { " " }
                )?;
            }
            for r in 0..n {
                for g in 0..n {
                    for b in 0..n {
                        let [r, g, b] = lut.samples[(b * n + g) * n + r]
                            .map(|v| (v.clamp(0., 1.) * 4095.).round() as u16);
                        writeln!(out, "{r} {g} {b}")?;
                    }
                }
            }
            writeln!(out, "LUT8\ngamma 1.0")?;
            out.flush()?;
        }
        Cube | Spi3d => {
            if format == Cube {
                let title = name.replace(['"', '\n', '\r'], " ");
                writeln!(
                    out,
                    "TITLE \"{title}\"\nLUT_3D_SIZE {}\nDOMAIN_MIN {} {} {}\nDOMAIN_MAX {} {} {}",
                    lut.size,
                    lut.min[0],
                    lut.min[1],
                    lut.min[2],
                    lut.max[0],
                    lut.max[1],
                    lut.max[2]
                )?;
                for [r, g, b] in &lut.samples {
                    writeln!(out, "{r} {g} {b}")?;
                }
            } else {
                let lut = lut.normalized(lut.size);
                let n = lut.size;
                writeln!(out, "SPILUT 1.0\n3 3\n{n} {n} {n}")?;
                for (i, [r, g, b]) in lut.samples.iter().enumerate() {
                    writeln!(out, "{} {} {} {r} {g} {b}", i % n, (i / n) % n, i / (n * n))?;
                }
            }
            out.flush()?;
        }
        Photomator | CaptureOne => unreachable!("collection format"),
    }
    Ok(())
}

pub fn read_3dl(text: &str, size: usize) -> Result<Lut> {
    let mut samples = Vec::new();
    let mut shaper = Vec::new();
    let mut mesh = None;
    for line in text.lines() {
        let line = line.split('#').next().unwrap().trim();
        if line.is_empty() || line.eq_ignore_ascii_case("3DMESH") {
            continue;
        }
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields[0].eq_ignore_ascii_case("mesh") {
            ensure!(
                fields.len() == 3 && mesh.is_none(),
                "invalid 3DL Mesh header"
            );
            let exponent: usize = fields[1].parse()?;
            let bits: u32 = fields[2].parse()?;
            ensure!(
                (1..=6).contains(&exponent) && (8..=16).contains(&bits),
                "unsupported 3DL Mesh precision"
            );
            mesh = Some(((1usize << exponent) + 1, bits));
        } else if fields[0].eq_ignore_ascii_case("gamma")
            || fields[0].to_ascii_lowercase().starts_with("lut")
        {
            continue;
        } else if fields.len() == 3 {
            ensure!(
                samples.len() < 128usize.pow(3),
                "3DL grid exceeds 128 samples per channel"
            );
            samples.push([
                fields[0].parse::<u16>()?,
                fields[1].parse()?,
                fields[2].parse()?,
            ]);
        } else {
            ensure!(
                fields.len() > 3 && fields.len() <= 65_536 && shaper.is_empty(),
                "invalid 3DL shaper"
            );
            shaper = fields
                .into_iter()
                .map(str::parse::<u16>)
                .collect::<Result<_, _>>()?;
        }
    }
    let n = (2..=128usize)
        .find(|n| n.pow(3) == samples.len())
        .context("3DL must contain a complete 3D grid")?;
    let inferred = |peak: u16| {
        [8, 10, 12, 14, 16]
            .into_iter()
            .find(|&bits| u32::from(peak) < (1u32 << (bits + 1)))
            .unwrap_or(16)
    };
    let bits = if let Some((declared, bits)) = mesh {
        ensure!(
            declared == n,
            "3DL Mesh grid does not match the sample count"
        );
        bits
    } else {
        inferred(samples.iter().flatten().copied().max().unwrap_or_default())
    };
    let max = ((1u32 << bits) - 1) as f32;
    ensure!(
        samples.iter().flatten().all(|&v| f32::from(v) <= max),
        "3DL value exceeds the declared precision"
    );
    let samples = (0..n)
        .flat_map(|b| (0..n).flat_map(move |g| (0..n).map(move |r| (r * n + g) * n + b)))
        .map(|index| samples[index].map(|v| f32::from(v) / max))
        .collect();
    let lut = Lut {
        size: n,
        min: [0.; 3],
        max: [1.; 3],
        samples,
    };
    if shaper.is_empty() {
        return Ok(lut);
    }
    let peak = shaper.iter().copied().max().unwrap_or_default();
    let max = ((1u32 << inferred(peak)) - 1) as f32;
    let end = (shaper.len() - 1) as f32;
    if shaper
        .iter()
        .enumerate()
        .all(|(i, &v)| (f32::from(v) - i as f32 * max / end).abs() < 2.)
    {
        return Ok(lut);
    }
    Ok(Lut::unit(size, |rgb| {
        lut.sample(rgb.map(|v| {
            let p = v * end;
            let lo = p as usize;
            let a = f32::from(shaper[lo]);
            let b = f32::from(shaper[(lo + 1).min(shaper.len() - 1)]);
            (a + (b - a) * p.fract()) / max
        }))
    }))
}
