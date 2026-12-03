# NEF HE/HE★ Support for RapidRAW

This fork adds support for NEF HE/HE★ RAW files to [RapidRAW](https://github.com/CyberTimon/RapidRAW).

Actual decoding is performed by an externally installed, HE-enabled version of **LibRaw**. The decoded image data is passed to RapidRAW through the DngLab/Rawler integration.

## Requirements

- Rust and Node.js development environments.
- RapidRAW's normal Tauri build dependencies.
- An externally installed LibRaw build with HE/HE★ support.
- LibRaw development headers and library.

LibRaw is not bundled or redistributed.

## Building

Clone this fork:

```bash
git clone --branch nef-he-support https://github.com/VdueHub/RapidRAW.git
cd RapidRAW
npm install
```

For a Linux release build (assuming LibRaw is installed under `$HOME/.local`):

```bash
LIBRAW_HE_PREFIX="$HOME/.local" npm run tauri build
```

## Related Project

The DngLab/Rawler integration and C++ bridge:

[DngLab — NEF HE/HE★ Support](https://github.com/VdueHub/dnglab/tree/nef-he-support)

The Rawler dependency uses the `nikon-he` feature.

## Status

Independent development fork based on RapidRAW 1.7.2.

The changes are not part of the official RapidRAW or DngLab projects.
