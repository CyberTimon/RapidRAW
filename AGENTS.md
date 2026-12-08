# AGENTS.md

RapidRAW is a GPU-accelerated, non-destructive RAW photo editor built with Tauri v2. The frontend is React, TypeScript, Zustand and Tailwind v4 (`src/`), and the backend is Rust with wgpu and ONNX Runtime (`src-tauri/`). The [Technical Reference](https://www.getrapidraw.com/docs/technical/pipeline) describes every stage of the processing pipeline and which files implement it, so read the relevant page before changing image processing code.

## How to contribute

The maintainer reviews every PR by hand. Good ideas often get rewritten or rejected because the implementation is too large, duplicated or overengineered. Write code the way a careful human contributor would.

- Make the smallest change that fully solves the problem. Leave unrelated code alone, and split unrelated changes into separate PRs.
- Before you write anything, look for an existing function, component, store or setting that already does the job, and reuse it. Do not duplicate adjustment keys, helpers or UI.
- Do not add code comments. The codebase does not use them. Remove any generated comments before you finish, including commented-out code.
- Do not add automated tests. The project has no test suite. A human tests changes manually in the running app.
- Do not write defensive code, fallback paths, compatibility shims or config options for problems that do not exist. If a new behavior is clearly better, make it the default instead of adding a toggle.
- Do not add new dependencies when existing code or the standard library can do the job. Avoid C/C++ dependencies, because they break cross-platform builds.
- Do not reorganize the code into many small files. Keeping related code together is deliberate.
- Do not change existing processing behavior in ways that alter how existing edits look.
- Do not make performance claims without measuring them. Profile first, and include before/after numbers. For frontend smoothness, use `bench/` (see `bench/README.md`).
- If the maintainer asks for a change, make that change only. Do not rewrite the whole implementation, and ask when the request is unclear.
- Larger features, UI changes and architectural changes should be discussed in an issue or discussion before you implement them.

## Code conventions

- Match the style of the surrounding code. Run `npm run format` and `npm run lint` before finishing. CI fails on formatting errors and on any new lint error or warning. Existing violations are recorded in `eslint-suppressions.json`. If `npm run lint` reports unused suppressions because you fixed existing violations, run `npx eslint --prune-suppressions` and commit the updated file. Never add new suppressions.
- New UI must reuse the existing components and look exactly like similar existing UI (for example, presets, folders and the color wheels). Keep the interface uncluttered: prefer extending an existing panel or context menu over adding buttons or panels.
- Every user-facing string goes through i18next. Add new keys to every file in `src/i18n/locales/`, not only `en.json`, and run `npm run i18n:check`.
- In React, select narrow slices of Zustand stores so components do not re-render on unrelated changes. Read store state with `getState()` inside event handlers instead of subscribing to it. Avoid `useEffect` when the value can be derived or handled in an event.
- In Rust, log with the `log` crate (`log::info!` and so on), not `println!`. Avoid unnecessary allocations and clones in hot paths.
- Image processing belongs in Rust or the shader. The frontend only handles display and interaction. Prefer extending the existing single GPU pass over adding new passes.
- Adjustment keys must match on both sides: `src/utils/adjustments.ts` on the frontend, and the `AllAdjustments` struct in `src-tauri/src/render/uniforms.rs` plus `src-tauri/src/shaders/shader.wgsl` on the backend.
- Edits are stored in `.rrdata` sidecar files next to the images. Keep their format backward compatible.

## Commands

```bash
npm run start          # full app with hot reload (tauri dev)
npm run typecheck      # tsc
npm run lint           # ESLint
npm run format         # Prettier
npm run knip           # unused files and dependencies
npm run i18n:check     # translation keys in sync
cd src-tauri && cargo fmt && cargo clippy --all-targets -- -D warnings
```

## Pull requests

- Fill in `.github/pull_request_template.md` truthfully, including the AI disclosure and the OS and hardware the change was tested on.
- Keep the description short and in plain language: what changed and why. No emoji, no long generated bullet lists. It should read as written by the person submitting it.
- Include screenshots or a video for UI changes.
