use openidea_plugin::{Error, host};
use serde::{Deserialize, Serialize};

pub const MAX_BOOK_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_CHUNK_BYTES: usize = 256 * 1024;
pub const SETTINGS_KEY: &str = "reader.settings.v1";
pub const RECENT_KEY: &str = "reader.recent.v1";
pub const LIBRARY_KEY: &str = "reader.library.v2";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub font_family: String,
    pub custom_font: String,
    pub font_size: u32,
    pub letter_spacing: f64,
    pub line_height: f64,
    pub font_weight: u32,
    pub theme: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font_family: "system".into(),
            custom_font: String::new(),
            font_size: 15,
            letter_spacing: 0.5,
            line_height: 1.8,
            font_weight: 400,
            theme: "ide".into(),
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<(), Error> {
        if !["system", "serif", "mono", "custom"].contains(&self.font_family.as_str())
            || self.custom_font.len() > 200
            || self.custom_font.chars().any(char::is_control)
            || !(10..=36).contains(&self.font_size)
            || !self.letter_spacing.is_finite()
            || !(0.0..=4.0).contains(&self.letter_spacing)
            || !self.line_height.is_finite()
            || !(1.3..=2.5).contains(&self.line_height)
            || ![400, 500, 600, 700].contains(&self.font_weight)
            || !["ide", "paper", "night"].contains(&self.theme.as_str())
        {
            return Err(Error::Invalid("字体设置超出允许范围".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Book {
    pub id: String,
    pub name: String,
    pub encoding: String,
    pub length: u32,
}

impl Book {
    pub fn validate(&self) -> Result<(), Error> {
        validate_id(&self.id)?;
        if self.name.is_empty()
            || self.name.len() > 1024
            || self.name.chars().any(char::is_control)
            || self.length == 0
            || self.length as usize > MAX_BOOK_BYTES
            || !["UTF-8", "UTF-16LE", "UTF-16BE", "GB18030"].contains(&self.encoding.as_str())
        {
            return Err(Error::Invalid("小说文件信息无效".into()));
        }
        Ok(())
    }
}

pub fn validate_id(id: &str) -> Result<(), Error> {
    if id.len() != 16 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::Invalid("书籍标识无效".into()));
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CachedBook {
    pub book: Book,
    pub slot: u8,
    pub chunks: u32,
    #[serde(default)]
    pub legacy: bool,
}

impl CachedBook {
    fn valid(&self) -> bool {
        self.book.validate().is_ok() && self.slot <= 1 && (1..=1024).contains(&self.chunks)
    }

    pub fn chunk_key(&self, index: u32) -> String {
        if self.legacy {
            chunk_key(self.slot, index)
        } else {
            format!("reader.book.v2.{}.{}.{index}", self.book.id, self.slot)
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Library {
    pub current: Option<String>,
    pub books: Vec<CachedBook>,
}

impl Library {
    pub fn select(&mut self, id: &str) -> Result<CachedBook, Error> {
        let index = self
            .books
            .iter()
            .position(|cache| cache.book.id == id)
            .ok_or_else(|| Error::NotFound("书架中没有这本小说，请重新添加文件".into()))?;
        let cache = self.books.remove(index);
        self.books.insert(0, cache.clone());
        self.current = Some(id.to_string());
        Ok(cache)
    }

    pub fn remove(&mut self, id: &str) {
        self.books.retain(|cache| cache.book.id != id);
        if self.current.as_deref() == Some(id) {
            self.current = self.books.first().map(|cache| cache.book.id.clone());
        }
    }
}

pub fn recycle_key(id: &str) -> String {
    format!("reader.recycle.pending.v1.{id}")
}

// Keep one committed slot only while a cloud TXT backup is waiting to be written.
pub fn remove_book(id: &str, keep_for_recycle: bool) -> Result<(), Error> {
    validate_id(id)?;
    let mut library = library()?;
    let cache = library
        .books
        .iter()
        .find(|cache| cache.book.id == id)
        .cloned();
    if keep_for_recycle && let Some(cache) = &cache {
        host::storage::set(&recycle_key(id), &crate::serialize(cache)?)?;
    }
    if cache.is_some() {
        library.remove(id);
        host::storage::set(LIBRARY_KEY, &crate::serialize(&library)?)?;
    }
    clear_book_data(id, keep_for_recycle)
}

pub fn clear_book_data(id: &str, keep_for_recycle: bool) -> Result<(), Error> {
    let pending = pending_recycle(id)?;
    let retained = pending.as_ref().filter(|_| keep_for_recycle);
    let mut keys = host::storage::keys(&format!("reader.book.v2.{id}."))?;
    keys.extend(host::storage::keys(&format!(
        "reader.cloud.content.v1.{id}."
    ))?);
    if let Some(legacy) = legacy_recent()?
        && legacy.book.id == id
    {
        keys.push(RECENT_KEY.into());
        keys.extend(host::storage::keys("reader.cache.v1.")?);
    } else if pending.as_ref().is_some_and(|cache| cache.legacy) {
        keys.extend(host::storage::keys("reader.cache.v1.")?);
    }
    for key in keys {
        if retained
            .as_ref()
            .is_some_and(|cache| (0..cache.chunks).any(|index| cache.chunk_key(index) == key))
        {
            continue;
        }
        host::storage::delete(&key)?;
    }
    host::storage::delete(&progress_key(id))?;
    if !keep_for_recycle {
        host::storage::delete(&recycle_key(id))?;
    }
    Ok(())
}

pub fn pending_recycle(id: &str) -> Result<Option<CachedBook>, Error> {
    host::storage::get(&recycle_key(id))?
        .map(|text| {
            serde_json::from_str::<CachedBook>(&text)
                .ok()
                .filter(|cache| cache.valid() && cache.book.id == id)
                .ok_or_else(|| Error::Invalid("待回收小说记录损坏".into()))
        })
        .transpose()
}

pub fn finish_reimport(id: &str) -> Result<(), Error> {
    if let Some(pending) = pending_recycle(id)? {
        let library = library()?;
        let current = library.books.iter().find(|cache| cache.book.id == id);
        for index in 0..pending.chunks {
            let key = pending.chunk_key(index);
            if !current
                .is_some_and(|cache| (0..cache.chunks).any(|index| cache.chunk_key(index) == key))
            {
                host::storage::delete(&key)?;
            }
        }
        host::storage::delete(&recycle_key(id))?;
    }
    Ok(())
}

pub fn library() -> Result<Library, Error> {
    if let Some(text) = host::storage::get(LIBRARY_KEY)? {
        let library: Library = serde_json::from_str(&text)
            .map_err(|_| Error::Invalid("书架记录损坏，无法读取已保存的小说".into()))?;
        let mut ids = std::collections::HashSet::new();
        if library
            .books
            .iter()
            .all(|cache| cache.valid() && ids.insert(&cache.book.id))
            && library.current.as_ref().is_none_or(|id| ids.contains(id))
        {
            return Ok(library);
        }
        return Err(Error::Invalid("书架记录无效，无法读取已保存的小说".into()));
    }
    // Keep the v1 cache readable until the first v2 index commits successfully.
    let recent = legacy_recent()?;
    Ok(Library {
        current: recent.as_ref().map(|cache| cache.book.id.clone()),
        books: recent.into_iter().collect(),
    })
}

fn legacy_recent() -> Result<Option<CachedBook>, Error> {
    Ok(host::storage::get(RECENT_KEY)?
        .and_then(|text| serde_json::from_str::<CachedBook>(&text).ok())
        .filter(CachedBook::valid)
        .map(|mut cache| {
            cache.legacy = true;
            cache
        }))
}

pub fn recent() -> Result<Option<CachedBook>, Error> {
    let library = library()?;
    Ok(library
        .books
        .into_iter()
        .find(|cache| Some(&cache.book.id) == library.current.as_ref()))
}

pub fn settings() -> Result<Settings, Error> {
    Ok(host::storage::get(SETTINGS_KEY)?
        .and_then(|text| serde_json::from_str::<Settings>(&text).ok())
        .filter(|settings| settings.validate().is_ok())
        .unwrap_or_default())
}

pub fn progress_key(id: &str) -> String {
    format!("reader.progress.v1.{id}")
}

pub fn progress(book: &Book) -> Result<u32, Error> {
    Ok(host::storage::get(&progress_key(&book.id))?
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(0)
        .min(book.length.saturating_sub(1)))
}

pub fn chunk_key(slot: u8, index: u32) -> String {
    format!("reader.cache.v1.{slot}.{index}")
}
