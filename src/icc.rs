use anyhow::{Result, ensure};
use lcms2::{
    ColorSpaceSignature, GlobalContext, Intent, PixelFormat, Profile, ProfileClassSignature,
    Transform,
};

use crate::lut::Lut;

pub fn decode(bytes: &[u8], size: usize) -> Result<Lut> {
    let source = Profile::new_icc(bytes)?;
    ensure!(
        source.color_space() == ColorSpaceSignature::RgbData,
        "expected an RGB ICC profile"
    );
    let srgb = Profile::new_srgb();
    let mut lut = Lut::unit(size, |rgb| rgb);
    let mut output = vec![[0.0f32; 3]; lut.samples.len()];
    let transform: Transform<[f32; 3], [f32; 3]> = Transform::new(
        &source,
        PixelFormat::RGB_FLT,
        &srgb,
        PixelFormat::RGB_FLT,
        source.header_rendering_intent(),
    )?;
    transform.transform_pixels(&lut.samples, &mut output);
    ensure!(
        output.iter().flatten().all(|v| v.is_finite()),
        "ICC transform produced non-finite colors"
    );
    lut.samples = output
        .into_iter()
        .map(|rgb| rgb.map(|v| v.clamp(0., 1.)))
        .collect();
    Ok(lut)
}

pub fn is_camera_profile(bytes: &[u8]) -> bool {
    Profile::new_icc(bytes).is_ok_and(|p| p.device_class() == ProfileClassSignature::InputClass)
        && !bytes.get(128..).is_some_and(|tags| {
            let Some((count, tags)) = tags.split_first_chunk::<4>() else {
                return false;
            };
            let count = u32::from_be_bytes(*count);
            tags.as_chunks::<12>()
                .0
                .iter()
                .take(count as usize)
                .any(|tag| &tag[..4] == b"rTRC")
        })
}

pub fn encode(lut: &Lut, size: usize, name: &str) -> Result<Vec<u8>> {
    let lut = lut.normalized(size.clamp(2, 65));
    let n = lut.size;
    let srgb = Profile::new_srgb();
    let lab = Profile::new_lab2_context(GlobalContext::new(), lcms2::CIExyY::d50())?;
    let t: Transform<[f32; 3], [u16; 3]> = Transform::new(
        &srgb,
        PixelFormat::RGB_FLT,
        &lab,
        PixelFormat::LabV2_16,
        Intent::RelativeColorimetric,
    )?;
    let input: Vec<_> = (0..n)
        .flat_map(|r| (0..n).flat_map(move |g| (0..n).map(move |b| (b * n + g) * n + r)))
        .map(|i| lut.samples[i].map(|v| v.clamp(0., 1.)))
        .collect();
    let mut output = vec![[0u16; 3]; input.len()];
    t.transform_pixels(&input, &mut output);

    // ICC v2 lut16Type: identity matrix and shapers around the RGB → Lab CLUT.
    let mut table = b"mft2\0\0\0\0".to_vec();
    table.extend([3, 3, n as u8, 0]);
    for i in 0..9 {
        table.extend((if i % 4 == 0 { 65536u32 } else { 0 }).to_be_bytes());
    }
    table.extend([0, 2, 0, 2]);
    for _ in 0..3 {
        table.extend([0, 0, 255, 255]);
    }
    for value in output.into_iter().flatten() {
        table.extend(value.to_be_bytes());
    }
    for _ in 0..3 {
        table.extend([0, 0, 255, 255]);
    }

    let mut description = b"desc\0\0\0\0".to_vec();
    let ascii: Vec<_> = name
        .chars()
        .map(|v| {
            if v.is_ascii_graphic() || v == ' ' {
                v as u8
            } else {
                b'_'
            }
        })
        .collect();
    description.extend(((ascii.len() + 1) as u32).to_be_bytes());
    description.extend(ascii);
    description.resize(description.len() + 1 + 4 + 4 + 2 + 1 + 67, 0);
    let mut white = b"XYZ \0\0\0\0".to_vec();
    for x in [0x0000f6d6u32, 0x00010000, 0x0000d32d] {
        white.extend(x.to_be_bytes());
    }
    let tags = [
        (b"desc", description),
        (
            b"cprt",
            b"text\0\0\0\0Generated from a color look\0".to_vec(),
        ),
        (b"wtpt", white),
        (b"A2B0", table),
    ];
    let mut result = srgb.icc()?[..128].to_vec();
    result[8..12].copy_from_slice(&[2, 0x10, 0, 0]);
    result[12..24].copy_from_slice(b"scnrRGB Lab ");
    result[64..68].copy_from_slice(&1u32.to_be_bytes());
    result[84..128].fill(0);
    result.extend((tags.len() as u32).to_be_bytes());
    result.resize(132 + tags.len() * 12, 0);
    for (i, (tag, data)) in tags.into_iter().enumerate() {
        let start = 132 + i * 12;
        let offset = result.len() as u32;
        result[start..start + 4].copy_from_slice(tag);
        result[start + 4..start + 8].copy_from_slice(&offset.to_be_bytes());
        result[start + 8..start + 12].copy_from_slice(&(data.len() as u32).to_be_bytes());
        result.extend(data);
        result.resize(result.len().next_multiple_of(4), 0);
    }
    let length = result.len() as u32;
    result[..4].copy_from_slice(&length.to_be_bytes());
    Profile::new_icc(&result)?;
    Ok(result)
}
