# NEF HE/HE★ Support for RapidRAW

Adds NEF HE/HE★ support to [RapidRAW](https://github.com/CyberTimon/RapidRAW).

Decoding is performed by an externally installed, HE-enabled **LibRaw** build through the DngLab/Rawler integration.

## Requirements

- Rust and Node.js
- RapidRAW's Tauri build dependencies
- HE/HE★-enabled LibRaw, including development headers and library

LibRaw is not bundled or redistributed.

## Building

```bash
git clone --branch nef-he-support https://github.com/VdueHub/RapidRAW.git
cd RapidRAW
npm install
```

Linux release build (assuming LibRaw is installed under `$HOME/.local`):

```bash
LIBRAW_HE_PREFIX="$HOME/.local" npm run tauri build
```

## Related Project

[DngLab — NEF HE/HE★ Support](https://github.com/VdueHub/dnglab/tree/nef-he-support)

Rawler uses the `nikon-he` Cargo feature.

## Status

Independent fork based on RapidRAW 1.7.2. Not part of the official RapidRAW or DngLab projects.
