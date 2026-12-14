# Glimpse Plugins Engineering Constraints & Agent Guide (`AGENTS.md`)

> This file defines non-negotiable rules for developing, testing, syncing, and packaging official Glimpse v2 specialized plugins in `RainVice/glimpse-plugin`. Any contributor or AI coding agent working on this repository **MUST** follow every constraint below.

---

## 1. Glimpse v2 Specialized Plugin Architecture & Dependency Discipline

Glimpse core (`RainVice/glimpse`) builds in everyday formats directly in-process via `glimpse-builtin` (folders, text/code/JSON/CSV, 30-language syntax lexer, Markdown, images/SVG, ZIP/TAR/GZ, HTML/`.url`/`.lnk`, fonts, and OS-native PDF). `RainVice/glimpse-plugin` provides the **13 high-value specialized optional plugins** (`archive`, `binary`, `database`, `design`, `ebook`, `highlight`, `mail`, `media`, `mediainfo`, `model3d`, `office`, `package`, `utility`), any of which automatically override built-in handlers when installed.

1. **Single Optional Full Syntax Highlighter Plugin (`plugins/highlight`)**:
   - `plugins/highlight` (`dev.glimpse.highlight`) is the **ONLY** plugin allowed to depend on `two-face` / `syntect`.
   - It exports `text.highlight` (including `left_context` viewport slice warm-up and lazy `SyntaxSet` init deferred past `.log`/`.ps1`/`.iss`/`.mmd` zero-regex fast paths) and `text.detect_language` over C-ABI v2, upgrading core's built-in 30-language lexer to 200+ TextMate grammars when installed.
2. **Declarative Format-Blind `PluginView` + `UiNode` IR**:
   - Every preview plugin returns a `PluginView` built strictly from generic `UiNode` primitives plus standardized Chrome slots (`header_items`, `status_items`, `left_sidebar`, `inspector_sections`, `context_menu`).
   - Binary assets (`PNG`/`JPEG`/`TIFF`/`SVG`/`Font`) MUST be placed in `view.blobs` (detached into zero-copy sidecar frames across C-ABI v2 / IPC — never base64-encoded inside JSON).
   - Keep plugins stateless across invocations by storing compact JSON inside `view.session_state` (echoed back on `PluginRequest::Dispatch`).
   - **Never write persistent config/state files to disk** from plugins; host manages all persistence.
3. **Zero-Bloat Dependency & I/O Discipline**:
   - **Never pull the 14-codec `image` crate** just to read image dimensions or transcode formats GPUI already decodes natively (`PNG`, `JPEG`, `GIF`, `WebP`, `BMP`, `TIFF`, `ICO`, `EXR`, etc.):
     - Use `glimpse_plugin_common::io::sniff_image_dimensions(&[u8])` (zero-dep, zero-alloc header parser for PNG/JPEG/GIF/WebP/BMP/TIFF).
     - Pass embedded TIFF/PNG/JPEG/WebP blobs directly to GPUI `UiNode::MediaStage` without re-encoding.
     - Only enable `image = { default-features = false, features = ["png"] }` when encoding raw RGBA pixel buffers (e.g. Blender `TEST` thumbnails / `hayro` `.ai` rasterization).
   - **Never pull `zopfli` or `zlib-rs`**: workspace `zip` MUST keep `features = ["deflate-flate2"]` + `flate2 = { default-features = false, features = ["rust_backend"] }`.
   - **Always buffer archive I/O**: open ZIP/TAR/AR files via `glimpse_plugin_common::zip_util::open_zip_buffered` or `BufReader::with_capacity(64 * 1024, file)`, and scan ZIP central directories via `by_index_raw` before inflating a single winning entry.
   - **Lazy decoding on heavy documents**: decode only the active Excel worksheet, avoid full-table `COUNT(*)` scans across inactive SQLite tables on >32 MiB databases, and load email attachment bytes lazily on selection/save only.
4. **Release Profile Safety (`panic = "unwind"` Required)**:
   - `[profile.release]` uses `opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`, `strip = true`, with targeted `opt-level = 2` overrides for hot parser/codec crates.
   - **NEVER** set `panic = "abort"` in plugin release profiles — `glimpse-plugin-sdk`'s C-ABI v2 entrypoint relies on `std::panic::catch_unwind` to prevent unwinding across FFI.
5. **No Panics Across FFI Boundaries & Strict Memory Bounds**:
   - Never `.unwrap()` or `.expect()` on untrusted file bytes, UTF-8 slices, ZIP entries, XML, or binary headers inside a plugin handler.
   - Always use bounded reads (`read_bounded`, `read_zip_entry_bounded`), check `cancel.is_cancelled()` during long loops, and return structured `PluginResponse::Error`.
6. **Default 0 WebView**:
   - Emit pure GPUI nodes by default; emit `UiNode::WebFrame` ONLY when browser rendering is genuinely required (3D WebGL, sanitized HTML emails, or `NativeSurface` fallback).

---

## 2. Core SDK Pinning & Manifest Integrity

1. **Pinned `glimpse-core` Commit (`Cargo.toml`)**:
   - `glimpse-core`, `glimpse-plugin-sdk`, and `glimpse-plugin` in workspace `Cargo.toml` are pinned to a verified `rev` of `https://github.com/RainVice/glimpse`.
   - Whenever `RainVice/glimpse` changes `glimpse-core` IR or `glimpse-plugin-sdk` C-ABI, update all 3 `rev` entries in `glimpse-plugin/Cargo.toml` to the pushed `glimpse` commit SHA.
2. **Manifest Integrity**:
   - Every plugin under `plugins/<name>/manifest.toml` must declare valid `id = "dev.glimpse.<name>"`, `version`, `repository = "https://github.com/RainVice/glimpse-plugin"`, `runtime = "native"`, `entry_windows`, `entry_macos`, and at least one `[[capabilities]]` table.

---

## 3. Mandatory Verification & Release Packaging

1. **Mandatory Pre-Push Checks**:
   ```bash
   jq empty plugins.json
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo build --workspace
   cargo test --workspace
   ```
   All tests (including `native_smoke.rs` verifying all 13 compiled cdylibs + Capability Bus + `glimpse_surface_v1`) and clippy checks MUST pass with zero warnings.
2. **Decoupled Release Packaging (`Release Plugins`)**:
   - After pushing to `RainVice/glimpse-plugin` `main`, trigger `.github/workflows/release.yml` (`Release Plugins`) so fresh Windows (`x86_64`) and macOS (`arm64`) `.glimpseplugin` packages + `.sha256` checksums + `index.json` are published independently of `RainVice/glimpse`.
