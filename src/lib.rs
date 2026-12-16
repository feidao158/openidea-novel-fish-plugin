//! Local novel reader: a packaged sidebar web view and durable reading state.

mod cloud;
mod state;

use openidea_plugin::views::{View, ViewEvent, Viewport, Views};
use openidea_plugin::{Context, Error, Event, Invocation, Plugin, host, register_plugin};
use serde::Deserialize;
use serde_json::{Value, json};
use state::{Book, CachedBook, Settings};

const VIEW: &str = "reader";
const CLOUD_CHANGE_DELAY_MS: u32 = 60_000;
const CLOUD_POLL_INTERVAL_MS: u32 = 300_000;

#[derive(Deserialize)]
struct Request {
    id: u32,
    #[serde(flatten)]
    operation: Operation,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
enum Operation {
    CloudStatus,
    CloudConfig {
        config: cloud::Config,
        #[serde(default)]
        clear_token: bool,
    },
    CloudForget,
    CloudTest,
    CloudStart,
    CloudStep,
    Ready,
    Library,
    BookInfo {
        book_id: String,
    },
    SelectBook {
        book_id: String,
    },
    DeleteBook {
        book_id: String,
    },
    Settings {
        settings: Settings,
    },
    ImportStart {
        book: Book,
        chunks: u32,
    },
    ImportChunk {
        token: u64,
        index: u32,
        text: String,
    },
    ImportFinish {
        token: u64,
    },
    BookChunk {
        book_id: String,
        index: u32,
    },
    Progress {
        book: Book,
        offset: u32,
    },
}

struct PendingImport {
    token: u64,
    cache: CachedBook,
    received: u32,
    bytes: usize,
    units: usize,
    expires_at: u64,
}

#[derive(Default)]
pub struct Main {
    pending: Option<PendingImport>,
    cloud_job: Option<cloud::engine::Job>,
    cloud_frontend_until: u64,
    cloud_next: u64,
    cloud_failures: u32,
}

impl Main {
    fn discard_stale_import(&mut self) {
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.expires_at < cloud::now())
        {
            self.pending = None;
        }
    }
    fn local_changed(&mut self, kind: &str, id: Option<&str>) {
        if cloud::model::changed(kind, id).is_err() {
            cloud::engine::error("本地已保存；同步记录写入失败，将自动重试");
        }
        if self.cloud_failures == 0 {
            self.schedule_cloud(CLOUD_CHANGE_DELAY_MS);
        }
    }
    fn schedule_cloud(&mut self, delay: u32) {
        if !cloud::config().is_ok_and(|cfg| cfg.enabled) {
            host::cancel_schedule("reader-cloud");
            self.cloud_next = 0;
            return;
        }
        let due = cloud::now().saturating_add(delay as u64);
        if (self.cloud_next == 0 || due < self.cloud_next)
            && host::schedule("reader-cloud", delay).is_ok()
        {
            self.cloud_next = due;
        }
    }
    fn reschedule_cloud(&mut self, delay: u32) {
        host::cancel_schedule("reader-cloud");
        self.cloud_next = 0;
        self.schedule_cloud(delay);
    }
    fn cloud_retry_delay(&self) -> u32 {
        CLOUD_CHANGE_DELAY_MS
            .saturating_mul(1 << self.cloud_failures.saturating_sub(1).min(3))
            .min(CLOUD_POLL_INTERVAL_MS)
    }
    fn background_cloud(&mut self) {
        self.discard_stale_import();
        self.cloud_next = 0;
        if !cloud::config().is_ok_and(|cfg| cfg.enabled) {
            return;
        }
        if self.pending.is_some() || self.cloud_frontend_until > cloud::now() {
            self.schedule_cloud(CLOUD_CHANGE_DELAY_MS);
            return;
        }
        if self.cloud_job.is_none() {
            match cloud::engine::Job::new() {
                Ok(job) => self.cloud_job = Some(job),
                Err(error) => {
                    cloud::engine::error(&error.to_string());
                    self.schedule_cloud(CLOUD_CHANGE_DELAY_MS);
                    return;
                }
            }
            let _ = host::post_view_message(
                VIEW,
                &json!({"op":"cloud-update","syncing":true}).to_string(),
            );
        }
        let result = self.cloud_job.as_mut().unwrap().step();
        match result {
            Ok(result) if result["done"] == true => {
                self.cloud_job = None;
                self.cloud_failures = 0;
                let _ = host::post_view_message(
                    VIEW,
                    &json!({"op":"cloud-update","result":result}).to_string(),
                );
                self.reschedule_cloud(if result["status"]["pending"] == true {
                    CLOUD_CHANGE_DELAY_MS
                } else {
                    CLOUD_POLL_INTERVAL_MS
                });
            }
            Ok(_) => self.schedule_cloud(250),
            Err(error) => {
                cloud::engine::error(&error.to_string());
                self.cloud_job = None;
                self.cloud_failures = self.cloud_failures.saturating_add(1);
                let _ = host::post_view_message(
                    VIEW,
                    &json!({"op":"cloud-update","error":error.to_string()}).to_string(),
                );
                self.schedule_cloud(self.cloud_retry_delay());
            }
        }
    }
    fn request(&mut self, operation: Operation) -> Result<Value, Error> {
        match operation {
            Operation::CloudStatus => cloud::engine::status(),
            Operation::CloudConfig {
                config,
                clear_token,
            } => {
                self.cloud_job = None;
                let value = cloud::save_config(config, clear_token)?;
                self.cloud_frontend_until = 0;
                self.cloud_failures = 0;
                self.cloud_next = 0;
                self.schedule_cloud(1000);
                Ok(value)
            }
            Operation::CloudForget => {
                self.cloud_job = None;
                cloud::forget()?;
                host::cancel_schedule("reader-cloud");
                self.cloud_next = 0;
                cloud::engine::status()
            }
            Operation::CloudTest => {
                let cfg = cloud::config()?;
                cfg.validate()?;
                let result = cloud::store::Store(cfg.clone()).list(&cfg.prefix, "");
                let listing = match result {
                    Ok(value) => value,
                    Err(error) => {
                        cloud::engine::error(&error.to_string());
                        return Err(error);
                    }
                };
                cloud::engine::reset_session();
                Ok(json!({"ok":true,"objects":listing.objects.len()}))
            }
            Operation::CloudStart => {
                self.discard_stale_import();
                if self.pending.is_some() {
                    return Err(Error::Failed("正在导入本地小说，稍后自动同步".into()));
                }
                if self.cloud_job.is_none() {
                    self.cloud_job = Some(cloud::engine::Job::new()?);
                }
                self.cloud_frontend_until = cloud::now() + 30000;
                self.schedule_cloud(CLOUD_CHANGE_DELAY_MS);
                Ok(json!({"done":false}))
            }
            Operation::CloudStep => {
                self.cloud_frontend_until = cloud::now() + 30000;
                if self.pending.is_some() {
                    self.cloud_job = None;
                    return Err(Error::Failed("本地小说正在导入，稍后继续同步".into()));
                }
                let result = self
                    .cloud_job
                    .as_mut()
                    .ok_or_else(|| Error::Invalid("同步任务已结束".into()))?
                    .step();
                match &result {
                    Ok(value) if value["done"] == true => {
                        self.cloud_job = None;
                        self.cloud_frontend_until = 0;
                        self.cloud_failures = 0;
                        self.reschedule_cloud(if value["status"]["pending"] == true {
                            CLOUD_CHANGE_DELAY_MS
                        } else {
                            CLOUD_POLL_INTERVAL_MS
                        });
                    }
                    Err(error) => {
                        cloud::engine::error(&error.to_string());
                        self.cloud_job = None;
                        self.cloud_frontend_until = 0;
                        self.cloud_failures = self.cloud_failures.saturating_add(1);
                        self.reschedule_cloud(self.cloud_retry_delay());
                    }
                    _ => {}
                }
                result
            }
            Operation::Ready => ready_data(),
            Operation::Library => Ok(json!({ "books": library_books()? })),
            Operation::BookInfo { book_id } => {
                let cache = cached_book(&book_id)?;
                Ok(json!({ "recent": cache, "offset": state::progress(&cache.book)? }))
            }
            Operation::SelectBook { book_id } => {
                state::validate_id(&book_id)?;
                let mut library = state::library()?;
                library.select(&book_id)?;
                host::storage::set(state::LIBRARY_KEY, &serialize(&library)?)?;
                self.local_changed("current", None);
                Ok(json!({ "books": library_books()? }))
            }
            Operation::DeleteBook { book_id } => {
                self.discard_stale_import();
                if self.pending.is_some() {
                    return Err(Error::Failed("请等待小说导入完成后再删除".into()));
                }
                cloud::engine::delete_book(&book_id)?;
                self.schedule_cloud(1000);
                ready_data()
            }
            Operation::Settings { settings } => {
                settings.validate()?;
                host::storage::set(state::SETTINGS_KEY, &serialize(&settings)?)?;
                self.local_changed("settings", None);
                Ok(Value::Null)
            }
            Operation::ImportStart { book, chunks } => {
                book.validate()?;
                if !(1..=1024).contains(&chunks) {
                    return Err(Error::Invalid("文件分块数量无效".into()));
                }
                let library = state::library()?;
                let recycled = state::pending_recycle(&book.id)?;
                let previous = library
                    .books
                    .iter()
                    .find(|cache| cache.book.id == book.id)
                    .or(recycled.as_ref());
                let slot = previous
                    .filter(|cache| !cache.legacy)
                    .map_or(0, |cache| 1 - cache.slot);
                let prefix = format!("reader.book.v2.{}.{slot}.", book.id);
                host::storage::delete(&format!(
                    "reader.cloud.content.v1.{}.{slot}.false",
                    book.id
                ))?;
                for key in host::storage::keys(&prefix)? {
                    host::storage::delete(&key)?;
                }
                let token = host::storage::get("reader.generation")?
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0)
                    .wrapping_add(1);
                host::storage::set("reader.generation", &token.to_string())?;
                let offset = state::progress(&book)?;
                self.pending = Some(PendingImport {
                    token,
                    cache: CachedBook {
                        book,
                        slot,
                        chunks,
                        legacy: false,
                    },
                    received: 0,
                    bytes: 0,
                    units: 0,
                    expires_at: cloud::now() + 60000,
                });
                Ok(json!({ "token": token, "offset": offset }))
            }
            Operation::ImportChunk { token, index, text } => {
                let pending = self
                    .pending
                    .as_mut()
                    .filter(|pending| pending.token == token)
                    .ok_or_else(|| Error::Invalid("导入已过期，请重新选择文件".into()))?;
                let units = text.encode_utf16().count();
                if index != pending.received
                    || index >= pending.cache.chunks
                    || text.is_empty()
                    || text.len() > state::MAX_CHUNK_BYTES
                    || pending.bytes + text.len() > state::MAX_BOOK_BYTES
                    || pending.units + units > pending.cache.book.length as usize
                {
                    return Err(Error::Invalid("小说分块顺序或大小无效".into()));
                }
                host::storage::set(&pending.cache.chunk_key(index), &text)?;
                pending.received += 1;
                pending.bytes += text.len();
                pending.units += units;
                pending.expires_at = cloud::now() + 60000;
                Ok(Value::Null)
            }
            Operation::ImportFinish { token } => {
                let pending = self
                    .pending
                    .as_ref()
                    .filter(|pending| pending.token == token)
                    .ok_or_else(|| Error::Invalid("导入已过期，请重新选择文件".into()))?;
                if pending.received != pending.cache.chunks
                    || pending.units != pending.cache.book.length as usize
                {
                    return Err(Error::Invalid("文件尚未完整导入".into()));
                }
                // Commit the complete library last; other books and previous imports stay readable.
                let mut library = state::library()?;
                library
                    .books
                    .retain(|cache| cache.book.id != pending.cache.book.id);
                library.books.insert(0, pending.cache.clone());
                library.current = Some(pending.cache.book.id.clone());
                host::storage::set(state::LIBRARY_KEY, &serialize(&library)?)?;
                let id = pending.cache.book.id.clone();
                self.pending = None;
                self.local_changed("import", Some(&id));
                Ok(json!({ "books": library_books()? }))
            }
            Operation::BookChunk { book_id, index } => {
                state::validate_id(&book_id)?;
                let cache = cached_book(&book_id)?;
                if index >= cache.chunks {
                    return Err(Error::Invalid("小说分块编号无效".into()));
                }
                let text = host::storage::get(&cache.chunk_key(index))?
                    .ok_or_else(|| Error::NotFound("小说缓存不完整，请重新选择文件".into()))?;
                Ok(json!({ "text": text }))
            }
            Operation::Progress { book, offset } => {
                book.validate()?;
                if offset >= book.length {
                    return Err(Error::Invalid("阅读位置超出正文范围".into()));
                }
                if cloud::model::load()?.is_deleted(&book.id) {
                    return Ok(Value::Null);
                }
                host::storage::set(&state::progress_key(&book.id), &offset.to_string())?;
                self.local_changed("progress", Some(&book.id));
                Ok(Value::Null)
            }
        }
    }
}

fn ready_data() -> Result<Value, Error> {
    cloud::engine::replay_deletions()?;
    let recent = state::recent()?;
    let offset = recent
        .as_ref()
        .map(|cache| state::progress(&cache.book))
        .transpose()?
        .unwrap_or(0);
    Ok(
        json!({"settings":state::settings()?,"recent":recent,"offset":offset,"books":library_books()?,"cloud":cloud::engine::status()?}),
    )
}

fn cached_book(id: &str) -> Result<CachedBook, Error> {
    state::validate_id(id)?;
    state::library()?
        .books
        .into_iter()
        .find(|cache| cache.book.id == id)
        .ok_or_else(|| Error::NotFound("书架中没有这本小说，请重新添加文件".into()))
}

fn library_books() -> Result<Vec<Value>, Error> {
    state::library()?
        .books
        .into_iter()
        .map(|cache| Ok(json!({ "book": cache.book, "offset": state::progress(&cache.book)? })))
        .collect()
}

fn serialize(value: &impl serde::Serialize) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|error| Error::Invalid(error.to_string()))
}

impl Plugin for Main {
    fn activate(&mut self, _ctx: &Context) -> Result<(), Error> {
        self.schedule_cloud(1000);
        Ok(())
    }
    fn handle_events(&mut self, events: &[Event], _ctx: &Invocation) {
        for event in events {
            if matches!(event,Event::Timer(id) if id=="reader-cloud") {
                self.background_cloud();
            }
        }
    }
    fn run_command(
        &mut self,
        id: &str,
        _ctx: &Invocation,
        _arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        match id {
            "open-reader" => host::reveal_view(VIEW)?,
            "scroll-down" | "scroll-up" | "next-page" | "previous-page" | "next-chapter"
            | "previous-chapter" => {
                host::reveal_view(VIEW)?;
                host::post_view_message(
                    VIEW,
                    &json!({ "op": "action", "action": id }).to_string(),
                )?;
            }
            _ => return Err(Error::NotFound(format!("unknown command {id}"))),
        }
        Ok(None)
    }
}

impl Views for Main {
    fn render(
        &mut self,
        _view: &str,
        _viewport: Option<Viewport>,
        _ctx: &Invocation,
    ) -> Result<View, Error> {
        Ok(View::message("正在打开摸鱼阅读…"))
    }

    fn handle(&mut self, view: &str, event: ViewEvent, _ctx: &Invocation) -> Result<(), Error> {
        if view != VIEW {
            return Ok(());
        }
        let ViewEvent::Message(text) = event else {
            return Ok(());
        };
        if text.len() > state::MAX_CHUNK_BYTES * 6 + 4096 {
            return Ok(());
        }
        let request = match serde_json::from_str::<Request>(&text) {
            Ok(request) => request,
            Err(error) => {
                // Recover the request id so bad settings produce an error, never a hung request.
                if let Ok(value) = serde_json::from_str::<Value>(&text)
                    && let Some(id) = value.get("id").and_then(Value::as_u64)
                {
                    host::post_view_message(
                        view,
                        &json!({ "id": id, "ok": false, "error": format!("请求无效：{error}") })
                            .to_string(),
                    )?;
                }
                return Ok(());
            }
        };
        let reply = match self.request(request.operation) {
            Ok(data) => json!({ "id": request.id, "ok": true, "data": data }),
            Err(error) => json!({ "id": request.id, "ok": false, "error": error.to_string() }),
        };
        host::post_view_message(view, &reply.to_string())
    }
}

register_plugin!(Main, views);

#[cfg(test)]
mod tests;
