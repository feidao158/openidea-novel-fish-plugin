use super::{
    Config,
    model::{self, Content, Deletion, Document, Source, Stamp, Version},
    store::{self, Object, Store},
};
use crate::{
    state,
    state::{Book, CachedBook},
};
use openidea_plugin::{Error, host};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const ACK_KEY: &str = "reader.cloud.ack.v1";
const SOURCES_KEY: &str = "reader.cloud.sources.v1";
pub fn reset_session() {
    let _ = host::storage::delete("reader.cloud.last-error.v1");
    super::diagnostics::clear();
}

#[derive(Default, Deserialize, Serialize)]
struct Ack {
    scope: String,
    content: BTreeMap<String, String>,
    last: u64,
    #[serde(default)]
    recycled: BTreeMap<String, Stamp>,
}
fn ack() -> Result<Ack, Error> {
    Ok(host::storage::get(ACK_KEY)?
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default())
}
fn sources() -> Result<BTreeMap<String, String>, Error> {
    Ok(host::storage::get(SOURCES_KEY)?
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default())
}

pub fn status() -> Result<Value, Error> {
    let cfg = super::config()?;
    let ack = ack()?;
    let last = if ack.scope == cfg.scope() {
        ack.last
    } else {
        0
    };
    Ok(
        json!({"config":cfg.public(),"lastSync":last,"pending":host::storage::get("reader.cloud.dirty.v1")?.is_some(),
        "error":host::storage::get("reader.cloud.last-error.v1")?,"diagnostic":super::diagnostics::load()?}),
    )
}
pub fn error(message: &str) {
    let _ = host::storage::set("reader.cloud.last-error.v1", message);
}

enum Work {
    Devices(String),
    ReadDevice(String),
    Novels(String),
    ReadNovel(Object),
    Upload(Content, usize),
    Download(Content, usize),
    Publish,
    RecycleSource(Source, Stamp),
    WriteRecycle(Source, Stamp, String, Option<String>),
    VerifyRecycle(Source, Stamp, String),
    RemoveSource(Source, Stamp, String),
    DeleteSource(Source, Stamp, Option<String>),
    CheckRecycle(Source, Stamp),
    CheckBookBackup(String, Version<Deletion>),
    BackupBook(String, Version<Deletion>),
    ReadBackup(String, Version<Deletion>, usize, String),
    WriteBackup(String, Version<Deletion>, Vec<u8>),
    VerifyBackup(String, Version<Deletion>, String),
    DeletedObjects(String, String),
    RemoveObject(String, String),
    CompleteRecycle(String, Stamp),
    Finish,
}
struct Download {
    cache: CachedBook,
    content: Content,
    received: usize,
    bytes: usize,
    units: usize,
    digest: Sha256,
}
pub struct Job {
    cfg: Config,
    document: Document,
    queue: VecDeque<Work>,
    downloads: BTreeMap<String, Download>,
    uploaded: BTreeMap<String, String>,
    discovered: BTreeMap<String, String>,
    initial_dirty: Option<String>,
    listed: usize,
    done: usize,
    planned: bool,
    warnings: Vec<String>,
    recycled: BTreeMap<String, Stamp>,
    backed_up: BTreeSet<String>,
    novels_started: bool,
}

pub(super) fn local_content(cache: &CachedBook) -> Result<Content, Error> {
    let key = format!(
        "reader.cloud.content.v1.{}.{}.{}",
        cache.book.id, cache.slot, cache.legacy
    );
    if let Some(value) = host::storage::get(&key)?
        && let Ok(content) = serde_json::from_str::<Content>(&value)
        && content.book == cache.book
        && content.validate().is_ok()
    {
        return Ok(content);
    }
    let text = local_text(cache)?;
    let chunks = split_chunks(&text)
        .iter()
        .map(|text| store::sha256(text.as_bytes()))
        .collect();
    let content = Content {
        book: cache.book.clone(),
        digest: store::sha256(text.as_bytes()),
        chunks,
        bytes: text.len(),
    };
    host::storage::set(&key, &crate::serialize(&content)?)?;
    Ok(content)
}
fn local_text(cache: &CachedBook) -> Result<String, Error> {
    let mut result = String::new();
    for index in 0..cache.chunks {
        let text = host::storage::get(&cache.chunk_key(index))?
            .ok_or_else(|| Error::NotFound("本地小说缓存不完整".into()))?;
        if result.len() + text.len() > state::MAX_BOOK_BYTES {
            return Err(Error::Invalid("本地小说过大".into()));
        }
        result.push_str(&text);
    }
    if result.encode_utf16().count() != cache.book.length as usize
        || book_id(&cache.book.name, &result) != cache.book.id
    {
        return Err(Error::Invalid("本地小说缓存校验失败".into()));
    }
    Ok(result)
}
fn split_chunks(text: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + 96000).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        chunks.push(&text[start..end]);
        start = end;
    }
    chunks
}

fn prepare(mut document: Document) -> Result<Document, Error> {
    let library = state::library()?;
    for cache in &library.books {
        if document.is_deleted(&cache.book.id) {
            continue;
        }
        let content = local_content(cache)?;
        if document
            .books
            .get(&cache.book.id)
            .is_none_or(|v| !v.value.same_text(&content))
        {
            let stamp = document.tick();
            document.books.insert(
                cache.book.id.clone(),
                Version {
                    stamp,
                    value: content,
                },
            );
        }
        let position = state::progress(&cache.book)?;
        match document.positions.get(&cache.book.id) {
            None => {
                document.positions.insert(
                    cache.book.id.clone(),
                    Version {
                        stamp: Stamp::default(),
                        value: position,
                    },
                );
            }
            Some(old) if old.value != position => {
                let stamp = document.tick();
                document.positions.insert(
                    cache.book.id.clone(),
                    Version {
                        stamp,
                        value: position,
                    },
                );
            }
            _ => {}
        }
    }
    if document.settings.is_none() {
        document.settings = Some(Version {
            stamp: Stamp::default(),
            value: state::settings()?,
        });
    } else if document
        .settings
        .as_ref()
        .is_some_and(|s| s.value != state::settings().unwrap_or_default())
    {
        let stamp = document.tick();
        document.settings = Some(Version {
            stamp,
            value: state::settings()?,
        });
    }
    if document.current.is_none() {
        document.current = Some(Version {
            stamp: Stamp::default(),
            value: library.current,
        });
    }
    Ok(document)
}

pub fn delete_book(id: &str) -> Result<(), Error> {
    state::validate_id(id)?;
    let library = state::library()?;
    let cache = library
        .books
        .iter()
        .find(|cache| cache.book.id == id)
        .ok_or_else(|| Error::NotFound("书架中没有这本小说".into()))?;
    let cfg = super::config()?;
    let mut document = model::load()?;
    // A paused connection still queues deletion for the next enabled synchronization.
    let cloud = cfg.validate().is_ok();
    let content = if cloud {
        Some(local_content(cache)?)
    } else {
        None
    };
    let stamp = document.tick();
    document.schema = 2;
    document.deletions.insert(
        id.into(),
        Version {
            stamp: stamp.clone(),
            value: Deletion {
                book: cache.book.clone(),
                content,
                scope: if cloud { cfg.scope() } else { String::new() },
            },
        },
    );
    document.prune_deleted();
    if library.current.as_deref() == Some(id) {
        document.current = Some(Version {
            stamp,
            value: library
                .books
                .iter()
                .find(|cache| cache.book.id != id)
                .map(|cache| cache.book.id.clone()),
        });
    }
    // Persist the tombstone before removing data: an interrupted deletion can be replayed.
    model::save(&document)?;
    host::storage::set(
        "reader.cloud.dirty.v1",
        &format!("{}:{}", document.clock.time, document.clock.sequence),
    )?;
    state::remove_book(id, cloud)
}

pub fn replay_deletions() -> Result<(), Error> {
    let document = model::load()?;
    let completed = ack()?;
    for (id, deletion) in &document.deletions {
        if document.is_deleted(id) {
            let keep = !deletion.value.scope.is_empty()
                && !(completed.scope == deletion.value.scope
                    && completed.recycled.get(id) == Some(&deletion.stamp));
            state::remove_book(id, keep)?;
        } else {
            state::finish_reimport(id)?;
        }
    }
    Ok(())
}

impl Job {
    pub fn new() -> Result<Self, Error> {
        let cfg = super::config()?;
        cfg.validate()?;
        if !cfg.enabled {
            return Err(Error::Invalid("云同步尚未启用".into()));
        }
        let document = prepare(model::load()?)?;
        model::save(&document)?;
        let old = ack()?;
        let uploaded = if old.scope == cfg.scope() {
            old.content.clone()
        } else {
            BTreeMap::new()
        };
        let queue = VecDeque::from([Work::Devices(String::new())]);
        let recycled = if old.scope == cfg.scope() {
            old.recycled
        } else {
            BTreeMap::new()
        };
        let novels_started = cfg.novels_prefix.is_empty();
        Ok(Self {
            cfg,
            document,
            queue,
            downloads: BTreeMap::new(),
            uploaded,
            discovered: sources()?,
            initial_dirty: host::storage::get("reader.cloud.dirty.v1")?,
            listed: 0,
            done: 0,
            planned: false,
            warnings: Vec::new(),
            recycled,
            backed_up: BTreeSet::new(),
            novels_started,
        })
    }
    pub fn step(&mut self) -> Result<Value, Error> {
        let current = super::config()?;
        if !current.enabled || !current.same_connection(&self.cfg) {
            return Err(Error::Cancelled);
        }
        let store = Store(self.cfg.clone());
        // Deletion or an explicit reimport can happen between any two network steps.
        self.document.merge(&model::load()?);
        if let Some(work) = self.queue.pop_front() {
            match work {
                Work::Devices(cursor) => {
                    let prefix = format!("{}devices/", self.cfg.prefix);
                    let listing = store.list(&prefix, &cursor)?;
                    self.count(listing.objects.len())?;
                    for object in listing.objects {
                        let suffix = object.key.strip_prefix(&prefix).unwrap_or_default();
                        if let Some(id) = suffix.strip_suffix("/state.bin")
                            && id.len() == 32
                            && id.bytes().all(|b| b.is_ascii_hexdigit())
                        {
                            if object.size > 4 * 1024 * 1024 {
                                return Err(Error::Invalid("云端设备状态过大".into()));
                            }
                            self.queue.push_back(Work::ReadDevice(object.key));
                        }
                    }
                    if !listing.cursor.is_empty() {
                        if listing.cursor == cursor {
                            return Err(Error::Invalid("云端目录分页未前进".into()));
                        }
                        self.queue.push_back(Work::Devices(listing.cursor));
                    }
                }
                Work::ReadDevice(key) => {
                    if let Some(bytes) = store.get(&key)? {
                        if bytes.len() > 4 * 1024 * 1024 {
                            return Err(Error::Invalid("云端设备状态过大".into()));
                        }
                        let doc: Document = serde_json::from_slice(store::unpack(&bytes)?)
                            .map_err(|_| Error::Invalid("云端阅读状态损坏".into()))?;
                        doc.validate()?;
                        if key != format!("{}devices/{}/state.bin", self.cfg.prefix, doc.device) {
                            return Err(Error::Invalid("云端设备路径无效".into()));
                        }
                        self.document.merge(&doc);
                    }
                }
                Work::Novels(cursor) => {
                    let listing = store.list(&self.cfg.novels_prefix, &cursor)?;
                    self.count(listing.objects.len())?;
                    for object in listing.objects {
                        if novel_source(&self.cfg, &object.key) {
                            if object.size == 0 || object.size > state::MAX_BOOK_BYTES as u64 * 2 {
                                self.warn("部分云端 TXT 为空或超过 8 MiB 正文限制");
                                continue;
                            }
                            let tag = object_tag(&self.cfg, &object);
                            if self.discovered.get(&source_key(&self.cfg, &object.key))
                                != Some(&tag)
                                || !self.document.sources.values().any(|source| {
                                    source.value.scope == self.cfg.scope()
                                        && source.value.key == object.key
                                        && source.value.tag == tag
                                })
                                || self.document.sources.values().any(|source| {
                                    source.value.scope == self.cfg.scope()
                                        && source.value.key == object.key
                                        && source.value.tag == tag
                                        && self.document.is_deleted(&source.value.book_id)
                                })
                            {
                                self.queue.push_back(Work::ReadNovel(object));
                            }
                        }
                    }
                    if !listing.cursor.is_empty() {
                        if listing.cursor == cursor {
                            return Err(Error::Invalid("云端目录分页未前进".into()));
                        }
                        self.queue.push_back(Work::Novels(listing.cursor));
                    }
                }
                Work::ReadNovel(object) => {
                    if let Some(bytes) = store.get(&object.key)? {
                        match decode_novel(&object.key, &bytes).and_then(|(book, text)| {
                            let source = Source {
                                scope: self.cfg.scope(),
                                key: object.key.clone(),
                                book_id: book.id.clone(),
                                tag: object_tag(&self.cfg, &object),
                            };
                            let id = source.id();
                            if self.document.sources.get(&id).is_none_or(|old| {
                                old.value.tag != source.tag || old.value.book_id != source.book_id
                            }) {
                                let stamp = self.document.tick();
                                self.document.sources.insert(
                                    id,
                                    Version {
                                        stamp,
                                        value: source,
                                    },
                                );
                            }
                            if self.document.is_deleted(&book.id) {
                                self.recycled.remove(&book.id);
                                return Ok((None, book));
                            }
                            commit_text(&book, &text).map(|cache| (Some(cache), book))
                        }) {
                            Ok((cache, book)) => {
                                if let Some(cache) = cache
                                    && !self.document.books.contains_key(&book.id)
                                {
                                    let content = local_content(&cache)?;
                                    let stamp = self.document.tick();
                                    self.document.books.insert(
                                        book.id.clone(),
                                        Version {
                                            stamp,
                                            value: content,
                                        },
                                    );
                                    self.document.positions.insert(
                                        book.id.clone(),
                                        Version {
                                            stamp: Stamp::default(),
                                            value: state::progress(&book)?,
                                        },
                                    );
                                }
                                self.discovered.insert(
                                    source_key(&self.cfg, &object.key),
                                    object_tag(&self.cfg, &object),
                                );
                            }
                            Err(_) => {
                                self.warn("部分云端小说未缓存，请检查文件编码、大小或本地存储空间")
                            }
                        }
                    }
                }
                Work::Upload(content, index) => {
                    if self.document.is_deleted(&content.book.id) {
                        return self.advance();
                    }
                    let cache = crate::cached_book(&content.book.id)?;
                    let full = local_text(&cache)?;
                    let chunks = split_chunks(&full);
                    let text = chunks
                        .get(index)
                        .ok_or_else(|| Error::Invalid("待同步分块无效".into()))?;
                    if store::sha256(text.as_bytes()) != content.chunks[index] {
                        return Err(Error::Invalid("本地小说在同步时已变化，将稍后重试".into()));
                    }
                    store.put(
                        &content.key(&self.cfg.prefix, index),
                        store::pack(text.as_bytes()),
                    )?;
                    if index + 1 == content.chunks.len() {
                        self.uploaded
                            .insert(content.book.id.clone(), content.digest.clone());
                    }
                }
                Work::Download(content, index) => {
                    if self.document.is_deleted(&content.book.id) {
                        self.downloads.remove(&content.book.id);
                        return self.advance();
                    }
                    let bytes = store
                        .get(&content.key(&self.cfg.prefix, index))?
                        .ok_or_else(|| {
                            Error::NotFound("云端小说分块缺失，等待来源设备重新同步".into())
                        })?;
                    let text = std::str::from_utf8(store::unpack(&bytes)?)
                        .map_err(|_| Error::Invalid("云端小说编码无效".into()))?;
                    if text.len() > state::MAX_CHUNK_BYTES
                        || store::sha256(text.as_bytes()) != content.chunks[index]
                    {
                        return Err(Error::Invalid("云端小说校验失败，已保留原本地数据".into()));
                    }
                    if !self.downloads.contains_key(&content.book.id) {
                        let library = state::library()?;
                        let slot = library
                            .books
                            .iter()
                            .find(|c| c.book.id == content.book.id && !c.legacy)
                            .map_or(0, |c| 1 - c.slot);
                        let cache = CachedBook {
                            book: content.book.clone(),
                            slot,
                            chunks: content.chunks.len() as u32,
                            legacy: false,
                        };
                        clear_slot(&cache)?;
                        self.downloads.insert(
                            content.book.id.clone(),
                            Download {
                                cache,
                                content: content.clone(),
                                received: 0,
                                bytes: 0,
                                units: 0,
                                digest: Sha256::new(),
                            },
                        );
                    }
                    let download = self.downloads.get_mut(&content.book.id).unwrap();
                    if download.received != index {
                        return Err(Error::Invalid("云端正文下载顺序无效".into()));
                    }
                    download.bytes += text.len();
                    download.units += text.encode_utf16().count();
                    if download.bytes > content.bytes
                        || download.units > content.book.length as usize
                    {
                        return Err(Error::Invalid("云端正文大小不一致".into()));
                    }
                    host::storage::set(&download.cache.chunk_key(index as u32), text)?;
                    download.digest.update(text.as_bytes());
                    download.received += 1;
                    if download.received == content.chunks.len() {
                        let download = self.downloads.remove(&content.book.id).unwrap();
                        if download.bytes != download.content.bytes
                            || download.units != content.book.length as usize
                            || store::hex(&download.digest.finalize()) != content.digest
                        {
                            return Err(Error::Invalid("云端完整正文校验失败".into()));
                        }
                        local_text(&download.cache)?;
                        commit_cache(download.cache)?;
                    }
                }
                Work::Publish => {
                    // Re-read local edits made while network steps yielded back to the reader.
                    let local = prepare(model::load()?)?;
                    self.document.merge(&local);
                    self.document.device = model::device()?;
                    self.document.validate()?;
                    let doc_bytes = crate::serialize(&self.document)?.into_bytes();
                    if doc_bytes.len() > 4 * 1024 * 1024 {
                        return Err(Error::Invalid("书架同步信息过大".into()));
                    }
                    // Never publish references to a local book whose upload wasn't in this cycle.
                    for (id, item) in &self.document.books {
                        if !self
                            .uploaded
                            .get(id)
                            .is_some_and(|digest| digest == &item.value.digest)
                        {
                            let local_exists =
                                state::library()?.books.iter().any(|c| c.book.id == *id);
                            if local_exists {
                                return Err(Error::Failed(
                                    "同步期间书架已更新，已保存本地数据并等待下一轮同步".into(),
                                ));
                            }
                        }
                    }
                    store.put(
                        &format!(
                            "{}devices/{}/state.bin",
                            self.cfg.prefix, self.document.device
                        ),
                        store::pack(&doc_bytes),
                    )?;
                    self.apply()?;
                    self.plan_recycle();
                }
                Work::RecycleSource(source, stamp) => {
                    if !self.deletion_matches(&source.book_id, &stamp) {
                        return self.advance();
                    }
                    if let Some(object) = store.get_object(&source.key)? {
                        // A changed source belongs to a new book version; never remove it.
                        if decode_novel(&source.key, &object.bytes)
                            .is_ok_and(|(book, _)| book.id == source.book_id)
                        {
                            self.queue.push_front(Work::WriteRecycle(
                                source,
                                stamp,
                                store::sha256(&object.bytes),
                                object.etag,
                            ));
                        }
                    } else {
                        self.queue.push_front(Work::CheckRecycle(source, stamp));
                    }
                }
                Work::CheckRecycle(source, stamp) => {
                    let key = source_recycle_key(&self.cfg, &source, &stamp);
                    if let Some(bytes) = store.get(&key)?
                        && decode_novel(&source.key, &bytes)
                            .is_ok_and(|(book, _)| book.id == source.book_id)
                    {
                        self.backed_up.insert(source.book_id);
                    }
                }
                Work::WriteRecycle(source, stamp, digest, etag) => {
                    if !self.deletion_matches(&source.book_id, &stamp) {
                        return self.advance();
                    }
                    // Copy on the object store: preserve source bytes and metadata without
                    // exposing raw TXT to host request-body secret-template expansion.
                    store.copy(
                        &source.key,
                        &source_recycle_key(&self.cfg, &source, &stamp),
                        etag,
                    )?;
                    self.queue
                        .push_front(Work::VerifyRecycle(source, stamp, digest));
                }
                Work::VerifyRecycle(source, stamp, digest) => {
                    let bytes = store
                        .get(&source_recycle_key(&self.cfg, &source, &stamp))?
                        .ok_or_else(|| {
                            Error::Failed("回收站源 TXT 副本尚未写入，已保留原文件".into())
                        })?;
                    if store::sha256(&bytes) != digest {
                        return Err(Error::Failed(
                            "回收站源 TXT 副本校验失败，已保留原文件".into(),
                        ));
                    }
                    self.backed_up.insert(source.book_id.clone());
                    self.queue
                        .push_front(Work::RemoveSource(source, stamp, digest));
                }
                Work::RemoveSource(source, stamp, digest) => {
                    if !self.deletion_matches(&source.book_id, &stamp) {
                        return self.advance();
                    }
                    if let Some(object) = store.get_object(&source.key)?
                        && store::sha256(&object.bytes) == digest
                    {
                        self.queue
                            .push_front(Work::DeleteSource(source, stamp, object.etag));
                    }
                }
                Work::DeleteSource(source, stamp, etag) => {
                    if self.deletion_matches(&source.book_id, &stamp) {
                        store.delete_source(&source.key, etag)?;
                    }
                }
                Work::CheckBookBackup(id, deletion) => {
                    if !self.deletion_matches(&id, &deletion.stamp) || self.backed_up.contains(&id)
                    {
                        return self.advance();
                    }
                    let key = book_recycle_key(&self.cfg, &deletion);
                    if let Some(bytes) = store.get(&key)?
                        && decode_novel(&key, &bytes).is_ok_and(|(book, _)| book.id == id)
                    {
                        self.backed_up.insert(id);
                    } else {
                        self.queue.push_front(Work::BackupBook(id, deletion));
                    }
                }
                Work::BackupBook(id, deletion) => {
                    if !self.deletion_matches(&id, &deletion.stamp) {
                        return self.advance();
                    }
                    let cache =
                        state::pending_recycle(&id)?.or_else(|| crate::cached_book(&id).ok());
                    if let Some(cache) = cache {
                        let text = local_text(&cache)?;
                        self.queue.push_front(Work::WriteBackup(
                            id,
                            deletion,
                            backup_bytes(&text)?,
                        ));
                    } else if deletion.value.content.is_some() {
                        self.queue
                            .push_front(Work::ReadBackup(id, deletion, 0, String::new()));
                    } else {
                        return Err(Error::Failed(
                            "待回收小说没有可恢复的 TXT，已保留云端缓存".into(),
                        ));
                    }
                }
                Work::ReadBackup(id, deletion, index, mut text) => {
                    if !self.deletion_matches(&id, &deletion.stamp) {
                        return self.advance();
                    }
                    let content = deletion.value.content.as_ref().unwrap();
                    let bytes = store
                        .get(&content.key(&self.cfg.prefix, index))?
                        .ok_or_else(|| {
                            Error::NotFound("待回收正文分块缺失，已保留其余数据".into())
                        })?;
                    let chunk = store::unpack(&bytes)?;
                    if store::sha256(chunk) != content.chunks[index]
                        || text.len() + chunk.len() > state::MAX_BOOK_BYTES
                    {
                        return Err(Error::Invalid("待回收正文校验失败".into()));
                    }
                    text.push_str(
                        std::str::from_utf8(chunk)
                            .map_err(|_| Error::Invalid("待回收正文编码无效".into()))?,
                    );
                    if index + 1 < content.chunks.len() {
                        self.queue
                            .push_front(Work::ReadBackup(id, deletion, index + 1, text));
                    } else {
                        if store::sha256(text.as_bytes()) != content.digest
                            || text.len() != content.bytes
                            || text.encode_utf16().count() != content.book.length as usize
                            || book_id(&content.book.name, &text) != id
                        {
                            return Err(Error::Invalid("待回收完整正文校验失败".into()));
                        }
                        self.queue.push_front(Work::WriteBackup(
                            id,
                            deletion,
                            backup_bytes(&text)?,
                        ));
                    }
                }
                Work::WriteBackup(id, deletion, bytes) => {
                    if !self.deletion_matches(&id, &deletion.stamp) {
                        return self.advance();
                    }
                    let digest = store::sha256(&bytes);
                    store.put(&book_recycle_key(&self.cfg, &deletion), bytes)?;
                    self.queue
                        .push_front(Work::VerifyBackup(id, deletion, digest));
                }
                Work::VerifyBackup(id, deletion, digest) => {
                    let bytes = store
                        .get(&book_recycle_key(&self.cfg, &deletion))?
                        .ok_or_else(|| Error::Failed("回收站 TXT 副本尚未写入".into()))?;
                    if store::sha256(&bytes) != digest {
                        return Err(Error::Failed("回收站 TXT 副本校验失败".into()));
                    }
                    self.backed_up.insert(id);
                }
                Work::DeletedObjects(id, cursor) => {
                    if !self.document.is_deleted(&id) || !self.backed_up.contains(&id) {
                        return self.advance();
                    }
                    // Clear the upload receipt before removing any chunk. An explicit
                    // reimport during cleanup must upload the complete content again.
                    if self.uploaded.remove(&id).is_some() {
                        self.save_ack(ack()?.last)?;
                    }
                    let prefix = format!("{}books/{id}/", self.cfg.prefix);
                    let listing = store.list(&prefix, &cursor)?;
                    self.count(listing.objects.len())?;
                    if !listing.cursor.is_empty() && listing.cursor == cursor {
                        return Err(Error::Invalid("云端缓存分页未前进".into()));
                    }
                    let next = if listing.cursor.is_empty() {
                        Work::CompleteRecycle(
                            id.clone(),
                            self.document.deletions[&id].stamp.clone(),
                        )
                    } else {
                        Work::DeletedObjects(id.clone(), listing.cursor)
                    };
                    self.queue.push_front(next);
                    for object in listing.objects.into_iter().rev() {
                        self.queue
                            .push_front(Work::RemoveObject(id.clone(), object.key));
                    }
                }
                Work::RemoveObject(id, key) => {
                    if self.document.is_deleted(&id) && self.backed_up.contains(&id) {
                        store.delete(&key)?;
                    }
                }
                Work::CompleteRecycle(id, stamp) => {
                    if self.deletion_matches(&id, &stamp) {
                        state::clear_book_data(&id, false)?;
                        self.uploaded.remove(&id);
                        self.recycled.insert(id, stamp);
                        self.save_ack(ack()?.last)?;
                    }
                }
                Work::Finish => {
                    self.save_ack(super::now())?;
                    host::storage::set(SOURCES_KEY, &crate::serialize(&self.discovered)?)?;
                    if host::storage::get("reader.cloud.dirty.v1")? == self.initial_dirty {
                        host::storage::delete("reader.cloud.dirty.v1")?;
                    }
                    host::storage::delete("reader.cloud.last-error.v1")?;
                    return Ok(
                        json!({"done":true,"status":status()?,"ready":crate::ready_data()?,"warnings":self.warnings}),
                    );
                }
            }
            self.done += 1;
        }
        self.advance()
    }
    fn advance(&mut self) -> Result<Value, Error> {
        if self.queue.is_empty() && !self.planned {
            if !self.novels_started {
                self.novels_started = true;
                self.queue.push_back(Work::Novels(String::new()));
            } else {
                self.plan()?;
            }
        }
        Ok(json!({"done":false,"completed":self.done,"remaining":self.queue.len()}))
    }
    fn deletion_matches(&self, id: &str, stamp: &Stamp) -> bool {
        self.document.is_deleted(id)
            && self
                .document
                .deletions
                .get(id)
                .is_some_and(|deletion| &deletion.stamp == stamp)
    }
    fn save_ack(&self, last: u64) -> Result<(), Error> {
        host::storage::set(
            ACK_KEY,
            &crate::serialize(&Ack {
                scope: self.cfg.scope(),
                content: self.uploaded.clone(),
                last,
                recycled: self.recycled.clone(),
            })?,
        )
    }
    fn plan_recycle(&mut self) {
        let scope = self.cfg.scope();
        for (id, deletion) in &self.document.deletions {
            if !self.document.is_deleted(id)
                || deletion.value.scope != scope
                || self.recycled.get(id) == Some(&deletion.stamp)
            {
                continue;
            }
            for source in self.document.sources.values().filter(|source| {
                source.value.book_id == *id
                    && source.value.scope == scope
                    && novel_source(&self.cfg, &source.value.key)
            }) {
                self.queue.push_back(Work::RecycleSource(
                    source.value.clone(),
                    deletion.stamp.clone(),
                ));
            }
            self.queue
                .push_back(Work::CheckBookBackup(id.clone(), deletion.clone()));
            self.queue
                .push_back(Work::DeletedObjects(id.clone(), String::new()));
        }
        self.queue.push_back(Work::Finish);
    }
    fn count(&mut self, n: usize) -> Result<(), Error> {
        self.listed += n;
        if self.listed > 10000 {
            Err(Error::Invalid(
                "云端目录超过 10000 项，请缩小目录前缀".into(),
            ))
        } else {
            Ok(())
        }
    }
    fn warn(&mut self, message: &str) {
        if !self.warnings.iter().any(|v| v == message) {
            self.warnings.push(message.into());
        }
    }
    fn plan(&mut self) -> Result<(), Error> {
        self.planned = true;
        // Incorporate newly discovered ordinary TXT and local edits before deciding transfers.
        let local = prepare(model::load()?)?;
        self.document.merge(&local);
        let library = state::library()?;
        for (id, item) in &self.document.books {
            if let Some(cache) = library.books.iter().find(|c| c.book.id == *id) {
                let content = local_content(cache)?;
                if !content.same_text(&item.value) {
                    return Err(Error::Invalid("云端存在同标识但不同正文的小说".into()));
                }
                if self.uploaded.get(id) != Some(&content.digest) {
                    for index in 0..content.chunks.len() {
                        self.queue.push_back(Work::Upload(content.clone(), index));
                    }
                }
            } else {
                for index in 0..item.value.chunks.len() {
                    self.queue
                        .push_back(Work::Download(item.value.clone(), index));
                }
                // Remote manifests reference content already committed by their source devices.
                self.uploaded.insert(id.clone(), item.value.digest.clone());
            }
        }
        self.queue.push_back(Work::Publish);
        Ok(())
    }
    fn apply(&mut self) -> Result<(), Error> {
        let latest = model::load()?;
        self.document.merge(&latest);
        let mut library = state::library()?;
        // Store the merged model first. Failed materialization can safely replay on the next cycle.
        model::save(&self.document)?;
        if let Some(settings) = &self.document.settings {
            host::storage::set(state::SETTINGS_KEY, &crate::serialize(&settings.value)?)?;
        }
        for cache in &library.books {
            if let Some(p) = self.document.positions.get(&cache.book.id) {
                host::storage::set(&state::progress_key(&cache.book.id), &p.value.to_string())?;
            }
        }
        let deleted: Vec<_> = self
            .document
            .deletions
            .keys()
            .filter(|id| self.document.is_deleted(id))
            .cloned()
            .collect();
        // Persist hidden pending caches until their directly readable TXT backup is durable.
        for id in deleted {
            let deletion = &self.document.deletions[&id];
            let keep = !deletion.value.scope.is_empty()
                && (deletion.value.scope != self.cfg.scope()
                    || self.recycled.get(&id) != Some(&deletion.stamp));
            state::remove_book(&id, keep)?;
            library.remove(&id);
        }
        if let Some(current) = &self.document.current
            && current
                .value
                .as_ref()
                .is_none_or(|id| library.books.iter().any(|c| c.book.id == *id))
        {
            library.current = current.value.clone();
        }
        // Last read books first, with stable tie-breaking for unstarted books.
        library.books.sort_by(|a, b| {
            self.document
                .positions
                .get(&b.book.id)
                .map(|p| &p.stamp)
                .cmp(&self.document.positions.get(&a.book.id).map(|p| &p.stamp))
                .then_with(|| a.book.name.cmp(&b.book.name))
        });
        host::storage::set(state::LIBRARY_KEY, &crate::serialize(&library)?)
    }
}

fn novel_source(cfg: &Config, key: &str) -> bool {
    let name = key.to_lowercase();
    !cfg.novels_prefix.is_empty()
        && key.starts_with(&cfg.novels_prefix)
        && !key.starts_with(&cfg.prefix)
        && !key.starts_with(&cfg.recycle_prefix())
        && (name.ends_with(".txt") || name.ends_with(".text"))
}
fn backup_bytes(text: &str) -> Result<Vec<u8>, Error> {
    // The SDK treats {{secret:...}} in a UTF-8 request body as a credential template.
    // Export such text as a normal UTF-16LE TXT rather than altering its characters.
    let bytes = if text.contains("{{secret:") {
        [0xff, 0xfe]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()
    } else {
        text.as_bytes().to_vec()
    };
    if bytes.len() > state::MAX_BOOK_BYTES {
        return Err(Error::Invalid(
            "回收 TXT 超过单次上传限制，已保留正文；请先导出原文件".into(),
        ));
    }
    Ok(bytes)
}
fn recycle_directory(cfg: &Config, id: &str, stamp: &Stamp) -> String {
    format!(
        "{}{}/{id}/{}-{}-{}/",
        cfg.recycle_prefix(),
        cfg.scope(),
        stamp.time,
        stamp.sequence,
        stamp.device
    )
}
fn source_recycle_key(cfg: &Config, source: &Source, stamp: &Stamp) -> String {
    format!(
        "{}sources/{}/{}",
        recycle_directory(cfg, &source.book_id, stamp),
        source.id(),
        source.key.rsplit('/').next().unwrap_or("novel.txt")
    )
}
fn book_recycle_key(cfg: &Config, deletion: &Version<Deletion>) -> String {
    format!(
        "{}text/{}",
        recycle_directory(cfg, &deletion.value.book.id, &deletion.stamp),
        deletion
            .value
            .book
            .name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("novel.txt")
    )
}
fn source_key(cfg: &Config, key: &str) -> String {
    format!("{}:{key}", cfg.scope())
}
fn object_tag(cfg: &Config, object: &Object) -> String {
    store::sha256(
        format!(
            "{}|{}|{}|{}",
            cfg.scope(),
            object.etag,
            object.size,
            object.last_modified
        )
        .as_bytes(),
    )
}
fn clear_slot(cache: &CachedBook) -> Result<(), Error> {
    host::storage::delete(&format!(
        "reader.cloud.content.v1.{}.{}.{}",
        cache.book.id, cache.slot, cache.legacy
    ))?;
    for key in host::storage::keys(&format!("reader.book.v2.{}.{}.", cache.book.id, cache.slot))? {
        host::storage::delete(&key)?;
    }
    Ok(())
}
fn commit_cache(cache: CachedBook) -> Result<(), Error> {
    let mut library = state::library()?;
    library.books.retain(|c| c.book.id != cache.book.id);
    library.books.push(cache);
    host::storage::set(state::LIBRARY_KEY, &crate::serialize(&library)?)
}
fn commit_text(book: &Book, text: &str) -> Result<CachedBook, Error> {
    let library = state::library()?;
    if let Some(cache) = library.books.iter().find(|c| c.book.id == book.id) {
        return Ok(cache.clone());
    }
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + 96000).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        chunks.push(&text[start..end]);
        start = end;
    }
    let cache = CachedBook {
        book: book.clone(),
        slot: 0,
        chunks: chunks.len() as u32,
        legacy: false,
    };
    clear_slot(&cache)?;
    for (index, chunk) in chunks.iter().enumerate() {
        host::storage::set(&cache.chunk_key(index as u32), chunk)?;
    }
    commit_cache(cache.clone())?;
    Ok(cache)
}
fn decode_novel(key: &str, bytes: &[u8]) -> Result<(Book, String), Error> {
    let (text, encoding) = if let Some(v) = bytes.strip_prefix(&[0xff, 0xfe]) {
        if v.len() % 2 != 0 {
            return Err(Error::Invalid("UTF-16 正文不完整".into()));
        }
        let units: Vec<_> = v
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        (
            String::from_utf16(&units).map_err(|_| Error::Invalid("UTF-16 编码无效".into()))?,
            "UTF-16LE",
        )
    } else if let Some(v) = bytes.strip_prefix(&[0xfe, 0xff]) {
        if v.len() % 2 != 0 {
            return Err(Error::Invalid("UTF-16 正文不完整".into()));
        }
        let units: Vec<_> = v
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| u16::from_be_bytes([p[0], p[1]]))
            .collect();
        (
            String::from_utf16(&units).map_err(|_| Error::Invalid("UTF-16 编码无效".into()))?,
            "UTF-16BE",
        )
    } else if let Ok(text) = std::str::from_utf8(bytes) {
        (text.into(), "UTF-8")
    } else {
        let (text, _, errors) = encoding_rs::GBK.decode(bytes);
        if errors {
            return Err(Error::Invalid("云端 TXT 编码无效".into()));
        }
        (text.into_owned(), "GB18030")
    };
    let text = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', "    ");
    if text.trim().is_empty() || text.contains('\0') || text.len() > state::MAX_BOOK_BYTES {
        return Err(Error::Invalid("云端 TXT 为空或过大".into()));
    }
    let name = key.rsplit('/').next().unwrap_or("云端小说.txt").to_string();
    let book = Book {
        id: book_id(&name, &text),
        name,
        encoding: encoding.into(),
        length: text.encode_utf16().count() as u32,
    };
    book.validate()?;
    Ok((book, text))
}
pub(super) fn book_id(name: &str, text: &str) -> String {
    let mut a = 0x811c9dc5u32;
    let mut b = 0x9e3779b9u32;
    for code in name
        .encode_utf16()
        .chain(std::iter::once(0))
        .chain(text.encode_utf16())
    {
        a = (a ^ code as u32).wrapping_mul(0x01000193);
        b = (b ^ code as u32).wrapping_mul(0x85ebca6b);
        b ^= b >> 13;
    }
    format!("{a:08x}{b:08x}")
}
