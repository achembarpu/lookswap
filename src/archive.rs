use std::collections::BTreeSet;
use std::io::{Read, Seek};
use std::path::Path;

use anyhow::{Result, ensure};

pub(crate) fn relative_path(path: &str) -> bool {
    path.len() <= 4096
        && !path.contains(['\\', ':', '\0'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

pub(crate) fn collection(path: &Path) -> Option<&Path> {
    path.ancestors()
        .skip(1)
        .find(|parent| super::extension(parent) == "adjustments")
}

pub(crate) fn collect(
    input: impl Read + Seek,
    max_entries: usize,
    mut remaining: u64,
    accepts: impl Fn(&Path) -> bool,
    mut member: impl FnMut(&Path, &mut dyn Read) -> Result<u64>,
) -> Result<u64> {
    let limit = remaining;
    let mut zip = zip::ZipArchive::new(input)?;
    ensure!(
        zip.len() <= max_entries,
        "ZIP contains more than {max_entries} entries"
    );
    let mut seen = BTreeSet::new();
    for index in 0..zip.len() {
        let entry = zip.by_index(index)?;
        let name = entry.name();
        if entry.is_dir() || entry.is_symlink() {
            continue;
        }
        ensure!(relative_path(name), "ZIP contains an invalid relative path");
        if name
            .split('/')
            .any(|p| p.starts_with('.') || p == "__MACOSX")
        {
            continue;
        }
        let path = Path::new(name);
        if accepts(path) {
            ensure!(
                name.split('/').all(super::portable_component),
                "ZIP contains a path that cannot be used on all supported platforms"
            );
            ensure!(
                seen.insert(name.to_lowercase()),
                "ZIP contains duplicate paths"
            );
            ensure!(
                entry.size() <= remaining,
                "ZIP exceeds the expanded size limit"
            );
            let path = path.to_path_buf();
            let size = member(&path, &mut entry.take(remaining + 1))?;
            ensure!(size <= remaining, "ZIP exceeds the expanded size limit");
            remaining -= size;
        }
    }
    ensure!(!seen.is_empty(), "ZIP contains no supported preset files");
    Ok(limit - remaining)
}
