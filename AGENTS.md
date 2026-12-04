# Glimpse Plugins Engineering Constraints & Agent Guide (`AGENTS.md`)

> This file defines non-negotiable rules for developing, testing, syncing, and packaging official Glimpse plugins in `RainVice/glimpse-plugin`. Any contributor or AI coding agent working on this repository **MUST** follow every constraint below.

---

## 1. Plugin Architecture & Dependency Discipline

1. **Zero Duplicate Syntax Highlighters**:
   - Individual plugins (`text`, `markdown`, `html`, etc.) **MUST NOT** embed `syntect` or `two-face`.
   - Syntax highlighting is centralized once inside `glimpse-worker` via `glimpse-highlight::enrich_document_highlights` so memory is never duplicated across plugin `.dll`/`.dylib` binaries and 100% is reclaimed when the worker exits.
2. **No Panics Across FFI Boundaries**:
   - Never use `.unwrap()` or `.expect()` on untrusted file bytes, UTF-8 slices, XML/SVG strings, ZIP entries, or image headers inside a plugin decoder.
   - Return structured `anyhow::Error` / `PluginResponse::Error` so `glimpse-viewer` attributes the failure to this plugin, displays the Error Diagnostic Panel with a Hex fallback button, and guides users to file an issue in `RainVice/glimpse-plugin`.
3. **Strict Memory & File-Size Bounds**:
   - Respect explicit preview byte caps (e.g., `MAX_IMAGE_BYTES`, `MAX_TEXT_BYTES`) and mark `truncated = true` with accurate `total_bytes` when a file exceeds the fast preview cap. Never silently drop content or trailing blocks without setting `truncated = true`.
   - Always check `cancel.is_cancelled()` during potentially long decode loops.
4. **Markdown & HTML Rich Inline Fidelity (`plugins/markdown`, `plugins/html`)**:
   - Store rich `InlineSpan` formatting (`Code`, `Bold`, `Italic`, `BoldItalic`, `Strike`, `Link`, `<br>` line breaks) directly as the single source of truth in table `headers`/`rows`, heading `spans`, blockquotes, and nested list items (`depth`).
5. **Standalone Code Formatter Plugin (`plugins/formatter`, `kind = "formatter"`)**:
   - Handles `PluginRequest::FormatSource` -> `PluginResponse::FormattedSource` inside disposable `glimpse-worker` using mature pure-Rust formatters (`sqlformat`, `taplo`, `prettyplease`/`syn`) plus streaming truncated-file-safe formatters for JSON/JSONC/JSONL, XML/SVG/HTML, CSS/SCSS/Less, and JS/TS/JSX/TSX.
   - Always tolerate truncated preview buffers gracefully (streaming or graceful fallback when AST parsing hits EOF).
6. **Zero Pre-Release Backward-Compatibility Baggage**:
   - Until an official v1.0 release ships, **DO NOT** keep duplicated legacy fields, old-schema fallbacks, or deprecated aliases — evolve `RainVice/glimpse` and `RainVice/glimpse-plugin` cleanly in lockstep.

---

## 2. Image & SVG Plugin Rules (`plugins/image`)

1. **UTF-8 Safe SVG Dimension Extraction**:
   - Use `glimpse_core::parse_svg_dimensions` (UTF-8 boundary safe, root `<svg ...>` tag aware, supports `viewBox`, non-`%` `width`/`height`, and inline `style`). Never slice raw SVG bytes blindly into `std::str::from_utf8`.
2. **Lossless Vector Rotation for SVG**:
   - `decode_rotated_image` MUST support real lossless 90°/180°/270° rotation for `ImageFormatKind::Svg` (rotating the coordinate space via `<g transform="...">`, swapping `viewBox`/`width`/`height` for 90°/270°, and updating metadata/subtitle) — never silently no-op on SVG rotation.
3. **EXIF Auto-Orientation**:
   - Preserve JPEG APP1 EXIF Orientation (`0x0112`, values 2–8) upright correction.

---

## 3. Core SDK Pinning & Dual-Repo Synchronization

1. **Pinned `glimpse-core` Commit (`Cargo.toml`)**:
   - `glimpse-core`, `glimpse-plugin-sdk`, `glimpse-plugin`, and `glimpse-highlight` in workspace `Cargo.toml` are pinned to a verified `rev` of `https://github.com/RainVice/glimpse`.
   - Whenever `RainVice/glimpse` updates `glimpse-core` or `glimpse-plugin-sdk`, update all 4 `rev` entries in `glimpse-plugin/Cargo.toml` to the pushed `glimpse` commit SHA and run `cargo test --workspace` + `cargo clippy --workspace --all-targets -- -D warnings`.
2. **Manifest Integrity**:
   - Every plugin under `plugins/<name>/manifest.toml` must declare valid `id = "dev.glimpse.<name>"`, `version`, `entry_windows`, `entry_macos`, `priority`, and accurate `extensions`/`mime_prefixes`.

---

## 4. Mandatory Verification & Release Packaging

1. **Mandatory Pre-Push Checks**:
   ```bash
   cargo test --workspace
   cargo clippy --workspace --all-targets -- -D warnings
   ```
   All tests and clippy checks MUST pass with zero warnings.
2. **Mandatory Packaging Workflow (`Release Plugins`)**:
   - Whenever ANY plugin or pinned `glimpse-core` revision changes in this repository, **ALWAYS** trigger `.github/workflows/release.yml` (`Release Plugins`) after pushing so fresh Windows (`x86_64`) and macOS (`arm64`) `.glimpseplugin` packages + `.sha256` checksums are generated and uploaded.
   - After `glimpse-plugin` `main` is updated and `Release Plugins` succeeds, trigger `RainVice/glimpse`'s `Release Build` workflow so the main installer/portable/DMG bundles the newly built plugins from `bundled-plugins.json`.
