use crate::state::{Book, Settings};
use openidea_plugin::{Error, host};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const DEVICE_KEY: &str = "reader.cloud.device.v1";
const MODEL_KEY: &str = "reader.cloud.model.v1";

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Stamp {
    pub time: u64,
    pub sequence: u64,
    pub device: String,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Version<T> {
    pub stamp: Stamp,
    pub value: T,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Content {
    pub book: Book,
    pub digest: String,
    pub chunks: Vec<String>,
    pub bytes: usize,
}
impl Content {
    pub fn same_text(&self, other: &Self) -> bool {
        self.book.id == other.book.id
            && self.book.name == other.book.name
            && self.book.length == other.book.length
            && self.digest == other.digest
            && self.chunks == other.chunks
            && self.bytes == other.bytes
    }
    pub fn validate(&self) -> Result<(), Error> {
        self.book.validate()?;
        if !hash(&self.digest)
            || self.chunks.is_empty()
            || self.chunks.len() > 1024
            || !self.chunks.iter().all(|v| hash(v))
            || self.bytes == 0
            || self.bytes > crate::state::MAX_BOOK_BYTES
        {
            return Err(Error::Invalid("云端小说元信息无效".into()));
        }
        Ok(())
    }
    pub fn key(&self, prefix: &str, index: usize) -> String {
        format!("{prefix}books/{}/{}/{index}.bin", self.book.id, self.digest)
    }
}
pub fn hash(v: &str) -> bool {
    v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Source {
    pub scope: String,
    pub key: String,
    pub book_id: String,
    pub tag: String,
}
impl Source {
    pub fn id(&self) -> String {
        super::store::sha256(format!("{}:{}:{}", self.scope, self.key, self.book_id).as_bytes())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Deletion {
    pub book: Book,
    pub content: Option<Content>,
    pub scope: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Document {
    pub schema: u32,
    pub device: String,
    pub clock: Stamp,
    pub books: BTreeMap<String, Version<Content>>,
    pub positions: BTreeMap<String, Version<u32>>,
    pub settings: Option<Version<Settings>>,
    pub current: Option<Version<Option<String>>>,
    #[serde(default)]
    pub history: BTreeMap<String, Vec<Version<u32>>>,
    #[serde(default)]
    pub deletions: BTreeMap<String, Version<Deletion>>,
    #[serde(default)]
    pub sources: BTreeMap<String, Version<Source>>,
}
impl Document {
    pub fn new(device: String) -> Self {
        Self {
            schema: 2,
            device,
            clock: Stamp::default(),
            books: BTreeMap::new(),
            positions: BTreeMap::new(),
            settings: None,
            current: None,
            history: BTreeMap::new(),
            deletions: BTreeMap::new(),
            sources: BTreeMap::new(),
        }
    }
    pub fn tick(&mut self) -> Stamp {
        let time = super::now().max(self.clock.time);
        self.clock = Stamp {
            time,
            sequence: self.clock.sequence.saturating_add(1),
            device: self.device.clone(),
        };
        self.clock.clone()
    }
    pub fn validate(&self) -> Result<(), Error> {
        if ![1, 2].contains(&self.schema)
            || !valid_device(&self.device)
            || self.books.len() > 2000
            || self.positions.len() > 2000
            || self.history.len() > 2000
            || self.deletions.len() > 2000
            || self.sources.len() > 4000
        {
            return Err(Error::Invalid("云端阅读状态版本或大小无效".into()));
        }
        for (id, deletion) in &self.deletions {
            deletion.value.book.validate()?;
            validate_stamp(&deletion.stamp)?;
            if id != &deletion.value.book.id
                || !deletion.value.scope.is_empty() && !hash(&deletion.value.scope)
                || deletion.value.content.as_ref().is_some_and(|content| {
                    content.validate().is_err() || content.book != deletion.value.book
                })
            {
                return Err(Error::Invalid("云端删除记录无效".into()));
            }
        }
        for (id, source) in &self.sources {
            let source_value = &source.value;
            validate_stamp(&source.stamp)?;
            crate::state::validate_id(&source_value.book_id)?;
            if id != &source_value.id()
                || !hash(&source_value.scope)
                || !hash(&source_value.tag)
                || source_value.key.is_empty()
                || source_value.key.len() > 2048
                || source_value.key.chars().any(char::is_control)
            {
                return Err(Error::Invalid("云端 TXT 来源记录无效".into()));
            }
        }
        for (id, item) in &self.books {
            item.value.validate()?;
            if id != &item.value.book.id {
                return Err(Error::Invalid("云端书籍标识不一致".into()));
            }
            validate_stamp(&item.stamp)?;
        }
        for (id, p) in &self.positions {
            crate::state::validate_id(id)?;
            validate_stamp(&p.stamp)?;
            if self
                .books
                .get(id)
                .is_none_or(|b| p.value >= b.value.book.length)
            {
                return Err(Error::Invalid("云端阅读位置无效".into()));
            }
        }
        for (id, versions) in &self.history {
            if versions.len() > 8 {
                return Err(Error::Invalid("云端历史过大".into()));
            }
            for version in versions {
                validate_stamp(&version.stamp)?;
                if self
                    .books
                    .get(id)
                    .is_none_or(|b| version.value >= b.value.book.length)
                {
                    return Err(Error::Invalid("云端历史位置无效".into()));
                }
            }
        }
        if let Some(s) = &self.settings {
            s.value.validate()?;
            validate_stamp(&s.stamp)?;
        }
        if let Some(c) = &self.current {
            validate_stamp(&c.stamp)?;
            if c.value
                .as_ref()
                .is_some_and(|id| !self.books.contains_key(id))
            {
                return Err(Error::Invalid("云端最近阅读小说无效".into()));
            }
        }
        validate_stamp(&self.clock)?;
        Ok(())
    }
    pub fn merge(&mut self, other: &Self) {
        self.schema = 2;
        if other.clock > self.clock {
            self.clock = other.clock.clone();
        }
        for (id, v) in &other.books {
            merge_entry(&mut self.books, id, v);
        }
        for (id, v) in &other.deletions {
            merge_entry(&mut self.deletions, id, v);
        }
        for (id, v) in &other.sources {
            merge_entry(&mut self.sources, id, v);
        }
        for (id, v) in &other.positions {
            if let Some(old) = self.positions.get(id).cloned()
                && old.value != v.value
                && old.stamp != v.stamp
            {
                self.remember(id, old);
                self.remember(id, v.clone());
            }
            merge_entry(&mut self.positions, id, v);
        }
        for (id, versions) in &other.history {
            for v in versions {
                self.remember(id, v.clone());
            }
        }
        merge_option(&mut self.settings, &other.settings);
        merge_option(&mut self.current, &other.current);
        self.prune_deleted();
    }
    pub fn is_deleted(&self, id: &str) -> bool {
        self.deletions.get(id).is_some_and(|deletion| {
            self.books
                .get(id)
                .is_none_or(|book| deletion.stamp >= book.stamp)
        })
    }
    pub fn prune_deleted(&mut self) {
        let ids: Vec<_> = self
            .deletions
            .keys()
            .filter(|id| self.is_deleted(id))
            .cloned()
            .collect();
        for id in ids {
            self.books.remove(&id);
            self.positions.remove(&id);
            self.history.remove(&id);
        }
        if let Some(current) = &mut self.current
            && current
                .value
                .as_ref()
                .is_some_and(|id| !self.books.contains_key(id))
        {
            current.value = None;
        }
    }
    fn remember(&mut self, id: &str, version: Version<u32>) {
        let history = self.history.entry(id.into()).or_default();
        if !history.iter().any(|v| v.stamp == version.stamp) {
            history.push(version);
        }
        history.sort_by(|a, b| b.stamp.cmp(&a.stamp));
        history.truncate(8);
    }
}
fn merge_entry<T: Clone>(map: &mut BTreeMap<String, Version<T>>, key: &str, value: &Version<T>) {
    if map.get(key).is_none_or(|old| value.stamp > old.stamp) {
        map.insert(key.into(), value.clone());
    }
}
fn merge_option<T: Clone>(target: &mut Option<Version<T>>, other: &Option<Version<T>>) {
    if let Some(v) = other
        && target.as_ref().is_none_or(|old| v.stamp > old.stamp)
    {
        *target = Some(v.clone());
    }
}
fn valid_device(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|v| v.is_ascii_hexdigit())
}
fn validate_stamp(stamp: &Stamp) -> Result<(), Error> {
    if (stamp.device.is_empty() && stamp.time == 0 && stamp.sequence == 0)
        || valid_device(&stamp.device)
            && stamp.sequence < u64::MAX - 1
            && stamp.time <= super::now().saturating_add(24 * 3600 * 1000)
    {
        Ok(())
    } else {
        Err(Error::Invalid("云端版本时间或设备标识无效".into()))
    }
}
pub fn device() -> Result<String, Error> {
    if let Some(value) = host::storage::get(DEVICE_KEY)?
        && valid_device(&value)
    {
        return Ok(value);
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::Failed("无法创建设备标识".into()))?;
    let value = super::store::hex(&bytes);
    host::storage::set(DEVICE_KEY, &value)?;
    Ok(value)
}
pub fn load() -> Result<Document, Error> {
    let id = device()?;
    match host::storage::get(MODEL_KEY)? {
        Some(text) => {
            let doc: Document = serde_json::from_str(&text)
                .map_err(|_| Error::Invalid("本地同步状态损坏".into()))?;
            if ![1, 2].contains(&doc.schema) || doc.device != id {
                return Err(Error::Invalid("本地同步状态无效".into()));
            }
            Ok(doc)
        }
        None => Ok(Document::new(id)),
    }
}
pub fn save(doc: &Document) -> Result<(), Error> {
    host::storage::set(MODEL_KEY, &crate::serialize(doc)?)
}

// Called only after the local reading data has committed; pending work survives restart.
pub fn changed(kind: &str, id: Option<&str>) -> Result<(), Error> {
    let mut doc = load()?;
    let stamp = doc.tick();
    match kind {
        "settings" => {
            doc.settings = Some(Version {
                stamp,
                value: crate::state::settings()?,
            })
        }
        "current" => {
            doc.current = Some(Version {
                stamp,
                value: crate::state::library()?.current,
            })
        }
        "progress" => {
            if let Some(id) = id
                && !doc.is_deleted(id)
                && let Some(cache) = crate::state::library()?
                    .books
                    .iter()
                    .find(|c| c.book.id == id)
            {
                doc.positions.insert(
                    id.into(),
                    Version {
                        stamp,
                        value: crate::state::progress(&cache.book)?,
                    },
                );
                doc.current = Some(Version {
                    stamp: doc.clock.clone(),
                    value: Some(id.into()),
                });
            }
        }
        "import" => {
            if let Some(id) = id {
                let cache = crate::cached_book(id)?;
                doc.books.insert(
                    id.into(),
                    Version {
                        stamp: stamp.clone(),
                        value: super::engine::local_content(&cache)?,
                    },
                );
                doc.current = Some(Version {
                    stamp,
                    value: Some(id.into()),
                });
            }
        }
        _ => {}
    }
    save(&doc)?;
    host::storage::set(
        "reader.cloud.dirty.v1",
        &format!("{}:{}", doc.clock.time, doc.clock.sequence),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn latest_edit_can_move_backwards_and_other_books_are_preserved() {
        let mut a = Document::new("a".repeat(32));
        let mut b = Document::new("b".repeat(32));
        let stamp = a.tick();
        a.positions
            .insert("1".into(), Version { stamp, value: 900 });
        b.clock = a.clock.clone();
        let stamp = b.tick();
        b.positions
            .insert("1".into(), Version { stamp, value: 200 });
        a.merge(&b);
        assert_eq!(a.positions["1"].value, 200);
        assert_eq!(a.history["1"].len(), 2);
        b.merge(&a);
        assert_eq!(b.positions["1"], a.positions["1"]);
    }
}
