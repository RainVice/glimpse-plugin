use glimpse_plugin_sdk::{Locale, RenderContext};

/// Resolves the active host [`Locale`] from a [`RenderContext`] (defaulting to English).
pub fn locale_of(ctx: &RenderContext) -> Locale {
    Locale::from_tag(&ctx.locale).unwrap_or(Locale::En)
}

/// Concise 4-locale selector (`zh-CN`, `zh-TW`, `ja`, `en`) replacing per-plugin 100-line i18n structs.
#[inline]
pub const fn tr(
    locale: Locale,
    zh_cn: &'static str,
    zh_tw: &'static str,
    ja: &'static str,
    en: &'static str,
) -> &'static str {
    match locale {
        Locale::ZhCn => zh_cn,
        Locale::ZhTw => zh_tw,
        Locale::Ja => ja,
        Locale::En => en,
    }
}

/// Frequently shared UI labels across all official Glimpse plugins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommonKey {
    FileSize,
    Format,
    Duration,
    Pages,
    Items,
    Truncated,
    Copy,
    CopyText,
    Copied,
    OpenDefault,
    Encrypted,
    FilterPlaceholder,
    PrevPage,
    NextPage,
    Source,
    Preview,
    Overview,
    Files,
    Empty,
    Metadata,
    Encoding,
    Dimensions,
    Codec,
    Bitrate,
    SampleRate,
    Channels,
    FrameRate,
    Container,
}

/// Returns the localized string for a shared [`CommonKey`].
pub const fn common_str(locale: Locale, key: CommonKey) -> &'static str {
    use CommonKey::*;
    match key {
        FileSize => tr(
            locale,
            "文件大小",
            "檔案大小",
            "ファイルサイズ",
            "File Size",
        ),
        Format => tr(locale, "格式", "格式", "形式", "Format"),
        Duration => tr(locale, "时长", "時長", "再生時間", "Duration"),
        Pages => tr(locale, "页数", "頁數", "ページ数", "Pages"),
        Items => tr(locale, "项目", "項目", "項目", "Items"),
        Truncated => tr(locale, "已截断", "已截斷", "省略あり", "Truncated"),
        Copy => tr(locale, "复制", "複製", "コピー", "Copy"),
        CopyText => tr(
            locale,
            "复制文本",
            "複製文字",
            "テキストをコピー",
            "Copy Text",
        ),
        Copied => tr(
            locale,
            "已复制到剪贴板",
            "已複製到剪貼簿",
            "コピーしました",
            "Copied to clipboard",
        ),
        OpenDefault => tr(
            locale,
            "用默认应用打开",
            "以預設應用開啟",
            "既定のアプリで開く",
            "Open in Default App",
        ),
        Encrypted => tr(locale, "已加密", "已加密", "暗号化済み", "Encrypted"),
        FilterPlaceholder => tr(
            locale,
            "筛选条目…",
            "篩選項目…",
            "項目を絞り込み…",
            "Filter items…",
        ),
        PrevPage => tr(locale, "上一页", "上一頁", "前のページ", "Previous Page"),
        NextPage => tr(locale, "下一页", "下一頁", "次のページ", "Next Page"),
        Source => tr(locale, "源码", "原始碼", "ソース", "Source"),
        Preview => tr(locale, "预览", "預覽", "プレビュー", "Preview"),
        Overview => tr(locale, "概览", "概覽", "概要", "Overview"),
        Files => tr(locale, "文件清单", "檔案清單", "ファイル一覧", "Files"),
        Empty => tr(locale, "暂无内容", "無內容", "内容がありません", "No items"),
        Metadata => tr(locale, "元数据", "中繼資料", "メタデータ", "Metadata"),
        Encoding => tr(locale, "编码", "編碼", "エンコーディング", "Encoding"),
        Dimensions => tr(locale, "尺寸", "尺寸", "サイズ", "Dimensions"),
        Codec => tr(locale, "编码格式", "編碼格式", "コーデック", "Codec"),
        Bitrate => tr(locale, "码率", "位元率", "ビットレート", "Bitrate"),
        SampleRate => tr(locale, "采样率", "取樣率", "サンプルレート", "Sample Rate"),
        Channels => tr(locale, "声道", "聲道", "チャンネル", "Channels"),
        FrameRate => tr(locale, "帧率", "幀率", "フレームレート", "Frame Rate"),
        Container => tr(locale, "容器", "容器", "コンテナ", "Container"),
    }
}
