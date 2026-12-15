use super::*;
use openidea_plugin::mock::MockHost;

fn message(plugin: &mut Main, host: &MockHost, payload: Value) -> Value {
    plugin
        .handle(
            VIEW,
            ViewEvent::Message(payload.to_string()),
            &host.invocation(),
        )
        .unwrap();
    let reply: Value = serde_json::from_str(&host.view_messages().last().unwrap().1).unwrap();
    assert_eq!(reply["id"], payload["id"]);
    reply
}

#[test]
fn browser_wire_protocol_imports_and_restores_unicode_chunks() {
    let host = MockHost::install().with_capabilities(&["storage"]);
    let mut plugin = Main::default();
    let text = "第一章 风起\n正文😀";
    let book = book("1234567890abcdef", text);
    let start = message(
        &mut plugin,
        &host,
        json!({ "id": 1, "op": "import-start", "book": book, "chunks": 2 }),
    );
    assert_eq!(start["ok"], true);
    let token = &start["data"]["token"];
    assert_eq!(
        message(
            &mut plugin,
            &host,
            json!({ "id": 2, "op": "import-chunk", "token": token, "index": 0, "text": "第一章 风起\n" })
        )["ok"],
        true
    );
    assert_eq!(
        message(
            &mut plugin,
            &host,
            json!({ "id": 3, "op": "import-chunk", "token": token, "index": 1, "text": "正文😀" })
        )["ok"],
        true
    );
    assert_eq!(
        message(
            &mut plugin,
            &host,
            json!({ "id": 4, "op": "import-finish", "token": token })
        )["ok"],
        true
    );
    assert_eq!(
        message(
            &mut plugin,
            &host,
            json!({ "id": 5, "op": "progress", "book": book, "offset": 7 })
        )["ok"],
        true
    );
    let mut restarted = Main::default();
    let ready = message(&mut restarted, &host, json!({ "id": 6, "op": "ready" }));
    assert_eq!(ready["data"]["offset"], 7);
    assert_eq!(ready["data"]["recent"]["book"]["name"], book.name);
    let chunk = message(
        &mut restarted,
        &host,
        json!({ "id": 7, "op": "book-chunk", "book_id": book.id, "index": 1 }),
    );
    assert_eq!(chunk["data"]["text"], "正文😀");
}

#[test]
fn storage_denial_is_reported_as_a_failed_save() {
    let host = MockHost::install().with_capabilities(&[]);
    let mut plugin = Main::default();
    let reply = message(
        &mut plugin,
        &host,
        json!({ "id": 8, "op": "settings", "settings": Settings::default() }),
    );
    assert_eq!(reply["ok"], false);
    assert!(reply["error"].as_str().unwrap().contains("storage"));
}

fn book(id: &str, text: &str) -> Book {
    Book {
        id: id.into(),
        name: "测试小说.txt".into(),
        encoding: "UTF-8".into(),
        length: text.encode_utf16().count() as u32,
    }
}

fn import(plugin: &mut Main, book: &Book, text: &str) {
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
}

#[test]
fn restores_book_progress_and_settings_across_plugin_instances() {
    let _host = MockHost::install();
    let text = "第一章 开始\n正文😀\n下一行";
    let book = book("0123456789abcdef", text);
    let mut plugin = Main::default();
    import(&mut plugin, &book, text);
    plugin
        .request(Operation::Progress {
            book: book.clone(),
            offset: 9,
        })
        .unwrap();
    let settings = Settings {
        font_size: 20,
        letter_spacing: 2.0,
        ..Settings::default()
    };
    plugin.request(Operation::Settings { settings }).unwrap();
    let mut restarted = Main::default();
    let ready = restarted.request(Operation::Ready).unwrap();
    assert_eq!(ready["offset"], 9);
    assert_eq!(ready["settings"]["fontSize"], 20);
    assert_eq!(ready["recent"]["book"]["id"], book.id);
    let restored = restarted
        .request(Operation::BookChunk {
            book_id: book.id,
            index: 0,
        })
        .unwrap();
    assert_eq!(restored["text"], text);
}

#[test]
fn books_keep_independent_positions() {
    let _host = MockHost::install();
    let mut plugin = Main::default();
    let first = book("1111111111111111", "第一本小说的正文");
    let second = book("2222222222222222", "第二本小说的正文");
    import(&mut plugin, &first, "第一本小说的正文");
    plugin
        .request(Operation::Progress {
            book: first.clone(),
            offset: 4,
        })
        .unwrap();
    import(&mut plugin, &second, "第二本小说的正文");
    plugin
        .request(Operation::Progress {
            book: second.clone(),
            offset: 7,
        })
        .unwrap();
    let result = plugin
        .request(Operation::ImportStart {
            book: first,
            chunks: 1,
        })
        .unwrap();
    assert_eq!(result["offset"], 4);
    assert_eq!(state::progress(&second).unwrap(), 7);
}

#[test]
fn interrupted_or_out_of_order_import_preserves_previous_book() {
    let _host = MockHost::install();
    let mut plugin = Main::default();
    let first = book("1111111111111111", "原来的小说");
    import(&mut plugin, &first, "原来的小说");
    let next = book("2222222222222222", "新的小说");
    let start = plugin
        .request(Operation::ImportStart {
            book: next,
            chunks: 2,
        })
        .unwrap();
    let token = start["token"].as_u64().unwrap();
    assert!(
        plugin
            .request(Operation::ImportChunk {
                token,
                index: 1,
                text: "小说".into()
            })
            .is_err()
    );
    assert!(plugin.request(Operation::ImportFinish { token }).is_err());
    assert_eq!(state::recent().unwrap().unwrap().book.id, first.id);
    assert_eq!(
        plugin
            .request(Operation::BookChunk {
                book_id: first.id,
                index: 0
            })
            .unwrap()["text"],
        "原来的小说"
    );
}

#[test]
fn invalid_settings_and_positions_do_not_overwrite_valid_data() {
    let _host = MockHost::install();
    let mut plugin = Main::default();
    let book = book("1111111111111111", "正文");
    plugin
        .request(Operation::Progress {
            book: book.clone(),
            offset: 1,
        })
        .unwrap();
    assert!(
        plugin
            .request(Operation::Progress {
                book: book.clone(),
                offset: 2
            })
            .is_err()
    );
    assert_eq!(state::progress(&book).unwrap(), 1);
    assert!(
        plugin
            .request(Operation::Settings {
                settings: Settings {
                    font_size: 0,
                    ..Settings::default()
                }
            })
            .is_err()
    );
    host::storage::set(state::SETTINGS_KEY, "{broken").unwrap();
    host::storage::set(state::RECENT_KEY, "{broken").unwrap();
    assert_eq!(state::settings().unwrap(), Settings::default());
    assert!(state::recent().unwrap().is_none());
}

#[test]
fn view_replies_with_errors_and_commands_send_navigation() {
    let host = MockHost::install();
    let mut plugin = Main::default();
    plugin
        .handle(
            VIEW,
            ViewEvent::Message(r#"{"id":42,"op":"progress","book":{}}"#.into()),
            &host.invocation(),
        )
        .unwrap();
    let reply: Value = serde_json::from_str(&host.view_messages()[0].1).unwrap();
    assert_eq!(reply["id"], 42);
    assert_eq!(reply["ok"], false);
    plugin
        .run_command("next-chapter", &host.invocation(), None)
        .unwrap();
    let message: Value = serde_json::from_str(&host.view_messages()[1].1).unwrap();
    assert_eq!(message["action"], "next-chapter");
}

#[test]
fn library_keeps_all_texts_and_resumes_each_book_after_restart() {
    let _host = MockHost::install();
    let mut plugin = Main::default();
    for (id, text, offset) in [
        ("1111111111111111", "第一本小说的正文", 3),
        ("2222222222222222", "第二本小说的正文", 5),
        ("3333333333333333", "第三本小说的正文", 7),
    ] {
        let book = book(id, text);
        import(&mut plugin, &book, text);
        plugin
            .request(Operation::Progress { book, offset })
            .unwrap();
    }
    let mut restarted = Main::default();
    let ready = restarted.request(Operation::Ready).unwrap();
    assert_eq!(ready["books"].as_array().unwrap().len(), 3);
    assert_eq!(ready["recent"]["book"]["id"], "3333333333333333");
    let info = restarted
        .request(Operation::BookInfo {
            book_id: "1111111111111111".into(),
        })
        .unwrap();
    assert_eq!(info["offset"], 3);
    let chunk = restarted
        .request(Operation::BookChunk {
            book_id: "1111111111111111".into(),
            index: 0,
        })
        .unwrap();
    assert_eq!(chunk["text"], "第一本小说的正文");
    restarted
        .request(Operation::SelectBook {
            book_id: "1111111111111111".into(),
        })
        .unwrap();
    let ready = Main::default().request(Operation::Ready).unwrap();
    assert_eq!(ready["recent"]["book"]["id"], "1111111111111111");
    assert_eq!(ready["offset"], 3);
    assert_eq!(ready["books"].as_array().unwrap().len(), 3);
}

#[test]
fn migrates_v1_cache_without_losing_it_when_adding_books() {
    let _host = MockHost::install();
    let text = "旧版小说正文😀";
    let first = book("1111111111111111", text);
    host::storage::set(
        state::RECENT_KEY,
        &json!({ "book": first, "slot": 1, "chunks": 1 }).to_string(),
    )
    .unwrap();
    host::storage::set(&state::chunk_key(1, 0), text).unwrap();
    host::storage::set(&state::progress_key(&first.id), "4").unwrap();
    let mut plugin = Main::default();
    assert_eq!(plugin.request(Operation::Ready).unwrap()["offset"], 4);
    let next = book("2222222222222222", "新加入的书");
    import(&mut plugin, &next, "新加入的书");
    assert_eq!(
        plugin.request(Operation::Library).unwrap()["books"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let chunk = plugin
        .request(Operation::BookChunk {
            book_id: first.id.clone(),
            index: 0,
        })
        .unwrap();
    assert_eq!(chunk["text"], text);
    plugin
        .request(Operation::SelectBook { book_id: first.id })
        .unwrap();
    assert_eq!(
        Main::default().request(Operation::Ready).unwrap()["offset"],
        4
    );
}

#[test]
fn interrupted_reimport_preserves_committed_book_and_other_library_entries() {
    let _host = MockHost::install();
    let text = "原来的小说完整正文";
    let first = book("1111111111111111", text);
    let second = book("2222222222222222", "第二本书");
    let mut plugin = Main::default();
    import(&mut plugin, &first, text);
    import(&mut plugin, &second, "第二本书");
    let start = plugin
        .request(Operation::ImportStart {
            book: first.clone(),
            chunks: 2,
        })
        .unwrap();
    plugin
        .request(Operation::ImportChunk {
            token: start["token"].as_u64().unwrap(),
            index: 0,
            text: "原来".into(),
        })
        .unwrap();
    let mut restarted = Main::default();
    let chunk = restarted
        .request(Operation::BookChunk {
            book_id: first.id.clone(),
            index: 0,
        })
        .unwrap();
    assert_eq!(chunk["text"], text);
    assert_eq!(
        restarted.request(Operation::Ready).unwrap()["books"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    import(&mut restarted, &first, text);
    assert_eq!(
        restarted.request(Operation::Library).unwrap()["books"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(
        restarted
            .request(Operation::SelectBook {
                book_id: "ffffffffffffffff".into()
            })
            .is_err()
    );
    assert_eq!(state::recent().unwrap().unwrap().book.id, first.id);
}

#[test]
fn offline_deletion_removes_both_cache_slots_progress_and_content_metadata_and_selects_the_next_book()
 {
    let _host = MockHost::install();
    let mut plugin = Main::default();
    let first = book("1111111111111111", "第一本小说正文");
    let second = book("2222222222222222", "第二本小说正文");
    import(&mut plugin, &first, "第一本小说正文");
    import(&mut plugin, &second, "第二本小说正文");
    host::storage::set(&format!("reader.book.v2.{}.1.0", second.id), "未提交旧分块").unwrap();
    host::storage::set(
        &format!("reader.cloud.content.v1.{}.0.false", second.id),
        "旧正文指纹",
    )
    .unwrap();
    plugin
        .request(Operation::Progress {
            book: second.clone(),
            offset: 3,
        })
        .unwrap();
    let ready = plugin
        .request(Operation::DeleteBook {
            book_id: second.id.clone(),
        })
        .unwrap();
    assert_eq!(ready["books"].as_array().unwrap().len(), 1);
    assert_eq!(ready["recent"]["book"]["id"], first.id);
    assert!(
        host::storage::keys(&format!("reader.book.v2.{}.", second.id))
            .unwrap()
            .is_empty()
    );
    assert!(
        host::storage::keys(&format!("reader.cloud.content.v1.{}.", second.id))
            .unwrap()
            .is_empty()
    );
    assert!(
        host::storage::get(&state::progress_key(&second.id))
            .unwrap()
            .is_none()
    );
    assert!(state::pending_recycle(&second.id).unwrap().is_none());
    plugin
        .request(Operation::Progress {
            book: second.clone(),
            offset: 1,
        })
        .unwrap();
    assert!(
        host::storage::get(&state::progress_key(&second.id))
            .unwrap()
            .is_none(),
        "late writes cannot recreate deleted progress"
    );
    plugin
        .request(Operation::DeleteBook { book_id: first.id })
        .unwrap();
    let ready = Main::default().request(Operation::Ready).unwrap();
    assert!(ready["recent"].is_null());
    assert!(ready["books"].as_array().unwrap().is_empty());
    assert!(
        plugin
            .request(Operation::DeleteBook { book_id: second.id })
            .is_err()
    );
}

#[test]
fn deleting_legacy_books_removes_legacy_cache_without_restoring_them_after_restart() {
    let _host = MockHost::install();
    let first = book("1111111111111111", "旧版正文");
    host::storage::set(
        state::RECENT_KEY,
        &json!({ "book": first, "slot": 1, "chunks": 1 }).to_string(),
    )
    .unwrap();
    host::storage::set(&state::chunk_key(1, 0), "旧版正文").unwrap();
    host::storage::set(&state::chunk_key(0, 0), "旧版备用缓存").unwrap();
    Main::default()
        .request(Operation::DeleteBook { book_id: first.id })
        .unwrap();
    assert!(host::storage::keys("reader.cache.v1.").unwrap().is_empty());
    assert!(host::storage::get(state::RECENT_KEY).unwrap().is_none());
    assert!(Main::default().request(Operation::Ready).unwrap()["recent"].is_null());
}
