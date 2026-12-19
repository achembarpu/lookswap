#[cfg(any(not(target_family = "wasm"), target_os = "wasi"))]
mod archive;
#[cfg(target_os = "wasi")]
mod browser;
mod capture;
mod develop;
mod dng;
mod formats;
mod icc;
#[cfg(not(target_family = "wasm"))]
pub mod import;
mod lut;
mod storage;

use std::collections::{BTreeMap, BTreeSet};
#[cfg(not(target_family = "wasm"))]
use std::fs;
use std::io::{BufReader, Cursor};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use develop::Settings;
use lut::Lut;
use plist::{Dictionary, Value as Plist};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use storage::{Input, Output};

const VERSION: i64 = 3126;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Photomator,
    Cube,
    Xmp,
    Spi3d,
    ThreeDl,
    Hald,
    Icc,
    CaptureOne,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Photomator => "adjustments",
            Self::Cube => "cube",
            Self::Xmp => "xmp",
            Self::Spi3d => "spi3d",
            Self::ThreeDl => "3dl",
            Self::Hald => "png",
            Self::Icc => "icc",
            Self::CaptureOne => "costylepack",
        }
    }

    pub fn collection(self) -> bool {
        matches!(self, Self::Photomator | Self::CaptureOne)
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        use clap::ValueEnum;
        Self::value_variants()
            .iter()
            .copied()
            .find(|f| f.extension() == extension(path))
    }
}

#[derive(Default, Debug, Serialize)]
pub struct Report {
    pub converted: usize,
    pub notes: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub source: PathBuf,
    pub name: String,
    pub group: Option<String>,
    pub key: Option<String>,
}

#[derive(Default, Serialize)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    pub errors: Vec<String>,
}

struct Look {
    lut: Option<Lut>,
    adjustments: Value,
    notes: Vec<String>,
}

fn blank() -> Value {
    json!([3, {"e":0,"csr":0,"in":1,"u":1,"av":1,"li":false}])
}

fn id() -> String {
    Uuid::new_v4().to_string().to_uppercase()
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn supported(path: &Path) -> bool {
    matches!(
        extension(path).as_str(),
        "cube"
            | "xmp"
            | "lrtemplate"
            | "dng"
            | "costyle"
            | "costylepack"
            | "spi3d"
            | "3dl"
            | "icc"
            | "icm"
            | "png"
            | "adjustments"
    )
}

fn file_name(path: &Path) -> Result<&str> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .context("expected a UTF-8 preset name")
}

#[cfg(not(target_family = "wasm"))]
fn files(path: &Path, out: &mut BTreeSet<PathBuf>) -> Result<()> {
    let kind = path.symlink_metadata()?.file_type();
    if kind.is_symlink() {
        return Ok(());
    }
    if kind.is_dir() && extension(path) != "adjustments" {
        for entry in path.read_dir()? {
            let child = entry?.path();
            if !child
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .starts_with('.')
            {
                files(&child, out)?;
            }
        }
    } else if supported(path) && (kind.is_file() || extension(path) == "adjustments") {
        out.insert(path.to_owned());
    }
    Ok(())
}

#[cfg(not(target_family = "wasm"))]
pub fn catalog(inputs: &[PathBuf]) -> Catalog {
    let mut result = Catalog::default();
    let mut paths = BTreeSet::new();
    for input in inputs {
        if !input.is_dir() && !supported(input) {
            result
                .errors
                .push(format!("{}: unsupported format", input.display()));
        } else if let Err(error) = files(input, &mut paths) {
            result
                .errors
                .push(format!("{}: {error:#}", input.display()));
        }
    }
    for path in paths {
        if let Err(error) = list(&storage::Disk, &path, &mut result) {
            result.errors.push(format!("{}: {error:#}", path.display()));
        }
    }
    result
}

fn valid_id(id: &str) -> Result<&str> {
    Uuid::parse_str(id).context("invalid Photomator UUID")?;
    Ok(id)
}

fn list(input: &impl Input, path: &Path, catalog: &mut Catalog) -> Result<()> {
    let name = file_name(path)?;
    let make = |name: String, group, key| Entry {
        source: path.into(),
        name,
        group,
        key,
    };
    match extension(path).as_str() {
        "costylepack" => {
            let mut pack = capture::open(input, path)?;
            let mut keys: Vec<_> = pack
                .file_names()
                .filter(|n| {
                    n.to_ascii_lowercase().ends_with(".costyle") && !n.starts_with("__MACOSX/")
                })
                .map(str::to_owned)
                .collect();
            keys.sort_unstable();
            ensure!(!keys.is_empty(), "no Capture One styles in archive");
            for key in keys {
                let title = capture::entry(&mut pack, &key, 2_000_000).and_then(|data| {
                    Ok(capture::style(std::str::from_utf8(&data)?, file_name(Path::new(&key))?)?.0)
                });
                match title {
                    Ok(title) => {
                        let group = key.rsplit_once('/').map_or(name, |(p, _)| p);
                        let group = group
                            .split('/')
                            .skip_while(|part| *part == name)
                            .collect::<Vec<_>>()
                            .join(" · ");
                        catalog.entries.push(make(
                            title,
                            Some(if group.is_empty() { name.into() } else { group }),
                            Some(key),
                        ));
                    }
                    Err(error) => catalog.errors.push(format!("{key}: {error:#}")),
                }
            }
        }
        "adjustments" => {
            let info = read_plist(input, &path.join("Adjustments-LibraryInfo.plist"))?;
            let groups = info
                .as_dictionary()
                .and_then(|d| d.get("collections-list"))
                .and_then(Plist::as_array)
                .context("missing Photomator collection manifest")?;
            for group in groups {
                let group = valid_id(group.as_string().context("missing group ID")?)?;
                let record = read_plist(
                    input,
                    &path.join("collections").join(format!("{group}.plist")),
                )?;
                let record = record
                    .as_dictionary()
                    .context("invalid Photomator collection")?;
                let title = record
                    .get("meta")
                    .and_then(Plist::as_dictionary)
                    .and_then(|m| m.get("PXTKitPresetsGroupDescriptiveNameKey"))
                    .or_else(|| record.get("name"))
                    .and_then(Plist::as_string)
                    .unwrap_or(name);
                let presets = record
                    .get("presets-list")
                    .and_then(Plist::as_array)
                    .context("missing preset list")?;
                for preset in presets {
                    let key = valid_id(preset.as_string().context("invalid preset ID")?)?;
                    let record = read_preset(input, path, key)?;
                    let preset_name = record
                        .as_dictionary()
                        .and_then(|p| p.get("name"))
                        .and_then(Plist::as_string)
                        .unwrap_or(key);
                    catalog.entries.push(make(
                        preset_name.into(),
                        Some(title.into()),
                        Some(key.into()),
                    ));
                }
            }
        }
        "costyle" => {
            let title = capture::style(&input.text(path)?, name)?.0;
            catalog.entries.push(make(title, None, None));
        }
        _ => catalog.entries.push(make(name.into(), None, None)),
    }
    Ok(())
}

fn read_plist(input: &impl Input, path: &Path) -> Result<Plist> {
    Ok(Plist::from_reader(Cursor::new(input.read(path)?))?)
}

fn read_preset(input: &impl Input, path: &Path, key: &str) -> Result<Plist> {
    read_plist(
        input,
        &path
            .join("presets")
            .join(format!("{}.plist", valid_id(key)?)),
    )
}

struct Loader<'a, I> {
    input: &'a I,
    pack: Option<(PathBuf, capture::Pack<'a>)>,
}

impl<'a, I: Input> Loader<'a, I> {
    fn new(input: &'a I) -> Self {
        Self { input, pack: None }
    }

    fn load(&mut self, entry: &Entry, size: usize) -> Result<Look> {
        let input = self.input;
        let path = &entry.source;
        let ext = extension(path);
        let empty = |lut| Look {
            lut: Some(lut),
            adjustments: blank(),
            notes: Vec::new(),
        };
        match ext.as_str() {
            "cube" => return Ok(empty(Lut::cube(&input.text(path)?)?)),
            "spi3d" => return Ok(empty(formats::read_spi(&input.text(path)?)?)),
            "3dl" => return Ok(empty(formats::read_3dl(&input.text(path)?, size)?)),
            "png" => {
                return Ok(empty(formats::read_hald(BufReader::new(
                    input.open(path)?,
                ))?));
            }
            "icc" | "icm" => {
                let raw = input.read(path)?;
                let mut look = empty(icc::decode(&raw, size)?);
                if icc::is_camera_profile(&raw) {
                    look.notes
                        .push("camera ICC sampled directly on rendered RGB".into());
                }
                return Ok(look);
            }
            "costyle" => return capture::standalone(input, path, size),
            "costylepack" => {
                if !self
                    .pack
                    .as_ref()
                    .is_some_and(|(current, _)| current == path)
                {
                    self.pack = Some((path.clone(), capture::open(input, path)?));
                }
                return capture::packed(
                    &mut self.pack.as_mut().unwrap().1,
                    entry.key.as_deref().context("missing Capture One entry")?,
                    size,
                );
            }
            "adjustments" => {
                return native_input(
                    input,
                    path,
                    entry.key.as_deref().context("missing Photomator entry")?,
                );
            }
            "xmp" | "lrtemplate" | "dng" => (),
            _ => bail!("unsupported input format"),
        }
        read_develop(input, path, &ext, size)
    }
}

fn native_input(input: &impl Input, path: &Path, key: &str) -> Result<Look> {
    let record = read_preset(input, path, key)?;
    let settings = record
        .as_dictionary()
        .and_then(|d| d.get("properties"))
        .and_then(Plist::as_array)
        .and_then(|properties| {
            properties
                .iter()
                .filter_map(Plist::as_dictionary)
                .find(|p| p.get("key").and_then(Plist::as_string) == Some("ColorAdjustmentData"))
        })
        .and_then(|p| p.get("value"))
        .and_then(Plist::as_data)
        .context("preset has no color adjustment data")?;
    let adjustments: Value = serde_json::from_slice(settings)?;
    ensure!(
        adjustments[1].is_object(),
        "unsupported Photomator adjustment envelope"
    );
    let payload = &adjustments[1]["cL"][1];
    let mut notes = Vec::new();
    let lut = if enabled(payload) {
        let table = &payload["cL"][1];
        ensure!(
            table["d"].as_u64() == Some(3),
            "expected a self-contained Photomator 3D LUT"
        );
        let size = table["s"].as_u64().context("missing Photomator LUT size")? as usize;
        ensure!((2..=128).contains(&size), "invalid Photomator LUT size");
        let bytes = STANDARD.decode(
            table["D"]
                .as_str()
                .context("missing embedded Photomator LUT")?,
        )?;
        ensure!(
            bytes.len() == size.pow(3) * 12,
            "invalid Photomator LUT byte count"
        );
        let domain = |key| serde_json::from_value::<[f32; 3]>(table[key].clone());
        let min = domain("m")?;
        let max = domain("M")?;
        ensure!(
            min.iter()
                .zip(max)
                .all(|(&lo, hi)| lo.is_finite() && hi.is_finite() && lo < hi),
            "invalid Photomator LUT domain"
        );
        let lut = Lut {
            size,
            min,
            max,
            samples: bytes
                .as_chunks::<12>()
                .0
                .iter()
                .map(|sample| {
                    std::array::from_fn(|i| {
                        f32::from_le_bytes(sample[i * 4..i * 4 + 4].try_into().unwrap())
                    })
                })
                .collect(),
        };
        ensure!(
            lut.samples.iter().flatten().all(|v| v.is_finite()),
            "non-finite Photomator LUT values"
        );
        let amount = payload["a"].as_f64().unwrap_or(1.) as f32;
        Some(if amount == 1. {
            lut
        } else {
            Lut::unit(size, |rgb| {
                let v = lut.sample(rgb);
                std::array::from_fn(|i| rgb[i] + (v[i] - rgb[i]) * amount)
            })
        })
    } else {
        None
    };
    if lut.is_none() {
        notes.push(
            "Photomator native sliders require an approximate render for portable formats".into(),
        );
    }
    Ok(Look {
        lut,
        adjustments,
        notes,
    })
}

fn enabled(value: &Value) -> bool {
    value["E"]
        .as_bool()
        .unwrap_or_else(|| value["E"].as_u64() == Some(1))
}

fn read_develop(input: &impl Input, path: &Path, ext: &str, size: usize) -> Result<Look> {
    let settings = if ext == "lrtemplate" {
        Settings::legacy(&input.text(path)?)?
    } else if ext == "dng" {
        Settings::xmp(dng::xmp(input.read(path)?.as_ref())?)?
    } else {
        Settings::xmp(&input.text(path)?)?
    };
    let lut = settings.embedded_lut(size)?;
    let (native, ignored) = settings.native(lut.is_some());
    ensure!(
        lut.is_some() || !native.is_empty(),
        "no convertible Lightroom color adjustments"
    );
    let mut notes = Vec::new();
    if !native.is_empty() {
        notes.push("approximate Lightroom Develop conversion".into());
    }
    if !ignored.is_empty() {
        notes.push(format!("omitted settings: {}", ignored.join(", ")));
    }
    let mut adjustments = blank();
    adjustments[1].as_object_mut().unwrap().extend(native);
    Ok(Look {
        lut,
        adjustments,
        notes,
    })
}

fn dictionary(entries: impl IntoIterator<Item = (&'static str, Plist)>) -> Plist {
    Plist::Dictionary(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn lut_data(lut: Lut, name: &str) -> Value {
    let bytes: Vec<u8> = lut
        .samples
        .iter()
        .flatten()
        .flat_map(|x| x.to_le_bytes())
        .collect();
    let digest = Sha256::digest(&bytes);
    // Keep an exact JSON integer even in readers that route values through a double.
    let fingerprint = u64::from_le_bytes(digest[..8].try_into().unwrap()) & ((1 << 53) - 1);
    json!([1,{"E":1,"V":1,"a":1,"cL":[1,{
        "D":STANDARD.encode(bytes), "d":3, "s":lut.size, "m":lut.min, "M":lut.max,
        "t":name, "T":name, "p":format!("{name}.cube"), "h":fingerprint, "i":fingerprint
    }]}])
}

impl Look {
    fn portable(&self, size: usize) -> Result<Lut> {
        let native = &self.adjustments[1];
        let global = ["l", "w", "hS", "C", "b"]
            .iter()
            .any(|k| enabled(&native[k][1]));
        if !global {
            return self.lut.clone().context("no portable color transform; this preset only contains unsupported or spatial adjustments");
        }
        let active = |key| {
            let value: &Value = &native[key][1];
            if enabled(value) { value } else { &Value::Null }
        };
        let light = active("l");
        let white = active("w");
        let chroma = active("hS");
        let curves = active("C");
        let num = |node: &Value, key: &str| node[key].as_f64().unwrap_or_default() as f32;
        let curve_points = |key| {
            serde_json::from_value::<Vec<[f32; 2]>>(curves[key][1]["p"].clone()).unwrap_or_default()
        };
        let master = curve_points("rgb");
        let luminance = curve_points("l");
        let channels = [curve_points("r"), curve_points("g"), curve_points("b")];
        let luma = |[r, g, b]: [f32; 3]| r * 0.2126 + g * 0.7152 + b * 0.0722;
        let piecewise = |x: f32, p: &[[f32; 2]]| {
            if let Some(first) = p.first()
                && x <= first[0]
            {
                return first[1];
            }
            for pts in p.windows(2) {
                if x <= pts[1][0] {
                    let [a, b] = [pts[0], pts[1]];
                    return b[1].mul_add(
                        (x - a[0]) / (b[0] - a[0]),
                        a[1] * (1. - (x - a[0]) / (b[0] - a[0])),
                    );
                }
            }
            p.last().map_or(x, |end| end[1])
        };
        let exposure = 2f32.powf(num(light, "e") / 2.2);
        let saturation = 1. + num(chroma, "s");
        let vib = num(chroma, "v");
        let contrast = 1. + num(light, "c");
        let brightness = num(light, "b") * 0.25;
        let temp = num(white, "T").clamp(-1., 1.);
        let tint = num(white, "t").clamp(-1., 1.);
        let gains = [
            1. + 0.26 * temp + 0.07 * tint,
            1. - 0.1 * tint,
            1. - 0.26 * temp + 0.07 * tint,
        ];
        let black = num(light, "B");
        let shadows = num(light, "s");
        let highlights = num(light, "h");
        let desaturate = enabled(&native["b"][1]);
        Ok(Lut::unit(size, |rgb| {
            let rgb = self.lut.as_ref().map_or(rgb, |lut| lut.sample(rgb));
            let mut out = std::array::from_fn(|c| {
                ((rgb[c] * exposure * gains[c] - 0.5) * contrast + 0.5 + brightness).clamp(0., 1.)
            });
            let y = luma(out);
            let d = black * (1. - y).powi(3) * 0.20
                + shadows * y * (1. - y).powi(3)
                + highlights * y.powi(3) * (1. - y);
            out = out.map(|x| (x + d).clamp(0., 1.));
            let y = luma(out);
            let range =
                out.iter().copied().fold(0., f32::max) - out.iter().copied().fold(1., f32::min);
            let sat = if desaturate {
                0.
            } else {
                (saturation + vib * (1. - range)).max(0.)
            };
            let lum_shift = piecewise(y, &luminance) - y
                + [("s", 0.15), ("d", 0.38), ("l", 0.62), ("h", 0.85)]
                    .into_iter()
                    .map(|(key, center)| {
                        num(&curves["l"][1], key)
                            * (1. - ((y - center) / 0.28).abs()).max(0.)
                            * 0.17
                    })
                    .sum::<f32>();
            std::array::from_fn(|c| {
                piecewise(
                    piecewise((y + (out[c] - y) * sat + lum_shift).clamp(0., 1.), &master),
                    &channels[c],
                )
                .clamp(0., 1.)
            })
        }))
    }

    fn approximation_notes(&self) -> impl Iterator<Item = String> + '_ {
        let native = &self.adjustments[1];
        let global = ["l", "w", "hS", "C", "b"]
            .iter()
            .any(|k| enabled(&native[k][1]));
        let approximation =
            global.then_some("editable color adjustments use an approximate RGB render".into());
        let outside = native
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, v)| {
                !matches!(k.as_str(), "l" | "w" | "hS" | "C" | "b" | "cL")
                    && (enabled(&v[1]) || enabled(&v["versionSpecifiContainer"]))
            })
            .map(|(key, _)| match key.as_str() {
                "g" => "grain",
                "S" => "sharpening",
                "cl" => "texture and clarity",
                "r" => "denoise",
                "ca" => "selective color",
                "B" => "color balance",
                "m" => "channel mixer",
                other => other,
            })
            .collect::<Vec<_>>();
        let omissions =
            (!outside.is_empty()).then(|| format!("portable render omits {}", outside.join(", ")));
        approximation.into_iter().chain(omissions)
    }
}

fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .take(105)
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let name = name.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if name.is_empty() {
        "Preset".into()
    } else if portable_component(name) {
        name.into()
    } else {
        format!("_{name}")
    }
}

fn portable_component(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or("").trim_end();
    let stem = stem.to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
    !reserved
        && !part.ends_with([' ', '.'])
        && !part
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
}

#[cfg(not(target_family = "wasm"))]
pub fn suggested_output(input: &Path, target: Format, multiple: bool) -> PathBuf {
    let name = input.file_name().unwrap_or_default().to_string_lossy();
    let stem = if input.is_dir() && extension(input) != "adjustments" {
        &name
    } else {
        file_name(input).unwrap_or(&name)
    };
    let suffix = if multiple && !target.collection() {
        format!(" - {} presets", target.extension())
    } else {
        format!(".{}", target.extension())
    };
    let mut result = input.with_file_name(format!("{stem}{suffix}"));
    if result == input {
        result = input.with_file_name(format!("{stem} - converted{suffix}"));
    }
    result
}

fn native_preset(out: &mut impl Output, path: &Path, name: &str, mut look: Look) -> Result<Plist> {
    let preset_id = id();
    if !enabled(&look.adjustments[1]["cL"][1])
        && let Some(lut) = look.lut
    {
        look.adjustments[1]["cL"] = lut_data(lut, name);
    }
    let properties = dictionary([
        ("key", "ColorAdjustmentData".into()),
        ("value", Plist::Data(serde_json::to_vec(&look.adjustments)?)),
    ]);
    let preset = dictionary([
        ("created-at-base-version", VERSION.into()),
        ("id", preset_id.as_str().into()),
        ("name", name.into()),
        ("options", 2i64.into()),
        ("properties", Plist::Array(vec![properties])),
    ]);
    out.write(
        &path.join("presets").join(format!("{preset_id}.plist")),
        |writer| Ok(preset.to_writer_binary(writer)?),
    )?;
    Ok(preset_id.into())
}

fn finish_native(
    out: &mut impl Output,
    package: &Path,
    groups: BTreeMap<String, Vec<Plist>>,
) -> Result<()> {
    let mut ids = Vec::new();
    for (name, presets) in groups {
        let collection = id();
        let meta = dictionary([
            ("PXTKitPresetsGroupDescriptiveNameKey", name.as_str().into()),
            ("PXTKitPresetsGroupHeaderColorKey", "727D87".into()),
            ("PXTKitPresetsGroupIsUnlocked", true.into()),
            ("PXTKitPresetsGroupIsUserCustom", true.into()),
        ]);
        let record = dictionary([
            ("created-at-base-version", VERSION.into()),
            ("id", collection.as_str().into()),
            ("meta", meta),
            ("name", name.into()),
            ("options", 2i64.into()),
            ("presets-list", Plist::Array(presets)),
        ]);
        out.write(
            &package
                .join("collections")
                .join(format!("{collection}.plist")),
            |writer| Ok(record.to_writer_binary(writer)?),
        )?;
        ids.push(collection.into());
    }
    let info = dictionary([
        ("collections-list", Plist::Array(ids)),
        ("contentBaseVersion", VERSION.into()),
        ("contentEditCount", 0i64.into()),
        ("contentStructureVersion", 4i64.into()),
        ("identifier", id().into()),
        ("libraryStructureVersion", 2i64.into()),
        ("resources", Plist::Dictionary(Dictionary::new())),
    ]);
    out.write(&package.join("Adjustments-LibraryInfo.plist"), |writer| {
        Ok(info.to_writer_binary(writer)?)
    })?;
    Ok(())
}

#[cfg(not(target_family = "wasm"))]
pub fn convert(
    inputs: &[PathBuf],
    output: &Path,
    target: Format,
    size: usize,
    selected: Option<&Entry>,
) -> Result<Report> {
    ensure!((2..=65).contains(&size), "LUT grid size must be 2–65");
    ensure!(
        output
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
        "output already exists or is inaccessible: {}",
        output.display()
    );
    let Catalog { entries, errors } = if let Some(entry) = selected {
        ensure!(
            inputs.contains(&entry.source),
            "selected preset is outside the input list"
        );
        Catalog {
            entries: vec![entry.clone()],
            errors: Vec::new(),
        }
    } else {
        catalog(inputs)
    };
    ensure!(
        !entries.is_empty(),
        "no supported presets found\n{}",
        errors.join("\n")
    );
    let direct = extension(output) == target.extension();
    ensure!(
        !target.collection() || direct,
        "output must end in .{}",
        target.extension()
    );
    ensure!(
        target.collection() || !direct || entries.len() == 1,
        "choose a new output folder when exporting multiple presets"
    );
    let title = file_name(output)?;
    let parent = output
        .parent()
        .filter(|x| !x.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stage = tempfile::Builder::new()
        .prefix(".preset-")
        .tempdir_in(parent)?;
    let package = stage.path().join(if direct { "preset" } else { "export" });
    let asset_name = format!("asset.{}", target.extension());
    let asset = stage.path().join(&asset_name);
    let catalog = Catalog { entries, errors };
    let options = Export {
        title,
        target,
        size,
        package: Path::new(package.file_name().unwrap()),
        direct: direct.then_some(Path::new(&asset_name)),
        combine: false,
    };
    let report = if target == Format::CaptureOne {
        let mut archive = zip::ZipWriter::new(fs::File::create(&asset)?);
        let report = export(&storage::Disk, &mut archive, catalog, options)?;
        archive.finish()?;
        report
    } else {
        export(&storage::Disk, &mut stage.path(), catalog, options)?
    };
    if direct && target != Format::Photomator {
        fs::hard_link(&asset, output).with_context(|| format!("writing {}", output.display()))?;
    } else {
        ensure!(
            !output.exists(),
            "output already exists: {}",
            output.display()
        );
        fs::rename(&package, output).with_context(|| format!("writing {}", output.display()))?;
    }
    Ok(report)
}

struct Export<'a> {
    title: &'a str,
    target: Format,
    size: usize,
    package: &'a Path,
    direct: Option<&'a Path>,
    combine: bool,
}

fn export(
    input: &impl Input,
    out: &mut impl Output,
    catalog: Catalog,
    options: Export<'_>,
) -> Result<Report> {
    let Export {
        title,
        target,
        size,
        package,
        direct,
        combine,
    } = options;
    let Catalog { entries, errors } = catalog;
    let mut report = Report {
        errors,
        ..Report::default()
    };
    ensure!(
        !entries.is_empty(),
        "no supported presets found\n{}",
        report.errors.join("\n")
    );
    let mut groups = BTreeMap::<String, Vec<Plist>>::new();
    let mut names = BTreeSet::new();
    let mut counts = BTreeMap::new();
    let mut loader = Loader::new(input);
    for entry in entries {
        let mut export = || -> Result<Vec<String>> {
            let look = loader.load(&entry, size)?;
            let mut notes = look.notes.clone();
            let group = if combine {
                title
            } else {
                entry.group.as_deref().unwrap_or(title)
            };
            if target == Format::Photomator {
                groups.entry(group.into()).or_default().push(native_preset(
                    out,
                    package,
                    &entry.name,
                    look,
                )?);
            } else {
                notes.extend(look.approximation_notes());
                let lut = look.portable(size)?;
                if matches!(target, Format::Spi3d | Format::ThreeDl)
                    && (lut.min != [0.; 3] || lut.max != [1.; 3])
                {
                    notes.push("this output resamples custom input domains over 0–1".into());
                }
                if matches!(
                    target,
                    Format::Icc | Format::Hald | Format::CaptureOne | Format::Xmp | Format::ThreeDl
                ) && lut
                    .samples
                    .iter()
                    .flatten()
                    .any(|v| !(0. ..=1.).contains(v))
                {
                    notes.push("output clips RGB values to 0–1".into());
                }
                let base = safe_name(&entry.name);
                let mut stem = base.clone();
                let mut counter = 2;
                let group = safe_name(group);
                while !names.insert((group.to_lowercase(), stem.to_lowercase())) {
                    stem = format!("{base} ({counter})");
                    counter += 1;
                }
                if target == Format::CaptureOne {
                    capture::write_style(out, &group, &stem, &entry.name, &lut, size)?;
                } else {
                    let folder = if entry.group.is_some() {
                        package.join(group)
                    } else {
                        package.to_owned()
                    };
                    let path = direct.map_or_else(
                        || folder.join(format!("{stem}.{}", target.extension())),
                        Path::to_owned,
                    );
                    out.write(&path, |writer| {
                        formats::write(writer, &lut, &entry.name, target, size)
                    })?;
                }
            }
            Ok(notes)
        };
        match (export)() {
            Ok(notes) => {
                report.converted += 1;
                for note in notes {
                    *counts.entry(note).or_insert(0usize) += 1;
                }
            }
            Err(error) => report.errors.push(format!(
                "{} / {}: {error:#}",
                entry.source.display(),
                entry.name
            )),
        }
    }
    ensure!(report.converted > 0, "{}", report.errors.join("\n"));
    report.notes = counts
        .into_iter()
        .map(|(note, count)| format!("{count} preset(s) · {note}"))
        .collect();
    if target == Format::Photomator {
        finish_native(out, package, groups)?;
    }
    Ok(report)
}
