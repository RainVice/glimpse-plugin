use std::{
    io::Cursor,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, bail};
use glimpse_plugin_common::tr;
use glimpse_plugin_sdk::{Locale, UiTone};
use sha2::{Digest, Sha256};
use x509_parser::prelude::*;

#[derive(Debug)]
pub struct CertSummary {
    pub subject: String,
    pub issuer: String,
    pub serial: String,
    pub not_before: String,
    pub not_after: String,
    pub status_label: String,
    pub status_tone: UiTone,
    pub pubkey_info: String,
    pub sig_alg: String,
    pub sha256_fp: String,
    pub sans: Vec<String>,
    pub is_ca: bool,
}

#[derive(Debug, Default)]
pub struct CertBundleInfo {
    pub format_label: String,
    pub certs: Vec<CertSummary>,
    pub extra_fields: Vec<(String, String)>,
}

pub fn parse_cert_or_profile(bytes: &[u8], ext: &str, locale: Locale) -> Result<CertBundleInfo> {
    if ext == "mobileprovision" {
        return parse_mobileprovision(bytes, locale);
    }
    if matches!(ext, "p12" | "pfx") {
        let mut info = CertBundleInfo {
            format_label: tr(
                locale,
                "PKCS#12 密钥库 (P12/PFX)",
                "PKCS#12 金鑰庫 (P12/PFX)",
                "PKCS#12 キーストア (P12/PFX)",
                "PKCS#12 Keystore (P12/PFX)",
            )
            .to_string(),
            ..Default::default()
        };
        let is_der_seq = bytes.first() == Some(&0x30);
        info.extra_fields.push((
            tr(locale, "结构", "結構", "構造", "Structure").to_string(),
            if is_der_seq {
                tr(
                    locale,
                    "有效的 ASN.1 DER PKCS#12 容器（受密码保护）",
                    "有效的 ASN.1 DER PKCS#12 容器（受密碼保護）",
                    "有効な ASN.1 DER PKCS#12 コンテナ（パスワード保護）",
                    "Valid ASN.1 DER PKCS#12 Container (Password-protected)",
                )
                .to_string()
            } else {
                tr(
                    locale,
                    "未知二进制容器",
                    "未知二進位容器",
                    "不明なバイナリコンテナ",
                    "Unknown binary container",
                )
                .to_string()
            },
        ));
        info.extra_fields
            .push(("SHA-256".to_string(), sha256_hex(bytes)));
        return Ok(info);
    }

    // Try PEM first (may contain a full certificate chain)
    if let Ok(pems) = ::pem::parse_many(bytes)
        && !pems.is_empty()
    {
        let mut certs = Vec::new();
        for block in &pems {
            if block.tag().contains("CERTIFICATE")
                && let Ok(summary) = decode_x509_der(block.contents(), locale)
            {
                certs.push(summary);
            }
        }
        if !certs.is_empty() {
            let format_label = match locale {
                Locale::ZhCn => format!("X.509 PEM ({} 张证书)", certs.len()),
                Locale::ZhTw => format!("X.509 PEM ({} 張憑證)", certs.len()),
                Locale::Ja => format!("X.509 PEM ({} 件の証明書)", certs.len()),
                Locale::En => format!(
                    "X.509 PEM ({} cert{})",
                    certs.len(),
                    if certs.len() == 1 { "" } else { "s" }
                ),
            };
            return Ok(CertBundleInfo {
                format_label,
                certs,
                extra_fields: Vec::new(),
            });
        }
        // PEM key / CSR / other block
        let tags: Vec<String> = pems.iter().map(|p| p.tag().to_string()).collect();
        return Ok(CertBundleInfo {
            format_label: tr(
                locale,
                "PEM 数据块",
                "PEM 資料區塊",
                "PEM ブロック",
                "PEM Block",
            )
            .to_string(),
            certs: Vec::new(),
            extra_fields: vec![
                (
                    tr(
                        locale,
                        "PEM 块类型",
                        "PEM 區塊類型",
                        "PEM ブロック",
                        "PEM Blocks",
                    )
                    .to_string(),
                    tags.join(", "),
                ),
                ("SHA-256".to_string(), sha256_hex(bytes)),
            ],
        });
    }

    // Fallback: raw DER X.509 certificate
    let summary = decode_x509_der(bytes, locale)?;
    Ok(CertBundleInfo {
        format_label: tr(
            locale,
            "X.509 DER 证书",
            "X.509 DER 憑證",
            "X.509 DER 証明書",
            "X.509 DER Certificate",
        )
        .to_string(),
        certs: vec![summary],
        extra_fields: Vec::new(),
    })
}

fn decode_x509_der(der: &[u8], locale: Locale) -> Result<CertSummary> {
    let (_, cert) = X509Certificate::from_der(der)
        .map_err(|e| anyhow::anyhow!("X.509 DER decode error: {e}"))?;

    let now_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let nb = cert.validity().not_before.timestamp();
    let na = cert.validity().not_after.timestamp();

    let (status_label, status_tone) = if now_ts > na {
        let days = (now_ts - na) / 86_400;
        let lbl = match locale {
            Locale::ZhCn => format!("已过期（{days} 天前）"),
            Locale::ZhTw => format!("已過期（{days} 天前）"),
            Locale::Ja => format!("期限切れ（{days}日前）"),
            Locale::En => format!("Expired ({days}d ago)"),
        };
        (lbl, UiTone::Danger)
    } else if now_ts < nb {
        (
            tr(
                locale,
                "尚未生效",
                "尚未生效",
                "まだ有効ではありません",
                "Not Yet Valid",
            )
            .to_string(),
            UiTone::Warning,
        )
    } else {
        let days_left = (na - now_ts) / 86_400;
        if days_left <= 30 {
            let lbl = match locale {
                Locale::ZhCn => format!("即将过期（剩余 {days_left} 天）"),
                Locale::ZhTw => format!("即將過期（剩餘 {days_left} 天）"),
                Locale::Ja => format!("まもなく期限切れ（残り {days_left}日）"),
                Locale::En => format!("Expiring Soon ({days_left}d left)"),
            };
            (lbl, UiTone::Warning)
        } else {
            let lbl = match locale {
                Locale::ZhCn => format!("有效（剩余 {days_left} 天）"),
                Locale::ZhTw => format!("有效（剩餘 {days_left} 天）"),
                Locale::Ja => format!("有効（残り {days_left}日）"),
                Locale::En => format!("Valid ({days_left}d left)"),
            };
            (lbl, UiTone::Accent)
        }
    };

    let mut sans = Vec::new();
    if let Ok(Some(ext)) = cert.subject_alternative_name() {
        for name in &ext.value.general_names {
            match name {
                GeneralName::DNSName(d) => sans.push(format!("DNS:{d}")),
                GeneralName::RFC822Name(e) => sans.push(format!("Email:{e}")),
                GeneralName::URI(u) => sans.push(format!("URI:{u}")),
                GeneralName::IPAddress(ip) if ip.len() == 4 => {
                    sans.push(format!("IP:{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]));
                }
                _ => {}
            }
        }
    }

    let is_ca = cert
        .basic_constraints()
        .ok()
        .flatten()
        .is_some_and(|bc| bc.value.ca);

    let key_bits = cert
        .public_key()
        .parsed()
        .ok()
        .map(|k| k.key_size())
        .unwrap_or(0);
    let pk_alg = cert.public_key().algorithm.algorithm.to_id_string();
    let pubkey_info = if key_bits > 0 {
        format!("{pk_alg} ({key_bits}-bit)")
    } else {
        pk_alg
    };

    Ok(CertSummary {
        subject: cert.subject().to_string(),
        issuer: cert.issuer().to_string(),
        serial: cert.raw_serial_as_string(),
        not_before: cert.validity().not_before.to_string(),
        not_after: cert.validity().not_after.to_string(),
        status_label,
        status_tone,
        pubkey_info,
        sig_alg: cert.signature_algorithm.algorithm.to_id_string(),
        sha256_fp: sha256_hex(der),
        sans,
        is_ca,
    })
}

fn parse_mobileprovision(bytes: &[u8], locale: Locale) -> Result<CertBundleInfo> {
    let start_marker = b"<?xml";
    let end_marker = b"</plist>";
    let start = bytes
        .windows(start_marker.len())
        .position(|w| w == start_marker)
        .ok_or_else(|| anyhow::anyhow!("missing embedded plist XML in mobileprovision"))?;
    let end_rel = bytes[start..]
        .windows(end_marker.len())
        .position(|w| w == end_marker)
        .ok_or_else(|| anyhow::anyhow!("unterminated plist XML in mobileprovision"))?;
    let xml_slice = &bytes[start..start + end_rel + end_marker.len()];

    let plist::Value::Dictionary(dict) = plist::Value::from_reader(Cursor::new(xml_slice))? else {
        bail!("invalid mobileprovision plist dictionary");
    };

    let mut info = CertBundleInfo {
        format_label: tr(
            locale,
            "Apple 移动描述文件",
            "Apple 行動描述檔",
            "Apple プロビジョニングプロファイル",
            "Apple Mobile Provisioning Profile",
        )
        .to_string(),
        ..Default::default()
    };

    for (key, lbl) in [
        (
            "Name",
            tr(
                locale,
                "描述文件名称",
                "描述檔名稱",
                "プロファイル名",
                "Profile Name",
            ),
        ),
        (
            "AppIDName",
            tr(
                locale,
                "应用 ID 名称",
                "應用 ID 名稱",
                "App ID 名",
                "App ID Name",
            ),
        ),
        (
            "TeamName",
            tr(locale, "团队名称", "團隊名稱", "チーム名", "Team Name"),
        ),
        ("UUID", "UUID"),
    ] {
        if let Some(s) = dict.get(key).and_then(|v| v.as_string()) {
            info.extra_fields.push((lbl.to_string(), s.to_string()));
        }
    }
    if let Some(plist::Value::Array(teams)) = dict.get("TeamIdentifier") {
        let joined: Vec<&str> = teams.iter().filter_map(|v| v.as_string()).collect();
        if !joined.is_empty() {
            info.extra_fields.push((
                tr(locale, "团队 ID", "團隊 ID", "チーム ID", "Team ID").to_string(),
                joined.join(", "),
            ));
        }
    }
    if let Some(plist::Value::Date(d)) = dict.get("ExpirationDate") {
        info.extra_fields.push((
            tr(locale, "过期时间", "過期時間", "有効期限", "Expires").to_string(),
            d.to_xml_format(),
        ));
    }
    if let Some(plist::Value::Array(devs)) = dict.get("ProvisionedDevices") {
        info.extra_fields.push((
            tr(
                locale,
                "已注册设备数",
                "已註冊裝置數",
                "登録デバイス数",
                "Provisioned Devices",
            )
            .to_string(),
            devs.len().to_string(),
        ));
    }
    if let Some(plist::Value::Array(certs)) = dict.get("DeveloperCertificates") {
        for c in certs.iter().take(10) {
            if let Some(der) = c.as_data()
                && let Ok(summary) = decode_x509_der(der, locale)
            {
                info.certs.push(summary);
            }
        }
    }

    Ok(info)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}
