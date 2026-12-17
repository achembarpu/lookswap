# Lookswap

Lookswap converts presets and color LUTs between photo and video workflows. Its browser app and scriptable CLI share one Rust conversion library.

## Browser app

Drop files or folders into the converter, or use the file and folder pickers. Select an export format and convert. Photomator export combines every successfully converted look into one collection. The download is a ZIP containing a single `.adjustments` package with its manifest, collection record, and presets intact. Unzip it and import the package from Photomator’s preset panel. A stand-alone output format downloads one file per look, with multiple files wrapped in a ZIP. ZIP input accepts supported presets, `.adjustments` packages, and Capture One packs. To convert loose Capture One styles, include their ICC sidecars with the styles.

The site fetches its own static assets and runs Rust and Little CMS in WebAssembly in a dedicated worker. It keeps file contents in tab memory and can convert while offline after the engine has loaded. Batch inputs are limited to 128 MiB, including expanded archive contents, and 4,096 selected files. DNG preset import reads the embedded Lightroom XMP packet. If the DNG has no embedded Lightroom edits, add the XMP sidecar instead.

### Build and preview

Use stable Rust from rustup, Python 3 for build notices and the local server, and [WASI SDK 30.0](https://github.com/WebAssembly/wasi-sdk/releases/tag/wasi-sdk-30), which compiles the bundled Little CMS C code. Extract the SDK for your host and set `WASI_SDK_PATH` to its root.

```sh
rustup target add wasm32-wasip1 --toolchain stable
WASI_SDK_PATH=/path/to/wasi-sdk ./scripts/build-web.sh
python3 -m http.server 8000 --bind 127.0.0.1 --directory target/pages
```

Open [the local project-path preview](http://127.0.0.1:8000/lookswap/). The deployable files are in `target/pages/lookswap/`. Assets use relative URLs so the directory can be served at the root of an origin or at a GitHub Pages project subpath.

The browser smoke test starts its own loopback server and uses a temporary Chrome profile and synthetic presets. With Chrome and Playwright installed, run `node scripts/test-web.cjs` from this repository after building. You can install Playwright into a temporary npm prefix and point `NODE_PATH` at that prefix’s `node_modules` to keep test dependencies outside the checkout. The test checks real offline downloads, ZIP manifests, folder input, the ICC and Capture One conversion paths, and conversion errors.

The **Build** workflow tests and builds the library and CLI on Linux, macOS, and Windows. It also builds the static site and tests real browser conversions offline under the project subpath.

For GitHub Pages, select **GitHub Actions** as the publishing source. Run **Build** on `main` with **Publish the verified web build to GitHub Pages** selected. The workflow deploys only the static website after every build and test succeeds. [GitHub Pages publishing sources](https://docs.github.com/en/pages/getting-started-with-github-pages/configuring-a-publishing-source-for-your-github-pages-site).

## Formats

| Format | Read | Write |
| --- | --- | --- |
| Photomator and Pixelmator Pro `.adjustments` | Self-contained presets and collections | Native collections, including embedded LUTs |
| Capture One `.costylepack` and `.costyle` | Style ZIPs and loose styles with RGB ICC sidecars | Style ZIPs with RGB input ICC profiles sampled for rendered images |
| Adobe creative profile `.xmp` | Embedded RGB tables, color-managed into sRGB | Creative profiles with embedded RGB tables |
| Lightroom Develop `.xmp`, `.lrtemplate`, DNG with Lightroom metadata | Supported editing controls | Export as a creative XMP profile or another target |
| CUBE `.cube` | 1D, 3D, and combined shaper plus 3D | 3D, including custom numeric domains |
| Sony Imageworks `.spi3d` | Cubic RGB grids | Cubic RGB grids |
| Autodesk `.3dl` | Integer 3D grids and optional shaper | Lustre 12-bit |
| Hald CLUT `.png` | Valid square 8- or 16-bit Hald layouts | 16-bit Hald PNG |
| RGB ICC `.icc` or `.icm` | Samples the declared input profile into sRGB | RGB-to-Lab input ICC |

LUT color spaces matter. A video LUT built for Log or a different gamut needs that input encoding for an accurate application. Apply a Log-specific LUT to footage in its intended encoding.

The RNI conversion samples each style's ICC table. Highlight recovery and midtone intensity use rendered-RGB approximations, and Photomator output can include approximate grain. Capture One RAW calibration, its base curve, exact grain, and other application-specific operations require Capture One. Start with the RNI JPEG pack when applying these looks to rendered photos. [Capture One ICC profiles](https://support.captureone.com/hc/en-us/articles/360002593678-Selecting-an-alternative-ICC-profile).

Develop presets use approximate color adjustments. Portable output uses equivalent global adjustments where possible and reports omissions such as sharpening, grain, texture, masks, and unsupported tools. DNG preset import reads embedded XMP directly in the shared Rust library.

## CLI

Build and install the CLI with `cargo install --locked --path .`, then run:

```sh
lookswap 'Look.cube' -o 'Look.xmp'
lookswap 'Looks.costylepack' --list
lookswap 'Looks.costylepack' --entry 17 -o 'Selected.cube'
lookswap 'Looks.costylepack' -o 'Looks.adjustments' --size 17
lookswap 'Look A.cube' 'Look B.xmp' --format hald -o 'Exported Halds'
```

## Rust library

Use the `lookswap` crate from this repository for native integrations. `catalog` lists preset entries and `convert` writes an output using one of the supported target formats. The selector can export a single catalog entry. The browser worker uses the same conversion core with in-memory input and output. See [the Rust integration test](tests/conversion.rs) for round-trip examples.
