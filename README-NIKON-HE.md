# Nikon NEF HE / HE★ Support for RapidRAW

This fork adds support for Nikon NEF High Efficiency (HE) and High Efficiency★ (HE★) RAW files to [RapidRAW](https://github.com/CyberTimon/RapidRAW), using an externally installed, HE-enabled version of **LibRaw**.

It enables RapidRAW to open and process Nikon HE / HE★ files using the actual decoded image data rather than relying on the embedded JPEG preview.

## What This Adds

- Support for Nikon NEF High Efficiency (HE) files.
- Support for Nikon NEF High Efficiency★ (HE★) files.
- Full-resolution image decoding through LibRaw.
- Integration with RapidRAW's existing RAW processing pipeline.
- No bundled or redistributed LibRaw library.

## How It Works

The implementation connects three components:

1. **LibRaw** performs the actual Nikon HE / HE★ decoding.
2. **DngLab / Rawler** provides the integration between LibRaw and RapidRAW.
3. **RapidRAW** receives the decoded pixel data and continues its normal image processing.

The LibRaw library is external and must be installed separately.

For technical details, see the companion documentation in the [DngLab fork](https://github.com/VdueHub/dnglab/blob/nikon-he-support/README-NIKON-HE.md).

## Requirements

- A compatible Rust development environment.
- Node.js and npm.
- The development dependencies required by RapidRAW and Tauri for your operating system.
- An externally installed LibRaw build with Nikon HE / HE★ decoding support.
- The LibRaw development headers and library.

The required LibRaw installation is not included in this repository.

## Building with Nikon HE Support

### 1. Obtain the source

Clone this fork and check out the `nikon-he-support` branch:

```bash
git clone --branch nikon-he-support https://github.com/VdueHub/RapidRAW.git
cd RapidRAW
```

### 2. Install frontend dependencies

```bash
npm install
```

### 3. Configure LibRaw

Set `LIBRAW_HE_PREFIX` to the installation prefix of your HE-enabled LibRaw build.

For example, if LibRaw is installed under `$HOME/.local`:

```bash
export LIBRAW_HE_PREFIX="$HOME/.local"
```

### 4. Build RapidRAW

Use the normal RapidRAW build process for your operating system.

For a Linux release build:

```bash
LIBRAW_HE_PREFIX="$HOME/.local" npm run tauri build
```

The Rawler dependency is configured to use the corresponding Nikon HE-enabled DngLab fork and its `nikon-he` feature.

## Related Repository

The Rawler integration and C++ LibRaw bridge are maintained separately:

**DngLab / Rawler — Nikon HE support**

https://github.com/VdueHub/dnglab/tree/nikon-he-support

Both repositories are required for this implementation.

## Project Status

This is an independent development fork based on RapidRAW 1.7.2.

Nikon NEF HE / HE★ decoding has been successfully tested with an externally installed HE-enabled LibRaw build.

The changes have not yet been merged into the official RapidRAW or DngLab projects.

## Important Notes

- LibRaw is an external dependency and is not distributed with this fork.
- Users must obtain and install a compatible HE-enabled LibRaw build themselves.
- The availability of Nikon HE decoding depends on the installed LibRaw version and its build configuration.
- This project is independent and is not an official RapidRAW release.

