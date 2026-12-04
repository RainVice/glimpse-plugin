# Glimpse Plugins (`RainVice/glimpse-plugin`)

Official plugin workspace and community plugin registry for **[Glimpse](https://github.com/RainVice/glimpse)**.

Every plugin in this repository is a first-class, standalone `.glimpseplugin` package under `plugins/`. This repository is completely independent of which plugins Glimpse chooses to bundle in its installers.

## Official Plugins

| Plugin ID | Directory | Highlights |
| :--- | :--- | :--- |
| `dev.glimpse.archive` | [`plugins/archive`](plugins/archive) | Collapsible tree & on-demand extraction for ZIP, 7Z, TAR, GZ, BZ2, XZ, ZST, RAR |
| `dev.glimpse.audio` | [`plugins/audio`](plugins/audio) | Audio metadata, embedded cover art, and WAV PCM waveform preview |
| `dev.glimpse.design` | [`plugins/design`](plugins/design) | Embedded thumbnail preview for Figma (`.fig`), Sketch, XMind, and Krita |
| `dev.glimpse.folder` | [`plugins/folder`](plugins/folder) | Lazy-loading hierarchical directory tree with sort headers, modified dates & split-pane preview |
| `dev.glimpse.font` | [`plugins/font`](plugins/font) | TrueType / OpenType / TTC font inspector with live native font-face waterfall |
| `dev.glimpse.formatter` | [`plugins/formatter`](plugins/formatter) | Standalone `formatter` plugin for pretty-printing JSON/JSONC/JSONL, XML/SVG/HTML, CSS/SCSS/Less, JS/TS/JSX/TSX, SQL, TOML & Rust |
| `dev.glimpse.html` | [`plugins/html`](plugins/html) | Fast structured preview, native WebView handoff, HTML source, `.url` & `.lnk` |
| `dev.glimpse.image` | [`plugins/image`](plugins/image) | EXIF auto-orientation, lossless rotation, PNG/JPEG/GIF/WebP/SVG/PSD/TGA/HDR/DDS |
| `dev.glimpse.markdown` | [`plugins/markdown`](plugins/markdown) | CommonMark + GFM tables/tasks, local & remote images, pure-Rust **Mermaid SVG** diagrams (`图表`/`源码` toggle), 200+ language code highlighting |
| `dev.glimpse.pdf` | [`plugins/pdf`](plugins/pdf) | Pure-Rust PDF rasterization (`hayro`) with continuous pages, thumbnails & bookmarks |
| `dev.glimpse.table` | [`plugins/table`](plugins/table) | Multi-sheet spreadsheet & CSV/TSV preview (`.xlsx`, `.xls`, `.xlsm`, `.ods`) |
| `dev.glimpse.text` | [`plugins/text`](plugins/text) | 200+ languages via `two-face` (`bat` syntax pack) + 3-tier automatic language detection + auto charset decoding |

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

- [`templates/native-rust`](templates/native-rust) — Native C-ABI v1 (`cdylib`) Rust plugin starter
- [`templates/wasm-rust`](templates/wasm-rust) — Sandboxed WebAssembly (`wasm32-unknown-unknown`) Rust plugin starter

## Building & Testing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace
cargo test --workspace
```

## License

Dual-licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
