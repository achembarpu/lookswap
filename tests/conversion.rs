use std::fs;

use lookswap::{Format, convert};

#[test]
fn all_targets_round_trip_as_rgb_looks() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("Sample & test.cube");
    fs::write(&source, "LUT_1D_SIZE 2\n0.1 0.2 0.3\n0.9 0.8 0.7\n").unwrap();
    for target in [
        Format::Photomator,
        Format::Cube,
        Format::Xmp,
        Format::Spi3d,
        Format::ThreeDl,
        Format::Hald,
        Format::Icc,
        Format::CaptureOne,
    ] {
        let out = dir.path().join(format!("Result.{}", target.extension()));
        let report = convert(std::slice::from_ref(&source), &out, target, 17, None).unwrap();
        assert_eq!(report.converted, 1);
        assert!(report.errors.is_empty());
        assert!(convert(std::slice::from_ref(&source), &out, target, 17, None).is_err());
        let target_path = dir
            .path()
            .join(format!("round-trip-{}.cube", target.extension()));
        let round_trip = convert(&[out], &target_path, Format::Cube, 17, None).unwrap();
        assert_eq!(round_trip.converted, 1);
        let text = fs::read_to_string(target_path).unwrap();
        let first = text
            .lines()
            .filter_map(|line| {
                line.split_whitespace()
                    .map(str::parse::<f32>)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()
            })
            .find(|v| v.len() == 3)
            .unwrap();
        for (got, expected) in first.into_iter().zip([0.1, 0.2, 0.3]) {
            assert!(
                (got - expected).abs() < 0.005,
                "{target:?}: {got} should approximate {expected}"
            );
        }
    }
}
