# Glimpse 插件生态与官方仓库（`RainVice/glimpse-plugin`）

<p align="center">
  <strong><a href="https://github.com/RainVice/glimpse">Glimpse</a> 官方插件工作区与去中心化社区插件市场注册表</strong><br />
  基于格式盲 <b>C-ABI v2</b> 与通用硬件直出画布协议 <b><code>glimpse_surface_v1</code></b> 构建
</p>

---

## 设计理念

- **主程序零业务耦合**：主程序 `RainVice/glimpse` 仅负责窗口渲染与通用能力底座，全部 21 个格式预览与增强能力均以独立 `.glimpseplugin` 包的形式在此仓库维护与发版。
- **插件内全自驱引擎**：以统一音视频插件 [`dev.glimpse.media`](plugins/media)（内置可重定位 `libmpv` 硬解 + `WebFrame` 兜底）与统一 Office/表格插件 [`dev.glimpse.office`](plugins/office)（Windows `IPreviewHandler` / macOS `QLPreviewView` 原版排版 + 纯 Rust 速览与虚拟表格双引擎自动切换）为例，全部画布与控制栏均由插件通过 `glimpse_surface_v1` 与主程序通用 GPUI 积木自驱拼装。
- **跨插件能力总线 (`HostVTable`)**：支持插件之间通过 `text.highlight`、`text.transform`、`inspector.extract`、`chrome.contribute` 零拷贝协同，拒绝重复造轮子。

---

## 官方插件一览（共 21 个：14 核心推荐 + 7 市场自选）

| 插件 ID | 目录 | 分组 | 核心能力 | 主要亮点 |
| :--- | :--- | :---: | :--- | :--- |
| `dev.glimpse.folder` | [`plugins/folder`](plugins/folder) | 核心推荐 | `preview.open` | IDE 风格懒加载目录树、实时过滤、预算化递归统计、Git 仓库状态与右侧分栏预览 |
| `dev.glimpse.text` | [`plugins/text`](plugins/text) | 核心推荐 | `preview.open` | 真 2D 虚拟滚动代码与文本预览、自动编码识别、自动换行、缩略地图与 `.diff`/`.patch` 着色 |
| `dev.glimpse.highlight` | [`plugins/highlight`](plugins/highlight) | 核心推荐 | `text.highlight`, `text.detect_language` | 共享 200+ 编程语言语法高亮（`two-face`）与三层自动语言识别、视口按需着色 |
| `dev.glimpse.formatter` | [`plugins/formatter`](plugins/formatter) | 核心推荐 | `text.transform`, `chrome.contribute` | 自动向顶栏/状态栏注入一键格式化，支持 JSON/JSONC/XML/HTML/CSS/JS/TS/SQL/TOML/Rust |
| `dev.glimpse.markdown` | [`plugins/markdown`](plugins/markdown) | 核心推荐 | `preview.open` | 出版级 Markdown（GFM）、纯 Rust LaTeX 矢量公式、Mermaid/Draw.io/DOT/PlantUML 图表、`.ipynb`/`.adoc`/`.rst` |
| `dev.glimpse.pdf` | [`plugins/pdf`](plugins/pdf) | 核心推荐 | `preview.open` | 纯 Rust PDF 渲染（`hayro`）、16 页滑动窗懒加载、单页/双页并排阅读、文本搜索复制、缩略图与书签大纲 |
| `dev.glimpse.office` | [`plugins/office`](plugins/office) | 核心推荐 | `preview.open` + `glimpse_surface_v1` | **统一双引擎 Office 与表格**：覆盖 Word/PPT/Excel/ODF/RTF/CSV/TSV；Windows `IPreviewHandler`（含 WPS 接管关联自动救援 MS Office 与受保护视图一键解锁）/ macOS `QLPreviewView` 原版排版 + 纯 Rust 文档/多表 `DataGrid` 兜底与一键切换 |
| `dev.glimpse.ebook` | [`plugins/ebook`](plugins/ebook) | 核心推荐 | `preview.open` | EPUB/MOBI/AZW3/FB2 电子书阅读器 + CBZ/CBR/CB7/CBT 漫画 `PageFlow`（支持单页/双页跨页阅读） |
| `dev.glimpse.image` | [`plugins/image`](plugins/image) | 核心推荐 | `preview.open` | GPU 即时旋转/水平垂直翻转/1:1 原大、GIF/APNG/WebP 动图、AVIF/HEIC/EXR/RAW/PSD/SVG/Excalidraw、EXIF 与 AI 提示词 |
| `dev.glimpse.media` | [`plugins/media`](plugins/media) | 核心推荐 | `preview.open` + `glimpse_surface_v1` | **统一音视频引擎**：内置 `libmpv` 硬解（4K/HEVC/AV1/MKV/FLAC/APE/Opus）、默认暂停不自动播放、异步关键帧无声拖动、多音轨/字幕切换与 `WebFrame` 降级 |
| `dev.glimpse.mediainfo` | [`plugins/mediainfo`](plugins/mediainfo) | 核心推荐 | `inspector.extract` | 零开销媒体容器头探针，自动向音视频/图片属性检查器注入编码、分辨率、帧率、码率与采样率 |
| `dev.glimpse.archive` | [`plugins/archive`](plugins/archive) | 核心推荐 | `preview.open` | 免解压浏览 ZIP/7Z/TAR/GZ/BZ2/XZ/ZST/RAR/ISO/ASAR 目录树、加密徽章、分栏预览与单文件「另存为」 |
| `dev.glimpse.html` | [`plugins/html`](plugins/html) | 核心推荐 | `preview.open` | 极速 GPUI 原生结构预览（2 MiB）、按需 `WebFrame` 渲染、源码切换与 `.url`/`.lnk` 快捷方式穿透 |
| `dev.glimpse.font` | [`plugins/font`](plugins/font) | 核心推荐 | `preview.open` | TTF/OTF/TTC/WOFF/WOFF2 实时字形瀑布流、多字面切换与可复制 Unicode 字形网格 |
| `dev.glimpse.design` | [`plugins/design`](plugins/design) | 市场自选 | `preview.open` | 创意设计稿与思维导图：`.fig`、`.sketch`、`.xmind`、`.kra`、`.xd`、`.ai`、`.blend`、`.afdesign`、`.clip`、`.cdr`、`.pdn`、`.lottie` |
| `dev.glimpse.database` | [`plugins/database`](plugins/database) | 市场自选 | `preview.open` | 零污染只读 SQLite/DB/GPKG/MBTiles 浏览器（表侧栏、分页过滤、DDL Schema）及 Parquet 结构探针 |
| `dev.glimpse.mail` | [`plugins/mail`](plugins/mail) | 市场自选 | `preview.open` | RFC 5322 `.eml` 与 Outlook `.msg` 邮件预览、安全 HTML/纯文本切换、附件分栏预览与「保存附件」 |
| `dev.glimpse.model3d` | [`plugins/model3d`](plugins/model3d) | 市场自选 | `preview.open` | 离线 Three.js 3D PBR/骨骼动画预览（GLB/GLTF/VRM/OBJ/STL/PLY/3MF/FBX/DAE）、一键「保存 3D 截图」与纯 Rust DXF CAD 投影 |
| `dev.glimpse.package` | [`plugins/package`](plugins/package) | 市场自选 | `preview.open` | 应用安装包检查器：APK/AAB（纯 Rust AXML）、IPA、MSIX/APPX、MSI、DEB、RPM 与 DMG |
| `dev.glimpse.binary` | [`plugins/binary`](plugins/binary) | 市场自选 | `preview.open` | 可执行文件（PE/ELF/Mach-O/WASM）段表与导出、X.509 证书与 `.mobileprovision` 到期检查、Windows Minidump |
| `dev.glimpse.utility` | [`plugins/utility`](plugins/utility) | 市场自选 | `preview.open` | 五合一实用格式：BitTorrent（`.torrent` 磁力链）、字幕（`.srt`/`.vtt`/`.ass`）、日历/联系人（`.ics`/`.vcf`）、EPS/PS 与 `.chm` |

---

## 零 PR 社区插件注册机制

第三方开发者只需提交**一次**静态指针 PR，此后每次在自己仓库发版都会被自动收录更新：

1. **在 [`plugins.json`](plugins.json) 中登记一次插件指针**（无需填写版本号、下载地址或哈希）：
   ```json
   {
     "id": "community.my-format",
     "repo": "your-name/glimpse-plugin-my-format"
   }
   ```
2. **在自己的 GitHub 仓库发布 Release**：上传 `<id>-v<version>-<target>.glimpseplugin` 与 `.sha256` 校验文件（`<target>` 为 `windows-x64` / `macos-arm64` / `universal`）。
3. **自动索引同步**：[`.github/workflows/sync-index.yml`](.github/workflows/sync-index.yml) 会定时及在发版后自动抓取最新资产元数据，发布无速率限制的静态市场索引至 `index` 分支：
   ```text
   https://raw.githubusercontent.com/RainVice/glimpse-plugin/index/index.json
   ```

---

## 插件脚手架模板

- [`templates/native-rust`](templates/native-rust) — 原生 C-ABI v2（`cdylib`）Rust 插件起步模板（可按需追加 `export_native_surface!` 接入原生硬件画布）
- [`templates/wasm-rust`](templates/wasm-rust) — WebAssembly 沙箱（`wasm32-unknown-unknown`）Rust `inspector.extract` 起步模板

---

## 本地构建与全量验证

环境要求：Rust `1.92+`（Edition 2024）。

```bash
# 校验注册表 JSON 语法
jq empty plugins.json

# 运行格式、Clippy（零警告）、全量原生动态库构建与 22 插件端到端烟测
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace
cargo test --workspace
```

---

## 开源协议

本仓库采用 [MIT](LICENSE-MIT) 与 [Apache-2.0](LICENSE-APACHE) 双重开源协议，您可任选其一使用。
