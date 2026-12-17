use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use clap::Parser;
use lookswap::{Format, catalog, convert, suggested_output};

#[derive(Parser)]
#[command(about = "Convert color presets and LUTs between photo and video workflows")]
struct Args {
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    /// Output file or a new directory for several individual exports.
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Target format. Inferred from the output extension when left out.
    #[arg(short, long, value_enum)]
    format: Option<Format>,
    /// Grid size for sampled looks and portable renderers.
    #[arg(long, default_value_t = 33)]
    size: usize,
    /// List the individual presets in the input.
    #[arg(long)]
    list: bool,
    /// Export just this one-based number from --list.
    #[arg(long, value_parser = clap::value_parser!(usize))]
    entry: Option<usize>,
}

fn run(args: Args) -> Result<bool> {
    let source = if args.list || args.entry.is_some() || args.output.is_none() {
        Some(catalog(&args.inputs))
    } else {
        None
    };
    if args.list {
        let catalog = source.as_ref().unwrap();
        for (i, preset) in catalog.entries.iter().enumerate() {
            println!(
                "{}\t{}\t{}\t{}",
                i + 1,
                preset.source.display(),
                preset.group.as_deref().unwrap_or(""),
                preset.name
            );
        }
        for error in &catalog.errors {
            eprintln!("{error}");
        }
        return Ok(!catalog.entries.is_empty() && catalog.errors.is_empty());
    }
    let selected = args
        .entry
        .map(|index| {
            source
                .as_ref()
                .unwrap()
                .entries
                .get(index.wrapping_sub(1))
                .context("--entry must be a number from --list")
        })
        .transpose()?;
    let target = args
        .format
        .or_else(|| args.output.as_deref().and_then(Format::from_path))
        .unwrap_or(Format::Photomator);
    let output = if let Some(output) = args.output {
        output
    } else {
        ensure!(
            args.inputs.len() == 1,
            "specify --output for multiple sources"
        );
        suggested_output(
            &args.inputs[0],
            target,
            selected.is_none() && source.as_ref().unwrap().entries.len() > 1,
        )
    };
    let report = convert(&args.inputs, &output, target, args.size, selected)?;
    for note in report.notes {
        eprintln!("{note}");
    }
    for error in &report.errors {
        eprintln!("Skipped {error}");
    }
    println!("Wrote {} presets to {}", report.converted, output.display());
    Ok(report.errors.is_empty())
}

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}
