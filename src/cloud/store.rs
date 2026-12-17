use super::Config;
use hmac::{Hmac, Mac};
use openidea_plugin::{Error, HttpRequest, HttpResponse, host};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use time::{OffsetDateTime, macros::format_description};

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
fn sha1(bytes: &[u8]) -> String {
    hex(&sha1::Sha1::digest(bytes))
}
fn mac256(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts arbitrary keys");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}
fn mac1(key: &[u8], text: &str) -> String {
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(key).expect("HMAC accepts arbitrary keys");
    mac.update(text.as_bytes());
    hex(&mac.finalize().into_bytes())
}
pub fn encode(value: &str, keep_slash: bool) -> String {
    let mut result = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) || keep_slash && byte == b'/' {
            result.push(byte as char);
        } else {
            result.push_str(&format!("%{byte:02X}"));
        }
    }
    result
}

pub struct Store(pub Config);
pub struct ObjectData {
    pub bytes: Vec<u8>,
    pub etag: Option<String>,
}

impl Store {
    pub fn request(
        &self,
        method: &str,
        key: &str,
        query: &[(String, String)],
        body: Option<Vec<u8>>,
        at: OffsetDateTime,
    ) -> Result<HttpRequest, Error> {
        self.request_headers(method, key, query, body, at, BTreeMap::new())
    }

    fn request_headers(
        &self,
        method: &str,
        key: &str,
        query: &[(String, String)],
        body: Option<Vec<u8>>,
        at: OffsetDateTime,
        mut headers: BTreeMap<String, String>,
    ) -> Result<HttpRequest, Error> {
        self.0.validate()?;
        let config = &self.0;
        let mut endpoint = url::Url::parse(&config.endpoint)
            .map_err(|_| Error::Invalid("Endpoint 无效".into()))?;
        let endpoint_host = endpoint.host_str().unwrap_or_default().to_string();
        let bucket_host = format!("{}.", config.bucket);
        if !config.path_style && !endpoint_host.starts_with(&bucket_host) {
            endpoint
                .set_host(Some(&format!("{}.{endpoint_host}", config.bucket)))
                .map_err(|_| Error::Invalid("Bucket 域名无效".into()))?;
        }
        let host = match endpoint.port() {
            Some(port) => format!("{}:{port}", endpoint.host_str().unwrap_or_default()),
            None => endpoint.host_str().unwrap_or_default().to_string(),
        };
        let path = if config.path_style {
            format!("/{}/{key}", config.bucket)
        } else {
            format!("/{key}")
        };
        let canonical_uri = encode(&path, true);
        let mut pairs: Vec<_> = query
            .iter()
            .map(|(k, v)| (encode(k, false), encode(v, false)))
            .collect();
        pairs.sort();
        let canonical_query = pairs
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        let url = format!(
            "{}://{host}{canonical_uri}{}",
            endpoint.scheme(),
            if canonical_query.is_empty() {
                String::new()
            } else {
                format!("?{canonical_query}")
            }
        );
        let stamp = at
            .format(format_description!(
                "[year][month][day]T[hour][minute][second]Z"
            ))
            .map_err(|_| Error::Invalid("系统时间无效".into()))?;
        let date = &stamp[..8];
        headers.insert("host".to_string(), host);
        if method == "PUT" && body.is_some() {
            headers.insert("content-type".into(), "application/octet-stream".into());
        }
        let authorization = match config.provider.as_str() {
            "oss" => {
                headers.insert("x-oss-date".into(), stamp.clone());
                headers.insert("x-oss-content-sha256".into(), "UNSIGNED-PAYLOAD".into());
                if !config.session_token.is_empty() {
                    headers.insert("x-oss-security-token".into(), config.session_token.clone());
                }
                let additional = headers
                    .keys()
                    .filter(|name| {
                        !matches!(name.as_str(), "host" | "content-type" | "content-md5")
                            && !name.starts_with("x-oss-")
                    })
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(";");
                let canonical_headers = headers
                    .iter()
                    .filter(|(k, _)| k.as_str() != "host")
                    .map(|(k, v)| format!("{k}:{}\n", v.trim()))
                    .collect::<String>();
                let uri = encode(&format!("/{}/{key}", config.bucket), true);
                let canonical = format!(
                    "{method}\n{uri}\n{canonical_query}\n{canonical_headers}\n{additional}\nUNSIGNED-PAYLOAD"
                );
                let scope = format!("{date}/{}/oss/aliyun_v4_request", config.region);
                let to_sign = format!(
                    "OSS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
                    sha256(canonical.as_bytes())
                );
                let date_key = mac256(format!("aliyun_v4{}", config.secret_key).as_bytes(), date);
                let region_key = mac256(&date_key, &config.region);
                let service_key = mac256(&region_key, "oss");
                let signing_key = mac256(&service_key, "aliyun_v4_request");
                format!(
                    "OSS4-HMAC-SHA256 Credential={}/{scope},{}Signature={}",
                    config.access_key,
                    if additional.is_empty() {
                        String::new()
                    } else {
                        format!("AdditionalHeaders={additional},")
                    },
                    hex(&mac256(&signing_key, &to_sign))
                )
            }
            "cos" => {
                if !config.session_token.is_empty() {
                    headers.insert("x-cos-security-token".into(), config.session_token.clone());
                }
                let key_time =
                    format!("{};{}", at.unix_timestamp() - 60, at.unix_timestamp() + 900);
                let header_list = headers.keys().cloned().collect::<Vec<_>>().join(";");
                let http_headers = headers
                    .iter()
                    .map(|(k, v)| format!("{}={}", encode(k, false), encode(v.trim(), false)))
                    .collect::<Vec<_>>()
                    .join("&");
                let lower_query: BTreeMap<_, _> = query
                    .iter()
                    .map(|(k, v)| (k.to_lowercase(), v.clone()))
                    .collect();
                let param_list = lower_query.keys().cloned().collect::<Vec<_>>().join(";");
                let http_query = lower_query
                    .iter()
                    .map(|(k, v)| format!("{}={}", encode(k, false), encode(v, false)))
                    .collect::<Vec<_>>()
                    .join("&");
                // COS signs the decoded URI; URL encoding is applied only to the wire URL.
                let http_string = format!(
                    "{}\n{path}\n{http_query}\n{http_headers}\n",
                    method.to_lowercase()
                );
                let sign_key = mac1(config.secret_key.as_bytes(), &key_time);
                let to_sign = format!("sha1\n{key_time}\n{}\n", sha1(http_string.as_bytes()));
                format!(
                    "q-sign-algorithm=sha1&q-ak={}&q-sign-time={key_time}&q-key-time={key_time}&q-header-list={header_list}&q-url-param-list={param_list}&q-signature={}",
                    config.access_key,
                    mac1(sign_key.as_bytes(), &to_sign)
                )
            }
            _ => {
                let payload = sha256(body.as_deref().unwrap_or_default());
                headers.insert("x-amz-content-sha256".into(), payload.clone());
                headers.insert("x-amz-date".into(), stamp.clone());
                if !config.session_token.is_empty() {
                    headers.insert("x-amz-security-token".into(), config.session_token.clone());
                }
                let signed = headers.keys().cloned().collect::<Vec<_>>().join(";");
                let canonical_headers = headers
                    .iter()
                    .map(|(k, v)| format!("{k}:{}\n", v.trim()))
                    .collect::<String>();
                let canonical = format!(
                    "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed}\n{payload}"
                );
                let scope = format!("{date}/{}/s3/aws4_request", config.region);
                let to_sign = format!(
                    "AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
                    sha256(canonical.as_bytes())
                );
                let dk = mac256(format!("AWS4{}", config.secret_key).as_bytes(), date);
                let rk = mac256(&dk, &config.region);
                let sk = mac256(&rk, "s3");
                let key = mac256(&sk, "aws4_request");
                format!(
                    "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={}",
                    config.access_key,
                    hex(&mac256(&key, &to_sign))
                )
            }
        };
        headers.insert("authorization".into(), authorization);
        Ok(HttpRequest {
            method: method.into(),
            url,
            headers: headers.into_iter().collect(),
            body,
            timeout_ms: Some(4000),
        })
    }

    fn send(
        &self,
        method: &str,
        key: &str,
        query: &[(String, String)],
        body: Option<Vec<u8>>,
    ) -> Result<HttpResponse, Error> {
        self.send_headers(method, key, query, body, BTreeMap::new())
    }

    fn send_headers(
        &self,
        method: &str,
        key: &str,
        query: &[(String, String)],
        body: Option<Vec<u8>>,
        headers: BTreeMap<String, String>,
    ) -> Result<HttpResponse, Error> {
        let request = if headers.is_empty() {
            self.request(method, key, query, body, OffsetDateTime::now_utc())?
        } else {
            self.request_headers(method, key, query, body, OffsetDateTime::now_utc(), headers)?
        };
        // One bounded request per step fits the host's normal 5 s budget without a status-bar task.
        let response = host::fetch(&request)
            .map_err(|error| super::diagnostics::transport(&self.0, &request, error))?;
        if (200..300).contains(&response.status)
            || response.status == 404
                && ["GET", "DELETE"].contains(&method)
                && !key.is_empty()
                && query.is_empty()
        {
            super::diagnostics::clear();
            Ok(response)
        } else {
            Err(super::diagnostics::provider(&self.0, &request, &response))
        }
    }

    pub fn get(&self, key: &str) -> Result<Option<Vec<u8>>, Error> {
        Ok(self.get_object(key)?.map(|object| object.bytes))
    }
    pub fn get_object(&self, key: &str) -> Result<Option<ObjectData>, Error> {
        let response = self.send("GET", key, &[], None)?;
        if response.status == 404 {
            return Ok(None);
        }
        let etag = response
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("etag"))
            .map(|(_, value)| value.clone());
        Ok(Some(ObjectData {
            bytes: response.body,
            etag,
        }))
    }
    pub fn put(&self, key: &str, bytes: Vec<u8>) -> Result<(), Error> {
        self.send("PUT", key, &[], Some(bytes))?;
        Ok(())
    }
    pub fn delete(&self, key: &str) -> Result<(), Error> {
        self.send("DELETE", key, &[], None)?;
        Ok(())
    }
    pub fn delete_source(&self, key: &str, etag: Option<String>) -> Result<(), Error> {
        // A final GET cannot close the race with DELETE. Retain the original TXT
        // unless the endpoint guarantees an atomic If-Match delete for this ETag.
        // S3-compatible signing alone is not evidence of conditional-delete support.
        // https://docs.aws.amazon.com/AmazonS3/latest/userguide/conditional-deletes.html
        let Some(etag) = etag.filter(|value| {
            value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .is_some_and(|value| {
                    value
                        .bytes()
                        .all(|byte| byte == b'!' || (b'#'..=b'~').contains(&byte) || byte >= 0x80)
                })
        }) else {
            return Ok(());
        };
        if !self.supports_conditional_source_delete() {
            return Ok(());
        }
        let headers = BTreeMap::from([("if-match".into(), etag)]);
        self.send_headers("DELETE", key, &[], None, headers)?;
        Ok(())
    }
    fn supports_conditional_source_delete(&self) -> bool {
        if self.0.provider != "s3" {
            return false;
        }
        let Ok(endpoint) = url::Url::parse(&self.0.endpoint) else {
            return false;
        };
        if endpoint.scheme() != "https" || endpoint.port_or_known_default() != Some(443) {
            return false;
        }
        let host = endpoint.host_str().unwrap_or_default();
        // Restrict automatic source deletion to these AWS service endpoints.
        // OSS, COS, custom domains and other S3-compatible services keep the source.
        [
            "s3.amazonaws.com".to_string(),
            format!("s3.{}.amazonaws.com", self.0.region),
            format!("s3.{}.amazonaws.com.cn", self.0.region),
        ]
        .iter()
        .any(|service| {
            host == service || !self.0.path_style && host == format!("{}.{service}", self.0.bucket)
        })
    }
    pub fn copy(&self, source: &str, target: &str, etag: Option<String>) -> Result<(), Error> {
        let header = match self.0.provider.as_str() {
            "oss" => "x-oss-copy-source",
            "cos" => "x-cos-copy-source",
            _ => "x-amz-copy-source",
        };
        let source = if self.0.provider == "cos" {
            format!(
                "{}.cos.{}.myqcloud.com/{}",
                self.0.bucket,
                self.0.region,
                encode(source, true)
            )
        } else {
            encode(&format!("/{}/{source}", self.0.bucket), true)
        };
        let mut headers = BTreeMap::from([(header.into(), source)]);
        if let Some(etag) = etag {
            headers.insert(format!("{header}-if-match"), etag);
        }
        self.send_headers("PUT", target, &[], None, headers)?;
        Ok(())
    }
    pub fn list(&self, prefix: &str, cursor: &str) -> Result<Listing, Error> {
        let mut query = vec![
            ("prefix".into(), prefix.into()),
            ("max-keys".into(), "200".into()),
            ("encoding-type".into(), "url".into()),
        ];
        if self.0.provider == "cos" {
            if !cursor.is_empty() {
                query.push(("marker".into(), cursor.into()));
            }
        } else {
            query.push(("list-type".into(), "2".into()));
            if !cursor.is_empty() {
                query.push(("continuation-token".into(), cursor.into()));
            }
        }
        let response = self.send("GET", "", &query, None)?;
        parse_listing(&response.body, prefix)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Object {
    pub key: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default, rename = "ETag")]
    pub etag: String,
    #[serde(default)]
    pub last_modified: String,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawListing {
    #[serde(default, rename = "Contents")]
    contents: Vec<Object>,
    #[serde(default)]
    is_truncated: bool,
    #[serde(default)]
    next_continuation_token: String,
    #[serde(default)]
    next_marker: String,
    #[serde(default)]
    encoding_type: String,
}
pub struct Listing {
    pub objects: Vec<Object>,
    pub cursor: String,
}

fn decode(value: &str) -> Result<String, Error> {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let pair = value
                .get(i + 1..i + 3)
                .ok_or_else(|| Error::Invalid("云端对象名称编码无效".into()))?;
            out.push(
                u8::from_str_radix(pair, 16)
                    .map_err(|_| Error::Invalid("云端对象名称编码无效".into()))?,
            );
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| Error::Invalid("云端对象名称不是 UTF-8".into()))
}
fn parse_listing(bytes: &[u8], prefix: &str) -> Result<Listing, Error> {
    if bytes.len() > 2 * 1024 * 1024 {
        return Err(Error::Invalid("云端目录响应过大".into()));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Invalid("云端目录编码无效".into()))?;
    let raw: RawListing = quick_xml::de::from_str(text)
        .map_err(|_| Error::Invalid("云端返回了无法识别的目录".into()))?;
    let mut objects = raw.contents;
    if raw.encoding_type == "url" {
        for object in &mut objects {
            object.key = decode(&object.key)?;
        }
    }
    if objects.len() > 1000
        || objects.iter().any(|o| {
            !o.key.starts_with(prefix)
                || o.key.len() > 4096
                || o.key.split('/').any(|part| part == "." || part == "..")
        })
    {
        return Err(Error::Invalid("云端目录包含范围外对象".into()));
    }
    let cursor = if raw.is_truncated {
        if !raw.next_continuation_token.is_empty() {
            raw.next_continuation_token
        } else if !raw.next_marker.is_empty() {
            if raw.encoding_type == "url" {
                decode(&raw.next_marker)?
            } else {
                raw.next_marker
            }
        } else {
            objects.last().map(|o| o.key.clone()).unwrap_or_default()
        }
    } else {
        String::new()
    };
    if raw.is_truncated && cursor.is_empty() {
        return Err(Error::Invalid("云端目录分页信息缺失".into()));
    }
    Ok(Listing { objects, cursor })
}

// A non-UTF8 envelope prevents the SDK's UTF-8 secret-template expansion from interpreting novel text.
pub fn pack(bytes: &[u8]) -> Vec<u8> {
    [b"\xffNF1\n".as_slice(), bytes].concat()
}
pub fn unpack(bytes: &[u8]) -> Result<&[u8], Error> {
    bytes
        .strip_prefix(b"\xffNF1\n")
        .ok_or_else(|| Error::Invalid("云端阅读数据格式无效".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config(provider: &str) -> Config {
        Config {
            enabled: true,
            provider: provider.into(),
            endpoint: "https://objects.example.com".into(),
            region: "us-east-1".into(),
            bucket: "reader".into(),
            prefix: "novel-fish/v1/".into(),
            novels_prefix: "novels/".into(),
            access_key: "AKIDEXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            ..Config::default()
        }
    }
    #[test]
    fn validates_endpoints_and_redacts_saved_credentials() {
        let mut c = config("oss");
        c.validate().unwrap();
        let public = c.public().to_string();
        assert!(!public.contains(&c.secret_key));
        for bad in [
            "http://example.com",
            "https://user:password@example.com",
            "https://example.com/path",
            "https://example.com/?secret=bad",
        ] {
            c.endpoint = bad.into();
            assert!(c.validate().is_err());
        }
    }
    #[test]
    fn encodes_unicode_paths_and_preserves_plus_in_listing() {
        assert_eq!(
            encode("目录/书 +.txt", true),
            "%E7%9B%AE%E5%BD%95/%E4%B9%A6%20%2B.txt"
        );
        let xml = b"<ListBucketResult><EncodingType>url</EncodingType><IsTruncated>true</IsTruncated><Contents><Key>novels/a%2B%26.txt</Key><Size>12</Size><ETag>&quot;v1&quot;</ETag></Contents><NextContinuationToken>a&amp;b</NextContinuationToken></ListBucketResult>";
        let listing = parse_listing(xml, "novels/").unwrap();
        assert_eq!(listing.objects[0].key, "novels/a+&.txt");
        assert_eq!(listing.cursor, "a&b");
    }
    #[test]
    fn managed_payload_never_expands_host_secret_templates() {
        let bytes = pack(b"{{secret:novel-content}}");
        assert!(std::str::from_utf8(&bytes).is_err());
        assert_eq!(unpack(&bytes).unwrap(), b"{{secret:novel-content}}");
    }
    #[test]
    fn recycle_copy_uses_provider_headers_without_a_txt_request_body() {
        use openidea_plugin::{HttpResponse, mock::MockHost};
        let mock = MockHost::install().with_capabilities(&["storage", "net:*.example.com"]);
        mock.on_fetch(|_| {
            Ok(HttpResponse {
                status: 200,
                ..Default::default()
            })
        });
        for provider in ["oss", "cos", "s3"] {
            let store = Store(config(provider));
            store
                .copy(
                    "novels/原文 +.txt",
                    "recycle/原文 +.txt",
                    Some("\"original-etag\"".into()),
                )
                .unwrap();
            let requests = mock.requests();
            let copy = requests.last().unwrap();
            let prefix = if provider == "s3" { "amz" } else { provider };
            let header = format!("x-{prefix}-copy-source");
            let source = &copy
                .headers
                .iter()
                .find(|(name, _)| name == &header)
                .unwrap()
                .1;
            let path = "novels/%E5%8E%9F%E6%96%87%20%2B.txt";
            assert_eq!(
                *source,
                if provider == "cos" {
                    format!("reader.cos.us-east-1.myqcloud.com/{path}")
                } else {
                    format!("/reader/{path}")
                }
            );
            assert!(copy.body.is_none());
            assert!(
                copy.headers
                    .iter()
                    .any(|(name, value)| name == &format!("{header}-if-match")
                        && value == "\"original-etag\"")
            );
        }
    }
    #[test]
    fn source_delete_without_a_strong_etag_sends_no_request() {
        use openidea_plugin::{HttpResponse, mock::MockHost};
        let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
        mock.on_fetch(|_| {
            Ok(HttpResponse {
                status: 204,
                ..Default::default()
            })
        });
        let mut cfg = config("s3");
        cfg.endpoint = "https://s3.us-east-1.amazonaws.com".into();
        let store = Store(cfg);
        for etag in [
            None,
            Some(""),
            Some(" "),
            Some("*"),
            Some("W/\"weak\""),
            Some("\"one\", \"two\""),
        ] {
            store
                .delete_source("novels/source.txt", etag.map(str::to_string))
                .unwrap();
            assert!(
                mock.requests().is_empty(),
                "must retain source with ETag {etag:?}"
            );
        }
    }
    #[test]
    fn source_delete_on_endpoints_without_a_known_precondition_sends_no_request() {
        use openidea_plugin::{HttpResponse, mock::MockHost};
        let mock = MockHost::install().with_capabilities(&["storage", "net:*"]);
        mock.on_fetch(|_| {
            Ok(HttpResponse {
                status: 204,
                ..Default::default()
            })
        });
        for (provider, endpoint) in [
            ("oss", "https://oss-cn-hangzhou.aliyuncs.com"),
            ("cos", "https://cos.ap-guangzhou.myqcloud.com"),
            ("s3", "https://objects.example.com"),
            ("s3", "https://s3.us-east-1.amazonaws.com.example.com"),
            ("s3", "https://custom.amazonaws.com"),
            ("s3", "https://s3.us-east-1.amazonaws.com:9443"),
        ] {
            let mut cfg = config(provider);
            cfg.endpoint = endpoint.into();
            Store(cfg)
                .delete_source("novels/source.txt", Some("\"original-etag\"".into()))
                .unwrap();
            assert!(
                mock.requests().is_empty(),
                "must retain source on {provider} {endpoint}"
            );
        }
    }
    #[test]
    fn aws_source_delete_signs_and_sends_the_exact_etag_precondition() {
        use openidea_plugin::{HttpResponse, mock::MockHost};
        let mock = MockHost::install().with_capabilities(&[
            "storage",
            "net:*.amazonaws.com",
            "net:*.amazonaws.com.cn",
        ]);
        mock.on_fetch(|_| {
            Ok(HttpResponse {
                status: 204,
                ..Default::default()
            })
        });
        for (endpoint, region, path_style) in [
            ("https://s3.amazonaws.com", "us-east-1", false),
            ("https://s3.us-east-1.amazonaws.com", "us-east-1", true),
            (
                "https://reader.s3.eu-west-1.amazonaws.com",
                "eu-west-1",
                false,
            ),
            (
                "https://s3.cn-north-1.amazonaws.com.cn",
                "cn-north-1",
                false,
            ),
        ] {
            let mut cfg = config("s3");
            cfg.endpoint = endpoint.into();
            cfg.region = region.into();
            cfg.path_style = path_style;
            let before = mock.requests().len();
            Store(cfg)
                .delete_source("novels/source.txt", Some("\"original-etag\"".into()))
                .unwrap();
            let requests = mock.requests();
            assert_eq!(
                requests.len(),
                before + 1,
                "expected source DELETE to {endpoint}"
            );
            let delete = requests.last().unwrap();
            assert_eq!(delete.method, "DELETE");
            assert!(
                delete
                    .headers
                    .iter()
                    .any(|(name, value)| name == "if-match" && value == "\"original-etag\"")
            );
            assert!(
                delete
                    .headers
                    .iter()
                    .any(|(name, value)| name == "authorization" && value.contains(";if-match;"))
            );
        }
    }
    #[test]
    fn signing_is_deterministic_and_scoped_to_endpoint() {
        let at = time::macros::datetime!(2025-04-11 06:41:24 UTC);
        for provider in ["oss", "cos", "s3"] {
            let request = Store(config(provider))
                .request("GET", "novels/书 +.txt", &[], None, at)
                .unwrap();
            assert!(request.url.ends_with("/novels/%E4%B9%A6%20%2B.txt"));
            let auth = &request
                .headers
                .iter()
                .find(|(k, _)| k == "authorization")
                .unwrap()
                .1;
            assert!(!auth.contains("EXAMPLEKEY"));
            assert!(auth.len() > 100);
            assert_eq!(
                request,
                Store(config(provider))
                    .request("GET", "novels/书 +.txt", &[], None, at)
                    .unwrap()
            );
        }
    }

    #[test]
    fn signatures_match_independent_node_crypto_vectors() {
        let at = time::macros::datetime!(2025-04-11 06:41:24 UTC);
        let mut oss = config("oss");
        oss.secret_key = "yourAccessKeySecret".into();
        oss.region = "cn-hangzhou".into();
        let req = Store(oss)
            .request("PUT", "novels/test.bin", &[], Some(pack(b"test")), at)
            .unwrap();
        let auth = &req
            .headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .unwrap()
            .1;
        assert!(auth.ends_with("3d8e3a397e2b058880c6750a072691c7b87c9301231dc7dbccf504836f8ced41"));
        let req = Store(config("cos"))
            .request("GET", "novels/书 +.txt", &[], None, at)
            .unwrap();
        let auth = &req
            .headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .unwrap()
            .1;
        assert!(auth.ends_with("021c3cc627bdf3898c32f8df4569129bb8c3008f"));
        let mut s3 = config("s3");
        s3.bucket = "examplebucket".into();
        s3.endpoint = "https://s3.amazonaws.com".into();
        let req = Store(s3)
            .request(
                "GET",
                "test.txt",
                &[],
                None,
                time::macros::datetime!(2013-05-24 00:00 UTC),
            )
            .unwrap();
        let auth = &req
            .headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .unwrap()
            .1;
        assert!(auth.ends_with("14f6a0997b2b70a86f4726658a6575b5109092ccb5fd328f51b369c44b4ac958"));
    }
}
