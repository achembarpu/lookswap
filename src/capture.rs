use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use roxmltree::Document;
use serde_json::json;
use zip::ZipArchive;

use crate::{
    Look, blank, file_name,
    formats::xml,
    icc,
    lut::Lut,
    storage::{Input, Output, ReadSeek},
};

pub type Pack<'a> = ZipArchive<Box<dyn ReadSeek + 'a>>;

pub fn open<'a>(input: &'a impl Input, path: &Path) -> Result<Pack<'a>> {
    Ok(ZipArchive::new(input.open(path)?)?)
}

pub fn style(fields: &str, fallback: &str) -> Result<(String, BTreeMap<String, String>)> {
    let doc = Document::parse(fields.trim_start_matches('\u{feff}'))?;
    ensure!(
        doc.root_element().has_tag_name("SL"),
        "expected a Capture One style"
    );
    let values: BTreeMap<_, _> = doc
        .root_element()
        .children()
        .filter(|node| node.has_tag_name("E"))
        .filter_map(|node| {
            Some((
                node.attribute("K")?.to_owned(),
                node.attribute("V")?.to_owned(),
            ))
        })
        .collect();
    let name = values
        .get("Name")
        .filter(|n| !n.is_empty())
        .map_or(fallback, String::as_str)
        .to_owned();
    Ok((name, values))
}

pub fn entry(pack: &mut Pack<'_>, name: &str, limit: u64) -> Result<Vec<u8>> {
    let mut entry = pack.by_name(name)?;
    ensure!(entry.size() <= limit, "Capture One ZIP entry is too large");
    let mut data = Vec::new();
    (&mut entry).take(limit + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= limit,
        "Capture One ZIP entry is too large"
    );
    Ok(data)
}

fn profile_name(values: &BTreeMap<String, String>) -> Result<&str> {
    let profile = values.get("ICCProfile").context("style has no ICC look")?;
    ensure!(
        !profile.contains(['/', '\\', ':'])
            && (profile.to_lowercase().ends_with(".icc")
                || profile.to_lowercase().ends_with(".icm")),
        "invalid ICC profile reference"
    );
    Ok(profile)
}

pub fn packed(pack: &mut Pack<'_>, key: &str, size: usize) -> Result<Look> {
    let text = String::from_utf8(entry(pack, key, 2_000_000)?)?;
    let (_, values) = style(&text, key)?;
    let profile = profile_name(&values)?;
    let local = key
        .rsplit_once('/')
        .map_or_else(|| profile.to_owned(), |(dir, _)| format!("{dir}/{profile}"));
    let data = entry(pack, &format!("{key}.{profile}"), 32_000_000)
        .or_else(|_| entry(pack, &local, 32_000_000))
        .with_context(|| format!("could not find ICC sidecar {profile}"))?;
    from_style(&data, &values, size)
}

pub fn standalone(input: &impl Input, path: &Path, size: usize) -> Result<Look> {
    let text = input.text(path)?;
    let (_, values) = style(&text, file_name(path)?)?;
    let profile = profile_name(&values)?;
    let mut joined = path.as_os_str().to_os_string();
    joined.push(format!(".{profile}"));
    let data = input
        .read(Path::new(&joined))
        .or_else(|_| input.read(&path.with_file_name(profile)))
        .with_context(|| format!("could not find ICC sidecar {profile}"))?;
    from_style(&data, &values, size)
}

fn from_style(data: &[u8], values: &BTreeMap<String, String>, size: usize) -> Result<Look> {
    let value = |key| {
        values
            .get(key)
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or_default()
    };
    let highlight = value("HighlightRecovery").clamp(0., 100.) / 100.;
    let midtone = values
        .get("Midtone")
        .and_then(|t| t.split(';').nth(3))
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or_default()
        .clamp(-1., 1.);
    let mut lut = icc::decode(data, size)?;
    if highlight != 0. || midtone != 0. {
        for rgb in &mut lut.samples {
            // Rendered RGB can only approximate a curve. Sensor headroom is unavailable.
            let tone = rgb.iter().copied().fold(0., f32::max);
            let delta =
                4. * midtone * tone * (1. - tone) - 0.5 * highlight * tone.powi(4) * (1. - tone);
            *rgb = rgb.map(|v| (v + delta).clamp(0., 1.));
        }
    }
    let mut adjustments = blank();
    let grain = value("FilmGrainAmount").clamp(0., 100.) / 100.;
    if grain > 0. {
        adjustments[1]["g"] = json!([1,{"E":1,"V":1,"i":grain,"s":value("FilmGrainGranularity").clamp(0.,100.)/100.}]);
    }
    let known = [
        "ICCProfile",
        "Name",
        "UUID",
        "StyleSource",
        "HighlightRecovery",
        "Midtone",
        "FilmGrainAmount",
        "FilmGrainGranularity",
        "FilmGrainType",
        "FilmGrainDensity",
        "UsmAmount",
    ];
    let mut notes = Vec::new();
    if icc::is_camera_profile(data) {
        notes.push("camera ICC sampled directly on rendered RGB; Capture One RAW calibration and base curve are unavailable".into());
    }
    if highlight != 0. || midtone != 0. {
        notes.push(
            "Capture One highlight recovery and midtone intensity approximated on rendered RGB"
                .into(),
        );
    }
    if grain > 0. {
        notes.push("Film grain has a Photomator approximation; Capture One grain type and density are application-specific".into());
    }
    if value("UsmAmount") != 0. {
        notes.push("omitted Capture One sharpening".into());
    }
    if values.get("Midtone").is_some_and(|v| {
        v.split(';')
            .take(3)
            .any(|s| s.parse::<f32>().is_ok_and(|f| f != 0.))
    }) {
        notes.push("omitted Capture One midtone color offsets".into());
    }
    let extras = values
        .keys()
        .filter(|k| !known.contains(&k.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    if !extras.is_empty() {
        notes.push(format!(
            "omitted Capture One settings: {}",
            extras.join(", ")
        ));
    }
    Ok(Look {
        lut: Some(lut),
        adjustments,
        notes,
    })
}

pub fn write_style(
    zip: &mut impl Output,
    folder: &str,
    stem: &str,
    title: &str,
    lut: &Lut,
    size: usize,
) -> Result<()> {
    let style = format!("{folder}/{stem}.costyle");
    let profile = format!("{stem}.icc");
    let icc = icc::encode(lut, size, title)?;
    let id = uuid::Uuid::new_v4().to_string().to_uppercase();
    let document = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<SL Engine="1100">
<E K="ICCProfile" V="{}"/>
<E K="Name" V="{}"/>
<E K="UUID" V="{{{id}}}"/>
<E K="StyleSource" V="Styles"/>
</SL>
"#,
        xml(&profile),
        xml(title)
    );
    zip.write(Path::new(&style), |out| {
        Ok(out.write_all(document.as_bytes())?)
    })?;
    zip.write(Path::new(&format!("{style}.{profile}")), |out| {
        Ok(out.write_all(&icc)?)
    })?;
    Ok(())
}
