use super::{Config, store};
use openidea_plugin::{Error, HttpRequest, HttpResponse, host};
use quick_xml::{
    Reader, Writer,
    events::{BytesText, Event},
};
use serde::{Deserialize, Serialize};

const KEY: &str = "reader.cloud.diagnostic.v1";
const MAX_RAW: usize = 16 * 1024;

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub stage: String,
    pub provider: String,
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub code: String,
    pub message: String,
    pub request_id: String,
    pub ec: String,
    pub request_time: String,
    pub hint: String,
    pub raw_response: String,
}

pub fn load() -> Result<Option<Diagnostic>, Error> {
    Ok(host::storage::get(KEY)?.and_then(|value| serde_json::from_str(&value).ok()))
}
pub fn clear() {
    let _ = host::storage::delete(KEY);
}
fn save(value: &Diagnostic) {
    if let Ok(text) = serde_json::to_string(value) {
        let _ = host::storage::set(KEY, &text);
    }
}

fn bounded(value: &str, max: usize) -> String {
    if value.len() <= max {
        return value.into();
    }
    let mut end = max;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[已截断]", &value[..end])
}

fn redact(value: &str, config: &Config, request: &HttpRequest) -> String {
    let mut secrets = vec![
        config.secret_key.clone(),
        config.session_token.clone(),
        config.access_key.clone(),
    ];
    for (name, value) in &request.headers {
        if name.eq_ignore_ascii_case("authorization") {
            secrets.push(value.clone());
            for marker in ["Signature=", "q-signature="] {
                if let Some((_, signature)) = value.split_once(marker) {
                    secrets.push(
                        signature
                            .split(['&', ',', ' '])
                            .next()
                            .unwrap_or_default()
                            .to_string(),
                    );
                }
            }
        }
    }
    secrets.retain(|s| !s.is_empty());
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut text = value.to_string();
    for secret in secrets {
        text = text.replace(&secret, "[REDACTED]");
        text = text.replace(&store::encode(&secret, false), "[REDACTED]");
        text = text.replace(
            &quick_xml::escape::escape(&secret).into_owned(),
            "[REDACTED]",
        );
    }
    bounded(&text, MAX_RAW)
}

fn sensitive(name: &[u8]) -> bool {
    matches!(
        String::from_utf8_lossy(name).to_ascii_lowercase().as_str(),
        "accesskeyid"
            | "awsaccesskeyid"
            | "accesskeysecret"
            | "secretkey"
            | "secretid"
            | "securitytoken"
            | "sessiontoken"
            | "token"
            | "signature"
            | "signatureprovided"
            | "authorization"
    )
}
fn safe_xml(value: &str) -> String {
    let mut reader = Reader::from_str(value);
    let mut writer = Writer::new(Vec::new());
    let mut hidden = 0usize;
    loop {
        let event = match reader.read_event() {
            Ok(Event::Eof) => break,
            Ok(event) => event,
            Err(_) => return value.into(),
        };
        let output = match event {
            Event::Start(_) if hidden > 0 => {
                hidden += 1;
                None
            }
            Event::End(_) if hidden > 1 => {
                hidden -= 1;
                None
            }
            Event::End(end) if hidden == 1 => {
                hidden = 0;
                Some(Event::End(end))
            }
            Event::Start(start) if sensitive(start.local_name().as_ref()) => {
                let _ = writer.write_event(Event::Start(start));
                let _ = writer.write_event(Event::Text(BytesText::new("[REDACTED]")));
                hidden = 1;
                None
            }
            _ if hidden > 0 => None,
            other => Some(other),
        };
        if let Some(output) = output
            && writer.write_event(output).is_err()
        {
            return value.into();
        }
    }
    String::from_utf8(writer.into_inner()).unwrap_or_default()
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct ProviderError {
    code: String,
    message: String,
    request_id: String,
    #[serde(rename = "EC")]
    ec: String,
}

fn base(config: &Config, request: &HttpRequest) -> Diagnostic {
    Diagnostic {
        provider: config.provider.clone(),
        method: request.method.clone(),
        url: request.url.clone(),
        request_time: time::OffsetDateTime::now_utc().to_string(),
        ..Diagnostic::default()
    }
}
fn header(response: &HttpResponse, names: &[&str]) -> String {
    response
        .headers
        .iter()
        .find(|(k, _)| names.iter().any(|name| k.eq_ignore_ascii_case(name)))
        .map(|(_, v)| v.clone())
        .unwrap_or_default()
}

pub fn provider(config: &Config, request: &HttpRequest, response: &HttpResponse) -> Error {
    let raw = String::from_utf8_lossy(&response.body);
    let parsed: ProviderError = if response.body.len() <= 128 * 1024 {
        quick_xml::de::from_str(&raw).unwrap_or_default()
    } else {
        ProviderError::default()
    };
    let mut d = base(config, request);
    d.stage = "provider".into();
    d.status = Some(response.status);
    d.code = redact(&parsed.code, config, request);
    d.message = redact(&parsed.message, config, request);
    d.request_id = redact(
        &if parsed.request_id.is_empty() {
            header(
                response,
                &["x-oss-request-id", "x-cos-request-id", "x-amz-request-id"],
            )
        } else {
            parsed.request_id
        },
        config,
        request,
    );
    d.ec = redact(&parsed.ec, config, request);
    d.hint = match d.code.as_str() {
        "AccessDenied" => "OSS/COS/S3 已收到请求；检查 RAM/CAM/IAM 的 Bucket 列举、目录读写权限；回收还需要 recycle/ 写入、源对象复制和 DeleteObject 权限",
        "InvalidAccessKeyId" => "检查 AccessKey ID 是否有效、已启用且属于正确账号",
        "SignatureDoesNotMatch" => "检查 Secret、Region 和请求签名；下面保留了厂商原始诊断",
        "SecurityTokenExpired" | "ExpiredToken" | "InvalidSecurityToken" | "InvalidToken" => {
            "临时 Token 无效或过期；长期 AccessKey 不需要填写会话 Token"
        }
        "RequestTimeTooSkewed" | "RequestExpired" => "检查本机系统时间并启用自动校时",
        "NoSuchBucket" => "检查 Bucket 名称、所属区域和 Endpoint",
        _ => match response.status {
            301 | 307 => "检查 Bucket 区域和 Endpoint",
            401 | 403 => "检查云端凭据、区域和 Bucket 权限",
            429 | 500..=599 => "服务暂时不可用，后台会自动重试",
            _ => "请结合厂商错误码和 RequestId 排查",
        },
    }
    .into();
    let safe = redact(&safe_xml(&raw), config, request);
    d.raw_response = bounded(&safe, MAX_RAW);
    let mut summary = format!("云端返回 HTTP {}", response.status);
    if !d.code.is_empty() {
        summary += &format!(" · {}", d.code);
    }
    if !d.message.is_empty() {
        summary += &format!("：{}", bounded(&d.message, 600));
    }
    if !d.request_id.is_empty() {
        summary += &format!("（RequestId: {}）", bounded(&d.request_id, 150));
    }
    save(&d);
    Error::Failed(summary)
}

pub fn transport(config: &Config, request: &HttpRequest, error: Error) -> Error {
    let mut d = base(config, request);
    let summary = match error {
        Error::Denied(capability) => {
            d.stage = "host-permission".into();
            d.code = "NetworkPermissionDenied".into();
            d.message = format!("OpenIDEA 拒绝网络访问：{capability}；请求尚未发送到云厂商");
            d.hint="打开 Settings → Plugins → 摸鱼阅读 → 权限，允许阿里云/腾讯云网络权限或授权目标主机，然后重试".into();
            d.message.clone()
        }
        Error::Cancelled => {
            d.stage = "transport".into();
            d.code = "Cancelled".into();
            d.message = "请求被取消或超时，尚未收到云厂商响应".into();
            d.message.clone()
        }
        other => {
            d.stage = "transport".into();
            d.code = "NetworkError".into();
            d.message = redact(&other.to_string(), config, request);
            d.hint = "检查 DNS、代理、防火墙和 HTTPS 连接；没有收到云厂商 HTTP 响应".into();
            format!("云端网络请求失败：{}", d.message)
        }
    };
    save(&d);
    Error::Failed(summary)
}
