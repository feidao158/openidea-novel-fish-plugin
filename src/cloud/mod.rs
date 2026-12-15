pub mod diagnostics;
pub mod engine;
pub mod model;
pub mod store;
#[cfg(test)]
mod tests;

use openidea_plugin::{Error, host};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const CONFIG_KEY: &str = "reader.cloud.connection.v1";

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub enabled: bool,
    pub provider: String,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub novels_prefix: String,
    pub access_key: String,
    pub secret_key: String,
    pub session_token: String,
    pub path_style: bool,
}

impl Config {
    pub fn recycle_prefix(&self) -> String {
        "recycle/".into()
    }
    pub fn validate(&self) -> Result<(), Error> {
        let endpoint = url::Url::parse(&self.endpoint)
            .map_err(|_| Error::Invalid("Endpoint 必须是完整的 HTTPS 地址".into()))?;
        if !["oss", "cos", "s3"].contains(&self.provider.as_str())
            || endpoint.scheme() != "https"
            || endpoint.host_str().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || endpoint.path() != "/"
            || self.region.is_empty()
            || self.region.len() > 80
            || !self
                .region
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || self.bucket.is_empty()
            || self.bucket.len() > 120
            || !self
                .bucket
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-.".contains(&b))
            || self.bucket.starts_with('.')
            || self.bucket.ends_with('.')
            || self.bucket.contains("..")
            || self.access_key.is_empty()
            || self.secret_key.is_empty()
            || self.access_key.len() > 256
            || self.secret_key.len() > 1024
            || self.session_token.len() > 16384
            || [&self.access_key, &self.secret_key, &self.session_token]
                .iter()
                .any(|s| s.chars().any(char::is_control) || s.contains("{{secret:"))
            || !valid_prefix(&self.prefix, false)
            || !valid_prefix(&self.novels_prefix, true)
            || self.prefix.starts_with(&self.recycle_prefix())
            || !self.novels_prefix.is_empty()
                && self.novels_prefix.starts_with(&self.recycle_prefix())
            || self.path_style && self.provider != "s3"
        {
            return Err(Error::Invalid(
                "云端参数无效，请检查厂商、区域、Bucket、目录与密钥".into(),
            ));
        }
        Ok(())
    }

    pub fn public(&self) -> Value {
        json!({ "enabled": self.enabled, "provider": self.provider, "endpoint": self.endpoint,
            "region": self.region, "bucket": self.bucket, "prefix": self.prefix,
            "novelsPrefix": self.novels_prefix, "accessKey": self.access_key, "pathStyle": self.path_style,
            "hasSecret": !self.secret_key.is_empty(), "hasToken": !self.session_token.is_empty() })
    }

    pub fn same_connection(&self, other: &Self) -> bool {
        self.scope() == other.scope()
            && self.novels_prefix == other.novels_prefix
            && self.access_key == other.access_key
            && self.secret_key == other.secret_key
            && self.session_token == other.session_token
    }

    pub fn scope(&self) -> String {
        store::sha256(
            format!(
                "{}|{}|{}|{}|{}|{}",
                self.provider,
                self.endpoint,
                self.bucket,
                self.region,
                self.prefix,
                self.path_style
            )
            .as_bytes(),
        )
    }
}

fn valid_prefix(prefix: &str, allow_empty: bool) -> bool {
    (allow_empty && prefix.is_empty() || !prefix.is_empty() && prefix.ends_with('/'))
        && prefix.len() <= 512
        && !prefix.starts_with('/')
        && !prefix.contains('\\')
        && !prefix.chars().any(char::is_control)
        && prefix.split('/').all(|part| part != "." && part != "..")
}

pub fn config() -> Result<Config, Error> {
    match host::storage::get(CONFIG_KEY)? {
        Some(value) => serde_json::from_str(&value)
            .map_err(|_| Error::Invalid("云端连接配置损坏，请重新配置".into())),
        None => Ok(Config {
            provider: "oss".into(),
            prefix: "novel-fish/v1/".into(),
            novels_prefix: "novels/".into(),
            ..Config::default()
        }),
    }
}

pub fn save_config(mut next: Config, clear_token: bool) -> Result<Value, Error> {
    let previous = config()?;
    next.endpoint = next.endpoint.trim_end_matches('/').to_string();
    let same_account = next.provider == previous.provider
        && next.endpoint == previous.endpoint
        && next.bucket == previous.bucket
        && next.access_key == previous.access_key;
    if same_account {
        if next.secret_key.is_empty() {
            next.secret_key = previous.secret_key.clone();
        }
        if next.session_token.is_empty() && !clear_token {
            next.session_token = previous.session_token;
        }
    }
    next.validate()?;
    host::storage::set(CONFIG_KEY, &crate::serialize(&next)?)?;
    engine::reset_session();
    Ok(next.public())
}

pub fn forget() -> Result<(), Error> {
    host::storage::delete(CONFIG_KEY)?;
    engine::reset_session();
    Ok(())
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}
