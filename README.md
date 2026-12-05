# Glimpse Plugins (`RainVice/glimpse-plugin`)

Official plugin workspace and community plugin registry for **[Glimpse](https://github.com/RainVice/glimpse)** (v2 Microkernel Plugin Architecture).

Every plugin in this repository is a first-class, standalone `.glimpseplugin` package under `plugins/`. Plugins speak Glimpse's format-blind **C-ABI v2** (`Open` / `Dispatch` / `InvokeCapability`), emit declarative GPU `UiNode` widget trees + standardized Chrome contributions, and share capabilities across plugins via the in-process `HostVTable` Capability Bus.

## Official Plugins (23: 16 Bundled + 7 Marketplace)

| Plugin ID | Directory | Bundled | Capabilities | Highlights |
| :--- | :--- | :---: | :--- | :--- |
| `dev.glimpse.folder` | [`plugins/folder`](plugins/folder) | ✅ | `preview.open` | Lazy-loading directory tree, filter, budgeted recursive size, `.git` Inspector & `EmbeddedPreview` split |
| `dev.glimpse.text` | [`plugins/text`](plugins/text) | ✅ | `preview.open` | 2D virtualized text/code preview, auto charset decoding, word wrap, minimap, `.diff`/`.patch` colors & shared highlighting |
| `dev.glimpse.highlight` | [`plugins/highlight`](plugins/highlight) | ✅ | `text.highlight`, `text.detect_language` | Shared 200+ language syntax highlighter (`two-face` / `bat` pack) + 3-tier automatic detection + `left_context` viewport slicing |
| `dev.glimpse.formatter` | [`plugins/formatter`](plugins/formatter) | ✅ | `text.transform`, `chrome.contribute` | Auto-contributes Header/StatusBar format actions; pretty-prints JSON/JSONC/JSONL, XML/SVG/HTML, CSS/SCSS/Less, JS/TS, SQL, TOML & Rust |
| `dev.glimpse.markdown` | [`plugins/markdown`](plugins/markdown) | ✅ | `preview.open` | CommonMark + GFM, pure-Rust LaTeX SVG math (`mathra`), Mermaid/Draw.io/DOT/PlantUML diagrams, `.ipynb`/`.adoc`/`.rst`, TOC & source mode |
| `dev.glimpse.pdf` | [`plugins/pdf`](plugins/pdf) | ✅ | `preview.open` | Pure-Rust PDF rasterization (`hayro`) with 16-page sliding windows, searchable extracted text, encrypted-PDF notice, thumbnails & outline |
| `dev.glimpse.office` | [`plugins/office`](plugins/office) | ✅ | `preview.open` | Pure-Rust Word (`.docx`/`.docm`/`.odt`/`.rtf`) rich text/tables/TOC & PowerPoint (`.pptx`/`.pptm`/`.odp`) slide decks with speaker notes |
| `dev.glimpse.table` | [`plugins/table`](plugins/table) | ✅ | `preview.open` | Multi-sheet sortable Excel/ODS & 32 MiB CSV/TSV paginated `DataGrid` (200 rows/page) with live filter |
| `dev.glimpse.ebook` | [`plugins/ebook`](plugins/ebook) | ✅ | `preview.open` | EPUB/MOBI/AZW3/FB2 chapter TOC & rich reader + CBZ/CBR/CB7/CBT comic `PageFlow` viewer |
| `dev.glimpse.image` | [`plugins/image`](plugins/image) | ✅ | `preview.open` | EXIF camera Inspector, AI prompt metadata (SD/ComfyUI), animated GIF/APNG/WebP playback, EXR/RAW/Aseprite/Excalidraw/AVIF/HEIC/PSD/SVG |
| `dev.glimpse.video` | [`plugins/video`](plugins/video) | ✅ | `preview.open` | Hardware-accelerated streaming playback via `glimpse-local://` HTTP 206 (`MP4/MKV/MOV/WebM/AVI/FLV/TS/OGV/WMV`) with speed/loop/mute controls |
| `dev.glimpse.audio` | [`plugins/audio`](plugins/audio) | ✅ | `preview.open` | Real streaming audio playback with Web Audio real-time waveform & spectrum, metadata, album art & pure GPUI fallback mode |
| `dev.glimpse.mediainfo` | [`plugins/mediainfo`](plugins/mediainfo) | ✅ | `inspector.extract` | Zero-overhead media container header inspector injecting codec/resolution/FPS/bitrate/sample-rate into Inspector |
| `dev.glimpse.archive` | [`plugins/archive`](plugins/archive) | ✅ | `preview.open` | Collapsible tree, filter, encrypted badge & on-demand `EmbeddedPreview` for ZIP, 7Z, TAR, GZ, BZ2, XZ, ZST, RAR, ISO 9660 & Electron ASAR |
| `dev.glimpse.html` | [`plugins/html`](plugins/html) | ✅ | `preview.open` | Fast native GPUI preview (up to 2 MiB), on-demand `WebFrame`, HTML source, `.url` & `.lnk` redirect |
| `dev.glimpse.font` | [`plugins/font`](plugins/font) | ✅ | `preview.open` | TTF/OTF/TTC/OTC & WOFF/WOFF2 font inspector with native `FontAsset` waterfall, face switcher & Glyph Map tab |
| `dev.glimpse.design` | [`plugins/design`](plugins/design) | Marketplace | `preview.open` | Creative & mind-map previews: `.fig`, `.sketch`, `.xmind`, `.kra`, `.xd`, `.pdn`, `.cdr`, `.afdesign`, `.afphoto`, `.clip`, `.ai`, `.blend`, `.lottie` |
| `dev.glimpse.database` | [`plugins/database`](plugins/database) | Marketplace | `preview.open` | Read-only SQLite/GPKG/MBTiles table browser (paginated/sortable/filterable `DataGrid` + DDL schema) & pure-Rust Parquet footer/schema viewer |
| `dev.glimpse.mail` | [`plugins/mail`](plugins/mail) | Marketplace | `preview.open` | `.eml` & Outlook `.msg` viewer with header card, Text/HTML toggle & clickable attachments opening via `EmbeddedPreview` |
| `dev.glimpse.model3d` | [`plugins/model3d`](plugins/model3d) | Marketplace | `preview.open` | Offline bundled Three.js interactive 3D viewer (`GLB/GLTF/VRM/OBJ/STL/PLY/3MF/FBX/DAE`) with PBR/orbit/animations + pure-Rust DXF SVG & geometry Inspector |
| `dev.glimpse.package` | [`plugins/package`](plugins/package) | Marketplace | `preview.open` | App installer & package inspector: APK/AAB (pure-Rust AXML), IPA (`plist`), MSIX/APPX, MSI (`cfb`), DEB (`ar`), RPM & DMG |
| `dev.glimpse.binary` | [`plugins/binary`](plugins/binary) | Marketplace | `preview.open` | Executable/object (`PE/ELF/Mach-O/WASM`) sections & exports, X.509 certificates & `.mobileprovision` expiry status, Windows Minidump (`.dmp`/`.mdmp`) |
| `dev.glimpse.utility` | [`plugins/utility`](plugins/utility) | Marketplace | `preview.open` | 5-in-1 utility viewer: BitTorrent (`.torrent` + magnet link), Subtitles (`.srt`/`.vtt`/`.ass`/`.ssa`), Calendar/Contacts (`.ics`/`.vcf`), PostScript (`.eps`/`.ps`) & `.chm` |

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
