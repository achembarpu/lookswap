//! Browser worker ABI. JavaScript owns the file picker and copies input into this
//! reactor. There are no host file descriptors or filesystem mounts.
use std::borrow::Cow;
use std::cell::RefCell;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::json;

use super::{
    BTreeMap, BTreeSet, Catalog, Export, Format, export, extension, list, safe_name, supported,
};
use crate::storage::{Input, Output, ReadSeek};

const MAX_BYTES: usize = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

#[derive(Default)]
struct Files(BTreeMap<PathBuf, Vec<u8>>);

impl Input for Files {
    fn read(&self, path: &Path) -> Result<Cow<'_, [u8]>> {
        Ok(Cow::Borrowed(
            self.0
                .get(path)
                .with_context(|| format!("missing {}", path.display()))?,
        ))
    }

    fn open(&self, path: &Path) -> Result<Box<dyn ReadSeek + '_>> {
        Ok(Box::new(Cursor::new(self.read(path)?)))
    }
}

fn package(path: &Path) -> Option<&Path> {
    path.ancestors()
        .skip(1)
        .find(|parent| extension(parent) == "adjustments")
}

fn safe_path(path: &str) -> bool {
    path.len() <= 4096
        && !path.contains(['\\', ':', '\0'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn unpack(data: Vec<u8>, limit: usize) -> Result<Files> {
    let mut zip = zip::ZipArchive::new(Cursor::new(data))?;
    ensure!(
        zip.len() <= MAX_ENTRIES,
        "ZIP contains more than {MAX_ENTRIES} entries"
    );
    let mut files = Files::default();
    let mut remaining = limit;
    for i in 0..zip.len() {
        let entry = zip.by_index(i)?;
        let name = entry.name();
        if entry.is_dir()
            || entry.is_symlink()
            || name
                .split('/')
                .any(|p| p.starts_with('.') || p == "__MACOSX")
        {
            continue;
        }
        ensure!(safe_path(name), "ZIP contains an invalid relative path");
        let path = PathBuf::from(name);
        let needed = if package(&path).is_some() {
            extension(&path) == "plist"
        } else {
            supported(&path)
        };
        if needed {
            ensure!(
                entry.size() <= remaining as u64,
                "expanded inputs exceed 128 MiB"
            );
            let mut bytes = Vec::new();
            entry.take(remaining as u64 + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= remaining, "expanded inputs exceed 128 MiB");
            remaining -= bytes.len();
            ensure!(
                files.0.insert(path, bytes).is_none(),
                "ZIP contains duplicate paths"
            );
        }
    }
    ensure!(
        !files.0.is_empty(),
        "ZIP contains no supported preset files"
    );
    Ok(files)
}

#[derive(Deserialize)]
struct Settings {
    target: Format,
    title: String,
}

struct Download {
    bytes: Vec<u8>,
    details: Box<[u8]>,
}

impl Download {
    fn new(bytes: Vec<u8>, details: serde_json::Value) -> Self {
        Self {
            bytes,
            details: details.to_string().into_bytes().into_boxed_slice(),
        }
    }
}

#[derive(Default)]
struct Single(Vec<u8>);

impl Output for Single {
    fn write(&mut self, _: &Path, encode: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<()> {
        encode(&mut self.0)
    }
}

fn convert_files(files: Files, settings: Settings) -> Result<Download> {
    let title = safe_name(&settings.title);
    let target = settings.target;
    let mut inputs = Files::default();
    let mut paths = BTreeSet::new();
    let mut catalog = Catalog::default();
    let mut remaining = MAX_BYTES;
    for (path, data) in files.0 {
        if extension(&path) == "zip" && package(&path).is_none() {
            match unpack(data, remaining) {
                Ok(files) => {
                    // Each ZIP has its own hierarchy and sidecars.
                    for (member, bytes) in files.0 {
                        remaining -= bytes.len();
                        inputs.0.insert(path.join(member), bytes);
                    }
                }
                Err(error) => catalog
                    .errors
                    .push(format!("{}: {error:#}", path.display())),
            }
        } else {
            ensure!(data.len() <= remaining, "expanded inputs exceed 128 MiB");
            remaining -= data.len();
            inputs.0.insert(path, data);
        }
    }
    for path in inputs.0.keys() {
        if let Some(parent) = package(path) {
            paths.insert(parent);
        } else if supported(path) {
            paths.insert(path);
        } else {
            catalog
                .errors
                .push(format!("{}: unsupported format", path.display()));
        }
    }
    for path in paths {
        if let Err(error) = list(&inputs, path, &mut catalog) {
            catalog
                .errors
                .push(format!("{}: {error:#}", path.display()));
        }
    }
    let native = target == Format::Photomator;
    let archive = target.collection() || catalog.entries.len() > 1;
    let package_name = format!("{title}.adjustments");
    let download_name = if native {
        format!("{package_name}.zip")
    } else if archive && !target.collection() {
        format!("{title}.zip")
    } else if archive {
        format!("{title}.{}", target.extension())
    } else {
        let stem = catalog
            .entries
            .first()
            .map_or_else(|| title.clone(), |entry| safe_name(&entry.name));
        format!("{stem}.{}", target.extension())
    };
    let options = Export {
        title: &title,
        target,
        size: 33,
        package: Path::new(if native { package_name.as_str() } else { "" }),
        direct: (!archive).then_some(Path::new(&download_name)),
        combine: native,
    };
    let (report, bytes) = if archive {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let report = export(&inputs, &mut zip, catalog, options)?;
        (report, zip.finish()?.into_inner())
    } else {
        let mut file = Single::default();
        let report = export(&inputs, &mut file, catalog, options)?;
        (report, file.0)
    };
    Ok(Download::new(
        bytes,
        json!({"name": download_name, "report": report}),
    ))
}

thread_local! {
    static FILES: RefCell<Files> = RefCell::default();
    static DOWNLOAD: RefCell<Option<Download>> = const { RefCell::new(None) };
}

#[unsafe(no_mangle)]
pub extern "C" fn allocate(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()).cast()
}

// The worker transfers each allocate() buffer exactly once to add_file() or run().
unsafe fn take(ptr: *mut u8, len: usize) -> Box<[u8]> {
    unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_file(
    path: *mut u8,
    path_len: usize,
    data: *mut u8,
    data_len: usize,
) -> bool {
    let (path, data) = unsafe { (take(path, path_len), take(data, data_len)) };
    let Ok(path) = String::from_utf8(path.into_vec()) else {
        return false;
    };
    if !safe_path(&path) {
        return false;
    }
    FILES.with_borrow_mut(|files| {
        let std::collections::btree_map::Entry::Vacant(slot) = files.0.entry(path.into()) else {
            return false;
        };
        slot.insert(data.into_vec());
        true
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn run(settings: *mut u8, len: usize) -> *const u8 {
    let settings = unsafe { take(settings, len) };
    let files = FILES.take();
    let download = match serde_json::from_slice(&settings)
        .map_err(anyhow::Error::from)
        .and_then(|settings| convert_files(files, settings))
    {
        Ok(download) => download,
        Err(error) => Download::new(Vec::new(), json!({"error": format!("{error:#}")})),
    };
    let ptr = download.details.as_ptr();
    DOWNLOAD.set(Some(download));
    ptr
}

#[unsafe(no_mangle)]
pub extern "C" fn details_len() -> usize {
    DOWNLOAD.with_borrow(|download| download.as_ref().map_or(0, |item| item.details.len()))
}

#[unsafe(no_mangle)]
pub extern "C" fn download_ptr() -> *const u8 {
    DOWNLOAD.with_borrow(|download| {
        download
            .as_ref()
            .map_or(std::ptr::null(), |item| item.bytes.as_ptr())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn download_len() -> usize {
    DOWNLOAD.with_borrow(|download| download.as_ref().map_or(0, |item| item.bytes.len()))
}
