//! Native preset intake for hosts that already understand some input formats.
//! Native files stay on the host's normal import path. Other color looks are
//! converted in bounded batches through the same exporter as the CLI and web.
use std::collections::BTreeMap;
use std::fs::{File, create_dir_all};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};

use super::{
    Catalog, Export, Format, Report, archive, catalog, export, extension, files, safe_name,
    storage, supported,
};

const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 8192;
const MAX_STAGED_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const LUT_BATCH: usize = 64;

/// Additional file extensions handled by portable conversion. A Photomator
/// collection has the `.adjustments` extension but is a directory.
pub const PORTABLE_EXTENSIONS: &[&str] = &[
    "lrtemplate",
    "costyle",
    "costylepack",
    "adjustments",
    "3dl",
    "spi3d",
    "icc",
    "icm",
    "dng",
    "zip",
];

pub struct ImportSources {
    // Keeps expanded ZIP members available until the host has imported them.
    _unpacked: tempfile::TempDir,
    pub native: Vec<PathBuf>,
    pub errors: Vec<(PathBuf, String)>,
    portable: BTreeMap<PathBuf, String>,
}

impl ImportSources {
    /// Expand selected ZIPs and find host-native and convertible inputs.
    /// DNG photos are considered only when chosen individually.
    pub fn open(picks: &[PathBuf], native_extensions: &[&str]) -> Result<Self> {
        let mut intake = Self {
            _unpacked: tempfile::tempdir()?,
            native: Vec::new(),
            errors: Vec::new(),
            portable: BTreeMap::new(),
        };
        let mut remaining = MAX_STAGED_ARCHIVE_BYTES;
        for (index, path) in picks.iter().enumerate() {
            let ext = extension(path);
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            let name = safe_name(&name);
            if ext == "zip" && path.is_file() {
                let folder = intake._unpacked.path().join(index.to_string()).join(name);
                match unpack(
                    path,
                    &folder,
                    native_extensions,
                    remaining.min(MAX_ARCHIVE_BYTES),
                ) {
                    Ok(size) => {
                        remaining -= size;
                        intake.add_folder(&folder);
                    }
                    Err(error) => {
                        intake.errors.push((path.clone(), format!("{error:#}")));
                        if let Err(cleanup) = std::fs::remove_dir_all(&folder)
                            && cleanup.kind() != io::ErrorKind::NotFound
                        {
                            intake.errors.push((
                                path.clone(),
                                format!("Could not clear staged ZIP files: {cleanup}"),
                            ));
                            remaining = 0;
                        }
                    }
                }
            } else if native_extensions.contains(&ext.as_str()) {
                intake.native.push(path.clone());
            } else if supported(path) && (ext == "adjustments" || !path.is_dir()) {
                let group = if matches!(ext.as_str(), "adjustments" | "costylepack") {
                    name
                } else {
                    "Converted Looks".into()
                };
                intake.portable.insert(path.clone(), group);
            } else if path.is_dir() {
                intake.add_folder(path);
            } else {
                intake
                    .errors
                    .push((path.clone(), "unsupported preset format".into()));
            }
        }
        // A host can handle a format we also know, such as Lightroom XMP or Cube.
        intake
            .portable
            .retain(|p, _| !native_extensions.contains(&extension(p).as_str()));
        Ok(intake)
    }

    fn add_folder(&mut self, folder: &Path) {
        self.native.push(folder.to_path_buf());
        let mut paths = Default::default();
        if let Err(error) = files(folder, &mut paths) {
            self.errors
                .push((folder.to_path_buf(), format!("{error:#}")));
        }
        for path in paths {
            let ext = extension(&path);
            if ext == "dng" {
                continue;
            }
            let name = if matches!(ext.as_str(), "adjustments" | "costylepack") {
                path.file_stem()
            } else {
                path.parent().and_then(Path::file_name)
            };
            let group = safe_name(&name.unwrap_or_default().to_string_lossy());
            self.portable.insert(path, group);
        }
    }

    /// Convert portable looks to Cube. The host can read or install the Cube
    /// files during each callback. Their temporary directory is removed before
    /// the next batch. Each callback receives the source, group and report.
    pub fn convert_luts(
        &self,
        mut on_batch: impl FnMut(&Path, &str, &[PathBuf], Report),
        progress: impl Fn(usize, usize),
    ) {
        for (index, (source, group)) in self.portable.iter().enumerate() {
            progress(index + 1, self.portable.len());
            if let Err(error) = convert_source(source, group, &mut on_batch) {
                on_batch(
                    source,
                    group,
                    &[],
                    Report {
                        errors: vec![format!("{error:#}")],
                        ..Default::default()
                    },
                );
            }
        }
    }
}

fn unpack(source: &Path, folder: &Path, native: &[&str], remaining: u64) -> Result<u64> {
    let file = File::open(source)?;
    ensure!(
        file.metadata()?.len() <= MAX_ARCHIVE_BYTES,
        "ZIP is larger than 512 MiB"
    );
    archive::collect(
        file,
        MAX_ARCHIVE_ENTRIES,
        remaining,
        |path| {
            let ext = extension(path);
            if archive::collection(path).is_some() {
                ext == "plist"
            } else {
                ext != "dng" && (supported(path) || native.contains(&ext.as_str()))
            }
        },
        |path, input| {
            let target = folder.join(path);
            create_dir_all(target.parent().unwrap_or(folder))?;
            let mut output = File::options().write(true).create_new(true).open(target)?;
            Ok(io::copy(input, &mut output)?)
        },
    )
}

fn convert_source(
    source: &Path,
    group: &str,
    on_batch: &mut impl FnMut(&Path, &str, &[PathBuf], Report),
) -> Result<()> {
    if source.is_file() {
        let file = File::open(source)?;
        ensure!(
            file.metadata()?.len() <= MAX_ARCHIVE_BYTES,
            "Preset source exceeds 512 MiB"
        );
        if extension(source) == "costylepack" {
            ensure!(
                zip::ZipArchive::new(file)?.len() <= MAX_ARCHIVE_ENTRIES,
                "Capture One pack has more than 8192 entries"
            );
        }
    }

    let Catalog { entries, errors } = catalog(&[source.to_path_buf()]);
    ensure!(
        entries.len() <= MAX_ARCHIVE_ENTRIES,
        "Source has more than 8192 presets"
    );
    let mut errors = errors;
    if entries.is_empty() && errors.is_empty() {
        errors.push("No convertible presets found".into());
    }
    if !errors.is_empty() {
        on_batch(
            source,
            group,
            &[],
            Report {
                errors,
                ..Default::default()
            },
        );
    }

    let mut entries = entries.into_iter();
    loop {
        let batch: Vec<_> = entries.by_ref().take(LUT_BATCH).collect();
        if batch.is_empty() {
            return Ok(());
        }
        let stage = tempfile::tempdir()?;
        let root = stage.path().join(group);
        let options = Export {
            title: group,
            target: Format::Cube,
            size: 33,
            package: Path::new("LUTs"),
            direct: None,
            combine: false,
        };
        let report = match export(
            &storage::Disk,
            &mut root.as_path(),
            Catalog {
                entries: batch,
                errors: vec![],
            },
            options,
        ) {
            Ok(report) => report,
            Err(error) => Report {
                errors: vec![format!("{error:#}")],
                ..Default::default()
            },
        };
        let mut cubes = Default::default();
        if report.converted > 0 {
            files(&root, &mut cubes)?;
        }
        on_batch(
            source,
            group,
            &cubes.into_iter().collect::<Vec<_>>(),
            report,
        );
    }
}
