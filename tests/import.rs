use std::io::Write;
use std::path::Path;

use anyhow::Result;
use lookswap::import::ImportSources;
use zip::{ZipWriter, write::SimpleFileOptions};

#[test]
fn mixed_zip_leaves_native_input_intact_and_stages_only_portable_looks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pack = dir.path().join("Picks.zip");
    let mut zip = ZipWriter::new(std::fs::File::create(&pack)?);
    let native = b"host-specific XMP";
    zip.start_file("Profiles/Native.xmp", SimpleFileOptions::default())?;
    zip.write_all(native)?;
    zip.start_file("Retro/Soft.lrtemplate", SimpleFileOptions::default())?;
    zip.write_all(b"return {\nsettings = {\nSaturation = -25,\n},\n}\n")?;
    zip.finish()?;

    let sources = ImportSources::open(&[pack], &["xmp"])?;
    assert!(sources.errors.is_empty(), "{:?}", sources.errors);
    assert_eq!(sources.native.len(), 1);
    assert_eq!(
        std::fs::read(sources.native[0].join("Profiles/Native.xmp"))?,
        native
    );
    let mut outputs = Vec::new();
    sources.convert_luts(
        |source, group, files, report| {
            assert_eq!(source.file_name().unwrap(), "Soft.lrtemplate");
            assert_eq!(group, "Retro");
            assert_eq!(report.converted, 1, "{report:?}");
            assert!(report.errors.is_empty());
            assert_eq!(files.len(), 1);
            assert!(files[0].is_file());
            outputs.extend_from_slice(files);
        },
        |_, _| {},
    );
    assert_eq!(outputs.len(), 1);
    assert!(
        !outputs[0].exists(),
        "intermediate LUT survived its callback"
    );
    Ok(())
}

#[test]
fn rejected_zip_is_never_passed_to_the_host() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pack = dir.path().join("Picks.zip");
    let mut zip = ZipWriter::new(std::fs::File::create(&pack)?);
    zip.start_file("Folder/NUL.xmp", SimpleFileOptions::default())?;
    zip.write_all(b"xmp")?;
    zip.finish()?;

    let sources = ImportSources::open(&[pack], &["xmp"])?;
    assert!(sources.native.is_empty());
    assert_eq!(sources.errors.len(), 1);
    assert_eq!(
        sources.errors[0].0.file_name(),
        Path::new("Picks.zip").file_name()
    );
    Ok(())
}
