# AGENTS.md

RapidRAW is a GPU-accelerated, non-destructive RAW photo editor built with Tauri v2. The frontend is React, TypeScript, Zustand and Tailwind v4 (`src/`), and the backend is Rust with wgpu and ONNX Runtime (`src-tauri/`).

## How to contribute

The maintainer reviews every PR by hand. Good ideas often get rewritten or rejected because the implementation is too large, duplicated or overengineered. Write code the way a careful human contributor would.

- Make the smallest change that fully solves the problem. Leave unrelated code alone, and split unrelated changes into separate PRs.
- Fix the cause, not the symptom. Do not hot-patch problems with special cases, delays, retries or duplicated logic. If doing it right means reshaping the code around it, refactor it properly instead of building on top of it.
- Before you write anything, look for an existing function, component, store or setting that already does the job, and reuse it. Do not duplicate adjustment keys, helpers or UI.
- Do not add code comments. The codebase does not use them. Remove any generated comments before you finish, including commented-out code.
- Tests live in `tests/`, outside the app source. Read tests/README.md before you add, change or run tests, and run `npm test` after changing `src-tauri` code. A human tests changes manually in the running app. Remove any temporary checks or harnesses you used before you finish.
- Do not write defensive code, fallback paths, compatibility shims or config options for problems that do not exist. If a new behavior is clearly better, make it the default instead of adding a toggle.
- Do not add new dependencies when existing code or the standard library can do the job. Avoid C/C++ dependencies, because they break cross-platform builds.
- Do not reorganize the code into many small files. Keeping related code together is deliberate.
- Do not change existing processing behavior in ways that alter how existing edits look.
- Do not make performance claims without measuring them. Profile first, and include before/after numbers. For frontend smoothness, use `bench/` (see `bench/README.md`).
- Before you finish, have a separate reviewer agent with fresh context check the full diff for regressions, duplicated code and consistency with the existing code and UI. Give it the goal and the diff, not your own conclusions. Verify what it reports and fix the real problems.
- If the maintainer asks for a change, make that change only. Do not rewrite the whole implementation, and ask when the request is unclear.
- Larger features, UI changes and architectural changes should be discussed in an issue or discussion before you implement them.

## Code conventions

- Match the style of the surrounding code. Run `npm run format` and `npm run lint` before finishing. CI fails on formatting errors and on any new lint error or warning. Existing violations are recorded in `eslint-suppressions.json`. If `npm run lint` reports unused suppressions because you fixed existing violations, run `npx eslint --prune-suppressions` and commit the updated file. Never add new suppressions.
- New UI must reuse the existing components and look exactly like similar existing UI (for example, presets, folders and the color wheels). Keep the interface uncluttered: prefer extending an existing panel or context menu over adding buttons or panels.
- Every user-facing string goes through i18next. Add new keys to every file in `src/i18n/locales/`, not only `en.json`, and run `npm run i18n:check`.
- In React, select narrow slices of Zustand stores so components do not re-render on unrelated changes. Read store state with `getState()` inside event handlers instead of subscribing to it. Avoid `useEffect` when the value can be derived or handled in an event.
- In Rust, log with the `log` crate (`log::info!` and so on), not `println!`. Avoid unnecessary allocations and clones in hot paths.
- Image processing belongs in Rust or the shader. The frontend only handles display and interaction. Prefer extending an existing GPU pass (most adjustments live in `src-tauri/src/shaders/shader.wgsl`) over adding a new one.
- Adjustment keys must match on both sides: `src/utils/adjustments.ts` on the frontend, and the `AllAdjustments` struct in `src-tauri/src/render/uniforms.rs` plus `src-tauri/src/shaders/shader.wgsl` on the backend.
- Edits are stored in `.rrdata` sidecar files next to the images. Keep their format backward compatible.

## Lessons from development

- Check processing changes by rendering before and after with the CLI: `RapidRAW export <image> --output out.tiff --format tiff --tiff-bit-depth 16 --adjustments adj.json`, where `adj.json` is an adjustments object that overrides the sidecar. Optimizations should produce byte-identical files. Export can rewrite old sidecars, so render copies of real photos.
- Colour maths takes primaries, matrices and luma from `src-tauri/src/render/color_space.rs`. The working space is Rec.2020, but maths that depends on single channels (min/max channel, per-channel curves, channel ratios) runs on sRGB-referenced values so existing edits keep their look.
- WGSL: on some Vulkan drivers `%` with a negative dividend behaves like `abs(a) % m`, so keep the dividend positive. Initialise `var`s declared inside loops explicitly. Dynamically indexed local arrays spill to slow memory. FXC (DX12) rejects writes to a vector component by dynamic index.
- Sidecar writes are synchronous Tauri commands on purpose, because the frontend relies on their order (a save followed by a paste or preset). Async readers need a guard against stale responses.
- When an AI step's output changes, bump its cache tag (`MODEL_TAG` in `src-tauri/src/ai/`) so cached results regenerate.
- Do not add instructional hint text under controls ("drag to…", "click to…"). Only show messages about a real state or problem. Tooltips are fine, and settings use the title and short description layout of `SettingItem`.

## Commands

```bash
npm run start          # full app with hot reload (tauri dev)
npm run typecheck      # tsc
npm run lint           # ESLint
npm run format         # Prettier
npm run knip           # unused files and dependencies
npm run i18n:check     # translation keys in sync
npm test               # Rust tests in tests/
cd src-tauri && cargo fmt && cargo clippy --all-targets -- -D warnings
```

## Pull requests

- Fill in `.github/pull_request_template.md` truthfully, including the AI disclosure and the OS and hardware the change was tested on.
- In the AI disclosure, fill in **Model and tool used** with the model and version and the harness used to create the PR (for example Claude Code, Codex or Cursor).
- Keep the description short and in plain language: what changed and why. No emoji, no long generated bullet lists. It should read as written by the person submitting it.
- Include screenshots or a video for UI changes.
