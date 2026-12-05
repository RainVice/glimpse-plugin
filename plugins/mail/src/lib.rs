mod parser;

use anyhow::{Result, bail};
use glimpse_plugin_common::{
    CommonKey, DispatchOutcome, common_str, export_stateful_plugin,
    io::write_preview_temp_file,
    locale_of, tr,
    ui::{kv_section, notice_card},
    webview::build_html_shell,
};
use glimpse_plugin_sdk::{
    Align, CancelToken, DefaultCopy, Direction, EmbeddedTarget, EventTarget, FileProbe, HeaderItem,
    HostBridge, HostEffect, IconToken, Justify, ListItem, Locale, PluginView, RenderContext,
    SaveSource, SegmentOption, StatusItem, SurfaceStyle, TextSize, TextWeight, UiNode, UiTone,
    WebFrameSource, format_bytes,
};
use parser::{ParsedEmail, parse_email};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailSession {
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub selected_attachment: Option<usize>,
}

fn default_mode() -> String {
    "auto".to_string()
}

impl Default for MailSession {
    fn default() -> Self {
        Self {
            mode: default_mode(),
            selected_attachment: None,
        }
    }
}

fn dispatch_mail(
    probe: &FileProbe,
    session: &mut MailSession,
    event_id: &str,
    payload: Option<&str>,
    _ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<DispatchOutcome> {
    match event_id {
        "mode" => {
            if let Some(m) = payload {
                session.mode = m.to_string();
            }
            Ok(DispatchOutcome::Render)
        }
        "open_attachment" => {
            session.selected_attachment = payload.and_then(|s| s.parse::<usize>().ok());
            Ok(DispatchOutcome::Render)
        }
        "close_attachment" => {
            session.selected_attachment = None;
            Ok(DispatchOutcome::Render)
        }
        "save_attachment" => {
            let idx = payload
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or_else(|| anyhow::anyhow!("missing attachment index"))?;
            let ext = probe.extension.as_deref().unwrap_or("eml");
            let email = parse_email(&probe.path, ext, cancel)?;
            let att = email
                .attachments
                .get(idx)
                .ok_or_else(|| anyhow::anyhow!("attachment #{idx} not found"))?;
            let temp_path = write_preview_temp_file("mail-save", &att.name, &att.bytes)?;
            Ok(DispatchOutcome::Effects(vec![HostEffect::SaveFile {
                suggested_name: att.name.clone(),
                source: SaveSource::Path {
                    path: temp_path.to_string_lossy().into_owned(),
                },
            }]))
        }
        other => bail!("unknown mail event `{other}`"),
    }
}

pub fn open_mail(
    probe: &FileProbe,
    session: &MailSession,
    ctx: &RenderContext,
    _host: &HostBridge<'_>,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if probe.is_dir {
        bail!("mail plugin does not open directories");
    }
    if cancel.is_cancelled() {
        bail!("mail decode cancelled");
    }

    let locale = locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("eml");
    let email = match parse_email(&probe.path, ext, cancel) {
        Ok(e) => e,
        Err(err) => {
            let body = notice_card(
                IconToken::Info,
                tr(
                    locale,
                    "无法解析此邮件",
                    "無法解析此郵件",
                    "このメールを解析できません",
                    "Unable to parse email",
                ),
                format!("{err}"),
                UiTone::Warning,
            );
            let mut view = PluginView::new("dev.glimpse.mail", probe.file_name.clone(), body);
            view.title_icon = Some(IconToken::File);
            view.subtitle = Some(format!(
                "{} · {}",
                ext.to_ascii_uppercase(),
                format_bytes(probe.file_size)
            ));
            return Ok(view);
        }
    };

    build_mail_view(probe, session, email, ctx.dark_mode, locale)
}

fn build_mail_view(
    probe: &FileProbe,
    session: &MailSession,
    email: ParsedEmail,
    dark_mode: bool,
    locale: Locale,
) -> Result<PluginView> {
    let has_html = email.body_html.is_some();
    let has_text = email.body_text.is_some();
    let show_html = match session.mode.as_str() {
        "html" => has_html,
        "text" => false,
        _ => has_html && !has_text,
    };

    let subject = if email.subject.trim().is_empty() {
        tr(
            locale,
            "（无主题）",
            "（無主旨）",
            "（件名なし）",
            "(No Subject)",
        )
        .to_string()
    } else {
        email.subject.clone()
    };

    let mut header_rows = vec![UiNode::Text {
        text: subject.clone(),
        size: TextSize::Lg,
        weight: TextWeight::Semibold,
        tone: UiTone::Default,
        monospace: false,
        font_family: None,
        selectable: true,
        truncate: false,
    }];
    let mut add_hdr = |label: &str, val: &str| {
        if val.trim().is_empty() {
            return;
        }
        header_rows.push(UiNode::Stack {
            direction: Direction::Row,
            gap: 8.0,
            padding: 0.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: vec![
                UiNode::Text {
                    text: format!("{label}:"),
                    size: TextSize::Xs,
                    weight: TextWeight::Semibold,
                    tone: UiTone::Muted,
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: false,
                },
                UiNode::Text {
                    text: val.to_string(),
                    size: TextSize::Xs,
                    weight: TextWeight::Normal,
                    tone: UiTone::Default,
                    monospace: false,
                    font_family: None,
                    selectable: true,
                    truncate: true,
                },
            ],
        });
    };
    add_hdr(
        tr(locale, "发件人", "寄件者", "差出人", "From"),
        &email.from,
    );
    add_hdr(tr(locale, "收件人", "收件者", "宛先", "To"), &email.to);
    add_hdr(tr(locale, "抄送", "副本", "CC", "CC"), &email.cc);
    add_hdr(tr(locale, "日期", "日期", "日時", "Date"), &email.date);

    let header_card = UiNode::Stack {
        direction: Direction::Column,
        gap: 6.0,
        padding: 14.0,
        align: Align::Stretch,
        justify: Justify::Start,
        surface: SurfaceStyle::PanelHeader,
        border: true,
        rounded: false,
        fill: false,
        max_width: None,
        children: header_rows,
    };

    let content_node = if show_html && let Some(raw_html) = email.body_html.as_deref() {
        let head = r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data: cid:;">
<style>
html, body { overflow: auto !important; padding: 18px 22px; line-height: 1.65; }
img { max-width: 100%; height: auto; }
a { color: var(--accent); }
blockquote { border-left: 3px solid var(--border); margin: 8px 0; padding-left: 12px; color: var(--muted); }
</style>"#;
        let html = build_html_shell(dark_mode, &subject, head, raw_html, "");
        UiNode::WebFrame {
            id: "mail-html".to_string(),
            source: WebFrameSource::Html { html },
            checkerboard_bg: false,
            wait_ipc_ready: true,
        }
    } else {
        let plain = email
            .body_text
            .clone()
            .or_else(|| email.body_html.as_deref().map(strip_html))
            .unwrap_or_default();
        let items: Vec<ListItem> = plain
            .lines()
            .enumerate()
            .map(|(i, line)| ListItem {
                id: format!("mail-ln-{i}"),
                depth: 0,
                selected: false,
                searchable_text: line.to_string(),
                on_click: None,
                content: UiNode::Text {
                    text: if line.is_empty() {
                        " ".to_string()
                    } else {
                        line.to_string()
                    },
                    size: TextSize::Md,
                    weight: TextWeight::Normal,
                    tone: if line.trim_start().starts_with('>') {
                        UiTone::Muted
                    } else {
                        UiTone::Default
                    },
                    monospace: false,
                    font_family: None,
                    selectable: true,
                    truncate: false,
                },
            })
            .collect();
        UiNode::VirtualList {
            id: "mail-text-body".to_string(),
            items,
            fixed_item_height: None,
            empty_message: Some(
                tr(
                    locale,
                    "邮件正文为空",
                    "郵件內文為空",
                    "本文はありません",
                    "Empty message body",
                )
                .to_string(),
            ),
            max_content_width: Some(820.0),
            padding_x: Some(28.0),
            padding_y: Some(20.0),
            item_gap: Some(2.0),
        }
    };

    let mut left_children = vec![header_card, content_node];
    if !email.attachments.is_empty() {
        let mut att_buttons = vec![UiNode::Text {
            text: format!(
                "{} ({}):",
                tr(locale, "附件", "附件", "添付", "Attachments"),
                email.attachments.len()
            ),
            size: TextSize::Xs,
            weight: TextWeight::Semibold,
            tone: UiTone::Muted,
            monospace: false,
            font_family: None,
            selectable: false,
            truncate: false,
        }];
        for (idx, att) in email.attachments.iter().enumerate() {
            let active = session.selected_attachment == Some(idx);
            att_buttons.push(UiNode::Button {
                id: format!("mail-att-{idx}"),
                label: Some(format!(
                    "{} ({})",
                    att.name,
                    format_bytes(att.bytes.len() as u64)
                )),
                icon: Some(IconToken::File),
                custom_svg: None,
                tooltip: Some(att.content_type.clone()),
                primary: false,
                active,
                ghost: false,
                disabled: false,
                binding: None,
                action: EventTarget::plugin_with("open_attachment", idx.to_string()),
            });
            att_buttons.push(UiNode::Button {
                id: format!("mail-att-save-{idx}"),
                label: None,
                icon: Some(IconToken::Download),
                custom_svg: None,
                tooltip: Some(
                    tr(
                        locale,
                        "保存附件",
                        "儲存附件",
                        "添付ファイルを保存",
                        "Save Attachment",
                    )
                    .to_string(),
                ),
                primary: false,
                active: false,
                ghost: true,
                disabled: false,
                binding: None,
                action: EventTarget::plugin_with("save_attachment", idx.to_string()),
            });
        }
        left_children.push(UiNode::Stack {
            direction: Direction::Row,
            gap: 8.0,
            padding: 10.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::PanelHeader,
            border: true,
            rounded: false,
            fill: false,
            max_width: None,
            children: att_buttons,
        });
    }

    let main_pane = UiNode::Stack {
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
        children: left_children,
    };

    // If an attachment is selected, unpack to a safe preview temp file and split-preview via EmbeddedPreview!
    let body = if let Some(att_idx) = session.selected_attachment
        && let Some(att) = email.attachments.get(att_idx)
        && let Ok(temp_path) = write_preview_temp_file("mail", &att.name, &att.bytes)
    {
        UiNode::Split {
            id: "mail-att-split".to_string(),
            left_width: 440.0,
            min_left_width: 260.0,
            max_left_width: 720.0,
            left: Box::new(main_pane),
            right: Box::new(UiNode::EmbeddedPreview {
                slot_id: "mail-att-preview".to_string(),
                target: EmbeddedTarget::TempFile {
                    path: temp_path,
                    display_name: att.name.clone(),
                },
                title_override: Some(att.name.clone()),
                on_close: Some(EventTarget::plugin("close_attachment")),
            }),
        }
    } else {
        main_pane
    };

    let copy_text = email
        .body_text
        .clone()
        .unwrap_or_else(|| format!("{subject}\nFrom: {}\nTo: {}", email.from, email.to));

    let mut view = PluginView::new("dev.glimpse.mail", subject.clone(), body);
    view.title_icon = Some(IconToken::File);
    view.subtitle = Some(format!(
        "{} · {} attachments · {}",
        email.format_label,
        email.attachments.len(),
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(session).ok();
    view.default_copy = Some(DefaultCopy::Text {
        text: copy_text,
        toast: None,
    });

    if has_html && has_text {
        view.header_items.push(HeaderItem::Segmented {
            id: "mail-mode".to_string(),
            selected: if show_html { "html" } else { "text" }.to_string(),
            options: vec![
                SegmentOption {
                    value: "text".to_string(),
                    icon: Some(IconToken::File),
                    label: tr(locale, "纯文本", "純文字", "テキスト", "Text").to_string(),
                    tooltip: None,
                    action: EventTarget::plugin_with("mode", "text"),
                },
                SegmentOption {
                    value: "html".to_string(),
                    icon: Some(IconToken::Globe),
                    label: "HTML".to_string(),
                    tooltip: None,
                    action: EventTarget::plugin_with("mode", "html"),
                },
            ],
        });
    }

    let mut st_fmt = StatusItem::left("mail-fmt", email.format_label);
    st_fmt.priority = 10;
    let mut st_att = StatusItem::left(
        "mail-att",
        format!(
            "{} {}",
            email.attachments.len(),
            tr(locale, "个附件", "個附件", "件の添付", "attachments")
        ),
    );
    st_att.priority = 20;
    view.status_items.extend([st_fmt, st_att]);

    view.inspector_sections.push(kv_section(
        "mail-meta",
        tr(
            locale,
            "邮件信息",
            "郵件資訊",
            "メール情報",
            "Email Metadata",
        ),
        20,
        vec![
            (
                common_str(locale, CommonKey::Format).to_string(),
                email.format_label.to_string(),
            ),
            (
                tr(locale, "主题", "主旨", "件名", "Subject").to_string(),
                subject,
            ),
            (
                tr(locale, "发件人", "寄件者", "差出人", "From").to_string(),
                email.from,
            ),
            (
                tr(locale, "收件人", "收件者", "宛先", "To").to_string(),
                email.to,
            ),
            (
                tr(locale, "日期", "日期", "日時", "Date").to_string(),
                email.date,
            ),
            (
                tr(locale, "附件数", "附件數", "添付数", "Attachments").to_string(),
                email.attachments.len().to_string(),
            ),
            (
                common_str(locale, CommonKey::FileSize).to_string(),
                format_bytes(probe.file_size),
            ),
        ],
    ));

    Ok(view)
}

fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

export_stateful_plugin!("dev.glimpse.mail", MailSession, open_mail, dispatch_mail);

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn parses_eml_with_attachment_and_msg_compound_file() {
        let dir = std::env::temp_dir().join(format!("glimpse-mail-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Multipart EML with attachment
        let eml_path = dir.join("hello.eml");
        let eml = "From: Alice <alice@example.com>\r\n\
To: Bob <bob@example.com>\r\n\
Subject: Quarterly Report\r\n\
Date: Fri, 05 Dec 2026 10:00:00 +0000\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"BND\"\r\n\r\n\
--BND\r\n\
Content-Type: text/plain; charset=utf-8\r\n\r\n\
Hi Bob,\r\nPlease see attached.\r\n\
--BND\r\n\
Content-Type: text/plain; name=\"notes.txt\"\r\n\
Content-Disposition: attachment; filename=\"notes.txt\"\r\n\r\n\
Attachment payload!\r\n\
--BND--\r\n";
        std::fs::write(&eml_path, eml).unwrap();

        let probe = FileProbe::from_path(&eml_path).unwrap();
        let view = open_mail(
            &probe,
            &MailSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(view.title, "Quarterly Report");
        assert!(
            view.subtitle
                .as_deref()
                .unwrap_or("")
                .contains("1 attachments")
        );

        // Selecting attachment 0 produces Split + EmbeddedPreview
        let split_view = open_mail(
            &probe,
            &MailSession {
                selected_attachment: Some(0),
                ..Default::default()
            },
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(matches!(split_view.body, UiNode::Split { .. }));

        // Saving attachment 0 emits HostEffect::SaveFile pointing to extracted temp file
        let mut save_session = MailSession::default();
        let save_outcome = dispatch_mail(
            &probe,
            &mut save_session,
            "save_attachment",
            Some("0"),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(matches!(
            save_outcome,
            DispatchOutcome::Effects(ref effs)
                if matches!(
                    effs.first(),
                    Some(HostEffect::SaveFile { suggested_name, .. }) if suggested_name == "notes.txt"
                )
        ));

        // 2. Synthetic Outlook MSG OLE2 CFB file
        let msg_path = dir.join("outlook.msg");
        {
            let mut comp = cfb::create(&msg_path).unwrap();
            let subj_utf16: Vec<u8> = "MSG Subject"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            let body_utf16: Vec<u8> = "Hello from Outlook"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            comp.create_stream("/__substg1.0_0037001F")
                .unwrap()
                .write_all(&subj_utf16)
                .unwrap();
            comp.create_stream("/__substg1.0_1000001F")
                .unwrap()
                .write_all(&body_utf16)
                .unwrap();
            comp.flush().unwrap();
        }
        let msg_probe = FileProbe::from_path(&msg_path).unwrap();
        let msg_view = open_mail(
            &msg_probe,
            &MailSession::default(),
            &RenderContext::default(),
            &HostBridge::noop(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(msg_view.title, "MSG Subject");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
