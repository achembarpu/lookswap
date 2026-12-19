# Lookswap

Convert photo presets and color LUTs in your browser. Your files stay on your device.

[Open Lookswap](https://achembarpu.github.io/lookswap/)

## Use Lookswap

1. Drop in your preset files, a folder, or a ZIP.
2. Choose an output format and select **Convert presets**.
3. Download the result.

For Photomator, Lookswap combines your presets into one collection. Unzip the download and import the `.adjustments` package in Photomator.

Lookswap supports Photomator and Pixelmator Pro collections, Capture One styles and packs, Lightroom XMP and legacy presets, DNG with embedded Lightroom edits, and common LUT and ICC formats. Open **Supported inputs** in the app for the full list.

## Use the CLI

From this checkout, install with `cargo install --locked --path .`.

```sh
lookswap 'Look.cube' -o 'Look.xmp'
lookswap 'Looks.costylepack' --list
lookswap 'Look A.cube' 'Look B.xmp' -o 'My Looks.adjustments'
```

Run `lookswap --help` for the available options.

## Embed native preset intake

Use `lookswap::import::ImportSources` to open a mixed selection of folders,
files and ZIP packs. Pass the file extensions your application handles
directly. The library keeps those files available for your native importer
and provides other convertible looks as batches of temporary CUBE files.
Consume the files in the conversion callback, which also receives any
conversion notes or errors.

## Run the site locally

You’ll need Rust from rustup and Python 3.

```sh
rustup target add wasm32-wasip1 --toolchain stable
./scripts/build-web.sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory target/pages
```

Open [Lookswap locally](http://127.0.0.1:8000/lookswap/). To publish on GitHub Pages, choose **GitHub Actions** as the source, then run **Build** on `main` with publishing enabled.

## License

[MIT](LICENSE)
