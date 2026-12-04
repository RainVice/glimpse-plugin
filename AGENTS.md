# Glimpse Plugins Engineering Constraints & Agent Guide (`AGENTS.md`)

> This file defines non-negotiable rules for developing, testing, syncing, and packaging official Glimpse v2 plugins in `RainVice/glimpse-plugin`. Any contributor or AI coding agent working on this repository **MUST** follow every constraint below.

---

## 1. Glimpse v2 Plugin Architecture & Dependency Discipline

1. **Single Syntax Highlighter Plugin (`plugins/highlight`)**:
   - `plugins/highlight` (`dev.glimpse.highlight`) is the **ONLY** plugin allowed to depend on `two-face` / `syntect`.
   - It exports `text.highlight` (including `left_context` viewport slice warm-up) and `text.detect_language` over C-ABI v2.
   - All other plugins (`text`, `formatter`, `markdown`, `html`, and third-party plugins) call `host.call_capability(cap::TEXT_HIGHLIGHT, ...)` via `HostBridge` and gracefully degrade to plain text if no highlighter plugin is installed.
2. **Declarative Format-Blind `PluginView` + `UiNode` IR**:
   - Every preview plugin returns a `PluginView` built strictly from generic `UiNode` primitives (`Stack`, `Scroll`, `Split`, `Tabs`, `Text`, `RichText`, `VirtualText`, `VirtualList`, `DataGrid`, `MediaStage`, `VectorCanvas`, `Button`, `Input`, `Badge`, `Icon`, `Divider`, `EmbeddedPreview`, `WebFrame`) plus standardized Chrome slots (`header_items`, `status_items`, `left_sidebar`, `inspector_sections`, `context_menu`).
   - Binary assets (`PNG`/`JPEG`/`SVG`/`Font`) MUST be placed in `view.blobs` (detached into zero-copy sidecar frames across C-ABI v2 / IPC — never base64-encoded inside JSON).
   - Keep plugins stateless across invocations by storing UI session state as compact JSON inside `view.session_state` (echoed back on `PluginRequest::Dispatch`).
3. **Default 0 WebView**:
   - Emit pure GPUI nodes (`MediaStage`, `VirtualText`, `VirtualList`, `DataGrid`, `RichText`, `VectorCanvas`) by default.
   - Emit `UiNode::WebFrame` ONLY on explicit user opt-in (e.g. HTML `WebView` mode) or when browser-only rendering is required (e.g. `.url` live page or SVGs matching `svg_requires_browser_renderer`).
4. **No Panics Across FFI Boundaries**:
   - Never `.unwrap()` or `.expect()` on untrusted file bytes, UTF-8 slices, XML/SVG strings, ZIP entries, or image headers inside a plugin handler.
   - Return structured `PluginResponse::Error` so `glimpse-viewer` attributes failures cleanly using the manifest's `repository` field and offers the built-in Hex fallback.
5. **Strict Memory & File-Size Bounds**:
   - Respect explicit preview byte caps (`MAX_IMAGE_BYTES`, `MAX_TEXT_BYTES`, etc.), preserve valid UTF-8 on byte truncation (`trim_incomplete_utf8_tail`), and check `cancel.is_cancelled()` during long loops.
6. **Zero Pre-Release Backward-Compatibility Baggage**:
   - Until v1.0 ships, **DO NOT** keep legacy ABI v1 shims or deprecated manifest fields — keep `RainVice/glimpse` and `RainVice/glimpse-plugin` cleanly synchronized.

---

## 2. Image & SVG Plugin Rules (`plugins/image`)

1. **UTF-8 Safe SVG Dimensions & Routing**:
   - Use `glimpse_plugin_sdk::{parse_svg_dimensions, parse_svg_viewbox}` for SVG dimensions, and keep browser-feature detection (`svg_requires_browser_renderer`) local inside `plugins/image`.
   - Simple SVGs render natively via GPUI `UiNode::MediaStage` (0 WebView); complex SVGs (`<foreignObject>`, `var(--)`, `color-mix()`, SMIL) route to `UiNode::WebFrame` with `wait_ipc_ready: true` and `window.ipc.postMessage('glimpse:ready')`.
2. **Lossless Rotation & EXIF Auto-Orientation**:
   - Preserve JPEG APP1 EXIF Orientation (`0x0112`, values 2–8) upright correction and lossless 90°/180°/270° SVG + raster rotation via `Dispatch("rotate_cw")`.

---

## 3. Core SDK Pinning & Dual-Repo Synchronization

1. **Pinned `glimpse-core` Commit (`Cargo.toml`)**:
   - `glimpse-core`, `glimpse-plugin-sdk`, and `glimpse-plugin` in workspace `Cargo.toml` are pinned to a verified `rev` of `https://github.com/RainVice/glimpse`.
   - Whenever `RainVice/glimpse` updates `glimpse-core` or `glimpse-plugin-sdk`, update all 3 `rev` entries in `glimpse-plugin/Cargo.toml` to the pushed `glimpse` commit SHA.
2. **Manifest Integrity**:
   - Every plugin under `plugins/<name>/manifest.toml` must declare valid `id = "dev.glimpse.<name>"`, `version`, `repository = "https://github.com/RainVice/glimpse-plugin"`, `runtime = "native"`, `entry_windows`, `entry_macos`, and at least one `[[capabilities]]` table.

---

## 4. Mandatory Verification & Release Packaging

1. **Mandatory Pre-Push Checks**:
   ```bash
   jq empty plugins.json
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo build --workspace
   cargo test --workspace
   ```
   All tests (including `native_smoke.rs` verifying all 13 compiled cdylibs + Capability Bus) and clippy checks MUST pass with zero warnings.
2. **Mandatory Packaging Workflow (`Release Plugins`)**:
   - After pushing to `RainVice/glimpse-plugin` `main`, ALWAYS trigger `.github/workflows/release.yml` (`Release Plugins`) so fresh Windows (`x86_64`) and macOS (`arm64`) `.glimpseplugin` packages + `.sha256` checksums are generated.
   - Once `glimpse-plugin` `main` is updated and verified, trigger `RainVice/glimpse`'s `Release Build` workflow so the main installer/portable/DMG bundles the newly built v2 plugins from `bundled-plugins.json`.
