use super::*;
use crate::{
    Main, Operation,
    state::{self, Book, Settings},
};
use openidea_plugin::{Error, HttpResponse, host, mock::MockHost};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

type Objects = Rc<RefCell<BTreeMap<String, Vec<u8>>>>;

#[test]
fn provider_failures_expose_actionable_details_and_redacted_original_response() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let mut config = cfg();
    config.provider = "oss".into();
    config.session_token = "private-session-token".into();
    mock.on_fetch(|_| Ok(HttpResponse {status:403,headers:vec![("x-oss-request-id".into(),"REQ-TEST-123".into())],
        body:b"<Error><Code>AccessDenied</Code><Message>Access denied by RAM policy.</Message><RequestId>REQ-TEST-123</RequestId><EC>0003-00000001</EC><AccessKeyId>test-access-id</AccessKeyId><SignatureProvided>private-signature</SignatureProvided><SecurityToken>private-session-token</SecurityToken><Debug>test-secret-do-not-echo</Debug></Error>".to_vec()}));
    let error = store::Store(config)
        .list("novel-fish/v1/", "")
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("AccessDenied"),
        "provider code must survive the HTTP boundary: {error}"
    );
    assert!(error.contains("Access denied by RAM policy."));
    assert!(error.contains("REQ-TEST-123"));
    let detail = engine::status().unwrap()["diagnostic"].clone();
    assert_eq!(detail["stage"], "provider");
    assert_eq!(detail["status"], 403);
    assert_eq!(detail["code"], "AccessDenied");
    assert_eq!(detail["requestId"], "REQ-TEST-123");
    assert!(detail["rawResponse"].as_str().unwrap().contains("<Error>"));
    let safe = detail.to_string();
    for secret in [
        "test-access-id",
        "test-secret-do-not-echo",
        "private-session-token",
        "private-signature",
    ] {
        assert!(!safe.contains(secret), "diagnostics must redact {secret}");
    }
}

#[test]
fn denied_host_network_permission_is_distinct_from_cloud_authentication() {
    let _mock = MockHost::install().with_capabilities(&["storage"]);
    let error = store::Store(cfg())
        .list("novel-fish/v1/", "")
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("net:reader.s3.us-east-1.amazonaws.com"),
        "missing IDE grant must be identified: {error}"
    );
    assert!(error.contains("OpenIDEA"));
    let detail = engine::status().unwrap()["diagnostic"].clone();
    assert_eq!(detail["stage"], "host-permission");
    assert!(
        detail["rawResponse"].as_str().unwrap().is_empty(),
        "no provider response exists when the host denies networking"
    );
}

#[test]
fn transport_errors_preserve_the_underlying_cause_and_provider_request_id_can_come_from_headers() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    mock.on_fetch(|_| {
        Err(Error::Failed(
            "DNS resolution failed for reader.objects.example.com".into(),
        ))
    });
    let error = store::Store(cfg())
        .list("novels/", "")
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("DNS resolution failed"));
    assert_eq!(
        engine::status().unwrap()["diagnostic"]["stage"],
        "transport"
    );
    mock.on_fetch(|_|Ok(HttpResponse{status:404,headers:vec![("X-Amz-Request-Id".into(),"HEADER-REQ-123".into())],body:b"<Error><Code>NoSuchBucket</Code><Message>The specified bucket does not exist.</Message></Error>".to_vec()}));
    let error = store::Store(cfg())
        .list("novels/", "")
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("NoSuchBucket"));
    assert!(error.contains("HEADER-REQ-123"));
    assert_eq!(engine::status().unwrap()["diagnostic"]["status"], 404);
    mock.on_fetch(|_| {
        Ok(HttpResponse {
            status: 200,
            headers: vec![],
            body: b"<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>".to_vec(),
        })
    });
    store::Store(cfg()).list("novels/", "").unwrap();
    assert!(
        engine::status().unwrap()["diagnostic"].is_null(),
        "successful requests remove stale failure details"
    );
}
fn cfg() -> Config {
    Config {
        enabled: true,
        provider: "s3".into(),
        endpoint: "https://s3.us-east-1.amazonaws.com".into(),
        region: "us-east-1".into(),
        bucket: "reader".into(),
        prefix: "novel-fish/v1/".into(),
        novels_prefix: "novels/".into(),
        access_key: "test-access-id".into(),
        secret_key: "test-secret-do-not-echo".into(),
        ..Config::default()
    }
}
fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn network(mock: &MockHost, objects: Objects, fail: Rc<Cell<bool>>) {
    network_fault(mock, objects, fail, Rc::new(Cell::new(0)));
}
fn network_fault(mock: &MockHost, objects: Objects, fail: Rc<Cell<bool>>, fault: Rc<Cell<u8>>) {
    mock.on_fetch(move |r|{
        if fail.get(){return Err(Error::Failed("network temporarily unavailable".into()));}
        let url=url::Url::parse(&r.url).unwrap();
        let key=percent_decode(url.path().trim_start_matches('/'));
        if fault.get() == 1 && r.method == "PUT" && key.starts_with("recycle/")
            || fault.get() == 2 && r.method == "DELETE" && key.starts_with("novels/") {
            return Ok(HttpResponse { status: 403, body: b"<Error><Code>AccessDenied</Code><Message>permission denied</Message></Error>".to_vec(), ..Default::default() });
        }
        if url.query().is_some(){
            let query:BTreeMap<_,_>=url.query_pairs().into_owned().collect();let prefix=&query["prefix"];
            let mut body="<ListBucketResult><IsTruncated>false</IsTruncated><EncodingType>url</EncodingType>".to_string();
            for (key,value) in objects.borrow().iter().filter(|(k,_)|k.starts_with(prefix)){
                body+=&format!("<Contents><Key>{}</Key><Size>{}</Size><ETag>{}</ETag><LastModified>2026-12-15T00:00:00Z</LastModified></Contents>",xml_escape(&store::encode(key,false)),value.len(),store::sha256(value));
            }
            body+="</ListBucketResult>";return Ok(HttpResponse{status:200,headers:vec![],body:body.into_bytes()});
        }
        if r.method=="PUT" {
            let copied = r.headers.iter().find(|(name, _)| name.ends_with("-copy-source"));
            let bytes = if let Some((_, source)) = copied {
                let source = percent_decode(source);
                let source = source.strip_prefix("/reader/").unwrap_or_else(|| source.split_once('/').unwrap().1).to_string();
                if let Some((_, expected)) = r.headers.iter().find(|(name, _)| name.ends_with("-copy-source-if-match"))
                    && objects.borrow().get(&source).is_none_or(|bytes| expected != &format!("\"{}\"", store::sha256(bytes))) {
                        return Ok(HttpResponse { status: 412, ..Default::default() });
                }
                objects.borrow().get(&source).cloned().unwrap()
            } else { r.body.clone().unwrap() };
            let bytes = if fault.get() == 3 && key.starts_with("recycle/") { b"corrupt copy".to_vec() } else { bytes };
            objects.borrow_mut().insert(key,bytes);return Ok(HttpResponse{status:200,..Default::default()});
        }
        if r.method=="DELETE" {
            if fault.get() != 5 && let Some((_, expected)) = r.headers.iter().find(|(name, _)| name == "if-match")
                && objects.borrow().get(&key).is_some_and(|bytes| expected != &format!("\"{}\"", store::sha256(bytes))) {
                    return Ok(HttpResponse { status: 412, ..Default::default() });
            }
            objects.borrow_mut().remove(&key);return Ok(HttpResponse{status:204,..Default::default()});
        }
        match objects.borrow().get(&key){Some(value)=>Ok(HttpResponse{status:200,body:value.clone(),headers:if fault.get() == 4 { vec![] } else { vec![("etag".into(),format!("\"{}\"",store::sha256(value)))] }}),None=>Ok(HttpResponse{status:404,..Default::default()})}
    });
}
fn percent_decode(value: &str) -> String {
    let mut out = Vec::new();
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(&value[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}
fn import(plugin: &mut Main, name: &str, text: &str) -> Book {
    let book = Book {
        id: engine::book_id(name, text),
        name: name.into(),
        encoding: "UTF-8".into(),
        length: text.encode_utf16().count() as u32,
    };
    let start = plugin
        .request(Operation::ImportStart {
            book: book.clone(),
            chunks: 1,
        })
        .unwrap();
    let token = start["token"].as_u64().unwrap();
    plugin
        .request(Operation::ImportChunk {
            token,
            index: 0,
            text: text.into(),
        })
        .unwrap();
    plugin.request(Operation::ImportFinish { token }).unwrap();
    book
}
fn sync(plugin: &mut Main) -> Result<serde_json::Value, Error> {
    plugin.request(Operation::CloudStart)?;
    for _ in 0..1000 {
        let value = plugin.request(Operation::CloudStep)?;
        if value["done"] == true {
            return Ok(value);
        }
    }
    panic!("sync failed to terminate")
}
fn fresh_device() {
    for key in host::storage::keys("reader.").unwrap() {
        host::storage::delete(&key).unwrap();
    }
    save_config(cfg(), false).unwrap();
}

fn snapshot() -> BTreeMap<String, String> {
    host::storage::keys("reader.")
        .unwrap()
        .into_iter()
        .map(|key| {
            let value = host::storage::get(&key).unwrap().unwrap();
            (key, value)
        })
        .collect()
}

fn restore_snapshot(data: BTreeMap<String, String>) {
    for key in host::storage::keys("reader.").unwrap() {
        host::storage::delete(&key).unwrap();
    }
    for (key, value) in data {
        host::storage::set(&key, &value).unwrap();
    }
}

#[test]
fn deleting_a_cloud_source_recycles_original_bytes_and_stale_devices_cannot_resurrect_it() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let original: Vec<u8> = [0xff, 0xfe]
        .into_iter()
        .chain(
            "第一章 原始\r\n\t正文😀"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        )
        .collect();
    let source_key = "novels/分类/原始 + 小说.txt";
    objects
        .borrow_mut()
        .insert(source_key.into(), original.clone());
    let mut a = Main::default();
    sync(&mut a).unwrap();
    let book = state::library().unwrap().books[0].book.clone();
    let stale = snapshot();
    a.request(Operation::DeleteBook {
        book_id: book.id.clone(),
    })
    .unwrap();
    assert!(state::library().unwrap().books.is_empty());
    sync(&mut a).unwrap();
    assert!(!objects.borrow().contains_key(source_key));
    let backups: Vec<_> = objects
        .borrow()
        .iter()
        .filter(|(key, _)| key.starts_with("recycle/"))
        .map(|(key, bytes)| (key.clone(), bytes.clone()))
        .collect();
    assert_eq!(backups.len(), 1);
    assert!(backups[0].0.ends_with("/原始 + 小说.txt"));
    assert_eq!(
        backups[0].1, original,
        "retain BOM, UTF-16, CRLF, tabs and emoji byte for byte"
    );
    let content_prefix = format!("{}books/{}/", cfg().prefix, book.id);
    assert!(
        !objects
            .borrow()
            .keys()
            .any(|key| key.starts_with(&content_prefix))
    );
    assert!(
        host::storage::keys(&format!("reader.book.v2.{}.", book.id))
            .unwrap()
            .is_empty()
    );
    assert!(state::pending_recycle(&book.id).unwrap().is_none());
    restore_snapshot(stale);
    let mut b = Main::default();
    b.request(Operation::Progress {
        book: book.clone(),
        offset: 3,
    })
    .unwrap();
    let requests_before = mock.requests().len();
    sync(&mut b).unwrap();
    assert!(state::library().unwrap().books.is_empty());
    assert!(
        host::storage::get(&state::progress_key(&book.id))
            .unwrap()
            .is_none()
    );
    assert!(
        !mock.requests()[requests_before..]
            .iter()
            .any(|request| request.method == "PUT" && request.url.contains("/books/"))
    );
    sync(&mut b).unwrap();
    fresh_device();
    sync(&mut Main::default()).unwrap();
    assert!(state::library().unwrap().books.is_empty());
    assert_eq!(
        objects
            .borrow()
            .iter()
            .filter(|(key, _)| key.starts_with("recycle/"))
            .count(),
        1
    );
}

#[test]
fn offline_deletion_retries_original_txt_backup_after_restart_before_removing_any_cloud_content() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    let fail = Rc::new(Cell::new(false));
    network(&mock, objects.clone(), fail.clone());
    save_config(cfg(), false).unwrap();
    let original = encoding_rs::GBK
        .encode("第一章\r\n本来就是 GBK 的正文")
        .0
        .into_owned();
    let key = "novels/离线.txt";
    objects.borrow_mut().insert(key.into(), original.clone());
    let mut plugin = Main::default();
    sync(&mut plugin).unwrap();
    let book = state::library().unwrap().books[0].book.clone();
    fail.set(true);
    plugin
        .request(Operation::DeleteBook {
            book_id: book.id.clone(),
        })
        .unwrap();
    assert!(sync(&mut plugin).is_err());
    assert!(state::pending_recycle(&book.id).unwrap().is_some());
    assert_eq!(objects.borrow()[key], original);
    assert!(objects.borrow().keys().any(|key| key.contains("/books/")));
    fail.set(false);
    sync(&mut Main::default()).unwrap();
    assert!(!objects.borrow().contains_key(key));
    assert!(
        objects
            .borrow()
            .iter()
            .any(|(key, bytes)| key.starts_with("recycle/") && *bytes == original)
    );
    assert!(state::pending_recycle(&book.id).unwrap().is_none());
}

#[test]
fn local_import_with_cloud_connection_gets_a_readable_txt_backup_even_before_its_first_sync() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let text = "第一章\n尚未同步也能回收😀";
    let mut plugin = Main::default();
    let book = import(&mut plugin, "本地.txt", text);
    plugin
        .request(Operation::DeleteBook {
            book_id: book.id.clone(),
        })
        .unwrap();
    sync(&mut plugin).unwrap();
    assert!(
        objects
            .borrow()
            .iter()
            .any(|(key, bytes)| key.starts_with("recycle/")
                && key.ends_with("/本地.txt")
                && bytes == text.as_bytes())
    );
    assert!(!objects.borrow().keys().any(|key| key.contains("/books/")));
    assert!(
        host::storage::keys(&format!("reader.book.v2.{}.", book.id))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn deleting_an_old_version_keeps_the_changed_source_and_reimport_can_restore_a_deleted_book() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let key = "novels/更新.txt";
    let old = "第一章\n旧版本";
    let new = "第一章\n新版本";
    objects
        .borrow_mut()
        .insert(key.into(), old.as_bytes().to_vec());
    let mut plugin = Main::default();
    sync(&mut plugin).unwrap();
    let book = state::library().unwrap().books[0].book.clone();
    plugin
        .request(Operation::DeleteBook {
            book_id: book.id.clone(),
        })
        .unwrap();
    objects
        .borrow_mut()
        .insert(key.into(), new.as_bytes().to_vec());
    sync(&mut plugin).unwrap();
    assert_eq!(objects.borrow()[key], new.as_bytes());
    assert_eq!(state::library().unwrap().books.len(), 1);
    assert!(
        objects
            .borrow()
            .iter()
            .any(|(key, bytes)| key.starts_with("recycle/") && bytes == old.as_bytes())
    );
    import(&mut plugin, "更新.txt", old);
    sync(&mut plugin).unwrap();
    assert_eq!(state::library().unwrap().books.len(), 2);
    assert!(!model::load().unwrap().is_deleted(&book.id));
    fresh_device();
    sync(&mut Main::default()).unwrap();
    assert_eq!(state::library().unwrap().books.len(), 2);
}

#[test]
fn deletion_during_an_upload_does_not_publish_or_recreate_deleted_content() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let mut plugin = Main::default();
    let book = import(&mut plugin, "上传中.txt", &"第一章\n正文😀\n".repeat(8000));
    plugin.request(Operation::CloudStart).unwrap();
    for _ in 0..100 {
        plugin.request(Operation::CloudStep).unwrap();
        if objects.borrow().keys().any(|key| key.contains("/books/")) {
            break;
        }
    }
    plugin
        .request(Operation::DeleteBook {
            book_id: book.id.clone(),
        })
        .unwrap();
    for _ in 0..1000 {
        if plugin.request(Operation::CloudStep).unwrap()["done"] == true {
            break;
        }
    }
    assert!(state::library().unwrap().books.is_empty());
    assert!(!objects.borrow().keys().any(|key| key.contains("/books/")));
    assert!(
        objects
            .borrow()
            .keys()
            .any(|key| key.starts_with("recycle/"))
    );
}

#[test]
fn copy_denial_corrupt_backup_and_delete_denial_preserve_source_and_retry_safely() {
    for failure in [1, 2, 3] {
        let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
        let objects = Objects::default();
        let fault = Rc::new(Cell::new(0));
        network_fault(
            &mock,
            objects.clone(),
            Rc::new(Cell::new(false)),
            fault.clone(),
        );
        save_config(cfg(), false).unwrap();
        let key = "novels/保留源文件.txt";
        let text = "第一章\r\n保留这份原文件";
        objects
            .borrow_mut()
            .insert(key.into(), text.as_bytes().to_vec());
        let mut plugin = Main::default();
        sync(&mut plugin).unwrap();
        let book = state::library().unwrap().books[0].book.clone();
        plugin
            .request(Operation::DeleteBook {
                book_id: book.id.clone(),
            })
            .unwrap();
        fault.set(failure);
        assert!(sync(&mut plugin).is_err());
        assert_eq!(objects.borrow()[key], text.as_bytes());
        assert!(objects.borrow().keys().any(|key| key.contains("/books/")));
        assert!(state::library().unwrap().books.is_empty());
        assert!(state::pending_recycle(&book.id).unwrap().is_some());
        fault.set(0);
        sync(&mut Main::default()).unwrap();
        assert!(!objects.borrow().contains_key(key));
        assert!(!objects.borrow().keys().any(|key| key.contains("/books/")));
        assert!(
            objects
                .borrow()
                .iter()
                .any(|(key, bytes)| key.starts_with("recycle/") && bytes == text.as_bytes())
        );
        assert!(state::pending_recycle(&book.id).unwrap().is_none());
    }
}

#[test]
fn source_template_text_is_copied_without_a_raw_body_and_reappearing_sources_stay_deleted() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let key = "novels/模板.txt";
    let text = "第一章\n正文里的 {{secret:example}} 是普通文字";
    objects
        .borrow_mut()
        .insert(key.into(), text.as_bytes().to_vec());
    let mut plugin = Main::default();
    sync(&mut plugin).unwrap();
    let id = state::library().unwrap().books[0].book.id.clone();
    plugin
        .request(Operation::DeleteBook { book_id: id })
        .unwrap();
    sync(&mut plugin).unwrap();
    assert!(mock.requests().iter().any(|request| request.method == "PUT"
        && request.url.contains("/recycle/")
        && request.body.is_none()));
    objects
        .borrow_mut()
        .insert(key.into(), text.as_bytes().to_vec());
    sync(&mut plugin).unwrap();
    assert!(!objects.borrow().contains_key(key));
    assert!(state::library().unwrap().books.is_empty());
    assert!(!objects.borrow().keys().any(|key| key.contains("/books/")));
}

#[test]
fn local_template_text_is_recycled_as_a_normal_utf16_txt_without_host_secret_substitution() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let mut plugin = Main::default();
    let text = "第一章\n普通文本 {{secret:example}} 😀";
    let book = import(&mut plugin, "模板.txt", text);
    plugin
        .request(Operation::DeleteBook { book_id: book.id })
        .unwrap();
    sync(&mut plugin).unwrap();
    let objects = objects.borrow();
    let (_, bytes) = objects
        .iter()
        .find(|(key, _)| key.starts_with("recycle/"))
        .unwrap();
    assert!(bytes.starts_with(&[0xff, 0xfe]));
    let units: Vec<_> = bytes[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    assert_eq!(String::from_utf16(&units).unwrap(), text);
}

#[test]
fn recycling_without_an_etag_retains_the_source_and_sends_no_source_delete() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    let fault = Rc::new(Cell::new(0));
    network_fault(
        &mock,
        objects.clone(),
        Rc::new(Cell::new(false)),
        fault.clone(),
    );
    save_config(cfg(), false).unwrap();
    let key = "novels/no-etag.txt";
    let original = b"Chapter 1\r\nOriginal source\r\n";
    objects.borrow_mut().insert(key.into(), original.to_vec());
    let mut plugin = Main::default();
    sync(&mut plugin).unwrap();
    let book = state::library().unwrap().books[0].book.clone();
    plugin
        .request(Operation::DeleteBook {
            book_id: book.id.clone(),
        })
        .unwrap();
    fault.set(4);
    for _ in 0..2 {
        sync(&mut plugin).unwrap();
        assert!(
            mock.requests()
                .iter()
                .all(|request| request.method != "DELETE" || !request.url.contains("/novels/")),
            "missing ETag must never fall back to unconditional source deletion"
        );
        assert_eq!(objects.borrow()[key], original);
        assert!(
            objects
                .borrow()
                .iter()
                .any(|(key, bytes)| key.starts_with("recycle/") && bytes == original)
        );
        assert!(state::library().unwrap().books.is_empty());
    }
    assert!(state::pending_recycle(&book.id).unwrap().is_none());
    assert!(!objects.borrow().keys().any(|key| key.contains("/books/")));
}

#[test]
fn recycling_on_endpoints_that_ignore_delete_preconditions_retains_the_source() {
    for (provider, endpoint) in [
        ("oss", "https://oss.example.com"),
        ("cos", "https://cos.example.com"),
        ("s3", "https://objects.example.com"),
    ] {
        let mock = MockHost::install().with_capabilities(&["storage", "net:*.example.com"]);
        let objects = Objects::default();
        network_fault(
            &mock,
            objects.clone(),
            Rc::new(Cell::new(false)),
            Rc::new(Cell::new(5)),
        );
        let mut config = cfg();
        config.provider = provider.into();
        config.endpoint = endpoint.into();
        save_config(config, false).unwrap();
        let key = "novels/keep-source.txt";
        let original = b"Chapter 1\nKeep the source";
        objects.borrow_mut().insert(key.into(), original.to_vec());
        let mut plugin = Main::default();
        sync(&mut plugin).unwrap();
        let book = state::library().unwrap().books[0].book.clone();
        plugin
            .request(Operation::DeleteBook { book_id: book.id })
            .unwrap();
        for _ in 0..2 {
            sync(&mut plugin).unwrap();
            assert!(
                mock.requests()
                    .iter()
                    .all(|request| request.method != "DELETE" || !request.url.contains("/novels/")),
                "must not send source DELETE to {provider} {endpoint}"
            );
            assert_eq!(objects.borrow()[key], original);
            assert!(
                objects
                    .borrow()
                    .iter()
                    .any(|(key, bytes)| key.starts_with("recycle/") && bytes == original)
            );
            assert!(state::library().unwrap().books.is_empty());
        }
    }
}

#[test]
fn a_source_updated_between_verification_and_delete_is_preserved_by_its_etag() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let key = "novels/并发更新.txt";
    let old = "第一章\n原来的版本";
    let new = "第一章\n刚上传的新版本";
    objects
        .borrow_mut()
        .insert(key.into(), old.as_bytes().to_vec());
    let mut plugin = Main::default();
    sync(&mut plugin).unwrap();
    let book = state::library().unwrap().books[0].book.clone();
    plugin
        .request(Operation::DeleteBook { book_id: book.id })
        .unwrap();
    plugin.request(Operation::CloudStart).unwrap();
    let mut checked = false;
    for _ in 0..1000 {
        let value = plugin.request(Operation::CloudStep).unwrap();
        let requests = mock.requests();
        if objects
            .borrow()
            .keys()
            .any(|key| key.starts_with("recycle/"))
            && requests.last().is_some_and(|request| {
                request.method == "GET"
                    && percent_decode(
                        url::Url::parse(&request.url)
                            .unwrap()
                            .path()
                            .trim_start_matches('/'),
                    ) == key
            })
        {
            objects
                .borrow_mut()
                .insert(key.into(), new.as_bytes().to_vec());
            assert!(plugin.request(Operation::CloudStep).is_err());
            assert_eq!(objects.borrow()[key], new.as_bytes());
            checked = true;
            break;
        }
        assert_ne!(
            value["done"], true,
            "expected the final source verification before deletion"
        );
    }
    assert!(checked);
    sync(&mut plugin).unwrap();
    assert_eq!(objects.borrow()[key], new.as_bytes());
    assert_eq!(state::library().unwrap().books.len(), 1);
}

#[test]
fn interrupted_reimport_does_not_overwrite_the_pending_recycle_copy() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let mut plugin = Main::default();
    let text = "第一章\n待回收的完整正文";
    let book = import(&mut plugin, "重新添加.txt", text);
    plugin
        .request(Operation::DeleteBook {
            book_id: book.id.clone(),
        })
        .unwrap();
    let pending = state::pending_recycle(&book.id).unwrap().unwrap();
    let start = plugin
        .request(Operation::ImportStart {
            book: book.clone(),
            chunks: 2,
        })
        .unwrap();
    plugin
        .request(Operation::ImportChunk {
            token: start["token"].as_u64().unwrap(),
            index: 0,
            text: "第一章".into(),
        })
        .unwrap();
    assert_eq!(
        host::storage::get(&pending.chunk_key(0))
            .unwrap()
            .as_deref(),
        Some(text)
    );
    sync(&mut Main::default()).unwrap();
    assert!(
        objects
            .borrow()
            .iter()
            .any(|(key, bytes)| key.starts_with("recycle/") && bytes == text.as_bytes())
    );
    assert!(state::pending_recycle(&book.id).unwrap().is_none());
    assert!(
        host::storage::keys(&format!("reader.book.v2.{}.", book.id))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn reimport_during_partial_cloud_cleanup_reuploads_all_chunks_before_publishing_restoration() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let text = "第一章\n重新恢复的正文😀".repeat(6000);
    let mut plugin = Main::default();
    let book = import(&mut plugin, "清理中恢复.txt", &text);
    sync(&mut plugin).unwrap();
    plugin
        .request(Operation::DeleteBook {
            book_id: book.id.clone(),
        })
        .unwrap();
    plugin.request(Operation::CloudStart).unwrap();
    let mut interrupted = false;
    for _ in 0..1000 {
        let value = plugin.request(Operation::CloudStep).unwrap();
        if mock
            .requests()
            .last()
            .is_some_and(|request| request.method == "DELETE" && request.url.contains("/books/"))
        {
            import(&mut plugin, "清理中恢复.txt", &text);
            interrupted = true;
            break;
        }
        assert_ne!(value["done"], true);
    }
    assert!(interrupted);
    for _ in 0..1000 {
        if plugin.request(Operation::CloudStep).unwrap()["done"] == true {
            break;
        }
    }
    sync(&mut plugin).unwrap();
    fresh_device();
    sync(&mut Main::default()).unwrap();
    assert_eq!(state::library().unwrap().books[0].book.id, book.id);
    let cache = state::library().unwrap().books[0].clone();
    let restored = (0..cache.chunks)
        .map(|index| {
            host::storage::get(&cache.chunk_key(index))
                .unwrap()
                .unwrap()
        })
        .collect::<String>();
    assert_eq!(restored, text);
}

#[test]
fn forgetting_a_connection_keeps_the_pending_recycle_text_until_the_original_connection_returns() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let text = "第一章\n清除连接后仍需保留的正文";
    let mut plugin = Main::default();
    let book = import(&mut plugin, "待处理.txt", text);
    plugin
        .request(Operation::DeleteBook {
            book_id: book.id.clone(),
        })
        .unwrap();
    plugin.request(Operation::CloudForget).unwrap();
    plugin.request(Operation::Ready).unwrap();
    let cache = state::pending_recycle(&book.id).unwrap().unwrap();
    assert_eq!(
        host::storage::get(&cache.chunk_key(0)).unwrap().as_deref(),
        Some(text)
    );
    save_config(cfg(), false).unwrap();
    sync(&mut plugin).unwrap();
    assert!(state::pending_recycle(&book.id).unwrap().is_none());
    assert!(
        objects
            .borrow()
            .iter()
            .any(|(key, bytes)| key.starts_with("recycle/") && bytes == text.as_bytes())
    );
}

#[test]
fn uploads_all_reading_data_and_recovers_on_a_fresh_device_without_credentials_in_cloud() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    let fail = Rc::new(Cell::new(false));
    network(&mock, objects.clone(), fail);
    save_config(cfg(), false).unwrap();
    let mut a = Main::default();
    let text = "第一章 云端\n正文😀。\n".repeat(100);
    let book = import(&mut a, "测试小说.txt", &text);
    a.request(Operation::Progress {
        book: book.clone(),
        offset: 130,
    })
    .unwrap();
    a.request(Operation::Settings {
        settings: Settings {
            font_size: 21,
            ..Settings::default()
        },
    })
    .unwrap();
    let result = sync(&mut a).unwrap();
    assert_eq!(result["done"], true);
    for bytes in objects.borrow().values() {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains("test-secret"));
        assert!(!text.contains("test-access-id"));
    }
    fresh_device();
    let mut b = Main::default();
    sync(&mut b).unwrap();
    assert_eq!(state::recent().unwrap().unwrap().book.id, book.id);
    assert_eq!(state::progress(&book).unwrap(), 130);
    assert_eq!(state::settings().unwrap().font_size, 21);
    let mut restored = String::new();
    let cache = state::recent().unwrap().unwrap();
    for index in 0..cache.chunks {
        restored += &host::storage::get(&cache.chunk_key(index))
            .unwrap()
            .unwrap();
    }
    assert_eq!(restored, text);
}

#[test]
fn finds_external_txt_automatically_and_does_not_reimport_unchanged_objects() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    objects.borrow_mut().insert(
        "novels/外部 + 小说.txt".into(),
        "第一章 开始\r\n正文😀".as_bytes().to_vec(),
    );
    let mut plugin = Main::default();
    let result = sync(&mut plugin).unwrap();
    assert_eq!(result["ready"]["books"].as_array().unwrap().len(), 1);
    assert!(
        state::recent().unwrap().is_none(),
        "discovering a new novel never changes active selection"
    );
    let before = mock.requests().len();
    sync(&mut plugin).unwrap();
    let reads = mock.requests()[before..]
        .iter()
        .filter(|r| r.method == "GET" && r.url.contains("%E5%A4%96%E9%83%A8"))
        .count();
    assert_eq!(reads, 0);
    objects.borrow_mut().insert(
        "novels/外部 + 小说.txt".into(),
        "第一章 更新\n另一段正文".as_bytes().to_vec(),
    );
    sync(&mut plugin).unwrap();
    assert_eq!(state::library().unwrap().books.len(), 2);
}

#[test]
fn failed_network_keeps_local_progress_and_retries_without_reimporting() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    let fail = Rc::new(Cell::new(true));
    network(&mock, objects.clone(), fail.clone());
    save_config(cfg(), false).unwrap();
    let mut plugin = Main::default();
    let book = import(&mut plugin, "离线.txt", "第一章\n本地正文不会丢失");
    plugin
        .request(Operation::Progress {
            book: book.clone(),
            offset: 5,
        })
        .unwrap();
    assert!(sync(&mut plugin).is_err());
    assert_eq!(state::progress(&book).unwrap(), 5);
    assert!(
        host::storage::get("reader.cloud.dirty.v1")
            .unwrap()
            .is_some()
    );
    fail.set(false);
    sync(&mut plugin).unwrap();
    assert_eq!(state::progress(&book).unwrap(), 5);
    assert!(
        host::storage::get("reader.cloud.dirty.v1")
            .unwrap()
            .is_none()
    );
}

#[test]
fn cloud_corruption_does_not_replace_a_committed_local_book() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let mut plugin = Main::default();
    let book = import(&mut plugin, "原本.txt", "第一章\n安全的原本小说");
    sync(&mut plugin).unwrap();
    objects.borrow_mut().insert(
        "novel-fish/v1/devices/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/state.bin".into(),
        store::pack(b"{broken"),
    );
    assert!(sync(&mut plugin).is_err());
    assert_eq!(state::recent().unwrap().unwrap().book.id, book.id);
}

#[test]
fn credentials_persist_without_being_returned_to_the_webview() {
    let _mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let public = save_config(cfg(), false).unwrap();
    assert_eq!(public["hasSecret"], true);
    assert!(public.get("secretKey").is_none());
    let mut config = cfg();
    config.secret_key.clear();
    save_config(config, false).unwrap();
    assert_eq!(super::config().unwrap().secret_key, cfg().secret_key);
    forget().unwrap();
    assert!(!super::config().unwrap().enabled);
    assert!(super::config().unwrap().secret_key.is_empty());
}

#[test]
fn edits_during_sync_are_preserved_and_later_backwards_progress_reaches_other_devices() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let mut a = Main::default();
    let book = import(&mut a, "多设备.txt", &"第一章\n多设备阅读正文😀".repeat(30));
    a.request(Operation::Progress {
        book: book.clone(),
        offset: 120,
    })
    .unwrap();
    sync(&mut a).unwrap();
    let a_storage = mock.storage();
    fresh_device();
    let mut b = Main::default();
    sync(&mut b).unwrap();
    b.request(Operation::Progress {
        book: book.clone(),
        offset: 30,
    })
    .unwrap();
    sync(&mut b).unwrap();
    for key in host::storage::keys("reader.").unwrap() {
        host::storage::delete(&key).unwrap();
    }
    for (key, value) in a_storage {
        host::storage::set(&key, &value).unwrap();
    }
    let mut a = Main::default();
    sync(&mut a).unwrap();
    assert_eq!(
        state::progress(&book).unwrap(),
        30,
        "latest reading edit can go backwards"
    );
    a.request(Operation::CloudStart).unwrap();
    a.request(Operation::CloudStep).unwrap();
    a.request(Operation::Progress {
        book: book.clone(),
        offset: 60,
    })
    .unwrap();
    for _ in 0..100 {
        if a.request(Operation::CloudStep).unwrap()["done"] == true {
            break;
        }
    }
    assert_eq!(state::progress(&book).unwrap(), 60);
    assert!(
        host::storage::get("reader.cloud.dirty.v1")
            .unwrap()
            .is_some()
    );
}

#[test]
fn host_timers_synchronize_with_no_webview_requests() {
    use openidea_plugin::{Event, Plugin};
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let mut plugin = Main::default();
    import(&mut plugin, "后台.txt", "第一章\n后台阅读测试");
    for _ in 0..30 {
        plugin.handle_events(&[Event::Timer("reader-cloud".into())], &mock.invocation());
        if engine::status().unwrap()["lastSync"].as_u64().unwrap() > 0 {
            break;
        }
    }
    assert!(objects.borrow().keys().any(|k| k.ends_with("/state.bin")));
    assert!(engine::status().unwrap()["lastSync"].as_u64().unwrap() > 0);
    assert!(
        mock.tasks().is_empty(),
        "background requests must not create status-bar tasks"
    );
    assert_eq!(mock.timers().get("reader-cloud"), Some(&300_000));
}

#[test]
fn frontend_sync_replaces_earlier_host_timer_and_coalesces_reading_changes() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    network(&mock, Objects::default(), Rc::new(Cell::new(false)));
    let mut plugin = Main::default();
    plugin
        .request(Operation::CloudConfig {
            config: cfg(),
            clear_token: false,
        })
        .unwrap();
    let book = import(&mut plugin, "节流.txt", "第一章\n连续阅读时合并同步");
    sync(&mut plugin).unwrap();
    assert_eq!(mock.timers().get("reader-cloud"), Some(&300_000));
    plugin
        .request(Operation::Progress {
            book: book.clone(),
            offset: 3,
        })
        .unwrap();
    let due = plugin.cloud_next;
    assert_eq!(mock.timers().get("reader-cloud"), Some(&60_000));
    plugin
        .request(Operation::Progress { book, offset: 6 })
        .unwrap();
    assert_eq!(
        plugin.cloud_next, due,
        "continuous reading must not postpone the pending sync"
    );
    sync(&mut plugin).unwrap();
    assert_eq!(mock.timers().get("reader-cloud"), Some(&300_000));
}

#[test]
fn failed_background_sync_waits_before_retrying_even_when_reading_continues() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    network(&mock, Objects::default(), Rc::new(Cell::new(true)));
    save_config(cfg(), false).unwrap();
    let mut plugin = Main::default();
    for expected in [60_000, 120_000, 240_000, 300_000] {
        plugin.background_cloud();
        assert_eq!(mock.timers().get("reader-cloud"), Some(&expected));
        let due = plugin.cloud_next;
        plugin
            .request(Operation::Settings {
                settings: Settings::default(),
            })
            .unwrap();
        assert_eq!(
            plugin.cloud_next, due,
            "local saves must respect the retry backoff"
        );
    }
}

#[test]
fn large_unicode_books_use_identical_cloud_chunks_across_local_import_routes() {
    let mock = MockHost::install().with_capabilities(&["storage", "net:*.amazonaws.com"]);
    let objects = Objects::default();
    network(&mock, objects.clone(), Rc::new(Cell::new(false)));
    save_config(cfg(), false).unwrap();
    let text = "第一章\n大段正文😀和组合字符á\n".repeat(3000);
    let book = Book {
        id: engine::book_id("长篇.txt", &text),
        name: "长篇.txt".into(),
        encoding: "UTF-8".into(),
        length: text.encode_utf16().count() as u32,
    };
    let mut plugin = Main::default();
    let parts: Vec<&str> = text.split_inclusive('\n').collect();
    let start = plugin
        .request(Operation::ImportStart {
            book: book.clone(),
            chunks: 3,
        })
        .unwrap();
    let token = start["token"].as_u64().unwrap();
    let groups = [
        parts[..2000].concat(),
        parts[2000..4000].concat(),
        parts[4000..].concat(),
    ];
    for (index, text) in groups.into_iter().enumerate() {
        plugin
            .request(Operation::ImportChunk {
                token,
                index: index as u32,
                text,
            })
            .unwrap();
    }
    plugin.request(Operation::ImportFinish { token }).unwrap();
    sync(&mut plugin).unwrap();
    let chunks: Vec<_> = objects
        .borrow()
        .keys()
        .filter(|key| key.contains("/books/"))
        .cloned()
        .collect();
    assert!(chunks.len() > 1);
    fresh_device();
    let mut next = Main::default();
    sync(&mut next).unwrap();
    assert_eq!(state::recent().unwrap().unwrap().book, book);
    let before = mock.requests().len();
    sync(&mut next).unwrap();
    assert!(
        !mock.requests()[before..]
            .iter()
            .any(|req| req.method == "PUT" && req.url.contains("/books/")),
        "restored canonical chunks need no reupload"
    );
}
