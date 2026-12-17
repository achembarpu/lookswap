use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use roxmltree::Document;
use serde_json::{Map, Value, json};

use crate::lut::Lut;

const CRS: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";

#[derive(Default)]
pub struct Settings {
    fields: BTreeMap<String, String>,
    curves: BTreeMap<String, Vec<[f64; 2]>>,
}

fn points(values: &[f64]) -> Result<Vec<[f64; 2]>> {
    ensure!(
        values.len() >= 4 && values.len().is_multiple_of(2),
        "invalid Lightroom tone curve"
    );
    let points: Vec<_> = values
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| [p[0] / 255., p[1] / 255.])
        .collect();
    ensure!(
        points.iter().flatten().all(|v| (0. ..=1.).contains(v))
            && points.windows(2).all(|p| p[0][0] <= p[1][0]),
        "invalid Lightroom tone-curve point"
    );
    Ok(points)
}

impl Settings {
    pub fn xmp(text: &str) -> Result<Self> {
        let doc = Document::parse(text.trim_start_matches('\u{feff}'))?;
        let mut settings = Self::default();
        for node in doc.descendants().filter(|n| n.is_element()) {
            for attr in node.attributes().filter(|a| a.namespace() == Some(CRS)) {
                settings
                    .fields
                    .entry(attr.name().into())
                    .or_insert_with(|| attr.value().into());
            }
            if node.tag_name().namespace() != Some(CRS) {
                continue;
            }
            let name = node.tag_name().name();
            let entries: Vec<_> = node
                .descendants()
                .filter(|n| n.has_tag_name(("http://www.w3.org/1999/02/22-rdf-syntax-ns#", "li")))
                .filter_map(|n| n.text())
                .collect();
            if name.starts_with("ToneCurve") && !entries.is_empty() {
                let values = entries
                    .iter()
                    .flat_map(|x| x.split(','))
                    .map(|x| x.trim().parse())
                    .collect::<Result<Vec<_>, _>>()?;
                settings.curves.insert(name.into(), points(&values)?);
            } else if let Some(value) = entries.first().copied().or_else(|| {
                node.children()
                    .all(|n| !n.is_element())
                    .then(|| node.text())
                    .flatten()
            }) {
                settings
                    .fields
                    .entry(name.into())
                    .or_insert_with(|| value.into());
            } else {
                // Preserve the name of structured settings such as masks for the report.
                settings
                    .fields
                    .entry(name.into())
                    .or_insert_with(|| "[structured]".into());
            }
        }
        Ok(settings)
    }

    pub fn legacy(text: &str) -> Result<Self> {
        let mut settings = Self::default();
        let mut curve = None::<(String, Vec<f64>)>;
        let mut in_settings = false;
        for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if let Some((name, values)) = &mut curve {
                if line.starts_with('}') {
                    settings.curves.insert(name.clone(), points(values)?);
                    curve = None;
                } else {
                    for value in line.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        values.push(value.parse().context("invalid legacy tone curve")?);
                    }
                }
                continue;
            }
            let Some((key, raw)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let val = raw.trim().trim_end_matches(',').trim();
            if key == "settings" && val == "{" {
                in_settings = true;
            } else if in_settings && key.starts_with("ToneCurve") && val.starts_with('{') {
                let body = val.trim_start_matches('{').trim();
                if let Some(body) = body.strip_suffix('}') {
                    let values = body
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::parse)
                        .collect::<Result<Vec<_>, _>>()?;
                    settings.curves.insert(key.into(), points(&values)?);
                } else {
                    ensure!(body.is_empty(), "unsupported legacy tone curve syntax");
                    curve = Some((key.into(), Vec::new()));
                }
            } else if in_settings {
                settings
                    .fields
                    .insert(key.into(), val.trim_matches('"').into());
            }
        }
        ensure!(
            in_settings && curve.is_none(),
            "expected a Lightroom Develop template"
        );
        Ok(settings)
    }

    pub fn embedded_lut(&self, size: usize) -> Result<Option<Lut>> {
        let Some(id) = self.fields.get("RGBTable") else {
            return Ok(None);
        };
        let table = self
            .fields
            .get(&format!("Table_{id}"))
            .context("RGBTable refers to an external or missing table")?;
        let amount = self
            .fields
            .get("RGBTableAmount")
            .map(|v| v.parse())
            .transpose()?
            .unwrap_or(1.);
        Ok(Some(Lut::adobe(table, amount, size)?))
    }

    pub fn native(&self, has_lut: bool) -> (Map<String, Value>, Vec<String>) {
        let mut result = Map::new();
        let mut used = BTreeSet::new();
        let mut get = |names: &'static [&'static str]| -> f64 {
            used.extend(names);
            names
                .iter()
                .find_map(|name| self.fields.get(*name)?.parse::<f64>().ok())
                .filter(|x| x.is_finite())
                .unwrap_or_default()
        };
        let mut light = json!({"E":1,"V":1,"A":0});
        for (native, names, divisor) in [
            ("e", &["Exposure2012", "Exposure"][..], 1.),
            ("c", &["Contrast2012", "Contrast"], 100.),
            ("h", &["Highlights2012", "Recovery"], 100.),
            ("s", &["Shadows2012", "FillLight"], 100.),
            ("b", &["Brightness"], 100.),
            ("B", &["Blacks2012", "Shadows"], 100.),
        ] {
            light[native] = json!(get(names) / divisor);
        }
        light["T"] = json!(0);
        light["C"] = json!(0);
        if ["e", "c", "h", "s", "b", "B"]
            .iter()
            .any(|&k| light[k] != 0.)
        {
            result.insert("l".into(), json!([1, light]));
        }
        let sat = get(&["Saturation"]) / 100.;
        let vib = get(&["Vibrance"]) / 100.;
        if sat != 0. || vib != 0. {
            result.insert(
                "hS".into(),
                json!([1,{"E":1,"V":1,"A":0,"h":0,"s":sat,"v":vib}]),
            );
        }

        let tint = get(&["IncrementalTint", "Tint"]);
        let relative_temp = get(&["IncrementalTemperature"]);
        let temperature = get(&["Temperature"]);
        // Kelvin presets depend on the RAW white point. Use a neutral daylight reference.
        let temp = if relative_temp != 0. {
            relative_temp / 100.
        } else if temperature > 0. {
            (temperature - 5500.) / 5000.
        } else {
            0.
        };
        if tint != 0. || temp != 0. {
            result.insert(
                "w".into(),
                json!([1,{"E":1,"V":1,"A":0,"T":temp.clamp(-1.,1.),"t":(tint/100.).clamp(-1.,1.)}]),
            );
        }

        let grain = get(&["GrainAmount"]) / 100.;
        let grain_size = get(&["GrainSize"]) / 100.;
        if grain != 0. {
            result.insert(
                "g".into(),
                json!([1,{"E":1,"V":1,"i":grain,"s":grain_size}]),
            );
        }

        let clarity = get(&["Clarity2012", "Clarity"]) / 100.;
        let texture = get(&["Texture"]) / 100.;
        if clarity != 0. || texture != 0. {
            let zone = |clarity, texture| json!({"version":1,"versionSpecifiContainer":{"clarity":clarity,"texture":texture}});
            result.insert(
                "cl".into(),
                json!({"version":1,"versionSpecifiContainer":{
                    "E":true,"V":true,"h":zone(0.,0.),"m":zone(clarity,texture),"s":zone(0.,0.)
                }}),
            );
        }

        let sharpening = get(&["Sharpness"]) / 150.;
        let radius = get(&["SharpenRadius"]);
        if sharpening != 0. {
            result.insert(
                "S".into(),
                json!([1,{"E":1,"V":1,"i":sharpening,"r":if radius > 0. { radius } else { 1. }}]),
            );
        }

        let white = get(&["Whites2012"]) / 100.;
        let shadows = get(&["ParametricShadows"]) / 100.;
        let darks = get(&["ParametricDarks"]) / 100.;
        let lights = get(&["ParametricLights"]) / 100.;
        let highlights = get(&["ParametricHighlights"]) / 100.;
        let mut curves = json!({"E":1,"V":1,"A":0});
        for (dest, suffix) in [("rgb", ""), ("r", "Red"), ("g", "Green"), ("b", "Blue")] {
            let modern = format!("ToneCurvePV2012{suffix}");
            let legacy = format!("ToneCurve{suffix}");
            if let Some(p) = self
                .curves
                .get(&modern)
                .or_else(|| self.curves.get(&legacy))
                && p.as_slice() != [[0., 0.], [1., 1.]]
            {
                curves[dest] = json!([1, {"p":p,"s":0,"d":0,"l":0,"h":0}]);
            }
        }
        if [white, shadows, darks, lights, highlights]
            .iter()
            .any(|&v| v != 0.)
        {
            curves["l"] = json!([1,{"p":[[0,0],[1,1]],"s":shadows,"d":darks,"l":lights,"h":(highlights+white).clamp(-1.,1.)}]);
        }
        if curves.as_object().unwrap().len() > 3 {
            result.insert("C".into(), json!([2, curves]));
        }

        if let Some(mode) = self.fields.get("ConvertToGrayscale") {
            if mode.eq_ignore_ascii_case("true") && !has_lut {
                result.insert("b".into(), json!([1,{"E":1,"V":1,"i":1,"t":0}]));
            }
            used.insert("ConvertToGrayscale");
        }

        let ignored = self
            .fields
            .iter()
            .filter(|(k, v)| {
                !used.contains(k.as_str())
                    && !metadata(k)
                    && !(v.is_empty()
                        || v.eq_ignore_ascii_case("false")
                        || v.parse::<f64>() == Ok(0.))
            })
            .map(|(k, _)| k.clone())
            .collect();
        (result, ignored)
    }
}

fn metadata(field: &str) -> bool {
    field.starts_with("Supports")
        || field.starts_with("Table_")
        || matches!(
            field,
            "Name"
                | "ShortName"
                | "SortName"
                | "Description"
                | "UUID"
                | "Group"
                | "PresetType"
                | "Cluster"
                | "Copyright"
                | "ContactInfo"
                | "Version"
                | "ProcessVersion"
                | "HasSettings"
                | "HasCrop"
                | "AlreadyApplied"
                | "RGBTable"
                | "RGBTableAmount"
                | "ToneCurveName"
                | "ToneCurveName2012"
                | "RequiresRGBTables"
                | "CameraModelRestriction"
                | "WhiteBalance"
        )
}
