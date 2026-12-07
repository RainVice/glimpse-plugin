mod axml;
mod formats;

use std::{collections::HashSet, fs::File};

use anyhow::{Result, bail};
use formats::{PackageInfo, parse_package};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str, export_stateful_plugin,
    io::write_preview_temp_file,
    locale_of, tr,
    tree::{
        DirTreeEntry, FlattenTreeOptions, build_dir_tree, default_expanded_dirs, flatten_dir_tree,
    },
    ui::{filter_bar, kv_section, notice_card},
    zip_util::read_zip_entry_bounded,
};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EmbeddedTarget, EventTarget, FileProbe, GridColumn,
    HeaderItem, HostBridge, IconToken, Justify, Locale, MediaSource, PluginView, RenderContext,
    SegmentOption, StatusItem, SurfaceStyle, TableAlignment, TextSize, TextWeight, UiNode, UiTone,
    format_bytes,
};
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageSession {
    #[serde(default = "default_tab")]
    pub tab: String,
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub selected_file: Option<String>,
    #[serde(default)]
    pub expanded_dirs: Vec<String>,
    #[serde(default)]
    pub expand_all: bool,
    #[serde(default)]
    pub tree_customized: bool,
}

fn default_tab() -> String {
    "overview".to_string()
}

impl Default for PackageSession {
    fn default() -> Self {
        Self {
            tab: default_tab(),
            filter: String::new(),
            selected_file: None,
            expanded_dirs: Vec::new(),
            expand_all: false,
            tree_customized: false,
        }
    }
}

fn dispatch_package(
    _probe: &FileProbe,
    session: &mut PackageSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    _cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "tab" => {
            if let Some(t) = payload {
                session.tab = t.to_string();
            }
            Ok(DispatchOutcome::Render)
        }
        "filter" => {
            session.filter = payload.unwrap_or("").to_string();
            Ok(DispatchOutcome::Render)
        }
        "toggle_dir" => {
            if let Some(dir_key) = payload {
                session.tree_customized = true;
                session.expand_all = false;
                if let Some(pos) = session.expanded_dirs.iter().position(|d| d == dir_key) {
                    session.expanded_dirs.remove(pos);
                } else {
                    session.expanded_dirs.push(dir_key.to_string());
                }
            }
            Ok(DispatchOutcome::Render)
        }
        "expand_all" => {
            session.tree_customized = true;
            session.expand_all = true;
            session.expanded_dirs.clear();
            Ok(DispatchOutcome::Render)
        }
        "collapse_all" => {
            session.tree_customized = true;
            session.expand_all = false;
            session.expanded_dirs.clear();
            Ok(DispatchOutcome::Render)
        }
        "open_file" => {
            session.selected_file = payload.map(ToString::to_string);
            Ok(DispatchOutcome::Render)
        }
        "close_file" => {
            session.selected_file = None;
            Ok(DispatchOutcome::Render)
        }
        other => bail!("unknown package event `{other}`"),
    }
}

pub fn open_package(
    probe: &FileProbe,
    session: &PackageSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("package plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("package inspect cancelled");
    }

    let locale = locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("");
    let info = match parse_package(&probe.path, ext) {
        Ok(i) => i,
        Err(err) => {
            let body = notice_card(
                IconToken::Package,
                tr(
                    locale,
                    "无法解析此安装包",
                    "無法解析此安裝包",
                    "このパッケージを解析できません",
                    "Unable to inspect package",
                ),
                format!("{err}"),
                UiTone::Warning,
            );
            let mut view = PluginView::new("dev.glimpse.package", probe.file_name.clone(), body);
            view.title_icon = Some(IconToken::Package);
            view.subtitle = Some(format!(
                "{} · {}",
                ext.to_ascii_uppercase(),
                format_bytes(probe.file_size)
            ));
            return Ok(view);
        }
    };

    build_package_view(probe, session, info, locale)
}

fn build_package_view(
    probe: &FileProbe,
    session: &PackageSession,
    info: PackageInfo,
    locale: Locale,
) -> Result<PluginView> {
    let display_name = info
        .app_name
        .clone()
        .or_else(|| info.package_id.clone())
        .unwrap_or_else(|| probe.file_name.clone());

    let is_files_tab = session.tab == "files" && !info.files.is_empty();
    let mut effective_session = session.clone();
    let mut blobs = std::collections::HashMap::new();
    let icon_fmt = info.icon.as_ref().map(|(_, f)| *f);
    if let Some((bytes, _)) = info.icon {
        blobs.insert("pkg-icon".to_string(), bytes);
    }

    let body = if is_files_tab {
        let needle = session.filter.trim().to_ascii_lowercase();
        let filtered: Vec<&(String, u64)> = info
            .files
            .iter()
            .filter(|(name, _)| needle.is_empty() || name.to_ascii_lowercase().contains(&needle))
            .collect();

        let tree_entries: Vec<DirTreeEntry> = filtered
            .iter()
            .map(|(name, sz)| {
                let is_dir = name.ends_with('/') || name.ends_with('\\');
                DirTreeEntry {
                    path: name.clone(),
                    size: *sz,
                    compressed_size: None,
                    is_dir,
                    clickable: !is_dir && info.is_zip_extractable,
                }
            })
            .collect();
        let tree = build_dir_tree(&tree_entries);
        if !effective_session.tree_customized
            && !effective_session.expand_all
            && effective_session.expanded_dirs.is_empty()
        {
            let mut auto: Vec<String> = default_expanded_dirs(&tree).into_iter().collect();
            auto.sort();
            effective_session.expanded_dirs = auto;
            effective_session.tree_customized = true;
        }
        let expanded_set: HashSet<&str> = effective_session
            .expanded_dirs
            .iter()
            .map(String::as_str)
            .collect();
        let rows = flatten_dir_tree(
            &tree,
            &FlattenTreeOptions {
                expand_all: effective_session.expand_all || !needle.is_empty(),
                expanded: &expanded_set,
                selected_path: session.selected_file.as_deref(),
                compact_two_cols: true,
                locale,
                dir_event_id: "toggle_dir",
                file_event_id: "open_file",
            },
        );

        let columns = vec![
            GridColumn {
                id: "path".into(),
                label: tr(locale, "文件", "檔案", "ファイル", "File").into(),
                width_weight: 3.5,
                min_width: 180.0,
                max_width: None,
                align: TableAlignment::Left,
                sortable: false,
            },
            GridColumn {
                id: "size".into(),
                label: common_str(locale, CommonKey::FileSize).into(),
                width_weight: 0.0,
                min_width: 88.0,
                max_width: Some(124.0),
                align: TableAlignment::Right,
                sortable: false,
            },
        ];

        let grid_pane = UiNode::Stack {
            direction: Direction::Column,
            gap: 0.0,
            padding: 0.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: true,
            max_width: None,
            children: vec![
                filter_bar(
                    "pkg-filter",
                    session.filter.clone(),
                    common_str(locale, CommonKey::FilterPlaceholder),
                    "filter",
                    Some(format!("{}/{}", filtered.len(), info.total_entries)),
                ),
                UiNode::DataGrid {
                    id: "pkg-files-grid".to_string(),
                    columns,
                    rows,
                    sort_col: None,
                    sort_asc: true,
                    striped: false,
                    compact: false,
                    show_header: true,
                    on_sort: None,
                    empty_message: Some(common_str(locale, CommonKey::Empty).to_string()),
                },
            ],
        };

        if info.is_zip_extractable
            && let Some(sel) = session.selected_file.as_deref()
            && let Ok(temp_path) = extract_zip_member(&probe.path, sel)
        {
            UiNode::Split {
                id: "pkg-split".to_string(),
                left_width: 340.0,
                min_left_width: 220.0,
                max_left_width: 640.0,
                left: Box::new(grid_pane),
                right: Box::new(UiNode::EmbeddedPreview {
                    slot_id: "pkg-file-preview".to_string(),
                    target: EmbeddedTarget::TempFile {
                        path: temp_path,
                        display_name: sel.to_string(),
                    },
                    title_override: Some(sel.to_string()),
                    on_close: Some(EventTarget::plugin("close_file")),
                }),
            }
        } else {
            grid_pane
        }
    } else {
        // Overview tab
        let mut hero_children = Vec::new();
        if let Some(fmt) = icon_fmt {
            hero_children.push(UiNode::MediaStage {
                id: "pkg-hero-icon".to_string(),
                source: MediaSource::Blob {
                    blob_id: "pkg-icon".to_string(),
                    format: fmt,
                },
                width: Some(64),
                height: Some(64),
                interactive: false,
                max_height: Some(64.0),
                caption: None,
                on_click: None,
            });
        }
        let mut title_col = vec![UiNode::Text {
            text: display_name.clone(),
            size: TextSize::H2,
            weight: TextWeight::Bold,
            tone: UiTone::Default,
            monospace: false,
            font_family: None,
            selectable: true,
            truncate: false,
        }];
        if let Some(id) = &info.package_id {
            title_col.push(UiNode::Text {
                text: id.clone(),
                size: TextSize::Sm,
                weight: TextWeight::Normal,
                tone: UiTone::Muted,
                monospace: true,
                font_family: None,
                selectable: true,
                truncate: false,
            });
        }
        let mut badges = vec![UiNode::Badge {
            text: info.platform_label.to_string(),
            tone: UiTone::Accent,
        }];
        if let Some(v) = &info.version {
            badges.push(UiNode::Badge {
                text: format!("v{v}"),
                tone: UiTone::Default,
            });
        }
        if let Some(arch) = &info.architecture {
            badges.push(UiNode::Badge {
                text: arch.clone(),
                tone: UiTone::Muted,
            });
        }
        title_col.push(UiNode::Stack {
            direction: Direction::Row,
            gap: 6.0,
            padding: 0.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: badges,
        });
        hero_children.push(UiNode::Stack {
            direction: Direction::Column,
            gap: 4.0,
            padding: 0.0,
            align: Align::Start,
            justify: Justify::Center,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: true,
            max_width: None,
            children: title_col,
        });

        let mut cards = vec![UiNode::Stack {
            direction: Direction::Row,
            gap: 16.0,
            padding: 18.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::Card,
            border: true,
            rounded: true,
            fill: false,
            max_width: None,
            children: hero_children,
        }];

        if let Some(desc) = &info.description {
            cards.push(UiNode::Stack {
                direction: Direction::Column,
                gap: 6.0,
                padding: 14.0,
                align: Align::Stretch,
                justify: Justify::Start,
                surface: SurfaceStyle::Card,
                border: true,
                rounded: true,
                fill: false,
                max_width: None,
                children: vec![UiNode::Text {
                    text: desc.clone(),
                    size: TextSize::Md,
                    weight: TextWeight::Normal,
                    tone: UiTone::Default,
                    monospace: false,
                    font_family: None,
                    selectable: true,
                    truncate: false,
                }],
            });
        }

        if !info.permissions.is_empty() {
            let mut perm_nodes = vec![UiNode::Text {
                text: format!(
                    "{} ({})",
                    tr(
                        locale,
                        "声明权限",
                        "宣告權限",
                        "権限一覧",
                        "Declared Permissions"
                    ),
                    info.permissions.len()
                ),
                size: TextSize::Sm,
                weight: TextWeight::Semibold,
                tone: UiTone::Default,
                monospace: false,
                font_family: None,
                selectable: false,
                truncate: false,
            }];
            for p in info.permissions.iter().take(80) {
                perm_nodes.push(UiNode::Text {
                    text: format!("• {p}"),
                    size: TextSize::Xs,
                    weight: TextWeight::Normal,
                    tone: UiTone::Muted,
                    monospace: true,
                    font_family: None,
                    selectable: true,
                    truncate: true,
                });
            }
            cards.push(UiNode::Stack {
                direction: Direction::Column,
                gap: 4.0,
                padding: 14.0,
                align: Align::Stretch,
                justify: Justify::Start,
                surface: SurfaceStyle::Card,
                border: true,
                rounded: true,
                fill: false,
                max_width: None,
                children: perm_nodes,
            });
        }

        UiNode::Scroll {
            id: "pkg-overview-scroll".to_string(),
            horizontal: false,
            child: Box::new(UiNode::Stack {
                direction: Direction::Column,
                gap: 14.0,
                padding: 24.0,
                align: Align::Stretch,
                justify: Justify::Start,
                surface: SurfaceStyle::None,
                border: false,
                rounded: false,
                fill: false,
                max_width: Some(820.0),
                children: cards,
            }),
        }
    };

    let mut sub_parts = vec![info.platform_label.to_string()];
    if let Some(v) = &info.version {
        sub_parts.push(format!("v{v}"));
    }
    if info.total_entries > 0 {
        sub_parts.push(format!("{} files", info.total_entries));
    }
    sub_parts.push(format_bytes(probe.file_size));

    let mut view = PluginView::new("dev.glimpse.package", display_name.clone(), body);
    view.title_icon = Some(IconToken::Package);
    view.subtitle = Some(sub_parts.join(" · "));
    view.session_state = serde_json::to_string(session).ok();
    view.blobs = blobs;
    view.default_copy = Some(DefaultCopy::Text {
        text: format!(
            "{} {} ({})",
            display_name,
            info.version.as_deref().unwrap_or(""),
            info.package_id.as_deref().unwrap_or("")
        ),
        toast: None,
    });

    if !info.files.is_empty() {
        view.header_items.push(HeaderItem::Segmented {
            id: "pkg-tab".to_string(),
            selected: if is_files_tab { "files" } else { "overview" }.to_string(),
            options: vec![
                SegmentOption {
                    value: "overview".into(),
                    icon: Some(IconToken::Package),
                    label: common_str(locale, CommonKey::Overview).into(),
                    tooltip: None,
                    action: EventTarget::plugin_with("tab", "overview"),
                },
                SegmentOption {
                    value: "files".into(),
                    icon: Some(IconToken::Archive),
                    label: format!(
                        "{} ({})",
                        common_str(locale, CommonKey::Files),
                        info.total_entries
                    ),
                    tooltip: None,
                    action: EventTarget::plugin_with("tab", "files"),
                },
            ],
        });
    }
    if is_files_tab {
        let label = if effective_session.expand_all {
            tr(
                locale,
                "全部折叠",
                "全部摺疊",
                "すべて折りたたむ",
                "Collapse All",
            )
        } else {
            tr(locale, "全部展开", "全部展開", "すべて展開", "Expand All")
        };
        view.header_items.push(HeaderItem::Button {
            id: "pkg-tree-toggle".to_string(),
            icon: Some(if effective_session.expand_all {
                IconToken::ChevronsDownUp
            } else {
                IconToken::FolderOpen
            }),
            custom_svg: None,
            label: Some(label.to_string()),
            tooltip: Some(
                tr(
                    locale,
                    "展开或折叠安装包目录树",
                    "展開或摺疊安裝包目錄樹",
                    "パッケージのフォルダツリーを切替",
                    "Expand or collapse package folder tree",
                )
                .to_string(),
            ),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::plugin(if effective_session.expand_all {
                "collapse_all"
            } else {
                "expand_all"
            }),
        });
    }
    view.session_state = serde_json::to_string(&effective_session).ok();

    let mut st_fmt = StatusItem::left("pkg-fmt", info.platform_label);
    st_fmt.priority = 10;
    view.status_items.push(st_fmt);
    if let Some(v) = &info.version {
        let mut st_v = StatusItem::left("pkg-ver", format!("v{v}"));
        st_v.priority = 20;
        view.status_items.push(st_v);
    }

    let mut kv = vec![
        (
            common_str(locale, CommonKey::Format).to_string(),
            info.platform_label.to_string(),
        ),
        (
            common_str(locale, CommonKey::FileSize).to_string(),
            format_bytes(probe.file_size),
        ),
    ];
    if let Some(id) = info.package_id {
        kv.push(("Package ID".to_string(), id));
    }
    if let Some(v) = info.version {
        kv.push(("Version".to_string(), v));
    }
    if let Some(min) = info.min_os {
        kv.push(("Min OS".to_string(), min));
    }
    if let Some(arch) = info.architecture {
        kv.push(("Architecture".to_string(), arch));
    }
    for (k, v) in info.details {
        kv.push((k, v));
    }
    view.inspector_sections.push(kv_section(
        "pkg-meta",
        tr(
            locale,
            "安装包信息",
            "安裝包資訊",
            "パッケージ情報",
            "Package Info",
        ),
        20,
        kv,
    ));

    Ok(view)
}

fn extract_zip_member(
    archive_path: &std::path::Path,
    entry_name: &str,
) -> Result<std::path::PathBuf> {
    let file = File::open(archive_path)?;
    let mut zip = ZipArchive::new(file)?;
    let bytes = read_zip_entry_bounded(&mut zip, entry_name, 16 * 1024 * 1024)?;
    let leaf = entry_name.rsplit('/').next().unwrap_or("entry.bin");
    write_preview_temp_file("pkg", leaf, &bytes)
}

export_stateful_plugin!(
    "dev.glimpse.package",
    PackageSession,
    open_package,
    dispatch_package
);

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn write_zip(path: &std::path::Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut w = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in entries {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn inspects_ipa_msix_deb_rpm_and_dmg_packages() {
        let dir = std::env::temp_dir().join(format!("glimpse-pkg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. IPA with XML Info.plist
        let ipa_path = dir.join("demo.ipa");
        let plist_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <plist version="1.0"><dict>
          <key>CFBundleDisplayName</key><string>Glimpse iOS</string>
          <key>CFBundleIdentifier</key><string>dev.glimpse.ios</string>
          <key>CFBundleShortVersionString</key><string>2.1.0</string>
          <key>MinimumOSVersion</key><string>16.0</string>
          <key>NSCameraUsageDescription</key><string>Scan QR</string>
        </dict></plist>"#;
        write_zip(
            &ipa_path,
            &[("Payload/Glimpse.app/Info.plist", plist_xml.as_bytes())],
        );
        let ipa_view = open_package(
            &FileProbe::from_path(&ipa_path).unwrap(),
            &PackageSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(ipa_view.title, "Glimpse iOS");
        assert!(
            ipa_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("v2.1.0")
        );

        // 2. MSIX
        let msix_path = dir.join("app.msix");
        let appx = r#"<Package><Identity Name="Glimpse.Win" Version="1.0.5.0" ProcessorArchitecture="x64"/>
          <Properties><DisplayName>Glimpse Desktop</DisplayName></Properties>
          <Capabilities><Capability Name="internetClient"/></Capabilities></Package>"#;
        write_zip(&msix_path, &[("AppxManifest.xml", appx.as_bytes())]);
        let msix_view = open_package(
            &FileProbe::from_path(&msix_path).unwrap(),
            &PackageSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(msix_view.title, "Glimpse Desktop");

        // 3. DEB with ar + control.tar.gz
        let deb_path = dir.join("glimpse.deb");
        let mut tar_buf = Vec::new();
        {
            let mut tb = tar::Builder::new(&mut tar_buf);
            let ctrl = b"Package: glimpse-cli\nVersion: 1.2.3\nArchitecture: amd64\nDescription: Fast previewer\n";
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(ctrl.len() as u64);
            hdr.set_cksum();
            tb.append_data(&mut hdr, "./control", &ctrl[..]).unwrap();
            tb.finish().unwrap();
        }
        let mut gz_buf = Vec::new();
        {
            let mut enc =
                flate2::write::GzEncoder::new(&mut gz_buf, flate2::Compression::default());
            enc.write_all(&tar_buf).unwrap();
            enc.finish().unwrap();
        }
        {
            let mut ar_b = ar::Builder::new(File::create(&deb_path).unwrap());
            let mut h1 = ar::Header::new(b"debian-binary".to_vec(), 4);
            h1.set_mode(0o644);
            ar_b.append(&h1, &b"2.0\n"[..]).unwrap();
            let mut h2 = ar::Header::new(b"control.tar.gz".to_vec(), gz_buf.len() as u64);
            h2.set_mode(0o644);
            ar_b.append(&h2, &gz_buf[..]).unwrap();
        }
        let deb_view = open_package(
            &FileProbe::from_path(&deb_path).unwrap(),
            &PackageSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(deb_view.title, "glimpse-cli");
        assert!(
            deb_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("v1.2.3")
        );

        // 4. DMG with koly trailer
        let dmg_path = dir.join("installer.dmg");
        let mut koly = vec![0u8; 512];
        koly[0..4].copy_from_slice(b"koly");
        koly[4..8].copy_from_slice(&4u32.to_be_bytes());
        koly[492..500].copy_from_slice(&2048u64.to_be_bytes());
        std::fs::write(&dmg_path, koly).unwrap();
        let dmg_view = open_package(
            &FileProbe::from_path(&dmg_path).unwrap(),
            &PackageSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            dmg_view
                .subtitle
                .as_deref()
                .unwrap_or("")
                .contains("UDIF v4")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renders_package_files_tab_as_collapsible_folder_tree() {
        let dir = std::env::temp_dir().join(format!("glimpse-pkg-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ipa_path = dir.join("demo.ipa");
        write_zip(
            &ipa_path,
            &[
                ("Payload/Demo.app/Info.plist", b"<plist/>"),
                ("Payload/Demo.app/Assets/logo.png", b"PNG"),
                ("Payload/Demo.app/Frameworks/Core.dylib", b"BIN"),
            ],
        );
        let probe = FileProbe::from_path(&ipa_path).unwrap();

        // Files tab auto-expands single-wrapper chain Payload/Demo.app/ and builds hierarchical rows.
        let view = open_package(
            &probe,
            &PackageSession {
                tab: "files".to_string(),
                ..Default::default()
            },
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        let UiNode::Stack { children, .. } = view.body else {
            panic!("expected Stack body on files tab");
        };
        let Some(UiNode::DataGrid { rows, .. }) = children.get(1) else {
            panic!("expected DataGrid child");
        };
        assert!(rows.iter().any(|r| r.id == "dir:Payload" && r.depth == 0));
        assert!(
            rows.iter()
                .any(|r| r.id == "dir:Payload/Demo.app" && r.depth == 1)
        );
        assert!(
            rows.iter()
                .any(|r| r.id == "file:Payload/Demo.app/Info.plist" && r.depth == 2)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
