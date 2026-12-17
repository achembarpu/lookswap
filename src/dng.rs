use anyhow::{Context, Result, ensure};

/// Extract a UTF-8 XMP packet from DNG's primary TIFF directory.
pub(crate) fn xmp(bytes: &[u8]) -> Result<&str> {
    let header = bytes.get(..8).context("invalid DNG header")?;
    let little_endian = match &header[..2] {
        b"II" => true,
        b"MM" => false,
        _ => anyhow::bail!("invalid DNG byte order"),
    };
    let u16 = |data: &[u8]| {
        let data = data.try_into().unwrap();
        if little_endian {
            u16::from_le_bytes(data)
        } else {
            u16::from_be_bytes(data)
        }
    };
    let u32 = |data: &[u8]| {
        let data = data.try_into().unwrap();
        if little_endian {
            u32::from_le_bytes(data)
        } else {
            u32::from_be_bytes(data)
        }
    };
    ensure!(u16(&header[2..4]) == 42, "unsupported DNG header");
    let offset = u32(&header[4..8]) as usize;
    let directory = bytes
        .get(offset..)
        .filter(|data| offset >= 8 && data.len() >= 2)
        .context("invalid DNG directory offset")?;
    let length = usize::from(u16(&directory[..2])) * 12;
    let entries = directory
        .get(2..2 + length)
        .context("truncated DNG directory")?;
    let entry = entries
        .chunks_exact(12)
        .find(|entry| u16(&entry[..2]) == 700)
        .context("DNG has no embedded XMP. Add a DNG with Lightroom edits or its XMP sidecar.")?;
    ensure!(
        matches!(u16(&entry[2..4]), 1 | 7),
        "invalid DNG XMP tag type"
    );
    let count = u32(&entry[4..8]) as usize;
    let data = if count <= 4 {
        &entry[8..8 + count]
    } else {
        let offset = u32(&entry[8..12]) as usize;
        bytes
            .get(offset..)
            .and_then(|tail| tail.get(..count))
            .context("invalid DNG XMP offset or length")?
    };
    let xml = std::str::from_utf8(data)
        .context("DNG XMP is not UTF-8")?
        .trim_end_matches('\0');
    ensure!(!xml.trim().is_empty(), "DNG XMP packet is empty");
    Ok(xml)
}
