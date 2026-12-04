# Glimpse Plugins (`RainVice/glimpse-plugin`)

Official plugin workspace and community plugin registry for **[Glimpse](https://github.com/RainVice/glimpse)** (v2 Microkernel Plugin Architecture).

Every plugin in this repository is a first-class, standalone `.glimpseplugin` package under `plugins/`. Plugins speak Glimpse's format-blind **C-ABI v2** (`Open` / `Dispatch` / `InvokeCapability`), emit declarative GPU `UiNode` widget trees + standardized Chrome contributions, and share capabilities across plugins via the in-process `HostVTable` Capability Bus.

## Official Plugins (13)

| Plugin ID | Directory | Capabilities | Highlights |
| :--- | :--- | :--- | :--- |
| `dev.glimpse.archive` | [`plugins/archive`](plugins/archive) | `preview.open` | Collapsible tree & on-demand `EmbeddedPreview` extraction for ZIP, 7Z, TAR, GZ, BZ2, XZ, ZST, RAR |
| `dev.glimpse.audio` | [`plugins/audio`](plugins/audio) | `preview.open` | Audio metadata, embedded cover art, and native GPU `VectorCanvas` WAV PCM waveform |
| `dev.glimpse.design` | [`plugins/design`](plugins/design) | `preview.open` | Embedded thumbnail preview for Figma (`.fig`), Sketch, XMind, and Krita |
| `dev.glimpse.folder` | [`plugins/folder`](plugins/folder) | `preview.open` | Lazy-loading hierarchical directory tree with sort headers, subfolder counts & `EmbeddedPreview` split |
| `dev.glimpse.font` | [`plugins/font`](plugins/font) | `preview.open` | TrueType / OpenType / TTC font inspector with live native `FontAsset` waterfall & custom sample input |
| `dev.glimpse.formatter` | [`plugins/formatter`](plugins/formatter) | `text.transform`, `chrome.contribute` | Auto-contributes Header/StatusBar format actions; pretty-prints JSON/JSONC/JSONL, XML/SVG/HTML, CSS/SCSS/Less, JS/TS, SQL, TOML & Rust |
| `dev.glimpse.highlight` | [`plugins/highlight`](plugins/highlight) | `text.highlight`, `text.detect_language` | Shared 200+ language syntax highlighter (`two-face` / `bat` pack) + 3-tier automatic detection + `left_context` viewport slicing |
| `dev.glimpse.html` | [`plugins/html`](plugins/html) | `preview.open` | Fast native GPUI preview (0 WebView by default), on-demand `WebFrame`, HTML source, `.url` & `.lnk` redirect |
| `dev.glimpse.image` | [`plugins/image`](plugins/image) | `preview.open` | EXIF auto-orientation, lossless rotation, PNG/JPEG/GIF/WebP/PSD/TGA/HDR/DDS, pure GPU simple SVG + `WebFrame` complex SVG |
| `dev.glimpse.markdown` | [`plugins/markdown`](plugins/markdown) | `preview.open` | CommonMark + GFM tables/tasks, local & remote images, pure-Rust **Mermaid SVG** diagrams (`Diagram`/`Source` toggle), TOC & source mode |
| `dev.glimpse.pdf` | [`plugins/pdf`](plugins/pdf) | `preview.open` | Pure-Rust PDF rasterization (`hayro`) with continuous pages, lightbox zoom, thumbnails & outline sidebar |
| `dev.glimpse.table` | [`plugins/table`](plugins/table) | `preview.open` | Multi-sheet sortable spreadsheet & CSV/TSV `DataGrid` preview (`.xlsx`, `.xls`, `.xlsm`, `.ods`) |
| `dev.glimpse.text` | [`plugins/text`](plugins/text) | `preview.open` | 2D virtualized text/code preview, auto charset decoding, word wrap, minimap & shared highlighting |

## Zero-PR Community Plugin Registry

Third-party plugin authors never need to submit PRs to update versions or download URLs:

1. **Submit a PR once** adding a static pointer entry to [`plugins.json`](plugins.json):
   ```json
   {
     "id": "community.my-format",
     "repo": "your-name/glimpse-plugin-my-format"
   }
   ```
   No `version`, `url`, or `sha256` fields are stored in `plugins.json`.
2. **Release in your own repository**: attach `<id>-v<version>-<target>.glimpseplugin` (and optional `.sha256`) assets to your GitHub Release.
3. **Automatic Indexing**: [`.github/workflows/sync-index.yml`](.github/workflows/sync-index.yml) automatically queries GitHub Releases and publishes a rate-limit-free cached `index.json` to the `index` branch:
   ```text
   https://raw.githubusercontent.com/RainVice/glimpse-plugin/index/index.json
   ```

## Plugin Starter Templates

- [`templates/native-rust`](templates/native-rust) — Native C-ABI v2 (`cdylib`) Rust plugin starter
- [`templates/wasm-rust`](templates/wasm-rust) — Sandboxed WebAssembly (`wasm32-unknown-unknown`) Rust `inspector.extract` starter

## Building & Testing

```bash
jq empty plugins.json
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace
cargo test --workspace
```

## License

Dual-licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
